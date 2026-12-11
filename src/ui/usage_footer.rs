//! Agent usage in the status bar: "Used ✳ 32% ◎ 41%" (the 5-hour limit of
//! each agent with an open session) opens a popover with expandable agent
//! cards for reset times, both limits, and account information. Bars and
//! numbers move to new values (250 ms, eased out; at
//! once with reduced motion). Same on Linux and macOS.
//!
//! The numbers are the last quota snapshot each CLI reported: Claude Code
//! through its status line and usage cache, Codex through its session logs,
//! and Antigravity through its own quota command.

use super::AppRc;
use crate::agents::AgentState;
use crate::usage::{ClaudeReports, Usage, Window};
use crate::usage_alerts::Alerts;
use gtk4::prelude::*;
use gtk4::{glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The agents with tracked limits: (id, name, short name).
pub(super) const PROVIDERS: [(&str, &str, &str); 2] = [("claude", "Claude Code", "Claude"), ("codex", "Codex", "Codex")];
const FOOTER_PROVIDERS: [(&str, &str, &str); 3] = [PROVIDERS[0], PROVIDERS[1], ("agy", "Antigravity", "Antigravity")];

pub struct Footer {
    /// The status-bar button; its popover has the details.
    pub button: gtk4::MenuButton,
    pub claude: RefCell<ClaudeReports>,
    codex: RefCell<Option<Usage>>,
    agy: RefCell<Option<Usage>>,
    agy_at: Cell<i64>,
    agy_tx: std::sync::mpsc::SyncSender<()>,
    /// When Codex reported `codex` (unix seconds; 0 = unknown).
    codex_at: Cell<i64>,
    /// Codex's plan as its logs name it ("plus", "pro", …).
    pub(super) codex_plan: RefCell<Option<String>>,
    /// The Claude Code account signed in.
    pub(super) claude_account: RefCell<crate::usage::ClaudeAccount>,
    /// Wake the reader thread: (Codex active, Claude active).
    tx: std::sync::mpsc::SyncSender<(bool, bool)>,
    word: gtk4::Label,
    chips: Vec<Chip>,
    pop: Pop,
    /// Limit thresholds already announced (saved across restarts).
    alerts: RefCell<Alerts>,
}

fn alerts_path() -> std::path::PathBuf {
    crate::paths::state_dir().join("usage-alerts.json")
}

/// What the background thread reads from disk.
pub enum Polled {
    Agy(Option<Usage>),
    Other {
        codex: Option<(i64, Usage)>,
        /// Each recent Codex session's token total, for Stats & usage.
        codex_sessions: Vec<crate::usage::CodexSession>,
        codex_plan: Option<String>,
        /// Claude Code's own cached usage: (fetched at, usage).
        claude_cache: Option<(i64, Usage)>,
        /// The Claude Code account signed in (email, plan).
        claude_account: crate::usage::ClaudeAccount,
    },
}

/// Run the provider's own quota command away from the UI, with a time limit.
fn read_agy_usage() -> Option<Usage> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("agy")
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout.by_ref().take(1_048_576).read_to_end(&mut bytes);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        result.ok().map(|_| bytes)
    });
    let start = Instant::now();
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(20) => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !success {
        return None;
    }
    let bytes = reader.join().ok()??;
    crate::usage::antigravity(&serde_json::from_slice(&bytes).ok()?)
}

// ---- moving numbers and bars ------------------------------------------------

/// A whole-percent number that counts to its new value.
struct Counter {
    label: gtk4::Label,
    value: Rc<Cell<f64>>,
    anim: RefCell<Option<adw::TimedAnimation>>,
}

impl Counter {
    fn new(class: &str) -> Self {
        let label = gtk4::Label::new(Some("—"));
        label.add_css_class(class);
        label.add_css_class("usage-number");
        Self {
            label,
            value: Rc::new(Cell::new(0.0)),
            anim: RefCell::new(None),
        }
    }

    /// Show `to` (or "—" for `None`). `from_zero` counts up from 0, as when
    /// the popover opens.
    fn set(&self, to: Option<f64>, from_zero: bool) {
        if let Some(a) = self.anim.borrow_mut().take() {
            a.pause();
        }
        let Some(to) = to else {
            self.value.set(0.0);
            self.label.set_label("—");
            return;
        };
        let from = if from_zero || self.label.label() == "—" {
            0.0
        } else {
            self.value.get()
        };
        let (label, value) = (self.label.clone(), self.value.clone());
        let show = move |v: f64| {
            value.set(v);
            let text = format!("{:.0}", v.round());
            if label.label() != text {
                label.set_label(&text);
            }
        };
        if (to - from).abs() < 0.5 || !self.label.is_mapped() {
            show(to);
            return;
        }
        let target = adw::CallbackAnimationTarget::new(show);
        let a = adw::TimedAnimation::new(&self.label, from, to, super::motion::SLOW_MS, target);
        a.set_easing(adw::Easing::EaseOutCubic);
        a.play();
        self.anim.replace(Some(a));
    }
}

/// A thin bar that slides to its new length: green, amber from 80% used,
/// red from 95%.
struct Meter {
    bar: gtk4::ProgressBar,
    anim: RefCell<Option<adw::TimedAnimation>>,
}

impl Meter {
    fn new() -> Self {
        let bar = gtk4::ProgressBar::new();
        bar.add_css_class("usage-bar");
        bar.set_hexpand(true);
        bar.set_valign(gtk4::Align::Center);
        Self {
            bar,
            anim: RefCell::new(None),
        }
    }

    /// `fraction` is what the bar shows (used or left); `used` sets the colour.
    fn set(&self, fraction: Option<f64>, used: Option<f64>, from_zero: bool) {
        for (class, on) in [
            ("usage-warn", used.is_some_and(|u| (80.0..95.0).contains(&u))),
            ("usage-hot", used.is_some_and(|u| u >= 95.0)),
        ] {
            if on {
                self.bar.add_css_class(class);
            } else {
                self.bar.remove_css_class(class);
            }
        }
        if let Some(a) = self.anim.borrow_mut().take() {
            a.pause();
        }
        let to = fraction.unwrap_or(0.0).clamp(0.0, 1.0);
        let from = if from_zero { 0.0 } else { self.bar.fraction() };
        if (to - from).abs() < 0.001 || !self.bar.is_mapped() {
            self.bar.set_fraction(to);
            return;
        }
        let bar = self.bar.clone();
        let target = adw::CallbackAnimationTarget::new(move |v| bar.set_fraction(v));
        let a = adw::TimedAnimation::new(&self.bar, from, to, super::motion::SLOW_MS, target);
        a.set_easing(adw::Easing::EaseOutCubic);
        a.play();
        self.anim.replace(Some(a));
    }
}

/// A number with its "%" right after it.
fn with_percent(number: &gtk4::Label) -> gtk4::Box {
    let b = gtk4::Box::new(Orientation::Horizontal, 1);
    b.set_valign(gtk4::Align::Center);
    b.append(number);
    b.append(&label("%", "usage-limit-unit"));
    b
}

/// One limit: "5h · resets 3:10 PM" over a bar, with the number on the right.
struct Limit {
    root: gtk4::Box,
    reset: gtk4::Label,
    number: Counter,
    meter: Meter,
}

impl Limit {
    fn new(short: &str) -> Self {
        let root = gtk4::Box::new(Orientation::Vertical, 4);
        root.add_css_class("usage-limit");
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        line.append(&label(short, "usage-limit-name"));
        let reset = label("", "usage-limit-reset");
        reset.set_hexpand(true);
        line.append(&reset);
        let number = Counter::new("usage-limit-number");
        let amount = gtk4::Box::new(Orientation::Horizontal, 1);
        amount.append(&number.label);
        amount.append(&label("% used", "usage-limit-unit"));
        line.append(&amount);
        let meter = Meter::new();
        root.append(&line);
        root.append(&meter.bar);
        Self {
            root,
            reset,
            number,
            meter,
        }
    }

    fn set(&self, window: Option<&Window>, now: i64, from_zero: bool) {
        let current = window.filter(|w| !w.expired(now));
        let used = current.map(|w| w.used_percent);
        self.number.set(used, from_zero);
        self.meter.set(used.map(|v| v / 100.0), used, from_zero);
        self.reset.set_label(&match window {
            Some(w) if w.expired(now) => "· updating".to_string(),
            Some(_) => format!("· {}", reset_text(window, now).replacen("Resets", "resets", 1)),
            None => "· not reported yet".to_string(),
        });
        self.root
            .set_tooltip_text(window.and_then(|w| w.resets_at).and_then(full_date).as_deref());
    }
}

// ---- status bar -------------------------------------------------------------

/// An agent's 5-hour number in the status bar.
struct Chip {
    root: gtk4::Box,
    number: Counter,
}

// ---- popover ----------------------------------------------------------------

/// A compact snapshot with a disclosure for both limits and the account.
struct ProviderRow {
    name: &'static str,
    root: gtk4::Box,
    row: gtk4::ToggleButton,
    left_time: gtk4::Label,
    mini: Meter,
    number: Counter,
    five_hour: Limit,
    weekly: Limit,
    /// "Updated 3m ago": when the agent last reported.
    updated: gtk4::Label,
    note: gtk4::Label,
    /// "Claude Code · Max 5x".
    title: gtk4::Label,
    /// The signed-in account, and "Add another account…".
    account: gtk4::Label,
    add_account: gtk4::Button,
}

struct Pop {
    popover: gtk4::Popover,
    refresh: gtk4::Button,
    count: gtk4::Button,
    detailed: gtk4::ToggleButton,
    rows: Vec<ProviderRow>,
    details_link: gtk4::Button,
    accounts_link: gtk4::Button,
}

fn label(text: &str, class: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    label.add_css_class(class);
    label
}

impl ProviderRow {
    fn new(id: &str, name: &'static str) -> Self {
        let icon = gtk4::Image::from_icon_name(super::icons::agent(id));
        icon.add_css_class("usage-provider-icon");
        let title = label(name, "usage-provider-name");
        title.set_hexpand(true);
        let left_time = label("", "usage-provider-reset");
        let mini = Meter::new();
        mini.bar.add_css_class("usage-mini");
        let number = Counter::new("usage-provider-number");
        number.label.set_width_chars(3);
        number.label.set_xalign(1.0);
        let chevron = gtk4::Image::from_icon_name("go-down-symbolic");
        chevron.add_css_class("usage-chevron");
        let heading = gtk4::Box::new(Orientation::Horizontal, 8);
        heading.append(&icon);
        heading.append(&title);
        heading.append(&with_percent(&number.label));
        heading.append(&chevron);
        let summary = gtk4::Box::new(Orientation::Horizontal, 8);
        summary.append(&mini.bar);
        summary.append(&left_time);
        let content = gtk4::Box::new(Orientation::Vertical, 6);
        content.append(&heading);
        content.append(&summary);
        let row = gtk4::ToggleButton::builder().child(&content).build();
        row.add_css_class("flat");
        row.add_css_class("usage-provider");
        row.set_widget_name(&format!("usage-row-{id}"));

        let five_hour = Limit::new("5-hour");
        let weekly = Limit::new("Weekly");
        let updated = label("", "usage-updated");
        let note = label("", "usage-source");
        note.set_wrap(true);
        note.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        let account = label("Signed-in account", "usage-account");
        account.set_hexpand(true);
        let add_account = gtk4::Button::with_label("Add another account…");
        add_account.add_css_class("flat");
        add_account.add_css_class("usage-add-account");
        add_account.set_widget_name(&format!("usage-add-account-{id}"));
        let account_row = gtk4::Box::new(Orientation::Horizontal, 8);
        account_row.append(&account);
        account_row.append(&add_account);
        let detail_box = gtk4::Box::new(Orientation::Vertical, 8);
        detail_box.add_css_class("usage-provider-details");
        detail_box.append(&five_hour.root);
        detail_box.append(&weekly.root);
        detail_box.append(&updated);
        detail_box.append(&note);
        detail_box.append(&account_row);
        let details = gtk4::Revealer::builder().child(&detail_box).build();
        super::motion::reveal(&details, gtk4::RevealerTransitionType::SlideDown);
        let details_weak = details.downgrade();
        row.connect_toggled(move |row| {
            if let Some(details) = details_weak.upgrade() {
                details.set_reveal_child(row.is_active());
                chevron.set_icon_name(Some(if row.is_active() { "go-up-symbolic" } else { "go-down-symbolic" }));
            }
        });

        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("usage-quota");
        root.append(&row);
        root.append(&details);
        Self {
            name,
            root,
            row,
            left_time,
            mini,
            number,
            five_hour,
            weekly,
            updated,
            note,
            title,
            account,
            add_account,
        }
    }

    fn set_updated(&self, at: i64, now: i64) {
        self.updated.set_visible(at > 0);
        self.updated.set_label(&updated_text(at, now));
    }

    fn set(&self, usage: Option<&Usage>, claude: bool, left: bool, now: i64, from_zero: bool) {
        let five = usage.and_then(|u| u.five_hour.as_ref());
        let week = usage.and_then(|u| u.weekly.as_ref());
        let current = five.filter(|w| !w.expired(now));
        let used = current.map(|w| w.used_percent);
        let shown = used.map(|u| if left { 100.0 - u } else { u });
        self.number.set(shown, from_zero);
        self.mini.set(shown.map(|v| v / 100.0), used, from_zero);
        self.left_time.set_label(&time_left(five, now));
        self.five_hour.set(five, now, from_zero);
        self.weekly.set(week, now, from_zero);
        let empty = usage.is_none_or(|u| u.five_hour.is_none() && u.weekly.is_none());
        self.note.set_label(if empty && claude {
            "Nothing reported yet. Run oxi hooks install claude, restart Claude Code and send a prompt."
        } else if empty {
            "Nothing reported yet. Codex writes its limits to its session logs after a response."
        } else if claude {
            "From Claude Code's status line and usage cache, after each response."
        } else {
            "From the newest Codex session logs, after each response."
        });
    }
}

impl Pop {
    fn new() -> Self {
        let title = label("Agent limits", "usage-pop-title");
        title.set_hexpand(true);
        let refresh = gtk4::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Read the latest numbers")
            .focus_on_click(false)
            .build();
        refresh.add_css_class("flat");
        refresh.add_css_class("usage-pop-button");
        refresh.set_widget_name("usage-refresh");
        let count = gtk4::Button::builder()
            .label("Used")
            .tooltip_text("Show what is used or what is left")
            .focus_on_click(false)
            .build();
        count.add_css_class("flat");
        count.add_css_class("usage-pop-button");
        count.set_widget_name("usage-count");
        let head = gtk4::Box::new(Orientation::Horizontal, 6);
        head.add_css_class("usage-pop-head");
        head.append(&title);
        head.append(&count);
        head.append(&refresh);

        let detailed = gtk4::ToggleButton::with_label("Show all limits");
        detailed.set_widget_name("usage-detailed");
        detailed.add_css_class("flat");
        detailed.add_css_class("usage-pop-button");
        detailed.set_halign(gtk4::Align::Start);

        let rows: Vec<_> = FOOTER_PROVIDERS.iter().map(|(id, name, _)| ProviderRow::new(id, name)).collect();
        let list = gtk4::Box::new(Orientation::Vertical, 8);
        for r in &rows {
            list.append(&r.root);
        }
        let toggles: Vec<_> = rows.iter().map(|r| r.row.clone()).collect();
        detailed.connect_toggled(move |button| {
            for row in &toggles {
                row.set_active(button.is_active());
            }
        });
        let details_link = gtk4::Button::builder().focus_on_click(false).build();
        let link_box = gtk4::Box::new(Orientation::Horizontal, 6);
        let link_label = label("Usage details and settings", "usage-link");
        link_label.set_hexpand(true);
        link_box.append(&link_label);
        link_box.append(&gtk4::Image::from_icon_name("go-next-symbolic"));
        details_link.set_child(Some(&link_box));
        details_link.add_css_class("flat");
        details_link.add_css_class("usage-link-button");
        details_link.set_widget_name("usage-details-link");
        let accounts_link = gtk4::Button::builder().focus_on_click(false).build();
        let accounts_box = gtk4::Box::new(Orientation::Horizontal, 6);
        let accounts_label = label("Manage accounts…", "usage-link");
        accounts_label.set_hexpand(true);
        accounts_box.append(&accounts_label);
        accounts_box.append(&gtk4::Image::from_icon_name("go-next-symbolic"));
        accounts_link.set_child(Some(&accounts_box));
        accounts_link.add_css_class("flat");
        accounts_link.add_css_class("usage-link-button");
        accounts_link.set_widget_name("usage-accounts-link");

        let actions = gtk4::Box::new(Orientation::Horizontal, 4);
        actions.append(&details_link);
        actions.append(&accounts_link);
        let root = gtk4::Box::new(Orientation::Vertical, 8);
        root.add_css_class("usage-pop");
        root.set_size_request(356, -1);
        root.append(&head);
        root.append(&list);
        root.append(&detailed);
        root.append(&actions);
        let popover = gtk4::Popover::builder()
            .child(&root)
            .position(gtk4::PositionType::Top)
            .has_arrow(false)
            .build();
        popover.add_css_class("usage-popover");
        Self {
            popover,
            refresh,
            count,
            detailed,
            rows,
            details_link,
            accounts_link,
        }
    }
}

impl Footer {
    pub fn new() -> (Self, async_channel::Receiver<Polled>) {
        let word = label("Used", "usage-word");
        let chips_box = gtk4::Box::new(Orientation::Horizontal, 8);
        let chips: Vec<Chip> = FOOTER_PROVIDERS
            .iter()
            .map(|(id, name, _)| {
                let root = gtk4::Box::new(Orientation::Horizontal, 4);
                root.set_tooltip_text(Some(name));
                let icon = gtk4::Image::from_icon_name(super::icons::agent(id));
                icon.add_css_class("usage-chip-icon");
                let number = Counter::new("usage-chip-number");
                root.append(&icon);
                root.append(&with_percent(&number.label));
                root.set_visible(false);
                chips_box.append(&root);
                Chip { root, number }
            })
            .collect();
        let content = gtk4::Box::new(Orientation::Horizontal, 8);
        content.append(&word);
        content.append(&gtk4::Separator::new(Orientation::Vertical));
        content.append(&chips_box);
        let pop = Pop::new();
        let button = gtk4::MenuButton::builder()
            .child(&content)
            .popover(&pop.popover)
            .has_frame(false)
            .tooltip_text("Agent usage limits")
            .build();
        button.add_css_class("usage-status");
        button.set_widget_name("usage-status");
        button.set_visible(false);

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let (utx, urx) = async_channel::bounded(1);
        let (agy_tx, agy_rx) = std::sync::mpsc::sync_channel(1);
        let agy_result = utx.clone();
        std::thread::Builder::new()
            .name("oxishell-agy-usage".into())
            .spawn(move || {
                let mut last = None;
                while agy_rx.recv().is_ok() {
                    if last.is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(60)) {
                        continue;
                    }
                    last = Some(Instant::now());
                    let usage = read_agy_usage();
                    if agy_result.send_blocking(Polled::Agy(usage)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn antigravity usage thread");
        std::thread::Builder::new()
            .name("oxishell-usage".into())
            .spawn(move || {
                let mut last = None;
                let mut cached = crate::usage::CodexReport::default();
                let claude_file = crate::usage::claude_config_file();
                let mut claude_mtime = None;
                let mut claude_cache = None;
                let mut claude_account = crate::usage::ClaudeAccount::default();
                while let Ok((codex, claude)) = rx.recv() {
                    if codex && last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(15)) {
                        cached = crate::usage::read_codex_report(&crate::usage::codex_home());
                        last = Some(Instant::now());
                    }
                    if claude {
                        // Re-read only when Claude Code rewrote its config.
                        let m = std::fs::metadata(&claude_file).and_then(|m| m.modified()).ok();
                        if m != claude_mtime {
                            claude_mtime = m;
                            claude_cache = crate::usage::read_claude_cache(&claude_file);
                            claude_account = crate::usage::read_claude_account(&claude_file);
                        }
                    }
                    let polled = Polled::Other {
                        codex: cached.usage.clone(),
                        codex_sessions: cached.sessions.clone(),
                        codex_plan: cached.plan.clone(),
                        claude_cache: claude_cache.clone(),
                        claude_account: claude_account.clone(),
                    };
                    if utx.send_blocking(polled).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn usage thread");
        (
            Self {
                button,
                claude: RefCell::new(ClaudeReports::default()),
                codex: RefCell::new(None),
                agy: RefCell::new(None),
                agy_at: Cell::new(0),
                agy_tx,
                codex_at: Cell::new(0),
                codex_plan: RefCell::new(None),
                claude_account: RefCell::new(crate::usage::ClaudeAccount::default()),
                tx,
                word,
                chips,
                pop,
                alerts: RefCell::new(Alerts::load(&alerts_path())),
            },
            urx,
        )
    }

    /// The last snapshot of agent `id` ("claude" or "codex").
    fn usage_of(&self, id: &str) -> Option<Usage> {
        match id {
            "claude" => Some(self.claude.borrow().latest.clone()),
            "codex" => self.codex.borrow().clone(),
            "agy" => self.agy.borrow().clone(),
            _ => None,
        }
    }

    /// The plan of agent `id` ("Max 5x", "Plus"), if its files name one.
    fn plan_of(&self, id: &str) -> Option<String> {
        match id {
            "claude" => self.claude_account.borrow().plan.clone(),
            "codex" => {
                let raw = self.codex_plan.borrow().clone()?;
                let mut c = raw.chars();
                Some(c.next()?.to_uppercase().chain(c).collect())
            }
            _ => None,
        }
    }

    fn account_of(&self, id: &str) -> Option<String> {
        match id {
            "claude" => self.claude_account.borrow().email.clone(),
            _ => None,
        }
    }

    /// When agent `id` last reported its limits (unix seconds; 0 = never).
    fn updated_at(&self, id: &str) -> i64 {
        match id {
            "claude" => self.claude.borrow().latest_at(),
            "codex" => self.codex_at.get(),
            "agy" => self.agy_at.get(),
            _ => 0,
        }
    }
}

fn active_provider<'a>(foreground: Option<&'a str>, hook: Option<(&'a str, AgentState)>, has_child: bool) -> Option<&'a str> {
    let agent = foreground.or_else(|| {
        hook.filter(|(_, state)| *state != AgentState::Ended && has_child)
            .map(|(agent, _)| agent)
    })?;
    matches!(agent, "codex" | "claude" | "agy").then_some(agent)
}

/// Which tracked agents have an open session: (Codex, Claude), as far as
/// they are turned on in Settings.
fn active(app: &AppRc) -> (bool, bool, bool) {
    let i = app.inner.borrow();
    let mut codex = false;
    let mut claude = false;
    let mut agy = false;
    for pane in i.panes.values() {
        match active_provider(
            pane.fg_agent,
            pane.agent.as_ref().map(|(agent, state, _)| (agent.as_str(), *state)),
            pane.has_running_child(),
        ) {
            Some("codex") => codex = true,
            Some("claude") => claude = true,
            Some("agy") => agy = true,
            _ => {}
        }
    }
    (codex && i.config.usage.codex, claude && i.config.usage.claude, agy)
}

pub fn attach(app: &AppRc, rx: async_channel::Receiver<Polled>) {
    let w = app.weak();
    glib::spawn_future_local(async move {
        while let Ok(polled) = rx.recv().await {
            let Some(a) = w.upgrade() else { return };
            let Polled::Other {
                codex,
                codex_sessions,
                codex_plan,
                claude_cache,
                claude_account,
            } = polled
            else {
                if let Polled::Agy(usage) = polled {
                    a.usage_footer.agy_at.set(if usage.is_some() { crate::usage::now() } else { 0 });
                    *a.usage_footer.agy.borrow_mut() = usage;
                    render(&a, false);
                }
                continue;
            };
            let (codex_at, codex) = codex.map_or((0, None), |(at, usage)| (at, Some(usage)));
            *a.usage_footer.codex.borrow_mut() = codex;
            a.usage_footer.codex_at.set(codex_at);
            *a.usage_footer.codex_plan.borrow_mut() = codex_plan;
            // Token growth of each session; one first seen counts only if it
            // reported today.
            let today = super::activity::today();
            for s in &codex_sessions {
                let new_counts = super::activity::day_of(s.at) == today;
                super::activity::tokens("codex", &s.id, s.total_tokens, new_counts);
            }
            *a.usage_footer.claude_account.borrow_mut() = claude_account;
            if let Some((fetched_at, usage)) = claude_cache {
                a.usage_footer.claude.borrow_mut().merge_cache(fetched_at, usage);
            }
            render(&a, false);
        }
    });
    let w = app.weak();
    // Also redraw countdowns when the agents are idle and no metadata changes.
    glib::timeout_add_seconds_local(15, move || {
        let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
        refresh(&a);
        glib::ControlFlow::Continue
    });
    connect_popover(app);
}

fn connect_popover(app: &AppRc) {
    let pop = &app.usage_footer.pop;
    // Opening counts every number and bar up from zero.
    let w = app.weak();
    pop.popover.connect_map(move |_| {
        if let Some(a) = w.upgrade() {
            render(&a, true);
        }
    });
    let w = app.weak();
    pop.refresh.connect_clicked(move |_| {
        if let Some(a) = w.upgrade() {
            refresh(&a);
        }
    });
    let w = app.weak();
    pop.count.connect_clicked(move |_| {
        if let Some(a) = w.upgrade() {
            let left = a.inner.borrow().config.usage.show == "left";
            set_view(&a, |u| u.show = if left { "used" } else { "left" }.into());
        }
    });
    let w = app.weak();
    pop.detailed.connect_toggled(move |b| {
        if let Some(a) = w.upgrade() {
            let on = b.is_active();
            if a.inner.borrow().config.usage.detailed != on {
                set_view(&a, move |u| u.detailed = on);
            }
        }
    });
    let w = app.weak();
    pop.details_link.connect_clicked(move |_| {
        if let Some(a) = w.upgrade() {
            a.usage_footer.pop.popover.popdown();
            super::settings::show(&a, Some(super::settings::PAGE_USAGE));
        }
    });
    // Accounts live on the same page (its Accounts group).
    let buttons = std::iter::once(&pop.accounts_link).chain(pop.rows.iter().map(|r| &r.add_account));
    for b in buttons {
        let w = app.weak();
        b.connect_clicked(move |_| {
            if let Some(a) = w.upgrade() {
                a.usage_footer.pop.popover.popdown();
                super::settings::show(&a, Some(super::settings::PAGE_USAGE));
            }
        });
    }
}

/// Change the usage view settings from the popover, save them and redraw.
fn set_view(app: &AppRc, f: impl FnOnce(&mut crate::config::UsageView)) {
    f(&mut app.inner.borrow_mut().config.usage);
    app.save_config();
    render(app, false);
}

pub fn refresh(app: &AppRc) {
    app.usage_footer
        .claude
        .borrow_mut()
        .retain_panes(|pane| app.inner.borrow().panes.contains_key(&pane));
    let (codex, claude, agy) = active(app);
    if codex || claude {
        let _ = app.usage_footer.tx.try_send((codex, claude));
    }
    if agy {
        let _ = app.usage_footer.agy_tx.try_send(());
    }
    render(app, false);
}

fn render(app: &AppRc, from_zero: bool) {
    let (codex, claude, agy) = active(app);
    let now = crate::usage::now();
    let view = app.inner.borrow().config.usage.clone();
    render_ui(&app.usage_footer, codex, claude, agy, &view, now, from_zero);
    announce(app, now);
}

/// Notify once when a limit passes 80% or 95%, and when such a window resets.
fn announce(app: &AppRc, now: i64) {
    let (enabled, claude_on, codex_on) = {
        let c = &app.inner.borrow().config;
        (c.notifications.usage_alerts, c.usage.claude, c.usage.codex)
    };
    if !enabled {
        return;
    }
    let due = {
        let footer = &app.usage_footer;
        let mut alerts = footer.alerts.borrow_mut();
        let mut due = Vec::new();
        if codex_on {
            if let Some(usage) = footer.codex.borrow().as_ref() {
                due.extend(alerts.check("codex", usage, now).into_iter().map(|a| ("codex", a)));
            }
        }
        if claude_on {
            let claude = footer.claude.borrow().latest.clone();
            due.extend(alerts.check("claude", &claude, now).into_iter().map(|a| ("claude", a)));
        }
        if !due.is_empty() {
            if let Err(e) = alerts.save(&alerts_path()) {
                eprintln!("oxishell: saving usage alerts: {e}");
            }
        }
        due
    };
    // Borrows are released: notifying refreshes the footer again.
    for (agent, alert) in due {
        let (title, body) = crate::usage_alerts::message(&crate::agents::display_name(agent), &alert, now);
        app.notify(None, &title, &body, "usage");
    }
}

fn render_ui(footer: &Footer, codex: bool, claude: bool, agy: bool, view: &crate::config::UsageView, now: i64, from_zero: bool) {
    let left = view.show == "left";
    let shown = [claude, codex, agy];
    footer.button.set_visible(view.status_bar && (codex || claude || agy));
    footer.word.set_label(if left { "Left" } else { "Used" });
    footer.pop.count.set_label(if left { "Left ⇅" } else { "Used ⇅" });
    if footer.pop.detailed.is_active() != view.detailed {
        footer.pop.detailed.set_active(view.detailed);
    }
    for (n, (id, _, _)) in FOOTER_PROVIDERS.iter().enumerate() {
        let usage = if shown[n] { footer.usage_of(id) } else { None };
        let five = usage
            .as_ref()
            .and_then(|u| u.five_hour.as_ref())
            .filter(|w| !w.expired(now))
            .map(|w| if left { 100.0 - w.used_percent } else { w.used_percent });
        let chip = &footer.chips[n];
        chip.root.set_visible(shown[n]);
        chip.number.set(five, false);
        let row = &footer.pop.rows[n];
        row.root.set_visible(shown[n]);
        if shown[n] {
            row.set(usage.as_ref(), *id == "claude", left, now, from_zero);
            if *id == "agy" {
                row.note.set_label(if usage.is_some() {
                    "Most used model-group limit for each window, from Antigravity."
                } else {
                    "Antigravity quota is unavailable. Check that agy usage works."
                });
                row.account.set_visible(false);
                row.add_account.set_visible(false);
            }
            row.set_updated(footer.updated_at(id), now);
            let title = match footer.plan_of(id) {
                Some(plan) => format!("{} · {plan}", row.name),
                None => row.name.to_string(),
            };
            if row.title.label() != title {
                row.title.set_label(&title);
            }
            row.account
                .set_label(&footer.account_of(id).unwrap_or_else(|| "Signed-in account".into()));
        }
    }
}

/// "Updated just now", "Updated 4m ago", "Updated 2h ago", "Updated 3d ago".
fn updated_text(at: i64, now: i64) -> String {
    let ago = (now - at).max(0);
    match ago {
        0..60 => "Updated just now".into(),
        60..3600 => format!("Updated {}m ago", ago / 60),
        3600..86_400 => format!("Updated {}h ago", ago / 3600),
        _ => format!("Updated {}d ago", ago / 86_400),
    }
}

/// "3h 26m" until the window resets, or "—".
fn time_left(window: Option<&Window>, now: i64) -> String {
    match window {
        Some(w) if !w.expired(now) && w.resets_at.is_some() => w.reset_text(now).trim_start_matches("Resets in ").to_string(),
        Some(w) if w.expired(now) => "updating".into(),
        _ => "—".into(),
    }
}

/// "Resets 07 Nov, 8:30 PM", or why there is no time.
fn reset_text(window: Option<&Window>, now: i64) -> String {
    let Some(window) = window else { return "Not reported yet".into() };
    if window.expired(now) {
        return window.reset_text(now);
    }
    if let Some(date) = window.resets_at.and_then(|t| glib::DateTime::from_unix_local(t).ok()) {
        if let Ok(day) = date.format("%d %b") {
            return format!("Resets {day}, {}", reset_time(&date));
        }
    }
    "Reset time unavailable".into()
}

fn full_date(timestamp: i64) -> Option<String> {
    let date = glib::DateTime::from_unix_local(timestamp).ok()?;
    let day = date.format("%a %d %b %Y").ok()?;
    Some(format!("Resets {day}, {} ({})", reset_time(&date), date.timezone_abbreviation()))
}

fn reset_time(date: &glib::DateTime) -> String {
    let hour = date.hour();
    let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    format!("{hour12}:{:02} {}", date.minute(), if hour < 12 { "AM" } else { "PM" })
}

// ---- Settings → Stats & usage -----------------------------------------------

/// What Settings shows for each tracked agent: (id, name, last snapshot).
pub(super) fn snapshots(app: &AppRc) -> Vec<(&'static str, &'static str, Option<Usage>)> {
    PROVIDERS
        .iter()
        .map(|(id, name, _)| (*id, *name, app.usage_footer.usage_of(id)))
        .collect()
}

/// The plan an agent's own files name ("Plus" for Codex), if any.
pub(super) fn plan(app: &AppRc, id: &str) -> Option<String> {
    app.usage_footer.plan_of(id)
}

/// The signed-in account as Settings and the agent card name it: the email
/// where the agent's files give one.
pub(super) fn account(app: &AppRc, id: &str) -> Option<String> {
    app.usage_footer.account_of(id)
}

/// A settings row for one limit: its reset time, and a bar and number that
/// count up when the page is shown.
pub(super) fn limit_row(title: &str, window: Option<&Window>, left: bool) -> adw::ActionRow {
    let now = crate::usage::now();
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(glib::markup_escape_text(&reset_text(window, now)).as_str())
        .build();
    let meter = Rc::new(Meter::new());
    meter.bar.set_size_request(140, -1);
    let number = Rc::new(Counter::new("usage-limit-number"));
    let suffix = gtk4::Box::new(Orientation::Horizontal, 8);
    suffix.set_valign(gtk4::Align::Center);
    suffix.append(&meter.bar);
    suffix.append(&number.label);
    suffix.append(&label(if left { "% left" } else { "% used" }, "usage-limit-unit"));
    row.add_suffix(&suffix);
    let current = window.filter(|w| !w.expired(now));
    let used = current.map(|w| w.used_percent);
    let shown = used.map(|u| if left { 100.0 - u } else { u });
    if let Some(stamp) = window.and_then(|w| w.resets_at).and_then(full_date) {
        row.set_tooltip_text(Some(&stamp));
    }
    meter.set(None, used, true);
    number.set(None, true);
    // Count up once the row is on screen.
    let (m, n) = (meter.clone(), number.clone());
    row.connect_map(move |_| {
        m.set(shown.map(|v| v / 100.0), used, true);
        n.set(shown, true);
    });
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_clock_uses_am_pm_at_midnight_noon_and_evening() {
        for (hour, minute, expected) in [(0, 5, "12:05 AM"), (8, 15, "8:15 AM"), (12, 0, "12:00 PM"), (20, 30, "8:30 PM")] {
            let date = glib::DateTime::from_utc(2026, 11, 7, hour, minute, 0.0).unwrap();
            assert_eq!(reset_time(&date), expected);
        }
    }

    #[test]
    fn cards_only_follow_open_sessions_not_saved_or_stale_hooks() {
        assert_eq!(active_provider(Some("codex"), None, true), Some("codex"));
        assert_eq!(active_provider(Some("claude"), None, true), Some("claude"));
        assert_eq!(active_provider(None, Some(("claude", AgentState::Idle)), true), Some("claude"));
        assert_eq!(active_provider(None, Some(("claude", AgentState::Idle)), false), None);
        assert_eq!(active_provider(None, Some(("codex", AgentState::Ended)), true), None);
        assert_eq!(active_provider(Some("gemini"), Some(("codex", AgentState::Idle)), true), None);
        assert_eq!(active_provider(None, None, false), None);
    }

    #[test]
    fn updated_says_how_long_ago_the_agent_reported() {
        assert_eq!(updated_text(1000, 1030), "Updated just now");
        assert_eq!(updated_text(1000, 1000 + 4 * 60 + 5), "Updated 4m ago");
        assert_eq!(updated_text(1000, 1000 + 2 * 3600), "Updated 2h ago");
        assert_eq!(updated_text(1000, 1000 + 3 * 86_400), "Updated 3d ago");
        assert_eq!(updated_text(2000, 1000), "Updated just now", "a clock step back is not the future");
    }

    #[test]
    fn time_left_counts_down_to_the_reset() {
        let w = Window {
            used_percent: 30.0,
            resets_at: Some(1000 + 3 * 3600 + 26 * 60),
        };
        assert_eq!(time_left(Some(&w), 1000), "3h 26m");
        assert_eq!(time_left(Some(&w), w.resets_at.unwrap() + 1), "updating");
        assert_eq!(time_left(None, 1000), "—");
    }

    #[test]
    fn status_bar_and_popover_show_used_or_left_for_open_sessions() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            eprintln!("skipped GTK usage test: no display; run under xvfb-run");
            return;
        }
        gtk4::test_synced(|| {
            let (footer, _rx) = Footer::new();
            let five_reset = glib::DateTime::from_local(2026, 11, 7, 20, 30, 0.0).unwrap().to_unix();
            let week_reset = glib::DateTime::from_local(2026, 11, 14, 8, 15, 0.0).unwrap().to_unix();
            let now = five_reset - 3600;
            let usage = Usage {
                five_hour: Some(Window {
                    used_percent: 20.0,
                    resets_at: Some(five_reset),
                }),
                weekly: Some(Window {
                    used_percent: 96.0,
                    resets_at: Some(week_reset),
                }),
            };
            *footer.codex.borrow_mut() = Some(usage.clone());
            footer.claude.borrow_mut().update(1, usage);
            let mut view = crate::config::UsageView::default();

            // No open session: nothing in the status bar.
            render_ui(&footer, false, false, false, &view, now, false);
            assert!(!footer.button.get_visible());

            // Claude only (Claude is first, Codex second).
            render_ui(&footer, false, true, false, &view, now, false);
            assert!(footer.button.get_visible());
            assert!(footer.chips[0].root.get_visible() && !footer.chips[1].root.get_visible());
            assert_eq!(footer.chips[0].number.label.text(), "20");
            let row = &footer.pop.rows[0];
            assert!(row.root.get_visible() && !footer.pop.rows[1].root.get_visible());
            assert_eq!(row.number.label.text(), "20");
            assert_eq!(row.left_time.text(), "1h 0m");
            assert_eq!(row.mini.bar.fraction(), 0.2);
            assert_eq!(row.weekly.number.label.text(), "96");
            assert!(row.weekly.meter.bar.has_css_class("usage-hot"), "95% and over is red");
            assert!(!row.five_hour.meter.bar.has_css_class("usage-warn"));
            assert!(
                row.five_hour.reset.text().contains("resets 07 Nov, 8:30 PM"),
                "{}",
                row.five_hour.reset.text()
            );
            assert!(!row.row.is_active(), "compact by default");

            // Left instead of used; detailed view.
            view.show = "left".into();
            view.detailed = true;
            render_ui(&footer, true, true, false, &view, now, false);
            assert_eq!(footer.word.text(), "Left");
            assert_eq!(footer.chips[0].number.label.text(), "80");
            assert_eq!(footer.chips[1].number.label.text(), "80");
            assert_eq!(footer.pop.rows[1].five_hour.number.label.text(), "20");
            assert_eq!(footer.pop.rows[1].weekly.number.label.text(), "96");
            assert_eq!(footer.pop.rows[1].weekly.meter.bar.fraction(), 0.96);
            assert!(
                footer.pop.rows[1].weekly.meter.bar.has_css_class("usage-hot"),
                "colour follows what is used"
            );
            assert!(footer.pop.rows[0].row.is_active());
            assert!(footer.pop.detailed.is_active());

            // Antigravity alone is visible and displays its reported usage.
            *footer.agy.borrow_mut() = Some(Usage {
                five_hour: Some(Window {
                    used_percent: 35.0,
                    resets_at: Some(five_reset),
                }),
                weekly: None,
            });
            view.show = "used".into();
            render_ui(&footer, false, false, true, &view, now, false);
            assert!(footer.button.get_visible());
            assert!(footer.chips[2].root.get_visible());
            assert_eq!(footer.chips[2].number.label.text(), "35");
            assert_eq!(footer.pop.rows[2].five_hour.number.label.text(), "35");
            assert!(footer.pop.rows[2].note.text().contains("model-group"));
            assert_eq!(active_provider(Some("agy"), None, true), Some("agy"));

            // An expired window shows no number until the CLI reports again.
            render_ui(&footer, false, true, false, &view, five_reset + 1, false);
            assert_eq!(footer.chips[0].number.label.text(), "—");
            assert_eq!(footer.pop.rows[0].left_time.text(), "updating");

            // Turned off in the status bar.
            view.status_bar = false;
            render_ui(&footer, true, true, false, &view, now, false);
            assert!(!footer.button.get_visible());
        });
    }
}
