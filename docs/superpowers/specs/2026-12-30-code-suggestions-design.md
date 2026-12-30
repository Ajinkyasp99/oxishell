# Code suggestions — design

Date: 2026-12-30 · Status: approved ("go with this")
Mockup: https://claude.ai/artifact/AXt8ELdmTe8x4nW9NRHvBa · Reference: the user's VS Code recording (`br`, `va`, `broken.`, `broken.se`)

## Intent

Write code in oxishell's editor tabs with the list of names VS Code shows while typing, so a small edit to what an agent
wrote does not need another editor.

## Goals

- **Opens** on a letter, `_` or a dot, or with Ctrl+Space (⌃Space on macOS). Not in comments or strings, not on a number.
- **List:** nine rows, then it scrolls. An icon per kind of name, typed letters in bold, the first row selected.
- **Matching:** letters in order, the first at the start of a word: `br` finds `bytearray`, `se` finds `__setattr__`. Order as in
  the recording: closest letters first, then the server's own order.
- **Insert** with Enter, Tab or a click: the name only, one undo step. Esc or moving the cursor away closes the list. A name
  already typed in full, with nothing else to offer, shows no list, so Enter makes a new line.
- **Details** (signature and documentation) beside the list on Ctrl+Space with the list open; it stays as left until the tab closes.
- **Python, JavaScript, TypeScript:** from the servers of Go to definition, with the same project, virtualenv and unsaved edits.
- **Server not downloaded:** a bar above the code, on the first typing in that language: what is downloaded, **Download**, **Not now**.
  Until then the list offers words from the file.
- **Other languages:** words of three or more letters from the file. Not in Markdown, plain text or files without a known language.
- **Settings → Editor → Suggestions:** one switch, on from the start (`[editor] suggestions = true`). The key is under Shortcuts.

## Non-goals

Automatic imports, snippets, parameter hints, error underlines, AI suggestions, keys inside `["…"]`, diff tabs, read-only files.

## Anti-goals

- **Slower typing.** Nothing blocks a key press; an answer that arrives late is dropped or merged, never replayed.
- **Network without asking.** Only the button in the bar downloads.
- **Taking keys.** With no list open, Enter, Tab, arrows and Esc do what they did. Ctrl+Space in a terminal reaches the program.

## Approaches considered

- **A. GtkSourceView's own popup, fed by the language servers (picked).** Position, scrolling and keys are in the library; one source of
  suggestions of ours covers both servers and words. Its look is adjusted with CSS only.
- B. Our own list drawn over the text, like the hover box: full control of the look, but all keys, scrolling and edges are ours to get right.
- C. Words from the file only: no server, but `broken.` could not list `count` and `index`, which the recording is about.

## Measured (small test files, this computer)

| | First list | Later | Answer |
|---|---|---|---|
| Pyright 1.1.414 | 400–530 ms after a 0.2–0.4 s start | 1–45 ms | 14–51 names, already narrowed to the typed letters: ask again as they change |
| TypeScript 7.1.2 | 64 ms | 0–3 ms | about 1,060 names, complete: narrow it ourselves |

- Both return nothing in comments and strings, and no unimported names in the test; auto-imports are also switched off in their settings.
- Pyright gives documentation and signature only when asked for one name (2–5 ms).

## Platforms

| | Linux | macOS |
|---|---|---|
| Open, details | Ctrl+Space | ⌃Space (may switch the keyboard language if several are set; typing still opens the list, the key can be changed) |
| Choose, insert, close | ↑ ↓ Page Up/Down, Enter/Tab, Esc | the same |
| Servers, files | as for Go to definition | the same |

No OS-specific code. An input method such as IBus may also use Ctrl+Space on Linux.

## Calls made while writing this up

- "Not now" lasts until oxishell is restarted.
- Without npm the bar says that Node.js is needed and has only "Not now".
- Names the server would insert by rewriting text before the cursor (JS `a["b-c"]`) are left out.
