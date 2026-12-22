//! Text shown for an agent session: task summary, short model name and time
//! since activity. GTK-free so it can be unit-tested.

use crate::agents::AgentState;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    Quiet,
    Ready,
    Running,
    Waiting,
    Done,
}

impl TurnStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Ready => "Ready",
            Self::Running => "Working",
            Self::Waiting => "Needs approval",
            Self::Done => "Done",
        }
    }

    pub fn strip_text(self, step: Option<&str>, message: Option<&str>, summary: Option<&str>) -> String {
        match (self, step, message, summary) {
            (Self::Running, Some(step), _, _) => step.to_string(),
            (Self::Waiting, Some(step), _, _) => format!("{} · {step}", self.label()),
            (Self::Waiting, None, Some(message), _) => one_line(message).unwrap_or_else(|| self.label().into()),
            (Self::Done, _, _, Some(summary)) => format!("Done · {summary}"),
            _ => self.label().to_string(),
        }
    }

    pub fn sidebar_text(self, step: Option<&str>, took: Option<Duration>) -> Option<String> {
        match self {
            Self::Running => step.map(str::to_owned),
            Self::Waiting => Some(step.map_or_else(|| "Waiting for you".into(), |step| format!("Waiting: {step}"))),
            Self::Done => took.map(|took| format!("Done in {}", turn_duration(took))),
            Self::Ready | Self::Quiet => None,
        }
    }
}

pub fn turn_clock(elapsed: Duration) -> String {
    let total = elapsed.as_secs();
    format!("{}:{:02}", total / 60, total % 60)
}

pub fn turn_duration(elapsed: Duration) -> String {
    let total = elapsed.as_secs();
    if total < 60 {
        format!("{total}s")
    } else {
        format!("{}m {}s", total / 60, total % 60)
    }
}

/// Longest summary or prompt line we keep.
pub const MAX_SUMMARY: usize = 120;

/// One line of sanitized text, at most [`MAX_SUMMARY`] chars (`…` when cut).
fn one_line(s: &str) -> Option<String> {
    let s = crate::notify::sanitize(s, 4 * MAX_SUMMARY);
    let line = s.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.chars().count() > MAX_SUMMARY {
        let mut cut: String = line.chars().take(MAX_SUMMARY - 1).collect();
        cut.push('…');
        Some(cut)
    } else {
        Some(line.to_string())
    }
}

/// Spinner and status glyphs agents put before their terminal title.
fn is_title_glyph(c: char) -> bool {
    c.is_whitespace()
        || ('\u{2800}'..='\u{28FF}').contains(&c) // braille spinners
        || "✳✶✻✽✢✱✷✸✹✺·*⏺●○◐◑◒◓".contains(c)
}

/// The title carries the spinner agents show only while a turn runs. Claude
/// Code swaps it for `✳`; Codex and Grok Build drop it.
pub fn title_is_busy(title: &str) -> bool {
    title
        .chars()
        .next()
        .is_some_and(|c| ('\u{2801}'..='\u{28FF}').contains(&c) || "◐◓◑◒".contains(c))
}

/// Grok's titles read "⠧ - Thinking - Fix tests - grok": what it is doing
/// (only while busy), the session's title once it has one, and its name.
fn grok_title(title: &str, busy: bool) -> &str {
    let title = title.strip_suffix("grok").map_or(title, |t| t.trim_end_matches([' ', '-']));
    if busy {
        let activity = title.trim_start_matches([' ', '-']);
        activity.split_once(" - ").map_or("", |(_, title)| title)
    } else {
        title
    }
}

/// The task summary in an agent-set terminal title, or `None` when the title
/// is empty or only names the agent (e.g. "✳ Claude Code").
pub fn title_summary(title: &str, agent: &str) -> Option<String> {
    let mut rest = title.trim_start_matches(is_title_glyph);
    if agent == "grok" {
        rest = grok_title(rest, title_is_busy(title));
    }
    let line = one_line(rest)?;
    let lower = line.to_lowercase();
    if lower == agent.to_lowercase() || lower == crate::agents::display_name(agent).to_lowercase() {
        return None;
    }
    Some(line)
}

/// First non-empty line of a submitted prompt, sanitized and capped.
pub fn prompt_line(prompt: &str) -> Option<String> {
    one_line(prompt)
}

/// Short display name for a model id or display name ("claude-opus-5-5" → "opus").
pub fn short_model(model: &str) -> Option<String> {
    let model = crate::notify::sanitize(model, 64);
    if model.is_empty() {
        return None;
    }
    let lower = model.to_lowercase();
    for family in ["opus", "sonnet", "haiku", "fable"] {
        if lower.contains(family) {
            return Some(family.to_string());
        }
    }
    for prefix in ["gpt-", "gemini-", "grok-"] {
        if lower.starts_with(prefix) {
            let parts: Vec<&str> = lower.splitn(3, '-').collect();
            if parts.len() >= 2 && !parts[1].is_empty() {
                return Some(format!("{}-{}", parts[0], parts[1]));
            }
        }
    }
    Some(model.chars().take(12).collect())
}

/// Short agent name for sidebar lines and tabs ("claude" → "Claude").
pub fn short_agent(agent: &str) -> String {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "gemini" => "Gemini",
        "agy" => "Antigravity",
        "grok" => "Grok",
        "qoder" => "Qoder",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "amp" => "Amp",
        "aider" => "Aider",
        other => return crate::agents::display_name(other),
    }
    .to_string()
}

/// Sidebar header of the tab at `index` (0-based): the name the user gave
/// it, else "Tab 2".
pub fn tab_title(index: usize, name: Option<&str>) -> String {
    match name {
        Some(name) => name.to_string(),
        None => format!("Tab {}", index + 1),
    }
}

/// Tab label: the agent and its task (title or prompt, never its state),
/// else the busy program, else the folder name.
pub fn tab_text(agent: Option<&str>, task: Option<&str>, program: Option<&str>, cwd: Option<&std::path::Path>) -> String {
    if let Some(agent) = agent {
        return match task {
            Some(task) => format!("{}: {task}", short_agent(agent)),
            None => short_agent(agent),
        };
    }
    if let Some(p) = program.filter(|p| !p.is_empty()) {
        return p.to_string();
    }
    match cwd {
        Some(c) => c
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| c.display().to_string()),
        None => "Terminal".to_string(),
    }
}

/// Compact age: `now`, `42s`, `4m`, `2h`, `3d`.
pub fn time_ago(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..5 => "now".to_string(),
        5..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// What an agent session is doing: its title, else its last prompt, else its state.
pub fn summary(title: Option<&str>, prompt: Option<&str>, state: Option<AgentState>) -> String {
    let label = state.map(|s| s.label()).unwrap_or(AgentState::Running.label());
    match (title.or(prompt), state) {
        (Some(text), Some(AgentState::Waiting)) => format!("{label}: {text}"),
        (Some(text), _) => text.to_string(),
        (None, _) => label.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_clock_and_status_text() {
        let took = Duration::from_secs(134);
        assert_eq!(turn_clock(Duration::ZERO), "0:00");
        assert_eq!(turn_clock(took), "2:14");
        assert_eq!(turn_duration(took), "2m 14s");
        assert_eq!(turn_duration(Duration::from_secs(5)), "5s");
        assert_eq!(TurnStatus::Ready.strip_text(None, None, None), "Ready");
        assert_eq!(TurnStatus::Ready.sidebar_text(None, None), None);
        assert_eq!(TurnStatus::Running.strip_text(None, None, None), "Working");
        assert_eq!(TurnStatus::Running.sidebar_text(None, None), None);
        let step = Some("Running cargo test");
        assert_eq!(TurnStatus::Running.strip_text(step, None, None), "Running cargo test");
        assert_eq!(
            TurnStatus::Waiting.strip_text(step, None, None),
            "Needs approval · Running cargo test"
        );
        assert_eq!(
            TurnStatus::Waiting.strip_text(None, Some("Choose a color\nDetails"), None),
            "Choose a color"
        );
        assert_eq!(
            TurnStatus::Waiting.sidebar_text(step, None).as_deref(),
            Some("Waiting: Running cargo test")
        );
        assert_eq!(TurnStatus::Waiting.sidebar_text(None, None).as_deref(), Some("Waiting for you"));
        assert_eq!(TurnStatus::Done.strip_text(step, None, Some("Fix tests")), "Done · Fix tests");
        assert_eq!(TurnStatus::Done.sidebar_text(step, Some(took)).as_deref(), Some("Done in 2m 14s"));
    }

    #[test]
    fn title_qualification() {
        assert_eq!(
            title_summary("✳ Fix token refresh race", "claude").as_deref(),
            Some("Fix token refresh race")
        );
        assert_eq!(title_summary("⠙ Add tests", "codex").as_deref(), Some("Add tests"));
        assert_eq!(title_summary("✳ Claude Code", "claude"), None);
        assert_eq!(title_summary("claude", "claude"), None);
        assert_eq!(title_summary("  ✳  ", "claude"), None);
    }

    #[test]
    fn grok_titles_drop_the_activity_and_the_program_name() {
        // Titles recorded from Grok Build 2.0.
        for (title, summary) in [
            ("grok", None),
            ("⠧ - Waiting for response… - grok", None),
            ("Run foreground sleep 3 command - grok", Some("Run foreground sleep 3 command")),
            (
                "⠋ - Sleep for 3 seconds… - Run foreground sleep 3 command - grok",
                Some("Run foreground sleep 3 command"),
            ),
        ] {
            assert_eq!(title_summary(title, "grok").as_deref(), summary, "{title}");
        }
        assert_eq!(title_summary("Tidy up - grok", "claude").as_deref(), Some("Tidy up - grok"));
    }

    #[test]
    fn spinning_titles_are_told_from_idle_ones() {
        // Claude Code (current and older), Codex, Grok Build.
        for title in ["◐ Fix tests", "◑ Fix tests", "⠂ Fix tests", "⠙ api", "⠧ - Thinking - grok"] {
            assert!(title_is_busy(title), "{title}");
        }
        for title in ["✳ Fix tests", "Fix tests | api", "grok", "", "~/api"] {
            assert!(!title_is_busy(title), "{title}");
        }
    }

    #[test]
    fn prompt_first_line_is_sanitized_and_capped() {
        assert_eq!(prompt_line("\n  fix the bug\nsecond line").as_deref(), Some("fix the bug"));
        let l = prompt_line(&format!("\x1b]0;evil\x07{}", "x".repeat(10_000))).unwrap();
        assert!(!l.contains('\x1b') && !l.contains('\x07'));
        assert!(l.chars().count() <= 120 && l.ends_with('…'));
        assert_eq!(prompt_line("   \n\n"), None);
    }

    #[test]
    fn model_names_are_shortened() {
        assert_eq!(short_model("claude-opus-5-5").as_deref(), Some("opus"));
        assert_eq!(short_model("Opus 5.5").as_deref(), Some("opus"));
        assert_eq!(short_model("gpt-5-codex").as_deref(), Some("gpt-5"));
        assert_eq!(short_model("gemini-3-pro").as_deref(), Some("gemini-3"));
        assert_eq!(short_model("some-very-long-model-name").as_deref(), Some("some-very-lo"));
        assert_eq!(short_model(""), None);
    }

    #[test]
    fn time_ago_buckets() {
        use std::time::Duration as D;
        assert_eq!(time_ago(D::from_secs(2)), "now");
        assert_eq!(time_ago(D::from_secs(42)), "42s");
        assert_eq!(time_ago(D::from_secs(4 * 60 + 5)), "4m");
        assert_eq!(time_ago(D::from_secs(2 * 3600)), "2h");
        assert_eq!(time_ago(D::from_secs(3 * 86400)), "3d");
    }

    #[test]
    fn summary_prefers_title_then_prompt_then_state() {
        use crate::agents::AgentState::*;
        assert_eq!(summary(Some("T"), Some("P"), Some(Running)), "T");
        assert_eq!(summary(None, Some("P"), Some(Running)), "P");
        assert_eq!(summary(None, None, Some(Idle)), "Done");
        assert_eq!(summary(None, Some("P"), Some(Waiting)), "Needs input: P");
        assert_eq!(summary(None, None, Some(Waiting)), "Needs input");
        assert_eq!(summary(None, None, None), "Running");
    }

    #[test]
    fn short_agent_names() {
        assert_eq!(short_agent("claude"), "Claude");
        assert_eq!(short_agent("codex"), "Codex");
        assert_eq!(short_agent("gemini"), "Gemini");
        assert_eq!(short_agent("agy"), "Antigravity");
        assert_eq!(short_agent("qoder"), "Qoder");
        assert_eq!(short_agent("opencode"), "OpenCode");
        assert_eq!(short_agent("cursor"), "Cursor");
        assert_eq!(short_agent("mytool"), "mytool");
    }

    #[test]
    fn tab_text_prefers_agent_then_program_then_folder() {
        use std::path::Path;
        assert_eq!(
            tab_text(Some("claude"), Some("Fix A"), Some("node"), Some(Path::new("/x/api"))),
            "Claude: Fix A"
        );
        assert_eq!(tab_text(Some("codex"), None, None, None), "Codex", "no state words without a task");
        assert_eq!(tab_text(None, None, Some("cargo"), Some(Path::new("/x/api"))), "cargo");
        assert_eq!(tab_text(None, None, None, Some(Path::new("/home/u/api"))), "api");
        assert_eq!(tab_text(None, None, None, Some(Path::new("/"))), "/");
        assert_eq!(tab_text(None, None, None, None), "Terminal");
    }

    #[test]
    fn tab_title_is_the_name_else_the_number_from_one() {
        assert_eq!(tab_title(0, None), "Tab 1");
        assert_eq!(tab_title(2, None), "Tab 3");
        assert_eq!(tab_title(2, Some("api")), "api");
    }
}
