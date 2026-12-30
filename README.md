<div align="center">
  <img src="data/icons/dev.oxishell.Oxishell.svg" width="88" alt="OxiShell logo">
  <h1>OxiShell</h1>
  <p><strong>One terminal for your projects and coding agents.</strong></p>
  <p>A free, open-source terminal for Linux and macOS. Run shells, dev servers, and AI coding agents in
  split panes, and jump straight to the agent that needs your input.</p>
  <p>
    <a href="#quick-start"><strong>Download</strong></a> ·
    <a href="https://ajinkyasp99.github.io/oxishell/">Website</a> ·
    <a href="#documentation">Documentation</a> ·
    <a href="https://github.com/Ajinkyasp99/oxishell/releases">GitHub Releases</a> ·
    <a href="#docker-compose-launcher">Docker Compose</a>
  </p>
  <p>
    <a href="https://github.com/Ajinkyasp99/oxishell/releases/latest"><img src="https://img.shields.io/github/v/release/Ajinkyasp99/oxishell?display_name=tag" alt="Latest GitHub release"></a>
    <a href="https://github.com/Ajinkyasp99/oxishell/actions/workflows/ci.yml"><img src="https://github.com/Ajinkyasp99/oxishell/actions/workflows/ci.yml/badge.svg" alt="CI build and test status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License GPL-3.0-or-later"></a>
  </p>
  <a href="docs/assets/hero.png"><img src="docs/assets/hero.png" width="840" alt="OxiShell with three projects in the sidebar, Claude Code asking to run a command, a passing test run and Codex in split panes"></a>
</div>

## Why OxiShell?

Keep each project in its own workspace. Leave the API server and test watcher running, move to another
project, and use the workspace badge or desktop notification to return when Claude Code or Codex needs a
decision. Each pane runs a regular shell, so you can keep using the command-line tools you already know.

OxiShell is a native desktop terminal emulator and an independent cmux alternative for Linux with a
macOS build as well. It pairs VTE terminal rendering with desktop notifications and a sidebar that shows
which agent is active and, when supported by its hooks, whether it is running, waiting, or done.

## Features

- **Workspaces and split panes.** Keep workspaces in a sidebar, grouped by the git repository of their starting
  folder, even when terminals change folders; click a group's header to fold it away. **Open folder** (the folder button in the
  sidebar, the main menu, or ⌘O on macOS) starts a workspace in any project, named after its folder; a
  group's **+** starts another one in the same repository, and **New workspace** one in the current folder.
  Use the project header menu to set its sidebar name and icon or close all workspaces in it. Right-click
  a workspace card and choose **Rename…** to rename it. Project names and icons are remembered by repository path.
  Cards hang under their project's header on a guide line, and show the focused terminal's branch and its
  folder within the project (nothing at the project root; the full path outside a repository). **Search** above the list finds workspaces by name
  or agent title, and the filter button lists all workspaces, only those with agents, or those that need you.
  Open tabs with independent split layouts, and move focus by keyboard. Background tabs and workspaces keep running while you switch between them.
  Drag a tab along the bar to reorder it (<kbd>Esc</kbd> puts it back). When tabs do not fit, scroll the
  bar with the mouse wheel, a touchpad swipe or its thin scrollbar. The tab bar's **+** opens a launcher:
  start a terminal, split right, open a folder in a new tab in the same workspace, or browse Compose files.
  This lets a workspace hold tabs for different microservice folders. Search for a tab or select an
  agent to choose its model, effort, and first
  prompt in the launcher before starting a new tab. A
  closed tab fades out while the others slide into its place. Open the command palette from the main menu
  or with Ctrl+Shift+P (⌘⇧P on macOS).
  On restart, OxiShell restores layouts and directories. Previous output is optional, and you can
  explicitly resume agent sessions that reported an ID. See [session setup](docs/AGENTS.md#session-resume).
- **Source Control and side-by-side diffs.** Stage, discard, commit, pull and push from the right panel, and
  review every change in a VS Code-style split diff that lines both sides up, marks the changed words, folds
  unchanged lines and stays editable. See [Source Control and diffs](#source-control-and-diffs).
- **Agent awareness.** See recognized agents in the sidebar. Supported hooks add a status strip above
  the terminal, pane highlights, workspace badges, and desktop notifications. Claude Code, Codex, and
  Grok Build show live tool steps in the pane and sidebar. See [supported agents](#supported-ai-coding-agents).
- **Terminal workflow.** Search command history and scrollback, accept inline suggestions, inspect command
  blocks with exit status and duration, open web links, and [open files in editor tabs](#project-explorer-and-editor-tabs) with syntax highlighting.
  Images, CSV/TSV and Excel/LibreOffice spreadsheets open in read-only viewer tabs that reload when the file changes.
  Context chips show the active directory, Git branch, and Python environment when available.
- **Appearance and navigation.** Pick from 41 bundled Warp themes, import a theme, adjust the font,
  cursor, line spacing and padding, and remap shortcuts. Settings fills the window under the header, with
  categories on the left and a search over every option (Ctrl+F, ⌘F on macOS) that lists the matches of all
  categories on one page, the matching words marked; Esc goes back. **Shortcuts** also shows the default keys of
  both platforms (Linux or macOS switch). The sidebar and the file panel fade, session
  lists slide open, and new rows fade in (120–160 ms) instead of jumping. A pane that takes focus flashes
  its border once. All motion follows GNOME's "Reduce animation" on Linux and "Reduce motion" on macOS.
  The command palette searches actions, workspaces, themes, and custom commands.
- **Local developer tools.** Start a Compose stack from the [launcher](#docker-compose-launcher), see CPU
  and memory usage in the status bar, or inspect listening ports with `oxi --json pane list`.

## Quick start

### Install on Ubuntu and Debian

**Ubuntu 24.04+ or Debian 13+ on x86-64 (AMD64)**, with an X11 or Wayland desktop. Download
[oxishell_amd64.deb](https://github.com/Ajinkyasp99/oxishell/releases/latest/download/oxishell_amd64.deb),
then run this from the download directory.

```bash
sudo apt install ./oxishell_amd64.deb
```

APT installs GTK4, libadwaita, VTE, and the SVG loader as package dependencies. Git is recommended for
branch information and Compose discovery from the repository root. Launch **OxiShell** from the
application menu or run `oxishell`. The package also provides `oxi`.

### Install on macOS

**macOS 15+ on Apple silicon.** (No Intel build: Homebrew no longer ships Intel packages for GTK.) Install the app and its linked `oxi` command with Homebrew.

```bash
brew install --cask Ajinkyasp99/oxishell/oxishell
```

For a manual install, download the [disk image (.dmg)](https://github.com/Ajinkyasp99/oxishell/releases/latest/download/oxishell_macos_arm64.dmg)
and drag **OxiShell** to **Applications**.

Open **OxiShell** from **Applications**. The app uses ad hoc signing, so macOS may require manual
approval on the first launch. If Gatekeeper blocks it, verify your download before using
**System Settings → Privacy & Security → Open Anyway**. [Apple's first-launch instructions](https://support.apple.com/en-us/102445)

For the standalone disk image, see how to put the [bundled `oxi` command on your PATH](docs/INSTALL.md#macos).

### Update

Use the same distribution channel to update. Quit the app before replacing it or restart it after the
update. Your settings, themes, saved layouts, and hooks are kept. See
[update instructions](docs/INSTALL.md#update), [checksum verification](docs/INSTALL.md#from-the-deb-ubuntu-2404-and-newer),
and [source builds](docs/INSTALL.md#from-source).

After launch, [set up your first workspace](#getting-started-with-ai-agents).

## Getting started with AI agents

1. **Open a workspace.** Launch OxiShell, create a workspace with <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd>
   on Linux or <kbd>⌘</kbd>+<kbd>T</kbd> on macOS, then `cd` to your project.
2. **Split the workspace.** Use the [split-right shortcut](#keyboard-shortcuts) to keep tests or a dev server
   visible beside your agent. Each pane has its own shell.
3. **Set up hooks.** Install your agent CLIs separately and make them available on `PATH`. Enable their
   switches in **Settings → Notifications → Agent Hooks**. The CLI offers the same setup.

   ```bash
   oxi hooks list
   oxi hooks install --all
   ```

   `--all` configures the supported CLIs it finds on `PATH`. You can also install a single agent with
   `oxi hooks install claude`. The [hook guide](docs/AGENTS.md#hooks) lists the settings files and backup behavior.
4. **Start the agents inside OxiShell.** Run `claude` or `codex` in a pane and use the adjacent shell for
   tests. Restart already-running agents after changing hooks. In Codex, open `/hooks` to review and trust
   the OxiShell hooks.
5. **Respond from any workspace.** Click the desktop alert or use **Jump to latest unread** in the
   [shortcut table](#keyboard-shortcuts) to focus the pane.

### Supported AI coding agents

| Agent | Running | Needs input | Finished |
| --- | :---: | :---: | :---: |
| Claude Code | Yes | Yes | Yes |
| OpenAI Codex CLI with lifecycle hooks | Yes | Yes | Yes |
| Grok Build CLI (`grok`) | Yes | Yes | Yes |
| Antigravity CLI (`agy`) | Yes | Yes | Yes |
| Gemini CLI | Yes | — | Yes |
| Qoder CLI | — | — | Yes |
| OpenCode plugin | Yes | Yes | Yes |

The table lists events the integrations can report. OpenCode's plugin is implemented and live agent
validation remains open. Older Codex releases can use completion-only notifications. Other tools can
post alerts with `oxi notify` or report state with `oxi agent-event`. If desktop alerts are unavailable,
you can follow events through in-app badges and the Notifications panel.
[Agent setup and limitations](docs/AGENTS.md) · [Notification troubleshooting](docs/TROUBLESHOOTING.md)

## Workflow demos

### Follow agent notifications

Use the Notifications panel to find which agent is waiting and open its pane. For example, keep one
workspace on API tests and another on a Codex task, then jump back when Codex asks for approval.

<img src="docs/assets/agent-asks.gif" width="840" alt="Claude Code asks to run a command. The pane, sidebar and header show it is waiting, and after the answer it finishes">

[Notifications panel screenshot](docs/assets/notifications.png)

### Start a terminal or an agent

The tab bar's **+** opens the launcher: a new terminal, a split, a folder in a new tab, or a Compose file. It also lists
Claude Code, Codex, Gemini CLI, Antigravity, OpenCode, Qoder CLI and Grok Build. Pick one, set its options, add an
optional first prompt, and start it in a new tab.

<img src="docs/assets/launch-agent.gif" width="840" alt="The launcher opens from the + button, Codex is selected and starts in a new tab">

### Project Explorer and editor tabs

<img src="docs/assets/find-file.gif" width="840" alt="The explorer opens a folder and previews a file, then a contents search for ttl jumps to the matching line">

- Files open as tabs in the workspace's tab bar, after its terminal tabs, with syntax highlighting and line
  numbers. A path bar above the editor shows where the file is (its name in bold) and holds **Diff**,
  **Reload from Disk**, **Open with Default App** and **Save**. The status bar shows the cursor's line, column
  and the file's language.
- Click a local file path in terminal output and choose **Edit File** to start editing at the referenced location.
  The link menu also offers **Preview**, **Open in External Editor**, and **Copy Path**.
  Ctrl-click on Linux or Cmd-click on macOS opens the preview directly.
- Select the folder button in the header or choose **Explore Project** from the main menu or command palette.
  Expand folders from the focused terminal's Git worktree root, or from its current folder outside Git.
  A single click opens a file as a *preview tab* (its name in italics) that the next single click replaces.
  A double click, or any edit, keeps the tab. The row of the file on screen stays selected.
- The tree follows the disk: files that an agent, a build or `git` adds, removes or renames in an open folder
  show up by themselves. (F5 reads everything again, for network drives that report no changes.) Folders that
  hold only one folder share a row (`helm/atlas`), and the folders you are in stay pinned at the top while you
  scroll; click one to go back to it.
- **New File** and **New Folder** beside the project's name add to the selected folder, and you type the name in
  the tree itself; `api/users.rs` makes the folder too. **F2** renames in place, and an open tab follows the new
  name. An existing file is never replaced.
- **Delete** (⌘⌫ on macOS) moves a file or folder to the Trash, and the message has an **Undo** button. A file
  with unsaved edits is saved first when autosave is on, and is not deleted otherwise.
- **@** on a row, or the @ key, types the file's path at the prompt of the workspace's agent (`@src/main.rs`), so
  you can write the rest of the question around it. Nothing is sent, and nothing is typed while the agent waits
  for an answer from you.
- Right-click a row, or choose **…** on it, for the same actions and **Open Changes**, **Open Terminal Here**,
  **Copy Path**, **Copy Relative Path** and **Show in File Manager** (**Reveal in Finder** on macOS).
- **Find files** filters the tree by file name, with the folders around each match. Turn on **In files** to search
  inside text files (up to 1 MiB each) instead: the matching lines are listed under their file. Enter opens the
  best result as a preview, a click the chosen one (at its line), and a double click keeps it. In a Git
  repository only the files Git lists are searched, so ignored folders such as `target/` stay out; elsewhere
  `node_modules`, `target`, `dist`, `build` and hidden folders are skipped. Esc clears the search.
- Switch between file and terminal tabs by clicking them or with Ctrl+Tab and Ctrl+Shift+Tab (the same keys on
  macOS). Drag a file tab to reorder it among the file tabs. Close it with its × button, a middle click,
  or the Close pane shortcut (Ctrl+Shift+W on Linux, Cmd+W on macOS) while it is shown. A dot on the tab marks
  unsaved edits; closing it then saves first when autosave is on, or asks before discarding them.
- Files show a coloured icon for their type. Changed files have a Git letter and a name in its colour: **M**
  modified, **A** added, **U** untracked, **D** deleted, **R** renamed. A closed folder shows how many files changed
  inside. Files and folders that Git ignores (`.gitignore`), and everything inside them, are dim. This refreshes
  when the explorer opens, after a save, a commit or a change in an open folder, when an agent finishes its turn,
  and when the window comes back to the front. Git is never run on a timer.
- **Diff** in the header of a changed file opens its changes in a side-by-side diff tab (see
  [Source Control and diffs](#source-control-and-diffs)); the editor tab stays open.
- **Go to definition** in Python, JavaScript and TypeScript files: Ctrl-click a name on Linux, ⌘-click on macOS, or
  press F12 with the cursor on it. It opens where the name is defined, in your project, an installed package or the
  standard library. On a definition, the same click goes to where the name is used. Several results are listed to
  pick from. Hold Ctrl/⌘ over a name to see its signature and documentation, and go back with Ctrl+Alt+− on Linux
  or ⌃− on macOS. Files outside your project open read-only.
- The first jump in each language asks before it downloads a language server from the npm registry (Pyright for
  Python, TypeScript for the rest; about 40 MB on disk each), which needs [Node.js](https://nodejs.org). Servers run on
  your computer, start when first used and stop after 10 idle minutes. Python packages are looked up in the
  virtualenv active in the workspace's terminal, then the project's `.venv` or `venv`, then the system's Python; set
  another in **Settings → Editor**.
- **Suggestions while typing** in editor tabs. In Python, JavaScript and TypeScript files the list knows your project's
  names, a value's members after a dot, and the language's own; in other languages it offers the words of the file
  (not in Markdown or plain text). ↑ ↓ move, Enter, Tab or a click inserts (after a name typed in full, Enter is a new line), Esc closes, and Ctrl+Space (⌃Space on
  macOS) opens the list or, with it open, shows the selected name's signature and documentation. It uses the same
  language servers as Go to definition: if one is missing, a bar above the text offers the download, and until then
  the list has the file's words. Names that need an import are not offered. Switch it off in **Settings → Editor**.
- **Code colours** in Python, JavaScript and TypeScript files (JSX and TSX too) show how the code is nested. Each
  pair of brackets, each JSX tag and each Python keyword such as `if` / `elif` / `else` has a colour for its depth, a
  thin line runs down each block (the one around the cursor is brighter), and each variable keeps one colour. A
  bracket without a partner stays plain. The colours come from your theme; switch each kind off in
  **Settings → Editor**. Minified and very dense code is left as it is.
- **Highlight block** (F8, or Ctrl + right-click on Linux and ⌘ + right-click on macOS) draws a box around the block
  at the cursor. **Dim outside block** (Shift+F8, or Alt / ⌥ + right-click) greys everything else. Repeat it for the block
  around that one; Esc, moving the cursor or typing ends it.
- The editor supports UTF-8 files up to 1 MiB. Autosave writes after one second of inactivity or when
  you leave the editor. Choose **Settings → Editor** to change the delay or turn autosave off.
  **Save**, Ctrl+S on Linux, and Cmd+S on macOS still save immediately and say "Saved" with the file name.
- When another program changes the file, a clean editor refreshes. An editor with a draft pauses
  autosave and keeps your edits. **Reload from Disk** reads the latest version after confirming any discard.

<img src="docs/assets/live-table.gif" width="840" alt="A CSV file opens as a table, a script rewrites it, and the changed rows are tinted">

- **Images** (PNG, JPEG, GIF, BMP, ICO, TIFF, SVG, WebP) open in a viewer tab fitted to the tab. Zoom with
  **−** / **+**, **Fit** and **100%** in the path bar, the zoom keys (Ctrl+= / Ctrl+− / Ctrl+0 on Linux,
  ⌘= / ⌘− / ⌘0 on macOS, while the image has the focus) or Ctrl/⌘ + wheel. Transparent areas show a checkerboard.
  Animated GIFs show their first frame.
- **CSV and TSV** files open as a read-only table: the first row is the header, numbers are right-aligned.
  UTF-8, UTF-16 and Windows-1252 files open, and semicolon-separated "CSV" from European Excel is detected.
  For UTF-8 text up to 1 MiB, use **Table | Text** in the path bar to edit the file. Save before switching back.
- **Spreadsheets** (`.xlsx`, `.xlsm`, `.xls`, `.ods`) open as read-only tables with a tab per sheet at the bottom.
  Cells show their values (not formulas, formatting or charts).
- Tables show up to 10,000 rows per sheet (the banner says how many there are) from files up to 50 MiB;
  images up to 64 MiB.
- Viewer tabs reload by themselves when another program rewrites the file (an agent, Excel, an export script).
  Zoom, scroll position and the open sheet stay; **Reloaded from disk** shows in the path bar and new or
  changed rows are tinted for three seconds. A deleted file says so and comes back when the file does.
- Any other file that isn't UTF-8 text (PDF, archives, video…) shows its type and size with
  **Open with Default App**. Files over the editor's 1 MiB limit offer the same button.

### Source Control and diffs

<img src="docs/assets/review-diff.gif" width="840" alt="The Source Control panel opens a side-by-side diff, and F7 steps through its changes">

- The right panel has two pages: **Explorer** and **Source Control**. The Source Control button shows how many
  files changed. Open it with Ctrl+Shift+G on Linux or ⇧⌘G on macOS; the cursor lands in the message box.
- The page shows the branch, its upstream and how far ahead or behind it is (the button pulls, then pushes), a
  commit message box and a **Commit** button. Ctrl+Enter on Linux and ⌘Enter on macOS commit from the box.
  The arrow beside **Commit** offers **Commit (Amend)**, **Commit & Push** and **Commit & Sync**; **⋯** has Pull,
  Push, Fetch, Stash, Pop Stash and Undo Last Commit. With nothing staged, **Commit** asks whether to stage
  everything first (**Settings → Source Control → Smart commit**: Ask, Always or Never).
- Changed files are listed in **Merge Changes**, **Staged Changes** and **Changes**, each with its icon, folder
  and Git letter. Hover a row to open the file, discard its changes or stage (+) and unstage (−) it; a group's
  header stages, unstages or discards all of it. Space stages, Delete discards and Enter opens; right-click for
  more. Discarding asks first; untracked files go to the Trash. The list follows commits, checkouts and stages
  made in a terminal too.
- A click on a file opens a **diff tab** ("file (Working Tree)", a preview until you keep it): the staged version
  on the left and the file on disk on the right, side by side. Rows that one side lacks are hatched so unchanged
  lines stay level, and changed words are marked inside changed lines. The whole file is always shown. A strip on the right edge shows every change; click it to
  jump. F7 and Shift+F7 (both platforms) or the arrows move between changes. The right side is the real file:
  edit it, save with Ctrl+S or ⌘S, and the diff updates as you type. Hover a change for **Revert block** and
  **Stage block**. Files under **Staged Changes** open as "file (Index)", the last commit against the staged
  version, read-only, with **Unstage block**.
- **Side by side** or **Inline** switch the layout; narrower than 800 px the tab switches to inline by itself.
  Colours follow the theme's green and red. **Settings → Source Control** sets the layout, whitespace
  handling and the list or tree view.
- Git runs only when something may have changed (the page opens, a file is saved, an agent finishes, the window
  comes back to the front, Git's index or branches change on disk), never on a timer. A push that needs a password
  offers **Run in terminal**, which opens a tab running the same command.

### Docker Compose launcher

<img src="docs/assets/compose-up.gif" width="840" alt="The Compose picker filters by redis, starts the stack, and a bar shows each service and its port">

1. Make a Compose CLI available on OxiShell's `PATH`. It detects `docker compose`, `docker-compose`, or
   `podman compose` in that order. For Docker, check with `docker compose version` and start your Docker engine.
2. Open a pane in your project. The **Compose** icon appears just left of the pane's move handle when
   the app finds a Compose command and a matching YAML file. The scan starts at the Git repository
   root or, outside Git, the pane's current directory.
3. Click the icon or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> on Linux or
   <kbd>⇧</kbd>+<kbd>⌘</kbd>+<kbd>L</kbd> on macOS. The filter has the keyboard, so just type: it matches
   file paths and service names. Files are grouped by folder, and the last three starts (`up` or `up -d`)
   sit above the list; repeat one with <kbd>Ctrl</kbd>+<kbd>1</kbd>–<kbd>3</kbd> (<kbd>⌘</kbd>+<kbd>1</kbd>–<kbd>3</kbd> on macOS).
   Select a file and press <kbd>Enter</kbd> to run the default action. The selected file shows its actions
   (`up -d`, `up`, `down`, `logs`, `restart`): <kbd>Tab</kbd> walks them, <kbd>Ctrl</kbd>+<kbd>X</kbd> runs `down`,
   <kbd>Ctrl</kbd>+<kbd>L</kbd> follows logs and <kbd>Ctrl</kbd>+<kbd>R</kbd> rescans. On macOS these use
   <kbd>⌘</kbd> so Ctrl stays with the shell.

<a href="docs/assets/compose-picker.png"><img src="docs/assets/compose-picker.png" width="840" alt="Compose picker filtered by redis, with matching files grouped by folder and actions to start, stop, follow logs or restart"></a>

The bar below the terminal shows service states and published ports. Use **Rebuild**, **Restart**, or
**Stop**, or click a service chip to restart just that service. Crash and health alerts are configurable.
When the stack stops, the bar shrinks to one line with **run up**, **up -d** and **×**, so you can start
the same stack again without the picker. The line stays while you run up to two more commands in the pane,
then goes away. It works the same on Linux and macOS.
If the launcher is missing or dimmed, check **Settings → Workflow → Docker Compose**, the Compose CLI,
and the pane's working directory and foreground command. Turn off **Run the command right away** to
review generated commands before pressing Enter. [Compose launcher guide](docs/COMPOSE_LAUNCHER.md)

### Codex and Claude usage limits

<img src="docs/assets/usage.png" width="840" alt="The Agent limits popover above the status bar shows Claude Code and Codex usage with time until reset">

While Claude Code or Codex runs in a pane, the status bar shows how much of each agent's 5-hour limit is
used, for example "Used ✳ 32%". Click it to open **Agent limits**. Each card shows the 5-hour quota and
its reset countdown. Expand a card to see both limits, the last report time, and the account, or choose
**Show all limits** to expand every card. **Used ⇅** switches the percentages to what is left. Bars are
green below 80% used, amber below 95% and red from 95%. **Usage details and settings**
opens **Settings → Stats & usage**, where you can hide the status-bar item, pick used or left, and stop
tracking either agent. Cards name the plan when the agent's files do ("Claude Code · Max 5x", "Codex · Plus"). **Manage accounts…** (or
**Add another account…**) opens the Accounts group: **Sign in to another account…** opens a tab running the
agent's own login (`claude auth login`, `codex login`), which replaces the current account; each agent keeps one
account at a time. **Settings → Stats & usage** also counts, on this computer only, the agent sessions started,
the time agents worked and the sessions resumed, and shows each provider's tokens and sessions of the last 14
days with a bar per day (kept 30 days in `~/.local/state/oxishell/stats.json`). It looks and works the same on
Linux and macOS. OxiShell reads
Codex's local session logs. For live Claude Code updates, run `oxi hooks install claude` and restart
the agent to use the status-line bridge. The bridge preserves the output of an existing status-line
command. Nothing is sent anywhere. Usage alerts are configurable in
**Settings → Notifications**.
[Agent setup](docs/AGENTS.md#hooks)

### Suggestions and context chips

At the shell prompt, start a familiar command and press <kbd>→</kbd> or <kbd>End</kbd> to accept a
history suggestion. Bash and Zsh integration is automatic. Fish users can append the snippet printed
by `oxi shell-integration fish` to `~/.config/fish/config.fish`. Select a theme in **Settings → Appearance**
or search for one from the command palette.
[History screenshot](docs/assets/history.png) · [Theme gallery](docs/assets/theme-gallery.png) · [Theme guide](docs/THEMES.md)

### Command line

Run `oxi` in a pane to work with the current OxiShell instance. These commands create and list workspaces
from a project directory.

```bash
oxi workspace new --name api --cwd "$PWD"
oxi workspace list
```

The CLI also supports splitting and focusing panes, reading recent output, and posting notifications.
[CLI reference](docs/CLI.md)

## Keyboard shortcuts

| Action | Linux | macOS |
| --- | --- | --- |
| New workspace | Ctrl+Shift+N | ⌘T |
| Open folder as workspace | unbound (set one in Settings) | ⌘O |
| New tab | Ctrl+Shift+T | ⇧⌘T |
| Split right / down | Ctrl+Shift+E / Ctrl+Shift+O | ⌘D / ⇧⌘D |
| Focus adjacent pane | Alt+Arrow | ⌥⌘+Arrow |
| Switch to workspace 1–9 | Alt+1–9 | ⌘1–9 |
| Command palette | Ctrl+Shift+P | ⇧⌘P |
| Search command history | Ctrl+Shift+H | ⇧⌘H |
| Docker Compose files | Ctrl+Shift+L | ⇧⌘L |
| Notifications panel | Ctrl+Shift+I | ⇧⌘I |
| Jump to latest unread | Ctrl+Shift+U | ⇧⌘U |
| Settings | Ctrl+, | ⌘, |
| Show Source Control | Ctrl+Shift+G | ⇧⌘G |
| Commit (in the message box) | Ctrl+Enter | ⌘Enter |
| Next / previous change (diff tab) | F7 / Shift+F7 | F7 / Shift+F7 |
| Go to definition (editor tab) | F12 or Ctrl+click | F12 or ⌘+click |
| Go back (editor tab) | Ctrl+Alt+− | ⌃− |
| Show suggestions, then their details (editor tab) | Ctrl+Space | ⌃Space |
| Highlight block (editor tab) | F8 or Ctrl+right-click | F8 or ⌘+right-click |
| Dim outside block (editor tab) | Shift+F8 or Alt+right-click | ⇧F8 or ⌥+right-click |

**New tab** opens a terminal straight away on both platforms; the **+** button opens the launcher instead.
**Open folder as workspace** has no Linux default because Ctrl+Shift+O is Split down.
The font zoom keys (Ctrl+= / Ctrl+− / Ctrl+0, ⌘ on macOS) and Ctrl/⌘ + scroll wheel resize terminals,
editor tabs, diff tabs, the workspaces sidebar, the explorer and Source Control together; tab names, the header and the
status bar keep their size. The side panels follow between 70% and 150%, terminals and files between 50% and 300%. While an image tab has the focus, the keys zoom the image instead.
In the explorer's tree: ↑ ↓ move, → opens a folder and ← closes it, Enter previews a file, F2 renames, Delete
(⌘⌫ on macOS) moves to the Trash, @ sends the path to the agent, Shift+F10 or the Menu key opens the row's menu,
F5 reads the folders again, and Esc closes the explorer. These keys work only while the tree has the focus, on
Linux and macOS alike.

On macOS, Source Control uses ⇧⌘G (not VS Code's ⌃⇧G) so Ctrl keys stay with the shell. F7 only moves
between changes while a diff tab is shown; otherwise it reaches the terminal program. In the same way, F12 and ⌃−
(Ctrl+Alt+− on Linux) move between definitions, F8 and Shift+F8 show a block, and Ctrl+Space (⌃Space on macOS too, as ⌘Space is Spotlight)
shows suggestions, only while an editor tab has the focus. If macOS uses ⌃Space to switch between keyboard languages, set
another key in **Settings → Shortcuts**; the list still opens as you type. On Mac laptops F8 and F12 may need Fn, and ⌘-click takes the place of Ctrl-click, which is a right click on macOS.

See **Settings → Shortcuts** for the full list of remappable actions and your current bindings.
[Complete Linux and macOS defaults](src/config.rs) · [Shortcut configuration](docs/CONFIGURATION.md)

## Technology and architecture

**Rust** implements the workspace model, session storage, and local command API. **GTK4 and libadwaita**
provide the desktop interface. **VTE** renders each terminal and manages its pseudo-terminal (PTY).
A background worker handles Git, process, port, and Compose metadata so these checks can run separately
from the UI. Source builds use Rust 1.87+ and require GTK 4.14+ development headers.
[Architecture](docs/ARCHITECTURE.md) · [Technology choices](docs/TECH_STACK.md) · [Packaging](docs/PACKAGING.md)

## Documentation

| I want to… | Read |
| --- | --- |
| Install, update, build, or uninstall | [Installation guide](docs/INSTALL.md) |
| Configure the terminal and workspace behavior | [Configuration](docs/CONFIGURATION.md) · [Keyboard shortcuts](#keyboard-shortcuts) |
| Integrate agents and automate tasks | [Agent hooks and resume](docs/AGENTS.md) · [CLI reference](docs/CLI.md) · [Compose launcher](docs/COMPOSE_LAUNCHER.md) |
| Change the appearance | [Themes](docs/THEMES.md) |
| Diagnose a problem or check a release | [Troubleshooting](docs/TROUBLESHOOTING.md) · [Release notes](docs/RELEASE_NOTES.md) |
| Contribute or report a vulnerability | [Contributing guide](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Privacy](#privacy--security) |

### Privacy & security

OxiShell has no account system, telemetry, or network listener. The `oxi` CLI uses an owner-only Unix
socket. Sending keystrokes through `oxi pane send` is disabled by default. Session restoration displays
optional saved output as plain text and starts fresh shells. Resume commands wait for you to press Enter.
The optional update check contacts GitHub to show a release notice. Go to definition and
suggestions download their language servers from the npm registry after you agree; they run locally and your code stays on your computer. [Security policy](SECURITY.md)

## Roadmap

- **Released.** Workspace tabs, split panes, agent hooks, Compose, and installable Linux and macOS builds
  are documented in the [release notes](docs/RELEASE_NOTES.md).
- **Open validation.** Live OpenCode plugin testing and physical-display checks remain open. The release
  notes track macOS runtime coverage. [Project tracker](docs/PHASE_PROGRESS.md) · [Release notes](docs/RELEASE_NOTES.md)
- **Future ideas.** Flatpak packaging and per-project command files are proposals in the
  [roadmap](docs/ROADMAP.md#next-features).

## Contributing

Bug reports, feature requests, documentation, theme fixes, and code are welcome. For a bug, include your
OS, OxiShell version (`oxi --version`), and steps to reproduce. To submit a change, fork the repository,
follow the development setup, run the relevant checks, and open a pull request.
[Open an issue](https://github.com/Ajinkyasp99/oxishell/issues/new/choose) · [Contributing guide](CONTRIBUTING.md)

## Community and support

Use Issues for actionable reports, Discussions for questions or ideas, and the private advisory form
for vulnerabilities.
[Issues](https://github.com/Ajinkyasp99/oxishell/issues) ·
[Discussions](https://github.com/Ajinkyasp99/oxishell/discussions) ·
[Releases](https://github.com/Ajinkyasp99/oxishell/releases) ·
[Website](https://ajinkyasp99.github.io/oxishell/) ·
[Private security advisory](https://github.com/Ajinkyasp99/oxishell/security/advisories/new)

## Project ownership and credits

**Created and maintained by Ajinkya Patil.** [Maintainer profile](https://github.com/Ajinkyasp99)

OxiShell is an independent open-source project inspired by [Manaflow's cmux](https://github.com/manaflow-ai/cmux).
Bundled themes come from Warp and their original authors under Apache 2.0. The bundled Hack font is
credited to Source Foundry and Bitstream under the licenses included with the fonts.
[Warp theme attribution](data/themes/NOTICE.md) · [Hack font attribution](data/fonts/NOTICE.md)

## License

OxiShell is licensed under the **GNU General Public License v3.0 or later**. [License text](LICENSE)
