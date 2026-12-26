# Go to definition — design

Date: 2026-12-24 · Status: approved ("okay go a head with A")
Reference: the user's VS Code recording (Ctrl+click through a Django project).

## Intent

Follow code inside oxishell's editor the way VS Code does, for Python and JavaScript/TypeScript, so
reading what an agent wrote does not mean switching to another editor.

## Goals

- **Jump:** Ctrl+click (⌘+click on macOS) or F12 on a name opens where it is defined, in a preview tab, with
  the name selected. Works in the same file, across the project, and into installed packages and the
  standard library.
- **Hover:** with Ctrl/⌘ held, the name under the pointer is underlined and a box shows its signature
  and documentation.
- **Uses:** the same click on a definition goes to where it is used.
- **Several results:** a list to pick from (file, line, the line's text).
- **Go back:** returns to the place before the jump, across tabs.
- **Files:** `.py .pyi`, `.js .jsx .mjs .cjs`, `.ts .tsx .mts .cts`, including unsaved edits and files an
  agent just changed on disk.
- **Python environment:** Settings override, then the environment active in the workspace's terminal, then
  `.venv` or `venv` in the file's folder or a parent up to the project root, then system Python.
- **Setup:** the first jump asks before downloading. Missing npm is explained.

## Non-goals

Autocomplete, error underlines, rename, a references panel, "go forward", navigation in diff tabs, other
languages.

## Anti-goals

- **Network without asking.** Only the confirmed download; TypeScript's automatic type download stays off.
- **Changing library files by accident.** Autosave would write a stray key press after one second, so a file
  a jump opens outside the project, or in `node_modules` / `site-packages`, is read-only.
- **Running a project's code.** Hovering in a freshly cloned repository must not execute its `.venv/bin/python`:
  a virtualenv found in the project only adds its packages folder. Only an environment the user activated, or
  set in Settings, is run.
- **Cost when unused.** No server until the first Ctrl/⌘ hover or jump; it stops after 10 idle minutes.
- **Reading a whole home folder.** Without a repository the root is the workspace folder, but never `$HOME` or `/`.

## Approaches considered

- **A. Language servers (picked).** Pyright, and TypeScript 7's built-in server (`tsc --lsp --stdio`, so no
  separate `typescript-language-server`). They infer types, so methods on objects resolve. Costs about 40 MB of
  disk per language, npm for the download, and memory while running.
- B. Built into oxishell: follow imports with our own parser. Nothing to install, but methods on objects often fail.
- C. Both, with B as the fallback: two engines to keep right.

## What the servers need from oxishell (measured)

- Standard-library lookups return stubs (`.pyi`) and the real file: drop stubs when a real file is there.
- `module.exports = { name }` is returned beside the function itself: drop it when another result exists.
- Pyright does not watch the disk: before a request, oxishell reports files whose modification time changed.
- "Uses" in JS without a `tsconfig.json`/`jsconfig.json` covers only open files: open the files that contain
  the name (at most 100) for that one request.
- Columns are UTF-16 units.

## Platforms

| | Linux | macOS |
|---|---|---|
| Jump / hover | Ctrl+click, Ctrl held | ⌘+click, ⌘ held (Ctrl+click is a right click) |
| Go to definition | F12 | F12 (Fn+F12 on laptops) |
| Go back | Ctrl+Alt+- | ⌃- |
| Shortcuts outside the editor | reach the terminal | reach the terminal |
| Servers live in | `$XDG_DATA_HOME/oxishell/language-servers` (`~/.local/share/…`) | the same path |
| npm and Node | `PATH`, then nvm, Volta, fnm, mise, asdf, `/usr/local/bin` (a desktop start has no nvm `PATH`) | the same, plus `/opt/homebrew/bin`; `PATH` is already the login shell's |
| TypeScript binary | linux x64, arm64 | darwin arm64 |

Downloads use `npm ci` with a lock file in oxishell, so each package must match a known checksum, and
`--ignore-scripts`, so no package code runs while installing.
