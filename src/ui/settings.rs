//! Settings: a full-window view that takes the place of the sidebar,
//! terminals and status bar (the window header stays). On the left: "Back
//! to app", a search field and the categories; on the right a breadcrumb
//! over the category's page. Every option lives on one of six short pages:
//!
//! | Page          | Groups                                                        |
//! |---------------|---------------------------------------------------------------|
//! | Appearance    | Theme (quick picks + "Browse all themes"), Window, Text and Cursor |
//! | Terminal      | Shell, Prompt, Typing Assistance                              |
//! | Editor        | Editor tabs: autosave, external editor                        |
//! | Shortcuts     | Workspaces, Panes, Typing and Search, View, App               |
//! | Notifications | Desktop Notifications, When to Notify, Updates, Agent Hooks   |
//! | Workflow      | Sessions, Docker Compose, Custom Commands, Control Socket     |
//! | Stats & usage | Status Bar, then each agent's limits and switch               |
//!
//! Changes apply (and are saved) immediately. Search finds any setting by
//! its name or description. Esc clears the search, then goes back to the
//! app; Ctrl+F (⌘F on macOS) focuses the search. Same on Linux and macOS.

use super::AppRc;
use crate::config::{Config, CustomCommand, DEFAULT_SHORTCUTS};
use gtk4::prelude::*;
use gtk4::{gdk, glib, pango, Orientation};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Applies an edit to the live config, validates, saves and re-applies it.
type Ap = Rc<dyn Fn(&dyn Fn(&mut Config))>;

pub const PAGE_APPEARANCE: &str = "appearance";
pub const PAGE_TERMINAL: &str = "terminal";
pub const PAGE_EDITOR: &str = "editor";
pub const PAGE_SCM: &str = "scm";
pub const PAGE_NOTIFICATIONS: &str = "notifications";
pub const PAGE_SHORTCUTS: &str = "shortcuts";
pub const PAGE_WORKFLOW: &str = "workflow";
pub const PAGE_USAGE: &str = "usage";

/// Shortcut sections, in display order. Actions not listed land in "Other".
pub const SHORTCUT_SECTIONS: &[(&str, &[&str])] = &[
    (
        "Workspaces",
        &[
            "new-workspace",
            "open-folder",
            "close-workspace",
            "rename-workspace",
            "next-workspace",
            "prev-workspace",
        ],
    ),
    (
        "Panes",
        &[
            "split-right",
            "split-down",
            "new-tab",
            "next-tab",
            "prev-tab",
            "close-pane",
            "focus-left",
            "focus-right",
            "focus-up",
            "focus-down",
            "compose-files",
        ],
    ),
    (
        "Typing and Search",
        &["newline", "newline-alt", "copy", "paste", "search", "command-history"],
    ),
    (
        "View",
        &[
            "toggle-sidebar",
            "explore-project",
            "source-control",
            "next-change",
            "prev-change",
            "go-to-definition",
            "go-back",
            "highlight-block",
            "dim-outside-block",
            "suggest",
            "zoom-in",
            "zoom-out",
            "zoom-reset",
        ],
    ),
    ("App", &["command-palette", "jump-unread", "notifications", "settings"]),
];

/// A category in the left column: (page, title, icon).
type NavItem = (&'static str, &'static str, &'static str);

/// The categories in the left column, under their headings.
const NAV: &[(&str, &[NavItem])] = &[
    ("Look & feel", &[(PAGE_APPEARANCE, "Appearance", "applications-graphics-symbolic")]),
    (
        "Terminal",
        &[
            (PAGE_TERMINAL, "Terminal", "utilities-terminal-symbolic"),
            (PAGE_EDITOR, "Editor", "document-edit-symbolic"),
            (PAGE_SCM, "Source Control", super::icons::BRANCH),
            (PAGE_SHORTCUTS, "Shortcuts", "preferences-desktop-keyboard-shortcuts-symbolic"),
        ],
    ),
    (
        "Agents",
        &[
            (PAGE_NOTIFICATIONS, "Notifications", "preferences-system-notifications-symbolic"),
            (PAGE_WORKFLOW, "Workflow", "system-run-symbolic"),
            (PAGE_USAGE, "Stats & usage", super::icons::ACTIVITY),
        ],
    ),
];

fn nav_title(page: &str) -> &'static str {
    NAV.iter()
        .flat_map(|(_, items)| items.iter())
        .find(|(id, _, _)| *id == page)
        .map_or("", |(_, title, _)| *title)
}

/// The Settings view while it is open.
pub(super) struct View {
    root: gtk4::Box,
    search: gtk4::SearchEntry,
    nav: gtk4::ListBox,
    nav_rows: Vec<(&'static str, gtk4::ListBoxRow)>,
    pages: gtk4::Stack,
    crumb: gtk4::Label,
    navigation: adw::NavigationView,
    /// Whether each row and group was visible before a search hid it.
    shown_before: RefCell<HashMap<gtk4::Widget, bool>>,
    /// Each page's groups in order, so a search can gather them on one
    /// results page and put them back where they were.
    layout: Vec<(&'static str, adw::PreferencesPage, Vec<adw::PreferencesGroup>)>,
    /// The search results: matching groups from every page, each titled
    /// "Page › Section".
    results: adw::PreferencesPage,
    /// Titles (and subtitles) as built, before a search marked the matches.
    titles: RefCell<HashMap<gtk4::Widget, (String, Option<String>)>>,
    /// The highlight behind the selected category; it slides between them.
    pill: Rc<NavPill>,
}

/// The selected category's highlight: drawn under the list and moved to the
/// selected row over [`super::motion::NORMAL_MS`] instead of jumping.
struct NavPill {
    area: gtk4::DrawingArea,
    /// Where it was drawn last and where it started the current move: (y, height).
    drawn: Cell<Option<(f64, f64)>>,
    from: Cell<Option<(f64, f64)>>,
    progress: Rc<Cell<f64>>,
    anim: RefCell<Option<adw::TimedAnimation>>,
}

impl NavPill {
    fn new(nav: &gtk4::ListBox) -> Rc<Self> {
        let area = gtk4::DrawingArea::new();
        area.add_css_class("settings-nav-pill");
        let pill = Rc::new(Self {
            area,
            drawn: Cell::new(None),
            from: Cell::new(None),
            progress: Rc::new(Cell::new(1.0)),
            anim: RefCell::new(None),
        });
        let weak = Rc::downgrade(&pill);
        let nav_weak = nav.downgrade();
        pill.area.set_draw_func(move |area, cr, w, _| {
            let (Some(pill), Some(nav)) = (weak.upgrade(), nav_weak.upgrade()) else {
                return;
            };
            // The selected row as it is laid out now, so a search that hides
            // rows above it moves the pill along.
            let Some(target) = nav
                .selected_row()
                .filter(|r| r.is_visible())
                .and_then(|r| r.compute_bounds(area))
                .map(|b| (b.y() as f64, b.height() as f64))
            else {
                pill.drawn.set(None);
                return;
            };
            let t = super::motion::ease_out_cubic(pill.progress.get());
            let (y, h) = match pill.from.get() {
                Some((fy, fh)) if t < 1.0 => (fy + (target.0 - fy) * t, fh + (target.1 - fh) * t),
                _ => target,
            };
            pill.drawn.set(Some((y, h)));
            let c = area.color();
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
            super::themes::rounded(cr, 0.0, y, w as f64, h, 6.0);
            let _ = cr.fill();
        });
        pill
    }

    /// Slide to the newly selected row from where it is drawn now.
    fn slide(&self) {
        if let Some(a) = self.anim.borrow_mut().take() {
            a.pause();
        }
        self.from.set(self.drawn.get());
        if self.drawn.get().is_none() || !self.area.is_mapped() {
            self.progress.set(1.0);
            self.area.queue_draw();
            return;
        }
        let (progress, area) = (self.progress.clone(), self.area.clone());
        let target = adw::CallbackAnimationTarget::new(move |v| {
            progress.set(v);
            area.queue_draw();
        });
        let a = adw::TimedAnimation::new(&self.area, 0.0, 1.0, super::motion::NORMAL_MS, target);
        a.set_easing(adw::Easing::Linear);
        a.play();
        self.anim.replace(Some(a));
    }
}

/// Open Settings, optionally on a given page (one of the `PAGE_*` names).
/// Built fresh each time, from the current configuration.
pub fn show(app: &AppRc, page: Option<&str>) {
    let page = page.unwrap_or(PAGE_APPEARANCE);
    if let Some(view) = app.settings_view.borrow().as_ref() {
        view.select(page);
        return;
    }
    let cfg = app.inner.borrow().config.clone();
    let ap = applier(app);
    let navigation = adw::NavigationView::new();
    let push: Rc<dyn Fn(&adw::NavigationPage)> = {
        let n = navigation.downgrade();
        Rc::new(move |p| {
            if let Some(n) = n.upgrade() {
                n.push(p);
            }
        })
    };
    let pages = gtk4::Stack::new();
    pages.set_widget_name("settings-pages");
    super::motion::crossfade(&pages);
    pages.set_hhomogeneous(false);
    pages.set_vhomogeneous(false);
    pages.set_vexpand(true);
    for p in [
        appearance_page(app, push, &cfg, &ap),
        terminal_page(app, &cfg, &ap),
        editor_page(app, &cfg, &ap),
        scm_page(&cfg, &ap),
        shortcuts_page(app, &cfg, &ap),
        notifications_page(app, &cfg, &ap),
        workflow_page(&cfg, &ap),
        usage_page(app, &cfg, &ap),
    ] {
        let name = p.name().map(|n| n.to_string()).unwrap_or_default();
        pages.add_named(&p, Some(&name));
    }
    let empty = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No settings match")
        .build();
    empty.add_css_class("compact");
    pages.add_named(&empty, Some("no-results"));

    let view = Rc::new(View::new(app, pages, navigation));
    connect(app, &view);
    view.select(page);
    // A view closed a moment ago may still be fading out under that name.
    if let Some(old) = app.body.child_by_name("settings") {
        app.body.remove(&old);
    }
    app.body.add_named(&view.root, Some("settings"));
    app.body.set_visible_child_name("settings");
    app.settings_view.replace(Some(view.clone()));
    // On screen once the crossfade has started: focus the search.
    let search = view.search.clone();
    glib::idle_add_local_once(move || {
        search.grab_focus();
    });
}

/// Whether Settings is open.
pub fn is_open(app: &AppRc) -> bool {
    app.settings_view.borrow().is_some()
}

/// Back to the app: the terminals fade back in and get the focus again.
pub fn close(app: &AppRc) {
    let Some(view) = app.settings_view.borrow_mut().take() else {
        return;
    };
    app.body.set_visible_child_name("app");
    // Drop the view once it has faded out.
    let body = app.body.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(super::motion::NORMAL_MS as u64 + 40), move || {
        if let Some(body) = body.upgrade() {
            if view.root.parent().is_some() {
                body.remove(&view.root);
            }
        }
    });
    if let Some(wid) = app.inner.borrow().state.active {
        let app = app.clone();
        glib::idle_add_local_once(move || app.select_workspace(wid));
    }
}

/// Keys while Settings is open: Esc clears the search, leaves a subpage or
/// goes back; Ctrl+F (⌘F) focuses the search. True if the key was used.
pub fn handle_key(app: &AppRc, key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let view = app.settings_view.borrow().clone();
    let Some(view) = view else { return false };
    if key == gdk::Key::Escape && mods.is_empty() {
        if !view.search.text().is_empty() {
            view.search.set_text("");
        } else if view.navigation.navigation_stack().n_items() > 1 {
            view.navigation.pop();
        } else {
            close(app);
        }
        return true;
    }
    if mods == super::primary_mask() && key.to_lower() == gdk::Key::f {
        view.search.grab_focus();
        return true;
    }
    false
}

impl View {
    fn new(app: &AppRc, pages: gtk4::Stack, navigation: adw::NavigationView) -> Self {
        // Left column.
        let back_content = gtk4::Box::new(Orientation::Horizontal, 8);
        back_content.append(&gtk4::Image::from_icon_name("go-previous-symbolic"));
        back_content.append(&gtk4::Label::new(Some("Back to app")));
        let back = gtk4::Button::builder().child(&back_content).focus_on_click(false).build();
        back.add_css_class("flat");
        back.add_css_class("settings-back");
        back.set_widget_name("settings-back");
        back.set_tooltip_text(Some("Back to app (Esc)"));
        {
            let w = app.weak();
            back.connect_clicked(move |_| {
                if let Some(a) = w.upgrade() {
                    close(&a);
                }
            });
        }
        let search = gtk4::SearchEntry::builder()
            .placeholder_text(format!(
                "Search settings ({})",
                crate::config::accel_label(if cfg!(target_os = "macos") { "<Meta>f" } else { "<Ctrl>f" })
            ))
            .build();
        search.add_css_class("settings-search");
        search.set_widget_name("settings-search");
        search.update_property(&[gtk4::accessible::Property::Label("Search settings")]);
        let nav = gtk4::ListBox::new();
        nav.add_css_class("settings-nav");
        nav.set_selection_mode(gtk4::SelectionMode::Single);
        let mut nav_rows = Vec::new();
        let mut headings: HashMap<&'static str, &'static str> = HashMap::new();
        for (heading, items) in NAV {
            for (id, title, icon) in *items {
                let content = gtk4::Box::new(Orientation::Horizontal, 9);
                content.append(&gtk4::Image::from_icon_name(super::icons::resolve(icon)));
                let label = gtk4::Label::builder().label(*title).xalign(0.0).hexpand(true).build();
                content.append(&label);
                if *id == PAGE_USAGE {
                    let badge = gtk4::Label::new(Some("NEW"));
                    badge.add_css_class("settings-nav-badge");
                    badge.set_valign(gtk4::Align::Center);
                    content.append(&badge);
                }
                let row = gtk4::ListBoxRow::builder().child(&content).build();
                row.set_widget_name(&format!("settings-nav-{id}"));
                row.update_property(&[gtk4::accessible::Property::Label(title)]);
                nav.append(&row);
                headings.insert(id, heading);
                nav_rows.push((*id, row));
            }
        }
        {
            let ids: Vec<(gtk4::ListBoxRow, &'static str)> = nav_rows.iter().map(|(id, r)| (r.clone(), *id)).collect();
            let heading_of = move |row: &gtk4::ListBoxRow| ids.iter().find(|(r, _)| r == row).and_then(|(_, id)| headings.get(id).copied());
            nav.set_header_func(move |row, before| {
                let this = heading_of(row);
                // The first visible row of each heading carries it.
                let prev = before.and_then(&heading_of);
                if this.is_some() && this != prev {
                    let l = gtk4::Label::builder()
                        .label(this.unwrap_or_default().to_uppercase())
                        .xalign(0.0)
                        .build();
                    l.add_css_class("settings-nav-heading");
                    row.set_header(Some(&l));
                } else {
                    row.set_header(None::<&gtk4::Widget>);
                }
            });
        }
        let pill = NavPill::new(&nav);
        let nav_box = gtk4::Overlay::new();
        nav_box.set_child(Some(&pill.area));
        nav_box.add_overlay(&nav);
        nav_box.set_measure_overlay(&nav, true);
        let nav_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&nav_box)
            .build();
        let side = gtk4::Box::new(Orientation::Vertical, 0);
        side.add_css_class("settings-side");
        side.set_size_request(220, -1);
        side.append(&back);
        side.append(&search);
        side.append(&nav_scroll);

        // Right side: breadcrumb over the page.
        let crumb_root = gtk4::Label::new(Some("Settings"));
        crumb_root.add_css_class("settings-crumb-root");
        let crumb_sep = gtk4::Label::new(Some("/"));
        crumb_sep.add_css_class("settings-crumb-root");
        let crumb = gtk4::Label::new(None);
        crumb.add_css_class("settings-crumb");
        let crumbs = gtk4::Box::new(Orientation::Horizontal, 8);
        crumbs.add_css_class("settings-crumbs");
        crumbs.append(&crumb_root);
        crumbs.append(&crumb_sep);
        crumbs.append(&crumb);
        let content = gtk4::Box::new(Orientation::Vertical, 0);
        content.append(&crumbs);
        content.append(&pages);
        let root_page = adw::NavigationPage::builder().title("Settings").child(&content).build();
        navigation.add(&root_page);
        navigation.set_hexpand(true);

        let root = gtk4::Box::new(Orientation::Horizontal, 0);
        root.add_css_class("settings-view");
        root.set_widget_name("settings-view");
        root.append(&side);
        root.append(&gtk4::Separator::new(Orientation::Vertical));
        root.append(&navigation);

        // Each page's own groups, in order (not ones nested in a group).
        let layout = nav_rows
            .iter()
            .filter_map(|(id, _)| {
                let page = pages.child_by_name(id)?.downcast::<adw::PreferencesPage>().ok()?;
                let groups = descendants(page.upcast_ref())
                    .into_iter()
                    .filter_map(|w| w.downcast::<adw::PreferencesGroup>().ok())
                    .filter(|g| g.parent().and_then(|p| p.ancestor(adw::PreferencesGroup::static_type())).is_none())
                    .collect();
                Some((*id, page, groups))
            })
            .collect();
        let results = page("search", "Search", "system-search-symbolic");
        pages.add_named(&results, Some("search"));
        let view = Self {
            root,
            search,
            nav,
            nav_rows,
            pages,
            crumb,
            navigation,
            shown_before: RefCell::new(HashMap::new()),
            layout,
            results,
            titles: RefCell::new(HashMap::new()),
            pill,
        };
        view.remember_visibility();
        view
    }

    /// Show page `name` and mark it in the left column.
    fn select(&self, name: &str) {
        if self.pages.child_by_name(name).is_none() {
            return;
        }
        self.pages.set_visible_child_name(name);
        self.crumb.set_label(nav_title(name));
        if let Some((_, row)) = self.nav_rows.iter().find(|(id, _)| *id == name) {
            if self.nav.selected_row().as_ref() != Some(row) {
                self.nav.select_row(Some(row));
                self.pill.slide();
            }
        }
        while self.navigation.navigation_stack().n_items() > 1 {
            self.navigation.pop();
        }
    }

    /// Every searchable widget of the pages: (page, group, rows).
    fn groups(&self) -> Vec<(String, adw::PreferencesGroup, Vec<gtk4::Widget>)> {
        let mut out = Vec::new();
        for (id, _) in &self.nav_rows {
            let Some(page) = self.pages.child_by_name(id) else { continue };
            for g in descendants(&page)
                .into_iter()
                .filter_map(|w| w.downcast::<adw::PreferencesGroup>().ok())
            {
                let rows = descendants(g.upcast_ref())
                    .into_iter()
                    .filter(|w| w.is::<adw::PreferencesRow>())
                    .collect();
                out.push((id.to_string(), g, rows));
            }
        }
        out
    }

    fn remember_visibility(&self) {
        let mut seen = self.shown_before.borrow_mut();
        for (_, g, rows) in self.groups() {
            seen.insert(g.clone().upcast(), g.is_visible());
            for r in rows {
                seen.insert(r.clone(), r.is_visible());
            }
        }
    }

    /// Show only the rows (and groups) matching `query`, the categories that
    /// have any, and a "No settings match" page when nothing does.
    fn filter(&self, query: &str) {
        let q = query.trim().to_lowercase();
        self.put_groups_back();
        let before = self.shown_before.borrow();
        let was = |w: &gtk4::Widget| before.get(w).copied().unwrap_or(true);
        let mut hits: HashMap<String, usize> = HashMap::new();
        for (page, g, rows) in self.groups() {
            let gw: gtk4::Widget = g.clone().upcast();
            if q.is_empty() {
                gw.set_visible(was(&gw));
                for r in &rows {
                    r.set_visible(was(r));
                }
                continue;
            }
            let group_hit = matches(&q, &[&g.title(), &g.description().unwrap_or_default(), nav_title(&page)]);
            let mut n = 0;
            for r in &rows {
                let on = was(r) && (group_hit || row_matches(&q, r));
                r.set_visible(on);
                n += usize::from(on);
            }
            // A group without rows (the theme cards) counts as one hit.
            let shown = was(&gw) && (n > 0 || (group_hit && rows.is_empty()));
            gw.set_visible(shown);
            *hits.entry(page).or_default() += if shown { n.max(1) } else { 0 };
        }
        drop(before);
        if q.is_empty() {
            for (_, row) in &self.nav_rows {
                row.set_visible(true);
            }
            let current = self.nav.selected_row();
            let id = self
                .nav_rows
                .iter()
                .find(|(_, r)| Some(r) == current.as_ref())
                .map_or(PAGE_APPEARANCE, |(id, _)| *id);
            self.select(id);
            self.nav.invalidate_headers();
            return;
        }
        for (id, row) in &self.nav_rows {
            row.set_visible(hits.get(*id).copied().unwrap_or(0) > 0);
        }
        self.nav.invalidate_headers();
        // One list of results across pages, as in the reference; the nav
        // keeps only the categories with a match and no selection.
        self.nav.unselect_all();
        self.pill.slide();
        self.crumb.set_label("Search");
        while self.navigation.navigation_stack().n_items() > 1 {
            self.navigation.pop();
        }
        if hits.values().all(|n| *n == 0) {
            self.pages.set_visible_child_name("no-results");
            return;
        }
        self.gather_results(&q);
        self.pages.set_visible_child_name("search");
    }

    /// Move every group with a visible match onto the results page, titled
    /// "Page › Section", with the matching words marked.
    fn gather_results(&self, q: &str) {
        let mut titles = self.titles.borrow_mut();
        for (id, page, groups) in &self.layout {
            for g in groups.iter().filter(|g| g.is_visible()) {
                let gw: gtk4::Widget = g.clone().upcast();
                titles.entry(gw).or_insert_with(|| (g.title().to_string(), None));
                let section = g.title();
                g.set_title(&if section.is_empty() {
                    nav_title(id).to_string()
                } else {
                    format!("{} › {section}", nav_title(id))
                });
                page.remove(g);
                self.results.add(g);
                for r in descendants(g.upcast_ref()).into_iter().filter(|w| w.is_visible()) {
                    let Some(row) = r.downcast_ref::<adw::PreferencesRow>() else {
                        continue;
                    };
                    let subtitle = r.downcast_ref::<adw::ActionRow>().and_then(|a| a.subtitle()).map(|s| s.to_string());
                    titles
                        .entry(r.clone())
                        .or_insert_with(|| (row.title().to_string(), subtitle.clone()));
                    if row.uses_markup() {
                        row.set_title(&mark_match(&row.title(), q));
                        if let (Some(a), Some(sub)) = (r.downcast_ref::<adw::ActionRow>(), subtitle) {
                            a.set_subtitle(&mark_match(&sub, q));
                        }
                    }
                }
            }
        }
    }

    /// Undo [`gather_results`]: every group back on its page in its place,
    /// with its own title and unmarked rows.
    fn put_groups_back(&self) {
        let titles = std::mem::take(&mut *self.titles.borrow_mut());
        if titles.is_empty() {
            return;
        }
        for (w, (title, subtitle)) in &titles {
            if let Some(g) = w.downcast_ref::<adw::PreferencesGroup>() {
                g.set_title(title);
            } else if let Some(row) = w.downcast_ref::<adw::PreferencesRow>() {
                row.set_title(title);
                if let (Some(a), Some(sub)) = (w.downcast_ref::<adw::ActionRow>(), subtitle) {
                    a.set_subtitle(sub);
                }
            }
        }
        for (_, page, groups) in &self.layout {
            for g in groups {
                let parent = g.ancestor(adw::PreferencesPage::static_type());
                if parent.as_ref() == Some(self.results.upcast_ref()) {
                    self.results.remove(g);
                } else if parent.is_some() {
                    page.remove(g);
                }
            }
            for g in groups {
                page.add(g);
            }
        }
    }
}

/// `text` (Pango markup) with the first match of `q` (lower case) marked.
/// Matches inside a tag or an entity are left alone.
fn mark_match(text: &str, q: &str) -> String {
    let Ok((_, plain, _)) = gtk4::pango::parse_markup(text, '\0') else {
        return text.to_string();
    };
    let plain = plain.to_string();
    let Some(at) = plain
        .to_lowercase()
        .find(q)
        .filter(|_| !q.is_empty() && plain.len() == plain.to_lowercase().len())
    else {
        return text.to_string();
    };
    // Rebuild from the plain text: the rows' titles carry no other markup.
    if glib::markup_escape_text(&plain).as_str() != text {
        return text.to_string();
    }
    let (a, rest) = plain.split_at(at);
    let (m, b) = rest.split_at(q.len());
    format!(
        "{}<span background=\"#4c8dff\" bgalpha=\"30%\">{}</span>{}",
        glib::markup_escape_text(a),
        glib::markup_escape_text(m),
        glib::markup_escape_text(b)
    )
}

fn matches(q: &str, texts: &[&str]) -> bool {
    texts.iter().any(|t| t.to_lowercase().contains(q))
}

fn row_matches(q: &str, row: &gtk4::Widget) -> bool {
    let title = row.downcast_ref::<adw::PreferencesRow>().map(|r| r.title()).unwrap_or_default();
    let subtitle = row.downcast_ref::<adw::ActionRow>().and_then(|r| r.subtitle()).unwrap_or_default();
    matches(q, &[&title, &subtitle, &row.tooltip_text().unwrap_or_default()])
}

/// `root` and every widget below it.
fn descendants(root: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(w) = stack.pop() {
        let mut c = w.last_child();
        while let Some(x) = c {
            c = x.prev_sibling();
            stack.push(x);
        }
        out.push(w);
    }
    out
}

/// Wire the left column once the view exists (it needs the view itself).
fn connect(app: &AppRc, view: &Rc<View>) {
    let weak = Rc::downgrade(view);
    view.nav.connect_row_activated(move |_, row| {
        if let Some(v) = weak.upgrade() {
            if let Some((id, _)) = v.nav_rows.iter().find(|(_, r)| r == row) {
                // A category chosen during a search ends the search.
                if !v.search.text().is_empty() {
                    v.search.set_text("");
                }
                v.select(id);
            }
        }
    });
    let weak = Rc::downgrade(view);
    view.nav.connect_row_selected(move |_, row| {
        let (Some(v), Some(row)) = (weak.upgrade(), row) else { return };
        if let Some((id, _)) = v.nav_rows.iter().find(|(_, r)| r == row) {
            if !v.search.text().is_empty() {
                v.search.set_text("");
            }
            if v.pages.visible_child_name().as_deref() != Some(*id) {
                v.select(id);
            }
        }
    });
    let weak = Rc::downgrade(view);
    view.search.connect_search_changed(move |s| {
        if let Some(v) = weak.upgrade() {
            v.filter(&s.text());
        }
    });
    // Enter in the search opens the first match.
    let weak = Rc::downgrade(view);
    view.search.connect_activate(move |_| {
        if let Some(v) = weak.upgrade() {
            if let Some(page) = v.pages.visible_child() {
                page.child_focus(gtk4::DirectionType::TabForward);
            }
        }
    });
    let _ = app;
}

fn applier(app: &AppRc) -> Ap {
    let w = app.weak();
    Rc::new(move |f: &dyn Fn(&mut Config)| {
        let Some(a) = w.upgrade() else { return };
        let mut c = a.inner.borrow().config.clone();
        f(&mut c);
        if c == a.inner.borrow().config {
            return;
        }
        if let Err(e) = c.validate() {
            a.toast(&e);
            return;
        }
        let sidebar_changed = c.appearance.sidebar_visible != a.inner.borrow().config.appearance.sidebar_visible;
        a.inner.borrow_mut().config = c.clone();
        a.save_config();
        a.apply_config();
        if sidebar_changed {
            a.set_sidebar_visible(c.appearance.sidebar_visible);
        }
        a.refresh();
        for (k, acts) in c.shortcut_conflicts() {
            a.toast(&format!("Shortcut {k} is used by: {}", acts.join(", ")));
        }
    })
}

// ---- row helpers -------------------------------------------------------------

fn page(name: &str, title: &str, icon: &'static str) -> adw::PreferencesPage {
    let icon = super::icons::resolve(icon);
    adw::PreferencesPage::builder().name(name).title(title).icon_name(icon).build()
}

fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        g.set_description(Some(description));
    }
    page.add(&g);
    g
}

fn switch(g: &adw::PreferencesGroup, ap: &Ap, title: &str, subtitle: &str, active: bool, set: fn(&mut Config, bool)) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(title).active(active).build();
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    g.add(&r);
    let ap = ap.clone();
    r.connect_active_notify(move |r| {
        let v = r.is_active();
        ap(&move |c| set(c, v));
    });
    r
}

#[allow(clippy::too_many_arguments)]
fn spin(
    g: &adw::PreferencesGroup,
    ap: &Ap,
    title: &str,
    subtitle: &str,
    (min, max, step): (f64, f64, f64),
    value: f64,
    set: fn(&mut Config, f64),
) -> adw::SpinRow {
    let r = adw::SpinRow::with_range(min, max, step);
    r.set_title(title);
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    r.set_value(value);
    g.add(&r);
    let ap = ap.clone();
    r.connect_value_notify(move |r| {
        let v = r.value();
        ap(&move |c| set(c, v));
    });
    r
}

#[allow(clippy::too_many_arguments)]
fn combo(
    g: &adw::PreferencesGroup,
    ap: &Ap,
    title: &str,
    subtitle: &str,
    labels: &[&str],
    values: &'static [&'static str],
    current: &str,
    set: fn(&mut Config, &str),
) -> adw::ComboRow {
    let r = adw::ComboRow::builder().title(title).model(&gtk4::StringList::new(labels)).build();
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    r.set_selected(values.iter().position(|v| *v == current).unwrap_or(0) as u32);
    g.add(&r);
    let ap = ap.clone();
    r.connect_selected_notify(move |r| {
        let v = values[(r.selected() as usize).min(values.len() - 1)];
        ap(&move |c| set(c, v));
    });
    r
}

// ---- pages -------------------------------------------------------------------

fn appearance_page(app: &AppRc, push: Rc<dyn Fn(&adw::NavigationPage)>, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_APPEARANCE, "Appearance", "applications-graphics-symbolic");
    p.set_description("Theme, window and text.");

    // Built detached, then placed under "Browse all themes".
    let style_group = adw::PreferencesGroup::new();
    let style = combo(
        &style_group,
        ap,
        "Light or dark",
        "For the Default theme; other themes set their own",
        &["Follow system", "Light", "Dark"],
        &["system", "light", "dark"],
        &cfg.appearance.mode,
        |c, v| c.appearance.mode = v.to_string(),
    );
    style_group.remove(&style);
    let (picks, more) = super::themes::settings_groups(app, push, &[style.upcast_ref()]);
    p.add(&picks);
    p.add(&more);

    let win = group(&p, "Window", "");
    // Transparency needs a compositor (always present on Wayland).
    let composited = gtk4::gdk::Display::default().is_some_and(|d| d.is_composited() && d.is_rgba());
    let opacity = spin(
        &win,
        ap,
        "Background opacity (%)",
        if composited {
            "Lower it to see windows behind the terminal; text stays solid. Not for themes with a background image"
        } else {
            "Needs a compositing window manager, which this session does not have"
        },
        (50.0, 100.0, 5.0),
        f64::from(cfg.appearance.opacity),
        |c, v| c.appearance.opacity = v.round().clamp(50.0, 100.0) as u8,
    );
    opacity.set_sensitive(composited);
    switch(
        &win,
        ap,
        "Show sidebar",
        "Workspaces, git branch, ports and agent status",
        cfg.appearance.sidebar_visible,
        |c, v| c.appearance.sidebar_visible = v,
    );
    switch(
        &win,
        ap,
        "Context chips",
        "Python environment, folder and git branch above each terminal",
        cfg.appearance.chips,
        |c, v| c.appearance.chips = v,
    );
    switch(
        &win,
        ap,
        "Workspace watermark",
        "Faint workspace name in the middle, behind the terminals",
        cfg.appearance.watermark,
        |c, v| c.appearance.watermark = v,
    );
    switch(
        &win,
        ap,
        "Auto-hide header buttons",
        "Show them when the pointer reaches the header. Minimize, maximize and close always show",
        cfg.appearance.autohide_buttons,
        |c, v| c.appearance.autohide_buttons = v,
    );

    let text = group(&p, "Text and Cursor", "");
    let font_btn = gtk4::FontDialogButton::new(Some(gtk4::FontDialog::builder().title("Terminal font").build()));
    font_btn.set_font_desc(&pango::FontDescription::from_string(&cfg.appearance.font));
    font_btn.set_valign(gtk4::Align::Center);
    font_btn.set_use_font(true);
    let font = adw::ActionRow::builder()
        .title("Font")
        .subtitle(format!(
            "{} and {} zoom without changing it",
            crate::config::accel_label(crate::config::default_shortcut("zoom-in")),
            crate::config::accel_label(crate::config::default_shortcut("zoom-out"))
        ))
        .build();
    font.add_suffix(&font_btn);
    font.set_activatable_widget(Some(&font_btn));
    text.add(&font);
    {
        let ap = ap.clone();
        font_btn.connect_font_desc_notify(move |b| {
            if let Some(fd) = b.font_desc() {
                let s = fd.to_string();
                ap(&move |c| c.appearance.font = s.clone());
            }
        });
    }
    switch(
        &text,
        ap,
        "Vivid output colours",
        "Turn pastel, near-white theme colours into vivid ones so git, ls, grep and compiler output stands out",
        cfg.terminal.vivid_colors,
        |c, v| c.terminal.vivid_colors = v,
    );
    combo(
        &text,
        ap,
        "Cursor shape",
        "",
        &["█  Block", "▏  Vertical line", "▁  Horizontal line"],
        &["block", "ibeam", "underline"],
        &cfg.terminal.cursor_shape,
        |c, v| c.terminal.cursor_shape = v.to_string(),
    );
    switch(&text, ap, "Blinking cursor", "", cfg.terminal.cursor_blink, |c, v| {
        c.terminal.cursor_blink = v
    });
    spin(
        &text,
        ap,
        "Line spacing",
        "Space between lines of text, as a multiple of the font's line height",
        (1.0, 2.0, 0.05),
        cfg.terminal.line_height,
        |c, v| c.terminal.line_height = (v * 100.0).round() / 100.0,
    )
    .set_digits(2);
    spin(
        &text,
        ap,
        "Padding",
        "Space between the pane edge and the text, in pixels",
        (0.0, 32.0, 1.0),
        f64::from(cfg.terminal.padding),
        |c, v| c.terminal.padding = v as i32,
    );
    p
}

fn terminal_page(app: &AppRc, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_TERMINAL, "Terminal", "utilities-terminal-symbolic");
    p.set_description("Shell, prompt and typing help.");

    let shell = group(
        &p,
        "Shell",
        "Leave the program empty to use your login shell ($SHELL). Applies to new terminals.",
    );
    let prog = adw::EntryRow::builder()
        .title("Shell program")
        .text(&cfg.terminal.shell)
        .show_apply_button(true)
        .build();
    shell.add(&prog);
    {
        let ap = ap.clone();
        let w = app.weak();
        prog.connect_apply(move |r| {
            let text = r.text().trim().to_string();
            if !text.is_empty() && glib::find_program_in_path(&text).is_none() {
                if let Some(a) = w.upgrade() {
                    a.toast(&format!("Shell {text:?} was not found"));
                }
                return;
            }
            ap(&move |c| c.terminal.shell = text.clone());
        });
    }
    spin(
        &shell,
        ap,
        "Scrollback lines",
        "Output kept per terminal; 0 keeps none",
        (0.0, 1_000_000.0, 1000.0),
        cfg.terminal.scrollback_lines as f64,
        |c, v| c.terminal.scrollback_lines = v as i64,
    );
    switch(
        &shell,
        ap,
        "Confirm before closing running programs",
        "Ask before closing a pane or workspace where something is still running",
        cfg.terminal.confirm_close_running,
        |c, v| c.terminal.confirm_close_running = v,
    );

    let prompt = group(&p, "Prompt", "Changes apply to new terminals.");
    let compact = switch(
        &prompt,
        ap,
        "Compact prompt",
        "Show just ❯ (red after a failed command); folder and branch are in the chips",
        cfg.terminal.compact_prompt,
        |c, v| c.terminal.compact_prompt = v,
    );
    let highlight = switch(
        &prompt,
        ap,
        "Highlight typed commands",
        "Commands you type are bold cyan so they stand apart from output (needs the compact prompt)",
        cfg.terminal.highlight_commands,
        |c, v| c.terminal.highlight_commands = v,
    );
    compact.bind_property("active", &highlight, "sensitive").sync_create().build();
    switch(
        &prompt,
        ap,
        "Command blocks",
        "A line and a header above every command: folder, branch, exit status and duration",
        cfg.terminal.command_blocks,
        |c, v| c.terminal.command_blocks = v,
    );

    let typing = group(&p, "Typing Assistance", "");
    switch(
        &typing,
        ap,
        "Command suggestions",
        "Show the newest matching command from your history as you type; press → to accept",
        cfg.terminal.suggestions,
        |c, v| c.terminal.suggestions = v,
    );
    switch(
        &typing,
        ap,
        "History panel on ↑",
        "Pick from recent commands; Enter runs, Tab inserts, Esc closes",
        cfg.terminal.history_panel,
        |c, v| c.terminal.history_panel = v,
    );
    p
}

fn scm_page(cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_SCM, "Source Control", super::icons::BRANCH);
    p.set_description("The Source Control panel and diff tabs.");
    let commit = group(&p, "Commit", "");
    combo(
        &commit,
        ap,
        "Smart commit",
        "When nothing is staged, Commit can stage every change first",
        &["Ask", "Always", "Never"],
        &["ask", "always", "never"],
        &cfg.git.smart_commit,
        |c, v| c.git.smart_commit = v.to_string(),
    );
    switch(
        &commit,
        ap,
        "Confirm before discarding",
        "Untracked files go to the Trash",
        cfg.git.confirm_discard,
        |c, v| c.git.confirm_discard = v,
    );
    let diff = group(&p, "Diff", "");
    combo(
        &diff,
        ap,
        "Diff layout",
        "Auto switches to inline below 800 px",
        &["Auto", "Side by side", "Inline"],
        &["auto", "side-by-side", "inline"],
        &cfg.git.diff_layout,
        |c, v| c.git.diff_layout = v.to_string(),
    );
    switch(
        &diff,
        ap,
        "Ignore trim whitespace",
        "Lines that differ only in leading or trailing spaces count as unchanged",
        cfg.git.ignore_whitespace,
        |c, v| c.git.ignore_whitespace = v,
    );
    let list = group(&p, "Changes list", "");
    combo(
        &list,
        ap,
        "View",
        "List shows each file's folder beside its name",
        &["List", "Tree"],
        &["list", "tree"],
        &cfg.git.default_view,
        |c, v| c.git.default_view = v.to_string(),
    );
    p
}

fn editor_page(app: &AppRc, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_EDITOR, "Editor", "document-edit-symbolic");
    p.set_description("How files open and save.");
    let editor = group(
        &p,
        "Editor",
        "Files from the explorer and from file links in the terminal open as editor tabs. The external editor command defaults to $VISUAL, $EDITOR, or an installed editor.",
    );
    switch(
        &editor,
        ap,
        "Autosave files",
        "Save after a pause in typing or when you leave the editor tab",
        cfg.editor.autosave,
        |c, v| c.editor.autosave = v,
    );
    spin(
        &editor,
        ap,
        "Autosave delay (ms)",
        "How long to wait after your last edit",
        (250.0, 10_000.0, 250.0),
        cfg.editor.autosave_delay_ms.clamp(250, 10_000) as f64,
        |c, v| c.editor.autosave_delay_ms = v as u64,
    );
    let editor_cmd = adw::EntryRow::builder()
        .title("Editor command")
        .text(&cfg.editor.command)
        .show_apply_button(true)
        .build();
    editor.add(&editor_cmd);
    {
        let ap = ap.clone();
        let w = app.weak();
        editor_cmd.connect_apply(move |r| {
            let text = r.text().trim().to_string();
            let prog = text.split_whitespace().next().unwrap_or("");
            if !prog.is_empty() && glib::find_program_in_path(prog).is_none() {
                if let Some(a) = w.upgrade() {
                    a.toast(&format!("Editor {prog:?} was not found"));
                }
                return;
            }
            ap(&move |c| c.editor.command = text.clone());
        });
    }

    let colours = group(
        &p,
        "Code colours",
        "For Python, JavaScript and TypeScript files. Colours follow the theme.",
    );
    let on = cfg.editor.colors;
    switch(&colours, ap, "Brackets", "Each pair coloured by depth", on.brackets, |c, v| {
        c.editor.colors.brackets = v
    });
    switch(&colours, ap, "Block guides", "A line down each block", on.guides, |c, v| {
        c.editor.colors.guides = v
    });
    switch(&colours, ap, "JSX tags", "Opening and closing tag match", on.jsx_tags, |c, v| {
        c.editor.colors.jsx_tags = v
    });
    switch(
        &colours,
        ap,
        "Python keywords",
        "if, elif and else share a colour",
        on.keywords,
        |c, v| c.editor.colors.keywords = v,
    );
    switch(&colours, ap, "Variables", "Each name keeps one colour", on.variables, |c, v| {
        c.editor.colors.variables = v
    });

    let suggest = group(
        &p,
        "Suggestions",
        "Names from Python, JavaScript and TypeScript projects; in other languages, words from the file.",
    );
    switch(
        &suggest,
        ap,
        "Suggest while typing",
        "Enter or Tab inserts, Esc closes",
        cfg.editor.suggestions,
        |c, v| c.editor.suggestions = v,
    );

    let nav = group(
        &p,
        "Go to Definition",
        &format!(
            "{}-click a name in a Python, JavaScript or TypeScript file to see where it is defined. Python packages are looked up in the terminal's virtualenv, then the project's .venv or venv, then the system's Python.",
            crate::config::PRIMARY_KEY
        ),
    );
    let python = adw::EntryRow::builder()
        .title("Python interpreter or virtualenv folder")
        .text(&cfg.editor.python_path)
        .show_apply_button(true)
        .build();
    python.set_widget_name("settings-python-path");
    nav.add(&python);
    {
        let ap = ap.clone();
        let w = app.weak();
        python.connect_apply(move |r| {
            let text = r.text().trim().to_string();
            let env = crate::lsp::project::python_env(&text, None, std::path::Path::new("/"), None);
            if !text.is_empty() && env.interpreter.is_none() {
                if let Some(a) = w.upgrade() {
                    a.toast(&format!("No Python found at {text:?}"));
                }
                return;
            }
            ap(&move |c| c.editor.python_path = text.clone());
        });
    }

    p
}

fn notifications_page(app: &AppRc, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_NOTIFICATIONS, "Notifications", "preferences-system-notifications-symbolic");
    p.set_description("When oxishell tells you an agent or a command needs you.");
    let n = &cfg.notifications;

    let desk = group(
        &p,
        "Desktop Notifications",
        "Sent when the window or the pane is not in focus. Clicking one jumps to its pane.",
    );
    let desktop = switch(
        &desk,
        ap,
        "Desktop notifications",
        "An agent waiting for input stays on screen until you handle it",
        n.desktop,
        |c, v| c.notifications.desktop = v,
    );
    let sound = switch(&desk, ap, "Sound", "Play a sound from the system sound theme", n.sound, |c, v| {
        c.notifications.sound = v
    });
    desktop.bind_property("active", &sound, "sensitive").sync_create().build();

    let when = group(&p, "When to Notify", "");
    let cmd_done = switch(
        &when,
        ap,
        "Long command finishes",
        "Shell commands in panes you are not looking at",
        n.command_finished,
        |c, v| c.notifications.command_finished = v,
    );
    let cmd_min = spin(
        &when,
        ap,
        "Long means at least (seconds)",
        "",
        (1.0, 3600.0, 1.0),
        n.command_min_seconds as f64,
        |c, v| c.notifications.command_min_seconds = v as u64,
    );
    cmd_done.bind_property("active", &cmd_min, "sensitive").sync_create().build();
    switch(
        &when,
        ap,
        "Terminal bell",
        "A program ringing the bell marks its pane for attention",
        n.bell_attention,
        |c, v| c.notifications.bell_attention = v,
    );
    switch(
        &when,
        ap,
        "Usage limit alerts",
        "Once when Codex or Claude Code passes 80% and 95% of a 5-hour or weekly limit",
        n.usage_alerts,
        |c, v| c.notifications.usage_alerts = v,
    );

    let updates = group(&p, "Updates", "Checks for a newer release. Nothing is downloaded or installed.");
    let check = switch(
        &updates,
        ap,
        "Check for updates",
        "Ask GitHub once a day whether a newer version is out, and say so",
        cfg.updates.check,
        |c, v| c.updates.check = v,
    );
    {
        // Check right away when turned on (still at most once a day).
        let w = app.weak();
        check.connect_active_notify(move |r| {
            if r.is_active() {
                if let Some(a) = w.upgrade() {
                    a.check_for_updates();
                }
            }
        });
    }

    let hooks = group(
        &p,
        "Agent Hooks",
        "Let coding agents report when they need input or finish. Writes to the agent's own settings file and keeps a backup of it.",
    );
    for agent in crate::agents::SUPPORTED {
        hooks.add(&hook_row(app, agent));
    }
    p
}

fn shortcut_label(action: &str) -> &'static str {
    DEFAULT_SHORTCUTS
        .iter()
        .find(|(a, _, _)| *a == action)
        .map(|(_, _, l)| *l)
        .unwrap_or("")
}

fn shortcut_default(action: &str) -> &'static str {
    DEFAULT_SHORTCUTS
        .iter()
        .find(|(a, _, _)| *a == action)
        .map(|(_, d, _)| *d)
        .unwrap_or("")
}

/// Absolute path of our `oxi` CLI for hook commands.
fn oxi_cli() -> String {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("oxi")))
        .filter(|p| p.is_file());
    beside
        .or_else(|| glib::find_program_in_path("oxi"))
        .and_then(|p| std::fs::canonicalize(p).ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "oxi".into())
}

fn hook_status(agent: &str) -> (bool, String) {
    let home = crate::paths::home();
    if crate::agents::hooks_installed(&home, agent) {
        let file = crate::agents::hook_file(&home, agent)
            .map(|f| crate::meta::display_path(&f))
            .unwrap_or_default();
        return (true, format!("On, in {file}"));
    }
    let found = glib::find_program_in_path(crate::agents::binary(agent)).is_some();
    (
        false,
        if found {
            "Off".into()
        } else {
            format!("Off · {} not found on PATH", crate::agents::binary(agent))
        },
    )
}

fn hook_row(app: &AppRc, agent: &'static str) -> adw::SwitchRow {
    let (on, status) = hook_status(agent);
    let row = adw::SwitchRow::builder()
        .title(crate::agents::display_name(agent))
        .subtitle(glib::markup_escape_text(&status).as_str())
        .active(on)
        .build();
    let busy = Rc::new(Cell::new(false));
    let w = app.weak();
    row.connect_active_notify(move |r| {
        if busy.get() {
            return;
        }
        let Some(a) = w.upgrade() else { return };
        let home = crate::paths::home();
        let want = r.is_active();
        let res = if want {
            crate::agents::install(agent, &home, &oxi_cli())
        } else {
            crate::agents::uninstall(agent, &home)
        };
        let name = crate::agents::display_name(agent);
        match res {
            Ok(_) if want && agent == "codex" => a.toast(&format!(
                "{name} hooks installed. Restart Codex, then open /hooks to review and trust them"
            )),
            Ok(_) if want => a.toast(&format!("{name} hooks installed; restart running {name} sessions")),
            Ok(_) => a.toast(&format!("{name} hooks removed")),
            Err(e) => {
                a.toast(&format!("{name}: {e}"));
                busy.set(true);
                r.set_active(!want);
                busy.set(false);
            }
        }
        let (_, status) = hook_status(agent);
        r.set_subtitle(glib::markup_escape_text(&status).as_str());
    });
    row
}

fn shortcuts_page(app: &AppRc, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_SHORTCUTS, "Shortcuts", "preferences-desktop-keyboard-shortcuts-symbolic");
    p.set_description(if cfg!(target_os = "macos") {
        "Type a GTK accelerator such as &lt;Meta&gt;&lt;Shift&gt;e (Meta is ⌘) and press Enter. Leave empty to disable."
    } else {
        "Type a GTK accelerator such as &lt;Ctrl&gt;&lt;Shift&gt;e and press Enter. Leave empty to disable."
    });
    let effective: std::collections::HashMap<String, String> = cfg.effective_shortcuts().into_iter().collect();
    let mut sections: Vec<(&str, Vec<&str>)> = SHORTCUT_SECTIONS.iter().map(|(t, a)| (*t, a.to_vec())).collect();
    let other: Vec<&str> = DEFAULT_SHORTCUTS
        .iter()
        .map(|(a, _, _)| *a)
        .filter(|a| !SHORTCUT_SECTIONS.iter().any(|(_, l)| l.contains(a)))
        .collect();
    if !other.is_empty() {
        sections.push(("Other", other));
    }

    let mut rows: Vec<(String, adw::EntryRow)> = Vec::new();
    let mut first: Option<adw::PreferencesGroup> = None;
    for (title, actions) in sections {
        let g = group(&p, title, "");
        for action in actions {
            let row = adw::EntryRow::builder()
                .title(shortcut_label(action))
                .text(effective.get(action).map(String::as_str).unwrap_or(""))
                .show_apply_button(true)
                .build();
            row.set_tooltip_text(Some(&format!("Default: {}", shortcut_default(action))));
            g.add(&row);
            let ap = ap.clone();
            let w = app.weak();
            let action_s = action.to_string();
            let default = shortcut_default(action).to_string();
            row.connect_apply(move |r| {
                let text = r.text().trim().to_string();
                if !text.is_empty() && gtk4::accelerator_parse(&text).is_none() {
                    if let Some(a) = w.upgrade() {
                        a.toast(&format!("{text:?} is not a valid shortcut"));
                    }
                    return;
                }
                let (action, default) = (action_s.clone(), default.clone());
                ap(&move |c| {
                    if text == default {
                        c.shortcuts.remove(&action);
                    } else {
                        c.shortcuts.insert(action.clone(), text.clone());
                    }
                });
            });
            rows.push((action.to_string(), row));
        }
        first.get_or_insert(g);
    }

    let reset = gtk4::Button::builder()
        .label("Reset All")
        .valign(gtk4::Align::Center)
        .tooltip_text("Restore every default shortcut")
        .build();
    reset.add_css_class("flat");
    {
        let ap = ap.clone();
        reset.connect_clicked(move |_| {
            ap(&|c| c.shortcuts.clear());
            for (action, row) in &rows {
                row.set_text(shortcut_default(action));
            }
        });
    }
    if let Some(g) = first {
        g.set_header_suffix(Some(&reset));
    }
    shortcut_defaults(&p);
    p
}

/// "Defaults" with a Linux / macOS switch: every default shortcut on either
/// platform as key caps, starting with this one's. The rows above edit
/// this platform's.
fn shortcut_defaults(p: &adw::PreferencesPage) {
    let g = group(p, "Defaults", "Linux uses Ctrl so the shell keeps its keys; macOS uses ⌘.");
    let linux = gtk4::ToggleButton::with_label("Linux");
    let mac = gtk4::ToggleButton::with_label("macOS");
    mac.set_group(Some(&linux));
    linux.set_widget_name("shortcut-defaults-linux");
    mac.set_widget_name("shortcut-defaults-macos");
    for b in [&linux, &mac] {
        b.add_css_class("flat");
        b.set_focus_on_click(false);
    }
    let buttons = gtk4::Box::new(Orientation::Horizontal, 0);
    buttons.set_homogeneous(true);
    buttons.append(&linux);
    buttons.append(&mac);
    if cfg!(target_os = "macos") {
        mac.set_active(true);
    } else {
        linux.set_active(true);
    }
    let seg = super::motion::segmented(&buttons, &linux);
    seg.set_valign(gtk4::Align::Center);
    g.set_header_suffix(Some(&seg));
    let mut keys = Vec::new();
    for (action, _, label) in crate::config::DEFAULT_SHORTCUTS_LINUX {
        let row = adw::ActionRow::builder().title(*label).build();
        let caps = gtk4::Box::new(Orientation::Horizontal, 3);
        caps.set_valign(gtk4::Align::Center);
        row.add_suffix(&caps);
        g.add(&row);
        keys.push((*action, caps));
    }
    let fill = Rc::new(move |mac: bool| {
        let table = if mac {
            crate::config::DEFAULT_SHORTCUTS_MACOS
        } else {
            crate::config::DEFAULT_SHORTCUTS_LINUX
        };
        for (action, caps) in &keys {
            while let Some(c) = caps.first_child() {
                caps.remove(&c);
            }
            let accel = table.iter().find(|(a, _, _)| a == action).map_or("", |(_, k, _)| *k);
            if accel.is_empty() {
                let none = gtk4::Label::new(Some("Not set"));
                none.add_css_class("dim-label");
                caps.append(&none);
                continue;
            }
            for key in key_caps(&crate::config::accel_label_for(accel, mac), mac) {
                let cap = gtk4::Label::new(Some(&key));
                cap.add_css_class("keycap");
                caps.append(&cap);
            }
        }
    });
    fill(cfg!(target_os = "macos"));
    mac.connect_toggled(move |b| fill(b.is_active()));
}

/// The keys of a shortcut label, one cap each: "Ctrl+Shift+T" → Ctrl, Shift,
/// T; "⇧⌘T" → ⇧, ⌘, T.
fn key_caps(label: &str, mac: bool) -> Vec<String> {
    if !mac {
        return label.split('+').filter(|k| !k.is_empty()).map(str::to_string).collect();
    }
    let mut caps = Vec::new();
    let mut rest = label;
    while let Some(c) = rest.chars().next().filter(|c| "⌃⌥⇧⌘".contains(*c)) {
        caps.push(c.to_string());
        rest = &rest[c.len_utf8()..];
    }
    if !rest.is_empty() {
        caps.push(rest.to_string());
    }
    caps
}

fn workflow_page(cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_WORKFLOW, "Workflow", "system-run-symbolic");
    p.set_description("Agent status, sessions, Docker Compose, custom commands and the oxi command.");

    let agents = group(&p, "Agent status", "");
    switch(
        &agents,
        ap,
        "Status strip on agent panes",
        "Show the hook-reported state, step, model and turn timer",
        cfg.agents.status_strip,
        |c, v| c.agents.status_strip = v,
    );
    switch(
        &agents,
        ap,
        "Live step in sidebar",
        "Show the current tool or completed turn under the agent session",
        cfg.agents.sidebar_step,
        |c, v| c.agents.sidebar_step = v,
    );

    let sess = group(&p, "Sessions", "");
    switch(
        &sess,
        ap,
        "Restore workspaces on start",
        "Workspaces, layouts, folders and agent sessions come back; commands are never re-run",
        cfg.session.restore,
        |c, v| c.session.restore = v,
    );
    spin(
        &sess,
        ap,
        "Replay previous output (lines)",
        "0 = off: terminals start clean. Replayed output is saved to disk",
        (0.0, 5000.0, 100.0),
        cfg.session.replay_lines as f64,
        |c, v| c.session.replay_lines = v as usize,
    );

    let dc = group(&p, "Docker Compose", "");
    let launcher = switch(
        &dc,
        ap,
        "Docker Compose launcher",
        "Show a button in each pane that lists the repo's compose files and runs them.",
        cfg.compose.enabled,
        |c, v| c.compose.enabled = v,
    );
    let run_now = switch(
        &dc,
        ap,
        "Run the command right away",
        "Off: type the command and wait for Enter.",
        cfg.compose.run_immediately,
        |c, v| c.compose.run_immediately = v,
    );
    let crash = switch(
        &dc,
        ap,
        "Notify when a service crashes",
        "Desktop notification for a non-zero exit or an unhealthy service.",
        cfg.compose.notify_on_crash,
        |c, v| c.compose.notify_on_crash = v,
    );
    for row in [&run_now, &crash] {
        launcher.bind_property("active", row, "sensitive").sync_create().build();
    }

    let cg = group(
        &p,
        "Custom Commands",
        &format!(
            "Shown in the command palette ({}) as \"Run: name\". One per line, for example: build = cargo build --release",
            crate::config::accel_label(crate::config::default_shortcut("command-palette"))
        ),
    );
    let buf = gtk4::TextBuffer::new(None);
    buf.set_text(
        &cfg.commands
            .iter()
            .map(|c| format!("{} = {}", c.name, c.command))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let tv = gtk4::TextView::builder()
        .buffer(&buf)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .height_request(140)
        .build();
    tv.set_wrap_mode(gtk4::WrapMode::WordChar);
    let frame = gtk4::Frame::builder().child(&tv).build();
    frame.add_css_class("view");
    cg.add(&frame);
    {
        let ap = ap.clone();
        buf.connect_changed(move |b| {
            let text = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
            let cmds = parse_custom_commands(&text);
            ap(&move |c| c.commands = cmds.clone());
        });
    }

    let ipc = group(
        &p,
        "Control Socket",
        "How the oxi CLI, scripts and agent hooks talk to this window.",
    );
    let enabled = switch(
        &ipc,
        ap,
        "Enable control socket",
        "Needed for agent notifications. Takes effect after restarting oxishell",
        cfg.ipc.enabled,
        |c, v| c.ipc.enabled = v,
    );
    let send = switch(
        &ipc,
        ap,
        "Allow oxi send to type into panes",
        "Off by default; only your own local programs can connect",
        cfg.ipc.allow_send,
        |c, v| c.ipc.allow_send = v,
    );
    enabled.bind_property("active", &send, "sensitive").sync_create().build();
    p
}

fn usage_page(app: &AppRc, cfg: &Config, ap: &Ap) -> adw::PreferencesPage {
    let p = page(PAGE_USAGE, "Stats & usage", super::icons::ACTIVITY);
    p.set_description(
        "Agent activity in oxishell, plus the Claude Code and Codex limits they last reported. Counted and kept \
         on this computer (30 days); nothing is sent anywhere.",
    );
    let stats = super::activity::snapshot();

    // Tiles: agents started, time agents worked, sessions resumed.
    let overview = group(&p, "Activity", "");
    let tiles = gtk4::Box::new(Orientation::Horizontal, 8);
    tiles.set_homogeneous(true);
    tiles.add_css_class("usage-tiles");
    for (icon, value, label, format) in [
        (
            "utilities-terminal-symbolic",
            stats.agents_started as f64,
            "Agents started",
            Format::Count,
        ),
        (
            "preferences-system-time-symbolic",
            stats.work_secs as f64,
            "Time agents worked",
            Format::Duration,
        ),
        (
            "view-refresh-symbolic",
            stats.sessions_resumed as f64,
            "Sessions resumed",
            Format::Count,
        ),
    ] {
        tiles.append(&stat_tile(icon, value, label, format));
    }
    overview.add(&tiles);
    let since = gtk4::Label::builder()
        .label(if stats.since > 0 {
            format!("Tracking since {}", full_day(stats.since))
        } else {
            "Counting starts with the next agent session".to_string()
        })
        .xalign(0.0)
        .build();
    since.add_css_class("dim-label");
    since.add_css_class("usage-since");
    overview.add(&since);

    let bar = group(&p, "Status Bar", "");
    switch(
        &bar,
        ap,
        "Show usage in the status bar",
        "While Claude Code, Codex or Antigravity runs: usage and a popover with both limits",
        cfg.usage.status_bar,
        |c, v| c.usage.status_bar = v,
    );
    combo(
        &bar,
        ap,
        "Numbers show",
        "In the status bar, the popover summary and this page; expanded limits always show used",
        &["What is used", "What is left"],
        &["used", "left"],
        &cfg.usage.show,
        |c, v| c.usage.show = v.to_string(),
    );
    switch(
        &bar,
        ap,
        "Detailed popover",
        "Both limits under each agent, not only the 5-hour one",
        cfg.usage.detailed,
        |c, v| c.usage.detailed = v,
    );

    // Subscription limits, one block per agent.
    let left = cfg.usage.show == "left";
    let snapshots = super::usage_footer::snapshots(app);
    let limits = group(&p, "Subscription limits", "");
    let mut limit_rows: Vec<(&str, gtk4::Widget)> = Vec::new();
    for (id, name, usage) in &snapshots {
        let claude = *id == "claude";
        let plan = super::usage_footer::plan(app, id);
        let head = adw::ActionRow::builder()
            .title(match &plan {
                Some(plan) => format!("{name} · {plan}"),
                None => name.to_string(),
            })
            .subtitle(if claude {
                "From Claude Code's status line after each response, and its usage cache"
            } else {
                "From the newest Codex session logs, after each response"
            })
            .build();
        head.add_prefix(&gtk4::Image::from_icon_name(super::icons::agent(id)));
        head.add_css_class("usage-limit-head");
        limits.add(&head);
        limit_rows.push((id, head.clone().upcast()));
        let empty = usage.as_ref().is_none_or(|u| u.five_hour.is_none() && u.weekly.is_none());
        if empty {
            let hint = adw::ActionRow::builder()
                .title("Nothing reported yet")
                .subtitle(if claude {
                    "Turn on the Claude Code hooks (Notifications → Agent Hooks), restart Claude Code and send a prompt"
                } else {
                    "Codex writes its limits to its session logs after a response"
                })
                .build();
            limits.add(&hint);
            limit_rows.push((id, hint.upcast()));
            continue;
        }
        for (title, window) in [
            ("5-hour limit", usage.as_ref().and_then(|u| u.five_hour.as_ref())),
            ("Weekly limit", usage.as_ref().and_then(|u| u.weekly.as_ref())),
        ] {
            let row = super::usage_footer::limit_row(title, window, left);
            limits.add(&row);
            limit_rows.push((id, row.upcast()));
        }
    }

    // Accounts: who is signed in, and signing in to another one with the
    // agent's own login (it replaces the current one).
    let accounts = group(
        &p,
        "Accounts",
        "One account per agent at a time. Signing in to another replaces it, using the agent's own login.",
    );
    for (id, name, _) in &snapshots {
        let subtitle = match (super::usage_footer::account(app, id), super::usage_footer::plan(app, id)) {
            (Some(email), Some(plan)) => format!("{email} · {plan}"),
            (Some(email), None) => email,
            (None, Some(plan)) => format!("{plan} plan"),
            (None, None) => "Signed in with the agent's own login".to_string(),
        };
        let row = adw::ActionRow::builder()
            .title(*name)
            .subtitle(glib::markup_escape_text(&subtitle).as_str())
            .build();
        row.add_prefix(&gtk4::Image::from_icon_name(super::icons::agent(id)));
        let login = gtk4::Button::builder()
            .label("Sign in to another account…")
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Opens a terminal tab running: {}", login_command(id)))
            .build();
        login.add_css_class("flat");
        login.set_widget_name(&format!("usage-login-{id}"));
        let w = app.weak();
        let id = id.to_string();
        login.connect_clicked(move |_| {
            let Some(a) = w.upgrade() else { return };
            let command = login_command(&id);
            close(&a);
            let wid = a.inner.borrow().state.active;
            match a.new_tab(wid, None) {
                Ok((_, pane)) => {
                    if let Some(p) = a.inner.borrow().panes.get(&pane) {
                        p.send_input(format!("{command}\n").as_bytes());
                    }
                }
                Err(e) => a.toast(&e),
            }
        });
        row.add_suffix(&login);
        accounts.add(&row);
    }

    // Providers: a card each with its switch, 14-day activity and history.
    let providers = group(&p, "Providers", "Track each agent: status bar, popover and limit alerts");
    let days = super::activity::last_days(14);
    let grid = gtk4::Box::new(Orientation::Horizontal, 8);
    grid.set_homogeneous(true);
    grid.add_css_class("usage-providers");
    let count = gtk4::Label::new(None);
    count.add_css_class("dim-label");
    providers.set_header_suffix(Some(&count));
    let tracked: Rc<RefCell<Vec<gtk4::Switch>>> = Rc::default();
    for (id, name, usage) in &snapshots {
        let claude = *id == "claude";
        let on = if claude { cfg.usage.claude } else { cfg.usage.codex };
        let history = stats.history(id, &days);
        let weekly = usage.as_ref().and_then(|u| u.weekly.as_ref()).map(|w| w.used_percent);
        let (card, switch) = provider_card(id, name, on, &history, weekly);
        grid.append(&card);
        let ap = ap.clone();
        switch.connect_active_notify(move |s| {
            let v = s.is_active();
            if claude {
                ap(&move |c| c.usage.claude = v);
            } else {
                ap(&move |c| c.usage.codex = v);
            }
        });
        for (_, row) in limit_rows.iter().filter(|(r, _)| r == id) {
            switch.bind_property("active", row, "sensitive").sync_create().build();
        }
        tracked.borrow_mut().push(switch);
    }
    let show_count = {
        let (tracked, count) = (tracked.clone(), count.clone());
        move || {
            let switches = tracked.borrow();
            let on = switches.iter().filter(|s| s.is_active()).count();
            count.set_label(&format!("{on} of {} enabled", switches.len()));
        }
    };
    show_count();
    for s in tracked.borrow().iter() {
        let show_count = show_count.clone();
        s.connect_active_notify(move |_| show_count());
    }
    providers.add(&grid);
    p
}

/// The agent's own command to sign in: `claude auth login`, `codex login`.
fn login_command(agent: &str) -> String {
    match agent {
        "claude" => format!("{} auth login", crate::agents::binary("claude")),
        _ => format!("{} login", crate::agents::binary(agent)),
    }
}

#[derive(Clone, Copy)]
enum Format {
    Count,
    Duration,
}

impl Format {
    fn text(self, v: f64) -> String {
        match self {
            Format::Count => format!("{}", v.round() as u64),
            Format::Duration => duration_text(v.round() as u64),
        }
    }
}

/// "6h 42m", "42m", "0m".
fn duration_text(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// "1.24M", "12.3K", "950".
fn tokens_text(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..100_000 => format!("{:.1}K", n as f64 / 1e3),
        100_000..1_000_000 => format!("{:.0}K", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

/// "Dec 7, 2026" for unix time `t`.
fn full_day(t: i64) -> String {
    glib::DateTime::from_unix_local(t)
        .ok()
        .and_then(|d| d.format("%b %-d, %Y").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Count `label`'s number up from zero once it is on screen.
fn count_up(label: &gtk4::Label, value: f64, format: Format) {
    label.set_label(&format.text(value));
    let target_value = value;
    label.connect_map(move |l| {
        let l2 = l.clone();
        let target = adw::CallbackAnimationTarget::new(move |v| l2.set_label(&format.text(v)));
        let a = adw::TimedAnimation::new(l, 0.0, target_value, super::motion::SLOW_MS * 2, target);
        a.set_easing(adw::Easing::EaseOutCubic);
        a.play();
    });
}

/// A stat tile: an icon in a square, a big number and what it counts.
fn stat_tile(icon: &str, value: f64, label: &str, format: Format) -> gtk4::Box {
    let tile = gtk4::Box::new(Orientation::Horizontal, 10);
    tile.add_css_class("usage-tile");
    let image = gtk4::Image::from_icon_name(icon);
    image.add_css_class("usage-tile-icon");
    image.set_valign(gtk4::Align::Center);
    tile.append(&image);
    let text = gtk4::Box::new(Orientation::Vertical, 0);
    let number = gtk4::Label::builder().xalign(0.0).build();
    number.add_css_class("usage-tile-number");
    count_up(&number, value, format);
    let caption = gtk4::Label::builder().label(label).xalign(0.0).wrap(true).build();
    caption.add_css_class("usage-tile-label");
    text.append(&number);
    text.append(&caption);
    tile.append(&text);
    tile
}

/// One provider's card: name, Enabled/Off and its switch, tokens and sessions
/// of the last 14 days, the weekly limit's bar, and a "Last 14 days" chart.
fn provider_card(id: &str, name: &str, on: bool, history: &[crate::stats::Day], weekly_used: Option<f64>) -> (gtk4::Box, gtk4::Switch) {
    let card = gtk4::Box::new(Orientation::Vertical, 8);
    card.add_css_class("usage-provider-card");
    card.set_widget_name(&format!("usage-provider-{id}"));
    let head = gtk4::Box::new(Orientation::Horizontal, 8);
    head.append(&gtk4::Image::from_icon_name(super::icons::agent(id)));
    let title = gtk4::Label::new(Some(name));
    title.add_css_class("heading");
    head.append(&title);
    let pill = gtk4::Label::new(None);
    pill.add_css_class("usage-pill");
    pill.set_hexpand(true);
    pill.set_halign(gtk4::Align::Start);
    head.append(&pill);
    let switch = gtk4::Switch::builder().active(on).valign(gtk4::Align::Center).build();
    switch.set_widget_name(&format!("usage-track-{id}"));
    switch.set_tooltip_text(Some(&format!("Track {name}")));
    switch.update_property(&[gtk4::accessible::Property::Label(&format!("Track {name}"))]);
    head.append(&switch);
    card.append(&head);

    let tokens: u64 = history.iter().map(|d| d.tokens).sum();
    let sessions: u32 = history.iter().map(|d| d.session_count()).sum();
    let meta = gtk4::Label::builder()
        .use_markup(true)
        .label(format!(
            "<b>{}</b> tokens   <b>{sessions}</b> session{}",
            tokens_text(tokens),
            if sessions == 1 { "" } else { "s" }
        ))
        .xalign(0.0)
        .build();
    meta.add_css_class("usage-provider-meta");
    meta.set_tooltip_text(Some("In the last 14 days"));
    card.append(&meta);
    let weekly = gtk4::ProgressBar::new();
    weekly.add_css_class("usage-bar");
    weekly.set_fraction(weekly_used.unwrap_or(0.0) / 100.0);
    weekly.set_tooltip_text(Some(&match weekly_used {
        Some(u) => format!("Weekly limit: {u:.0}% used"),
        None => "Weekly limit not reported yet".to_string(),
    }));
    if weekly_used.is_some_and(|u| u >= 95.0) {
        weekly.add_css_class("usage-hot");
    } else if weekly_used.is_some_and(|u| u >= 80.0) {
        weekly.add_css_class("usage-warn");
    }
    card.append(&weekly);

    // "Last 14 days": opens with the bars growing.
    let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
    chevron.add_css_class("ws-group-chevron");
    let toggle_box = gtk4::Box::new(Orientation::Horizontal, 4);
    toggle_box.append(&chevron);
    toggle_box.append(&gtk4::Label::new(Some("Last 14 days")));
    let toggle = gtk4::Button::builder()
        .child(&toggle_box)
        .focus_on_click(false)
        .halign(gtk4::Align::Start)
        .build();
    toggle.add_css_class("flat");
    toggle.add_css_class("usage-history-toggle");
    toggle.set_widget_name(&format!("usage-history-{id}"));
    card.append(&toggle);
    let chart = history_chart(history);
    let reveal = gtk4::Revealer::builder().child(&chart.area).build();
    super::motion::reveal(&reveal, gtk4::RevealerTransitionType::SlideDown);
    card.append(&reveal);
    toggle.connect_clicked(move |b| {
        let open = !reveal.reveals_child();
        reveal.set_reveal_child(open);
        if open {
            b.add_css_class("open");
            chart.grow();
        } else {
            b.remove_css_class("open");
        }
    });

    let show_state = {
        let (card, pill) = (card.clone(), pill.clone());
        move |on: bool| {
            pill.set_label(if on { "Enabled" } else { "Off" });
            if on {
                card.add_css_class("on");
            } else {
                card.remove_css_class("on");
            }
        }
    };
    show_state(on);
    switch.connect_active_notify(move |s| show_state(s.is_active()));
    (card, switch)
}

/// Bars for each day (tokens, or sessions where no tokens were reported),
/// today's in green; they grow from the bottom when shown.
struct Chart {
    area: gtk4::DrawingArea,
    progress: Rc<Cell<f64>>,
}

impl Chart {
    fn grow(&self) {
        let (progress, area) = (self.progress.clone(), self.area.clone());
        progress.set(0.0);
        let target = adw::CallbackAnimationTarget::new(move |v| {
            progress.set(v);
            area.queue_draw();
        });
        let a = adw::TimedAnimation::new(&self.area, 0.0, 1.0, super::motion::SLOW_MS, target);
        a.set_easing(adw::Easing::EaseOutCubic);
        a.play();
    }
}

fn history_chart(history: &[crate::stats::Day]) -> Chart {
    let values: Vec<f64> = if history.iter().any(|d| d.tokens > 0) {
        history.iter().map(|d| d.tokens as f64).collect()
    } else {
        history.iter().map(|d| d.session_count() as f64).collect()
    };
    let max = values.iter().cloned().fold(0.0, f64::max);
    let area = gtk4::DrawingArea::builder().content_height(56).build();
    area.add_css_class("usage-history");
    area.set_tooltip_text(Some(if history.iter().any(|d| d.tokens > 0) {
        "Tokens per day"
    } else {
        "Sessions per day"
    }));
    let progress = Rc::new(Cell::new(1.0));
    let p = progress.clone();
    area.set_draw_func(move |area, cr, w, h| {
        let n = values.len().max(1) as f64;
        let gap = 3.0;
        let bw = ((w as f64 - gap * (n - 1.0)) / n).max(1.0);
        let c = area.color();
        for (i, v) in values.iter().enumerate() {
            let full = if max > 0.0 { v / max } else { 0.0 };
            let bh = (h as f64 - 4.0) * full * p.get();
            let x = i as f64 * (bw + gap);
            if i + 1 == values.len() {
                cr.set_source_rgba(0.243, 0.812, 0.431, 1.0);
            } else {
                cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
            }
            // An empty day still shows as a thin base line.
            let bh = bh.max(2.0);
            super::themes::rounded(cr, x, h as f64 - bh, bw, bh, 2.0_f64.min(bh / 2.0));
            let _ = cr.fill();
        }
    });
    Chart { area, progress }
}

/// `name = command` lines; blank or incomplete lines are skipped.
pub fn parse_custom_commands(text: &str) -> Vec<CustomCommand> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(n, c)| CustomCommand {
            name: n.trim().to_string(),
            command: c.trim().to_string(),
        })
        .filter(|c| !c.name.is_empty() && !c.command.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn signing_in_uses_each_agent_s_own_login() {
        assert_eq!(super::login_command("claude"), "claude auth login");
        assert_eq!(super::login_command("codex"), "codex login");
    }

    #[test]
    fn stats_numbers_read_like_the_reference() {
        assert_eq!(super::tokens_text(950), "950");
        assert_eq!(super::tokens_text(12_340), "12.3K");
        assert_eq!(super::tokens_text(612_000), "612K");
        assert_eq!(super::tokens_text(1_240_000), "1.24M");
        assert_eq!(super::duration_text(0), "0m");
        assert_eq!(super::duration_text(42 * 60 + 5), "42m");
        assert_eq!(super::duration_text(6 * 3600 + 42 * 60), "6h 42m");
    }

    #[test]
    fn shortcut_defaults_show_one_cap_per_key() {
        assert_eq!(super::key_caps("Ctrl+Shift+T", false), ["Ctrl", "Shift", "T"]);
        assert_eq!(super::key_caps("⇧⌘T", true), ["⇧", "⌘", "T"]);
        assert_eq!(super::key_caps("⌘,", true), ["⌘", ","]);
        assert_eq!(super::key_caps("Ctrl+=", false), ["Ctrl", "="]);
    }

    #[test]
    fn search_marks_the_first_match_and_keeps_escapes() {
        let marked = super::mark_match("Autosave files", "save");
        assert_eq!(marked, "Auto<span background=\"#4c8dff\" bgalpha=\"30%\">save</span> files");
        assert!(super::mark_match("Fonts &amp; colours", "colour").starts_with("Fonts &amp; "));
        assert_eq!(
            super::mark_match("Bold <b>x</b>", "bold"),
            "Bold <b>x</b>",
            "other markup is left alone"
        );
        assert_eq!(super::mark_match("Theme", "zzz"), "Theme");
    }

    use super::*;

    #[test]
    fn every_shortcut_is_in_exactly_one_section() {
        for (action, _, _) in DEFAULT_SHORTCUTS {
            let n = SHORTCUT_SECTIONS.iter().filter(|(_, l)| l.contains(action)).count();
            assert_eq!(n, 1, "{action} is in {n} sections");
        }
        for (_, list) in SHORTCUT_SECTIONS {
            for a in *list {
                assert!(DEFAULT_SHORTCUTS.iter().any(|(d, _, _)| d == a), "unknown action {a}");
            }
        }
    }

    #[test]
    fn custom_commands_parse_skips_incomplete_lines() {
        let c = parse_custom_commands("build = cargo build\n\nbad line\n = x\ntest=cargo test -- --nocapture=1");
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "build");
        assert_eq!(c[1].command, "cargo test -- --nocapture=1");
    }
}
