# Architecture

```
 oxi (CLI, src/bin/oxi.rs)
   │ newline-delimited JSON over $XDG_RUNTIME_DIR/oxishell/oxishell.sock (0600, SO_PEERCRED)
   ▼
 ipc.rs  ── accept thread ─ per-connection thread ─ validate ─▶ async channel ─▶ ui/ipc_handler.rs (GTK thread)
                                                                                  │
 ┌────────────────────────────── GTK main thread (ui/) ─────────────────────────┐ │
 │ mod.rs      App: window, actions, key handler, workspace/pane operations     │◀┘
 │ sidebar.rs  project groups of workspace cards, agent lines, reorder, menu    │
 │ tabs.rs     tab bar (terminal + file tabs) and stack of tab pages, reorder   │
 │ editor.rs   editor + diff tabs: GtkSourceView, save/autosave, preview/pin    │
 │ code_nav.rs go to definition: Ctrl/⌘ hover and click, results, setup, back  │
 │ code_suggest.rs suggestions while typing: popup, details, download bar       │
 │ code_colours.rs brackets, guides, names, block focus; drawn by code_view.rs  │
 │ file_view.rs image + read-only table viewers in file tabs, auto-reload       │
 │ diff_view.rs side-by-side/inline diff: aligned views, folds, ruler, blocks   │
 │ project_files.rs right panel: explorer, Find files, Source Control page      │
 │ file_tree.rs the explorer's tree: rows, pinned folders, names typed in place │
 │ scm_panel.rs Source Control: branch/sync, commit box, groups, row actions    │
 │ usage_footer.rs  status-bar usage, popover, flyouts; activity.rs stats       │
 │ pane.rs     VTE terminal per pane (owns PTY + child), search, lifecycle      │
 │ dialogs.rs  palette, settings, notifications panel, rename/confirm           │
 │ meta_worker.rs ── jobs ─▶ worker thread (procfs, git) ── updates ─▶ back      │
 └──────────────┬───────────────────────────────────────────────────────────────┘
                │ reads/mutates
 ┌──────────────▼──────────────── GTK-free library (unit-tested) ───────────────┐
 │ model.rs   AppState { workspaces: [Workspace { layout: Node tree, focused }] }│
 │ config.rs  TOML config + shortcut table      theme.rs   color themes          │
 │ notify.rs  notification center (unread, history, sanitizing)                  │
 │ session.rs snapshot save/load, scrollback sanitizer                           │
 │ meta.rs    cwd / foreground process / ports from /proc, git porcelain parser  │
 │ agents.rs  hook install/uninstall per agent, payload parsing, resume commands │
 │ agent_info.rs  session summary / model / age / tab label text                 │
 │ paths.rs   XDG paths, private dirs, atomic writes                             │
 │ project_search.rs  project files (git ls-files or walk), name/content find    │
 │ lsp/       language servers: install (npm ci), client, project + Python env   │
 │ completion.rs  suggestions: matching, order, words of a file (no GTK)        │
 │ syntax.rs  structure of Python/JS/TS code for code colours (tree-sitter)     │
 │ scm.rs     git CLI: porcelain v2 status, show HEAD/index, stage/commit/push  │
 │ textdiff.rs line + word diff (similar), alignment gaps, folds, apply/revert  │
 │ stats.rs   local agent activity: sessions, work time, resumes, tokens/day     │
 │ usage.rs   Claude/Codex limits, Codex session tokens + plan, Claude account   │
 └──────────────────────────────────────────────────────────────────────────────┘
```

## Key decisions

- **Model is the source of truth.** `Workspace { tabs: [Tab { id, layout: Node, focused }], active_tab }`,
  `Node = Leaf { pane } | Split { orient, ratio, a, b }`. Each tab has its own split tree; workspaces, tabs
  and panes share one id space. Every structural change mutates the model, then `rebuild_workspace`
  re-parents the existing pane frames into the workspace page: a tab bar (`ui/tabs.rs`) over a
  `gtk::Stack` with one `gtk::Paned` tree per tab. Terminals are never recreated, so processes survive
  layout and tab changes; hidden tabs keep running. Session files from before tabs (version 1, a
  workspace with `layout` + `focused`) load as one tab.
- **Workspaces are `gtk::Stack` pages.** Hidden workspaces stay alive and keep processing output.
- **Go to definition** asks a language server per language and project (`lsp::service`), on worker threads.
  Before each question the server gets the unsaved text of open tabs and the files whose modification time
  changed, since agents edit files behind it; nothing is polled. A virtualenv found in a project adds its packages
  folder but its interpreter is never run, so hovering in a cloned repository can't execute its code. Servers are
  pinned with checksums in `src/lsp/locks` (to update one: change the version in `package.json` and
  `lsp/install.rs`, run `npm install --package-lock-only` there, then `cargo test --test lsp_real -- --ignored`).
- **Suggestions** fill GtkSourceView's completion popup from one provider per editor tab. A question to the language
  server runs on a worker, one per tab at a time; until the answer is there, the list is narrowed from the names already known, and
  an answer is dropped if the cursor has left the word. `completion::rank` orders by how the letters match, then by the
  server's order. Changed files are looked for at most every 5 s while typing. The popup's clicks, wheel and
  height are corrected in `code_suggest.rs`, found by GtkSourceView's widget type names (checked with 5.12): if those change, its own
  behaviour is back (two clicks to insert) and nothing breaks. The same code runs on Linux and macOS.
- **Code colours** come from `syntax::read`, run on a worker thread 50 ms after the last change, one read at a time;
  a result for an older text is dropped. Colours are `GtkTextTag`s on the lines in sight ± 200 (fewer in dense code, as tagging
  blocks the main thread) and the guides and box are drawn under the text, so neither is an edit. Brackets and tags
  without a partner are blanked and the text read again, since one of them can hide the code after it from the parser. The same code runs on Linux and macOS.
- **VTE owns the PTY.** We pass env (`OXISHELL_PANE_ID`, `OXISHELL_WORKSPACE_ID`, `OXISHELL_SOCKET`,
  `TERM_PROGRAM=oxishell`) at spawn. Input sent before the shell is ready is queued until the tty
  leaves canonical mode and output is quiet (VTE drops input sent before the PTY exists).
- **Reading text** uses absolute VTE row numbers anchored on the cursor, because the scroll adjustment is
  relative to retained scrollback.
- **Re-entrancy:** VTE/GTK signal handlers defer to idle callbacks, so they never run while the model's
  `RefCell` is borrowed.
- **Process lifecycle:** close = SIGHUP to the process group, SIGKILL after 3 s if still alive; a shell
  that exits removes its pane; SIGTERM/SIGINT/SIGHUP to the app save the session first.
- **Metadata off the main thread:** one worker thread, jobs coalesced per pane, one process-table read
  and one batched listening-ports lookup per batch (`/proc` on Linux, `lsof` on macOS). Per-pane back-off
  schedules (`src/meta_schedule.rs`) slow ports and git checks while nothing changes; Compose scans are
  cached. Details in PERFORMANCE.md.
- **Security:** socket and state files are owner-only; IPC methods are allow-listed and typed; text
  injection is opt-in; notification and scrollback text is sanitized; restore never executes commands;
  agent session ids are validated before being placed in a resume command, which is typed but not run.

## Testing layers

- Library: `cargo test --lib` (model, config, IPC server/permissions, notifications, sessions, hooks, git, procfs).
- End to end: `tests/e2e.rs` starts the real app with isolated XDG dirs and drives it through the socket,
  asserting on real shell output and real process state. Runs under Xvfb or Wayland.
- Benchmarks: `scripts/bench.sh`.

## Source Control and diff tabs

- `scm.rs` runs the `git` CLI the same way on Linux and macOS (`LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`; reads add
  `GIT_OPTIONAL_LOCKS=0`). Staging one block writes the new index text with `git hash-object -w --stdin` and
  `git update-index --cacheinfo`, as VS Code does, so no patch has to apply.
- `textdiff.rs` diffs lines with `similar` (Patience, 1 s deadline) and then words inside each changed block.
  `align` gives the filler rows each side needs; `folds` the unchanged runs to hide (3 lines of context).
- `ui/diff_view.rs` shows both texts in GtkSourceView views without adding fake lines: fillers are
  `pixels-above-lines` tags, so the right buffer is exactly the file and both scrollers share one vertical
  adjustment. An overlay above each view hatches the fillers; fold bars are real buttons placed on scroll.
  A diff tab is an `editor::Doc` in diff mode, so load, save, autosave and tabs are the editor's own.
- File viewers: `viewers.rs` (GTK-free) picks the view by extension and parses CSV/TSV (`csv`, `encoding_rs`)
  and spreadsheets (`calamine`), keeping 10,000 rows per sheet. `ui/file_view.rs` draws images in a small
  zoomable widget (GTK decodes via gdk-pixbuf; WebP via the `image` crate) and tables in a `GtkColumnView`.
  A viewer is one more page of an `editor::Doc`, so tabs, preview/pin and Open with Default App are shared;
  it watches its file with `gio::FileMonitor` and keeps the last good content while a rewrite is half done.
- Project explorer: `filetree.rs` (GTK-free) lists folders in people's order, joins chains of single folders,
  picks the pinned parents, and creates and renames without ever replacing a file. `ui/file_tree.rs` is one
  `GtkListView` over a `GtkTreeListModel`, used for the project and for name results; it reports what the user
  asks for as an `Action` that `project_files.rs` carries out. Every open folder has a `gio::FileMonitor`, and a
  new listing touches only the rows that differ, so open folders and the selection stay. `ui/slide.rs` wraps the
  list and, for 180 ms after rows come or go, draws it in moving parts over an image of the old rows.
- `trash.rs` moves to the trash and back: GIO and the `.trashinfo` file on Linux, `NSFileManager` on macOS
  (as Finder does it; it also returns where the item went, for Undo).
- Refresh never polls: the Source Control page watches `.git/index`, `.git/HEAD` and `.git/refs` with
  `gio::FileMonitor` (inotify on Linux, FSEvents/kqueue on macOS) besides the explorer's triggers.

## Extension points

- Another terminal engine (e.g. a future GTK-embeddable libghostty) would replace `ui/pane.rs`; the
  model, IPC, sessions and metadata do not depend on VTE.
- New agents: add an entry to `agents.rs` (`nested_events`, `settings_path`) and `meta::AGENTS`.
