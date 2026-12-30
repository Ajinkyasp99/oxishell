//! User configuration (`~/.config/oxishell/config.toml`).
//!
//! Unknown keys are rejected so typos are reported; an invalid file falls
//! back to defaults and the error is surfaced in the UI rather than crashing.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct Config {
    pub appearance: Appearance,
    pub terminal: Terminal,
    pub ipc: Ipc,
    pub session: Session,
    pub notifications: Notifications,
    pub agents: Agents,
    pub editor: Editor,
    pub updates: Updates,
    pub compose: Compose,
    pub usage: UsageView,
    pub git: Git,
    /// Action name -> GTK accelerator string (e.g. "<Ctrl><Shift>e").
    pub shortcuts: BTreeMap<String, String>,
    /// Custom project commands shown in the command palette.
    pub commands: Vec<CustomCommand>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agents {
    pub status_strip: bool,
    pub sidebar_step: bool,
}

impl Default for Agents {
    fn default() -> Self {
        Self {
            status_strip: true,
            sidebar_step: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    /// "system", "light" or "dark".
    pub mode: String,
    /// Theme id (Warp theme file name without extension, or "default"); see [`crate::theme`].
    /// Unknown themes fall back to "default" with a warning.
    pub theme: String,
    /// Pango font description.
    pub font: String,
    pub sidebar_width: i32,
    pub sidebar_visible: bool,
    /// Show Warp-style context chips (environment, directory, git) above terminals.
    pub chips: bool,
    /// Faint workspace name centred behind the terminals.
    pub watermark: bool,
    /// Hide the header buttons (not the window controls) until the pointer
    /// reaches the header.
    pub autohide_buttons: bool,
    /// Window background opacity in percent (50–100). Text stays opaque.
    pub opacity: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    /// Shell program; empty means $SHELL, then the passwd entry, then /bin/sh.
    pub shell: String,
    pub scrollback_lines: i64,
    pub confirm_close_running: bool,
    /// Inline command suggestions from shell history (ghost text, accept with →).
    pub suggestions: bool,
    /// Replace the shell prompt with a compact `❯` inside oxishell panes
    /// (green, red after a failed command). Applies to new terminals.
    pub compact_prompt: bool,
    /// "block" (solid bar), "ibeam" (vertical line) or "underline" (horizontal line).
    pub cursor_shape: String,
    pub cursor_blink: bool,
    /// Turn pastel/near-white ANSI colours of the theme into vivid ones so
    /// coloured program output (git, ls, grep, compilers) stands out.
    pub vivid_colors: bool,
    /// Colour the command you type (and keep program output in the normal
    /// colour) with the compact prompt. Applies to new terminals.
    pub highlight_commands: bool,
    /// Pressing ↑ at the shell prompt opens a history panel (Warp style),
    /// filtered by what is already typed.
    pub history_panel: bool,
    /// Warp-style command blocks: a separator and a header (folder, branch,
    /// exit status, duration) above every command. Applies to new terminals.
    pub command_blocks: bool,
    /// Line spacing as a multiple of the font's line height (1.0 to 2.0).
    pub line_height: f64,
    /// Space between the pane edge and the text, in pixels (0 to 32).
    pub padding: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ipc {
    pub enabled: bool,
    /// Allow `oxi send` to type text into panes. Off by default.
    pub allow_send: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Session {
    pub restore: bool,
    /// Removed setting (older versions offered a tmux backend). Accepted and
    /// ignored so existing config files keep loading; never written back.
    #[serde(default, rename = "backend", skip_serializing)]
    pub legacy_backend: Option<toml::Value>,
    /// Replay this many lines of each pane's previous output after a restart
    /// (display-only). 0 (default) = terminals start clean at the top and no
    /// terminal output is written to disk.
    pub replay_lines: usize,
    /// Removed setting (replaced by `replay_lines`, now off by default).
    /// Accepted and ignored so existing config files keep loading.
    #[serde(default, rename = "scrollback_lines", skip_serializing)]
    pub legacy_scrollback_lines: Option<toml::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub desktop: bool,
    /// Treat the terminal bell as an attention request.
    pub bell_attention: bool,
    /// Desktop notifications play a sound (from the system sound theme).
    pub sound: bool,
    /// Notify when a shell command that ran for a while finishes in a pane
    /// you are not looking at.
    pub command_finished: bool,
    /// How long (seconds) a command must run before its end is notified.
    pub command_min_seconds: u64,
    /// Notify once when an agent's 5-hour or weekly limit passes 80% and 95%.
    pub usage_alerts: bool,
}

/// Agent usage in the status bar and its popover (Settings → Stats & usage).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageView {
    /// Show "Used 32% 41%" in the status bar while Claude Code or Codex runs.
    pub status_bar: bool,
    /// What the numbers count: "used" or "left" of each limit.
    pub show: String,
    /// The popover shows both limits under each agent, not just the 5-hour one.
    pub detailed: bool,
    /// Track each agent's limits (status bar, popover and limit alerts).
    pub claude: bool,
    pub codex: bool,
}

impl Default for UsageView {
    fn default() -> Self {
        Self {
            status_bar: true,
            show: "used".into(),
            detailed: false,
            claude: true,
            codex: true,
        }
    }
}

/// The Source Control panel and diff tabs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Git {
    /// Commit with nothing staged: "ask", "always" (stage everything and
    /// commit) or "never".
    pub smart_commit: String,
    /// Ask before discarding changes.
    pub confirm_discard: bool,
    /// "auto" (inline below 800 px), "side-by-side" or "inline".
    pub diff_layout: String,
    /// Up to 1.4: fold unchanged lines in diffs. Still read, so older files
    /// load; diffs always show the whole file and it is not written back.
    #[serde(default, rename = "hide_unchanged", skip_serializing)]
    pub legacy_hide_unchanged: Option<toml::Value>,
    /// Lines that differ only in leading or trailing whitespace are equal.
    pub ignore_whitespace: bool,
    /// Changes list: "list" or "tree".
    pub default_view: String,
}

impl Default for Git {
    fn default() -> Self {
        Self {
            smart_commit: "ask".into(),
            confirm_discard: true,
            diff_layout: "auto".into(),
            legacy_hide_unchanged: None,
            ignore_whitespace: false,
            default_view: "list".into(),
        }
    }
}

/// Optional check for a newer release, off by default. The only other network use is the language server
/// download for Go to definition and suggestions, which asks first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Ask GitHub at most once a day whether a newer version is out. Off by default.
    pub check: bool,
}

/// Settings for the file panel and external editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Editor {
    /// Program and arguments, e.g. "code" or "nvim". Empty = `$VISUAL`,
    /// `$EDITOR`, then the first installed graphical editor.
    pub command: String,
    pub autosave: bool,
    pub autosave_delay_ms: u64,
    /// Python whose packages "Go to definition" and suggestions look in: an
    /// interpreter or a virtualenv folder. Empty = the terminal's, the project's, the system's.
    pub python_path: String,
    pub colors: CodeColors,
    /// Offer names while typing in an editor tab.
    pub suggestions: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            command: String::new(),
            autosave: true,
            autosave_delay_ms: 1000,
            python_path: String::new(),
            colors: CodeColors::default(),
            suggestions: true,
        }
    }
}

/// Which parts of Python, JavaScript and TypeScript code editor tabs colour by
/// structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CodeColors {
    pub brackets: bool,
    pub guides: bool,
    pub jsx_tags: bool,
    pub keywords: bool,
    pub variables: bool,
}

impl Default for CodeColors {
    fn default() -> Self {
        Self {
            brackets: true,
            guides: true,
            jsx_tags: true,
            keywords: true,
            variables: true,
        }
    }
}

impl Editor {
    pub fn autosave_delay(&self) -> Option<std::time::Duration> {
        self.autosave
            .then(|| std::time::Duration::from_millis(self.autosave_delay_ms.clamp(250, 10_000)))
    }
}

/// Docker Compose launcher: a pane button that lists the repo's compose files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Compose {
    /// Show the button, the stack bar and the shortcut. Off skips the scan too.
    pub enabled: bool,
    /// Press Enter after typing the command (off: the user presses it).
    pub run_immediately: bool,
    /// Desktop notification when a service exits non-zero or turns unhealthy.
    pub notify_on_crash: bool,
    /// What choosing a file runs: "up", "up -d", "down" or "logs -f".
    pub default_action: String,
    /// Compose program and arguments, e.g. "docker compose". Empty = auto-detect.
    pub command: String,
}

/// Allowed values of `compose.default_action`.
pub const COMPOSE_ACTIONS: &[&str] = &["up", "up -d", "down", "logs -f"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomCommand {
    pub name: String,
    pub command: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: "system".into(),
            theme: "cyber_wave".into(),
            font: "Hack 11".into(),
            sidebar_width: 230,
            sidebar_visible: true,
            chips: true,
            watermark: true,
            autohide_buttons: true,
            opacity: 100,
        }
    }
}
impl Default for Terminal {
    fn default() -> Self {
        Self {
            shell: String::new(),
            scrollback_lines: 10_000,
            confirm_close_running: true,
            suggestions: true,
            compact_prompt: true,
            cursor_shape: "block".into(),
            cursor_blink: true,
            vivid_colors: true,
            highlight_commands: true,
            history_panel: true,
            command_blocks: true,
            line_height: 1.0,
            padding: 8,
        }
    }
}
impl Default for Ipc {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_send: false,
        }
    }
}
impl Default for Session {
    fn default() -> Self {
        Self {
            restore: true,
            legacy_backend: None,
            replay_lines: 0,
            legacy_scrollback_lines: None,
        }
    }
}
impl Default for Compose {
    fn default() -> Self {
        Self {
            enabled: true,
            run_immediately: true,
            notify_on_crash: true,
            default_action: "up".into(),
            command: String::new(),
        }
    }
}
impl Default for Notifications {
    fn default() -> Self {
        Self {
            desktop: true,
            bell_attention: true,
            sound: true,
            command_finished: true,
            command_min_seconds: 10,
            usage_alerts: true,
        }
    }
}

/// Every bindable action with its default accelerator on this platform.
/// Both tables exist on both platforms, so Settings can show either.
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SHORTCUTS: &[(&str, &str, &str)] = DEFAULT_SHORTCUTS_LINUX;
#[cfg(target_os = "macos")]
pub const DEFAULT_SHORTCUTS: &[(&str, &str, &str)] = DEFAULT_SHORTCUTS_MACOS;

/// Every bindable action with its default accelerator (Linux: Ctrl-based).
pub const DEFAULT_SHORTCUTS_LINUX: &[(&str, &str, &str)] = &[
    ("new-workspace", "<Ctrl><Shift>n", "New workspace"),
    ("close-workspace", "<Ctrl><Shift>q", "Close workspace"),
    ("rename-workspace", "<Ctrl><Shift>r", "Rename workspace"),
    ("next-workspace", "<Ctrl>Page_Down", "Next workspace"),
    ("prev-workspace", "<Ctrl>Page_Up", "Previous workspace"),
    ("split-right", "<Ctrl><Shift>e", "Split right"),
    ("split-down", "<Ctrl><Shift>o", "Split down"),
    ("close-pane", "<Ctrl><Shift>w", "Close pane"),
    ("focus-left", "<Alt>Left", "Focus pane left"),
    ("focus-right", "<Alt>Right", "Focus pane right"),
    ("focus-up", "<Alt>Up", "Focus pane up"),
    ("focus-down", "<Alt>Down", "Focus pane down"),
    ("newline", "<Shift>Return", "New line in prompt"),
    ("newline-alt", "<Ctrl>Return", "New line in prompt (alternative)"),
    ("copy", "<Ctrl><Shift>c", "Copy"),
    ("paste", "<Ctrl><Shift>v", "Paste"),
    ("search", "<Ctrl><Shift>f", "Search scrollback"),
    ("command-palette", "<Ctrl><Shift>p", "Command palette"),
    ("toggle-sidebar", "<Ctrl><Shift>b", "Toggle sidebar"),
    ("jump-unread", "<Ctrl><Shift>u", "Jump to latest unread"),
    ("notifications", "<Ctrl><Shift>i", "Show notifications"),
    ("zoom-in", "<Ctrl>equal", "Increase font size"),
    ("zoom-out", "<Ctrl>minus", "Decrease font size"),
    ("zoom-reset", "<Ctrl>0", "Reset font size"),
    ("command-history", "<Ctrl><Shift>h", "Search command history"),
    ("settings", "<Ctrl>comma", "Settings"),
    ("compose-files", "<Ctrl><Shift>l", "Docker Compose files"),
    ("explore-project", "", "Explore Project"),
    ("new-tab", "<Ctrl><Shift>t", "New tab"),
    ("next-tab", "<Ctrl>Tab", "Next tab"),
    ("prev-tab", "<Ctrl><Shift>Tab", "Previous tab"),
    // Unbound: Ctrl+Shift+O, the usual key, is Split down.
    ("open-folder", "", "Open folder as workspace"),
    ("source-control", "<Ctrl><Shift>g", "Show Source Control"),
    ("next-change", "F7", "Next change"),
    ("prev-change", "<Shift>F7", "Previous change"),
    ("go-to-definition", "F12", "Go to definition"),
    ("go-back", "<Ctrl><Alt>minus", "Go back"),
    ("highlight-block", "F8", "Highlight block"),
    ("dim-outside-block", "<Shift>F8", "Dim outside block"),
    // Ctrl on macOS too, as in other editors: ⌘Space is Spotlight.
    ("suggest", "<Ctrl>space", "Show suggestions"),
];

/// Every bindable action with its default accelerator (macOS: Command-based,
/// `<Meta>` in GTK, so Ctrl keys stay with the shell).
pub const DEFAULT_SHORTCUTS_MACOS: &[(&str, &str, &str)] = &[
    ("new-workspace", "<Meta>t", "New workspace"),
    ("close-workspace", "<Meta><Shift>w", "Close workspace"),
    ("rename-workspace", "<Meta><Shift>r", "Rename workspace"),
    ("next-workspace", "<Meta><Shift>braceright", "Next workspace"),
    ("prev-workspace", "<Meta><Shift>braceleft", "Previous workspace"),
    ("split-right", "<Meta>d", "Split right"),
    ("split-down", "<Meta><Shift>d", "Split down"),
    ("close-pane", "<Meta>w", "Close pane"),
    ("focus-left", "<Meta><Alt>Left", "Focus pane left"),
    ("focus-right", "<Meta><Alt>Right", "Focus pane right"),
    ("focus-up", "<Meta><Alt>Up", "Focus pane up"),
    ("focus-down", "<Meta><Alt>Down", "Focus pane down"),
    ("newline", "<Shift>Return", "New line in prompt"),
    ("newline-alt", "<Ctrl>Return", "New line in prompt (alternative)"),
    ("copy", "<Meta>c", "Copy"),
    ("paste", "<Meta>v", "Paste"),
    ("search", "<Meta>f", "Search scrollback"),
    ("command-palette", "<Meta><Shift>p", "Command palette"),
    ("toggle-sidebar", "<Meta><Shift>b", "Toggle sidebar"),
    ("jump-unread", "<Meta><Shift>u", "Jump to latest unread"),
    ("notifications", "<Meta><Shift>i", "Show notifications"),
    ("zoom-in", "<Meta>equal", "Increase font size"),
    ("zoom-out", "<Meta>minus", "Decrease font size"),
    ("zoom-reset", "<Meta>0", "Reset font size"),
    ("command-history", "<Meta><Shift>h", "Search command history"),
    ("settings", "<Meta>comma", "Settings"),
    ("compose-files", "<Meta><Shift>l", "Docker Compose files"),
    ("explore-project", "", "Explore Project"),
    ("new-tab", "<Meta><Shift>t", "New tab"),
    ("next-tab", "<Ctrl>Tab", "Next tab"),
    ("prev-tab", "<Ctrl><Shift>Tab", "Previous tab"),
    ("open-folder", "<Meta>o", "Open folder as workspace"),
    ("source-control", "<Meta><Shift>g", "Show Source Control"),
    ("next-change", "F7", "Next change"),
    ("prev-change", "<Shift>F7", "Previous change"),
    ("go-to-definition", "F12", "Go to definition"),
    ("go-back", "<Ctrl>minus", "Go back"),
    ("highlight-block", "F8", "Highlight block"),
    ("dim-outside-block", "<Shift>F8", "Dim outside block"),
    // Ctrl on macOS too, as in other editors: ⌘Space is Spotlight.
    ("suggest", "<Ctrl>space", "Show suggestions"),
];

/// The primary modifier as shown in help texts: Ctrl, or ⌘ on macOS.
pub const PRIMARY_KEY: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };

/// The default accelerator of `action` (empty if there is none).
pub fn default_shortcut(action: &str) -> &'static str {
    DEFAULT_SHORTCUTS.iter().find(|(a, _, _)| *a == action).map_or("", |(_, k, _)| k)
}

/// `text (shortcut)` with the default shortcut of `action`, for tooltips.
pub fn with_shortcut(text: &str, action: &str) -> String {
    match default_shortcut(action) {
        "" => text.to_string(),
        accel => format!("{text} ({})", accel_label(accel)),
    }
}

/// A GTK accelerator such as `<Ctrl><Shift>b` as people write it: `Ctrl+Shift+B`
/// on Linux, `⇧⌘B` on macOS (Control, Option, Shift, Command order).
pub fn accel_label(accel: &str) -> String {
    accel_label_for(accel, cfg!(target_os = "macos"))
}

/// [`accel_label`] in Linux (`mac` false) or macOS style, on either platform.
pub fn accel_label_for(accel: &str, mac: bool) -> String {
    let mut mods = Vec::new();
    let mut rest = accel;
    while let Some(after) = rest.strip_prefix('<') {
        let Some((m, tail)) = after.split_once('>') else { break };
        mods.push(m.to_ascii_lowercase());
        rest = tail;
    }
    let key = match rest {
        "equal" => "=".to_string(),
        "minus" => "-".into(),
        "plus" => "+".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "braceright" => "}".into(),
        "braceleft" => "{".into(),
        "bracketright" => "]".into(),
        "bracketleft" => "[".into(),
        "Return" if mac => "↩".into(),
        "Return" => "Enter".into(),
        "Left" if mac => "←".into(),
        "Right" if mac => "→".into(),
        "Up" if mac => "↑".into(),
        "Down" if mac => "↓".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.replace('_', " "),
    };
    if mac {
        let order = [
            ("ctrl", "⌃"),
            ("control", "⌃"),
            ("alt", "⌥"),
            ("shift", "⇧"),
            ("meta", "⌘"),
            ("super", "⌘"),
        ];
        let mut out: String = order
            .iter()
            .filter(|(m, _)| mods.iter().any(|x| x == m))
            .map(|(_, sym)| *sym)
            .collect();
        out.push_str(&key);
        out
    } else {
        let name = |m: &str| match m {
            "ctrl" | "control" | "primary" => "Ctrl".to_string(),
            "shift" => "Shift".into(),
            "alt" => "Alt".into(),
            "super" => "Super".into(),
            "meta" => "Meta".into(),
            other => other.to_string(),
        };
        let mut parts: Vec<String> = mods.iter().map(|m| name(m)).collect();
        parts.push(key);
        parts.join("+")
    }
}

impl Config {
    pub fn path() -> PathBuf {
        crate::paths::config_dir().join("config.toml")
    }

    /// Parse TOML text and validate semantic constraints.
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        // Move existing installations off the previous default typeface.
        if cfg.appearance.font == "Monospace 11" {
            cfg.appearance.font = Appearance::default().font;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !["block", "ibeam", "underline"].contains(&self.terminal.cursor_shape.as_str()) {
            return Err(format!(
                "terminal.cursor_shape must be block, ibeam or underline (got {:?})",
                self.terminal.cursor_shape
            ));
        }
        if !["system", "light", "dark"].contains(&self.appearance.mode.as_str()) {
            return Err(format!(
                "appearance.mode must be system, light or dark (got {:?})",
                self.appearance.mode
            ));
        }
        if !(120..=600).contains(&self.appearance.sidebar_width) {
            return Err("appearance.sidebar_width must be between 120 and 600".into());
        }
        if !(50..=100).contains(&self.appearance.opacity) {
            return Err("appearance.opacity must be between 50 and 100".into());
        }
        if !(0..=1_000_000).contains(&self.terminal.scrollback_lines) {
            return Err("terminal.scrollback_lines must be between 0 and 1000000".into());
        }
        if !(1.0..=2.0).contains(&self.terminal.line_height) {
            return Err("terminal.line_height must be between 1.0 and 2.0".into());
        }
        if !(0..=32).contains(&self.terminal.padding) {
            return Err("terminal.padding must be between 0 and 32".into());
        }
        if !["used", "left"].contains(&self.usage.show.as_str()) {
            return Err(format!("usage.show must be used or left (got {:?})", self.usage.show));
        }
        let git_choices: [(&str, &str, &[&str]); 3] = [
            ("git.smart_commit", &self.git.smart_commit, &["ask", "always", "never"]),
            ("git.diff_layout", &self.git.diff_layout, &["auto", "side-by-side", "inline"]),
            ("git.default_view", &self.git.default_view, &["list", "tree"]),
        ];
        for (key, value, allowed) in git_choices {
            if !allowed.contains(&value) {
                return Err(format!("{key} must be {} (got {value:?})", allowed.join(", ")));
            }
        }
        if !COMPOSE_ACTIONS.contains(&self.compose.default_action.as_str()) {
            return Err(format!(
                "compose.default_action must be up, up -d, down or logs -f (got {:?})",
                self.compose.default_action
            ));
        }
        for k in self.shortcuts.keys() {
            if !DEFAULT_SHORTCUTS.iter().any(|(a, _, _)| a == k) {
                return Err(format!("unknown shortcut action {k:?}"));
            }
        }
        for c in &self.commands {
            if c.name.trim().is_empty() || c.command.trim().is_empty() {
                return Err("custom commands need a name and a command".into());
            }
        }
        Ok(())
    }

    /// Load from `path`. Missing file -> defaults. Invalid file -> defaults + error.
    pub fn load_from(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Config::parse(&text) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
        }
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::paths::write_atomic(path, text.as_bytes(), 0o600)
    }

    /// Effective accelerator for every action (user overrides first).
    pub fn effective_shortcuts(&self) -> Vec<(String, String)> {
        DEFAULT_SHORTCUTS
            .iter()
            .map(|(a, d, _)| (a.to_string(), self.shortcuts.get(*a).cloned().unwrap_or_else(|| d.to_string())))
            .collect()
    }

    /// Accelerators bound to more than one action (empty strings ignored).
    pub fn shortcut_conflicts(&self) -> Vec<(String, Vec<String>)> {
        let mut by_accel: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (a, k) in self.effective_shortcuts() {
            if !k.is_empty() {
                by_accel.entry(k.to_lowercase()).or_default().push(a);
            }
        }
        by_accel.into_iter().filter(|(_, v)| v.len() > 1).collect()
    }

    pub fn shell(&self) -> String {
        if !self.terminal.shell.trim().is_empty() {
            return self.terminal.shell.clone();
        }
        login_shell()
    }
}

/// The user's own shell: `$SHELL`, else the passwd entry, else `/bin/sh`.
pub fn login_shell() -> String {
    if let Ok(s) = std::env::var("SHELL") {
        if !s.is_empty() {
            return s;
        }
    }
    passwd_shell().unwrap_or_else(|| "/bin/sh".into())
}

fn passwd_shell() -> Option<String> {
    // SAFETY: getpwuid returns a pointer to static storage or null.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_display_settings_default_and_round_trip() {
        let defaults: Config = toml::from_str("").unwrap();
        assert!(defaults.agents.status_strip && defaults.agents.sidebar_step);
        let partial: Config = toml::from_str("[agents]\nstatus_strip = false").unwrap();
        assert!(!partial.agents.status_strip && partial.agents.sidebar_step);
        let configured: Config = toml::from_str("[agents]\nstatus_strip = false\nsidebar_step = false").unwrap();
        let saved: Config = toml::from_str(&toml::to_string(&configured).unwrap()).unwrap();
        assert_eq!(saved.agents, configured.agents);
        assert!(!saved.agents.sidebar_step);
    }

    #[test]
    fn accel_labels_read_naturally_on_each_platform() {
        assert_eq!(accel_label_for("<Ctrl><Shift>b", false), "Ctrl+Shift+B");
        assert_eq!(accel_label_for("<Ctrl>equal", false), "Ctrl+=");
        assert_eq!(accel_label_for("<Ctrl>Page_Down", false), "Ctrl+Page Down");
        assert_eq!(accel_label_for("<Alt>Left", false), "Alt+Left");
        assert_eq!(accel_label_for("<Meta><Shift>p", true), "⇧⌘P");
        assert_eq!(accel_label_for("<Shift><Meta><Alt>Left", true), "⌥⇧⌘←");
        assert_eq!(accel_label_for("<Meta>comma", true), "⌘,");
        assert_eq!(accel_label_for("<Ctrl>Return", true), "⌃↩");
    }

    #[test]
    fn git_section_defaults_and_validation() {
        let c = Config::parse("").unwrap();
        assert_eq!(
            (c.git.smart_commit.as_str(), c.git.diff_layout.as_str(), c.git.default_view.as_str()),
            ("ask", "auto", "list")
        );
        assert!(c.git.confirm_discard && !c.git.ignore_whitespace);
        assert!(Config::parse("[git]\nsmart_commit = \"maybe\"").is_err());
        assert!(Config::parse("[git]\ndiff_layout = \"stacked\"").is_err());
        assert!(Config::parse("[git]\ndefault_view = \"grid\"").is_err());
        assert!(Config::parse("[git]\nsmartcommit = \"ask\"").is_err());
        let c = Config::parse("[git]\nsmart_commit = \"always\"\ndiff_layout = \"inline\"\ndefault_view = \"tree\"").unwrap();
        assert_eq!((c.git.smart_commit.as_str(), c.git.diff_layout.as_str()), ("always", "inline"));
    }

    #[test]
    fn the_old_diff_folding_setting_still_loads_and_is_dropped_on_save() {
        let c = Config::parse("[git]\nhide_unchanged = true\nignore_whitespace = true").unwrap();
        assert!(c.git.ignore_whitespace);
        assert!(!toml::to_string(&c).unwrap().contains("hide_unchanged"));
    }

    #[test]
    fn source_control_shortcuts_on_each_platform() {
        fn get(t: &[(&'static str, &'static str, &'static str)], a: &str) -> &'static str {
            t.iter().find(|(x, _, _)| *x == a).unwrap().1
        }
        assert_eq!(get(DEFAULT_SHORTCUTS_LINUX, "source-control"), "<Ctrl><Shift>g");
        assert_eq!(get(DEFAULT_SHORTCUTS_MACOS, "source-control"), "<Meta><Shift>g");
        for t in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
            assert_eq!(get(t, "next-change"), "F7");
            assert_eq!(get(t, "prev-change"), "<Shift>F7");
        }
    }

    #[test]
    fn code_navigation_shortcuts_on_each_platform() {
        fn get(t: &[(&'static str, &'static str, &'static str)], a: &str) -> &'static str {
            t.iter().find(|(x, _, _)| *x == a).unwrap().1
        }
        for t in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
            assert_eq!(get(t, "go-to-definition"), "F12");
        }
        assert_eq!(get(DEFAULT_SHORTCUTS_LINUX, "go-back"), "<Ctrl><Alt>minus");
        assert_eq!(get(DEFAULT_SHORTCUTS_MACOS, "go-back"), "<Ctrl>minus");
    }

    #[test]
    fn block_focus_shortcuts_on_each_platform() {
        for t in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
            let get = |a: &str| t.iter().find(|(x, _, _)| *x == a).unwrap().1;
            assert_eq!(get("highlight-block"), "F8");
            assert_eq!(get("dim-outside-block"), "<Shift>F8");
            for key in ["F8", "<Shift>F8"] {
                assert_eq!(t.iter().filter(|(_, k, _)| *k == key).count(), 1, "{key}");
            }
        }
    }

    #[test]
    fn suggestions_are_on_with_one_shortcut_on_each_platform() {
        for t in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
            assert_eq!(t.iter().find(|(x, _, _)| *x == "suggest").unwrap().1, "<Ctrl>space");
            assert_eq!(t.iter().filter(|(_, k, _)| *k == "<Ctrl>space").count(), 1);
        }
        assert!(Config::default().editor.suggestions);
        let c = Config::parse("[editor]\nsuggestions = false\n").unwrap();
        assert!(!c.editor.suggestions && c.editor.autosave);
        assert_eq!(Config::parse(&toml::to_string(&c).unwrap()).unwrap().editor, c.editor);
    }

    #[test]
    fn code_colors_are_on_and_can_be_switched_off() {
        let all = CodeColors::default();
        assert!(all.brackets && all.guides && all.jsx_tags && all.keywords && all.variables);
        let c = Config::parse("[editor.colors]\nvariables = false\n").unwrap();
        assert_eq!(c.editor.colors, CodeColors { variables: false, ..all });
        let text = toml::to_string(&c).unwrap();
        assert_eq!(Config::parse(&text).unwrap().editor.colors, c.editor.colors);
        assert!(Config::parse("[editor.colors]\ntags = true\n").is_err());
    }

    #[test]
    fn default_shortcuts_are_unique_and_project_explorer_is_unbound() {
        let mut seen = std::collections::HashSet::new();
        for (action, accel, _) in DEFAULT_SHORTCUTS {
            if *action == "explore-project" {
                assert!(accel.is_empty(), "Project Explorer is unbound by default");
                continue;
            }
            if *action == "open-folder" && cfg!(not(target_os = "macos")) {
                assert!(accel.is_empty(), "Ctrl+Shift+O is Split down, so Open folder is unbound");
                continue;
            }
            assert!(!accel.is_empty(), "{action}");
            assert!(seen.insert(accel.to_lowercase()), "{accel} bound twice");
        }
        assert_eq!(default_shortcut("command-palette"), DEFAULT_SHORTCUTS[17].1);
        assert!(with_shortcut("Split right", "split-right").starts_with("Split right ("));
        assert_eq!(
            with_shortcut("Explore Project", "explore-project"),
            "Explore Project",
            "no empty ()"
        );
    }

    #[test]
    fn linux_and_macos_tables_list_the_same_actions_without_clashes() {
        let actions = |t: &[(&str, &str, &str)]| t.iter().map(|(a, _, l)| (a.to_string(), l.to_string())).collect::<Vec<_>>();
        assert_eq!(actions(DEFAULT_SHORTCUTS_LINUX), actions(DEFAULT_SHORTCUTS_MACOS));
        for table in [DEFAULT_SHORTCUTS_LINUX, DEFAULT_SHORTCUTS_MACOS] {
            let mut seen = std::collections::HashSet::new();
            for (action, accel, _) in table {
                assert!(
                    accel.is_empty() || seen.insert(accel.to_lowercase()),
                    "{action}: {accel} bound twice"
                );
            }
        }
        assert_eq!(accel_label_for("<Meta><Shift>t", true), "⇧⌘T");
        assert_eq!(accel_label_for("<Ctrl><Shift>t", false), "Ctrl+Shift+T");
        let this = if cfg!(target_os = "macos") {
            DEFAULT_SHORTCUTS_MACOS
        } else {
            DEFAULT_SHORTCUTS_LINUX
        };
        assert_eq!(DEFAULT_SHORTCUTS, this);
    }

    #[test]
    fn open_folder_is_command_o_on_macos_and_unbound_on_linux() {
        #[cfg(target_os = "macos")]
        assert_eq!(default_shortcut("open-folder"), "<Meta>o");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(default_shortcut("open-folder"), "");
        assert!(DEFAULT_SHORTCUTS
            .iter()
            .any(|(a, _, l)| *a == "open-folder" && *l == "Open folder as workspace"));
        assert!(Config::default().shortcut_conflicts().is_empty());
    }

    #[test]
    fn project_explorer_can_get_a_custom_shortcut() {
        let cfg = Config::parse("[shortcuts]\nexplore-project = \"<Ctrl><Shift>F9\"").unwrap();
        assert!(cfg
            .effective_shortcuts()
            .contains(&("explore-project".into(), "<Ctrl><Shift>F9".into())));
        assert!(cfg.shortcut_conflicts().is_empty());
    }

    #[test]
    fn defaults_are_valid_and_roundtrip() {
        let c = Config::default();
        c.validate().unwrap();
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), c);
        assert!(c.shortcut_conflicts().is_empty());
    }

    #[test]
    fn editor_command_defaults_to_auto_detect_and_can_be_set() {
        assert_eq!(Config::default().editor.command, "");
        let c = Config::parse("[editor]\ncommand = \"code --new-window\"\n").unwrap();
        assert_eq!(c.editor.command, "code --new-window");
        assert!(Config::parse("[editor]\ncomand = \"zed\"").is_err());
    }

    #[test]
    fn editor_autosave_is_enabled_by_default_and_delay_is_bounded() {
        use std::time::Duration;
        assert_eq!(Config::default().editor.autosave_delay(), Some(Duration::from_secs(1)));
        for (configured, expected) in [(0, 250), (750, 750), (25_000, 10_000)] {
            let cfg = Config::parse(&format!("[editor]\nautosave_delay_ms = {configured}")).unwrap();
            assert_eq!(cfg.editor.autosave_delay(), Some(Duration::from_millis(expected)));
        }
        let cfg = Config::parse("[editor]\nautosave = false").unwrap();
        assert_eq!(cfg.editor.autosave_delay(), None);
    }

    #[test]
    fn usage_alerts_are_on_by_default_and_can_be_turned_off() {
        assert!(Config::default().notifications.usage_alerts);
        assert!(
            Config::parse("[notifications]\ndesktop = true\n")
                .unwrap()
                .notifications
                .usage_alerts
        );
        assert!(
            !Config::parse("[notifications]\nusage_alerts = false\n")
                .unwrap()
                .notifications
                .usage_alerts
        );
    }

    #[test]
    fn background_opacity_defaults_to_opaque_and_is_range_checked() {
        assert_eq!(Config::default().appearance.opacity, 100);
        assert_eq!(Config::parse("[appearance]\nopacity = 85").unwrap().appearance.opacity, 85);
        assert!(Config::parse("[appearance]\nopacity = 50").is_ok());
        assert!(Config::parse("[appearance]\nopacity = 49").is_err());
        assert!(Config::parse("[appearance]\nopacity = 101").is_err());
    }

    #[test]
    fn update_checks_are_off_unless_turned_on() {
        assert!(!Config::default().updates.check);
        assert!(!Config::parse("[appearance]\nmode = \"dark\"\n").unwrap().updates.check);
        assert!(Config::parse("[updates]\ncheck = true\n").unwrap().updates.check);
        assert!(Config::parse("[updates]\ncheck_daily = true\n").is_err());
    }

    #[test]
    fn compose_launcher_is_on_by_default_and_can_be_turned_off() {
        let d = Config::default().compose;
        assert!(d.enabled && d.run_immediately && d.notify_on_crash);
        assert_eq!(d.default_action, "up");
        assert_eq!(d.command, "");
        assert!(Config::parse("[appearance]\nmode = \"dark\"\n").unwrap().compose.enabled);
        assert!(!Config::parse("[compose]\nenabled = false\n").unwrap().compose.enabled);
        assert!(Config::parse("[compose]\nenable = false\n").is_err());
    }

    #[test]
    fn compose_default_action_is_checked() {
        for ok in ["up", "up -d", "down", "logs -f"] {
            assert!(Config::parse(&format!("[compose]\ndefault_action = \"{ok}\"\n")).is_ok(), "{ok}");
        }
        assert!(Config::parse("[compose]\ndefault_action = \"explode\"\n").is_err());
    }

    #[test]
    fn tab_shortcuts_are_bound_without_conflicts() {
        let c = Config::default();
        for action in ["new-tab", "next-tab", "prev-tab"] {
            let accel = default_shortcut(action);
            assert!(!accel.is_empty(), "{action} has a default shortcut");
            assert!(c.effective_shortcuts().contains(&(action.to_string(), accel.to_string())));
        }
        #[cfg(not(target_os = "macos"))]
        assert_eq!(default_shortcut("new-tab"), "<Ctrl><Shift>t");
        #[cfg(target_os = "macos")]
        assert_eq!(default_shortcut("new-tab"), "<Meta><Shift>t");
        assert_eq!(default_shortcut("next-tab"), "<Ctrl>Tab");
        assert_eq!(default_shortcut("prev-tab"), "<Ctrl><Shift>Tab");
        assert!(c.shortcut_conflicts().is_empty());
        // Ctrl+Shift+W / ⌘W closes a pane (a tab's last pane closes the tab).
        let label = |a: &str| DEFAULT_SHORTCUTS.iter().find(|(n, _, _)| *n == a).unwrap().2;
        assert_eq!(label("close-pane"), "Close pane");
        assert_eq!(label("new-tab"), "New tab");
    }

    #[test]
    fn compose_shortcut_is_bound_without_conflicts() {
        let c = Config::default();
        let accel = default_shortcut("compose-files").to_string();
        assert!(!accel.is_empty());
        assert!(c.effective_shortcuts().contains(&("compose-files".into(), accel)));
        assert!(c.shortcut_conflicts().is_empty());
    }

    #[test]
    fn partial_file_uses_defaults() {
        let c = Config::parse("[appearance]\nmode = \"dark\"\n").unwrap();
        assert_eq!(c.appearance.mode, "dark");
        assert_eq!(c.terminal.scrollback_lines, 10_000);
    }

    #[test]
    fn legacy_backend_key_is_accepted_and_dropped() {
        let c = Config::parse("[session]\nrestore = true\nbackend = \"none\"\nscrollback_lines = 500\n").unwrap();
        let out = toml::to_string(&c).unwrap();
        assert!(!out.contains("backend") && !out.contains("scrollback_lines = 500"));
        assert_eq!(c.session.replay_lines, 0, "old auto-written replay setting must not turn replay on");
    }

    #[test]
    fn invalid_values_rejected() {
        assert!(Config::parse("[appearance]\nmode = \"purple\"").is_err());
        assert!(Config::parse("[appearance]\nmodee = \"dark\"").is_err());
        assert!(Config::parse("[shortcuts]\nfly = \"<Ctrl>x\"").is_err());
        assert!(Config::parse("[session]\nrestored = true").is_err());
        assert!(Config::parse("[terminal]\ncursor_shape = \"triangle\"").is_err());
        assert_eq!(
            Config::parse("[terminal]\ncursor_shape = \"ibeam\"\ncursor_blink = false")
                .unwrap()
                .terminal
                .cursor_shape,
            "ibeam"
        );
        assert!(Config::parse("not toml [[[").is_err());
    }

    #[test]
    fn load_missing_and_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("oxishell-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (c, err) = Config::load_from(&dir.join("missing.toml"));
        assert_eq!(c, Config::default());
        assert!(err.is_none());
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "[[[").unwrap();
        let (c, err) = Config::load_from(&bad);
        assert_eq!(c, Config::default());
        assert!(err.is_some());
        let good = dir.join("good.toml");
        let mut cfg = Config::default();
        cfg.shortcuts.insert("split-right".into(), "<Ctrl><Shift>d".into());
        cfg.commands.push(CustomCommand {
            name: "Test".into(),
            command: "cargo test".into(),
        });
        cfg.save_to(&good).unwrap();
        assert_eq!(Config::load_from(&good), (cfg, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn detects_shortcut_conflicts() {
        let mut c = Config::default();
        // Same keys as split-right, written in another case.
        c.shortcuts
            .insert("split-down".into(), default_shortcut("split-right").to_uppercase());
        let conflicts = c.shortcut_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].1, vec!["split-right".to_string(), "split-down".to_string()]);
    }

    #[test]
    fn terminal_line_height_and_padding_have_defaults_and_bounds() {
        let c = Config::default();
        assert_eq!(c.terminal.line_height, 1.0, "today's line spacing stays the default");
        assert_eq!(c.terminal.padding, 8);
        let c = Config::parse("[terminal]\nline_height = 1.25\npadding = 12\n").unwrap();
        assert_eq!((c.terminal.line_height, c.terminal.padding), (1.25, 12));
        for bad in ["line_height = 0.9", "line_height = 2.5", "padding = -1", "padding = 33"] {
            assert!(Config::parse(&format!("[terminal]\n{bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn hack_replaces_the_old_default_but_preserves_other_fonts() {
        assert_eq!(Config::default().appearance.font, "Hack 11");
        assert_eq!(
            Config::parse("[appearance]\nfont = 'Monospace 11'").unwrap().appearance.font,
            "Hack 11"
        );
        for font in ["JetBrains Mono 12", "Monospace 14"] {
            let text = format!("[appearance]\nfont = '{font}'");
            assert_eq!(Config::parse(&text).unwrap().appearance.font, font);
        }
    }

    #[test]
    fn usage_view_defaults_and_rejects_an_unknown_count() {
        let c = Config::default();
        assert!(c.usage.status_bar && c.usage.claude && c.usage.codex && !c.usage.detailed);
        assert_eq!(c.usage.show, "used");
        let left = Config::parse("[usage]\nshow = \"left\"\ndetailed = true\ncodex = false").unwrap();
        assert_eq!(left.usage.show, "left");
        assert!(left.usage.detailed && !left.usage.codex);
        let mut bad = Config::default();
        bad.usage.show = "both".into();
        assert!(bad.validate().is_err());
    }
}
