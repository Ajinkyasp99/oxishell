# Coding agents

Any terminal agent runs in an oxishell pane like any other program. What the integration adds:

1. **Identification (no setup)** — the foreground process name is matched against known agents
   (`claude`, `codex`, `opencode`, `gemini`, `agy`, `grok`, `qodercli`, `cursor-agent`, `amp`, `aider`). The sidebar then
   lists the agent with a grey dot. This only says which program is in the foreground; it does not
   claim to know whether the agent is thinking or waiting.
2. **State and notifications (hooks)** — agents that offer hooks report real events. oxishell shows
   the state, rings the pane, badges the workspace and sends a desktop notification.
3. **Bell** — agents configured to ring the terminal bell (e.g. Claude Code's terminal-bell notification
   channel) mark the pane for attention without any hooks.

## Pane status strip

The strip above the terminal shows the foreground agent's state, model when reported, and elapsed
turn time when a start was reported. It stays in place between turns and clears when the agent exits.
If Codex, Claude Code, or Grok Build stops reporting activity without a completion hook, the strip shows Quiet
and the rings switch to dots after one minute of silence, or five minutes during a tool or automatic
review. Output or a new work event resumes the rings. Quiet never sends a completion notification.
Claude Code sends no hook when Esc interrupts a turn, but its terminal title stops spinning. Two seconds after
the spinner leaves the title, the rings stop and the strip shows Ready, without a notification. The same
applies to Codex and Grok Build. If the agent does not set a title, the silence limits above apply. This is the
same on Linux and macOS.
The clock pauses on an approval or question and shows the total elapsed time when the turn finishes.
Qoder reports completion without a start, so its strip shows the result without a duration.

Claude Code, Codex, and Grok Build also show live tool steps in the strip and under the corresponding sidebar
session. A shell step shows the program and a recognized subcommand, such as `Running cargo test`.
A file step shows the file name. Command arguments and directory paths are excluded, and step text
stays in memory. It is excluded from notifications, notification history, logs, and saved sessions.
Tool steps require the agent to emit a hook for that tool.
Codex command approvals use a generic notification. Review the request in the agent pane.

Both displays are on by default. Control them independently under **Settings → Agents → Workflow**
or in the [configuration file](CONFIGURATION.md).

## Sidebar session lines

Each pane running an AI agent gets one line under its workspace in the sidebar (up to eight, then
"+N more"), in tab order and, within a split tab, in layout order; so a tab split three ways with an agent
in each pane shows three lines. Plain shell panes appear only in the tab bar. Clicking a line shows its tab
and focuses that pane; the highlighted line is the agent pane the shown tab is on.

When agents run in more than one tab of a workspace, each tab's lines sit indented under a small header
with the tab's name if you gave it one (`api`), else its number (`Tab 2`). Clicking a header shows
that tab; the shown tab's header is brighter. With agents in a single tab there are no headers, and a
renamed tab with a single agent shows its name instead of the summary (the summary is in the tooltip).

In the tab bar, a tab running an agent is labelled with the agent and its task (`Claude: Fix login bug`,
or just `Claude` before it has one), taken from its focused pane if an agent runs there, else its first
pane with an agent. The label never carries the agent's state, so "needs input" or "done" does not rename
the tab; the state is the glyph on the tab's left, the same one the sidebar shows (spinner, steady `?`,
`✓`, `·`) for the tab's most urgent agent. The tooltip has the full summary, state included. A tab you
renamed shows its name. All of this is the same on Linux and macOS.

- **State glyph**: a spinning ring while running, a steady amber `?` when it needs input, a green `✓`
  when done, and a grey `·` when detected without hooks. The ring keeps turning while another window
  (or another monitor) has focus, so a visible oxishell never looks stalled. It stops only while the
  window is minimized or suspended by the compositor, and when system animations are disabled. The
  same behaviour applies on Linux and macOS.
  The workspace name carries the same glyph for its most urgent agent (needs input, then running, then done).
- **Logo**: a small one-colour mark of the agent (Claude, Codex, Gemini, Antigravity, Grok Build; a terminal mark for the others)
  instead of its name. Hover the line for the name. The workspace's folder path is not shown.
- **Summary**: the terminal title the agent sets (Claude Code sets a short task title), with spinner
  glyphs removed. A title that was already there when the agent started is the shell's own and is never
  used, nor is one that only names the agent. Without a title, the first line of the last prompt you
  submitted (from the `UserPromptSubmit` or `PreInvocation` hook payload). "Needs input: " is prefixed while it waits.
- **Model**: only when the agent reports it (Codex/Antigravity hook payloads, Claude Code's status-line payload),
  shortened (`claude-opus-5-5` → `opus`, `gpt-5-codex` → `gpt-5`). Never guessed.
- **Age**: time since the last hook event or title change, refreshed every 30 s.

When the agent ends, its summary, prompt and model are forgotten. None of this is saved in the session.

## Hooks

```bash
oxi hooks list                 # supported agents and whether they are on PATH
oxi hooks install --all        # install for each supported agent found on PATH
oxi hooks install claude
oxi hooks uninstall claude
```

| Agent | File changed | Events → state |
|---|---|---|
| Claude Code | `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR`) | UserPromptSubmit and input resolution → running, questions and permission or elicitation prompts → waiting, Stop → done, StopFailure / SessionEnd → ended |
| Gemini CLI | `~/.gemini/settings.json` | BeforeAgent → running, AfterAgent → done, SessionEnd → ended |
| Antigravity (`agy`) | `~/.gemini/config/hooks.json` | SessionStart → idle, PreInvocation → running, `ask_question` PreToolUse → waiting, `ask_question` PostToolUse → running, Stop → done (or ended when canceled) |
| Qoder CLI | `~/.qoder/settings.json` | Stop → done, SessionEnd → ended |
| Codex CLI | `~/.codex/config.toml` (or `$CODEX_HOME/config.toml`, inline `hooks`) | UserPromptSubmit / PreModelRequest / PostToolUse → running, PermissionRequest / request_user_input PreToolUse → waiting, Stop → done, Interrupt / SessionEnd → ended |
| Grok Build | `~/.grok/hooks/oxishell.json` (or `$GROK_HOME/hooks/oxishell.json`) | UserPromptSubmit → running, permission prompts and questions → waiting, Stop → done, cancellation or failure → ready, SessionEnd → ended |
| OpenCode | `~/.config/opencode/plugins/oxishell.js` | session.status busy → running, session.idle → done, permission → waiting |

Event names use each agent's native hook system. Notes:

- Install is idempotent and keeps your existing hooks; only entries tagged `oxishell-hook` are added or
  removed. The first install backs up the original file as `*.oxishell.bak`. Invalid JSON/TOML is never
  overwritten.
- The OpenCode plugin is a whole file owned by oxishell. Install refuses to replace an existing
  `oxishell.js` that oxishell did not create, and uninstall removes only oxishell's own file.
- Codex installation preserves user-defined `notify` programs and inline hooks. It replaces the old
  oxishell-managed `notify` entry with lifecycle hooks to avoid duplicate completion alerts.
- The hook command exits 0 silently when not running inside oxishell, or if the app is not reachable, so
  hooks never break the agent.
- On Linux and macOS, Claude, Codex, Antigravity, and Grok hook events follow the foreground agent in the pane. When its
  terminal returns to the shell, the live status clears and the session id stays available for resume.
  Duplicate input and completion reports are coalesced. Resolved input alerts remain in history,
  marked read, and OxiShell withdraws their freedesktop and GTK notifications. Claude idle and
  informational notices are skipped. Antigravity's `oxishell` entry in `~/.gemini/config/hooks.json`
  is managed alongside any existing named hooks, and subagent events (`parentConversationId`) are ignored.
- Codex runs threads of its own beside your session, such as the one that writes memories. They report a start and
  a prompt but never a stop. Codex marks them with a null `transcript_path`, and they never replace the session
  shown in the pane.
- Claude, Codex, and Grok have an all-tools `PreToolUse` hook with a two-second timeout for live steps.
  The existing question hooks still report requests for input. The step hook produces no stdout.
- Run `oxi hooks install claude codex` again after upgrading to enable live steps. Restart your agents
  and review and trust the new Codex hooks in `/hooks`.

### Codex setup

Use a Codex CLI with [lifecycle hook support](https://learn.chatgpt.com/docs/hooks) (configuration checked
with Codex CLI 0.167.0). Run:

```bash
oxi hooks install codex
codex
# In Codex, open /hooks and review and trust the oxi hooks.
```

Restart an already-running Codex after installation. Codex skips untrusted hooks; oxishell does not alter
hook trust or permission policies. If you explicitly disabled hooks with `[features] hooks = false`,
that setting is preserved. Hooks in a separate `hooks.json` are preserved too; Codex merges them with
inline hooks and may warn about using both representations.

The sidebar shows Running while working, Needs input for approvals and `request_user_input` questions,
and Done with the final response preview when the turn stops. Tool completion or a new model request
restores Running after input. Interrupting or ending the session clears the hook status without a
finished notification. Session ids from hooks enable the existing explicit `codex resume` action.

Early Codex and Claude prompt hooks get a two-second grace period on Linux and macOS. A request that
resolves during that period creates no input alert. For Codex automatic review, OxiShell waits for
the Codex terminal bell before announcing a request. This lets automatic review run for as long as
needed without a popup. Keep Codex TUI approval notifications enabled with the `auto` or `bel`
notification method to receive alerts for prompts routed to you during automatic review.

For an older Codex CLI without lifecycle hooks, keep the completion-only integration by adding this at
the **top level** of `config.toml` instead of installing lifecycle hooks (use your absolute `oxi` path):

```toml
notify = ["/absolute/path/to/oxi", "agent-event", "--agent", "codex", "--marker", "oxishell-hook", "--codex-json"]
```

If you already have a notify program, keep it and call
`oxi agent-event --agent codex --codex-json "$1"` from that script. The legacy JSON argument format
remains supported. CLI/GTK lifecycle tests use hook fixtures; a live authenticated Codex conversation
is still a manual check.

### Grok Build setup

Install the [Grok Build CLI](https://docs.grok.com/build/overview) and make `grok` available on your
shell's PATH. Run `oxi hooks install grok` or enable Grok Build in **Settings → Notifications →
Agent Hooks**. Restart Grok and open `/hooks` to review the installed hooks. You can start Grok from
the tab bar's **+** launcher with an optional model, reasoning effort, and first prompt.

OxiShell reports tool approvals and Grok's question or plan prompts. The pane returns to Ready after
an interrupted or failed turn and shows Done only after a completion event. Review approvals in the
Grok terminal and use Grok's `/usage` command to check credits.
The sidebar and tab show the session title Grok sets, without its activity text or the trailing `grok`.
Grok handles its own prompt shortcuts, including Alt+Enter in its default input mode.

## Session resume

When a hook reports a session id (Claude/Codex `session_id`, legacy Codex `thread-id`, ...) it is saved with the
session. After a restart, "Resume <agent> session" appears in the pane's context menu and in the command
palette. Choosing it **types** the resume command (e.g. `claude --resume <id>`) into the pane; you press
Enter. Session ids are validated (letters, digits, `-`, `_`) before being used in a command. Nothing is
resumed automatically.

## Other agents

Any tool can report state:

```bash
oxi agent-event --agent mytool --state waiting --message "Needs approval"
oxi notify -t "mytool" -b "Finished"
```
