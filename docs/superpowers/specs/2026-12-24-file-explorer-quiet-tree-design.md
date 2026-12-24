# File explorer "Quiet tree" — design

Date: 2026-12-24 · Status: approved ("i like this Design 1, moment by moment implement this")
Mockup (picked): https://claude.ai/artifact/1d8MDh3xmYSTK8uGLHgFAa — row "Design 1, moment by moment"

## Intent

The Project Explorer should feel calm and quick: between VS Code (dense, complete) and Orca (light,
agent-aware). You can always see where you are, what changed and what an agent just did, and act on a
file without leaving the tree.

## Goals

- **Header:** the Explorer | Source Control switch and a close button. One 30 px "Find files" field with
  an "In files" toggle inside it. A project row: folder name, branch, New File, New Folder, Collapse All.
- **Rows:** 24 px, 4 px side margin, 6 px radius; 14 px indent; thin chevron that turns in 180 ms; open
  folder icon; 1 px guides, the selected item's own guide brighter.
- **Git:** names tinted by status with the letter at the right; a closed folder shows how many files
  changed inside, an open one nothing; ignored names and icons dim.
- **Tidy tree:** chains of single folders share a row (`helm/atlas`); `.git` and `.DS_Store` hidden;
  folders first, any case, numbers in number order.
- **Sticky parents:** up to 4 open folders of the top row stay pinned; a click scrolls to that folder.
- **Folder open/close:** rows slide and fade for 180 ms, off with the system's reduced motion setting.
- **Row actions:** `@` (send path to the agent) and `…` on hover; right-click, Menu and Shift+F10 open the
  same menu: Open Changes, New File/Folder, Send Path to Agent, Open Terminal Here, Rename, Move to Trash,
  Copy Path, Copy Relative Path, Show in File Manager.
- **In place:** new files and renames are typed in the row; Enter or leaving commits, Esc cancels.
- **Trash:** a toast with Undo, no confirmation.
- **Find by name** filters the tree with the parents kept; **find in files** groups lines by file.
- **Live:** open folders follow the disk, so there is no Refresh button. F5 re-reads everything, for
  file systems that send no change events (some network mounts).

## Non-goals

Drag and drop, multi-select, copy/paste of files, undo of renames, a tree of several projects.

## Anti-goals

- Losing data: a rename or a new file never replaces an existing one; a file with unsaved edits is
  neither renamed nor trashed until it is saved.
- Typing into an agent that waits for an answer, or sending a path that contains control characters
  (a file name with a newline would submit the prompt).
- Polling. Disk and git are read only after a change event or one of today's triggers.

## Approaches considered

- **A. Keep `ListView` + `TreeListModel`, draw the motion around it (picked).** Rows stay recycled, so
  big folders stay cheap, and selection and keyboard handling are kept. A wrapper widget
  draws the list in moving parts during the 180 ms; pinned parents are an overlay.
- B. A hand-written tree widget. Full control, but selection, focus, accessibility and recycling would
  all be rebuilt.
- C. Nested boxes with `GtkRevealer`. Easy motion, but every row is a live widget: slow in large folders.

## Platforms

| | Linux | macOS |
|---|---|---|
| Disk events | `gio::FileMonitor` (inotify) | `gio::FileMonitor` (kqueue/FSEvents) |
| Trash | `g_file_trash` (XDG trash); Undo moves the file back using its `.trashinfo` | `NSFileManager trashItemAtURL`; Undo moves it back from the URL it returns |
| File manager item | "Show in File Manager", `GtkFileLauncher` | "Reveal in Finder", `open -R` |
| Trash key | Delete | ⌘⌫ and Forward Delete |
| Rename / reload | F2 / F5 | F2 / F5 |
| Renaming only the case (`a` → `A`) | a different file | the same file, allowed |

The keys work only while the tree has the focus, so they are not entries of the shortcut tables.
