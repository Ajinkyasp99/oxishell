//! `oxi` — command-line control for a running oxishell.

use clap::{Parser, Subcommand, ValueEnum};
use oxishell::{agents, ipc};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "oxi", version, about = "Control a running oxishell from the command line")]
struct Cli {
    /// Control socket (default: $OXISHELL_SOCKET or $XDG_RUNTIME_DIR/oxishell/oxishell.sock)
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    /// Print raw JSON results
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check that the app is running
    Ping,
    /// Show the pane/workspace this shell runs in
    Identify,
    /// Manage workspaces
    #[command(subcommand, alias = "ws")]
    Workspace(WsCmd),
    /// Manage panes
    #[command(subcommand)]
    Pane(PaneCmd),
    /// Manage tabs (each pane slot holds a group of tabs)
    #[command(subcommand)]
    Tab(TabCmd),
    /// Post a notification (defaults to the current pane)
    Notify {
        #[arg(long, short)]
        title: Option<String>,
        #[arg(long, short)]
        body: Option<String>,
        #[arg(long)]
        pane: Option<u64>,
        /// Do not associate with the current pane
        #[arg(long)]
        global: bool,
    },
    /// Notification history
    #[command(subcommand)]
    Notifications(NotifCmd),
    /// Report agent state (used by agent hooks). Silent no-op outside oxishell.
    AgentEvent {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        message: Option<String>,
        #[arg(long)]
        session: Option<String>,
        /// Read the agent hook's JSON payload from stdin
        #[arg(long)]
        stdin_json: bool,
        /// Treat the last argument as a Codex `notify` JSON payload
        #[arg(long)]
        codex_json: bool,
        #[arg(long, hide = true)]
        marker: Option<String>,
        payload: Option<String>,
    },
    /// Forward Claude status-line usage to the status bar; silent outside oxishell.
    AgentUsage {
        /// Existing status-line command to run with the original stdin and output
        #[arg(long)]
        forward_command: Option<String>,
    },
    /// Install or remove agent notification hooks
    #[command(subcommand)]
    Hooks(HooksCmd),
    /// Print the shell snippet that reports the active Python/conda env for context chips
    /// (bash: automatic; zsh/fish: add the output to your shell config)
    ShellIntegration {
        /// bash, zsh or fish
        shell: String,
    },
}

#[derive(Subcommand)]
enum WsCmd {
    List,
    New {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    Select {
        id: u64,
    },
    Next,
    Prev,
    Rename {
        id: u64,
        name: String,
    },
    Move {
        id: u64,
        index: u64,
    },
    /// Set the sidebar colour and/or icon ("none" clears it)
    Set {
        id: u64,
        /// red, yellow, green, cyan, blue, magenta, gray or none
        #[arg(long)]
        color: Option<String>,
        /// terminal, server, database, web, tools, docs, science, star, lock, cloud, warning, home or none
        #[arg(long)]
        icon: Option<String>,
    },
    Close {
        id: u64,
        /// Close even if programs are running
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Dir {
    Right,
    Down,
}

#[derive(Subcommand)]
enum PaneCmd {
    List {
        #[arg(long)]
        workspace: Option<u64>,
    },
    Split {
        #[arg(long)]
        pane: Option<u64>,
        #[arg(long, short, value_enum, default_value = "right")]
        direction: Dir,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    Focus {
        id: u64,
    },
    Close {
        id: u64,
        #[arg(long)]
        force: bool,
    },
    /// Type text into a pane (requires [ipc] allow_send = true)
    Send {
        #[arg(long)]
        pane: Option<u64>,
        /// Press Enter after the text
        #[arg(long)]
        enter: bool,
        text: String,
    },
    /// Print a pane's visible text and scrollback
    Read {
        #[arg(long)]
        pane: Option<u64>,
        #[arg(long, default_value_t = 200)]
        lines: u64,
    },
}

#[derive(Subcommand)]
enum TabCmd {
    /// List tabs (default: of every workspace)
    List {
        #[arg(long)]
        workspace: Option<u64>,
    },
    /// Open a tab in a workspace (default: this pane's, else the active one)
    New {
        #[arg(long)]
        workspace: Option<u64>,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Show a tab and focus its pane
    Select { id: u64 },
    /// Move a tab to a position in its workspace's tab bar
    Move {
        id: u64,
        #[arg(long)]
        index: u64,
    },
    /// Name a tab; without NAME, go back to the automatic label
    Rename { id: u64, name: Option<String> },
    /// Close a tab; refuses if a program is running unless --force
    Close {
        id: u64,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum NotifCmd {
    List,
    Clear,
    /// Focus the pane with the latest unread notification
    Jump,
}

#[derive(Subcommand)]
enum HooksCmd {
    /// Install hooks for an agent (claude, codex, gemini, agy, qoder, opencode, grok) or --all found on PATH
    Install {
        agent: Option<String>,
        #[arg(long)]
        all: bool,
    },
    Uninstall {
        agent: String,
    },
    List,
}

/// `dir` as an absolute path, relative to where `oxi` runs (the app has its
/// own working directory, so a relative path would name another folder there).
fn abs_dir(dir: PathBuf) -> String {
    std::fs::canonicalize(&dir)
        .or_else(|_| std::env::current_dir().map(|c| c.join(&dir)))
        .unwrap_or(dir)
        .display()
        .to_string()
}

fn env_pane() -> Option<u64> {
    std::env::var("OXISHELL_PANE_ID").ok().and_then(|v| v.parse().ok())
}

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

fn main() -> ExitCode {
    // Exit quietly when output is piped into e.g. `head`.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let cli = Cli::parse();
    let socket = cli.socket.clone().unwrap_or_else(ipc::default_socket);
    let call = |m: &str, p: Value| ipc::call_at(&socket, m, p);

    let result: Result<Value, String> = match cli.cmd {
        Cmd::Ping => call("ping", json!({})),
        Cmd::Identify => Ok(json!({
            "pane": env_pane(),
            "workspace": std::env::var("OXISHELL_WORKSPACE_ID").ok().and_then(|v| v.parse::<u64>().ok()),
            "socket": socket.display().to_string(),
        })),
        Cmd::Workspace(c) => match c {
            WsCmd::List => call("workspace.list", json!({})),
            WsCmd::New { name, cwd } => call("workspace.create", json!({"name": name, "cwd": cwd.map(abs_dir)})),
            WsCmd::Select { id } => call("workspace.select", json!({"workspace": id})),
            WsCmd::Next => call("workspace.next", json!({})),
            WsCmd::Prev => call("workspace.prev", json!({})),
            WsCmd::Rename { id, name } => call("workspace.rename", json!({"workspace": id, "name": name})),
            WsCmd::Move { id, index } => call("workspace.move", json!({"workspace": id, "index": index})),
            WsCmd::Set { id, color, icon } => call("workspace.set", json!({"workspace": id, "color": color, "icon": icon})),
            WsCmd::Close { id, force } => call("workspace.close", json!({"workspace": id, "force": force})),
        },
        Cmd::Pane(c) => match c {
            PaneCmd::List { workspace } => call("pane.list", json!({"workspace": workspace})),
            PaneCmd::Split { pane, direction, cwd } => call(
                "pane.split",
                json!({"pane": pane.or_else(env_pane), "direction": match direction { Dir::Right => "right", Dir::Down => "down" }, "cwd": cwd.map(abs_dir)}),
            ),
            PaneCmd::Focus { id } => call("pane.focus", json!({"pane": id})),
            PaneCmd::Close { id, force } => call("pane.close", json!({"pane": id, "force": force})),
            PaneCmd::Send { pane, enter, text } => {
                let text = if enter { format!("{text}\r") } else { text };
                call("pane.send", json!({"pane": pane.or_else(env_pane), "text": text}))
            }
            PaneCmd::Read { pane, lines } => call("pane.read", json!({"pane": pane.or_else(env_pane), "lines": lines})),
        },
        Cmd::Tab(c) => match c {
            TabCmd::List { workspace } => call("tab.list", json!({"workspace": workspace})),
            TabCmd::New { workspace, cwd } => call(
                "tab.new",
                json!({"workspace": workspace, "pane": env_pane(), "cwd": cwd.map(abs_dir)}),
            ),
            TabCmd::Select { id } => call("tab.select", json!({"tab": id})),
            TabCmd::Move { id, index } => call("tab.move", json!({"tab": id, "index": index})),
            TabCmd::Rename { id, name } => call("tab.rename", json!({"tab": id, "name": name})),
            TabCmd::Close { id, force } => call("tab.close", json!({"tab": id, "force": force})),
        },
        Cmd::Notify { title, body, pane, global } => {
            let pane = if global { None } else { pane.or_else(env_pane) };
            call(
                "notify",
                json!({"title": title.unwrap_or_else(|| "Notification".into()), "body": body.unwrap_or_default(), "pane": pane}),
            )
        }
        Cmd::Notifications(c) => match c {
            NotifCmd::List => call("notification.list", json!({})),
            NotifCmd::Clear => call("notification.clear", json!({})),
            NotifCmd::Jump => call("notification.jump", json!({})),
        },
        Cmd::AgentUsage { forward_command } => {
            let mut input = Vec::new();
            if !std::io::stdin().is_terminal() {
                let _ = std::io::stdin().take(1 << 20).read_to_end(&mut input);
            }
            if let Some(pane) = env_pane() {
                if let Ok(payload) = serde_json::from_slice::<Value>(&input) {
                    // Only quota fields, the session's token count (for Stats &
                    // usage) and the model name leave this process, never
                    // transcript/context data.
                    let model = payload.pointer("/model/display_name").or_else(|| payload.pointer("/model/id"));
                    let count = |key: &str| payload.pointer(&format!("/context_window/{key}")).and_then(Value::as_u64);
                    let tokens = match (count("total_input_tokens"), count("total_output_tokens")) {
                        (None, None) => None,
                        (i, o) => Some(i.unwrap_or(0) + o.unwrap_or(0)),
                    };
                    let _ = ipc::call_at_with_timeout(
                        &socket,
                        "agent.usage",
                        json!({"pane": pane, "rate_limits": payload.get("rate_limits"), "model": model,
                               "session": payload.get("session_id"), "tokens": tokens}),
                        std::time::Duration::from_millis(250),
                    );
                }
            }
            if let Some(command) = forward_command {
                use std::io::Write;
                use std::process::{Command, Stdio};
                if let Ok(mut child) = Command::new("/bin/sh").args(["-c", &command]).stdin(Stdio::piped()).spawn() {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&input);
                    }
                    return match child.wait() {
                        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
                        Err(_) => ExitCode::FAILURE,
                    };
                }
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }
        Cmd::AgentEvent {
            agent,
            state,
            message,
            session,
            stdin_json,
            codex_json,
            marker: _,
            payload,
        } => {
            // Hooks must never break the agent: outside oxishell, or on any error, exit 0.
            let pane = env_pane();
            let mut state = state;
            let (mut session, mut message) = (session, message);
            let mut payload_v = None;
            if stdin_json && (pane.is_some() || agent == "agy") && !std::io::stdin().is_terminal() {
                let mut buf = String::new();
                let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
                payload_v = serde_json::from_str::<Value>(&buf).ok();
            }
            if agent == "agy" {
                if let Some(reply) = agents::agy_hook_reply(payload_v.as_ref()) {
                    println!("{reply}");
                }
            }
            let Some(pane) = pane else { return ExitCode::SUCCESS };
            let lifecycle = agents::uses_lifecycle_hooks(&agent);
            if stdin_json && lifecycle && payload_v.as_ref().is_none_or(|v| !v.is_object()) {
                return ExitCode::SUCCESS;
            }
            if codex_json {
                payload_v = payload.as_deref().and_then(|p| serde_json::from_str(p).ok());
                match payload_v.as_ref().and_then(|v| v.get("type")).and_then(Value::as_str) {
                    Some("agent-turn-complete") => state = Some("idle".into()),
                    _ => return ExitCode::SUCCESS,
                }
            }
            let mut hook = agents::HookInfo::default();
            if let Some(v) = &payload_v {
                hook = agents::parse_hook_payload(&agent, v);
                // The all-tools hook also matches questions. Let the existing
                // input-only hook own that transition and its grace period.
                if matches!(agent.as_str(), "claude" | "codex")
                    && state.as_deref() == Some("running")
                    && hook.event == Some(agents::HookEvent::ProvisionalInput)
                    && v["hook_event_name"] == "PreToolUse"
                {
                    return ExitCode::SUCCESS;
                }
                if codex_json {
                    hook.event = Some(agents::HookEvent::Complete);
                } else if hook.event.is_none()
                    && lifecycle
                    && (agent == "grok" || v.get("hook_event_name").is_some() || v.get("hookEventName").is_some())
                {
                    return ExitCode::SUCCESS;
                }
                if agent == "codex"
                    && v["hook_event_name"] == "PermissionRequest"
                    && hook.event.is_some()
                    && agents::codex_uses_auto_review(v, &oxishell::usage::codex_home())
                {
                    hook.event = Some(agents::HookEvent::AutoReview);
                }
                session = session.or(hook.session);
                message = message.or(hook.message.map(|m| m.chars().take(300).collect()));
            }
            let state = match (hook.event, state) {
                // Older desktop builds only understand the coarse state.
                (Some(agents::HookEvent::AutoReview), _) => json!(agents::AgentState::Running),
                (Some(event), _) => json!(event.state()),
                (None, Some(state)) => json!(state),
                _ => return ExitCode::SUCCESS,
            };
            let tool_start = hook.event == Some(agents::HookEvent::ToolStart);
            let params = json!({"pane": pane, "agent": agent, "state": state,
                "message": message.filter(|_| !tool_start), "session": session,
                "prompt": hook.prompt.map(|p| p.chars().take(2000).collect::<String>()),
                "model": hook.model.map(|m| m.chars().take(64).collect::<String>()),
                "step": hook.step, "hook_event": hook.event, "turn": hook.turn, "tool_use": hook.tool_use,
                "background": hook.background});
            if tool_start {
                // PreToolUse is synchronous. A busy app may miss a cosmetic
                // update, but must never hold up the tool or answer its prompt.
                let _ = ipc::call_at_with_timeout(&socket, "agent.event", params, std::time::Duration::from_millis(250));
            } else if let Err(e) = call("agent.event", params) {
                if std::env::var_os("OXISHELL_DEBUG").is_some() {
                    eprintln!("oxi agent-event: {e}");
                }
            }
            return ExitCode::SUCCESS;
        }
        Cmd::ShellIntegration { shell } => match oxishell::shellint::snippet(&shell) {
            Some(s) => {
                print!("{s}");
                return ExitCode::SUCCESS;
            }
            None => Err(format!("unsupported shell {shell:?}; use bash, zsh or fish")),
        },
        Cmd::Hooks(c) => {
            let home = oxishell::paths::home();
            let me = std::env::current_exe()
                .and_then(std::fs::canonicalize)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "oxi".into());
            match c {
                HooksCmd::List => Ok(json!(agents::SUPPORTED
                    .iter()
                    .map(|a| json!({"agent": a, "on_path": on_path(agents::binary(a))}))
                    .collect::<Vec<_>>())),
                HooksCmd::Install { agent, all } => {
                    let targets: Vec<String> = if all {
                        agents::SUPPORTED
                            .iter()
                            .filter(|a| on_path(agents::binary(a)))
                            .map(|a| a.to_string())
                            .collect()
                    } else {
                        match agent {
                            Some(a) => vec![a],
                            None => return fail("name an agent or pass --all"),
                        }
                    };
                    if targets.is_empty() {
                        Ok(json!({"installed": [], "note": "no supported agent found on PATH"}))
                    } else {
                        let mut out = vec![];
                        for a in targets {
                            match agents::install(&a, &home, &me) {
                                Ok(p) => {
                                    let mut installed = json!({"agent": a, "file": p.display().to_string()});
                                    if a == "codex" {
                                        installed["note"] = json!("Requires Codex lifecycle hooks. Restart Codex, then open /hooks to review and trust the oxi hooks. Existing features.hooks = false settings are preserved.");
                                    }
                                    out.push(installed);
                                }
                                Err(e) => return fail(&format!("{a}: {e}")),
                            }
                        }
                        Ok(json!({"installed": out}))
                    }
                }
                HooksCmd::Uninstall { agent } => {
                    agents::uninstall(&agent, &home).map(|p| json!({"agent": agent, "file": p.display().to_string()}))
                }
            }
        }
    };

    match result {
        Ok(v) => {
            print_result(&v, cli.json);
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("oxi: {msg}");
    ExitCode::FAILURE
}

fn print_result(v: &Value, json_out: bool) {
    if json_out {
        println!("{}", serde_json::to_string_pretty(v).unwrap());
        return;
    }
    match v {
        // Tabs (`tab list`): shown tab, id, workspace, label, panes.
        Value::Array(items)
            if items
                .first()
                .is_some_and(|i| i.get("label").is_some() && i.get("focused_pane").is_some()) =>
        {
            for t in items {
                println!(
                    "{} {:>3}  ws={:<3} {:<32} panes={}",
                    if t["active"] == json!(true) { "*" } else { " " },
                    t["id"],
                    t["workspace"],
                    t["label"].as_str().unwrap_or(""),
                    t["panes"].as_array().map(|a| a.len()).unwrap_or(0),
                );
            }
        }
        Value::Array(items) if items.first().is_some_and(|i| i.get("name").is_some() && i.get("panes").is_some()) => {
            for w in items {
                println!(
                    "{} {:>3}  {:<24} panes={:<3} {}{}",
                    if w["active"] == json!(true) { "*" } else { " " },
                    w["id"],
                    w["name"].as_str().unwrap_or(""),
                    w["panes"].as_array().map(|a| a.len()).unwrap_or(0),
                    w["branch"].as_str().map(|b| format!("[{b}] ")).unwrap_or_default(),
                    w["cwd"].as_str().unwrap_or("")
                );
            }
        }
        Value::Array(items) if items.first().is_some_and(|i| i.get("focused").is_some()) => {
            for p in items {
                println!(
                    "{} {:>3}  ws={:<3} {}  {}",
                    if p["focused"] == json!(true) { "*" } else { " " },
                    p["id"],
                    p["workspace"],
                    p["cwd"].as_str().unwrap_or(""),
                    p["agent"]["agent"]
                        .as_str()
                        .map(|a| format!("[{a}: {}]", p["agent"]["state"].as_str().unwrap_or("")))
                        .unwrap_or_default()
                );
            }
        }
        Value::Object(o) if o.contains_key("text") && o.len() == 2 => println!("{}", o["text"].as_str().unwrap_or("")),
        Value::Null => {}
        other => println!("{}", serde_json::to_string_pretty(other).unwrap()),
    }
}
