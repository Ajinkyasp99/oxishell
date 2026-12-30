# Code suggestions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A VS Code-like list of names while typing in editor tabs, from the language servers or the words of the file.

**Architecture:** `src/completion.rs` (GTK-free) matches, orders and collects words. `lsp::service` gains `complete` and `details`.
`ui::code_suggest` is one `CompletionProvider` for GtkSourceView's popup, plus the download bar.

**Tech Stack:** Rust 1.87, GTK 4.14, GtkSourceView 5.12 (`sourceview5` 0.9.1), Pyright 1.1.414, TypeScript 7.1.2. No new crates.

**Spec:** docs/superpowers/specs/2026-12-30-code-suggestions-design.md

## Global Constraints

- Never commit or push: the user commits. Tasks end with their checks passing.
- The working tree holds the uncommitted bracket colours: build on it, revert nothing.
- `rust-version` stays 1.87. No OS-specific calls; the shortcut goes in both tables, with a test for each.
- Nothing downloads without a click on **Download**. Nothing blocks the window's thread: servers and word scans run on `gio::spawn_blocking`.
- Ctrl+Space acts only in an editor tab; elsewhere the key goes on to the program.

## Review Focus

- Fast typing while the first answer takes seconds: the list matches what is typed now, and nothing is inserted twice (Task 3).
- Enter at the end of a finished word or line: a new line, not a suggestion (Task 3).
- A large project: key presses do not each scan the whole folder (Task 2).
- Autosave, or an agent rewriting the file, while the list is open: no wrong insert, no crash (Task 3).
- Emoji or accents before the cursor: the right letters are replaced (Tasks 2 and 3).

### Task 1: Matching and words — `src/completion.rs`, `src/lib.rs`

**Produces:**

```rust
pub enum Kind { Function, Variable, Class, Keyword, Property, Module, Word }
pub struct Item { pub label: String, pub insert: String, pub kind: Kind, pub sort: String, pub raw: serde_json::Value } // raw: Null for words
pub struct Match { pub score: (u32, u32, u32), pub at: Vec<usize> } // letters skipped, start after leading `_`, letters in another case; char indexes
pub fn matches(label: &str, typed: &str) -> Option<Match>;
pub fn rank(items: &[Item], typed: &str) -> Vec<(usize, Match)>; // by score, sort, label; at most MAX_SHOWN = 200
pub fn words(text: &str, cursor: usize) -> Vec<Item>;            // cursor in characters; its own word is left out
```

The first typed letter must be at a word start (start of the label, after `_`, or a capital after a small letter); try each such start and keep
the lowest score. `rank` returns nothing when its only result equals `typed`. `words`: `[A-Za-z_]`-like Unicode words of 3+ letters, each once, in order of appearance.

- [ ] Tests:
  - `order_of_the_recording`: Pyright's `sort` values (`08.9999.break`, `12.9999.…`); `br` → `break breakpoint broken BrokenPipeError bytearray
    BufferError BytesWarning BlockingIOError BaseExceptionGroup`; `va` → `value vars ValueError`; `s` → `__setattr__ __sizeof__ __str__
    __subclasshook__ __init_subclass__`; `se` → `__setattr__ __sizeof__`.
  - `letters_start_at_a_word`: `rr` does not match `array`; `gI` matches `getItem` at `[0, 3]`; empty `typed` matches all, in `sort` order.
  - `a_finished_word_offers_nothing`: `["value"]` with `value` → empty; `["value", "values"]` → both.
  - `words_of_a_file`: no duplicates, no `ab`, no `123`, `größe` whole, the half-typed word at the cursor out unless it occurs elsewhere.
- [ ] `cargo test --lib completion::` fails to compile. Implement; it passes.

### Task 2: Asking the servers — `src/lsp/{client,service,wire}.rs`, `tests/fixtures/fake-lsp.js`, `tests/lsp_real.rs`

**Consumes:** Task 1. **Produces:**

```rust
impl Service {
    pub fn complete(&self, q: &Query) -> Result<(Vec<Item>, bool), Error>; // bool: complete, no need to ask again for more letters
    pub fn details(&self, q: &Query, raw: &Value) -> Result<Option<Hover>, Error>; // completionItem/resolve
}
pub fn completion(result: &Value, word_start: usize) -> (Vec<Item>, bool); // wire.rs; word_start in UTF-16 units
```

- `Query.col` is the cursor and `Query.name` the letters typed so far.
- `initialize` announces `completion`: `snippetSupport: false`, `documentationFormat: ["markdown", "plaintext"]`, `resolveSupport` for `documentation` and `detail`.
- Settings: `python.analysis.autoImportCompletions: false`; `suggest.autoImports: false` under `js/ts`, `typescript` and `javascript`.
- `insert` is `textEdit.newText`, else `insertText`, else `label`. Drop items with `additionalTextEdits`, `insertTextFormat: 2`, or an edit starting before `word_start`.
- LSP kinds: 2 3 4 Function; 7 8 13 22 25 Class; 14 Keyword; 5 10 20 Property; 9 17 19 Module; 1 Word; the rest Variable.
- Details: `detail` is the signature, `documentation` goes through the parser of `wire::hover`; a plain-text one becomes the docs.
- `ask` takes the longest age of the project's snapshot it accepts: zero for `go` and `hover`, 5 s for the two new calls. `Running` records when it last looked.

- [ ] Extend the fake server: `textDocument/completion` lists the names defined in its files that start with the typed letters (`isIncomplete: true`), after `obj.`
  `alpha` and `beta`, plus one item with `additionalTextEdits` and one whose edit starts before the word; `completionItem/resolve` adds a documentation.
- [ ] Tests: `suggestions_of_a_server` (kinds, dropped items, `complete` false, details; the same behind `/* 😀 */`);
  `typing_does_not_scan_the_project`: a file added on disk is unknown to a second `complete` at once and known to `go`; `every_completion_shape`
  (null, array, list, `textEdit`, `InsertReplaceEdit`); settings for both languages.
- [ ] `lsp_real`: in Python `broken.` has `count` and `index`, `br` has `break`, `breakpoint`, `broken`; in TypeScript `items.` has `push`; a function defined
  only in another, unimported file is offered in neither.
- [ ] Implement. `cargo test --lib lsp::` and `cargo test --test lsp_real -- --ignored` (network, about 5 s) pass, run side by side.

### Task 3: The list — `src/ui/code_suggest.rs`, `src/ui/{editor,mod,code_nav,code_colours,settings,icons}.rs`, `src/config.rs`, `style.css`, `data/icons/`

**Consumes:** Tasks 1 and 2; `code_nav::Question` becomes `pub(super)`. **Produces:**

```rust
pub(super) fn attach(app: &AppRc, doc: &Rc<Doc>);  // Mode::Edit only
pub(super) fn show_or_details(app: &AppRc);        // the action "suggest"
pub(super) fn is_open(doc: &Doc) -> bool;
pub(super) fn apply(app: &AppRc);                  // switch or shortcut changed: every open doc
```

- `config::Editor::suggestions: bool` = true. Action `suggest`, "Show suggestions", `<Ctrl>space` in **both** tables; in the "only in an editor tab" list of `ui/mod.rs`.
- Provider: glib subclass implementing `CompletionProvider`; implement every method (the bindings' `parent_*` defaults call missing C functions). `is_trigger`: `.`
  in the three server languages. `key_activates`: false. `page_size` 9, `select_on_show`, `remember_info_visibility`.
- `populate_future` returns an empty list when the view is read-only, the switch is off, `Doc::is_replacing()`, the typed word starts with a digit, or the character before
  the word is in context class `comment` or `string`. Else server names, or `words` without a server. A `.` alone gives words nothing.
- `refilter` ranks the known items at once with `set_proposals_for_provider`. It asks again if the answer was incomplete; one question per tab at a time, and the
  newest text is asked next. An answer is ranked against the word at that moment and dropped if the word's start moved.
- `activate` replaces the word's bounds with `insert` in one user action; letters after the cursor that end the name are not doubled (`va|ue` + `value` → `value`).
- Cells: Icon is a `gtk4::Image` with a CSS class per kind; TypedText has bold `Match::at`; Details is the two labels of the hover box, filled by `details` for
  the row still selected. Seven new `oxishell-suggest-*-symbolic` icons through `icons.rs`.
- Details: the popup is the view's child of type `GtkSourceCompletionList`; toggle its `show-details` property. Not found: do nothing.
- Esc with the list open closes only the list, not a highlighted block.

- [ ] GUI tests in `tests/interactions.rs`, prefix `suggest_`, with the fake server where `node` exists:
  - `suggest_while_typing`: a letter opens it; Down and Enter insert; one Ctrl+Z restores; Tab and a click insert; Esc closes and the next Esc is free.
  - `suggest_after_a_dot_and_details`: `obj.` lists `alpha beta`; Ctrl+Space shows the documentation, stays for the next list, and hides again.
  - `suggest_keeps_enter_and_tab`: `value` fully typed + Enter adds a line; without a list Tab indents; in a terminal Ctrl+Space reaches the program.
  - `suggest_not_everywhere`: comment, string, `12`, read-only library file, diff tab, `.md`, `.txt`, switch off: no list. `f"{na` in Python: a list.
  - `suggest_words_in_other_languages`: a `.rs` file; `é😀` earlier on the line; a word in the middle of a name.
  - `suggest_survives_slow_answers`: a server that waits 1 s: typing `helper` meanwhile leaves exactly `helper`; closing the tab then does not crash.
  - `suggest_with_autosave_and_agents`: autosave leaves the list open; a rewrite on disk closes it and the text is the new file's.
- [ ] Unit tests: `suggest` is `<Ctrl>space` in both tables and used once in each; the switch defaults to on and round-trips.
- [ ] Implement; `cargo test --test interactions suggest_` under Xvfb passes. Compare screenshots, dark and light, with the mockup.

### Task 4: The download bar — `src/ui/code_nav.rs`, `src/ui/code_suggest.rs`, `src/ui/editor.rs`

**Consumes:** Task 3. **Produces:** `code_nav::download(app: &AppRc, lang: Lang, then: impl FnOnce(&AppRc) + 'static)`, taken out of `set_up`, which uses it too.

- A bar (`suggest-setup`) between path bar and text: "Suggestions for Python need Pyright 1.1.414 (about 40 MB, from the npm registry)." **Download**, **Not now**. While
  downloading: "Downloading…" and no buttons. Without npm: "Suggestions for Python need Node.js, which was not found." and **Not now**.
- It appears when the first letter typed in that language finds no server, in the shown tab only; "Not now" hides it in all tabs until restart. A finished
  download, from here or from Go to definition, hides it, and the next letter uses the server. A failed one shows the toast and the buttons again.

- [ ] GUI tests, prefix `suggest_setup_`: opening a file shows no bar, typing does, with words in the list; "Not now" holds in a second Python tab while a
  JavaScript tab still asks; Download with a fake `npm` ends with server names; a failing `npm` brings the buttons back; without `npm` only "Not now".
- [ ] Implement; `cargo test --test interactions suggest_setup_` and `definition` pass.

### Task 5: Documents and the full check

- [ ] README (features, shortcut table with the macOS paragraph, the note on what downloads), `docs/CONFIGURATION.md`, `docs/ARCHITECTURE.md`, `docs/RELEASE_NOTES.md`, and the
  comments in `src/config.rs` that name Go to definition as the only download.
- [ ] Linux: `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings`; `cargo test --lib --bins`; both GUI suites with `--test-threads=1` in each shard, shards on
  separate displays side by side.
- [ ] macOS compile check from CLAUDE.md. It cannot run or link: the list, ⌃Space and the bar on a Mac are checked by hand, and the report says so.
- [ ] Try it in the running app with the real Pyright: `br`, `broken.`, `broken.se`, fast typing in a large project. Report the measured delay.
