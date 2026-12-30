# Configuration

`~/.config/oxishell/config.toml` (or `$XDG_CONFIG_HOME/oxishell/config.toml`). Every key is
optional. Settings (Ctrl+, on Linux, ⌘, on macOS) edits the same file. Unknown keys and invalid values are reported
in the window and the app falls back to defaults instead of failing.

```toml
[appearance]
mode = "system"          # system | light | dark
theme = "cyber_wave"     # default; "default" (plain libadwaita) or any theme id, e.g. warp_dark, cyber_wave, tokyo_night (see THEMES.md)
font = "Hack 11"         # bundled Hack font; any Pango font description is accepted
sidebar_width = 230
sidebar_visible = true   # also hidden automatically below 640 px window width
chips = true             # context chips (Python env, folder, git) above each terminal
watermark = true         # faint workspace name centred behind the terminals
autohide_buttons = true  # header buttons slide in on hover; window controls always show
opacity = 100            # 50–100: background opacity in percent; text stays solid. Needs a compositor;
                         # themes with a background image stay opaque

[terminal]
shell = ""               # empty: $SHELL, then your passwd shell, then /bin/sh
scrollback_lines = 10000
confirm_close_running = true
suggestions = true       # ghost-text suggestions from shell history; accept with → or End
compact_prompt = true    # prompt is just ❯ (red after a failed command) inside oxishell; new terminals
cursor_shape = "block"   # block (solid bar) | ibeam (vertical line) | underline (horizontal line)
cursor_blink = true
line_height = 1.0        # 1.0–2.0: line spacing as a multiple of the font's line height
padding = 8              # 0–32: pixels between the pane edge and the text
command_blocks = true    # Warp-style header above each command: folder, branch, ✓/✗ exit status, duration; new terminals
highlight_commands = true # typed commands in bold cyan, output in the normal colour (needs compact_prompt); new terminals
history_panel = true     # ↑ at the shell prompt opens the history panel, filtered by what is already typed
vivid_colors = true      # brighten the theme's pastel ANSI colours so coloured output (git, ls, compilers) stands out

[notifications]
desktop = true           # desktop notification when the window/pane is not focused
bell_attention = true    # terminal bell marks the pane for attention (max once per 5 s)
sound = true             # play a sound-theme sound with desktop notifications
command_finished = true  # notify when a long shell command ends in a pane you are not looking at
command_min_seconds = 10 # ... that ran at least this long
usage_alerts = true      # notify once when Codex/Claude Code passes 80% and 95% of a 5-hour or weekly limit

[agents]                 # Settings → Agents → Workflow (applies immediately)
status_strip = true      # show the status strip above a foreground agent that reports hooks
sidebar_step = true      # show live steps and turn results for agents that report them in the sidebar

[usage]                  # Claude Code / Codex limits in the status bar (Settings → Stats & usage)
status_bar = true        # show the 5-hour limit of each running agent in the status bar, with a popover
show = "used"            # "used" or "left": what every number and bar in the status bar and popover counts
detailed = false         # the popover lists both the 5-hour and weekly limit under each agent
claude = true            # track Claude Code (status bar, popover and usage alerts)
codex = true             # track Codex

[editor]
autosave = true          # Save after a pause in typing or when you leave the file editor.
autosave_delay_ms = 1000 # Time after the last edit, limited to 250–10,000 ms.
command = ""             # used by Open in External Editor for terminal file links.
                         # Empty = $VISUAL, then $EDITOR, then the first of code, zed, codium, subl, kate,
                         # gnome-text-editor, gedit that is installed. Terminal editors open in a new pane.
                         # Ctrl-click (Cmd-click on macOS) opens a built-in editor tab.
suggestions = true       # offer names while typing (Settings → Editor)
python_path = ""         # Python for Go to definition and suggestions: an interpreter or a virtualenv folder ("~/" works).
                         # Empty = the virtualenv active in the workspace's terminal, then the project's
                         # .venv or venv, then the system's Python.

[editor.colors]          # Code colours in Python, JavaScript and TypeScript files (Settings → Editor)
brackets = true          # each pair of brackets coloured by depth
guides = true            # a line down each block
jsx_tags = true          # opening and closing JSX tags match
keywords = true          # Python: if, elif and else (try/except, ...) share the colour of their block
variables = true         # each variable name keeps one colour

[git]                    # Source Control panel and diff tabs (Settings → Source Control)
smart_commit = "ask"     # Commit with nothing staged: "ask", "always" (stage all and commit) or "never"
confirm_discard = true   # ask before discarding changes (untracked files go to the Trash)
diff_layout = "auto"     # "auto" (inline below 800 px), "side-by-side" or "inline"
ignore_whitespace = false # lines that differ only in leading/trailing whitespace count as equal
default_view = "list"    # Changes list: "list" (folder path beside each name) or "tree"

[session]
restore = true           # restore workspaces, layouts and directories on start
replay_lines = 0         # replay N lines of each pane's old output after restart (0 = off: clean prompt at the top,
                         # nothing written to disk). Replayed output moves down when the window is resized.

[updates]
check = false            # ask GitHub once a day whether a newer version is out and show a notice (off by default;
                         # nothing is downloaded). The only other network use is the language server
                         # download for Go to definition and suggestions, which asks first

[compose]                # Docker Compose launcher (see docs/COMPOSE_LAUNCHER.md)
enabled = true           # false hides the pane button, the stack bar and Ctrl+Shift+L, and skips the scan;
                         # it never stops running containers
run_immediately = true   # false = type the command and wait for Enter
notify_on_crash = true   # desktop notification when a service exits non-zero or turns unhealthy
default_action = "up"    # what choosing a file runs: "up", "up -d", "down" or "logs -f"
command = ""             # empty = auto-detect docker compose, docker-compose or podman compose

[ipc]
enabled = true
allow_send = false       # allow `oxi pane send` to type into panes

[shortcuts]              # action = GTK accelerator; "" disables; <Meta> is ⌘ on macOS
split-right = "<Ctrl><Shift>d"

[[commands]]             # shown in the command palette as "Run: <name>"
name = "Test"
command = "cargo test"
```

Shortcut actions: `new-workspace`, `close-workspace`, `rename-workspace`, `next-workspace`,
`prev-workspace`, `split-right`, `split-down`, `new-tab`, `next-tab`, `prev-tab`, `close-pane` (a tab's last
pane closes the tab), `focus-left|right|up|down`, `copy`, `paste`,
`newline`, `newline-alt`, `search`, `command-palette`, `toggle-sidebar`, `jump-unread`, `notifications`, `zoom-in`, `zoom-out`,
`zoom-reset`, `command-history`, `settings`, `compose-files`. Conflicting bindings are reported when the app starts.
The defaults are Ctrl-based on Linux and ⌘-based (`<Meta>`) on macOS; see the README's keyboard shortcuts.

Environment variables: `OXISHELL_SOCKET` (socket path), `OXISHELL_GEOMETRY=WxH` (initial window size),
`OXISHELL_NON_UNIQUE=1` (allow a second independent instance, used by tests), `OXISHELL_KEEP_PATH=1`
(macOS: keep the `PATH` the app was started with instead of the login shell's).

## Files

| Path | Contents |
|---|---|
| `~/.config/oxishell/config.toml` | settings (mode 0600) |
| `~/.local/state/oxishell/session.json` | workspaces, layouts, pane directories, agent session ids |
| `~/.local/state/oxishell/scrollback/*.txt` | sanitized plain-text output per pane (only when `replay_lines > 0`) |
| `~/.local/state/oxishell/stats.json` | Stats & usage counts (agent sessions, time worked, resumes, tokens per provider and day; last 30 days; 0600). Delete it to start over |
| `$XDG_RUNTIME_DIR/oxishell/oxishell.sock` | control socket (0600, directory 0700) |

A corrupt `session.json` is renamed to `session.json.corrupt` and the app starts fresh. Restoring never
runs commands: saved output is stripped of escape sequences and displayed only.
