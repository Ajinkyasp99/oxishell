# Bracket colours Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Brackets, block guides, JSX tags, Python keywords and variables coloured in editor tabs, plus highlight block and dim the rest.

**Architecture:** `src/syntax.rs` is GTK-free: it parses a text with tree-sitter and returns marks, guides and scopes in
character offsets. `ui::code_view` is a GtkSourceView subclass that draws under the text. `ui::code_colours` parses on a worker
thread, tags the lines in sight, and handles the cursor, clicks and keys. Colours come from `Theme::code_colours`.

**Tech Stack:** Rust 1.87, GTK 4.14, GtkSourceView 5; new crates `tree-sitter` 0.25, `tree-sitter-python` 0.25,
`tree-sitter-javascript` 0.25, `tree-sitter-typescript` 0.23.

**Spec:** docs/superpowers/specs/2026-12-30-bracket-colours-design.md

## Global Constraints

- Never commit or push: the user commits. Tasks end with their checks passing.
- Copy nothing from the intellij-rainbow-brackets repository; its name appears in no code, setting or user document.
- `rust-version` stays 1.87: tree-sitter stays on 0.25 (0.27 needs 1.90).
- Linux and macOS: no OS-specific calls in this feature; shortcuts in both tables, with a test for each table.
- Colouring never emits an edit: no undo step, modified flag or autosave.
- Diff tabs stay as they are.

## Review Focus

- A half-typed bracket near the top of a file: colours further down do not change (Task 1).
- Accents, emoji, tabs, `\r\n` and U+2029 before a bracket: the right character is coloured (Tasks 1 and 3).
- A file an agent rewrites on disk, or a tab closed, while a parse runs: no stale colours, no crash (Task 3).
- Minified code on one line: opens at once, uncoloured (Tasks 1 and 3).
- Themes with two near-identical ANSI colours, or a gradient background: depths stay distinct and readable (Task 2).

### Task 1: Reading the code — `src/syntax.rs`, `src/lib.rs`, `Cargo.toml`

**Produces** (offsets are characters, end exclusive):

```rust
pub enum Grammar { Python, JavaScript, TypeScript, Tsx }
pub fn grammar_of(path: &Path) -> Option<Grammar>;      // from lsp::lang_of; .js and .jsx both use JavaScript
pub enum MarkKind { Bracket, Tag, Keyword, Variable }
pub struct Mark { pub start: u32, pub end: u32, pub kind: MarkKind, pub colour: usize } // depth, or the name's number
pub struct Guide { pub open: u32, pub first: u32, pub last: u32, pub depth: usize }     // open: offset of the opening line's first text; lines from 0
pub struct Scope { pub start: u32, pub end: u32, pub depth: usize }
#[derive(Default)] pub struct Structure { pub marks: Vec<Mark>, pub guides: Vec<Guide>, pub scopes: Vec<Scope> } // marks sorted by start
#[derive(Default, Clone)] pub struct Names(HashMap<String, usize>);                     // numbers handed out in order of first sight
pub fn read(grammar: Grammar, text: &str, names: &mut Names) -> Structure;
pub const MAX_LINE: usize = 5_000;
impl Structure {
    pub fn scope_at(&self, at: u32, level: usize) -> Option<Scope>; // start <= at <= end, smallest first; level past the last = the last
    pub fn guide_at(&self, line: u32) -> Option<usize>;             // innermost with first-1 <= line <= last
    pub fn shift_lines(&mut self, line: u32, delta: i32);           // moves guide lines after `line` until the next read
}
```

Walk with a `TreeCursor`, never recursion. Skip `is_missing()` nodes. `<` and `>` count only under `type_arguments` and
`type_parameters`; tags are `jsx_opening_element` / `jsx_closing_element`, and `jsx_self_closing_element` is a pair by itself. First
match pairs, then compute depth from the matched ones. A tag marks `<name` and `>`, not its attributes. Lines are counted as
GtkTextBuffer does (`\n`, `\r`, `\r\n`, U+2029).

- [ ] Tests, each asserting `(text, kind, colour)` lists from a small helper:
  - `brackets_by_depth`: `f([1], {2: (3)})` → `(`0 `[`1 `]`1 `{`1 `(`2 `)`2 `}`1 `)`0.
  - `strings_comments_and_regexes_are_not_code`: `"(" # [` in Python and `/[(]/` in JS give no bracket marks; f-string `{}`
    and `${ }` do.
  - `generics_but_not_less_than`: `Map<string, Array<T>>` → depths 0 and 1; `a < b && c > d` → none.
  - `an_unclosed_bracket_changes_nothing_after_it`: marks after line 1 of `x = (1\n` + S equal those of `x = 1\n` + S, shifted;
    the same for a stray `)`.
  - `jsx_tags_match`: nested, `<br/>`, `<>…</>`, `<a.b>`, a tag inside `{}` and an unclosed `<li>`.
  - `python_keywords_follow_their_block`: `if/elif/else`, `try/except/else/finally`, `match/case`, `async def`, `with`, `while`;
    not `for` or `if` in a comprehension or a conditional expression.
  - `variables`: every binding form in the spec, each exclusion, and a second `read` with the same `Names` keeps numbers
    after a new name is added at the top.
  - `guides`: Python block with a leading comment, a one-line `if x: y` (none), a signature over several lines, `foo(({` (one),
    `} else {`, CRLF.
  - `scopes`: grows call → list → `if` → `def`; a decorated function starts at `@`; the end of the last line counts.
  - `extremes`: empty text, 20,000 nested brackets, a line of 5,001 characters → empty `Structure`, `é😀(` → offset 2.
- [ ] Run `cargo test --lib syntax::`: fails to compile. Implement; it passes.

### Task 2: Colours and settings — `src/theme.rs`, `src/config.rs`

**Produces:** `pub struct CodeColours { pub depth: [Rgb; 5], pub names: [Rgb; 7], pub dim: Rgb }`; `Theme::code_colours(&self) -> CodeColours`;
`config::CodeColors { brackets, guides, jsx_tags, keywords, variables: bool }` as `Editor::colors`; actions `highlight-block`
("Highlight block") and `dim-outside-block` ("Dim outside block").

- `depth`: slots 3, 5, 6, 2, 4 of `vivid_palette()`, bright on a dark background, normal on a light one.
- `names` on dark: `#f0a6a0 #a8d08d #8fc7f0 #e3b7ee #e8cf86 #86d6cb #c0b6f5`; on light: `#a33a32 #3d6e1f #14608f #83389a #7a5a00 #0b6b62 #5747a8`.
- `dim`: 34% of the way from the background to the foreground. Backgrounds use `background.average()`.

- [ ] Tests: over every built-in theme and both defaults, each `depth` and `names` colour has contrast ≥ 3.2, and neighbouring
  depths (4 and 0 included) differ by ≥ 40 in RGB distance; a theme with equal yellow and magenta still passes; config defaults all
  true, `[editor.colors]\nvariables = false` parses and round-trips, an unknown key is refused; F8 and `<Shift>F8` in **both** tables.
- [ ] Implement; `cargo test --lib theme:: config::` run as two parallel commands, both pass.

### Task 3: Colours and guides in the editor — `src/ui/code_view.rs`, `src/ui/code_colours.rs`, `src/ui/editor.rs`, `src/ui/mod.rs`

**Consumes:** Tasks 1 and 2. **Produces:**

```rust
// code_view.rs: glib subclass "OxiCodeView" of sourceview5::View
impl CodeView { pub fn new(buffer: &sourceview5::Buffer) -> Self; pub fn set_under_text(&self, draw: impl Fn(&gtk4::Snapshot) + 'static); }
// code_colours.rs
pub(super) struct Colours;                                    // held by Doc in a OnceCell, like `link`
pub(super) fn attach(app: &AppRc, doc: &Rc<Doc>);             // Mode::Edit and grammar_of(path) only
pub(super) fn restyle(app: &AppRc);                           // theme or switches changed: every open doc
```

- `CodeView` overrides `snapshot_layer`: parent first, then `draw` for `BelowText` (buffer coordinates). `Doc::new` builds it for every tab.
- Reading: 50 ms after the last change, on `gio::spawn_blocking`, one at a time; a change meanwhile makes the result stale and reads again.
  A load reads at once. `Names` travels with the job and back.
- Tagging: 5 depth tags and 7 name tags; only lines in sight ± 200, again on scroll. Bracket, tag and keyword share the depth tags.
- The highlighter makes its own tags later, above ours: on `tag-added`, raise ours in one idle.
- Guides: x from `iter_location` of `Guide::open`, 1 px at 38% opacity; the current one 2 px at 100%. Only those crossing the clip.
- `restyle` is called from `apply_config` beside `apply_diff_settings`, and from the default theme's dark/light handler.

- [ ] GUI tests in `tests/interactions.rs`, prefix `colours_`:
  - `colours_brackets_guides_and_names`: `.py` and `.tsx` files: both ends of a pair have the same foreground, depth 1 differs, and
    a pixel on a guide differs from the background. A `.rs` file and a diff tab have none of our tags.
  - `colours_never_edit_the_file`: after opening and scrolling: not modified, `can_undo` false, file time unchanged after 1.5 s.
  - `colours_follow_typing_and_disk`: typing `(` then `)` colours the pair; a rewrite on disk recolours; closing the tab 10 ms
    after an edit does not crash.
  - `colours_reach_the_end_of_a_long_file`: 5,000 lines, jump to the end, wait for the highlighter: the last bracket is ours.
  - `colours_follow_theme_and_switches`: theme change and each switch act on an open tab.
  - `colours_skip_minified_code`: a 900 KB single line shows within the same time as with all switches off, + 100 ms.
- [ ] Implement; `cargo test --test interactions colours_` under Xvfb passes.

### Task 4: Highlight block and dim the rest — `src/ui/code_colours.rs`, `src/ui/mod.rs`

**Produces:** `enum Focus { Highlight, Dim }`; `pub(super) fn focus_block(app: &AppRc, focus: Focus)`; `pub(super) fn clear_focus(doc: &Doc) -> bool`.

- Keys: `highlight-block` and `dim-outside-block` join the "only in an editor tab" test beside `go-to-definition`. Esc clears only when something is
  shown, and the find bar's Esc comes first.
- Mouse: a capture-phase `GestureClick` on the secondary button, with exactly the primary modifier or exactly Alt; it moves the cursor there,
  claims the click and shows the area. Any other right click opens the usual menu.
- The box is drawn by `CodeView` in the area's colour: 16% fill, 1 px border, radius 4, from the smallest indent to the longest line. Dim is one
  tag with `CodeColours::dim`, raised to the top.
- The same action again on an unmoved cursor raises the level; switching between the two keeps it.

- [ ] GUI tests, prefix `focus_`: F8 grows and stops at the outermost; Shift+F8 greys outside and not inside; Esc, an arrow key and an edit clear;
  Esc with nothing shown reaches the find bar; Ctrl + right-click and Alt + right-click act, a plain right click opens the menu;
  F8 in a terminal reaches the program; the toast at the top level; works with all switches off.
- [ ] Implement; `cargo test --test interactions focus_` passes.

### Task 5: Settings, docs, full checks

- [ ] `settings.rs`: group "Code colours" on the Editor page, "For Python, JavaScript and TypeScript files. Colours follow the theme.", with switches
  "Brackets" (Each pair coloured by depth), "Block guides" (A line down each block), "JSX tags" (Opening and closing tag match),
  "Python keywords" (if, elif and else share a colour), "Variables" (Each name keeps one colour). Both actions join "View" in the shortcut list. GUI test: a switch changes an open tab.
- [ ] README (editor section, shortcut table, macOS paragraph), CONFIGURATION (`[editor.colors]`), ARCHITECTURE, TECH_STACK (tree-sitter), RELEASE_NOTES.
- [ ] Look at it: screenshots of `.py` and `.tsx` in Default dark, Default light, Dracula and GitHub Light beside the mockup; fix differences.
- [ ] Linux checks from CLAUDE.md, run side by side where they are independent (GUI suite in 8 shards, each on its own display).
- [ ] macOS compile check with the stub `cc`/`ar`; the stub does not compile tree-sitter's C, so the CI `macos` job is the first real build.
- [ ] Report: release size before (9,966,304 bytes) and after; per platform, what was and was not verified.
