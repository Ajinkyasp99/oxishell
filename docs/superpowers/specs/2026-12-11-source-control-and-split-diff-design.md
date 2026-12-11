# Source Control panel and split diff: design

Status: approved 2026-12-11. Plan: `docs/superpowers/plans/2026-12-11-source-control-and-split-diff.md`.

## Context

oxishell's git support today is read-only and minimal:
- `src/gitfiles.rs` gives the explorer its M/A/D/U/! letters (`git status --porcelain=v1 -z`) and a per-file unified diff (`gitfiles::diff`, `git diff HEAD`).
- `src/ui/editor.rs` has a "diff" toggle (`diff_button`, `show_diff`, `fill_diff`) that swaps the editor for a plain one-column TextView with +/- line colours.
- There is no list of changes, no staging, no commit.

The user wants VS Code's Source Control experience (screenshot: "Source Control › Changes", toolbar, message box "Message (Ctrl+Enter to commit on …)", split Commit button) and, above all, VS Code's **side-by-side diff editor** with a smooth feel, on Linux and macOS.

Decisions already made (AskUserQuestion, 2026-12-11):
- **Scope: full SCM** — Changes / Staged / Merge groups, stage/unstage/discard per file and per hunk, commit box with Ctrl/⌘+Enter, Commit split button (Commit, Amend, Commit & Push), pull/push/fetch/refresh, stash, plus the split diff.
- **Panel place:** an Explorer | Source Control switch inside the existing right panel (`project_files::Panel`), with a change-count badge.
- **Diff editing:** right (working tree) side editable, saved with Ctrl/⌘+S, live re-diff; left side read-only.
- **AI commit message:** not in this version.

## What VS Code does (reference analysis to match)

Source Control view (`extensions/git`, `src/vs/workbench/contrib/scm`):
- Title bar actions: commit ✓, refresh, view as tree/list, ⋯ menu (Pull, Push, Fetch, Sync, Stash, Pop stash, Commit Amend, Undo Last Commit).
- Input box: multi-line, placeholder names the branch and the key; Ctrl+Enter (macOS ⌘Enter) commits. Commit button is a split button whose arrow holds Commit / Amend / Commit & Push / Commit & Sync. Disabled when message empty.
- Resource groups: **Merge Changes**, **Staged Changes**, **Changes**, collapsible, count badge. Row = file icon · name · dim folder path · coloured status letter; hover shows Open File, Discard (↶), Stage (+)/Unstage (−). Group header hover: Discard All, Stage All / Unstage All.
- Smart commit: nothing staged → asks "Stage all changes and commit directly?" (Yes / Always / Never).
- Click a row → diff editor tab "name.rs (Working Tree)" / "(Index)"; single click is a preview tab.
- Change count badge on the activity bar icon.

Diff editor (`src/vs/editor/browser/widget/diffEditor`):
- Two editors side by side, **vertically aligned**: where one side has lines the other lacks, the other side gets a **diagonal-hatched filler** of the same height, so unchanged lines always sit on the same row. Scroll is synced (vertical and horizontal).
- Line-level background (removed red / added green, ~15–20 % alpha) plus **character-level** highlights inside changed lines (~35 % alpha). Word-ish granularity, whitespace optional.
- **Hide unchanged regions**: long runs of unchanged lines fold to a bar "⋯ N hidden lines" with "show more above / below / all"; 3 context lines kept.
- **Overview ruler** at the right edge: every change as a coloured tick plus the viewport thumb; click jumps.
- Navigation: next/previous change (F7 / Shift+F7, Alt+F5), toolbar "2 of 7", the target change is smoothly scrolled to centre.
- Gutter on hover over a change: **Revert block** arrow (and in SCM diffs, Stage/Unstage block).
- Inline mode toggle; automatically inline when the editor is narrower than ~900 px.
- Live: editing the modified side re-diffs after a short debounce; huge files hit a time limit and fall back.

## Approach

Chosen (the user handed over the how; recommended option):

Two GtkSourceView 5 views (already a dependency, `sourceview5 = "0.9"`), aligned **without inserting fake lines**: the line before each gap gets a `pixels-below-lines` text tag equal to `gap_lines × line_height`, so both buffers stay exactly the real file contents (the right buffer can be edited and saved as-is) and both scrolled windows have equal content height, so they can share one `vadjustment`. Hatching, line backgrounds, folded-region bars and gutter arrows are drawn in a `sourceview5::View` subclass's `snapshot_layer(BelowText)`. Line diff + char diff computed in Rust with the `similar` crate (pure Rust, no C, Linux and macOS alike) on a worker thread. Base text comes from git: a Changes-group file diffs the index (`git show :path`) against the working tree, a Staged-group file diffs `HEAD:path` against the index, as VS Code does; this keeps stage-block exact.

Alternatives considered and rejected: filler lines inserted into the buffer break editing/saving and line numbers; parsing `git diff --word-diff` cannot re-diff live while the user types; a hand-drawn DrawingArea text renderer loses sourceview's syntax highlighting, selection and IME.

## UI decisions (agreed on the mockup)

Mockup canvas: https://claude.ai/artifact/CNSA8J7mc7yvYcmzyoQwme, boards `Main` (interactive window: Source Control panel + split diff tab) and `States` (smart-commit dialog, push error with "Run in terminal", merge conflicts, clean tree, Settings page and shortcuts). Build against these boards.

- Diff colours: green/red from the active oxishell theme, not VS Code's fixed tones.
- Changes list default: List (dim folder path beside each name); Tree is a toggle.
- Layout as on the mockup: Source Control in the right panel beside Explorer, diff as a tab with its toolbar on top, overview strip on the right edge.

## Architecture

### Pure logic (tested on every OS, no GTK)

**`src/scm.rs` (new)** — git as a CLI, blocking functions called from `gio::spawn_blocking`:
- `status(dir) -> Repo`: `git status --porcelain=v2 -z --branch --untracked-files=all` → branch, upstream, ahead/behind, and entries split into `merge`, `staged`, `unstaged` (untracked included), each with `Mark` (reuse `gitfiles::Mark`) and rename source. Parser pure + unit-tested like `parse_porcelain_z`.
- `base_text(top, path, Side::{Head, Index})`: `git show HEAD:<rel>` / `git show :<rel>`; empty for new files; repo without commits → index.
- Write commands (no `GIT_OPTIONAL_LOCKS`, `GIT_TERMINAL_PROMPT=0`, `LC_ALL=C` for parseable errors): `stage` (`git add -- p…`), `unstage` (`git restore --staged -- p…`, fallback `git rm --cached` before the first commit), `discard` (`git restore -- p…`; untracked → `gio::File::trash`, works on Linux and macOS), `commit(msg, amend)` (`git commit -F -` with message on stdin, `--amend`), `push` / `pull` / `fetch` (`git push`, set-upstream when none: `git push -u origin HEAD`), `stash` / `stash_pop`, `undo_last_commit` (`git reset --soft HEAD~1`).
- **Hunk stage/unstage like VS Code**: compute the new index text in Rust (index text with that one change applied/reverted using the `textdiff` model), `git hash-object -w --stdin --path=<rel>`, then `git update-index --cacheinfo <mode>,<sha>,<rel>`. No patch files, no `git apply` context issues.
- Errors returned as short user strings plus raw stderr for a "Details" expander. Auth failure on push/pull → error offers **"Run in terminal"**, which opens a terminal tab in the workspace running the same command (credential prompts work there; macOS keychain helper usually needs none).
- Existing `gitfiles.rs` stays for explorer letters; `gitfiles::status` later reuses `scm::status` to avoid two git runs per refresh.

**`src/textdiff.rs` (new)** — the diff model (dependency: `similar`):
- `diff(orig, modi, opts) -> Diff { changes: Vec<Change>, timed_out }`, `Change { orig: Range<u32>, modi: Range<u32>, inner: Vec<(Range<usize>, Range<usize>)> }` (line ranges; byte ranges per char change). Line algorithm: `similar` Patience (close to VS Code's "advanced"), deadline 1 s → `timed_out` → UI falls back to unified view.
- Char level inside each changed block: `similar` char/word diff on the joined block, then cleanup (merge changes separated by ≤ 2 chars, extend to word boundaries) so highlights look like VS Code, not noisy.
- `opts.ignore_trim_whitespace`.
- `align(&Diff) -> Vec<Gap { side, after_line, lines }>` — filler positions for both sides.
- `folds(&Diff, total, context=3, min=3) -> Vec<Range>` — unchanged runs to hide.
- `apply_change` / `revert_change` used for hunk stage and revert block.
- Unit tests: insert-only, delete-only, replace, moved block, empty files, trailing newline, CRLF, timeout path, fold boundaries, alignment sums equal on both sides.

### UI

**Right panel switch — `src/ui/project_files.rs`**
- Header gets a two-icon switch (folder icon "Explorer", branch icon "Source Control") using `motion::segmented` (existing sliding thumb); Source Control icon carries a count badge (pill, `.badge` token). The panel body becomes a crossfading `gtk4::Stack` (`motion::crossfade`) with "explorer" (today's tools + tree/results) and "scm" pages. Width, reveal and close are unchanged.

**`src/ui/scm_panel.rs` (new)** — per workspace, repo = toplevel of the panel root (same root the explorer uses).
- Title row "Source Control" + buttons: Commit ✓, Refresh, Tree/List toggle, ⋯ menu (Pull, Push, Fetch, Stash, Pop Stash, Commit (Amend), Undo Last Commit). Menu via `gio::Menu` popover (use `motion::unparent_closed_popover`).
- Branch line: branch icon · `main` · `↑2 ↓1` sync button (pull then push) · spinner while a write runs.
- Message box: `gtk4::TextView` in a framed scroller, grows 1→6 lines, placeholder overlay "Message (Ctrl+Enter to commit on 'main')" — "⌘Enter" on macOS via `config::PRIMARY_KEY`. Subject-line length hint: dim counter past 50 chars, warning tint past 72.
- Commit split button: main "✓ Commit" (accent, disabled with empty message or nothing to commit) + arrow menu: Commit, Commit (Amend), Commit & Push, Commit Staged… Smart commit when nothing is staged: adw dialog "Stage all changes and commit?" Yes / Always / Cancel (`[git] smart_commit`).
- Groups (Merge Changes, Staged Changes, Changes) as foldable sections with animated chevron (same pattern as sidebar project groups), header count, hover actions (Stage All / Unstage All / Discard All). Rows in a `gtk4::ListView` per group (fast for thousands of files): `file_icons` icon · name · dim relative folder · coloured letter (`Mark::css_class`), hover actions Open File / Discard / Stage(+)/Unstage(−). Tree mode groups by folder.
- Interaction: single click → preview diff tab (italic, replaced by next click, same rule as editor previews); double click / Enter → pinned; Space toggles staged; Delete → discard (confirm dialog, `[git] confirm_discard`); right-click menu (Open Changes, Open File, Stage, Discard, Reveal in Explorer, Copy Path).
- Motion: staged row fades out of its group and fades in at its new position (`motion::enter`/`once`, 180 ms ease-out); counts tick; empty state "No changes" with a check icon; respects reduced motion (`motion::follow_os`).
- Refresh (no polling): existing triggers (panel shown, file saved, agent turn finished — `ui/mod.rs` ~1790, window focus) plus a `gio::FileMonitor` on `.git/index`, `.git/HEAD` and `.git/refs` (inotify on Linux, FSEvents/kqueue on macOS through GIO), debounced 300 ms, and after every SCM write. Request counter pattern (`git_request`) drops stale results.

**`src/ui/diff_view.rs` (new)** — a diff tab in the workspace tab bar next to terminal and editor tabs.
- Hooks into `editor::Docs` as a new doc kind (`DocKind::Diff { path, side }`) so tab strip, preview/pin, close, reorder, session restore all reuse `editor.rs` (`open`, `show`, `close`, `pin`). Tab title "main.rs (Working Tree)" / "main.rs (Index)", split-view icon.
- Toolbar (path bar style): bold name + dim path · "Index ↔ Working Tree" (Staged files: "HEAD ↔ Index", read-only, as in VS Code) · `2 of 7` with ↑ ↓ buttons · Stage file / Unstage file · Open File · toggles: Side-by-side/Inline, Hide unchanged, Ignore whitespace · ⋯.
- Body: `[orig DiffSourceView | 1 px divider | modi DiffSourceView | overview ruler]`.
  - `DiffSourceView` = `sourceview5::View` subclass: same language (`sourceview5::LanguageManager::guess_language`, as editor.rs does) and style scheme as the editor; line numbers on; monospace font + zoom from the editor settings.
  - Alignment: `pixels-below-lines` tags from `textdiff::align` using line height measured from the view's Pango layout (recomputed on font/zoom change).
  - `snapshot_layer(BelowText)` draws: full-width line backgrounds (removed/added), diagonal hatch in filler gaps (VS Code style, 45° 1 px lines at ~8 % fg), folded bar "⋯ 42 hidden lines — show 20 above · all · 20 below".
  - Char highlights: text tags with stronger background.
  - Shared `vadjustment` for both scrolled windows (equal heights by construction); horizontal scroll synced too.
  - Hide unchanged: `invisible` tag on folded lines in both buffers (same count both sides, so alignment holds) + `pixels-above-lines` space for the bar; click on the bar (GestureClick hit test) expands with an animated height.
  - Gutter: custom `sourceview5::GutterRenderer` on the modified side shows a coloured change bar; on hover over a change, ↶ Revert block and + Stage block (− Unstage block in Index diffs) buttons.
  - Overview ruler: 12 px `DrawingArea`, ticks per change scaled to document height, translucent viewport thumb, click/drag scrolls.
- Navigation: next/prev change animates the shared adjustment to centre the change (`adw::TimedAnimation`, 250 ms, ease-out cubic from tokens), brief pulse on the target block. First open jumps to the first change.
- Editing: right buffer is the real file loaded through the editor's existing load/save code (`MAX_PREVIEW_BYTES`, encoding/binary checks, disk-change watch, autosave). Edits re-diff on a worker after 200 ms idle; tags reapplied in one pass inside `begin_user_action` so the view doesn't flicker. Index-side diffs (Staged Changes) are read-only on both sides, like VS Code.
- Inline mode: one read-only view with interleaved removed/added lines and two line-number columns (old/new), same colours; "Edit" button switches back to side-by-side. `[git] diff_layout = "auto"` switches to inline below 800 px tab width and back (with crossfade).
- Fallbacks: binary file → "Binary file — not shown"; file > 1 MiB or diff timed out → today's unified renderer (`gitfiles::classify` + `fill_diff`, kept) with a note; deleted file → left only, right filler; new/untracked → right only.
- Existing editor diff toggle (`editor.rs` `diff_button`) now opens this diff tab for the file instead of swapping the editor.

**Explorer integration** — explorer row context menu gets "Open Changes" for files with a mark; command palette gets Open Source Control, Commit, Stage All, Pull, Push, Next/Previous Change.

### Colours, tokens, CSS
- Diff colours derived from the active theme (`theme.rs` palette green/red, `Rgb::rgba`/`mix`), so they match every bundled theme in light and dark: line bg 15 % (light 12 %), char bg 35 % (light 28 %), filler hatch 8 % fg. Exposed as CSS custom colours from `ui/tokens.rs` for the panel letters/badges (`@success_color`/`@error_color` already used by `.git-mark`).
- Reuse tokens: rows 24 px, radii 6, spacing 4/8, motion 120/180/250 ms. New classes in `src/ui/style.css`: `.scm-*`, `.diff-toolbar`, `.diff-fold-bar`, `.commit-split`.

### Config & settings (`src/config.rs`, `src/ui/settings.rs`)
- New `[git]` section: `smart_commit = "ask" | "always" | "never"`, `confirm_discard = true`, `diff_layout = "auto" | "side-by-side" | "inline"`, `hide_unchanged = true`, `ignore_whitespace = false`, `default_view = "list" | "tree"`. Parsed with tests; documented in `docs/CONFIGURATION.md`.
- Settings: new "Source Control" page in the left nav (Terminal group, after Editor) with these rows; included in settings search.

### Shortcuts (both tables in `src/config.rs`, tests for each)
| Action | Linux | macOS |
|---|---|---|
| `source-control` (show panel, focus message box) | `<Ctrl><Shift>g` | `<Meta><Shift>g` |
| `scm-commit` (in message box) | `<Ctrl>Return` | `<Meta>Return` |
| `next-change` / `prev-change` (diff tab) | `F7` / `<Shift>F7` | `F7` / `<Shift>F7` |

`scm-commit`, `next-change`, `prev-change` are installed as local `ShortcutController`s on the message box / diff tab (keys read from config), not app-wide accelerators, so F7 and Ctrl+Return keep reaching terminal programs (Ctrl+Return is `newline-alt` in prompts). Uniqueness tests extended to cover them per table (local scope documented in the test). macOS deliberately avoids VS Code's ⌃⇧G so Ctrl stays with the shell.

## Platform behaviour

- **Linux (X11 + Wayland):** git from PATH; FileMonitor via inotify; discard of untracked files → freedesktop trash through `gio::File::trash`; all keys Ctrl-based.
- **macOS:** git from the login-shell PATH already imported in `src/main.rs` (`platform::macos::import_login_path`), so Homebrew git is found when started from Finder; if `git` is only the Xcode stub and CLT are missing, panel shows "Install Command Line Tools (xcode-select --install)" instead of hanging (detect via `git --version` failing). FileMonitor via GIO's kqueue/FSEvents backend; trash via `gio::File::trash` (moves to ~/.Trash); ⌘-based keys; push auth normally via osxkeychain helper.
- No `/proc` or OS-specific calls in shared code; nothing new needs `#[cfg]` except the CLT message text.
- Packaging: `similar` is pure Rust — no change to CI, Homebrew formula, `scripts/build-macos.sh` or .deb deps (git is already expected; list it as a recommended dependency in `docs/PACKAGING.md` / .deb `Recommends` if not already).

## Build order (each step ends with Linux checks + macOS compile check, left uncommitted)

1. `textdiff.rs` + `similar` dependency, full unit tests.
2. `scm.rs` status v2 parser, base text, write commands, hunk stage via hash-object; tests against temp repos (pattern of the existing `gitfiles` temp-dir test).
3. Diff tab, read-only side-by-side: sourceview subclass, alignment, backgrounds, char highlights, hatch, synced scroll, toolbar, next/prev with smooth scroll, overview ruler.
4. Hide unchanged regions + inline mode + auto layout; fallbacks; editor diff button rewired.
5. Editable right side with live re-diff, revert block / stage block gutter.
6. Right-panel switch + Source Control view: groups, rows, hover actions, open diff, stage/unstage/discard, refresh triggers + FileMonitor, badge.
7. Message box + Commit split button + smart commit + amend; push/pull/fetch/sync/stash/undo with error + "Run in terminal".
8. Config `[git]`, Settings page, shortcuts in both tables, command palette entries, explorer "Open Changes".
9. Docs: README (feature + Keyboard shortcuts incl. macOS paragraph), `docs/CONFIGURATION.md`, `docs/ARCHITECTURE.md`, `docs/RELEASE_NOTES.md`.

## Critical files

- New: `src/textdiff.rs`, `src/scm.rs`, `src/ui/scm_panel.rs`, `src/ui/diff_view.rs`
- Changed: `src/lib.rs` (modules), `Cargo.toml` (`similar`), `src/gitfiles.rs` (share status), `src/ui/project_files.rs` (switch + stack + context menu), `src/ui/editor.rs` (Diff doc kind, diff button), `src/ui/tabs.rs`/`tab_strip.rs` (diff tab icon), `src/ui/mod.rs` (actions, refresh hooks, palette), `src/config.rs` (`[git]`, both shortcut tables, tests), `src/ui/settings.rs`, `src/ui/style.css`, `src/ui/tokens.rs`, `tests/e2e.rs` / `tests/interactions.rs`, README, docs.
- Reuse: `gitfiles::Mark` (+ `css_class`, `CSS_CLASSES`), `gitfiles::classify`/`fill_diff` (fallback), `motion::{segmented, crossfade, reveal, enter, once, ease_out_cubic, follow_os, unparent_closed_popover}`, `file_icons`, `editor::{open, show, close, pin}` and its load/save/watch, `theme::Rgb::{rgba, mix}`, `config::PRIMARY_KEY`, `dialogs.rs` adw dialogs, `model::unique_name` not needed.

## Verification

- **Unit (any OS):** `textdiff` (alignment invariants: sum of rows equal both sides; char ranges inside lines; folds), `scm` parsers and temp-repo integration (stage/unstage/discard/commit/amend/hunk stage changes `git diff --cached` exactly as expected), config `[git]` parsing, both shortcut tables (unique, values asserted).
- **Linux:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --lib --bins`, `dbus-run-session -- xvfb-run -a cargo test --test e2e --test interactions -- --test-threads=1`. New GUI tests on a temp repo: switch to Source Control shows rows in the right groups and badge count; click row opens "(Working Tree)" tab with two views and equal content heights; F7 moves to next change; stage button moves row to Staged; typing a message + Ctrl+Return creates a commit (check `git log` in the temp repo); discard confirm restores the file; editing the right side re-diffs. Note the known Xvfb quirks (25 s startup stall, popover clicks) from memory.
- **Manual on Linux:** run the app (`/run` skill) against this repo, compare screenshots with VS Code: alignment with hatching, char highlights, fold bar, overview ruler, smooth jump, inline at narrow width, light and dark theme.
- **macOS:** `PKG_CONFIG_ALLOW_CROSS=1 CARGO_TARGET_DIR=target/macos-check CC_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/cc AR_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/ar cargo clippy --target aarch64-apple-darwin --all-targets -- -D warnings`; CI `macos` job on push. Report must say macOS UI (⌘ keys, trash, FileMonitor, push auth) is verified only by hand on a Mac.
- Never run `git commit`/`push` on the user's repo myself; GUI commit tests use temp repos only. Changes left uncommitted.
