//! Agent activity counted on this computer for Settings → Stats & usage:
//! agent sessions started, time agents spent working, sessions resumed, and
//! per provider and day the sessions and tokens. GTK-free.
//!
//! Kept in `$XDG_STATE_HOME/oxishell/stats.json` (macOS: the same path under
//! `~/.local/state`), never sent anywhere. Days older than [`KEEP_DAYS`] are
//! dropped. Tokens come from running totals the agents report per session
//! (Claude Code's status line, Codex's session logs); only the growth since
//! the last report is added, so a total seen twice is not counted twice.
//!
//! Days are local calendar days as `YYYY-MM-DD`, given by the caller (the UI
//! knows the time zone).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Days of history kept.
pub const KEEP_DAYS: usize = 30;

/// One provider's activity on one day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    /// Sessions started in oxishell.
    pub sessions: u32,
    pub tokens: u64,
    /// Sessions that first reported tokens that day, wherever they were
    /// started (Codex logs list runs from any terminal).
    pub reported: u32,
}

impl Day {
    /// Sessions that day: the larger count, as both can see the same ones.
    pub fn session_count(&self) -> u32 {
        self.sessions.max(self.reported)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    /// When counting started (unix seconds); 0 = nothing counted yet.
    pub since: i64,
    pub agents_started: u64,
    pub work_secs: u64,
    pub sessions_resumed: u64,
    /// Day → provider → activity.
    pub days: BTreeMap<String, BTreeMap<String, Day>>,
    /// Last token total seen per session ("provider:session"), and the day
    /// it was seen, to count only growth and forget old sessions.
    seen: BTreeMap<String, (u64, String)>,
}

impl Stats {
    /// Read `path`; a missing or unreadable file starts empty.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            crate::paths::ensure_private_dir(dir)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::paths::write_atomic(path, &data, 0o600)
    }

    fn touch(&mut self, now: i64, day: &str) {
        if self.since == 0 {
            self.since = now;
        }
        self.days.entry(day.to_string()).or_default();
        while self.days.len() > KEEP_DAYS {
            let oldest = self.days.keys().next().cloned().unwrap_or_default();
            self.days.remove(&oldest);
        }
        let first = self.days.keys().next().cloned().unwrap_or_default();
        self.seen.retain(|_, (_, d)| *d >= first);
    }

    fn day_of(&mut self, provider: &str, day: &str) -> &mut Day {
        self.days
            .entry(day.to_string())
            .or_default()
            .entry(provider.to_string())
            .or_default()
    }

    /// An agent session of `provider` ("claude", "codex", …) started.
    pub fn agent_started(&mut self, provider: &str, now: i64, day: &str) {
        self.touch(now, day);
        self.agents_started += 1;
        self.day_of(provider, day).sessions += 1;
    }

    /// An agent worked for `secs` (one turn).
    pub fn worked(&mut self, secs: u64, now: i64, day: &str) {
        self.touch(now, day);
        self.work_secs += secs;
    }

    /// A saved agent session was resumed.
    pub fn resumed(&mut self, now: i64, day: &str) {
        self.touch(now, day);
        self.sessions_resumed += 1;
    }

    /// `session` of `provider` reports `total` tokens so far. The growth
    /// since its last report counts for `day`. A session not seen before
    /// counts in full only if `new_counts` (it started today); otherwise
    /// it is only remembered, so old sessions found on first launch do not
    /// land on today.
    pub fn tokens(&mut self, provider: &str, session: &str, total: u64, new_counts: bool, now: i64, day: &str) {
        self.touch(now, day);
        let key = format!("{provider}:{session}");
        let before = match self.seen.get(&key) {
            Some((t, _)) => Some(*t),
            None if new_counts => {
                self.day_of(provider, day).reported += 1;
                Some(0)
            }
            None => None,
        };
        // A smaller total is a new run of the same id: start over from it.
        let grown = before.map_or(0, |b| total.saturating_sub(b));
        self.seen.insert(key, (total, day.to_string()));
        if grown > 0 {
            self.day_of(provider, day).tokens += grown;
        }
    }

    /// `provider`'s activity on each of the `n` days up to `today`, oldest
    /// first (`days` lists them, newest last).
    pub fn history(&self, provider: &str, days: &[String]) -> Vec<Day> {
        days.iter()
            .map(|d| self.days.get(d).and_then(|p| p.get(provider)).copied().unwrap_or_default())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_starts_work_and_resumes_from_the_first_event() {
        let mut s = Stats::default();
        assert_eq!(s.since, 0);
        s.agent_started("claude", 1000, "2026-12-07");
        s.agent_started("codex", 1100, "2026-12-07");
        s.agent_started("claude", 1200, "2026-12-08");
        s.worked(90, 1300, "2026-12-08");
        s.resumed(1400, "2026-12-08");
        assert_eq!((s.since, s.agents_started, s.work_secs, s.sessions_resumed), (1000, 3, 90, 1));
        let days = ["2026-12-06".to_string(), "2026-12-07".to_string(), "2026-12-08".to_string()];
        assert_eq!(s.history("claude", &days).iter().map(|d| d.sessions).collect::<Vec<_>>(), [0, 1, 1]);
        assert_eq!(s.history("codex", &days)[1].sessions, 1);
    }

    #[test]
    fn sessions_seen_only_through_tokens_count_too() {
        let mut s = Stats::default();
        let today = "2026-12-07";
        s.tokens("codex", "elsewhere", 500, true, 1, today);
        s.tokens("codex", "elsewhere", 900, true, 2, today);
        s.agent_started("claude", 3, today);
        s.tokens("claude", "here", 100, true, 4, today);
        let day = |p: &str| s.history(p, &[today.to_string()])[0];
        assert_eq!(day("codex").session_count(), 1, "a run started outside oxishell");
        assert_eq!(day("claude").session_count(), 1, "started here and reporting: not twice");
    }

    #[test]
    fn tokens_count_only_growth_and_old_sessions_do_not_land_on_today() {
        let mut s = Stats::default();
        let today = "2026-12-07";
        s.tokens("claude", "a", 1000, true, 1, today);
        s.tokens("claude", "a", 1000, true, 2, today);
        s.tokens("claude", "a", 1500, true, 3, today);
        assert_eq!(s.days[today]["claude"].tokens, 1500);
        // Found on first launch from an older day: remembered, not counted.
        s.tokens("codex", "old", 90_000, false, 4, today);
        assert!(!s.days[today].contains_key("codex"));
        s.tokens("codex", "old", 90_400, false, 5, today);
        assert_eq!(s.days[today]["codex"].tokens, 400);
        // A restarted session id with a smaller total starts over.
        s.tokens("claude", "a", 200, true, 6, today);
        s.tokens("claude", "a", 260, true, 7, today);
        assert_eq!(s.days[today]["claude"].tokens, 1560);
    }

    #[test]
    fn keeps_thirty_days_and_round_trips_through_its_file() {
        let mut s = Stats::default();
        for d in 1..=40 {
            s.agent_started("claude", d, &format!("2026-11-{d:02}"));
            s.tokens("claude", &format!("s{d}"), 10, true, d, &format!("2026-11-{d:02}"));
        }
        assert_eq!(s.days.len(), KEEP_DAYS);
        assert!(s.seen.len() <= KEEP_DAYS, "old sessions are forgotten");
        let path = std::env::temp_dir().join(format!("oxishell-stats-{}/stats.json", std::process::id()));
        s.save(&path).unwrap();
        assert_eq!(Stats::load(&path), s);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(Stats::load(Path::new("/nonexistent/stats.json")), Stats::default());
    }
}
