# Source Control panel and split diff Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give oxishell VS Code's Source Control view (stage, discard, commit, push) in the right panel and a VS Code-style side-by-side diff tab with an editable working-tree side.

**Architecture:** Pure, OS-independent logic in two new modules: `textdiff` (line + char diff, alignment, folds, hunk apply/revert, built on the `similar` crate) and `scm` (git CLI: porcelain v2 status, base texts, write commands, index writes via `hash-object`/`update-index`). GTK in two new UI modules: `ui/diff_view.rs` (two GtkSourceView 5 views aligned with `pixels-below-lines` tags, drawn backgrounds/hatching, overview ruler) hosted by `editor::Doc` in a new diff mode so tabs, load/save and autosave are reused; and `ui/scm_panel.rs`, a second page of the existing right panel (`project_files::Panel`).

**Tech Stack:** Rust 2021 (rust-version 1.87), gtk4 0.9, libadwaita 0.7, sourceview5 0.9, new dependency `similar` 2 (pure Rust), git CLI.

**Spec:** `docs/superpowers/specs/2026-12-11-source-control-and-split-diff-design.md` (read it with this plan). Mockups to build against: https://claude.ai/artifact/CNSA8J7mc7yvYcmzyoQwme (boards `Main`, `States`).

## Global Constraints

- Linux (X11 + Wayland) and macOS both; no `/proc` or single-OS API in shared code (repo `CLAUDE.md`).
- Never run `git commit`, `git commit --amend` or `git push` on this repository; leave every task's changes uncommitted and say when a task is ready (user's global rule). Commit tests run only inside temp repos.
- Every git child process: `Command::new("git")`, `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`; read-only commands also `GIT_OPTIONAL_LOCKS=0` (as `gitfiles::git` does); write commands must not set it.
- No polling: refresh only on the triggers listed in Task 9.
- Diff colours come from the active theme (ANSI green/red), not fixed VS Code tones. Line background 15 % alpha (12 % light theme), char highlight 35 % (28 % light), filler hatch 8 % of the text colour.
- Changes list default view: List.
- Diff semantics follow VS Code: a Changes-group file diffs **Index ↔ Working Tree** (untracked: empty ↔ Working Tree); a Staged-group file diffs **HEAD ↔ Index** and is read-only. Toolbar label names the pair (`Index ↔ Working Tree`, `HEAD ↔ Index`). (Plan call: the mockup said `HEAD ↔ Working Tree`; Index is what makes stage-block correct.)
- Motion tokens: 120/180/250 ms, ease-out cubic (`motion::ease_out_cubic`); all motion off when `motion::follow_os` reports reduced motion.
- Shortcuts: `source-control` = `<Ctrl><Shift>g` (Linux) / `<Meta><Shift>g` (macOS); `next-change` = `F7`, `prev-change` = `<Shift>F7` on both. Commit from the message box is the fixed in-box key Ctrl+Return (Linux) / ⌘Return (macOS), not a table entry, because `<Ctrl>Return` is already `newline-alt` in both tables and the window handler lets it through outside terminals.
- No AI commit-message button.

## Review Focus

1. **Workspace opened in a sub-folder of a repo, paths with spaces or non-ASCII** → status, diff and staging use paths relative to the repo top level and work. Test: `scm::tests::status_from_a_subfolder_with_spaces_and_unicode` (Task 4).
2. **Repository with no commits yet** → Changes list shows files; diffing a staged file shows empty ↔ Index; unstage works; the first commit succeeds. Test: `scm::tests::unborn_head_stage_unstage_and_first_commit` (Task 4).
3. **CRLF files and a missing final newline** → only really changed lines are marked; saving the edited right side keeps CRLF. Tests: `textdiff::tests::crlf_and_missing_final_newline_are_not_whole_file_changes` (Task 1), `apply_and_revert_keep_line_endings` (Task 2).
4. **Binary, huge or slow-to-diff file** → the diff tab shows a message or the unified fallback within ~1 s; the UI never freezes. Tests: `textdiff::tests::deadline_reports_timed_out` (Task 1), GUI check in Task 7.
5. **Folder that is not a git repo, or no usable git** (macOS Xcode stub) → Source Control page shows "Not a git repository" or "Git is not available" with no panic and no badge. Test: `scm::tests::not_a_repo_and_missing_git_are_errors_not_panics` (Task 4).

---

### Task 1: Line and character diff (`textdiff` core)

**Files:**
- Create: `src/textdiff.rs`
- Modify: `src/lib.rs` (add `pub mod textdiff;`), `Cargo.toml` (`similar = "2"`)

**Interfaces:**
- Produces:
  - `pub struct Options { pub ignore_trim_whitespace: bool, pub deadline: std::time::Duration }` with `Default` (false, 1 s).
  - `pub struct Change { pub orig: std::ops::Range<u32>, pub modi: std::ops::Range<u32>, pub inner: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> }` — 0-based line ranges (empty range = pure insert/delete at that line); `inner` = byte ranges into the **joined text of the block's lines** (orig side, modi side), lines joined with `\n`.
  - `pub struct Diff { pub changes: Vec<Change>, pub timed_out: bool, pub orig_lines: u32, pub modi_lines: u32 }`
  - `pub fn diff(orig: &str, modi: &str, opts: &Options) -> Diff`
  - `pub fn lines(text: &str) -> Vec<&str>` — splits on `\n`, strips one trailing `\r` per line, a final newline does not add an empty line.

- [ ] **Step 1: Write the failing tests** in `src/textdiff.rs` `mod tests`:

```rust
#[test] fn identical_texts_have_no_changes() { assert!(diff("a\nb\n", "a\nb\n", &Options::default()).changes.is_empty()); }
#[test] fn insert_delete_and_replace_ranges() {
    let d = diff("a\nb\nc\n", "a\nx\nc\nd\n", &Options::default());
    assert_eq!(d.changes.len(), 2);
    assert_eq!((d.changes[0].orig.clone(), d.changes[0].modi.clone()), (1..2, 1..2));
    assert_eq!((d.changes[1].orig.clone(), d.changes[1].modi.clone()), (3..3, 3..4));
}
#[test] fn char_changes_cover_only_the_edited_words() {
    let d = diff("let it = out.split(f);\n", "let it = out.split(f).peekable();\n", &Options::default());
    let (o, m) = &d.changes[0].inner[0];
    assert!(o.is_empty());
    assert_eq!(&"let it = out.split(f).peekable();"[m.clone()], ".peekable()");
}
#[test] fn nearby_char_changes_merge_and_snap_to_words() {
    // "Status" -> "Result<Status>": one insert before, one after; never a split inside "Status".
    let d = diff("-> Status {\n", "-> Result<Status> {\n", &Options::default());
    let m: Vec<_> = d.changes[0].inner.iter().map(|(_, m)| &"-> Result<Status> {"[m.clone()]).collect();
    assert_eq!(m, ["Result<", ">"]);
}
#[test] fn crlf_and_missing_final_newline_are_not_whole_file_changes() {
    let d = diff("a\r\nb\r\nc", "a\r\nB\r\nc\r\n", &Options::default());
    assert_eq!(d.changes.len(), 1);
    assert_eq!(d.changes[0].orig, 1..2);
}
#[test] fn ignore_trim_whitespace_hides_indent_only_changes() {
    let o = Options { ignore_trim_whitespace: true, ..Options::default() };
    assert!(diff("  a\n", "a  \n", &o).changes.is_empty());
}
#[test] fn deadline_reports_timed_out() {
    let a: String = (0..40_000).map(|i| format!("{}\n", i * 7 % 1013)).collect();
    let b: String = (0..40_000).map(|i| format!("{}\n", i * 11 % 1009)).collect();
    let d = diff(&a, &b, &Options { deadline: std::time::Duration::from_millis(1), ..Options::default() });
    assert!(d.timed_out);
}
```

- [ ] **Step 2: Run, expect compile failure** — `cargo test --lib textdiff` → error: `diff` not found.
- [ ] **Step 3: Implement** `diff` with `similar::TextDiff::configure().algorithm(similar::Algorithm::Patience).deadline(Instant::now() + opts.deadline)` over `lines()` (compare trimmed lines when `ignore_trim_whitespace`); group ops into `Change`s; for each replace block run a char-level `similar` diff on the joined block, then cleanup: merge char changes separated by ≤ 2 unchanged chars, then extend each to word boundaries (`char::is_alphanumeric || '_'`). `timed_out` = elapsed ≥ deadline.
- [ ] **Step 4: Run** `cargo test --lib textdiff` → all PASS.
- [ ] **Step 5:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings` clean. Leave uncommitted.

### Task 2: Alignment, folds, apply/revert (`textdiff` layout)

**Files:**
- Modify: `src/textdiff.rs`

**Interfaces:**
- Consumes: `Diff`, `Change`, `lines` (Task 1).
- Produces:
  - `pub enum Side { Orig, Modi }`
  - `pub struct Gap { pub side: Side, pub after_line: Option<u32>, pub lines: u32 }` — filler of `lines` rows on `side`, below line `after_line` (`None` = above the first line).
  - `pub fn align(d: &Diff) -> Vec<Gap>`
  - `pub fn folds(d: &Diff, context: u32, min: u32) -> Vec<std::ops::Range<u32>>` — unchanged runs, in **modi** line numbers, each keeping `context` lines next to every change and only if at least `min` lines would hide. Orig ranges follow from the offset before each fold: `pub fn orig_line(d: &Diff, modi_line: u32) -> u32`.
  - `pub fn apply_change(base: &str, modi: &str, d: &Diff, index: usize) -> String` — `base` with change `index` taken from `modi`.
  - `pub fn revert_change(base: &str, modi: &str, d: &Diff, index: usize) -> String` — `modi` with change `index` put back to `base`.
  - Both keep the line ending style of the text they return (CRLF if that text's first line ends in `\r\n`) and its final-newline state.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn alignment_makes_both_sides_the_same_height() {
    for (a, b) in [("a\nb\nc\n", "a\nx\ny\nz\nc\n"), ("a\nb\nc\nd\n", "a\nd\n"), ("", "x\n"), ("x\n", "")] {
        let d = diff(a, b, &Options::default());
        let gaps = align(&d);
        let sum = |s: Side| gaps.iter().filter(|g| std::mem::discriminant(&g.side) == std::mem::discriminant(&s)).map(|g| g.lines).sum::<u32>();
        assert_eq!(d.orig_lines + sum(Side::Orig), d.modi_lines + sum(Side::Modi), "{a:?} vs {b:?}");
    }
}
#[test] fn folds_keep_three_lines_of_context_and_skip_short_runs() {
    let a: String = (0..40).map(|i| format!("{i}\n")).collect();
    let b = a.replace("20\n", "twenty\n");
    let d = diff(&a, &b, &Options::default());
    assert_eq!(folds(&d, 3, 3), vec![0..17, 24..40]);
    assert!(folds(&diff("a\nb\n", "a\nc\n", &Options::default()), 3, 3).is_empty());
}
#[test] fn apply_and_revert_one_change_only() {
    let base = "a\nb\nc\nd\n"; let modi = "a\nB\nc\nD\n";
    let d = diff(base, modi, &Options::default());
    assert_eq!(apply_change(base, modi, &d, 0), "a\nB\nc\nd\n");
    assert_eq!(revert_change(base, modi, &d, 1), "a\nB\nc\nd\n");
}
#[test] fn apply_and_revert_keep_line_endings() {
    let base = "a\r\nb\r\n"; let modi = "a\r\nB\r\nnew";
    let d = diff(base, modi, &Options::default());
    assert_eq!(revert_change(base, modi, &d, 0), "a\r\nb\r\nnew");
}
```

- [ ] **Step 2: Run** `cargo test --lib textdiff` → FAIL (missing items).
- [ ] **Step 3: Implement.** `align`: for each change with `orig.len() != modi.len()`, a `Gap` on the shorter side of `|difference|` lines after that side's last line of the change (or the line before it for pure inserts/deletes). `apply_change`/`revert_change` splice line vectors from `lines()` and rejoin with the detected ending.
- [ ] **Step 4: Run** `cargo test --lib textdiff` → PASS. fmt + clippy clean. Leave uncommitted.

### Task 3: Porcelain v2 status model (`scm` parser)

**Files:**
- Create: `src/scm.rs`
- Modify: `src/lib.rs` (`pub mod scm;`), `src/gitfiles.rs` (make `Mark::from_xy` `pub(crate)`)

**Interfaces:**
- Consumes: `gitfiles::Mark`.
- Produces:
  - `pub enum Group { Merge, Staged, Changes }`
  - `pub struct Entry { pub path: PathBuf /* absolute */, pub rel: String /* to top, '/' separated */, pub orig_rel: Option<String> /* rename source */, pub mark: gitfiles::Mark, pub group: Group, pub mode: String /* index mode, e.g. "100644"; "" if none */ }`
  - `pub struct Repo { pub top: PathBuf, pub branch: Option<String> /* None = detached */, pub upstream: Option<String>, pub ahead: u32, pub behind: u32, pub unborn: bool, pub entries: Vec<Entry> }` with `pub fn group(&self, g: Group) -> impl Iterator<Item = &Entry>` and `pub fn change_count(&self) -> usize` (distinct paths).
  - `pub fn parse_status_v2(top: &Path, out: &[u8]) -> Repo`

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn branch_headers_and_ahead_behind() {
    let r = parse_status_v2(Path::new("/r"), b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0");
    assert_eq!((r.branch.as_deref(), r.upstream.as_deref(), r.ahead, r.behind, r.unborn), (Some("main"), Some("origin/main"), 2, 1, false));
}
#[test] fn unborn_and_detached() {
    assert!(parse_status_v2(Path::new("/r"), b"# branch.oid (initial)\0# branch.head main\0").unborn);
    assert_eq!(parse_status_v2(Path::new("/r"), b"# branch.oid abc\0# branch.head (detached)\0").branch, None);
}
#[test] fn a_file_both_staged_and_modified_is_in_both_groups() {
    let r = parse_status_v2(Path::new("/r"), b"1 MM N... 100644 100644 100644 a b src/x.rs\0");
    assert_eq!(r.group(Group::Staged).count(), 1);
    assert_eq!(r.group(Group::Changes).count(), 1);
    assert_eq!(r.change_count(), 1);
}
#[test] fn renames_untracked_and_conflicts() {
    let out = b"2 R. N... 100644 100644 100644 a b R100 new name.rs\0old.rs\0? notes/\xc3\xa9t\xc3\xa9.md\0u UU N... 100644 100644 100644 100644 a b c both.rs\0";
    let r = parse_status_v2(Path::new("/r"), out);
    let ren = r.group(Group::Staged).next().unwrap();
    assert_eq!((ren.rel.as_str(), ren.orig_rel.as_deref(), ren.mark), ("new name.rs", Some("old.rs"), Mark::Renamed));
    assert_eq!(r.group(Group::Changes).next().unwrap().rel, "notes/été.md");
    assert_eq!(r.group(Group::Merge).next().unwrap().mark, Mark::Conflict);
}
```

- [ ] **Step 2: Run** `cargo test --lib scm` → FAIL.
- [ ] **Step 3: Implement** `parse_status_v2` per `git status --porcelain=v2 -z --branch` (record types `#`, `1`, `2` (extra NUL-separated orig path), `u`, `?`, `!` ignored). X ≠ `.` → Staged entry with `Mark::from_xy(x, b'.')`; Y ≠ `.` → Changes entry with `Mark::from_xy(b'.', y)`; `?` → Changes/Untracked; `u` → Merge/Conflict.
- [ ] **Step 4: Run** → PASS. fmt + clippy. Leave uncommitted.

### Task 4: Git commands (`scm` I/O)

**Files:**
- Modify: `src/scm.rs`, `src/gitfiles.rs` (`status()` reuses `scm::status` and maps entries to its `Status` so one git run serves both)

**Interfaces:**
- Consumes: Task 3 types, `textdiff` (Task 2) is NOT used here.
- Produces (all blocking; call from `gio::spawn_blocking`):
  - `pub struct GitError { pub message: String /* one short sentence for the UI */, pub detail: String /* stderr */, pub needs_terminal: bool /* auth or prompt needed */ }`
  - `pub fn status(dir: &Path) -> Result<Repo, GitError>` — `rev-parse --show-toplevel` then `status --porcelain=v2 -z --branch --untracked-files=all`. Messages: `"Not a git repository"`, `"Git is not available"` (spawn failure or `git --version` failing, e.g. macOS without Command Line Tools: message `"Git is not available. Install the Command Line Tools: xcode-select --install"` under `#[cfg(target_os = "macos")]`).
  - `pub enum Rev { Head, Index }`; `pub fn show(top: &Path, rel: &str, rev: Rev) -> Result<Option<String>, GitError>` — `git show HEAD:<rel>` / `git show :<rel>`; `Ok(None)` when the path does not exist at that rev (new file, unborn HEAD); error message `"Binary file"` when output is not UTF-8.
  - `pub fn stage(top: &Path, rels: &[&str]) -> Result<(), GitError>` (`git add -A -- …`, handles deletions).
  - `pub fn unstage(r: &Repo, rels: &[&str]) -> Result<(), GitError>` (`git restore --staged -- …`; when `r.unborn`: `git rm --cached -r -q -- …`).
  - `pub fn discard(top: &Path, tracked: &[&str]) -> Result<(), GitError>` (`git restore --worktree -- …`). Untracked files are trashed by the UI with `gio::File::trash`, not here.
  - `pub fn set_index_text(top: &Path, rel: &str, mode: &str, text: &str) -> Result<(), GitError>` — `git hash-object -w --stdin --path=<rel>` then `git update-index --add --cacheinfo <mode or 100644>,<sha>,<rel>`.
  - `pub fn commit(top: &Path, message: &str, amend: bool) -> Result<String /* short sha */, GitError>` — `git commit -F -` (`--amend` when asked), message on stdin; then `git rev-parse --short HEAD`.
  - `pub fn remote(top: &Path, op: RemoteOp) -> Result<(), GitError>` with `pub enum RemoteOp { Pull, Push, Fetch, Sync }` — Push without upstream → `git push -u origin HEAD`; Sync = pull then push; `needs_terminal` when stderr contains `could not read Username`, `terminal prompts disabled`, `Permission denied (publickey)` or `Authentication failed`.
  - `pub fn stash(top: &Path, pop: bool) -> Result<(), GitError>`; `pub fn undo_last_commit(top: &Path) -> Result<(), GitError>` (`git reset --soft HEAD~1`).
  - `pub fn classify_error(op: &str, stderr: &str) -> GitError` — pure: builds `message` and sets `needs_terminal` from the patterns above; used by every command.
  - `pub fn command_line(op: RemoteOp) -> &'static str` — what "Run in terminal" types (`"git pull"`, `"git push"`, `"git fetch"`, `"git pull && git push"`).

- [ ] **Step 1: Write the failing tests** (temp repos under `std::env::temp_dir()`, like the existing `gitfiles` test; each test sets `user.name`/`user.email` with `git -c` or `git config` in the temp repo; skip with a message if `git` is missing):

```rust
#[test] fn stage_unstage_discard_and_commit_round_trip() {
    let t = TempRepo::new("round"); t.write("a.txt", "1\n"); t.commit_all("init");
    t.write("a.txt", "2\n"); t.write("b.txt", "new\n");
    stage(&t.top, &["a.txt", "b.txt"]).unwrap();
    let r = status(&t.top).unwrap();
    assert_eq!(r.group(Group::Staged).count(), 2);
    unstage(&r, &["b.txt"]).unwrap();
    assert_eq!(status(&t.top).unwrap().group(Group::Changes).next().unwrap().mark, Mark::Untracked);
    let sha = commit(&t.top, "Change a\n\nBody", false).unwrap();
    assert!(!sha.is_empty());
    assert_eq!(t.git(&["log", "-1", "--format=%B"]).trim(), "Change a\n\nBody");
    t.write("a.txt", "3\n"); discard(&t.top, &["a.txt"]).unwrap();
    assert_eq!(t.read("a.txt"), "2\n");
}
#[test] fn set_index_text_stages_exactly_that_text() {
    let t = TempRepo::new("index"); t.write("a.txt", "1\n2\n"); t.commit_all("init");
    t.write("a.txt", "1\nTWO\nthree\n");
    set_index_text(&t.top, "a.txt", "100644", "1\nTWO\n").unwrap();
    assert_eq!(show(&t.top, "a.txt", Rev::Index).unwrap().as_deref(), Some("1\nTWO\n"));
    assert_eq!(t.read("a.txt"), "1\nTWO\nthree\n", "working tree untouched");
}
#[test] fn unborn_head_stage_unstage_and_first_commit() {
    let t = TempRepo::new("unborn"); t.write("a.txt", "x\n");
    assert!(status(&t.top).unwrap().unborn);
    assert_eq!(show(&t.top, "a.txt", Rev::Head).unwrap(), None);
    stage(&t.top, &["a.txt"]).unwrap();
    let r = status(&t.top).unwrap();
    unstage(&r, &["a.txt"]).unwrap();
    stage(&t.top, &["a.txt"]).unwrap();
    commit(&t.top, "first", false).unwrap();
    assert!(!status(&t.top).unwrap().unborn);
}
#[test] fn status_from_a_subfolder_with_spaces_and_unicode() {
    let t = TempRepo::new("sub dir é"); t.write("src/ui/x y.rs", "1\n"); t.commit_all("init");
    t.write("src/ui/x y.rs", "2\n");
    let r = status(&t.top.join("src/ui")).unwrap();
    assert_eq!(r.top, t.top.canonicalize().unwrap());
    assert_eq!(r.entries[0].rel, "src/ui/x y.rs");
}
#[test] fn not_a_repo_and_missing_git_are_errors_not_panics() {
    let dir = std::env::temp_dir().join(format!("oxishell-scm-norepo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(status(&dir).unwrap_err().message, "Not a git repository");
}
#[test] fn auth_prompts_need_a_terminal() {
    let e = classify_error("Push", "fatal: could not read Username for 'https://github.com': terminal prompts disabled\n");
    assert!(e.needs_terminal);
    assert!(e.message.starts_with("Push failed: could not read Username"));
    assert!(!classify_error("Push", "error: failed to push some refs\n").needs_terminal);
}
#[test] fn push_without_a_reachable_remote_reports_a_short_message() {
    let t = TempRepo::new("push"); t.write("a", "1\n"); t.commit_all("init");
    t.git(&["remote", "add", "origin", "https://127.0.0.1:9/none.git"]);
    let e = remote(&t.top, RemoteOp::Push).unwrap_err();
    assert!(e.message.starts_with("Push failed"), "{}", e.message);
    assert!(!e.detail.is_empty());
}
```

- [ ] **Step 2: Run** `cargo test --lib scm` → FAIL.
- [ ] **Step 3: Implement** with two private builders: `fn read_git(dir) -> Command` (with `GIT_OPTIONAL_LOCKS=0`) and `fn write_git(dir) -> Command`; both set `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `stdin` null unless writing. Error messages: `"<Op> failed: <first stderr line without 'fatal: '/'error: '>"` (e.g. `"Push failed: …"`, `"Commit failed: …"`). Then switch `gitfiles::status` to call `scm::status` (keep its public signature and existing tests passing).
- [ ] **Step 4: Run** `cargo test --lib scm gitfiles` → PASS. fmt + clippy. Leave uncommitted.

### Task 5: `[git]` config and shortcuts

**Files:**
- Modify: `src/config.rs` (struct `Git`, `Config.git`, validation, both shortcut tables, tests), `src/ui/settings.rs` (shortcut group lists), `src/ui/mod.rs` (`run_action` arms as stubs that later tasks fill: `"source-control"`, `"next-change"`, `"prev-change"`)

**Interfaces:**
- Produces: `pub struct Git { pub smart_commit: String /* "ask"|"always"|"never" */, pub confirm_discard: bool, pub diff_layout: String /* "auto"|"side-by-side"|"inline" */, pub hide_unchanged: bool, pub ignore_whitespace: bool, pub default_view: String /* "list"|"tree" */ }`, defaults `"ask"`, `true`, `"auto"`, `true`, `false`, `"list"`; `Config.git: Git` (`#[serde(default, deny_unknown_fields)]` like siblings).

- [ ] **Step 1: Write the failing tests** in `config.rs` tests:

```rust
#[test] fn git_section_defaults_and_validation() {
    let c = Config::parse("").unwrap();
    assert_eq!((c.git.smart_commit.as_str(), c.git.diff_layout.as_str(), c.git.default_view.as_str()), ("ask", "auto", "list"));
    assert!(c.git.confirm_discard && c.git.hide_unchanged && !c.git.ignore_whitespace);
    assert!(Config::parse("[git]\nsmart_commit = \"maybe\"").is_err());
    assert!(Config::parse("[git]\ndiff_layout = \"stacked\"").is_err());
    assert!(Config::parse("[git]\ndefault_view = \"grid\"").is_err());
    assert!(Config::parse("[git]\nsmartcommit = \"ask\"").is_err());
}
#[test] fn source_control_shortcuts_on_each_platform() {
    let get = |t: &[(&str, &str, &str)], a: &str| t.iter().find(|(x, _, _)| *x == a).unwrap().1;
    assert_eq!(get(DEFAULT_SHORTCUTS_LINUX, "source-control"), "<Ctrl><Shift>g");
    assert_eq!(get(DEFAULT_SHORTCUTS_MACOS, "source-control"), "<Meta><Shift>g");
    for t in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
        assert_eq!(get(t, "next-change"), "F7");
        assert_eq!(get(t, "prev-change"), "<Shift>F7");
    }
}
```
Existing `default_shortcuts_are_unique_and_project_explorer_is_unbound` and `linux_and_macos_tables_list_the_same_actions_without_clashes` must keep passing; update the `DEFAULT_SHORTCUTS[17]` index assertion if the new rows are inserted before it (append them at the end instead).

- [ ] **Step 2: Run** `cargo test --lib config` → FAIL.
- [ ] **Step 3: Implement.** Labels: `"Show Source Control"`, `"Next change"`, `"Previous change"`. Add `"source-control"` to the settings "View" group and `"next-change"`, `"prev-change"` after it. In the window key handler (`ui/mod.rs`, next to the `newline` special case) treat `next-change`/`prev-change` like `newline`: call `diff_view::step_shown(&a, ±1)` (Task 6) and return `Proceed` when it returns false, so F7 reaches terminal programs when no diff tab is shown.
- [ ] **Step 4: Run** `cargo test --lib config` → PASS. Document `[git]` in `docs/CONFIGURATION.md`. fmt + clippy. Leave uncommitted.

### Task 6: Read-only side-by-side diff widget

**Files:**
- Create: `src/ui/diff_view.rs`
- Modify: `src/ui/mod.rs` (`mod diff_view;`), `src/theme.rs` (colour helper), `src/ui/style.css` (`.diff-toolbar`, `.diff-ruler`, `.diff-view`)
- Test: `src/theme.rs` tests, `tests/interactions.rs`

**Interfaces:**
- Consumes: `textdiff::{diff, align, Diff, Options}`.
- Produces:
  - `theme.rs`: `pub struct DiffColors { pub add_line: Rgba, pub add_char: Rgba, pub del_line: Rgba, pub del_char: Rgba, pub hatch: Rgba }` (`Rgba = (f32, f32, f32, f32)`), `impl Theme { pub fn diff_colors(&self) -> DiffColors }` using the theme's ANSI green and red and the Global Constraints alphas (light vs dark from `is_dark()`).
  - `diff_view.rs`:
    - `pub(super) enum Pair { IndexWorking, HeadIndex, NewFile }` with `fn label(self) -> &'static str` (`"Index ↔ Working Tree"`, `"HEAD ↔ Index"`, `"New file"`).
    - `pub(super) struct DiffView { pub root: gtk4::Box, … }`
    - `pub(super) fn new(right: &sourceview5::View, pair: Pair, colors: DiffColors, opts: textdiff::Options) -> Rc<DiffView>` — reparents nothing itself; `right` must be unparented by the caller; left view is created with the same language and style scheme as `right`'s buffer, `editable(false)`, line numbers on, same font CSS class as the editor.
    - `pub(super) fn set_base(self: &Rc<Self>, text: Option<String>)` — fills the left buffer (`None` = empty), then `rediff()`.
    - `pub(super) fn rediff(self: &Rc<Self>)` — debounced 200 ms; runs `textdiff::diff` in `gio::spawn_blocking`; a newer request drops older results; on result applies tags in one pass.
    - `pub(super) fn step(&self, dir: i32) -> bool` — moves to next/previous change (wraps), animates both views' shared `vadjustment` to centre it with `adw::TimedAnimation` 250 ms ease-out cubic; `false` when there are no changes.
    - `pub(super) fn changes(&self) -> usize`, `pub(super) fn current(&self) -> Option<usize>`.
    - `pub(super) fn step_shown(app: &AppRc, dir: i32) -> bool` — `step` on the diff tab on screen, else `false`.
  - Widget names for tests: `diff-left`, `diff-right`, `diff-ruler`, `diff-position` (the "2 of 7" label), `diff-next`, `diff-prev`.

- [ ] **Step 1: Write the failing tests.** `theme.rs`: `diff_colors_use_the_themes_green_and_red_with_spec_alphas` — for `default_theme(true)`: `add_line.3 == 0.15`, `add_char.3 == 0.35`, `del_line` rgb equals the theme's red; for `default_theme(false)`: `0.12`/`0.28`. `tests/interactions.rs`: `diff_view_aligns_both_sides_and_steps_between_changes` — build a `DiffView` inside a test window (`gtk4::test_synced`, `Harness::new("diff-view")`) with base `"a\nb\nc\nd\ne\n"` and right buffer `"a\nB\nc\nx\ny\nd\ne\n"`; pump until `changes() == 2`; assert left and right `ScrolledWindow` vadjustment `upper()` are equal (±1 px); `step(1)` twice → `current() == Some(1)` and `diff-position` label `"2 of 2"`; `step(1)` wraps to `Some(0)`.
- [ ] **Step 2: Run** `cargo test --lib theme` and `dbus-run-session -- xvfb-run -a cargo test --test interactions diff_view -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement the widget.**
  - Layout: toolbar row (`diff-toolbar`: bold name, dim folder, pair label, `+N −M`, position label, prev/next buttons, layout switch placeholder for Task 7, hide-unchanged toggle placeholder, Stage/Unstage file button hidden until Task 8, Open File, ⋯) over `[left ScrolledWindow | 1 px separator | right ScrolledWindow | ruler]`. Both scrollers share one `vadjustment`; sync `hadjustment` value both ways.
  - `DiffSourceView`: a `glib::subclass` of `sourceview5::View` overriding `snapshot_layer(TextViewLayer::BelowText)` to paint full-width line backgrounds for changed lines and 45° 1 px hatch lines in gap areas (gap rects from the tag-padded line's `line_yrange` bottom down by `lines × line_height`).
  - Alignment: for each `Gap`, a per-gap `TextTag` with `pixels-below-lines = lines × line_height` on line `after_line` (or `pixels-above-lines` on line 0 for `None`); `line_height` from the view's Pango font metrics, recomputed on `notify::scale-factor` and font change.
  - Char highlights: two tags (`diff-add-char`, `diff-del-char`) with `background-rgba` from `DiffColors`, applied over `Change.inner` byte ranges mapped to buffer iters.
  - Ruler (`diff-ruler`, 12 px `DrawingArea`): one tick per change at `start_line / total_rows` of the height (min 3 px), colour add/del/modified (`#61afef`-like: use the theme's blue), translucent viewport thumb from the shared adjustment; click and drag set the adjustment.
  - `timed_out` or `Pair` text that `show()` reported as binary → `root` shows a status page instead (Task 7 fills the fallback).
- [ ] **Step 4: Run** both commands → PASS. fmt + clippy. Leave uncommitted.

### Task 7: Hide unchanged, inline layout, fallbacks

**Files:**
- Modify: `src/ui/diff_view.rs`, `src/ui/editor.rs` (export `fill_diff`/`add_diff_tags` as `pub(super)` for the fallback), `src/ui/style.css` (`.diff-fold-bar`)
- Test: `tests/interactions.rs`

**Interfaces:**
- Consumes: `textdiff::{folds, orig_line}`, `gitfiles::classify` via `editor::fill_diff`.
- Produces:
  - `pub(super) enum Layout { SideBySide, Inline }`; `pub(super) fn set_layout(&self, l: Layout)`; `pub(super) fn set_auto_layout(&self, on: bool)` — when on, `Inline` below 800 px allocated width, `SideBySide` at or above, switching with `motion::crossfade` on an inner `gtk4::Stack` (`"split"`, `"inline"`, `"message"`).
  - `pub(super) fn set_hide_unchanged(&self, on: bool)`; `pub(super) fn expand_fold(&self, index: usize, lines: Option<u32> /* None = all */)`.
  - Widget names: `diff-layout-split`, `diff-layout-inline`, `diff-hide-unchanged`, `diff-fold-<n>`, `diff-inline`, `diff-message`.

- [ ] **Step 1: Write the failing test** `diff_view_folds_inlines_and_falls_back`: 60-line base with one change at line 30 → with hide on, two fold bars exist (`diff-fold-0`, `diff-fold-1`) whose labels start with `"26 hidden lines"` and `"27 hidden lines"`; `expand_fold(0, Some(20))` → label `"6 hidden lines"`; allocate the view at 700 px → `diff-inline` is the visible child; at 1000 px → split again; a `timed_out` diff (call `set_base` with the Task 1 deadline inputs and `Options { deadline: 1 ms }`) → `diff-message` visible with text containing `"Showing a plain diff"` and the unified fallback buffer non-empty; `set_base` on a right buffer flagged binary → `"Binary file. Not shown."`.
- [ ] **Step 2: Run** `dbus-run-session -- xvfb-run -a cargo test --test interactions diff_view_folds -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement.** Folds: an `invisible` tag over folded lines in both buffers (same count on both sides, so alignment holds) plus `pixels-above-lines` space on the line after each fold, where the subclass paints the bar `"⋯ N hidden lines"` with `"Show 20 more · Show all"`; a `GestureClick` on each view hit-tests bar rects → `expand_fold`. Expansion animates the padding height over 180 ms. Inline: a read-only `sourceview5::View` with a composed buffer (context, then removed, then added lines per change) and a custom `GutterRenderer` drawing old and new line numbers; same tags/colours; "Edit" button in the inline toolbar switches to side-by-side. Fallback: `message` page with the reason and, for timeouts and > 1 MiB, a `TextView` filled by `editor::fill_diff` from `gitfiles::diff` output.
- [ ] **Step 4: Run** → PASS. fmt + clippy. Leave uncommitted.

### Task 8: Diff tabs in the tab bar, editable right side, block actions

**Files:**
- Modify: `src/ui/editor.rs` (diff mode for `Doc`, `open_diff`, `diff_button` rewired), `src/ui/tabs.rs` (diff tab icon and title), `src/ui/diff_view.rs` (gutter actions)
- Test: `tests/interactions.rs`

**Interfaces:**
- Consumes: `DiffView` (Tasks 6–7), `scm::{show, Rev, set_index_text, Entry, Group}`, `textdiff::{apply_change, revert_change}`.
- Produces:
  - `editor.rs`: `pub(super) enum Mode { Edit, Diff(diff_view::Pair) }` stored in `Doc` (`mode: Mode`); `Docs::find` matches path **and** mode, so a file can be open as an editor tab and as a diff tab at once.
  - `pub(super) fn open_diff(app: &AppRc, wid: WorkspaceId, entry: &scm::Entry, top: &Path, how: Open, focus: bool)` — `Group::Changes` → `Pair::IndexWorking` (untracked → `NewFile`), `Group::Staged` → `Pair::HeadIndex`, `Group::Merge` → opens the file in a normal editor tab. Preview/pin rules identical to `open`.
  - `Doc::title()` in diff mode: `"<name> (Working Tree)"` for `IndexWorking`/`NewFile`, `"<name> (Index)"` for `HeadIndex`; tab icon `view-dual-symbolic`.
  - `diff_view.rs`: `pub(super) fn set_block_actions(&self, on_stage: Option<Box<dyn Fn(String /* new index text */)>>, on_unstage: Option<Box<dyn Fn(String)>>)`; revert block edits the right buffer in one user action (undoable with Ctrl+Z / ⌘Z).

- [ ] **Step 1: Write the failing test** `diff_tab_edits_save_and_stage_a_block` in a temp repo inside the harness home: committed `a.rs` = `"1\n2\n3\n4\n"`, working copy `"1\nTWO\n3\nFOUR\n"`. Call `editor::open_diff(… Changes entry …, Open::Preview, true)`: one tab titled `"a.rs (Working Tree)"` in italic (preview); `diff-right` view editable; type `"!"` at the end of line 1 → after 300 ms pump, `changes()` still 2 and the doc is dirty; `editor::save_focused` → file on disk ends with `"FOUR\n"` and contains `"1!\n"`; trigger stage-block on change 1 (the `FOUR` change) through the gutter button `diff-stage-block` → `scm::show(Rev::Index)` == `"1\n2\n3\nFOUR\n"`; open the Staged entry → second tab `"a.rs (Index)"`, both its views not editable; existing editor diff button on an editor tab of `a.rs` opens/raises the `(Working Tree)` tab instead of swapping its content.
- [ ] **Step 2: Run** `dbus-run-session -- xvfb-run -a cargo test --test interactions diff_tab_ -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement.**
  - `Doc::new` in diff mode builds the editor `view` as today but places it in the `DiffView` (unparent from the edit page) and makes the content stack show `"split"`; `IndexWorking`/`NewFile` load the file through the existing `load` path (size, binary, encoding checks, disk watch, autosave unchanged), then fetch `scm::show(Index)` (or `None` for `NewFile`, falling back to `Rev::Head` when not in the index) on a worker and call `set_base`; `HeadIndex` fills the right buffer from `show(Index)`, sets the view non-editable, hides Save, base = `show(Head)`.
  - `buffer.connect_changed` → `diff.rediff()` (only in `IndexWorking`/`NewFile`).
  - Gutter: a `sourceview5::GutterRenderer` on the right view draws a 3 px coloured bar per changed line; on pointer motion over a change it shows two small buttons (`diff-revert-block` ↶, `diff-stage-block` + or `diff-unstage-block` − in `HeadIndex`) in a `gtk4::Popover`-free overlay positioned at the change's first line. Stage block: `apply_change(index_text, right_text, &diff, i)` → `scm::set_index_text` → refresh panel. Unstage block: `revert_change(head_text, index_text, &diff, i)` → `set_index_text`.
  - Toolbar Stage file / Unstage file button visible in diff mode; calls `scm::stage` / `scm::unstage`.
- [ ] **Step 4: Run** → PASS; also re-run `project_file_links_open_an_editor_tab_at_the_location` (editor tabs unchanged). fmt + clippy. Leave uncommitted.

### Task 9: Source Control page in the right panel (list, actions, refresh)

**Files:**
- Create: `src/ui/scm_panel.rs`
- Modify: `src/ui/project_files.rs` (Explorer | Source Control switch, body stack, badge, `follow`), `src/ui/mod.rs` (`mod scm_panel;`, refresh hooks, `"source-control"` action), `src/ui/style.css` (`.scm-*`)
- Test: `tests/interactions.rs`

**Interfaces:**
- Consumes: `scm::{status, stage, unstage, discard, Repo, Entry, Group}`, `editor::open_diff`, `file_icons::for_path`, `Mark::css_class`, `motion::{segmented, crossfade, enter, once}`.
- Produces:
  - `pub(super) struct ScmPanel { pub root: gtk4::Box, … }`; `pub(super) fn new(app: &AppRc, workspace: WorkspaceId, view_tree: bool, confirm_discard: bool) -> Rc<ScmPanel>`; `pub(super) fn set_root(self: &Rc<Self>, dir: &Path)`; `pub(super) fn refresh(self: &Rc<Self>)` (request-counter, drops stale results); `pub(super) fn count(&self) -> usize`; `pub(super) fn focus_message(&self)`.
  - `project_files::Panel`: `pub(super) fn show_page(&self, page: &str /* "explorer" | "scm" */)`; `pub(super) scm: Rc<ScmPanel>`.
  - `pub fn show_source_control(app: &AppRc)` (opens the panel on the "scm" page and focuses the message box) — the `"source-control"` action.
  - Widget names: `panel-switch-explorer`, `panel-switch-scm`, `scm-badge`, `scm-group-merge`, `scm-group-staged`, `scm-group-changes`, rows `scm-row-<rel>`, hover buttons `scm-stage`, `scm-unstage`, `scm-discard`, `scm-open-file`, `scm-message`, `scm-state` (empty/error label).

- [ ] **Step 1: Write the failing test** `source_control_lists_groups_stages_and_opens_diffs` (temp repo as workspace folder): files staged `config.rs`, modified `gitfiles.rs`, untracked `new.rs`, deleted `old.rs` → after `show_source_control`, `scm-badge` reads `"4"`, `scm-group-staged` has 1 row, `scm-group-changes` 3 rows, `old.rs` row label struck through (`.scm-deleted`); click `scm-stage` on `gitfiles.rs` → after pump it is under Staged and `git diff --cached --name-only` lists it; single click on `new.rs` row → shown tab `"new.rs (Working Tree)"` italic; discard on `gitfiles.rs` after unstaging with `confirm_discard = false` → working file equals HEAD; a workspace folder outside any repo → `scm-state` text `"Not a git repository"` and `scm-badge` hidden; `Ctrl+Shift+G` (xdotool) shows the scm page with `scm-message` focused.
- [ ] **Step 2: Run** `dbus-run-session -- xvfb-run -a cargo test --test interactions source_control_lists -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement.**
  - Panel header: replace the "Project Explorer" title with a `motion::segmented` pair (folder icon + "Explorer", branch icon + "Source Control" + badge pill); body = `gtk4::Stack` (`motion::crossfade`) pages `"explorer"` (today's path label, tools, tree/results) and `"scm"`.
  - ScmPanel content top-down: title row (`"Source Control"`, Commit ✓, Refresh, Tree/List toggle, ⋯ menu — wired in Task 10), branch line, message box + commit split button (Task 10), then foldable groups in order Merge Changes, Staged Changes, Changes (hidden when empty), each a header (chevron rotates 180 ms, title, count pill, hover Stage All/Unstage All/Discard All) and a `gtk4::ListView` of rows: file icon, name, dim folder (List) or folder rows (Tree), hover actions, coloured letter.
  - Keyboard: Enter = open pinned, Space = stage/unstage, Delete = discard. Right-click menu: Open Changes, Open File, Stage/Unstage, Discard, Reveal in Explorer (switch page + `follow(path)`), Copy Path.
  - Discard: confirm with an `adw::AlertDialog` ("Discard changes in <name>?" / "This can't be undone." for tracked; "Move <name> to the Trash?" for untracked) unless `confirm_discard` is false; untracked → `gio::File::trash`.
  - Refresh triggers: page shown, file saved (existing `refresh_git_if_shown` path), agent turn finished (`ui/mod.rs` ~1790), window focus-in, after every scm write, and a `gio::FileMonitor` on `<top>/.git/index`, `<top>/.git/HEAD`, `<top>/.git/refs` (directory monitor), debounced 300 ms. `gitdir` from `git rev-parse --git-dir` for worktrees.
  - Row moves between groups use `motion::once(row, "scm-row-enter", 180)`.
- [ ] **Step 4: Run** → PASS. fmt + clippy. Leave uncommitted.

### Task 10: Commit box, Commit split button, remote actions

**Files:**
- Modify: `src/ui/scm_panel.rs`, `src/ui/style.css` (`.commit-split`)
- Test: `tests/interactions.rs`

**Interfaces:**
- Consumes: `scm::{commit, remote, RemoteOp, stash, undo_last_commit, command_line, GitError}`, `Config.git.smart_commit`, app's "new terminal tab in workspace running a command" (use the existing launcher path that starts a command in a new tab, as the "Sign in to another account…" usage action does).
- Produces: widget names `scm-commit`, `scm-commit-menu`, `scm-smart-dialog`, `scm-error`, `scm-run-in-terminal`, `scm-sync`.

- [ ] **Step 1: Write the failing test** `commit_box_commits_with_the_keyboard_and_asks_when_nothing_is_staged`: placeholder text is `"Message (Ctrl+Enter to commit on 'main')"` on Linux (`⌘Enter` on macOS via `config::PRIMARY_KEY`); `scm-commit` insensitive while the message is empty; with one staged file type `"Fix parser"` + Ctrl+Return → `git log -1 --format=%s` == `"Fix parser"`, message box empty, Staged group gone; with nothing staged and `smart_commit = "ask"`, Commit → `scm-smart-dialog` appears; choosing "Stage All & Commit" commits every change; with `smart_commit = "never"` → toast `"There are no staged changes to commit."` and no commit; Push to an unreachable remote → `scm-error` visible with text starting `"Push failed"` and no `scm-run-in-terminal`; calling the panel's `show_error(op, err)` with `GitError { needs_terminal: true, .. }` for `RemoteOp::Push` shows `scm-run-in-terminal`, and clicking it opens a new terminal tab whose title contains `git push`.
- [ ] **Step 2: Run** `dbus-run-session -- xvfb-run -a cargo test --test interactions commit_box_ -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement.**
  - Message box: `gtk4::TextView` (wrap word-char) in a framed `ScrolledWindow` growing from 1 to 6 lines; placeholder as an overlay label hidden when the buffer is non-empty; dim `N` counter past 50 chars on the first line, warning colour past 72. Key controller: primary + Return → commit.
  - Split button: accent "✓ Commit" + caret `gtk4::MenuButton` with `gio::Menu`: Commit (`Ctrl+Enter`/`⌘Enter` accel label), Commit (Amend), Commit & Push, Commit & Sync. Amend with an empty message reuses `git log -1 --format=%B`.
  - Smart commit: `adw::AlertDialog` "Stage all changes and commit?" with responses Cancel / Always / Stage All & Commit; "Always" writes `smart_commit = "always"` through the existing config save path.
  - Branch line: branch (or short sha when detached), `→ upstream`, `↑a ↓b` sync button (`RemoteOp::Sync`), spinner while any write runs; buttons insensitive meanwhile.
  - ⋯ menu: Pull, Push, Fetch, Stash, Pop Stash, Commit (Amend), Undo Last Commit (confirm dialog).
  - Errors: an inline card under the branch line (`scm-error`): message, "Details" expander with `detail`, "Run in terminal" when `needs_terminal`, which opens a new terminal tab in the workspace running `command_line(op)` in the repo top. Success → app toast (`app.toast`) e.g. `"Committed 2 files · 3f9a1c2"`, `"Pushed to origin/main"`.
- [ ] **Step 4: Run** → PASS. fmt + clippy. Leave uncommitted.

### Task 11: Settings page, command palette, explorer entry

**Files:**
- Modify: `src/ui/settings.rs` (page `PAGE_SCM` "Source Control", nav after Editor, search entries), `src/ui/mod.rs` (palette commands), `src/ui/project_files.rs` (row context menu "Open Changes")
- Test: `src/ui/settings.rs` existing search test style; `tests/interactions.rs`

**Interfaces:**
- Consumes: `Config.git`, `show_source_control`, `editor::open_diff`, `ScmPanel` actions.
- Produces: palette entries `"Open Source Control"`, `"Commit"`, `"Stage All Changes"`, `"Pull"`, `"Push"`, `"Next Change"`, `"Previous Change"`.

- [ ] **Step 1: Write the failing tests:** settings search for `"smart commit"` returns `"Source Control › Commit"`; for `"hide unchanged"` returns `"Source Control › Diff"`; GUI: toggling "Hide unchanged regions" off in Settings re-renders an open diff tab without fold bars; explorer row context menu of a modified file has "Open Changes", which opens `"<name> (Working Tree)"`; palette "Next Change" steps the shown diff.
- [ ] **Step 2: Run** the settings unit test and `… --test interactions settings_source_control -- --test-threads=1` → FAIL.
- [ ] **Step 3: Implement.** Page groups: "Commit" (Smart commit combo Ask/Always/Never, Confirm before discarding switch), "Diff" (Diff layout combo Auto/Side by side/Inline with subtitle "Auto switches to inline below 800 px", Hide unchanged regions, Ignore trim whitespace), "Changes list" (View combo List/Tree). Changes apply live to open panels and diff tabs.
- [ ] **Step 4: Run** → PASS. fmt + clippy. Leave uncommitted.

### Task 12: Docs and full verification

**Files:**
- Modify: `README.md` (feature section; "Keyboard shortcuts" table rows for Show Source Control, Next/Previous change, commit key; macOS paragraph with ⌘⇧G and ⌘Enter), `docs/ARCHITECTURE.md` (`textdiff`, `scm`, `diff_view`, `scm_panel`), `docs/CONFIGURATION.md` (if not done in Task 5), `docs/RELEASE_NOTES.md` (Unreleased entry), `docs/PACKAGING.md` (git as recommended dependency, if absent)

- [ ] **Step 1:** Write the docs; no code changes.
- [ ] **Step 2: Linux checks** — all must pass:
  - `cargo fmt --check`
  - `cargo clippy --all-targets -- -D warnings`
  - `cargo test --lib --bins`
  - `dbus-run-session -- xvfb-run -a cargo test --test e2e --test interactions -- --test-threads=1` (expect the ~25 s first-window stall; compare any failure with HEAD before blaming this work).
- [ ] **Step 3: macOS compile check** — `PKG_CONFIG_ALLOW_CROSS=1 CARGO_TARGET_DIR=target/macos-check CC_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/cc AR_aarch64_apple_darwin=$PWD/target/macos-check/fake-toolchain/ar cargo clippy --target aarch64-apple-darwin --all-targets -- -D warnings` → no errors.
- [ ] **Step 4: Manual run on Linux** (`/run`): open this repo as a workspace, compare with the mockup boards: hatched fillers aligned, char highlights, fold bars, ruler, smooth F7 jump, inline below 800 px, light and dark theme, stage/commit in a scratch clone (not this repo).
- [ ] **Step 5: Report** per platform: Linux — what ran and passed; macOS — compile check only, UI (⌘ keys, Trash, FileMonitor via FSEvents/kqueue, keychain push) needs a manual check on a Mac; CI `macos` job runs on push. Leave everything uncommitted.
