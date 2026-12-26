# Go to definition Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ctrl/⌘+click and F12 jump to definitions in Python and JS/TS editor tabs, with hover, uses and go back.

**Architecture:** `src/lsp/` is a GTK-free, blocking language-server client. `ui::code_nav` calls it from
worker threads and does the pointer, popovers, setup dialog and history. Jumps open through `ui::editor::open`.

**Tech Stack:** Rust, GTK4, GtkSourceView 5, serde_json; Pyright 1.1.414, TypeScript 7.1.2 (via npm). No new crates.

**Spec:** docs/superpowers/specs/2026-12-24-go-to-definition-design.md

## Global Constraints

- Never commit or push: the user commits. Tasks end with their checks passing.
- Linux and macOS: no `/proc` or X11 in shared code; shortcuts in both tables with tests.
- No download without the user's yes; `npm ci --ignore-scripts --no-audit --no-fund`.
- Never run an interpreter found in the project folder; only an activated or configured one.

## Review Focus

- A name after emoji or accents on the same line: the right name is found (UTF-16), test in Task 1.
- The server dies or hangs: the jump reports it, the next one starts a new server, test in Task 2.
- A target that no longer exists, is over 1 MiB, or shorter than reported: message or clamped, no panic, Task 1/4.
- Ctrl+click on a space, comment or keyword: the normal click still works / "No definition found", Task 4.
- Closing the tab or workspace while a lookup runs: nothing opens and nothing crashes, Task 4.

### Task 1: Protocol helpers — `src/lsp/{mod,wire}.rs`

**Produces:** `Lang::{Python, TypeScript}`; `lang_of(&Path) -> Option<(Lang, &'static str)>`;
`wire::{read_message, write_message, uri_of, path_of, to_utf16, from_utf16, locations, tidy, hover}`;
`Target { path, line, col, end_col, text }` (1-based, characters).

- [x] Tests: framing round trip and garbage; URIs with spaces, `%` and non-ASCII; UTF-16 both ways with `é` and `😀`;
  `Location`, `Location[]`, `LocationLink[]`; stub and `module.exports` dropping; Pyright and TypeScript hover text.
- [x] Implement; `cargo test --lib lsp::` passes.

### Task 2: Client and service — `src/lsp/{client,service}.rs`

**Produces:** `Client::start(argv, root, settings) -> Result<Client, String>`, `request(method, params, timeout)`,
`sync(&[Open])`, `files_changed(..)`; `Service::{hover, go, stop_idle, stop_all}` taking a `Query`.

- [x] Tests against `tests/fixtures/fake-lsp.js`: definition, own definition → uses, configuration answered, a dead
  server is replaced, a silent one times out, idle servers stop.
- [x] Implement.

### Task 3: Install, project root, Python — `src/lsp/{install,project}.rs`, `paths.rs`, `shellint.rs`, `config.rs`

**Produces:** `paths::data_dir()`; `install::{installed, install, find_tool}`; `project::{root_of, Snapshot, is_library}`;
`project::python_env(..) -> PythonEnv`; env file line 4 = full environment path; `editor.python_path`;
actions `go-to-definition` (F12 both) and `go-back` (`<Ctrl><Alt>minus` / `<Ctrl>minus`).

- [x] Tests: root rules (repo, no repo, `$HOME`), snapshot changes, environment order, no project interpreter is run,
  nvm lookup picks the newest, bash/zsh report the path, shortcut values per table.
- [x] Implement.

### Task 4: Editor — `src/ui/code_nav.rs`, `editor.rs`, `mod.rs`, `settings.rs`, `style.css`

- [x] GUI tests with the fake server (real pointer): Ctrl hover underlines and shows the box; Ctrl+click jumps with
  the name selected; library file is read-only; several results list; go back; F12 in a terminal reaches it.
- [x] Implement.

### Task 5: Real servers, docs, checks

- [x] `tests/lsp_real.rs`, ignored by default: installs both servers and checks the recording's jumps.
- [x] README, CONFIGURATION, ARCHITECTURE, RELEASE_NOTES, network statement.
- [x] fmt, clippy, unit tests, GUI suites, macOS compile check. macOS by hand: not possible here, say so.
