//! Workspace sidebar: a "Workspaces" section whose workspaces are grouped
//! by project (the git repository of their first terminal). Each group has a
//! header that folds its cards away; each workspace is a card with its name,
//! a line per AI-agent tab and an unread badge. Cards
//! support click, drag-to-reorder (within their group) and a context menu.
//! Same on Linux and macOS.

use super::AppRc;
use crate::agents::AgentState;
use crate::model::{PaneId, TabId, WorkspaceId};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn row_id(row: &gtk4::ListBoxRow) -> Option<WorkspaceId> {
    row.widget_name().parse().ok()
}

pub fn connect(app: &AppRc) {
    // Search and filter: rebuild with the rows that match.
    let w = app.weak();
    app.sidebar_section.search.connect_search_changed(move |s| {
        if let Some(a) = w.upgrade() {
            VIEW.with(|v| v.borrow_mut().0 = s.text().trim().to_lowercase());
            rebuild(&a);
        }
    });
    let w = app.weak();
    app.sidebar_section.search.connect_stop_search(move |s| {
        if s.text().is_empty() {
            if let Some(a) = w.upgrade() {
                a.sidebar_list.grab_focus();
            }
        } else {
            s.set_text("");
        }
    });
    for (b, show) in app.sidebar_section.show.iter().zip([Show::All, Show::Agents, Show::Attention]) {
        let w = app.weak();
        b.connect_toggled(move |b| {
            if let (true, Some(a)) = (b.is_active(), w.upgrade()) {
                VIEW.with(|v| v.borrow_mut().1 = show);
                rebuild(&a);
            }
        });
    }

    // A header above the first card of each project group.
    let w = app.weak();
    app.sidebar_list.set_header_func(move |row, before| {
        let group = row_id(row).and_then(group_of);
        let previous = before.and_then(row_id).and_then(group_of);
        match (group, w.upgrade()) {
            (Some(g), Some(a)) if previous.as_ref().map(|p| &p.key) != Some(&g.key) => {
                row.set_header(Some(&group_header(&a, &g)));
            }
            _ => row.set_header(None::<&gtk4::Widget>),
        }
    });

    let w = app.weak();
    app.sidebar_list.connect_row_selected(move |_, row| {
        let (Some(a), Some(row)) = (w.upgrade(), row) else { return };
        if a.suppress_select.get() {
            return;
        }
        if let Some(id) = row_id(row) {
            let w = a.weak();
            // Defer: selecting rebuilds the list we're inside of.
            glib::idle_add_local_once(move || {
                if let Some(a) = w.upgrade() {
                    if a.inner.borrow().state.active != Some(id) {
                        a.select_workspace(id);
                    }
                }
            });
        }
    });

    // Double click renames. One gesture on the whole list (not one per row) so
    // a press on another row resets the press count: quickly clicking A, B, A
    // must switch workspaces three times, not open "rename A".
    let dbl = gtk4::GestureClick::new();
    let w = app.weak();
    let list = app.sidebar_list.clone();
    dbl.connect_pressed(move |_, n, _, y| {
        if n != 2 {
            return;
        }
        let (Some(a), Some(id)) = (w.upgrade(), list.row_at_y(y as i32).as_ref().and_then(row_id)) else {
            return;
        };
        super::dialogs::rename_workspace(&a, id);
    });
    app.sidebar_list.add_controller(dbl);

    // Animate the running spinner (sidebar and tab bars). A still window has
    // nothing to show, so it costs nothing while unfocused.
    let w = app.weak();
    let mut stalled: Vec<crate::model::PaneId> = Vec::new();
    let mut ticks = 0u32;
    glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
        let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
        // Once a second: a running agent that went quiet becomes "done" (and
        // one that resumed becomes "running" again), so rebuild the rows.
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(10) {
            let detached = a.reconcile_terminal_agents();
            let mut now: Vec<_> = a
                .inner
                .borrow()
                .panes
                .iter()
                .filter(|(_, p)| p.agent_stalled())
                .map(|(id, _)| *id)
                .collect();
            now.sort_unstable();
            if detached || now != stalled {
                stalled = now;
                a.refresh();
            }
        }
        if a.window.is_active() {
            let frame = (glib::monotonic_time() / 100_000) as u64;
            if let Ok(rows) = a.sidebar_rows.try_borrow() {
                for row in rows.values() {
                    row.tick(frame);
                }
            }
            if let Ok(bars) = a.tab_bars.try_borrow() {
                for bar in bars.values() {
                    bar.tick(frame);
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

/// What the state glyph of a session line (or a workspace) shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Glyph {
    /// Working: a braille spinner.
    Run,
    /// Needs the user: a steady question mark (no blinking, so it does not
    /// nag while you finish something else).
    Wait,
    /// Finished its turn: a check.
    Done,
    /// An agent is there but reports no state yet.
    Seen,
    /// Nothing to show.
    None,
}

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

impl Glyph {
    pub(super) fn of(agent: bool, state: Option<AgentState>) -> Self {
        match (agent, state) {
            (false, _) => Self::None,
            (true, Some(AgentState::Running)) => Self::Run,
            (true, Some(AgentState::Waiting)) => Self::Wait,
            (true, Some(AgentState::Idle)) => Self::Done,
            (true, _) => Self::Seen,
        }
    }

    /// Most urgent first: needs input, then working, then done.
    pub(super) fn rank(self) -> u8 {
        match self {
            Self::Wait => 4,
            Self::Run => 3,
            Self::Done => 2,
            Self::Seen => 1,
            Self::None => 0,
        }
    }

    fn text(self, frame: u64) -> &'static str {
        match self {
            Self::Run => SPINNER[(frame % SPINNER.len() as u64) as usize],
            Self::Wait => "?",
            Self::Done => "✓",
            Self::Seen => "·",
            Self::None => "",
        }
    }

    /// Show `self` on `label` (colour class and text for `frame`).
    pub(super) fn apply(self, label: &gtk4::Label, frame: u64) {
        for (class, on) in [
            ("dot-running", self == Self::Run),
            ("dot-waiting", self == Self::Wait),
            ("dot-done", self == Self::Done),
            ("dot-detected", self == Self::Seen),
        ] {
            if on {
                label.add_css_class(class);
            } else {
                label.remove_css_class(class);
            }
        }
        set_optional_label(label, self.text(frame));
    }
}

/// Keep row and button identity across metadata refreshes so an in-flight
/// click, double click, or drag is not cancelled by replacing its widget.
pub(super) struct Row {
    widget: gtk4::ListBoxRow,
    /// Slides the card shut while its project group is folded.
    reveal: gtk4::Revealer,
    /// Colour bar at the left edge (hidden without a colour).
    stripe: gtk4::Box,
    icon: gtk4::Image,
    name: gtk4::Label,
    badge: gtk4::Label,
    /// Most urgent state among the workspace's agents.
    glyph: gtk4::Label,
    glyph_state: Cell<Glyph>,
    /// One button per pane running an AI agent (a split tab can have several),
    /// under a header per tab when more than one tab has agents.
    sessions: gtk4::Box,
    /// Slides the session list open when a workspace gets its first session.
    sessions_reveal: gtk4::Revealer,
    session_lines: HashMap<PaneId, SessionLine>,
    tab_headers: HashMap<TabId, gtk4::Button>,
    more: gtk4::Label,
    attention: gtk4::Label,
    /// The focused pane's branch and folder.
    meta: gtk4::Label,
}

/// Most session lines shown per workspace; the rest become "+N more".
const MAX_SESSION_LINES: usize = 8;

/// Widgets of one session line, kept across refreshes so a click in flight
/// is not dropped by replacing them.
struct SessionLine {
    button: gtk4::Button,
    glyph: gtk4::Label,
    glyph_state: Cell<Glyph>,
    logo: gtk4::Image,
    summary: gtk4::Label,
    meta: gtk4::Label,
}

/// What one session line shows: one agent pane of a tab.
pub(super) struct SessionInfo {
    pub pane: PaneId,
    pub tab: TabId,
    /// Header of the line's tab ("api", or "Tab 2" unnamed) when the workspace has agents
    /// in more than one tab; `None` shows the lines without headers.
    pub tab_header: Option<String>,
    /// The agent running in the tab, if any.
    pub agent: Option<String>,
    /// The pane the shown tab of its workspace is on.
    pub active: bool,
    pub state: Option<AgentState>,
    pub summary: String,
    pub model: Option<String>,
    pub ago: Option<String>,
    pub cwd: Option<String>,
}

impl SessionLine {
    fn new(app: &AppRc, pane: PaneId) -> Self {
        let row = gtk4::Box::new(Orientation::Horizontal, 5);
        let glyph = state_glyph();
        let logo = gtk4::Image::new();
        logo.add_css_class("ws-session-logo");
        logo.set_pixel_size(16);
        let summary = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        summary.add_css_class("ws-session-summary");
        let meta = gtk4::Label::new(None);
        meta.add_css_class("ws-session-meta");
        row.append(&glyph);
        row.append(&logo);
        row.append(&summary);
        row.append(&meta);
        let button = gtk4::Button::builder().child(&row).build();
        button.add_css_class("flat");
        button.add_css_class("ws-session");
        button.set_focus_on_click(false);
        let w = app.weak();
        button.connect_clicked(move |_| {
            let Some(a) = w.upgrade() else { return };
            // Deferred: focusing rebuilds the list this button is in.
            glib::idle_add_local_once(move || {
                a.focus_pane(pane);
                a.refresh();
            });
        });
        Self {
            button,
            glyph,
            glyph_state: Cell::new(Glyph::None),
            logo,
            summary,
            meta,
        }
    }

    fn update(&self, s: &SessionInfo) {
        let glyph = Glyph::of(s.agent.is_some(), s.state);
        self.glyph_state.set(glyph);
        glyph.apply(&self.glyph, glyph_frame());
        let icon = super::icons::agent(s.agent.as_deref().unwrap_or(""));
        if self.logo.icon_name().as_deref() != Some(icon) {
            self.logo.set_icon_name(Some(icon));
        }
        self.logo.set_visible(s.agent.is_some());
        if s.active {
            self.button.add_css_class("ws-session-active");
        } else {
            self.button.remove_css_class("ws-session-active");
        }
        set_optional_label(&self.summary, &s.summary);
        let meta = [s.model.as_deref(), s.ago.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ");
        set_optional_label(&self.meta, &meta);
        let mut tip = match &s.agent {
            Some(agent) => format!("{} · {}", crate::agents::display_name(agent), s.summary),
            None => s.summary.clone(),
        };
        if let Some(cwd) = &s.cwd {
            tip.push('\n');
            tip.push_str(cwd);
        }
        if self.button.tooltip_text().as_deref() != Some(tip.as_str()) {
            self.button.set_tooltip_text(Some(&tip));
        }
    }
}

/// One line per pane of a workspace running an AI agent, in tab order and,
/// within a split tab, layout order: the agent and what it is doing. When
/// agents run in more than one tab, each tab's lines sit under a header with
/// its name (or "Tab N" if it has none); otherwise a renamed tab with a single agent shows its
/// name instead of the summary. Plain shell panes are only in the tab bar.
/// A pane of a tab with an AI agent running in it.
type AgentPane<'a> = (PaneId, &'a super::pane::Pane);

pub(super) fn session_infos(i: &super::Inner, ws: &crate::model::Workspace) -> Vec<SessionInfo> {
    let now = std::time::Instant::now();
    let shown = ws.tab().id;
    let tabs: Vec<(usize, &crate::model::Tab, Vec<AgentPane>)> = ws
        .tabs
        .iter()
        .enumerate()
        .map(|(n, tab)| {
            let agent_panes = tab
                .layout
                .panes()
                .into_iter()
                .filter_map(|id| i.panes.get(&id).map(|p| (id, p)))
                .filter(|(_, p)| p.agent_id().is_some())
                .collect::<Vec<_>>();
            (n, tab, agent_panes)
        })
        .filter(|(_, _, panes)| !panes.is_empty())
        .collect();
    let grouped = tabs.len() > 1;
    let mut infos = Vec::new();
    for (n, tab, agent_panes) in tabs {
        let primary = super::tabs::primary_pane(i, tab);
        let header = grouped.then(|| crate::agent_info::tab_title(n, tab.name.as_deref()));
        let single = agent_panes.len() == 1;
        for (pane, p) in agent_panes {
            let agent = p.agent_id().map(str::to_string);
            infos.push(SessionInfo {
                pane,
                tab: tab.id,
                tab_header: header.clone(),
                active: tab.id == shown && pane == primary,
                state: p.agent_state(),
                summary: match &tab.name {
                    Some(name) if single && !grouped => name.clone(),
                    _ => p.agent_summary().unwrap_or_default(),
                },
                model: p.agent_model.as_deref().and_then(crate::agent_info::short_model),
                ago: p.agent_activity.map(|t| crate::agent_info::time_ago(now.duration_since(t))),
                cwd: p.cwd.as_deref().map(crate::meta::display_path),
                agent,
            });
        }
    }
    infos
}

/// A flat button heading a tab's session lines; clicking it shows the tab.
fn new_tab_header(app: &AppRc, tab: TabId) -> gtk4::Button {
    let label = gtk4::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    let button = gtk4::Button::builder().child(&label).build();
    button.add_css_class("flat");
    button.add_css_class("ws-tab-header");
    button.set_focus_on_click(false);
    let w = app.weak();
    button.connect_clicked(move |_| {
        let Some(a) = w.upgrade() else { return };
        // Deferred: selecting rebuilds the list this button is in.
        glib::idle_add_local_once(move || a.report(a.select_tab(tab)));
    });
    button
}

/// One-character monospace state glyph, as the sidebar shows it.
pub(super) fn state_glyph() -> gtk4::Label {
    let l = gtk4::Label::builder().width_chars(1).build();
    l.add_css_class("ws-session-dot");
    l.add_css_class("ws-glyph");
    l.set_visible(false);
    l
}

/// Animation frame (100 ms steps) shared by every glyph.
pub(super) fn glyph_frame() -> u64 {
    (glib::monotonic_time() / 100_000) as u64
}

impl Row {
    /// Advance the animated glyphs of this workspace to `frame`.
    fn tick(&self, frame: u64) {
        self.glyph_state.get().apply(&self.glyph, frame);
        for line in self.session_lines.values() {
            line.glyph_state.get().apply(&line.glyph, frame);
        }
    }

    fn new(app: &AppRc, id: WorkspaceId) -> Self {
        let widget = gtk4::ListBoxRow::new();
        widget.set_widget_name(&id.to_string());
        let v = gtk4::Box::new(Orientation::Vertical, 2);
        let top = gtk4::Box::new(Orientation::Horizontal, 6);
        let icon = gtk4::Image::new();
        icon.add_css_class("ws-icon");
        icon.set_visible(false);
        top.append(&icon);
        let glyph = state_glyph();
        top.append(&glyph);
        let name = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        name.add_css_class("ws-name");
        top.append(&name);
        let badge = gtk4::Label::new(None);
        badge.add_css_class("badge");
        badge.set_valign(gtk4::Align::Center);
        top.append(&badge);
        let close = gtk4::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close workspace")
            .valign(gtk4::Align::Center)
            .build();
        close.add_css_class("flat");
        close.add_css_class("circular");
        close.add_css_class("ws-close");
        let w = app.weak();
        close.connect_clicked(move |_| {
            if let Some(a) = w.upgrade() {
                glib::idle_add_local_once(move || {
                    let _ = a.close_workspace(id, false, true);
                });
            }
        });
        top.append(&close);
        v.append(&top);
        // "main · ~/shop": the focused pane's branch and folder.
        let meta = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .build();
        meta.add_css_class("ws-meta");
        meta.set_visible(false);
        v.append(&meta);
        let label = |class, ellipsize| {
            let l = gtk4::Label::builder().xalign(0.0).ellipsize(ellipsize).build();
            l.add_css_class(class);
            v.append(&l);
            l
        };
        let sessions = gtk4::Box::new(Orientation::Vertical, 0);
        sessions.add_css_class("ws-sessions");
        let sessions_reveal = gtk4::Revealer::builder().child(&sessions).build();
        super::motion::reveal(&sessions_reveal, gtk4::RevealerTransitionType::SlideDown);
        v.append(&sessions_reveal);
        let more = label("ws-session-more", gtk4::pango::EllipsizeMode::None);
        let attention = label("ws-attention", gtk4::pango::EllipsizeMode::End);
        let stripe = gtk4::Box::new(Orientation::Vertical, 0);
        stripe.add_css_class("ws-stripe");
        stripe.set_visible(false);
        let outer = gtk4::Box::new(Orientation::Horizontal, 6);
        outer.add_css_class("ws-card");
        v.set_hexpand(true);
        outer.append(&stripe);
        outer.append(&v);
        let reveal = gtk4::Revealer::builder().child(&outer).reveal_child(true).build();
        super::motion::reveal(&reveal, gtk4::RevealerTransitionType::SlideDown);
        widget.set_child(Some(&reveal));
        attach_dnd(app, &widget, id);
        attach_menu(app, &widget, id);
        Self {
            widget,
            reveal,
            stripe,
            icon,
            name,
            badge,
            glyph,
            glyph_state: Cell::new(Glyph::None),
            sessions,
            sessions_reveal,
            session_lines: HashMap::new(),
            tab_headers: HashMap::new(),
            more,
            attention,
            meta,
        }
    }
}

/// Give `w` the class for `color` (`ws-color-red`, …), removing any other one.
fn set_color_class(w: &impl IsA<gtk4::Widget>, color: Option<&str>) {
    for c in crate::model::WORKSPACE_COLORS {
        let class = format!("ws-color-{c}");
        if Some(c) == color {
            w.add_css_class(&class);
        } else {
            w.remove_css_class(&class);
        }
    }
}

fn set_optional_label(label: &gtk4::Label, text: &str) {
    if label.text() != text {
        label.set_label(text);
    }
    label.set_visible(!text.is_empty());
}

pub fn rebuild(app: &AppRc) {
    let list = &app.sidebar_list;
    app.suppress_select.set(true);
    let i = app.inner.borrow();
    app.sidebar_section.set_unread(i.notes.unread_total());
    // Group by project, groups in order of their first workspace, workspaces
    // in their own order within a group.
    let keys: Vec<Option<PathBuf>> = i.state.workspaces.iter().map(project_of).collect();
    let mut groups: Vec<Option<PathBuf>> = Vec::new();
    for k in &keys {
        if !groups.contains(k) {
            groups.push(k.clone());
        }
    }
    let order: Vec<usize> = groups
        .iter()
        .flat_map(|g| keys.iter().enumerate().filter(move |(_, k)| *k == g).map(|(n, _)| n))
        .collect();
    let infos: HashMap<WorkspaceId, GroupInfo> = i
        .state
        .workspaces
        .iter()
        .zip(&keys)
        .map(|(ws, k)| {
            let count = keys.iter().filter(|x| *x == k).count();
            (ws.id, GroupInfo::new(k.clone(), count))
        })
        .collect();
    // Bring the active workspace's group into view when it becomes active.
    let active_group = i.state.active.and_then(|a| infos.get(&a)).map(|g| g.key.clone());
    LAST_ACTIVE.with(|last| {
        if last.replace(i.state.active) != i.state.active {
            if let Some(key) = &active_group {
                COLLAPSED.with(|c| c.borrow_mut().remove(key));
            }
        }
    });
    let layout: Vec<(Option<PathBuf>, usize)> = groups
        .iter()
        .map(|g| (g.clone(), keys.iter().filter(|k| *k == g).count()))
        .collect();
    GROUPS.with(|g| *g.borrow_mut() = infos);
    // Rows that move get new headers by themselves; a new count needs a redraw.
    let headers_changed = LAYOUT.with(|l| l.replace(layout.clone()) != layout);
    let mut rows = app.sidebar_rows.borrow_mut();
    rows.retain(|id, row| {
        if i.state.workspace(*id).is_some() {
            true
        } else {
            list.remove(&row.widget);
            false
        }
    });
    let mut active_row = None;
    let (query, show) = VIEW.with(|v| v.borrow().clone());
    let mut visibility_changed = false;
    for (index, (ws, key)) in order.iter().map(|&n| (&i.state.workspaces[n], &keys[n])).enumerate() {
        let row = rows.entry(ws.id).or_insert_with(|| {
            let row = Row::new(app, ws.id);
            super::motion::enter(&row.widget, list);
            row
        });
        // Only additions and explicit reordering reparent rows.
        if list.row_at_index(index as i32).as_ref() != Some(&row.widget) {
            if row.widget.parent().is_some() {
                list.remove(&row.widget);
            }
            list.insert(&row.widget, index as i32);
        }
        set_optional_label(&row.name, &ws.name);
        // A search opens folded groups, as the reference does.
        row.reveal
            .set_reveal_child(!query.is_empty() || !is_collapsed(&group_of(ws.id).and_then(|g| g.key)));
        set_color_class(&row.stripe, ws.color.as_deref());
        row.stripe.set_visible(ws.color.is_some());
        let icon = ws.icon.as_deref().and_then(crate::model::icon_name);
        if row.icon.icon_name().as_deref() != icon {
            row.icon.set_icon_name(icon);
        }
        set_color_class(&row.icon, ws.color.as_deref());
        row.icon.set_visible(icon.is_some());
        let unread = i.notes.unread_for_workspace(ws.id);
        set_optional_label(&row.badge, &if unread > 0 { unread.to_string() } else { String::new() });
        let infos = session_infos(&i, ws);
        sync_sessions(app, row, &infos);
        let glyph = infos
            .iter()
            .map(|s| Glyph::of(s.agent.is_some(), s.state))
            .max_by_key(|g| g.rank())
            .unwrap_or(Glyph::None);
        row.glyph_state.set(glyph);
        glyph.apply(&row.glyph, glyph_frame());
        let shown = listed(&query, show, &ws.name, &infos, glyph, unread);
        if row.widget.is_visible() != shown {
            row.widget.set_visible(shown);
            visibility_changed = true;
        }
        let attention = i
            .notes
            .latest_non_agent_for_workspace(ws.id)
            .map(|n| {
                if n.body.is_empty() {
                    n.title.clone()
                } else {
                    format!("{}: {}", n.title, n.body)
                }
            })
            .unwrap_or_default();
        set_optional_label(&row.attention, attention.lines().next().unwrap_or(""));
        set_optional_label(&row.meta, &meta_line(&i, ws, key.as_deref()));
        row.widget.set_tooltip_text(Some(&format!(
            "{} — {} pane(s)\nClick to switch · Drag to reorder · Double-click to rename",
            ws.name,
            ws.panes().len()
        )));
        if i.state.active == Some(ws.id) {
            active_row = Some(row.widget.clone());
        }
    }
    // Cards hang under their project's header: a guide runs down from it
    // and ends with an elbow at the group's last listed card.
    let mut seen_groups = Vec::new();
    for &n in order.iter().rev() {
        let Some(row) = rows.get(&i.state.workspaces[n].id) else { continue };
        row.widget.add_css_class("ws-in-group");
        let last = row.widget.is_visible() && !seen_groups.contains(&&keys[n]);
        if last {
            seen_groups.push(&keys[n]);
            row.widget.add_css_class("ws-last-in-group");
        } else {
            row.widget.remove_css_class("ws-last-in-group");
        }
    }
    drop(rows);
    drop(i);
    if headers_changed || visibility_changed {
        list.invalidate_headers();
    }
    if let Some(r) = active_row {
        list.select_row(Some(&r));
    }
    app.suppress_select.set(false);
}

// ---- project groups ---------------------------------------------------------

/// A project group as its header shows it.
#[derive(Clone)]
struct GroupInfo {
    /// Repository root; `None` for workspaces outside any repository.
    key: Option<PathBuf>,
    name: String,
    count: usize,
}

impl GroupInfo {
    fn new(key: Option<PathBuf>, count: usize) -> Self {
        let name = match &key {
            Some(root) => root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string()),
            None => "Other".to_string(),
        };
        Self { key, name, count }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct ProjectLook {
    root: OsString,
    name: Option<String>,
    icon: Option<String>,
}

fn project_look_path() -> PathBuf {
    crate::paths::state_dir().join("sidebar-projects.json")
}

fn load_project_looks() -> Vec<ProjectLook> {
    match std::fs::read(project_look_path()) {
        Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|err| {
            eprintln!("oxishell: could not read sidebar project settings: {err}");
            Vec::new()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            eprintln!("oxishell: could not open sidebar project settings: {err}");
            Vec::new()
        }
    }
}

fn save_project_look(app: &AppRc, look: ProjectLook) -> std::io::Result<()> {
    let mut next = app.sidebar_section.project_looks.borrow().clone();
    next.retain(|current| current.root != look.root);
    if look.name.is_some() || look.icon.is_some() {
        next.push(look);
    }
    let data = serde_json::to_vec_pretty(&next).map_err(std::io::Error::other)?;
    let path = project_look_path();
    crate::paths::ensure_private_dir(&crate::paths::state_dir())?;
    crate::paths::write_atomic(&path, &data, 0o600)?;
    app.sidebar_section.project_looks.replace(next);
    app.sidebar_list.invalidate_headers();
    Ok(())
}

thread_local! {
    /// The group of each workspace, as of the last rebuild.
    static GROUPS: RefCell<HashMap<WorkspaceId, GroupInfo>> = RefCell::default();
    /// Folded groups.
    static COLLAPSED: RefCell<HashSet<Option<PathBuf>>> = RefCell::default();
    static LAST_ACTIVE: Cell<Option<WorkspaceId>> = const { Cell::new(None) };
    /// Groups in order, with their sizes, as of the last rebuild.
    static LAYOUT: RefCell<Vec<(Option<PathBuf>, usize)>> = RefCell::default();
    /// Repository root of each folder seen (`None`: not in a repository).
    static ROOTS: RefCell<HashMap<PathBuf, Option<PathBuf>>> = RefCell::default();
    /// The sidebar search (lower case) and filter.
    static VIEW: RefCell<(String, Show)> = RefCell::default();
}

/// "main · ~/shop" for the card: the focused pane's branch and folder.
fn meta_line(i: &super::Inner, ws: &crate::model::Workspace, project: Option<&Path>) -> String {
    let Some(p) = i.panes.get(&ws.focused()) else {
        return String::new();
    };
    let branch = p.git.as_ref().map(|g| g.branch.clone()).filter(|b| !b.is_empty());
    let folder = p.cwd.as_deref().and_then(|cwd| folder_in(cwd, project));
    match (branch, folder) {
        (Some(b), Some(f)) => format!("{b} · {f}"),
        (Some(b), None) => b,
        (None, Some(f)) => f,
        (None, None) => String::new(),
    }
}

/// The folder a card names: inside its project's repository, relative to it
/// (nothing at the root, which the group header already names); elsewhere
/// the whole path.
fn folder_in(cwd: &Path, project: Option<&Path>) -> Option<String> {
    match project.and_then(|root| cwd.strip_prefix(root).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => None,
        Some(rel) => Some(rel.display().to_string()),
        None => Some(crate::meta::display_path(cwd)),
    }
}

/// Whether a workspace stays listed under the search `q` and filter `show`.
fn listed(q: &str, show: Show, name: &str, infos: &[SessionInfo], glyph: Glyph, unread: usize) -> bool {
    let found = q.is_empty()
        || name.to_lowercase().contains(q)
        || infos
            .iter()
            .any(|s| s.summary.to_lowercase().contains(q) || s.agent.as_deref().is_some_and(|a| a.contains(q)));
    found
        && match show {
            Show::All => true,
            Show::Agents => infos.iter().any(|s| s.agent.is_some()),
            Show::Attention => unread > 0 || glyph == Glyph::Wait,
        }
}

fn group_of(id: WorkspaceId) -> Option<GroupInfo> {
    GROUPS.with(|g| g.borrow().get(&id).cloned())
}

fn is_collapsed(key: &Option<PathBuf>) -> bool {
    COLLAPSED.with(|c| c.borrow().contains(key))
}

/// The git repository `dir` is in: the nearest folder holding `.git` (a
/// folder, or a file in a linked worktree). Remembered per folder, so it
/// costs a few `stat` calls once.
fn repo_root(dir: &Path) -> Option<PathBuf> {
    if let Some(known) = ROOTS.with(|r| r.borrow().get(dir).cloned()) {
        return known;
    }
    let root = dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf);
    ROOTS.with(|r| {
        let mut r = r.borrow_mut();
        if r.len() > 512 {
            r.clear();
        }
        r.insert(dir.to_path_buf(), root.clone());
    });
    root
}

/// The repository of the workspace's starting directory, independent of `cd`.
fn project_of(ws: &crate::model::Workspace) -> Option<PathBuf> {
    repo_root(ws.project_dir.as_deref()?)
}

/// The project label anchors its workspace tree and folds it on click.
fn group_header(app: &AppRc, g: &GroupInfo) -> gtk4::Widget {
    let look = g.key.as_ref().and_then(|root| {
        app.sidebar_section
            .project_looks
            .borrow()
            .iter()
            .find(|look| look.root == root.as_os_str())
            .cloned()
    });
    let display_name = look.as_ref().and_then(|look| look.name.as_deref()).unwrap_or(&g.name);
    let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
    chevron.add_css_class("ws-group-chevron");
    let default_icon = if g.key.is_some() { "folder-symbolic" } else { "view-grid-symbolic" };
    let icon_name = look
        .as_ref()
        .and_then(|look| look.icon.as_deref())
        .and_then(crate::model::icon_name);
    let icon = gtk4::Image::from_icon_name(icon_name.unwrap_or(default_icon));
    icon.set_widget_name("ws-group-icon");
    icon.add_css_class("ws-icon");
    if g.key.is_some() {
        // A steady colour per project name.
        let colors = &crate::model::WORKSPACE_COLORS[..crate::model::WORKSPACE_COLORS.len() - 1];
        let hash = g.name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
        set_color_class(&icon, Some(colors[hash % colors.len()]));
    }
    let emblem = gtk4::Box::new(Orientation::Horizontal, 0);
    emblem.set_hexpand(false);
    emblem.set_halign(gtk4::Align::Center);
    emblem.set_valign(gtk4::Align::Center);
    emblem.add_css_class("ws-group-emblem");
    icon.set_hexpand(true);
    emblem.append(&icon);
    let name = gtk4::Label::builder()
        .label(display_name)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("ws-group-name");
    let count_text = if g.count == 1 {
        "1 workspace".to_string()
    } else {
        format!("{} workspaces", g.count)
    };
    let count = gtk4::Label::builder()
        .label(&count_text)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    count.add_css_class("ws-group-count");
    let labels = gtk4::Box::new(Orientation::Vertical, 1);
    labels.set_hexpand(true);
    labels.set_valign(gtk4::Align::Center);
    labels.append(&name);
    labels.append(&count);
    let content = gtk4::Box::new(Orientation::Horizontal, 8);
    content.append(&emblem);
    content.append(&labels);
    content.append(&chevron);
    let button = gtk4::Button::builder().child(&content).focus_on_click(false).hexpand(true).build();
    button.add_css_class("flat");
    button.add_css_class("ws-group");
    button.set_widget_name("ws-group");
    button.update_property(&[gtk4::accessible::Property::Label(&format!("{display_name}, {count_text}"))]);
    let header = gtk4::Box::new(Orientation::Horizontal, 2);
    header.add_css_class("ws-group-row");
    header.append(&button);
    // Another workspace in this repository.
    if let Some(root) = g.key.clone() {
        header.append(&project_menu(app, g, display_name));
        let add = gtk4::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(format!("New workspace in {display_name}"))
            .focus_on_click(false)
            .valign(gtk4::Align::Center)
            .build();
        add.set_widget_name("ws-group-add");
        add.add_css_class("flat");
        add.add_css_class("ws-group-add");
        add.update_property(&[gtk4::accessible::Property::Label(&format!("New workspace in {display_name}"))]);
        let w = app.weak();
        add.connect_clicked(move |_| {
            let (Some(a), root) = (w.upgrade(), root.clone()) else { return };
            // Deferred: the new workspace rebuilds the list this button is in.
            glib::idle_add_local_once(move || a.report(a.open_folder(&root).map(|_| ())));
        });
        header.append(&add);
    }
    if let Some(root) = &g.key {
        button.set_tooltip_text(Some(&crate::meta::display_path(root)));
    }
    let key = g.key.clone();
    let set_look = |b: &gtk4::Button, folded: bool| {
        if folded {
            b.add_css_class("collapsed");
        } else {
            b.remove_css_class("collapsed");
        }
        b.update_state(&[gtk4::accessible::State::Expanded(Some(!folded))]);
    };
    set_look(&button, is_collapsed(&key));
    let w = app.weak();
    button.connect_clicked(move |b| {
        let Some(a) = w.upgrade() else { return };
        let folded = COLLAPSED.with(|c| {
            let mut c = c.borrow_mut();
            if !c.remove(&key) {
                c.insert(key.clone());
                true
            } else {
                false
            }
        });
        set_look(b, folded);
        let members: Vec<WorkspaceId> = GROUPS.with(|g| g.borrow().iter().filter(|(_, info)| info.key == key).map(|(id, _)| *id).collect());
        for id in members {
            if let Some(row) = a.sidebar_rows.borrow().get(&id) {
                row.reveal.set_reveal_child(!folded);
            }
        }
    });
    header.upcast()
}

fn project_menu(app: &AppRc, group: &GroupInfo, name: &str) -> gtk4::MenuButton {
    let menu = gtk4::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("Project options")
        .valign(gtk4::Align::Center)
        .has_frame(false)
        .build();
    menu.set_widget_name("ws-project-menu");
    menu.add_css_class("ws-project-menu");
    menu.update_property(&[gtk4::accessible::Property::Label("Project options")]);
    let content = gtk4::Box::new(Orientation::Vertical, 2);
    let popover = gtk4::Popover::builder().child(&content).build();
    for (title, id) in [("Edit name and icon…", "ws-group-edit"), ("Close Project…", "ws-group-close")] {
        let action = gtk4::Button::with_label(title);
        action.set_widget_name(id);
        action.add_css_class("flat");
        if let Some(label) = action.child().and_downcast::<gtk4::Label>() {
            label.set_xalign(0.0);
        }
        if id == "ws-group-close" {
            action.add_css_class("ws-project-close");
        }
        let (w, pop) = (app.weak(), popover.downgrade());
        let group = group.clone();
        let name = name.to_string();
        action.connect_clicked(move |_| {
            let Some(a) = w.upgrade() else { return };
            if let Some(pop) = pop.upgrade() {
                pop.popdown();
            }
            let (group, name) = (group.clone(), name.clone());
            glib::idle_add_local_once(move || {
                if id == "ws-group-edit" {
                    edit_project(&a, &group);
                } else if let Some(root) = group.key {
                    confirm_close_project(&a, root, &name);
                }
            });
        });
        content.append(&action);
    }
    menu.set_popover(Some(&popover));
    menu
}

fn project_members(app: &AppRc, root: &Path) -> Vec<WorkspaceId> {
    let inner = app.inner.borrow();
    inner
        .state
        .workspaces
        .iter()
        .filter(|ws| project_of(ws).as_deref() == Some(root))
        .map(|ws| ws.id)
        .collect()
}

fn confirm_close_project(app: &AppRc, root: PathBuf, name: &str) {
    let workspaces = project_members(app, &root);
    let count = workspaces.len();
    if count == 0 {
        return;
    }
    let running: usize = workspaces.iter().map(|&wid| app.workspace_running(wid).len()).sum();
    let mut body = if count == 1 {
        "This closes the project's workspace and ends its terminal shells.".to_string()
    } else {
        format!("This closes all {count} workspaces in the project and ends their terminal shells.")
    };
    if running > 0 {
        body.push_str(&format!(
            "\n\n{running} pane{} still running a program, which will be terminated.",
            if running == 1 { " is" } else { "s are" }
        ));
    }
    let w = app.weak();
    super::dialogs::confirm(app, &format!("Close project “{name}”?"), &body, "Close Project", move || {
        if let Some(a) = w.upgrade() {
            // Skip workspaces that moved to another project and those added
            // while the confirmation was open.
            let confirmed: Vec<_> = project_members(&a, &root)
                .into_iter()
                .filter(|wid| workspaces.contains(wid))
                .collect();
            a.report(a.close_confirmed_workspaces(&confirmed));
        }
    });
}

fn edit_project(app: &AppRc, group: &GroupInfo) {
    let Some(root) = group.key.as_ref() else { return };
    let looks = app.sidebar_section.project_looks.borrow();
    let saved = looks.iter().find(|look| look.root == root.as_os_str());
    let entry = gtk4::Entry::builder()
        .text(saved.and_then(|look| look.name.as_deref()).unwrap_or(&group.name))
        .placeholder_text(&group.name)
        .activates_default(true)
        .build();
    entry.set_widget_name("ws-project-name");
    entry.update_property(&[gtk4::accessible::Property::Label("Project name")]);
    let keys = &crate::model::WORKSPACE_ICONS;
    let names: Vec<_> = std::iter::once("Default folder".to_string())
        .chain(keys.iter().map(|(name, _)| title_case(name)))
        .collect();
    let options: Vec<&str> = names.iter().map(String::as_str).collect();
    let icons = gtk4::DropDown::from_strings(&options);
    icons.set_widget_name("ws-project-icon-choice");
    icons.set_hexpand(true);
    icons.update_property(&[gtk4::accessible::Property::Label("Project icon")]);
    if let Some(icon) = saved.and_then(|look| look.icon.as_deref()) {
        if let Some(i) = keys.iter().position(|(key, _)| *key == icon) {
            icons.set_selected(i as u32 + 1);
        }
    }
    drop(looks);
    let icon_at = move |selected: u32| selected.checked_sub(1).and_then(|i| keys.get(i as usize)).map(|(_, name)| *name);
    let preview = gtk4::Image::from_icon_name(icon_at(icons.selected()).unwrap_or("folder-symbolic"));
    preview.set_pixel_size(20);
    let preview_weak = preview.downgrade();
    icons.connect_selected_notify(move |icons| {
        if let Some(preview) = preview_weak.upgrade() {
            preview.set_icon_name(Some(icon_at(icons.selected()).unwrap_or("folder-symbolic")));
        }
    });
    let icon_row = gtk4::Box::new(Orientation::Horizontal, 8);
    icon_row.append(&preview);
    icon_row.append(&icons);
    let fields = gtk4::Box::new(Orientation::Vertical, 8);
    fields.append(&entry);
    fields.append(&icon_row);
    let dialog = adw::AlertDialog::new(Some("Edit Project"), Some("Choose a sidebar name and icon for this repository."));
    dialog.set_extra_child(Some(&fields));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("save", "Save");
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    let root = root.as_os_str().to_owned();
    let original_name = group.name.clone();
    let w = app.weak();
    let input = entry.clone();
    dialog.connect_response(None, move |_, response| {
        if response != "save" {
            return;
        }
        let Some(a) = w.upgrade() else { return };
        let text = input.text();
        let name = text.trim();
        let icon = icons.selected().checked_sub(1).and_then(|i| keys.get(i as usize));
        let look = ProjectLook {
            root: root.clone(),
            name: (!name.is_empty() && name != original_name).then(|| name.to_string()),
            icon: icon.map(|(key, _)| key.to_string()),
        };
        if let Err(err) = save_project_look(&a, look) {
            a.toast(&format!("Could not save project settings: {err}"));
        }
    });
    dialog.present(Some(&app.window));
    entry.grab_focus();
    entry.select_region(0, -1);
}

/// Ask for a folder and open it as a new workspace. The picker starts next
/// to the current project (its parent folder), so sibling repositories are
/// one click away. The system picker: a portal on Linux, the native panel
/// on macOS.
pub(super) fn choose_folder(app: &AppRc) {
    choose_folder_for(app, None);
}

pub(super) fn choose_folder_in_tab(app: &AppRc, workspace: WorkspaceId) {
    choose_folder_for(app, Some(workspace));
}

fn choose_folder_for(app: &AppRc, workspace: Option<WorkspaceId>) {
    let start = {
        let i = app.inner.borrow();
        let cwd = workspace
            .or(i.state.active)
            .and_then(|wid| i.state.workspace(wid))
            .and_then(|ws| i.panes.get(&ws.focused()))
            .and_then(|p| p.cwd.clone());
        cwd.map(|cwd| {
            if workspace.is_some() {
                cwd
            } else {
                let project = repo_root(&cwd).unwrap_or(cwd);
                project.parent().map(Path::to_path_buf).unwrap_or(project)
            }
        })
    };
    let dialog = gtk4::FileDialog::builder()
        .title(if workspace.is_some() {
            "Open Folder in New Tab"
        } else {
            "Open Folder as Workspace"
        })
        .accept_label("Open")
        .modal(true)
        .build();
    if let Some(start) = start.filter(|d| d.is_dir()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(start)));
    }
    let w = app.weak();
    dialog.select_folder(Some(&app.window), gio::Cancellable::NONE, move |result| {
        let Some(a) = w.upgrade() else { return };
        match result {
            Ok(folder) => match folder.path() {
                Some(dir) => match workspace {
                    Some(wid) => a.report(a.open_folder_in_tab(wid, &dir).map(|_| ())),
                    None => a.report(a.open_folder(&dir).map(|_| ())),
                },
                None => a.toast("Only local folders can be opened"),
            },
            // Cancelled: nothing to do.
            Err(e) if e.matches(gtk4::DialogError::Dismissed) || e.matches(gtk4::DialogError::Cancelled) => {}
            Err(e) => a.toast(&format!("Couldn't open the folder picker: {e}")),
        }
    });
}

/// The "Workspaces" heading: a chevron that folds the whole list, the
/// unread count (opens the notifications) and a new-workspace button.
pub(super) struct Section {
    pub root: gtk4::Box,
    project_looks: RefCell<Vec<ProjectLook>>,
    bell: gtk4::Button,
    unread: gtk4::Label,
    /// "Search" above the heading: workspaces by name or agent title.
    pub search: gtk4::SearchEntry,
    /// Which workspaces to list: all, those with agents, those needing you.
    show: [gtk4::CheckButton; 3],
}

/// What the workspace filter keeps.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Show {
    #[default]
    All,
    Agents,
    Attention,
}

impl Section {
    /// `list` is what the chevron folds away.
    pub fn new(list: &impl IsA<gtk4::Widget>) -> (Self, gtk4::Revealer) {
        let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
        chevron.add_css_class("ws-group-chevron");
        let title = gtk4::Label::new(Some("Workspaces"));
        let content = gtk4::Box::new(Orientation::Horizontal, 6);
        content.append(&chevron);
        content.append(&title);
        let toggle = gtk4::Button::builder().child(&content).focus_on_click(false).hexpand(true).build();
        toggle.add_css_class("flat");
        toggle.add_css_class("ws-section-toggle");
        toggle.set_widget_name("ws-section-toggle");
        let bell_icon = gtk4::Image::from_icon_name("preferences-system-notifications-symbolic");
        let unread = gtk4::Label::new(None);
        unread.add_css_class("ws-section-count");
        unread.set_visible(false);
        let bell_box = gtk4::Box::new(Orientation::Horizontal, 2);
        bell_box.append(&bell_icon);
        bell_box.append(&unread);
        let bell = gtk4::Button::builder()
            .child(&bell_box)
            .action_name("app.notifications")
            .tooltip_text(crate::config::with_shortcut("Notifications", "notifications"))
            .focus_on_click(false)
            .build();
        bell.add_css_class("flat");
        bell.add_css_class("ws-section-button");
        let add = gtk4::Button::builder()
            .icon_name("list-add-symbolic")
            .action_name("app.new-workspace")
            .tooltip_text(crate::config::with_shortcut("New workspace", "new-workspace"))
            .focus_on_click(false)
            .build();
        add.add_css_class("flat");
        add.add_css_class("ws-section-button");
        add.set_tooltip_text(Some(&crate::config::with_shortcut(
            "New workspace in the current folder",
            "new-workspace",
        )));
        let open = gtk4::Button::builder()
            .icon_name("folder-new-symbolic")
            .action_name("app.open-folder")
            .tooltip_text(crate::config::with_shortcut("Open folder as workspace…", "open-folder"))
            .focus_on_click(false)
            .build();
        open.set_widget_name("ws-open-folder");
        open.add_css_class("flat");
        open.add_css_class("ws-section-button");
        // Filter: all workspaces, those with agents, those that need you.
        let show = ["All workspaces", "With agents", "Needs attention"].map(gtk4::CheckButton::with_label);
        for b in &show[1..] {
            b.set_group(Some(&show[0]));
        }
        show[0].set_active(true);
        let show_box = gtk4::Box::new(Orientation::Vertical, 2);
        show_box.add_css_class("ws-filter-menu");
        for b in &show {
            show_box.append(b);
        }
        let filter = gtk4::MenuButton::builder()
            .icon_name(super::icons::filter())
            .tooltip_text("Filter workspaces")
            .focus_on_click(false)
            .popover(&gtk4::Popover::builder().child(&show_box).has_arrow(false).build())
            .build();
        filter.set_widget_name("ws-filter");
        filter.add_css_class("flat");
        filter.add_css_class("ws-section-button");
        let root = gtk4::Box::new(Orientation::Horizontal, 2);
        root.add_css_class("ws-section");
        root.append(&toggle);
        root.append(&bell);
        root.append(&filter);
        root.append(&open);
        root.append(&add);
        let search = gtk4::SearchEntry::builder().placeholder_text("Search").build();
        search.set_widget_name("ws-search");
        search.add_css_class("ws-search");
        search.update_property(&[gtk4::accessible::Property::Label("Search workspaces")]);
        let reveal = gtk4::Revealer::builder().child(list).reveal_child(true).vexpand(true).build();
        super::motion::reveal(&reveal, gtk4::RevealerTransitionType::SlideDown);
        toggle.update_state(&[gtk4::accessible::State::Expanded(Some(true))]);
        let r = reveal.clone();
        toggle.connect_clicked(move |b| {
            let open = !r.reveals_child();
            r.set_reveal_child(open);
            if open {
                b.remove_css_class("collapsed");
            } else {
                b.add_css_class("collapsed");
            }
            b.update_state(&[gtk4::accessible::State::Expanded(Some(open))]);
        });
        let section = Self {
            project_looks: RefCell::new(load_project_looks()),
            root,
            bell,
            unread,
            search,
            show,
        };
        section.set_unread(0);
        (section, reveal)
    }

    fn set_unread(&self, n: usize) {
        let text = if n > 0 { n.to_string() } else { String::new() };
        if self.unread.text() != text {
            self.unread.set_label(&text);
        }
        self.unread.set_visible(n > 0);
        let tip = match n {
            0 => "Notifications".to_string(),
            1 => "Notifications, 1 unread".to_string(),
            n => format!("Notifications, {n} unread"),
        };
        self.bell.update_property(&[gtk4::accessible::Property::Label(&tip)]);
    }
}

/// Show `infos` (at most [`MAX_SESSION_LINES`]) as session lines, reusing
/// existing line widgets and only reordering when the order changed.
fn sync_sessions(app: &AppRc, row: &mut Row, infos: &[SessionInfo]) {
    let shown = &infos[..infos.len().min(MAX_SESSION_LINES)];
    row.session_lines.retain(|pane, line| {
        let keep = shown.iter().any(|s| s.pane == *pane);
        if !keep {
            row.sessions.remove(&line.button);
        }
        keep
    });
    for s in shown {
        let line = row.session_lines.entry(s.pane).or_insert_with(|| {
            let line = SessionLine::new(app, s.pane);
            super::motion::enter(&line.button, &row.widget);
            line
        });
        line.update(s);
        if s.tab_header.is_some() {
            line.button.add_css_class("ws-session-grouped");
        } else {
            line.button.remove_css_class("ws-session-grouped");
        }
    }
    let headed: Vec<(TabId, &str, bool)> = {
        let mut v: Vec<(TabId, &str, bool)> = Vec::new();
        for s in shown {
            if let Some(h) = &s.tab_header {
                match v.last_mut() {
                    Some(last) if last.0 == s.tab => last.2 |= s.active,
                    _ => v.push((s.tab, h, s.active)),
                }
            }
        }
        v
    };
    row.tab_headers.retain(|tab, button| {
        let keep = headed.iter().any(|h| h.0 == *tab);
        if !keep && button.parent().is_some() {
            row.sessions.remove(button);
        }
        keep
    });
    for (tab, title, active) in &headed {
        let button = row.tab_headers.entry(*tab).or_insert_with(|| new_tab_header(app, *tab));
        if let Some(label) = button.child().and_downcast::<gtk4::Label>() {
            if label.text() != *title {
                label.set_text(title);
            }
        }
        if button.tooltip_text().as_deref() != Some(*title) {
            button.set_tooltip_text(Some(title));
        }
        if *active {
            button.add_css_class("ws-tab-header-active");
        } else {
            button.remove_css_class("ws-tab-header-active");
        }
    }
    let mut current = Vec::new();
    let mut child = row.sessions.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        current.push(c);
    }
    let mut wanted: Vec<gtk4::Widget> = Vec::new();
    let mut last_tab = None;
    for s in shown {
        if s.tab_header.is_some() && last_tab != Some(s.tab) {
            wanted.push(row.tab_headers[&s.tab].clone().upcast());
        }
        last_tab = Some(s.tab);
        wanted.push(row.session_lines[&s.pane].button.clone().upcast());
    }
    if current != wanted {
        for c in &current {
            row.sessions.remove(c);
        }
        for w in &wanted {
            row.sessions.append(w);
        }
    }
    row.sessions_reveal.set_reveal_child(!shown.is_empty());
    let hidden = infos.len() - shown.len();
    set_optional_label(&row.more, &if hidden > 0 { format!("+{hidden} more") } else { String::new() });
}

fn attach_dnd(app: &AppRc, row: &gtk4::ListBoxRow, id: WorkspaceId) {
    let src = gtk4::DragSource::new();
    src.set_actions(gdk::DragAction::MOVE);
    src.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id.to_string().to_value())));
    row.add_controller(src);

    let drop = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    let w = app.weak();
    drop.connect_drop(move |_, value, _, _| {
        let (Some(a), Ok(s)) = (w.upgrade(), value.get::<String>()) else {
            return false;
        };
        let Ok(dragged) = s.parse::<WorkspaceId>() else { return false };
        let to = a.inner.borrow().state.workspaces.iter().position(|w| w.id == id);
        if let Some(to) = to {
            let w = a.weak();
            glib::idle_add_local_once(move || {
                if let Some(a) = w.upgrade() {
                    let _ = a.move_workspace(dragged, to);
                }
            });
            return true;
        }
        false
    });
    row.add_controller(drop);
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn attach_menu(app: &AppRc, row: &gtk4::ListBoxRow, id: WorkspaceId) {
    let menu = gio::Menu::new();
    let t = Some(id.to_variant());
    for (label, action) in [
        ("Rename…", "app.ws-rename"),
        ("Move Up", "app.ws-move-up"),
        ("Move Down", "app.ws-move-down"),
        ("Close Workspace", "app.ws-close"),
    ] {
        let it = gio::MenuItem::new(Some(label), None);
        it.set_action_and_target_value(Some(action), t.as_ref());
        menu.append_item(&it);
    }
    // Colour and Icon submenus: targets are "<id>:<value>", empty value = none.
    let choice = |label: &str, action: &str, value: &str| {
        let it = gio::MenuItem::new(Some(label), None);
        it.set_action_and_target_value(Some(action), Some(&format!("{id}:{value}").to_variant()));
        it
    };
    let colors = gio::Menu::new();
    colors.append_item(&choice("None", "app.ws-color", ""));
    for c in crate::model::WORKSPACE_COLORS {
        colors.append_item(&choice(&title_case(c), "app.ws-color", c));
    }
    let icons = gio::Menu::new();
    icons.append_item(&choice("None", "app.ws-icon", ""));
    for (key, icon) in crate::model::WORKSPACE_ICONS {
        let it = choice(&title_case(key), "app.ws-icon", key);
        it.set_icon(&gio::ThemedIcon::new(icon));
        icons.append_item(&it);
    }
    let look = gio::Menu::new();
    look.append_submenu(Some("Colour"), &colors);
    look.append_submenu(Some("Icon"), &icons);
    menu.insert_section(1, None, &look);
    let click = gtk4::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    let list = app.sidebar_list.clone();
    let row_w = row.clone();
    click.connect_pressed(move |_, _, x, y| {
        // Parent to the long-lived list (rows are rebuilt often) and drop on close.
        let pop = gtk4::PopoverMenu::from_model(Some(&menu));
        pop.set_parent(&list);
        pop.set_has_arrow(false);
        let (px, py) = row_w
            .compute_point(&list, &gtk4::graphene::Point::new(x as f32, y as f32))
            .map(|p| (p.x() as f64, p.y() as f64))
            .unwrap_or((x, y));
        pop.set_pointing_to(Some(&gdk::Rectangle::new(px as i32, py as i32, 1, 1)));
        pop.connect_closed(super::motion::unparent_closed_popover);
        pop.popup();
    });
    row.add_controller(click);
}

#[cfg(test)]
mod tests {
    #[test]
    fn cards_in_a_project_name_their_folder_relative_to_it() {
        let root = std::path::Path::new("/home/dev/shop");
        assert_eq!(super::folder_in(root, Some(root)), None, "the header names the root");
        assert_eq!(super::folder_in(&root.join("web/src"), Some(root)).as_deref(), Some("web/src"));
        assert!(super::folder_in(std::path::Path::new("/srv/notes"), None).is_some_and(|f| f.ends_with("notes")));
    }

    #[test]
    fn search_and_filter_keep_matching_workspaces() {
        use super::{listed, Show};
        let none: [super::SessionInfo; 0] = [];
        assert!(listed("", Show::All, "shop", &none, Glyph::None, 0));
        assert!(listed("sho", Show::All, "Shop", &none, Glyph::None, 0));
        assert!(!listed("api", Show::All, "shop", &none, Glyph::None, 0));
        assert!(!listed("", Show::Agents, "shop", &none, Glyph::None, 0));
        assert!(
            listed("", Show::Attention, "shop", &none, Glyph::Wait, 0),
            "an agent waiting for you"
        );
        assert!(listed("", Show::Attention, "shop", &none, Glyph::None, 2), "unread notifications");
        assert!(!listed("", Show::Attention, "shop", &none, Glyph::Run, 0));
    }

    use super::{repo_root, Glyph, GroupInfo};

    #[test]
    fn a_folder_belongs_to_the_nearest_repository_and_others_to_none() {
        let dir = std::env::temp_dir().join(format!("oxishell-groups-{}", std::process::id()));
        let deep = dir.join("shop/src/ui");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(dir.join("shop/.git")).unwrap();
        // A linked worktree has a `.git` file instead of a folder.
        std::fs::create_dir_all(dir.join("shop-wt")).unwrap();
        std::fs::write(dir.join("shop-wt/.git"), "gitdir: ../shop/.git/worktrees/wt\n").unwrap();
        std::fs::create_dir_all(dir.join("loose")).unwrap();
        assert_eq!(repo_root(&deep), Some(dir.join("shop")));
        assert_eq!(repo_root(&dir.join("shop-wt")), Some(dir.join("shop-wt")));
        assert_eq!(GroupInfo::new(repo_root(&deep), 2).name, "shop");
        if repo_root(&dir.join("loose")).is_none() {
            assert_eq!(GroupInfo::new(None, 1).name, "Other");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn needs_input_glyph_is_steady() {
        assert!((0..40).all(|f| Glyph::Wait.text(f) == "?"), "needs input does not blink");
        assert_ne!(Glyph::Run.text(0), Glyph::Run.text(1), "running still spins");
    }
}
