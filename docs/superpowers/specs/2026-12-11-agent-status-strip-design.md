# Agent status strip and sidebar step line: design

Date: 2026-12-11. Status: waiting for approval.

Mockups: https://claude.ai/artifact/VVhCmofnAw2KAgQEA5T5us. The board **"Picked: D header + F sidebar
step"** is the agreed look. Boards A–F are the options that were considered.

## Intent

When Claude Code or Codex works in a pane, oxishell should show what it is doing in a way that feels
smooth and alive. Today the only signal is a braille spinner glyph in the sidebar and tab, plus the
terminal title. The user wants to see at a glance, without reading the agent's own TUI:

- that the agent is working, waiting for them, or done;
- what it is doing right now ("Running cargo test", "Editing token.rs");
- how long the turn has taken.

## Goals

1. **Pane status strip** (option D's header): a strip at the top of every agent pane that has hook
   state. It shows the state glyph, the live step, the short model name and the turn timer. Its
   background tint follows the state, and the tint fades from one colour to the next.
2. **Sidebar step line** (option F's sidebar part): under each agent session line in the sidebar, a
   second line shows the same live step. A new step fades and slides in.
3. **Live steps for Claude Code and Codex**: the program and its subcommand for shell commands, the
   file name for file tools, and a short verb for the other tools.
4. A smooth spinning ring replaces the braille spinner in the strip, the sidebar and the tab.
5. Both features work the same on Linux and macOS, and each can be turned off in Settings.

## Non-goals

- The light that sweeps under the tab (the other half of F). The user turned it down.
- Options A, B, C and E: the breathing rim, the progress hairline, the activity pill and island live
  activity.
- Changing how Claude Code or Codex draw their own TUI.
- Live steps for agents other than Claude Code and Codex. Gemini, Antigravity, Qoder and OpenCode get
  the strip with state, model and timer only, because their hooks don't report tool calls in a usable
  way. They can be added later.
- Saving steps or timers across restarts.

## Anti-goals (a failure even if it works)

- **A full command line on screen or on disk.** Arguments can hold secrets (`curl -H "Authorization:
  …"`, `export TOKEN=…`). Only the program and its subcommand are ever shown.
- **Step text in notifications, notification history, logs or the saved session.** The existing rule
  that a command never reaches a notification stays as it is.
- **The terminal resizing on every turn.** The agent TUI would redraw each time.
- **A slower agent.** Claude Code waits for its PreToolUse hook before it runs the tool, so the step
  hook must stay fast and must never block for long when oxishell is unreachable.
- **CPU cost in the background.** The header island's dot stops when the window is inactive. The
  agent ring stops only when the window is hidden (minimized or suspended): see section 4.

## Decisions the user made

| Question | Pick |
|---|---|
| Which display | D's pane header strip, plus F's step line under each sidebar agent line. No tab sweep. |
| How much a step shows | The program and its subcommand ("Running cargo test"). Kept in memory only; never in notifications, history or saved sessions. |
| Where the strip goes | **Above the terminal**: the terminal gives up one row. Not an overlay on the terminal's top row. |

## Approaches considered

**Display.** Six options were mocked up live: A breathing rim, B progress hairline, C activity pill
(it was the recommendation), D pane header, E island live activity, F tab sweep plus sidebar ticker. The
user picked D's strip and F's sidebar line. They show the most detail in the places they already look.

**Step detail.**
1. Tool and file only ("Running a command"). Keeps today's privacy line. Less useful.
2. **Program and subcommand.** Picked. It needs a PreToolUse hook on every tool and a deliberate
   change to the "no command text" rule, for on-screen text only.
3. Finished steps only, from the existing PostToolUse hook. No hook change, but a long test run would
   keep showing the step before it.

**Strip placement.**
1. **A widget above the terminal.** Picked. The terminal loses one row, and the agent redraws once at
   start. Nothing is hidden.
2. An overlay on the terminal's top row. The terminal never resizes, but the overlay covers what the
   agent draws there.

## Design

### 1. Step data: hooks to the app

**Today.** `oxi hooks install` adds a PreToolUse hook for Claude and Codex only for
`AskUserQuestion` / `request_user_input` (`src/agents.rs`, the matchers in the nested install), and
maps it to `waiting`. PostToolUse fires for every tool and maps to `HookEvent::ToolResult`. The `oxi`
binary (`src/bin/oxi.rs`, `agent-event`) parses the stdin payload with `agents::parse_hook_payload`. It
sends the IPC call `agent.event`, which `ui/ipc_handler.rs` turns into `HookInfo`, and
`App::agent_event` (`ui/mod.rs`) applies it to the pane. `TerminalAgent::accepts` (`ui/pane.rs`) drops
out-of-order events.

**Change.**

- **New hook group.** Both Claude and Codex get a second PreToolUse group with no matcher (every tool).
  Its command is the same `oxi agent-event --agent <a> --stdin-json` hook, tagged `oxishell-hook`. The
  existing `AskUserQuestion` / `request_user_input` group stays as it is. Install stays idempotent;
  uninstall removes both groups. The new group's `timeout` is **2 s** (the others keep 10). It prints
  nothing on stdout, so it can never answer a permission prompt.
- **New event.** `HookEvent::ToolStart` is a PreToolUse for any tool other than the input tools above.
  Its `state()` is `Running`. It does **not** notify. In `TerminalAgent::accepts`, `ToolStart` is
  accepted only when the previous state is `Running` and the turn is the same one. It must never pull a
  pane out of `Waiting`: Claude runs PreToolUse *before* it shows a permission prompt, so the order
  "ToolStart, then permission prompt" works, and a late ToolStart after the prompt is ignored.
- **The step is built inside the `oxi` process** from the payload, and only the finished short text is
  sent. The full command never crosses the IPC socket. New field `HookInfo::step: Option<String>`, new
  IPC param `step`, sanitized like `model` (one line, at most 48 characters). It is set by ToolStart.
  PostToolUse keeps the last step: there is no "finished" wording.
- **Pane state.** New `Pane` fields, cleared by `clear_agent_info()` and never serialized:
  - `agent_step: Option<String>`.
  - `turn_started: Option<Instant>`, set on `HookEvent::Prompt`.
  - `turn_took: Option<Duration>`, set on `Complete`.
  A new prompt clears the step and the duration.
- **Privacy test.** `codex_payloads_include_completion_approvals_and_questions` keeps asserting that a
  command never becomes `message`. Add tests that the full command line never appears in `step`, only
  the program and subcommand.

**Step text** (derived in a new pure function, e.g. `agents::tool_step(agent, payload) -> Option<String>`):

| Tool (Claude / Codex) | Step |
|---|---|
| `Bash` / `shell`, `exec_command`, `local_shell` | `Running <program> [<subcommand>]` |
| `Read`, `NotebookRead` | `Reading <file name>` |
| `Edit`, `MultiEdit`, `Write`, `NotebookEdit` / `apply_patch` | `Editing <file name>` (Codex: the first file in the patch) |
| `Grep`, `Glob` / search tools | `Searching` |
| `WebFetch`, `WebSearch` / `web_search` | `Searching the web` |
| `Task` / `Agent` | `Running a subagent` |
| `TodoWrite` / `update_plan` | `Planning` |
| `mcp__<server>__<tool>` | `Using <server>` |
| anything else | `Using <tool name>` (sanitized) |

- **File name** is the base name only, never the directory path.
- **Program and subcommand.** From the command string, after unwrapping `bash -lc "…"` / `sh -c "…"`
  and Codex's argv array:
  - Take the first simple command (stop at `&&`, `||`, `;`, `|`).
  - Skip leading `NAME=value` words and the wrappers `sudo`, `env`, `time`, `nice`, `command`.
  - Keep the program's base name.
  - Add the next word only if it matches `^[a-z][a-z0-9_-]{0,19}$`. So `cargo test --all` gives
    "cargo test", `git commit -m "x"` gives "git commit", `curl -H …` gives "curl", and
    `python3 x.py` gives "python3".
  - Anything unparsable gives "Running a command".

**Reinstall.** Existing users get live steps only after they run `oxi hooks install claude codex` again.
Codex users then review and trust the new hook in `/hooks`. AGENTS.md already tells users to reinstall
after an upgrade; the release notes must say it too.

### 2. Pane status strip

- **Where.** A new `gtk4::Box` (CSS class `agent-strip`) in the pane body, directly above the terminal
  overlay: `body` = chip row, then the strip, then the terminal overlay (`ui/pane.rs`, around the
  `body.append` calls). The pane's close button and drag handle sit in the top-right corner level with
  the chip row. When the chip row is hidden they sit over the strip's right end, so the strip keeps a
  right margin as wide as those buttons and its timer is never covered.
- **When it shows.** It is visible while the pane has hook state for a foreground agent, from the first
  hook event (Claude and Codex send `SessionStart` at launch) until the agent leaves the foreground and
  its state clears. The terminal therefore resizes once at start and once at exit, never per turn.
  Agents detected only by process name (no hooks) get no strip.
- **Height.** 24 px, the `--row-h` token. *(My call: the mockup used 26 px; the token keeps it in line
  with sidebar rows.)*
- **Contents, left to right:**
  - the state glyph (ring while working, amber `?`, green `✓`, grey `·`);
  - the step text: a `gtk4::Stack` with two labels and a `SlideUp` transition at `--t-norm` (180 ms),
    so each new step slides and fades in;
  - a flexible gap;
  - the short model (`agent_info::short_model`), left out when the agent didn't report one;
  - the timer.
- **Step text by state:**
  - Running: the step, or "Working" before the first tool.
  - Waiting: "Needs approval · <step>", or the existing input message when there is no step.
  - Done: "Done · <turn summary>", where the summary is the existing title/prompt summary, cut to fit.
  - Idle after `SessionStart`: "Ready".
- **Timer.** Running: time since `turn_started` (`m:ss`), refreshed once a second. Done: `turn_took`
  ("2m 14s"). Waiting: frozen at its value when the wait began. Ready: none.
- **Tint.** State classes `strip-running`, `strip-waiting`, `strip-done`, `strip-ready` set the
  background (blue, amber, green and neutral, mixed at low alpha from the theme's accent, warning and
  success colours, so every theme works). A CSS `transition: background-color var(--t-slow)` makes the
  colour change gradual. Colours come from `@define-color` names in `style.css`, not hard-coded hexes.
- **Text.** UI font, `--fs1` (11 px); timer and model in monospace. The step label ellipsizes at the end.
- **Accessibility.** The strip is not focusable. Its tooltip gives the agent name, the state label,
  the step and the summary.

### 3. Sidebar step line

- **Where.** In `ui/sidebar.rs`, each `SessionLine` gets a second row under it, indented to line up
  with the summary text. It uses the same two-label `Stack` slide-up transition.
- **Text by state:**
  - Running: the step.
  - Waiting: "Waiting: <step>", or "Waiting for you".
  - Done: "Done in 2m 14s".
  - Ready, or no step yet: the row is hidden. *(My call: an empty line adds height for nothing.)*
- **How long "Done" stays.** Until the next prompt or until the agent exits, in both the strip and the
  sidebar.
- **Colour.** Secondary text colour while running, the amber class while waiting, the green class when
  done. These are the same classes as the existing `dot-*` glyph classes.
- **Height.** The row is fixed while it is visible, so the sidebar doesn't jump as text changes.
  Showing or hiding it goes through a `Revealer` (slide down, `--t-norm`).

### 4. Spinner

- **Replacement.** The braille `SPINNER` text glyph (`sidebar.rs` `Glyph::text`, shared by the sidebar
  lines, the workspace glyph and the tab glyph) is replaced, for `Glyph::Run`, by a ring.
- **How it's drawn.** A small widget (about 10 px) with a CSS keyframe rotation: GTK 4 supports CSS
  `transform` in keyframes. Or a `DrawingArea` arc driven by the existing 100 ms glyph tick. The builder
  picks whichever is smoother on GTK 4.14. `?`, `✓` and `·` stay as text.
- **Background.** Rotation stops while the window is hidden, minimized or suspended (the
  `window-hidden` class, set by hidden-window mode), and when GTK animations are off. It does not stop
  when the window is merely inactive: with a second monitor the window is often in plain view while
  another app has focus, and a frozen ring read as a stalled agent (changed 2026-12-11). Reduce Motion on macOS and GNOME "Reduce animation" are already
  followed through `motion::follow_os`.
- **Tests.** Existing tests that assert braille frames are updated to the new widget.

### 5. Settings and config

- **New `[agents]` table** in `config.rs`:
  - `status_strip = true`: the pane strip.
  - `sidebar_step = true`: the sidebar step line.
- **Settings.** Two switch rows in Settings → Agents → Workflow, "Status strip on agent panes" and
  "Live step in sidebar". They are added to the combined settings search. Both apply live, without a
  restart.
- **Docs.** Documented in `docs/CONFIGURATION.md`.

### 6. Linux and macOS

| | Linux | macOS |
|---|---|---|
| Strip, sidebar line, ring | GTK widgets and CSS, identical | identical |
| Hooks | `~/.claude/settings.json`, `~/.codex/config.toml` | same paths |
| Reduce motion | GNOME "Reduce animation" | System Settings → Accessibility → Reduce motion (via `motion::follow_os`) |
| Shortcuts | none added | none added |

No `/proc` or other OS-specific API is involved.

### 7. Docs

- **`docs/AGENTS.md`**: the strip, the sidebar step line, the step rules (program and subcommand only,
  file names without paths, never saved or notified), the new PreToolUse group and its 2 s timeout, and
  the reinstall note.
- **README**: the agent section mentions the strip. There is no shortcut paragraph change.
- **Release notes**: "Run `oxi hooks install claude codex` again for live steps."

### 8. Tests

- **Unit (`src/agents.rs`)**:
  - `tool_step` covers every row of the table.
  - Command parsing: env prefixes, `sudo`, `bash -lc`, Codex argv, `&&` chains, flags, paths, quotes
    and unparsable input.
  - The full command never appears in `step`.
  - Install adds the second PreToolUse group with timeout 2 and no matcher. It is idempotent, and
    uninstall removes it, for both Claude and Codex.
  - `HookEvent::from_payload` gives `ToolStart` for ordinary tools and `ProvisionalInput` for the input
    tools.
- **Unit (`ui/pane.rs`)**: `accepts(ToolStart)` holds only in Running and in the same turn. `ToolStart`
  never leaves Waiting.
- **Unit (`agent_info.rs`)**: timer formatting (`m:ss`, `2m 14s`) and strip text by state.
- **Config**: defaults and round-trip of the two `[agents]` keys.
- **GUI (`tests/interactions.rs`, Linux only, Xvfb)**: feed hook events through `oxi agent-event` with
  fixture payloads. Check that the strip appears after SessionStart, shows "Running cargo test" after a
  Bash ToolStart, turns waiting and done, and hides when the agent exits. Check that the sidebar step
  row follows. Check that turning off each setting hides its part.
- **macOS**: the cross compile check from CLAUDE.md. The UI behaviour on a Mac is checked by hand.

## Calls I made (check these)

1. The strip stays while the agent is open, not only while it works (one resize, not one per turn).
2. Agents without hooks get no strip.
3. The ring replaces the braille spinner in the tab and the sidebar too, not just in the strip.
4. The strip height is 24 px (the row token), not the mockup's 26 px.
5. The sidebar step row is hidden when there's no step and when the agent is ready.
6. The step hook timeout is 2 s.
7. Both features are on by default, with two switches under Settings → Agents → Workflow.
8. Agents other than Claude Code and Codex get the strip without steps.

## Left to the builder

- Ring implementation: CSS keyframes or `DrawingArea`.
- Exact Codex tool names and payload shapes. Confirm with a live Codex 0.167+ session and record
  fixtures.
- How the new PreToolUse group sits alongside the existing matcher group in the Codex inline TOML hooks.
- Where the strip's tooltip text is assembled.
