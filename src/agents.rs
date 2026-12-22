//! Coding-agent hook integration.
//!
//! Hooks run `oxi agent-event ...` inside panes started by oxishell
//! (`OXISHELL_PANE_ID` set). Outside oxishell the command exits 0 silently, so
//! installed hooks never break an agent. We only report states the agent's
//! own hook system emits:
//!
//! | Agent       | File                              | Events used                                       |
//! |-------------|-----------------------------------|---------------------------------------------------|
//! | Claude Code | ~/.claude/settings.json           | UserPromptSubmit, Notification, tool hooks, Stop, ... |
//! | Gemini CLI  | ~/.gemini/settings.json           | BeforeAgent, AfterAgent, SessionEnd               |
//! | Antigravity | ~/.gemini/config/hooks.json       | SessionStart, PreInvocation, ask_question, Stop   |
//! | Qoder CLI   | ~/.qoder/settings.json            | Stop, SessionEnd                                  |
//! | Codex CLI   | ~/.codex/config.toml (`hooks`)    | UserPromptSubmit, PermissionRequest, Stop, ...     |
//! | Grok Build  | ~/.grok/hooks/oxishell.json       | UserPromptSubmit, Notification, tool hooks, Stop, ... |
//! | OpenCode    | ~/.config/opencode/plugins/*.js   | session.idle, session.status, permission.*        |
//!
//! Event names follow the native contracts of each agent.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

mod steps;
pub use steps::{sanitize_step, tool_step};

pub const MARKER: &str = "oxishell-hook";
const CLAUDE_USAGE_MARKER: &str = " # oxishell-hook statusLine=";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    /// Working on a prompt.
    Running,
    /// Explicitly asked the user for input/permission.
    Waiting,
    /// Finished its turn.
    Idle,
    /// Session ended.
    Ended,
}

impl AgentState {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "idle" | "done" => Self::Idle,
            "ended" => Self::Ended,
            _ => return None,
        })
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Needs input",
            Self::Idle => "Done",
            Self::Ended => "Ended",
        }
    }
    /// States that should raise a notification.
    pub fn notifies(&self) -> bool {
        matches!(self, Self::Waiting | Self::Idle)
    }
}

pub const SUPPORTED: &[&str] = &["claude", "gemini", "agy", "qoder", "codex", "opencode", "grok"];

pub fn uses_lifecycle_hooks(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "agy" | "grok")
}

fn display(agent: &str) -> &str {
    match agent {
        "claude" => "Claude Code",
        "gemini" => "Gemini CLI",
        "agy" => "Antigravity",
        "qoder" => "Qoder CLI",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "grok" => "Grok Build",
        other => other,
    }
}

pub fn display_name(agent: &str) -> String {
    display(agent).to_string()
}

/// (agent event, state) pairs for JSON-settings agents ("nested" hook format).
fn nested_events(agent: &str) -> &'static [(&'static str, &'static str)] {
    match agent {
        "claude" => &[
            ("SessionStart", "idle"),
            ("UserPromptSubmit", "running"),
            ("Notification", "waiting"),
            ("PreToolUse", "waiting"),
            ("PostToolUse", "running"),
            ("PostToolUseFailure", "running"),
            ("PermissionDenied", "running"),
            ("ElicitationResult", "running"),
            ("Stop", "idle"),
            ("StopFailure", "idle"),
            ("SessionEnd", "ended"),
        ],
        "gemini" => &[("BeforeAgent", "running"), ("AfterAgent", "idle"), ("SessionEnd", "ended")],
        "qoder" => &[("Stop", "idle"), ("SessionEnd", "ended")],
        "codex" => &[
            ("SessionStart", "idle"),
            ("UserPromptSubmit", "running"),
            ("PreModelRequest", "running"),
            ("PermissionRequest", "waiting"),
            ("PreToolUse", "waiting"),
            ("PostToolUse", "running"),
            ("Stop", "idle"),
            ("Interrupt", "ended"),
            ("SessionEnd", "ended"),
        ],
        "grok" => &[
            ("SessionStart", "idle"),
            ("UserPromptSubmit", "running"),
            ("Notification", "waiting"),
            ("PreToolUse", "running"),
            ("PostToolUse", "running"),
            ("PostToolUseFailure", "running"),
            ("PermissionDenied", "running"),
            ("Stop", "idle"),
            ("StopFailure", "ended"),
            ("StopCancelled", "ended"),
            ("SessionEnd", "ended"),
        ],
        _ => &[],
    }
}

fn settings_path(home: &Path, agent: &str) -> Option<PathBuf> {
    Some(match agent {
        "claude" => std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".claude"))
            .join("settings.json"),
        "gemini" => home.join(".gemini/settings.json"),
        "agy" => home.join(".gemini/config/hooks.json"),
        "qoder" => std::env::var_os("QODER_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".qoder"))
            .join("settings.json"),
        "codex" => std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"))
            .join("config.toml"),
        "opencode" => std::env::var_os("OPENCODE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/opencode"))
            .join("plugins/oxishell.js"),
        "grok" => std::env::var_os("GROK_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".grok"))
            .join("hooks/oxishell.json"),
        _ => return None,
    })
}

/// Executable name of a supported agent.
pub fn binary(agent: &str) -> &str {
    match agent {
        "qoder" => "qodercli",
        a => a,
    }
}

/// The agent's own settings file that `install` writes our hooks into.
pub fn hook_file(home: &Path, agent: &str) -> Option<PathBuf> {
    settings_path(home, agent)
}

/// Our hooks are present in the agent's settings (`agent-event` commands
/// tagged with [`MARKER`]; the Claude usage status line alone does not count).
pub fn hooks_installed(home: &Path, agent: &str) -> bool {
    settings_path(home, agent)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .is_some_and(|t| t.contains(MARKER) && t.contains("agent-event"))
}

fn hook_command(cli: &str, agent: &str, state: &str) -> String {
    format!(
        "{} agent-event --agent {agent} --state {state} --stdin-json # {MARKER}",
        shell_quote(cli)
    )
}

pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Add our hooks to a settings object. Idempotent:
/// existing oxishell entries are replaced, user entries are preserved.
pub fn install_nested(settings: &mut Value, agent: &str, cli: &str) -> Result<(), String> {
    uninstall_nested(settings);
    let obj = settings.as_object_mut().ok_or("settings file is not a JSON object")?;
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("\"hooks\" is not a JSON object")?;
    for (event, state) in nested_events(agent) {
        let groups = hooks.entry(event.to_string()).or_insert_with(|| json!([]));
        let groups = groups.as_array_mut().ok_or_else(|| format!("hooks.{event} is not an array"))?;
        let timeout = if agent == "grok" {
            2
        } else if agent == "codex" && matches!(*event, "Interrupt" | "SessionEnd") {
            3
        } else {
            10
        };
        let mut group = json!({"hooks": [{"type": "command", "command": hook_command(cli, agent, state), "timeout": timeout}]});
        let matcher = match (agent, *event) {
            ("claude" | "codex", "SessionStart") => Some("^(startup|resume|clear|fork)$"),
            ("claude", "Notification") => Some("^(permission_prompt|elicitation_dialog|elicitation_url_dialog)$"),
            ("claude", "PreToolUse") => Some("^AskUserQuestion$"),
            ("codex", "PreToolUse") => Some("^request_user_input$"),
            ("grok", "Notification") => Some("^(permission_prompt|idle_prompt)$"),
            _ => None,
        };
        if let Some(matcher) = matcher {
            group["matcher"] = json!(matcher);
        }
        groups.push(group);
        if *event == "PreToolUse" && matches!(agent, "claude" | "codex") {
            groups.push(json!({"hooks": [{
                "type": "command", "command": hook_command(cli, agent, "running"), "timeout": 2
            }]}));
        }
    }
    if agent == "claude" {
        install_claude_usage(settings, cli)?;
    }
    Ok(())
}

/// Wrap the user's status line so the same stdin and output are preserved.
/// Keep its full settings object for lossless uninstall/reinstall.
fn install_claude_usage(settings: &mut Value, cli: &str) -> Result<(), String> {
    let original = settings.get("statusLine").cloned().unwrap_or(Value::Null);
    let mut command = format!("{} agent-usage", shell_quote(cli));
    if !original.is_null() {
        if original["type"] != "command" {
            return Err("cannot forward a Claude statusLine whose type is not command".into());
        }
        let forward = original["command"].as_str().ok_or("statusLine.command is not a string")?;
        command.push_str(&format!(" --forward-command {}", shell_quote(forward)));
    }
    // Store restoration data in a shell comment, keeping Claude's settings
    // object within its documented schema. JSON escapes embedded newlines.
    command.push_str(CLAUDE_USAGE_MARKER);
    command.push_str(&serde_json::to_string(&original).unwrap());
    let mut status = if original.is_object() { original.clone() } else { json!({}) };
    status["type"] = json!("command");
    status["command"] = json!(command);
    settings["statusLine"] = status;
    Ok(())
}

/// Remove every hook entry whose command carries our marker.
pub fn uninstall_nested(settings: &mut Value) {
    let original = settings["statusLine"]["command"].as_str().and_then(|command| {
        if !command.contains(" agent-usage") {
            return None;
        }
        command
            .match_indices(CLAUDE_USAGE_MARKER)
            .find_map(|(index, _)| serde_json::from_str::<Value>(&command[index + CLAUDE_USAGE_MARKER.len()..]).ok())
    });
    if let Some(original) = original {
        if original.is_null() {
            settings.as_object_mut().unwrap().remove("statusLine");
        } else {
            settings["statusLine"] = original;
        }
    }
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for groups in hooks.values_mut() {
        if let Some(groups) = groups.as_array_mut() {
            for g in groups.iter_mut() {
                if let Some(list) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                    list.retain(|h| !h.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(MARKER)));
                }
            }
            groups.retain(|g| g.get("hooks").and_then(Value::as_array).is_none_or(|l| !l.is_empty()));
        }
    }
    hooks.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
    if hooks.is_empty() {
        settings.as_object_mut().unwrap().remove("hooks");
    }
}

/// Codex lifecycle hooks use the same nested format in an inline TOML table.
/// Preserve user hooks and notify programs, migrating our legacy notify entry
/// so completion isn't reported twice.
pub fn install_codex(toml_text: &str, cli: &str) -> Result<String, String> {
    let mut doc: toml::Table = toml::from_str(toml_text).map_err(|e| format!("config.toml: {e}"))?;
    let mut settings = json!({});
    if let Some(hooks) = doc.get("hooks") {
        settings["hooks"] = serde_json::to_value(hooks).map_err(|e| e.to_string())?;
    }
    install_nested(&mut settings, "codex", cli)?;
    doc.insert(
        "hooks".into(),
        toml::Value::try_from(&settings["hooks"]).map_err(|e| e.to_string())?,
    );
    remove_codex_notify(&mut doc);
    toml::to_string(&doc).map_err(|e| e.to_string())
}

pub fn uninstall_codex(toml_text: &str) -> Result<String, String> {
    let mut doc: toml::Table = toml::from_str(toml_text).map_err(|e| format!("config.toml: {e}"))?;
    if let Some(hooks) = doc.get("hooks") {
        let mut settings = json!({"hooks": serde_json::to_value(hooks).map_err(|e| e.to_string())?});
        uninstall_nested(&mut settings);
        if let Some(hooks) = settings.get("hooks") {
            doc.insert("hooks".into(), toml::Value::try_from(hooks).map_err(|e| e.to_string())?);
        } else {
            doc.remove("hooks");
        }
    }
    remove_codex_notify(&mut doc);
    toml::to_string(&doc).map_err(|e| e.to_string())
}

fn remove_codex_notify(doc: &mut toml::Table) {
    if doc
        .get("notify")
        .and_then(|v| v.as_array())
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(MARKER)))
    {
        doc.remove("notify");
    }
}

pub fn opencode_plugin(cli: &str) -> String {
    let cli_js = serde_json::to_string(cli).unwrap();
    format!(
        r#"// {MARKER}: reports OpenCode session state to oxishell. Managed by `oxi hooks`.
export const Oxishell = async ({{ $ }}) => {{
  if (!process.env.OXISHELL_PANE_ID) return {{}};
  const send = async (state, message) => {{
    try {{ await $`${{{cli_js}}} agent-event --agent opencode --state ${{state}} --message ${{message || ""}}`.quiet(); }} catch {{}}
  }};
  return {{
    event: async ({{ event }}) => {{
      const t = event?.type;
      const p = event?.properties || event?.data || {{}};
      if (t === "session.idle") await send("idle", "");
      else if (t === "session.status" && p?.status?.type === "idle") await send("idle", "");
      else if (t === "session.status" && p?.status?.type === "busy") await send("running", "");
      else if (t === "permission.updated" || t === "permission.asked") await send("waiting", p?.title || "Permission requested");
    }},
  }};
}};
"#
    )
}

fn agy_handler(cli: &str, state: &str) -> Value {
    json!({"type": "command", "command": hook_command(cli, "agy", state), "timeout": 10})
}

/// Add our named hook (`"oxishell"`) to Antigravity's `hooks.json`,
/// preserving any other named hooks.
pub fn install_agy(hooks: &mut Value, cli: &str) -> Result<(), String> {
    uninstall_agy(hooks);
    let obj = hooks.as_object_mut().ok_or("hooks.json is not a JSON object")?;
    if obj.contains_key("oxishell") {
        return Err("hooks.json already defines an \"oxishell\" hook not created by oxishell".into());
    }
    obj.insert(
        "oxishell".into(),
        json!({
            "SessionStart": [agy_handler(cli, "idle")],
            "PreInvocation": [agy_handler(cli, "running")],
            "PreToolUse": [{"matcher": "^ask_question$", "hooks": [agy_handler(cli, "waiting")]}],
            "PostToolUse": [{"matcher": "^ask_question$", "hooks": [agy_handler(cli, "running")]}],
            "Stop": [agy_handler(cli, "idle")],
        }),
    );
    Ok(())
}

/// Remove every oxishell-tagged hook entry from Antigravity's `hooks.json`.
pub fn uninstall_agy(hooks: &mut Value) {
    let Some(obj) = hooks.as_object_mut() else {
        return;
    };
    let is_ours = |h: &Value| h.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(MARKER));
    for named in obj.values_mut() {
        let Some(events) = named.as_object_mut() else {
            continue;
        };
        for (event, list) in events.iter_mut() {
            let Some(items) = list.as_array_mut() else {
                continue;
            };
            if matches!(event.as_str(), "PreToolUse" | "PostToolUse") {
                for group in items.iter_mut() {
                    if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                        handlers.retain(|h| !is_ours(h));
                    }
                }
                items.retain(|g| g.get("hooks").and_then(Value::as_array).is_none_or(|l| !l.is_empty()));
            } else {
                items.retain(|h| !is_ours(h));
            }
        }
        events.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
    }
    obj.retain(|_, v| v.as_object().is_none_or(|m| !m.is_empty()));
}

/// Stdout JSON expected by Antigravity hooks (`hooks.json`).
/// `PreToolUse` omits stdout so user permission prompts are never overridden.
pub fn agy_hook_reply(v: Option<&Value>) -> Option<&'static str> {
    match v.and_then(|v| v.get("hookEventName")).and_then(Value::as_str)? {
        "Stop" => Some("{\"decision\":\"\"}"),
        "SessionStart" | "PreInvocation" | "PostInvocation" | "PostToolUse" => Some("{}"),
        _ => None,
    }
}

/// Install hooks for `agent`. Returns the file written.
pub fn install(agent: &str, home: &Path, cli: &str) -> Result<PathBuf, String> {
    let path = settings_path(home, agent).ok_or_else(|| format!("unsupported agent {agent:?}; supported: {}", SUPPORTED.join(", ")))?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let text = match agent {
        "codex" => install_codex(existing.as_deref().unwrap_or(""), cli)?,
        "agy" => {
            let mut v: Value = match &existing {
                Some(t) if !t.trim().is_empty() => serde_json::from_str(t).map_err(|e| format!("{}: {e}", path.display()))?,
                _ => json!({}),
            };
            install_agy(&mut v, cli)?;
            serde_json::to_string_pretty(&v).unwrap() + "\n"
        }
        // The whole file is ours: replace it only when it is (marker), never a
        // user's own plugin of the same name. No backup is needed either way.
        "opencode" => match &existing {
            Some(t) if !t.contains(MARKER) => {
                return Err(format!(
                    "{} exists and was not created by oxishell; rename or remove it first",
                    path.display()
                ))
            }
            Some(_) => return write_settings(&path, &opencode_plugin(cli)),
            None => opencode_plugin(cli),
        },
        _ => {
            let mut v: Value = match &existing {
                Some(t) if !t.trim().is_empty() => serde_json::from_str(t).map_err(|e| format!("{}: {e}", path.display()))?,
                _ => json!({}),
            };
            install_nested(&mut v, agent, cli)?;
            serde_json::to_string_pretty(&v).unwrap() + "\n"
        }
    };
    if let Some(old) = &existing {
        // Keep one backup of the user's original file.
        let bak = path.with_extension(format!("{}.oxishell.bak", path.extension().unwrap_or_default().to_string_lossy()));
        if !bak.exists() {
            std::fs::write(&bak, old).map_err(|e| e.to_string())?;
        }
    }
    write_settings(&path, &text)
}

fn write_settings(path: &Path, text: &str) -> Result<PathBuf, String> {
    crate::paths::write_atomic(path, text.as_bytes(), 0o600).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.to_path_buf())
}

pub fn uninstall(agent: &str, home: &Path) -> Result<PathBuf, String> {
    let path = settings_path(home, agent).ok_or_else(|| format!("unsupported agent {agent:?}"))?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
        Err(e) => return Err(e.to_string()),
    };
    match agent {
        "opencode" => {
            if text.contains(MARKER) {
                std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        "codex" => crate::paths::write_atomic(&path, uninstall_codex(&text)?.as_bytes(), 0o600).map_err(|e| e.to_string())?,
        "agy" => {
            let mut v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            uninstall_agy(&mut v);
            crate::paths::write_atomic(&path, (serde_json::to_string_pretty(&v).unwrap() + "\n").as_bytes(), 0o600)
                .map_err(|e| e.to_string())?;
        }
        _ => {
            let mut v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            uninstall_nested(&mut v);
            crate::paths::write_atomic(&path, (serde_json::to_string_pretty(&v).unwrap() + "\n").as_bytes(), 0o600)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(path)
}

/// What a hook's stdin payload tells us about the agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookInfo {
    pub session: Option<String>,
    /// Human message (notification text, final response preview, question).
    pub message: Option<String>,
    /// Prompt the user just submitted (`UserPromptSubmit`).
    pub prompt: Option<String>,
    /// Model id or display name, when the agent reports one.
    pub model: Option<String>,
    /// A short, display-only tool description. Never used as a notification message.
    pub step: Option<String>,
    pub event: Option<HookEvent>,
    pub turn: Option<String>,
    pub tool_use: Option<String>,
    /// Sent by a thread that is never saved, such as Codex's memory writer. It
    /// runs beside the user's session and does not report that it stopped.
    pub background: bool,
}

/// Lifecycle meaning of a native hook, distinct from the state shown in the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    Start,
    Prompt,
    ModelRequest,
    ToolStart,
    ToolResult,
    Input,
    /// A hook ran before the agent displayed a permission or question prompt.
    ProvisionalInput,
    /// Codex is routing a permission request through automatic review.
    AutoReview,
    Complete,
    Interrupt,
    /// The agent reports it is ready for input without reporting a turn outcome.
    Ready,
    End,
}

impl HookEvent {
    pub fn from_payload(agent: &str, v: &Value) -> Option<Self> {
        if agent == "grok" {
            return Self::from_grok(v);
        }
        if !uses_lifecycle_hooks(agent) {
            return None;
        }
        let field = |name| v.get(name).and_then(Value::as_str);
        // Codex and Antigravity can run hooks on behalf of a subagent in the parent session.
        if agent == "codex" && (v.get("subagent").is_some_and(|s| !s.is_null()) || field("agent_id").is_some_and(|s| !s.is_empty())) {
            return None;
        }
        if agent == "agy" && field("parentConversationId").is_some_and(|s| !s.is_empty()) {
            return None;
        }
        let event = field("hook_event_name").or_else(|| field("hookEventName"))?;
        Some(match (agent, event) {
            ("agy", "SessionStart") => Self::Start,
            ("agy", "PreInvocation") => {
                if v.get("invocationNum").and_then(Value::as_u64).unwrap_or(0) == 0 {
                    Self::Prompt
                } else {
                    Self::ModelRequest
                }
            }
            ("agy", "PreToolUse") if v.pointer("/toolCall/name").and_then(Value::as_str) == Some("ask_question") => Self::ProvisionalInput,
            ("agy", "PostToolUse") if v.pointer("/toolCall/name").and_then(Value::as_str) == Some("ask_question") => Self::ToolResult,
            ("agy", "Stop") => {
                if field("terminationReason") == Some("USER_CANCELED") {
                    Self::Interrupt
                } else {
                    Self::Complete
                }
            }
            ("agy", _) => return None,
            (_, "SessionStart") if field("source") != Some("compact") => Self::Start,
            (_, "UserPromptSubmit") => Self::Prompt,
            ("codex", "PreModelRequest") => Self::ModelRequest,
            ("codex", "PermissionRequest") => Self::ProvisionalInput,
            ("codex", "PreToolUse") if field("tool_name") == Some("request_user_input") => Self::ProvisionalInput,
            ("claude", "PreToolUse") if field("tool_name") == Some("AskUserQuestion") => Self::ProvisionalInput,
            (_, "PreToolUse") if field("tool_name").is_some_and(|name| !name.is_empty()) => Self::ToolStart,
            ("claude", "Notification")
                if matches!(
                    field("notification_type"),
                    Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog")
                ) =>
            {
                Self::Input
            }
            (_, "PostToolUse") | ("claude", "PostToolUseFailure" | "PermissionDenied" | "ElicitationResult") => Self::ToolResult,
            (_, "Stop") => Self::Complete,
            ("claude", "StopFailure") | ("codex", "Interrupt") => Self::Interrupt,
            (_, "SessionEnd") => Self::End,
            _ => return None,
        })
    }

    fn from_grok(v: &Value) -> Option<Self> {
        let field = |name| v.get(name).and_then(Value::as_str);
        if field("subagentType").is_some_and(|kind| !kind.is_empty()) {
            return None;
        }
        let event = field("hook_event_name").or_else(|| field("hookEventName"))?;
        Some(match event {
            "SessionStart" | "session_start" if field("source") != Some("compact") => Self::Start,
            "UserPromptSubmit" | "user_prompt_submit" => Self::Prompt,
            "PreToolUse" | "pre_tool_use" => {
                let tool = field("toolName")?;
                if matches!(
                    tool.strip_prefix("GrokBuild:").unwrap_or(tool),
                    "ask_user_question" | "exit_plan_mode"
                ) {
                    Self::ProvisionalInput
                } else if !tool.is_empty() {
                    Self::ToolStart
                } else {
                    return None;
                }
            }
            "PostToolUse" | "post_tool_use" | "PostToolUseFailure" | "post_tool_use_failure" | "PermissionDenied" | "permission_denied" => {
                Self::ToolResult
            }
            "Notification" | "notification" => match field("notificationType").or_else(|| field("notification_type"))? {
                "permission_prompt" => Self::Input,
                "idle_prompt" => Self::Ready,
                _ => return None,
            },
            // Grok can fire Stop during shutdown as well as on turn completion.
            "Stop" | "stop" if matches!(field("reason"), None | Some("end_turn")) => Self::Complete,
            "StopFailure" | "stop_failure" | "StopCancelled" | "stop_cancelled" => Self::Interrupt,
            "SessionEnd" | "session_end" => Self::End,
            _ => return None,
        })
    }

    pub fn state(self) -> AgentState {
        match self {
            Self::Start | Self::Complete => AgentState::Idle,
            Self::Prompt | Self::ModelRequest | Self::ToolStart | Self::ToolResult => AgentState::Running,
            Self::Input | Self::ProvisionalInput | Self::AutoReview => AgentState::Waiting,
            Self::Interrupt | Self::Ready | Self::End => AgentState::Ended,
        }
    }

    pub fn notifies(self) -> bool {
        matches!(self, Self::Input | Self::ProvisionalInput | Self::AutoReview | Self::Complete)
    }
}

/// A resumed or overridden turn can use a different reviewer than config.toml.
/// Look only at the matching turn's metadata in a bounded local rollout tail.
pub fn codex_uses_auto_review(hook: &Value, root: &Path) -> bool {
    let auto_review = |reviewer: &str| matches!(reviewer, "auto_review" | "guardian_subagent");
    let turn_review = || {
        let turn = hook["turn_id"].as_str()?;
        let sessions = root.join("sessions").canonicalize().ok()?;
        let path = Path::new(hook["transcript_path"].as_str()?).canonicalize().ok()?;
        if !path.starts_with(sessions) || !path.is_file() || path.extension().is_none_or(|ext| ext != "jsonl") {
            return None;
        }
        let (truncated, bytes) = crate::usage::read_rollout_tail(&path)?;
        const CONTEXT: &[u8] = b"\"turn_context\"";
        bytes
            .split_inclusive(|b| *b == b'\n')
            .skip(usize::from(truncated))
            .filter_map(|line| {
                if !line.ends_with(b"\n") || !line.windows(CONTEXT.len()).any(|w| w == CONTEXT) {
                    return None;
                }
                let entry: Value = serde_json::from_slice(line).ok()?;
                let payload = &entry["payload"];
                if entry["type"] != "turn_context" || payload["turn_id"].as_str() != Some(turn) {
                    return None;
                }
                payload["approvals_reviewer"].as_str().map(auto_review)
            })
            .last()
    };
    turn_review().unwrap_or_else(|| {
        std::fs::read_to_string(root.join("config.toml"))
            .ok()
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
            .and_then(|config| config.get("approvals_reviewer").and_then(toml::Value::as_str).map(auto_review))
            .unwrap_or(false)
    })
}

/// Extract session id, message, prompt and model from a hook's stdin payload.
pub fn parse_hook_payload(agent: &str, v: &Value) -> HookInfo {
    let event = HookEvent::from_payload(agent, v);
    let tool_start = event == Some(HookEvent::ToolStart);
    // A command approval's free-form description can repeat the command or
    // its arguments. The approval alert can use its generic title instead.
    let command_approval = agent == "codex"
        && event == Some(HookEvent::ProvisionalInput)
        && v.get("hook_event_name").or_else(|| v.get("hookEventName")).and_then(Value::as_str) == Some("PermissionRequest")
        && steps::command_input(&v["tool_input"]).is_some();
    let omit_message = tool_start || command_approval;
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let session = s("session_id")
        .or_else(|| s("sessionId"))
        .or_else(|| s("thread-id"))
        .or_else(|| s("conversationId"));
    let question = || {
        v.pointer("/tool_input/questions/0/question")
            .or_else(|| v.pointer("/toolCall/args/questions/0/question"))
            .or_else(|| v.pointer("/toolInput/questions/0/question"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let message = match (agent, omit_message) {
        (_, true) => None,
        ("codex" | "claude", false) => s("last_assistant_message")
            .or_else(|| s("last-assistant-message"))
            .or_else(|| s("message"))
            .or_else(|| v.pointer("/tool_input/description").and_then(Value::as_str).map(str::to_string))
            .or_else(question),
        ("agy", false) => question().or_else(|| s("error").filter(|e| !e.is_empty())).or_else(|| s("message")),
        // Permission text can repeat the full command. Only surface explicit
        // questions and the final answer, never approval or error details.
        ("grok", false) => match event {
            Some(HookEvent::ProvisionalInput) => question(),
            Some(HookEvent::Complete) => s("lastAssistantMessage"),
            _ => None,
        },
        _ => s("message"),
    };
    let model = s("model")
        .or_else(|| s("modelName"))
        .or_else(|| s("modelId"))
        .or_else(|| v.pointer("/model/display_name").and_then(Value::as_str).map(str::to_string))
        .or_else(|| v.pointer("/model/id").and_then(Value::as_str).map(str::to_string));
    HookInfo {
        session,
        message,
        prompt: if omit_message {
            None
        } else {
            s("prompt").or_else(|| s("lastUserInput"))
        },
        model,
        step: if tool_start { tool_step(agent, v) } else { None },
        event,
        turn: s("turn_id")
            .or_else(|| s("turn-id"))
            .or_else(|| s("prompt_id"))
            .or_else(|| s("promptId"))
            .or_else(|| s("executionId")),
        // Codex sends null here for threads it does not write to disk.
        background: agent == "codex" && v.get("transcript_path").is_some_and(Value::is_null),
        tool_use: s("tool_use_id")
            .or_else(|| s("toolUseId"))
            .or_else(|| v.pointer("/toolCall/id").and_then(Value::as_str).map(str::to_string)),
    }
}

/// Command that resumes a session; only ever typed into a pane on explicit user action.
pub fn resume_command(agent: &str, session: &str) -> Option<String> {
    if session.is_empty() || !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None; // never build commands from unexpected characters
    }
    Some(match agent {
        "claude" => format!("claude --resume {session}"),
        "codex" => format!("codex resume {session}"),
        "gemini" => format!("gemini --resume {session}"),
        "agy" => format!("agy --resume {session}"),
        "qoder" => format!("qodercli --resume {session}"),
        "opencode" => format!("opencode --session {session}"),
        "grok" if !session.starts_with('-') => format!("grok --resume {session}"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_payloads_keep_turn_ids_and_display_safe_steps() {
        let step = parse_hook_payload(
            "grok",
            &json!({
                "hookEventName": "pre_tool_use", "sessionId": "grok-session-1", "promptId": "opaque-turn", "toolUseId": "tool-1",
                "toolName": "run_terminal_command", "toolInput": {"command": "/usr/bin/cargo test --private"},
                "message": "private", "prompt": "private"
            }),
        );
        assert_eq!(step.event, Some(HookEvent::ToolStart));
        assert_eq!(step.session.as_deref(), Some("grok-session-1"));
        assert_eq!(step.turn.as_deref(), Some("opaque-turn"));
        assert_eq!(step.tool_use.as_deref(), Some("tool-1"));
        assert_eq!(step.step.as_deref(), Some("Running cargo test"));
        assert_eq!(step.message, None);
        assert_eq!(step.prompt, None);

        let question = parse_hook_payload(
            "grok",
            &json!({
                "hook_event_name": "PreToolUse", "toolName": "GrokBuild:ask_user_question",
                "toolInput": {"questions": [{"question": "Which option?"}]}
            }),
        );
        assert_eq!(question.event, Some(HookEvent::ProvisionalInput));
        assert_eq!(question.message.as_deref(), Some("Which option?"));
        assert_eq!(question.step, None);

        assert_eq!(
            resume_command("grok", "grok-session-1").as_deref(),
            Some("grok --resume grok-session-1")
        );
        assert_eq!(resume_command("grok", "--always-approve"), None);
        assert_eq!(resume_command("grok", "id; echo private"), None);
    }

    #[test]
    fn codex_threads_without_a_transcript_are_background() {
        let hook = |agent: &str, extra: Value| {
            let mut v = json!({"hook_event_name": "SessionStart", "source": "startup", "session_id": "s-1"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            parse_hook_payload(agent, &v).background
        };
        assert!(hook("codex", json!({"transcript_path": null})));
        assert!(!hook("codex", json!({"transcript_path": "/home/u/.codex/sessions/rollout.jsonl"})));
        assert!(!hook("codex", json!({})), "older versions may not send the field");
        assert!(!hook("claude", json!({"transcript_path": null})));
    }

    #[test]
    fn hooks_installed_follows_install_and_uninstall() {
        let home = std::env::temp_dir().join(format!("oxishell-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".gemini")).unwrap();
        std::fs::create_dir_all(home.join(".config/opencode/plugins")).unwrap();
        for agent in ["gemini", "agy", "opencode"] {
            assert!(!hooks_installed(&home, agent), "{agent}");
            install(agent, &home, "/usr/bin/oxi").unwrap();
            assert!(hooks_installed(&home, agent), "{agent}");
            uninstall(agent, &home).unwrap();
            assert!(!hooks_installed(&home, agent), "{agent}");
        }
        assert_eq!(binary("qoder"), "qodercli");
        assert_eq!(binary("claude"), "claude");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn nested_install_is_idempotent_and_preserves_user_hooks() {
        let mut v = json!({"model": "x", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}});
        install_nested(&mut v, "claude", "/usr/bin/oxi").unwrap();
        install_nested(&mut v, "claude", "/usr/bin/oxi").unwrap();
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "user hook kept, ours added once: {v}");
        assert!(v["hooks"]["Notification"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("--state waiting"));
        let pre_tool = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_tool.len(), 2);
        assert_eq!(pre_tool[0]["matcher"], "^AskUserQuestion$");
        assert_eq!(pre_tool[0]["hooks"][0]["timeout"], 10);
        assert!(pre_tool[1].get("matcher").is_none());
        assert_eq!(pre_tool[1]["hooks"][0]["timeout"], 2);
        assert_eq!(
            pre_tool[1]["hooks"][0]["command"],
            hook_command("/usr/bin/oxi", "claude", "running")
        );
        uninstall_nested(&mut v);
        assert_eq!(
            v,
            json!({"model": "x", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}})
        );
    }

    #[test]
    fn claude_usage_preserves_status_line_and_restores_it_on_uninstall() {
        let original = json!({"statusLine": {"type": "command", "command": "printf '%s' \"$(cat)\"", "padding": 2}, "model": "custom"});
        let mut settings = original.clone();
        install_nested(&mut settings, "claude", "/my dir/oxi").unwrap();
        let installed = settings.clone();
        assert_eq!(settings["statusLine"]["padding"], 2);
        assert!(settings["statusLine"]["command"].as_str().unwrap().contains("--forward-command"));
        install_nested(&mut settings, "claude", "/my dir/oxi").unwrap();
        assert_eq!(settings, installed);
        uninstall_nested(&mut settings);
        assert_eq!(settings, original);
    }

    #[test]
    fn gemini_and_qoder_events() {
        let mut v = json!({});
        install_nested(&mut v, "gemini", "oxi").unwrap();
        assert!(v["hooks"]["AfterAgent"].is_array() && v["hooks"]["BeforeAgent"].is_array());
        let mut q = json!({});
        install_nested(&mut q, "qoder", "oxi").unwrap();
        assert!(q["hooks"]["Stop"].is_array());
        uninstall_nested(&mut q);
        assert_eq!(q, json!({}));
    }

    #[test]
    fn codex_install_preserves_user_config_and_hooks() {
        let original = r#"
model = "custom-model"
notify = ["my-notifier"]
[features]
hooks = false
[[hooks.Stop]]
matcher = ""
[[hooks.Stop.hooks]]
type = "command"
command = "say done"
timeout = 20
"#;
        let t = install_codex(original, "/my dir/it's/oxi").unwrap();
        let doc: toml::Table = toml::from_str(&t).unwrap();
        assert_eq!(doc["model"].as_str(), Some("custom-model"));
        assert_eq!(doc["notify"].as_array().unwrap()[0].as_str(), Some("my-notifier"));
        assert_eq!(doc["features"]["hooks"].as_bool(), Some(false));
        let hooks = &doc["hooks"];
        assert_eq!(hooks["Stop"].as_array().unwrap().len(), 2);
        for (event, state) in nested_events("codex") {
            let groups = hooks[event].as_array().unwrap();
            let group = if *event == "PreToolUse" {
                &groups[0]
            } else {
                groups.last().unwrap()
            };
            let command = group["hooks"][0]["command"].as_str().unwrap();
            assert_eq!(command, hook_command("/my dir/it's/oxi", "codex", state));
            let timeout = group["hooks"][0]["timeout"].as_integer().unwrap();
            assert_eq!(timeout, if matches!(*event, "SessionEnd" | "Interrupt") { 3 } else { 10 });
        }
        assert_eq!(hooks["PreToolUse"][0]["matcher"].as_str(), Some("^request_user_input$"));
        let pre_tool = hooks["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_tool.len(), 2);
        assert!(pre_tool[1].get("matcher").is_none());
        assert_eq!(pre_tool[1]["hooks"][0]["timeout"].as_integer(), Some(2));
        assert_eq!(
            pre_tool[1]["hooks"][0]["command"].as_str(),
            Some(hook_command("/my dir/it's/oxi", "codex", "running").as_str())
        );
        let again = install_codex(&t, "/my dir/it's/oxi").unwrap();
        assert_eq!(again, t);
        let removed = uninstall_codex(&t).unwrap();
        assert_eq!(
            toml::from_str::<toml::Table>(&removed).unwrap(),
            toml::from_str::<toml::Table>(original).unwrap()
        );
        assert!(install_codex("hooks = false", "oxi").is_err());
        assert!(install_codex("[hooks]\nStop = false", "oxi").is_err());
        assert!(install_codex("{broken", "oxi").is_err());
    }

    #[test]
    fn pre_tool_events_distinguish_steps_from_questions() {
        for (agent, question_tool, turn_key) in [
            ("claude", "AskUserQuestion", "prompt_id"),
            ("codex", "request_user_input", "turn_id"),
        ] {
            let mut payload = json!({
                "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "call-1",
                "tool_input": {"command": "cargo test --test private-fixture", "description": "private-fixture"}
            });
            payload[turn_key] = json!("turn-1");
            let hook = parse_hook_payload(agent, &payload);
            assert_eq!(hook.turn.as_deref(), Some("turn-1"));
            assert_eq!(hook.event, Some(HookEvent::ToolStart));
            assert_eq!(hook.step.as_deref(), Some("Running cargo test"));
            assert_eq!(hook.message, None);
            assert!(!hook.event.unwrap().notifies());
            assert_eq!(hook.event.unwrap().state(), AgentState::Running);

            payload["tool_name"] = json!(question_tool);
            let hook = parse_hook_payload(agent, &payload);
            assert_eq!(hook.event, Some(HookEvent::ProvisionalInput));
            assert_eq!(hook.step, None);
            payload["hook_event_name"] = json!("PostToolUse");
            assert_eq!(parse_hook_payload(agent, &payload).step, None);
        }
    }

    #[test]
    fn codex_migrates_legacy_notify_without_duplicate_completion() {
        let legacy =
            format!("model = \"custom-model\"\nnotify = [\"oxi\", \"agent-event\", \"--marker\", \"{MARKER}\", \"--codex-json\"]\n");
        let t = install_codex(&legacy, "oxi").unwrap();
        let doc: toml::Table = toml::from_str(&t).unwrap();
        assert!(!doc.contains_key("notify"));
        assert_eq!(doc["hooks"]["Stop"].as_array().unwrap().len(), 1);
        let removed: toml::Table = toml::from_str(&uninstall_codex(&t).unwrap()).unwrap();
        assert!(!removed.contains_key("notify") && !removed.contains_key("hooks"));
        assert_eq!(removed["model"].as_str(), Some("custom-model"));
        let old_removed: toml::Table = toml::from_str(&uninstall_codex(&legacy).unwrap()).unwrap();
        assert_eq!(old_removed, removed);
        let empty = install_codex("", "oxi").unwrap();
        assert!(toml::from_str::<toml::Table>(&uninstall_codex(&empty).unwrap()).unwrap().is_empty());
    }

    #[test]
    fn codex_payloads_include_completion_approvals_and_questions() {
        for (payload, session, message) in [
            (
                json!({"thread-id": "legacy-1", "last-assistant-message": "Legacy done"}),
                "legacy-1",
                "Legacy done",
            ),
            (json!({"session_id": "sess-1", "last_assistant_message": "Done"}), "sess-1", "Done"),
            (
                json!({"session_id": "sess-1", "tool_input": {"description": "Allow a command?"}}),
                "sess-1",
                "Allow a command?",
            ),
            (
                json!({"session_id": "sess-1", "tool_input": {"questions": [{"question": "Which option?"}]}}),
                "sess-1",
                "Which option?",
            ),
        ] {
            let h = parse_hook_payload("codex", &payload);
            assert_eq!(h.session.as_deref(), Some(session));
            assert_eq!(h.message.as_deref(), Some(message));
        }
        assert_eq!(
            parse_hook_payload("codex", &json!({"tool_input": {"command": "private command"}})),
            HookInfo::default()
        );
    }

    #[test]
    fn codex_command_approvals_do_not_carry_free_form_command_text() {
        for input in [
            json!({"command": "printf fixture-secret", "description": "Run printf fixture-secret?"}),
            json!({"command": null, "cmd": ["printf", "fixture-secret"], "description": "Print fixture-secret?"}),
        ] {
            let hook = parse_hook_payload(
                "codex",
                &json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": input}),
            );
            assert_eq!(hook.event, Some(HookEvent::ProvisionalInput));
            assert_eq!(hook.message, None);
        }
        let hook = parse_hook_payload(
            "codex",
            &json!({
                "hook_event_name": "PermissionRequest", "tool_name": "Bash",
                "message": "fixture-secret", "prompt": "fixture-secret",
                "tool_input": {"command": "printf fixture-secret"}
            }),
        );
        assert_eq!(hook.message, None);
        assert_eq!(hook.prompt, None);
        assert_eq!(hook.step, None);
    }

    #[test]
    fn install_and_uninstall_files() {
        let home = std::env::temp_dir().join(format!("oxishell-agents-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".gemini")).unwrap();
        std::fs::write(home.join(".gemini/settings.json"), "{\"theme\":\"x\"}").unwrap();
        let p = install("gemini", &home, "oxi").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["theme"], "x");
        assert!(home.join(".gemini/settings.json.oxishell.bak").exists());
        uninstall("gemini", &home).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v, json!({"theme": "x"}));
        let op = install("opencode", &home, "oxi").unwrap();
        assert!(std::fs::read_to_string(&op).unwrap().contains("session.idle"));
        uninstall("opencode", &home).unwrap();
        assert!(!op.exists());
        // Corrupt settings are not overwritten.
        std::fs::write(home.join(".gemini/settings.json"), "{broken").unwrap();
        assert!(install("gemini", &home, "oxi").is_err());
        assert!(install("nope", &home, "oxi").is_err());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn opencode_install_never_replaces_a_users_own_plugin() {
        let home = std::env::temp_dir().join(format!("oxishell-opencode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join(".config/opencode/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let plugin = dir.join("oxishell.js");
        let mine = "export const Mine = async () => ({});\n";
        std::fs::write(&plugin, mine).unwrap();

        let err = install("opencode", &home, "oxi").unwrap_err();
        assert!(err.contains("not created by oxishell"), "{err}");
        assert_eq!(std::fs::read_to_string(&plugin).unwrap(), mine, "user plugin untouched");
        assert!(!hooks_installed(&home, "opencode"));
        uninstall("opencode", &home).unwrap();
        assert_eq!(std::fs::read_to_string(&plugin).unwrap(), mine, "uninstall leaves it alone");

        // Our own file is replaced on reinstall (e.g. a new `oxi` path) and removed on uninstall.
        std::fs::remove_file(&plugin).unwrap();
        install("opencode", &home, "/old/oxi").unwrap();
        install("opencode", &home, "/new/oxi").unwrap();
        let text = std::fs::read_to_string(&plugin).unwrap();
        assert!(text.contains("/new/oxi") && !text.contains("/old/oxi"));
        uninstall("opencode", &home).unwrap();
        assert!(!plugin.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no backup left behind");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn hook_payload_carries_prompt_and_model() {
        let h = parse_hook_payload("claude", &json!({"session_id": "s1", "prompt": "fix login\nmore"}));
        assert_eq!(h.prompt.as_deref(), Some("fix login\nmore"));
        let h = parse_hook_payload("codex", &json!({"session_id": "s2", "model": "gpt-5-codex", "prompt": "x"}));
        assert_eq!(h.model.as_deref(), Some("gpt-5-codex"));
        let h = parse_hook_payload("claude", &json!({"model": {"id": "claude-opus-5-5", "display_name": "Opus 5.5"}}));
        assert_eq!(h.model.as_deref(), Some("Opus 5.5"));
        let h = parse_hook_payload("claude", &json!({"model": {"id": "claude-opus-5-5"}}));
        assert_eq!(h.model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn payload_and_resume() {
        let h = parse_hook_payload("claude", &json!({"session_id": "abc-1", "message": "Claude needs your permission"}));
        assert_eq!(h.session.as_deref(), Some("abc-1"));
        assert_eq!(h.message.as_deref(), Some("Claude needs your permission"));
        assert_eq!(resume_command("claude", "abc-1").unwrap(), "claude --resume abc-1");
        assert_eq!(resume_command("agy", "abc-1").unwrap(), "agy --resume abc-1");
        assert_eq!(resume_command("claude", "x; rm -rf ~"), None);
        assert_eq!(resume_command("unknown", "abc"), None);
        assert_eq!(shell_quote("/usr/bin/oxi"), "/usr/bin/oxi");
        assert_eq!(shell_quote("/my dir/it's"), "'/my dir/it'\\''s'");
    }

    #[test]
    fn agy_install_preserves_other_named_hooks_and_uninstalls_cleanly() {
        let home = std::env::temp_dir().join(format!("oxishell-agy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join(".gemini/config");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hooks.json");
        let existing = json!({
            "lint-checker": {
                "PostToolUse": [{"matcher": "run_command", "hooks": [{"type": "command", "command": "./lint.sh"}]}]
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&existing).unwrap()).unwrap();

        install("agy", &home, "/usr/bin/oxi").unwrap();
        install("agy", &home, "/usr/bin/oxi").unwrap();
        assert!(hooks_installed(&home, "agy"));
        assert!(dir.join("hooks.json.oxishell.bak").exists());
        let installed: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(installed["lint-checker"], existing["lint-checker"]);
        assert!(installed["oxishell"]["SessionStart"][0]["command"]
            .as_str()
            .unwrap()
            .contains("--agent agy"));
        assert_eq!(installed["oxishell"]["PreToolUse"][0]["matcher"], "^ask_question$");

        uninstall("agy", &home).unwrap();
        assert!(!hooks_installed(&home, "agy"));
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after, existing);

        // User's own "oxishell" entry without our marker is never overwritten.
        std::fs::write(&path, r#"{"oxishell":{"Stop":[{"type":"command","command":"custom"}]}}"#).unwrap();
        assert!(install("agy", &home, "/usr/bin/oxi").is_err());

        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn agy_payloads_and_replies_cover_lifecycle_and_subagents() {
        let start = json!({"hookEventName": "SessionStart", "conversationId": "conv-1", "modelName": "gemini-4-hydrogen-high"});
        let h = parse_hook_payload("agy", &start);
        assert_eq!(h.event, Some(HookEvent::Start));
        assert_eq!(h.session.as_deref(), Some("conv-1"));
        assert_eq!(h.model.as_deref(), Some("gemini-4-hydrogen-high"));
        assert_eq!(agy_hook_reply(Some(&start)), Some("{}"));

        let prompt = json!({
            "hookEventName": "PreInvocation",
            "invocationNum": 0,
            "executionId": "exec-1",
            "conversationId": "conv-1",
            "lastUserInput": "fix tests\nmore"
        });
        let h = parse_hook_payload("agy", &prompt);
        assert_eq!(h.event, Some(HookEvent::Prompt));
        assert_eq!(h.turn.as_deref(), Some("exec-1"));
        assert_eq!(h.prompt.as_deref(), Some("fix tests\nmore"));
        assert_eq!(agy_hook_reply(Some(&prompt)), Some("{}"));

        let followup = json!({"hookEventName": "PreInvocation", "invocationNum": 1, "executionId": "exec-1"});
        assert_eq!(parse_hook_payload("agy", &followup).event, Some(HookEvent::ModelRequest));

        let ask = json!({
            "hookEventName": "PreToolUse",
            "conversationId": "conv-1",
            "executionId": "exec-1",
            "toolCall": {"id": "call-1", "name": "ask_question", "args": {"questions": [{"question": "Which branch?"}]}}
        });
        let h = parse_hook_payload("agy", &ask);
        assert_eq!(h.event, Some(HookEvent::ProvisionalInput));
        assert_eq!(h.tool_use.as_deref(), Some("call-1"));
        assert_eq!(h.message.as_deref(), Some("Which branch?"));
        assert_eq!(agy_hook_reply(Some(&ask)), None);

        let other_tool = json!({"hookEventName": "PreToolUse", "toolCall": {"id": "call-2", "name": "run_command"}});
        assert_eq!(parse_hook_payload("agy", &other_tool).event, None);

        let answered = json!({
            "hookEventName": "PostToolUse",
            "conversationId": "conv-1",
            "executionId": "exec-1",
            "toolCall": {"id": "call-1", "name": "ask_question"}
        });
        assert_eq!(parse_hook_payload("agy", &answered).event, Some(HookEvent::ToolResult));
        assert_eq!(agy_hook_reply(Some(&answered)), Some("{}"));

        let stop =
            json!({"hookEventName": "Stop", "conversationId": "conv-1", "executionId": "exec-1", "terminationReason": "NO_TOOL_CALL"});
        assert_eq!(parse_hook_payload("agy", &stop).event, Some(HookEvent::Complete));
        assert_eq!(agy_hook_reply(Some(&stop)), Some("{\"decision\":\"\"}"));

        let canceled =
            json!({"hookEventName": "Stop", "conversationId": "conv-1", "executionId": "exec-1", "terminationReason": "USER_CANCELED"});
        assert_eq!(parse_hook_payload("agy", &canceled).event, Some(HookEvent::Interrupt));

        let subagent = json!({"hookEventName": "Stop", "conversationId": "sub-1", "parentConversationId": "conv-1"});
        assert_eq!(parse_hook_payload("agy", &subagent).event, None);
    }
}
