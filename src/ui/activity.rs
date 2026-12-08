//! Records agent activity into [`crate::stats`] for Settings → Stats & usage,
//! and saves it a moment later (several events in a row are one write).
//! Local days come from GLib, which knows the time zone on Linux and macOS.

use crate::stats::Stats;
use gtk4::glib;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

/// Events closer together than this are saved in one write.
const SAVE_DELAY: Duration = Duration::from_secs(2);

thread_local! {
    /// The stats and the file they came from (tests change the state dir).
    static STATS: RefCell<Option<(PathBuf, Stats)>> = const { RefCell::new(None) };
    static SAVE_QUEUED: Cell<bool> = const { Cell::new(false) };
}

fn path() -> PathBuf {
    crate::paths::state_dir().join("stats.json")
}

fn now() -> i64 {
    glib::DateTime::now_local()
        .map(|d| d.to_unix())
        .unwrap_or_else(|_| crate::usage::now())
}

/// Today as `YYYY-MM-DD` in local time.
pub fn today() -> String {
    day_of(now())
}

/// The local day of unix time `t` as `YYYY-MM-DD`.
pub fn day_of(t: i64) -> String {
    glib::DateTime::from_unix_local(t)
        .ok()
        .and_then(|d| d.format("%Y-%m-%d").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// The last `n` local days, oldest first, ending today.
pub fn last_days(n: u32) -> Vec<String> {
    let t = now();
    (0..n as i64).rev().map(|back| day_of(t - back * 86_400)).collect()
}

fn update(f: impl FnOnce(&mut Stats, i64, &str)) {
    let path = path();
    let changed = STATS.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_none_or(|(p, _)| *p != path) {
            *s = Some((path.clone(), Stats::load(&path)));
        }
        let Some((_, stats)) = s.as_mut() else { return false };
        let before = stats.clone();
        f(stats, now(), &today());
        *stats != before
    });
    // Repeated reports (the same token totals each poll) write nothing.
    if changed && !SAVE_QUEUED.with(|q| q.replace(true)) {
        glib::timeout_add_local_once(SAVE_DELAY, save);
    }
}

fn save() {
    SAVE_QUEUED.with(|q| q.set(false));
    STATS.with(|s| {
        if let Some((path, stats)) = s.borrow().as_ref() {
            if let Err(e) = stats.save(path) {
                eprintln!("oxishell: couldn't save {}: {e}", path.display());
            }
        }
    });
}

/// A copy of the stats as they are now.
pub fn snapshot() -> Stats {
    let path = path();
    STATS.with(|s| {
        let s = s.borrow();
        match s.as_ref() {
            Some((p, stats)) if *p == path => stats.clone(),
            _ => Stats::load(&path),
        }
    })
}

/// An agent session of `provider` started in a pane.
pub fn agent_started(provider: &str) {
    update(|s, now, day| s.agent_started(provider, now, day));
}

/// An agent finished a turn that took `took`.
pub fn worked(took: Duration) {
    update(|s, now, day| s.worked(took.as_secs(), now, day));
}

/// A saved agent session was resumed.
pub fn resumed() {
    update(|s, now, day| s.resumed(now, day));
}

/// `session` of `provider` reports `total` tokens so far (see
/// [`Stats::tokens`]).
pub fn tokens(provider: &str, session: &str, total: u64, new_counts: bool) {
    update(|s, now, day| s.tokens(provider, session, total, new_counts, now, day));
}
