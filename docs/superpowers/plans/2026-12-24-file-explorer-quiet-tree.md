# File explorer "Quiet tree" implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Replace the Project Explorer's tree with Design 1 "Quiet tree".

**Architecture:** GTK-free rules live in `src/filetree.rs` and `src/trash.rs`. `src/ui/file_tree.rs` is one
reusable tree (rows, git marks, pinned parents, in-place editing) used for the project and for name
results; `src/ui/slide.rs` draws its motion. `src/ui/project_files.rs` keeps the panel and the actions.

**Tech stack:** gtk4 0.9 (4.14), libadwaita 0.7, gio file monitors, Objective-C runtime on macOS for the trash.

**Spec:** `docs/superpowers/specs/2026-12-24-file-explorer-quiet-tree-design.md`

## Global constraints

- Never commit; the owner commits. No new crates.
- Linux and macOS; OS-specific code behind `cfg(target_os)`.
- Panel sizes are in `em` or listed in `zoom::PANEL_PX`. Motion obeys `gtk-enable-animations`.
- Names tests use stay: `project-tree`, `project-find`, `project-find-contents`, `project-results`,
  `project-collapse`, `project-close`, `panel-switch-*`.

## Review focus

1. A file name with control characters sent to an agent → refused (Task 1).
2. A new name that exists, or escapes the folder (`../x`) → refused, nothing replaced (Task 1).
3. Files changing on disk while a name is being typed → the entry and its text stay (Task 4).
4. Trashing a folder that holds a file with unsaved edits → refused (Task 5).
5. A folder with thousands of entries opened with animation on → no stall (Task 3).

## Tasks

- [x] **1. `src/filetree.rs`** — `list_dir(dir, keep) -> io::Result<Vec<Entry>>`, `natural_cmp`, `pinned`,
  `check_name`, `create`, `rename`, `match_tree`, `agent_reference`. Unit tests for each.
- [x] **2. `src/trash.rs`** — `trash(path) -> Result<Trashed, String>`, `Trashed::restore()`.
  Tests: `.trashinfo` decoding, restore never replaces a file. `gitfiles::Status::changed_under`.
- [x] **3. `src/ui/slide.rs`** — `SlideFrame::rows_changed(pos, removed, added)`.
- [x] **4. `src/ui/file_tree.rs`** — rows, guides, hover actions, pinned parents, editing, live folders.
- [x] **5. `src/ui/project_files.rs`** — header, find field, project row, menu, keys, send, trash, rename;
  `editor.rs`: move or close the tabs of a renamed or trashed path.
- [x] **6. Styles, zoom, icons** — `style.css`, `zoom::PANEL_PX`.
- [x] **7. GUI tests** in `tests/interactions.rs`: update the explorer tests; add new file, rename,
  trash + undo, live change, pinned parents, name filter, grouped results, send to agent.
- [x] **8. Docs and checks** — README, `docs/ARCHITECTURE.md`, `docs/PERFORMANCE.md`; every check in
  CLAUDE.md; screenshots against the mockup in a dark and a light theme.
