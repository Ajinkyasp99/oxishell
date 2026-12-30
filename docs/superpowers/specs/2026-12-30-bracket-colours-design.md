# Bracket colours — design

Date: 2026-12-30 · Status: approved ("okay go a head with implementation")
Mockup: https://claude.ai/artifact/G6biYDm33fcvnvtYSaH4xP · Reference: the Rainbow Brackets plugin for JetBrains IDEs

## Intent

Show the structure of Python and JavaScript/TypeScript code at a glance in oxishell's editor: which bracket closes
which, which block the cursor is in, where a block ends. Everything is free and part of the app.

## Goals

| | What the user sees |
|---|---|
| Brackets | `()`, `[]`, `{}` and TypeScript's `<>` in five colours by depth; both ends of a pair match. Includes `{}` in f-strings and `${}` |
| Block guides | A thin line down each block: Python blocks, and brackets or JSX tags that span lines, in that block's colour |
| Current block | The guide of the innermost block at the cursor is brighter and 2 px wide |
| JSX tags | `<ul>` and `</ul>` match, coloured by depth together with the brackets around them |
| Python keywords | The word that opens a block takes the block's colour, so `if`/`elif`/`else` and `try`/`except`/`finally` match |
| Variables | Parameters and local names each keep one of seven colours while the tab is open |
| Highlight block | A tinted box around the block or bracket pair at the cursor; again grows it to the one around |
| Dim the rest | Everything outside that block turns grey; again grows it |

- **Files:** `.py .pyi`, `.js .jsx .mjs .cjs`, `.ts .mts .cts`, `.tsx`, including read-only library files.
- **On from the start:** all five colour options (picked). Settings → Editor → **Code colours** has a switch for
  each, stored in `config.toml` as `[editor.colors]`: `brackets`, `guides`, `jsx_tags`, `keywords`, `variables`.
  Highlight and dim work whatever the switches say.
- **Colours** come from the theme in use (picked): its yellow, magenta, cyan, green and blue, as the terminal shows
  them, and change with the theme at once.
- **Clearing:** Esc, moving the cursor or an edit clears a highlight or dim.

## Non-goals

Diff tabs (red and green carry the meaning there), other languages, folding, choosing single colours, a colour
generator, options per bracket type.

## Anti-goals

- **Slower typing.** Reading the code happens on a worker thread; the window only colours the lines in sight.
- **Flicker or wrong colours while typing.** An unclosed bracket stays plain and does not shift the colours after it.
- **Touching the file.** Colours never mark a file as edited, start an autosave or enter undo.
- **Copying the plugin.** Its licence forbids derivative works and use of its name. All code is ours; the feature is
  called "Code colours" / "Bracket colours".

## Approaches considered

- **A. Tree-sitter (picked):** a parser library built into oxishell; nothing to install. Exact for JSX, generics and
  variables, and copes with half-typed code. Adds about 4 MB to the 10 MB app.
- B. Our own scanner: almost no size, but often wrong for JSX, `<>` and variables.
- The syntax highlighter and the language servers were ruled out: the first does not expose blocks, the second needs
  a download and does not run until first used.

Measured: 1,000 lines read in 4 ms (Python) and 15 ms (JS); a 1 MB file on one line in 0.8 s; 20,000 nested brackets are fine.

## Rules

- **Pairs and depth.** Match brackets and tags in order with one stack, using only real code (not strings, comments
  or regexes). A closer pops back to its own opener; anything skipped is unmatched and stays plain. Depth counts matched
  pairs only. Python blocks count their own depth, separately from brackets.
- **Guides.** A block's guide sits at the indent of the line that opens it and runs over the lines inside it. When a line
  opens several pairs that end on later lines, only the last one gets a guide. A guide skips lines whose text reaches it.
- **Variables.** A name counts if the file binds it as a parameter or by assignment, `for`, `with … as`, `except … as`,
  `catch`, `:=` or destructuring. Never `self`, `cls`, attributes, keyword-argument names, functions, classes or imports. It is
  matched by name through the file, so the same name in two functions shares a colour.
- **Highlight area.** The smallest matched pair, tag pair or Python block (from its first word; from the decorator for a
  decorated function) that holds the cursor. None: a "No block at the cursor" toast.
- **Readable colours.** Each is moved toward white or black until its contrast with the theme's background is at least 3.2.
  If two neighbouring depths would look alike, the second uses that slot's standard hue.
- **Limit.** A file with a line over 5,000 characters (minified code) is left plain. Otherwise the editor's 1 MiB limit applies.

## Platforms

| | Linux | macOS |
|---|---|---|
| Highlight block | Ctrl + right-click, F8 | ⌘ + right-click, F8 |
| Dim the rest | Alt + right-click, Shift+F8 | ⌥ + right-click, ⇧F8 |
| Clear | Esc | Esc |
| Outside an editor tab | F8 / Shift+F8 reach the terminal | the same |
| Known limits | some desktops may keep Alt + click for windows; F8 always works | laptops may need Fn+F8; Ctrl+click stays a plain right click |

Parsing, drawing, colours and settings are the same code on both. The parser is C, built by the `cc` crate the app already uses.
GUI tests are Linux-only, so macOS behaviour needs a check by hand on a Mac.
