//! The Source Control page of a workspace's right panel, like VS Code's:
//! branch and sync, a commit message box with a Commit split button, and
//! the changed files in Merge / Staged / Changes groups. A click opens a
//! file's diff tab. Same on Linux and macOS; commit is Ctrl+Enter on Linux
//! and ⌘Enter on macOS.
//!
//! Git runs on worker threads (`scm`), only when something may have changed:
//! the page is shown, a file is saved, an agent finishes, the window comes
//! back to the front, git's index or refs change on disk, or after one of
//! the page's own commands. No polling.

use super::editor::{self, Open};
use super::{App, AppRc};
use crate::gitfiles::Mark;
use crate::model::WorkspaceId;
use crate::scm::{self, Entry, GitError, Group, RemoteOp, Repo};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::{AdwDialogExt, AlertDialogExt};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

const MONITOR_DELAY: Duration = Duration::from_millis(300);

/// The commit message placeholder: names the key and the branch.
pub(super) fn placeholder(branch: Option<&str>) -> String {
    let key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
    match branch {
        Some(b) => format!("Message ({key} to commit on '{b}')"),
        None => format!("Message ({key} to commit)"),
    }
}

/// "↑2 ↓1" for the sync button; empty when in step with upstream.
pub(super) fn ahead_behind(repo: &Repo) -> String {
    match (repo.ahead, repo.behind) {
        (0, 0) => String::new(),
        (a, 0) => format!("↑{a}"),
        (0, b) => format!("↓{b}"),
        (a, b) => format!("↑{a} ↓{b}"),
    }
}

fn group_title(g: Group) -> &'static str {
    match g {
        Group::Merge => "Merge Changes",
        Group::Staged => "Staged Changes",
        Group::Changes => "Changes",
    }
}

fn group_name(g: Group) -> &'static str {
    match g {
        Group::Merge => "scm-group-merge",
        Group::Staged => "scm-group-staged",
        Group::Changes => "scm-group-changes",
    }
}

fn icon_button(icon: &str, tip: &str, name: &str) -> gtk4::Button {
    let b = gtk4::Button::from_icon_name(icon);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tip));
    b.set_widget_name(name);
    b.set_focus_on_click(false);
    b.update_property(&[gtk4::accessible::Property::Label(tip)]);
    b
}

type Job = Box<dyn FnOnce() -> Result<String, GitError> + Send>;
type PanelAction = Box<dyn Fn(&Rc<ScmPanel>)>;
type CountHook = Box<dyn Fn(Option<usize>)>;
type RevealHook = Box<dyn Fn(&Path)>;

pub(super) struct ScmPanel {
    pub root: gtk4::Box,
    app: Weak<App>,
    workspace: WorkspaceId,
    dir: RefCell<Option<PathBuf>>,
    repo: RefCell<Option<Repo>>,
    request: Cell<u64>,
    busy: Cell<bool>,
    state: gtk4::Label,
    content: gtk4::Box,
    branch: gtk4::Label,
    upstream: gtk4::Label,
    sync: gtk4::Button,
    spinner: gtk4::Spinner,
    message: gtk4::TextView,
    placeholder: gtk4::Label,
    counter: gtk4::Label,
    commit: gtk4::Button,
    commit_menu: gtk4::MenuButton,
    error: gtk4::Box,
    error_label: gtk4::Label,
    error_detail: gtk4::Label,
    run_in_terminal: gtk4::Button,
    error_op: Cell<Option<RemoteOp>>,
    groups: gtk4::Box,
    tree: Cell<bool>,
    folded: RefCell<HashSet<Group>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    monitored: RefCell<Option<PathBuf>>,
    monitor_timer: RefCell<Option<glib::SourceId>>,
    /// The change count changed: the panel header shows it as a badge.
    on_count: RefCell<Option<CountHook>>,
    /// "Reveal in Explorer": the panel switches page and selects the file.
    on_reveal: RefCell<Option<RevealHook>>,
    /// Rows shown last time, so rows that moved (staged, unstaged) fade in.
    shown_rows: RefCell<HashSet<(String, Group)>>,
    /// A commit is running: empty the message box only if it succeeds.
    clear_message: Cell<bool>,
}

impl ScmPanel {
    pub fn new(app: &AppRc, workspace: WorkspaceId) -> Rc<ScmPanel> {
        let tree = app.inner.borrow().config.git.default_view == "tree";
        // Title row.
        let title = gtk4::Label::builder().label("Source Control").xalign(0.0).hexpand(true).build();
        title.add_css_class("heading");
        let commit_icon = icon_button("object-select-symbolic", "Commit", "scm-commit-icon");
        let refresh = icon_button("view-refresh-symbolic", "Refresh", "scm-refresh");
        let view_toggle = gtk4::ToggleButton::new();
        view_toggle.set_icon_name("view-list-symbolic");
        view_toggle.add_css_class("flat");
        view_toggle.set_tooltip_text(Some("View as tree"));
        view_toggle.set_widget_name("scm-view-tree");
        view_toggle.set_active(tree);
        let more = gtk4::MenuButton::new();
        more.set_icon_name("view-more-symbolic");
        more.add_css_class("flat");
        more.set_tooltip_text(Some("More actions"));
        more.set_widget_name("scm-more");
        let menu = gio::Menu::new();
        let remote = gio::Menu::new();
        remote.append(Some("Pull"), Some("scm.pull"));
        remote.append(Some("Push"), Some("scm.push"));
        remote.append(Some("Fetch"), Some("scm.fetch"));
        menu.append_section(None, &remote);
        let stash = gio::Menu::new();
        stash.append(Some("Stash"), Some("scm.stash"));
        stash.append(Some("Pop Stash"), Some("scm.stash-pop"));
        menu.append_section(None, &stash);
        let commits = gio::Menu::new();
        commits.append(Some("Commit (Amend)"), Some("scm.amend"));
        commits.append(Some("Undo Last Commit"), Some("scm.undo"));
        menu.append_section(None, &commits);
        more.set_menu_model(Some(&menu));
        let head = gtk4::Box::new(Orientation::Horizontal, 2);
        head.add_css_class("scm-title");
        for w in [
            title.upcast_ref::<gtk4::Widget>(),
            commit_icon.upcast_ref(),
            refresh.upcast_ref(),
            view_toggle.upcast_ref(),
            more.upcast_ref(),
        ] {
            head.append(w);
        }

        // Branch line.
        let branch_icon = gtk4::Image::from_icon_name(super::icons::resolve(super::icons::BRANCH));
        let branch = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        branch.add_css_class("scm-branch");
        branch.set_widget_name("scm-branch");
        let upstream = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        upstream.add_css_class("dim-label");
        let spinner = gtk4::Spinner::new();
        spinner.set_visible(false);
        let sync = gtk4::Button::new();
        sync.add_css_class("flat");
        sync.add_css_class("scm-sync");
        sync.set_widget_name("scm-sync");
        sync.set_tooltip_text(Some("Pull, then push"));
        let branch_row = gtk4::Box::new(Orientation::Horizontal, 6);
        branch_row.add_css_class("scm-branch-row");
        for w in [
            branch_icon.upcast_ref::<gtk4::Widget>(),
            branch.upcast_ref(),
            upstream.upcast_ref(),
            spinner.upcast_ref(),
            sync.upcast_ref(),
        ] {
            branch_row.append(w);
        }

        // Error card.
        let error_label = gtk4::Label::builder().xalign(0.0).wrap(true).build();
        error_label.add_css_class("scm-error-text");
        let error_detail = gtk4::Label::builder().xalign(0.0).wrap(true).selectable(true).build();
        error_detail.add_css_class("monospace");
        error_detail.add_css_class("dim-label");
        let details = gtk4::Expander::new(Some("Details"));
        details.set_child(Some(&error_detail));
        let run_in_terminal = gtk4::Button::with_label("Run in terminal");
        run_in_terminal.add_css_class("suggested-action");
        run_in_terminal.set_widget_name("scm-run-in-terminal");
        run_in_terminal.set_halign(gtk4::Align::End);
        let dismiss = icon_button("window-close-symbolic", "Dismiss", "scm-error-close");
        dismiss.set_valign(gtk4::Align::Start);
        let error_top = gtk4::Box::new(Orientation::Horizontal, 4);
        error_label.set_hexpand(true);
        error_top.append(&error_label);
        error_top.append(&dismiss);
        let error = gtk4::Box::new(Orientation::Vertical, 6);
        error.add_css_class("scm-error");
        error.set_widget_name("scm-error");
        error.append(&error_top);
        error.append(&details);
        error.append(&run_in_terminal);
        error.set_visible(false);

        // Message box with a placeholder over it.
        let message = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .build();
        message.set_widget_name("scm-message");
        message.add_css_class("scm-message");
        message.update_property(&[gtk4::accessible::Property::Label("Commit message")]);
        let placeholder = gtk4::Label::builder().label(placeholder(None)).xalign(0.0).build();
        placeholder.add_css_class("dim-label");
        placeholder.set_can_target(false);
        placeholder.set_halign(gtk4::Align::Start);
        placeholder.set_valign(gtk4::Align::Start);
        placeholder.set_margin_start(9);
        placeholder.set_margin_top(6);
        placeholder.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        placeholder.set_widget_name("scm-placeholder");
        let message_scroll = gtk4::ScrolledWindow::builder()
            .child(&message)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(34)
            .max_content_height(130)
            .build();
        let counter = gtk4::Label::new(None);
        counter.add_css_class("scm-counter");
        counter.set_halign(gtk4::Align::End);
        counter.set_valign(gtk4::Align::End);
        counter.set_margin_end(6);
        counter.set_margin_bottom(4);
        counter.set_can_target(false);
        let message_box = gtk4::Overlay::new();
        message_box.add_css_class("scm-message-frame");
        message_box.set_child(Some(&message_scroll));
        message_box.add_overlay(&placeholder);
        message_box.add_overlay(&counter);

        // Commit split button.
        let commit = gtk4::Button::new();
        let commit_label = gtk4::Box::new(Orientation::Horizontal, 6);
        commit_label.set_halign(gtk4::Align::Center);
        commit_label.append(&gtk4::Image::from_icon_name("object-select-symbolic"));
        commit_label.append(&gtk4::Label::new(Some("Commit")));
        commit.set_child(Some(&commit_label));
        commit.set_hexpand(true);
        commit.add_css_class("suggested-action");
        commit.set_widget_name("scm-commit");
        commit.set_sensitive(false);
        let commit_menu = gtk4::MenuButton::new();
        commit_menu.set_icon_name("pan-down-symbolic");
        commit_menu.add_css_class("suggested-action");
        commit_menu.set_widget_name("scm-commit-menu");
        commit_menu.set_tooltip_text(Some("More commit actions"));
        let cmenu = gio::Menu::new();
        let key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
        cmenu.append(Some(&format!("Commit ({key})")), Some("scm.commit"));
        cmenu.append(Some("Commit (Amend)"), Some("scm.amend"));
        cmenu.append(Some("Commit & Push"), Some("scm.commit-push"));
        cmenu.append(Some("Commit & Sync"), Some("scm.commit-sync"));
        commit_menu.set_menu_model(Some(&cmenu));
        let split = gtk4::Box::new(Orientation::Horizontal, 0);
        split.add_css_class("linked");
        split.add_css_class("commit-split");
        split.append(&commit);
        split.append(&commit_menu);

        let groups = gtk4::Box::new(Orientation::Vertical, 2);
        groups.add_css_class("scm-groups");
        let groups_scroll = gtk4::ScrolledWindow::builder()
            .child(&groups)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .build();

        let content = gtk4::Box::new(Orientation::Vertical, 8);
        content.append(&branch_row);
        content.append(&error);
        content.append(&message_box);
        content.append(&split);
        content.append(&groups_scroll);
        content.set_visible(false);

        let state = gtk4::Label::builder().wrap(true).xalign(0.0).build();
        state.add_css_class("dim-label");
        state.add_css_class("scm-state");
        state.set_widget_name("scm-state");
        state.set_label("Loading…");

        let root = gtk4::Box::new(Orientation::Vertical, 8);
        root.add_css_class("scm-panel");
        root.append(&head);
        root.append(&state);
        root.append(&content);

        let this = Rc::new(ScmPanel {
            root,
            app: app.weak(),
            workspace,
            dir: RefCell::default(),
            repo: RefCell::default(),
            request: Cell::new(0),
            busy: Cell::new(false),
            state,
            content,
            branch,
            upstream,
            sync,
            spinner,
            message,
            placeholder,
            counter,
            commit,
            commit_menu,
            error,
            error_label,
            error_detail,
            run_in_terminal,
            error_op: Cell::new(None),
            groups,
            tree: Cell::new(tree),
            folded: RefCell::default(),
            monitors: RefCell::default(),
            monitored: RefCell::default(),
            monitor_timer: RefCell::default(),
            on_count: RefCell::default(),
            on_reveal: RefCell::default(),
            shown_rows: RefCell::default(),
            clear_message: Cell::new(false),
        });
        this.connect(&commit_icon, &refresh, &view_toggle, &dismiss);
        this
    }

    fn connect(self: &Rc<Self>, commit_icon: &gtk4::Button, refresh: &gtk4::Button, view: &gtk4::ToggleButton, dismiss: &gtk4::Button) {
        let weak = Rc::downgrade(self);
        let with = move |f: fn(&Rc<ScmPanel>)| {
            let weak = weak.clone();
            move || {
                if let Some(p) = weak.upgrade() {
                    f(&p);
                }
            }
        };
        let f = with(|p| p.commit_now(false, None));
        self.commit.connect_clicked(move |_| f());
        let f = with(|p| p.commit_now(false, None));
        commit_icon.connect_clicked(move |_| f());
        let f = with(|p| p.refresh());
        refresh.connect_clicked(move |_| f());
        let f = with(|p| p.remote(RemoteOp::Sync));
        self.sync.connect_clicked(move |_| f());
        let f = with(|p| p.error.set_visible(false));
        dismiss.connect_clicked(move |_| f());
        let f = with(|p| p.run_error_in_terminal());
        self.run_in_terminal.connect_clicked(move |_| f());
        {
            let weak = Rc::downgrade(self);
            view.connect_toggled(move |b| {
                if let Some(p) = weak.upgrade() {
                    p.tree.set(b.is_active());
                    p.show_repo();
                }
            });
        }
        // Menu actions.
        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, f: PanelAction| {
            let a = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(p) = weak.upgrade() {
                    f(&p);
                }
            });
            actions.add_action(&a);
        };
        add("commit", Box::new(|p| p.commit_now(false, None)));
        add("amend", Box::new(|p| p.commit_now(true, None)));
        add("commit-push", Box::new(|p| p.commit_now(false, Some(RemoteOp::Push))));
        add("commit-sync", Box::new(|p| p.commit_now(false, Some(RemoteOp::Sync))));
        add("pull", Box::new(|p| p.remote(RemoteOp::Pull)));
        add("push", Box::new(|p| p.remote(RemoteOp::Push)));
        add("fetch", Box::new(|p| p.remote(RemoteOp::Fetch)));
        add(
            "stash",
            Box::new(|p| p.with_top(|top| Box::new(move || scm::stash(&top, false).map(|_| "Stashed changes".into())))),
        );
        add(
            "stash-pop",
            Box::new(|p| p.with_top(|top| Box::new(move || scm::stash(&top, true).map(|_| "Applied the latest stash".into())))),
        );
        add("undo", Box::new(|p| p.undo_last_commit()));
        self.root.insert_action_group("scm", Some(&actions));
        // Message box: placeholder, length hint, commit key.
        {
            let weak = Rc::downgrade(self);
            self.message.buffer().connect_changed(move |b| {
                if let Some(p) = weak.upgrade() {
                    let text = b.text(&b.start_iter(), &b.end_iter(), true);
                    p.placeholder.set_visible(text.is_empty());
                    let first = text.lines().next().map_or(0, |l| l.chars().count());
                    p.counter.set_label(&if first > 50 { first.to_string() } else { String::new() });
                    p.counter.remove_css_class("warning");
                    if first > 72 {
                        p.counter.add_css_class("warning");
                    }
                    p.sync_commit_button();
                }
            });
            let keys = gtk4::EventControllerKey::new();
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, mods| {
                let primary = mods.contains(super::primary_mask());
                if primary && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                    if let Some(p) = weak.upgrade() {
                        p.commit_now(false, None);
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.message.add_controller(keys);
        }
    }

    /// The panel header shows `count` (None: no repository) as a badge.
    pub fn set_on_count(&self, f: impl Fn(Option<usize>) + 'static) {
        self.on_count.replace(Some(Box::new(f)));
    }

    pub fn set_on_reveal(&self, f: impl Fn(&Path) + 'static) {
        self.on_reveal.replace(Some(Box::new(f)));
    }

    /// Run a command by name, as the command palette does. The status may
    /// still be loading: then wait for it first.
    pub fn run_named(self: &Rc<Self>, name: &str) {
        if self.repo.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let name = name.to_string();
            let tries = Cell::new(0);
            glib::timeout_add_local(Duration::from_millis(100), move || {
                let Some(p) = weak.upgrade() else { return glib::ControlFlow::Break };
                tries.set(tries.get() + 1);
                if p.repo.borrow().is_some() {
                    p.run_named(&name);
                    return glib::ControlFlow::Break;
                }
                if tries.get() > 50 {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
            return;
        }
        match name {
            "commit" => self.commit_now(false, None),
            "stage-all" => {
                let rels: Vec<String> = self
                    .repo
                    .borrow()
                    .as_ref()
                    .map(|r| r.group(Group::Changes).map(|e| e.rel.clone()).collect())
                    .unwrap_or_default();
                if !rels.is_empty() {
                    self.stage(rels);
                }
            }
            "pull" => self.remote(RemoteOp::Pull),
            "push" => self.remote(RemoteOp::Push),
            _ => {}
        }
    }

    pub fn focus_message(&self) {
        if self.message.is_mapped() {
            self.message.grab_focus();
        } else {
            let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
            let h = handler.clone();
            let id = self.message.connect_map(move |m| {
                if let Some(id) = h.take() {
                    m.disconnect(id);
                }
                m.grab_focus();
            });
            handler.set(Some(id));
        }
    }

    pub fn set_root(self: &Rc<Self>, dir: &Path) {
        let changed = self.dir.borrow().as_deref() != Some(dir);
        if changed {
            self.dir.replace(Some(dir.to_path_buf()));
        }
        self.refresh();
    }

    pub fn set_tree(self: &Rc<Self>, tree: bool) {
        self.tree.set(tree);
        self.show_repo();
    }

    /// Read the status again (on a worker); a newer request wins.
    pub fn refresh(self: &Rc<Self>) {
        let Some(dir) = self.dir.borrow().clone() else { return };
        let request = self.request.get().wrapping_add(1);
        self.request.set(request);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || scm::status(&dir)).await;
            let Some(p) = weak.upgrade().filter(|p| p.request.get() == request) else {
                return;
            };
            match result {
                Ok(Ok(repo)) => {
                    // Rebuilding identical rows dismisses their open context menus.
                    if p.repo.borrow().as_ref() == Some(&repo) {
                        return;
                    }
                    p.watch(&repo.top);
                    p.repo.replace(Some(repo));
                    p.show_repo();
                }
                Ok(Err(e)) => p.show_state(&e.message),
                Err(_) => p.show_state("Git was interrupted."),
            }
        });
    }

    fn show_state(&self, text: &str) {
        self.repo.replace(None);
        self.state.set_label(text);
        self.state.set_visible(true);
        self.content.set_visible(false);
        if let Some(f) = self.on_count.borrow().as_ref() {
            f(None);
        }
    }

    fn show_repo(self: &Rc<Self>) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        self.state.set_visible(false);
        self.content.set_visible(true);
        let branch = repo.branch.clone().unwrap_or_else(|| "detached HEAD".into());
        self.branch.set_label(&branch);
        self.upstream
            .set_label(&repo.upstream.as_ref().map(|u| format!("→ {u}")).unwrap_or_default());
        let ab = ahead_behind(&repo);
        self.sync.set_label(if ab.is_empty() { "Sync" } else { &ab });
        self.sync.set_visible(repo.upstream.is_some() || repo.ahead > 0);
        self.placeholder.set_label(&placeholder(repo.branch.as_deref()));
        while let Some(c) = self.groups.first_child() {
            self.groups.remove(&c);
        }
        for g in [Group::Merge, Group::Staged, Group::Changes] {
            let entries: Vec<Entry> = repo.group(g).cloned().collect();
            if !entries.is_empty() {
                self.groups.append(&self.group(g, entries));
            }
        }
        if repo.entries.is_empty() {
            let empty = gtk4::Box::new(Orientation::Vertical, 6);
            empty.add_css_class("scm-empty");
            empty.set_widget_name("scm-empty");
            let icon = gtk4::Image::from_icon_name("emblem-ok-symbolic");
            icon.set_pixel_size(32);
            icon.add_css_class("success");
            let title = gtk4::Label::new(Some("No changes"));
            title.add_css_class("heading");
            let sub = gtk4::Label::new(Some(&format!("Working tree matches HEAD on {branch}.")));
            sub.add_css_class("dim-label");
            sub.set_wrap(true);
            empty.append(&icon);
            empty.append(&title);
            empty.append(&sub);
            self.groups.append(&empty);
        }
        self.shown_rows
            .replace(repo.entries.iter().map(|e| (e.rel.clone(), e.group)).collect());
        self.sync_commit_button();
        if let Some(f) = self.on_count.borrow().as_ref() {
            f(Some(repo.change_count()));
        }
    }

    fn message_text(&self) -> String {
        let b = self.message.buffer();
        b.text(&b.start_iter(), &b.end_iter(), true).to_string()
    }

    fn sync_commit_button(&self) {
        let repo = self.repo.borrow();
        let has_changes = repo
            .as_ref()
            .is_some_and(|r| r.group(Group::Merge).next().is_none() && (r.group(Group::Staged).next().is_some() || !r.entries.is_empty()));
        let ok = has_changes && !self.message_text().trim().is_empty() && !self.busy.get();
        self.commit.set_sensitive(ok);
        self.commit_menu.set_sensitive(!self.busy.get());
    }

    /// One group: a header (fold, title, count, bulk actions) and its rows.
    fn group(self: &Rc<Self>, g: Group, entries: Vec<Entry>) -> gtk4::Box {
        let open = !self.folded.borrow().contains(&g);
        let chevron = gtk4::Image::from_icon_name("pan-down-symbolic");
        chevron.add_css_class("scm-chevron");
        if !open {
            chevron.add_css_class("folded");
        }
        let title = gtk4::Label::builder().label(group_title(g)).xalign(0.0).hexpand(true).build();
        let count = gtk4::Label::new(Some(&entries.len().to_string()));
        count.add_css_class("scm-count");
        let head_inner = gtk4::Box::new(Orientation::Horizontal, 4);
        head_inner.append(&chevron);
        head_inner.append(&title);
        let fold = gtk4::Button::new();
        fold.set_child(Some(&head_inner));
        fold.add_css_class("flat");
        fold.add_css_class("scm-group-head");
        fold.set_hexpand(true);
        let bulk = gtk4::Box::new(Orientation::Horizontal, 0);
        bulk.add_css_class("scm-actions");
        let rels: Vec<String> = entries.iter().map(|e| e.rel.clone()).collect();
        match g {
            Group::Staged => {
                let b = icon_button("list-remove-symbolic", "Unstage All Changes", "scm-unstage-all");
                let weak = Rc::downgrade(self);
                let rels = rels.clone();
                b.connect_clicked(move |_| {
                    if let Some(p) = weak.upgrade() {
                        p.unstage(rels.clone());
                    }
                });
                bulk.append(&b);
            }
            _ => {
                let d = icon_button("edit-undo-symbolic", "Discard All Changes", "scm-discard-all");
                let weak = Rc::downgrade(self);
                let all = entries.clone();
                d.connect_clicked(move |_| {
                    if let Some(p) = weak.upgrade() {
                        p.discard(all.clone());
                    }
                });
                bulk.append(&d);
                let s = icon_button("list-add-symbolic", "Stage All Changes", "scm-stage-all");
                let weak = Rc::downgrade(self);
                let rels = rels.clone();
                s.connect_clicked(move |_| {
                    if let Some(p) = weak.upgrade() {
                        p.stage(rels.clone());
                    }
                });
                bulk.append(&s);
            }
        }
        let head = gtk4::Box::new(Orientation::Horizontal, 2);
        head.add_css_class("scm-group-row");
        head.append(&fold);
        head.append(&bulk);
        head.append(&count);

        let list = gtk4::ListBox::new();
        list.add_css_class("scm-list");
        list.set_selection_mode(gtk4::SelectionMode::Single);
        list.update_property(&[gtk4::accessible::Property::Label(group_title(g))]);
        let mut last_dir: Option<String> = None;
        for e in &entries {
            let dir = Path::new(&e.rel)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if self.tree.get() && Some(&dir) != last_dir.as_ref() && !dir.is_empty() {
                let folder = gtk4::Label::builder().label(&dir).xalign(0.0).build();
                folder.add_css_class("scm-folder");
                let r = gtk4::ListBoxRow::new();
                r.set_child(Some(&folder));
                r.set_activatable(false);
                r.set_selectable(false);
                list.append(&r);
            }
            last_dir = Some(dir.clone());
            list.append(&self.row(e, &dir));
        }
        {
            let weak = Rc::downgrade(self);
            let entries = entries.clone();
            let keys = gtk4::EventControllerKey::new();
            let l = list.downgrade();
            keys.connect_key_pressed(move |_, key, _, _| {
                let (Some(p), Some(list)) = (weak.upgrade(), l.upgrade()) else {
                    return glib::Propagation::Proceed;
                };
                let Some(row) = list.selected_row() else {
                    return glib::Propagation::Proceed;
                };
                let name = row.child().map(|c| c.widget_name().to_string()).unwrap_or_default();
                let Some(e) = entries.iter().find(|e| name == format!("scm-row-{}", e.rel)) else {
                    return glib::Propagation::Proceed;
                };
                match key {
                    gdk::Key::Return | gdk::Key::KP_Enter => p.open(e, Open::Pin),
                    gdk::Key::space => p.toggle_stage(e),
                    gdk::Key::Delete => p.discard(vec![e.clone()]),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            });
            list.add_controller(keys);
        }
        let reveal = gtk4::Revealer::builder().child(&list).reveal_child(open).build();
        super::motion::reveal(&reveal, gtk4::RevealerTransitionType::SlideDown);
        {
            let weak = Rc::downgrade(self);
            let (r, c) = (reveal.downgrade(), chevron.downgrade());
            fold.connect_clicked(move |_| {
                let (Some(p), Some(r), Some(c)) = (weak.upgrade(), r.upgrade(), c.upgrade()) else {
                    return;
                };
                let open = !r.reveals_child();
                r.set_reveal_child(open);
                if open {
                    p.folded.borrow_mut().remove(&g);
                    c.remove_css_class("folded");
                } else {
                    p.folded.borrow_mut().insert(g);
                    c.add_css_class("folded");
                }
            });
        }
        let section = gtk4::Box::new(Orientation::Vertical, 0);
        section.add_css_class("scm-group");
        section.set_widget_name(group_name(g));
        section.append(&head);
        section.append(&reveal);
        section
    }

    /// One file: icon, name, folder, hover actions, status letter.
    fn row(self: &Rc<Self>, e: &Entry, dir: &str) -> gtk4::ListBoxRow {
        let (icon_name, class) = super::file_icons::for_path(&e.path, false);
        let icon = gtk4::Image::from_icon_name(icon_name);
        icon.add_css_class("file-icon");
        icon.add_css_class(class);
        let name = gtk4::Label::builder()
            .label(e.path.file_name().unwrap_or_default().to_string_lossy())
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .build();
        name.add_css_class("scm-name");
        if e.mark == Mark::Deleted {
            name.add_css_class("scm-deleted");
        }
        let folder = gtk4::Label::builder()
            .label(if self.tree.get() { "" } else { dir })
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::Start)
            .build();
        folder.add_css_class("dim-label");
        folder.add_css_class("scm-dir");
        let actions = gtk4::Box::new(Orientation::Horizontal, 0);
        actions.add_css_class("scm-actions");
        let open_file = icon_button("document-open-symbolic", "Open File", "scm-open-file");
        actions.append(&open_file);
        let discard = (e.group != Group::Staged).then(|| icon_button("edit-undo-symbolic", "Discard Changes", "scm-discard"));
        if let Some(d) = &discard {
            actions.append(d);
        }
        let toggle = if e.group == Group::Staged {
            icon_button("list-remove-symbolic", "Unstage Changes", "scm-unstage")
        } else {
            icon_button("list-add-symbolic", "Stage Changes", "scm-stage")
        };
        actions.append(&toggle);
        let mark = gtk4::Label::new(Some(e.mark.letter()));
        mark.add_css_class("git-mark");
        mark.add_css_class(e.mark.css_class());
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        line.add_css_class("scm-row");
        line.set_widget_name(&format!("scm-row-{}", e.rel));
        for w in [
            icon.upcast_ref::<gtk4::Widget>(),
            name.upcast_ref(),
            folder.upcast_ref(),
            actions.upcast_ref(),
            mark.upcast_ref(),
        ] {
            line.append(w);
        }
        line.set_tooltip_text(Some(&format!("{} · {}", e.rel, group_title(e.group))));
        {
            let shown = self.shown_rows.borrow();
            if !shown.is_empty() && !shown.contains(&(e.rel.clone(), e.group)) {
                super::motion::enter(&line, &self.groups);
            }
        }
        let row = gtk4::ListBoxRow::new();
        row.set_child(Some(&line));
        // Clicks: one = preview, two = keep; right = menu.
        {
            let weak = Rc::downgrade(self);
            let e2 = e.clone();
            let click = gtk4::GestureClick::new();
            click.connect_released(move |g, n, _, _| {
                // (Clicks on the hover buttons are claimed by the buttons.)
                let _ = g;
                if let Some(p) = weak.upgrade() {
                    p.open(&e2, if n >= 2 { Open::Pin } else { Open::Preview });
                }
            });
            line.add_controller(click);
            let menu = gtk4::GestureClick::new();
            menu.set_button(3);
            let weak = Rc::downgrade(self);
            let e3 = e.clone();
            menu.connect_pressed(move |g, _, x, y| {
                if let (Some(p), Some(w)) = (weak.upgrade(), g.widget()) {
                    p.context_menu(&w, &e3, x, y);
                }
            });
            line.add_controller(menu);
        }
        {
            let weak = Rc::downgrade(self);
            let path = e.path.clone();
            open_file.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.open_file(&path);
                }
            });
        }
        if let Some(discard) = discard {
            let weak = Rc::downgrade(self);
            let e2 = e.clone();
            discard.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.discard(vec![e2.clone()]);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let e2 = e.clone();
            toggle.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.toggle_stage(&e2);
                }
            });
        }
        row
    }

    fn context_menu(self: &Rc<Self>, at: &gtk4::Widget, e: &Entry, x: f64, y: f64) {
        let pop = gtk4::Popover::new();
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let items = gtk4::Box::new(Orientation::Vertical, 0);
        let add = |label: &str, f: PanelAction| {
            let b = gtk4::Button::with_label(label);
            b.add_css_class("flat");
            b.set_halign(gtk4::Align::Fill);
            if let Some(l) = b.child().and_downcast::<gtk4::Label>() {
                l.set_xalign(0.0);
            }
            let weak = Rc::downgrade(self);
            let p2 = pop.downgrade();
            b.connect_clicked(move |_| {
                if let Some(p) = p2.upgrade() {
                    p.popdown();
                }
                if let Some(s) = weak.upgrade() {
                    f(&s);
                }
            });
            items.append(&b);
        };
        let (e1, e2, e3, e4, e5, e6) = (e.clone(), e.clone(), e.clone(), e.clone(), e.clone(), e.clone());
        add("Open Changes", Box::new(move |p| p.open(&e1, Open::Pin)));
        add("Open File", Box::new(move |p| p.open_file(&e2.path)));
        add(
            if e.group == Group::Staged {
                "Unstage Changes"
            } else {
                "Stage Changes"
            },
            Box::new(move |p| p.toggle_stage(&e3)),
        );
        if e.group != Group::Staged {
            add("Discard Changes", Box::new(move |p| p.discard(vec![e4.clone()])));
        }
        add(
            "Reveal in Explorer",
            Box::new(move |p| {
                if let Some(f) = p.on_reveal.borrow().as_ref() {
                    f(&e6.path);
                }
            }),
        );
        add(
            "Copy Path",
            Box::new(move |_| {
                if let Some(d) = gdk::Display::default() {
                    d.clipboard().set_text(&e5.path.to_string_lossy());
                }
            }),
        );
        pop.set_child(Some(&items));
        pop.set_parent(at);
        pop.connect_closed(super::motion::unparent_closed_popover);
        pop.popup();
    }

    fn app(&self) -> Option<AppRc> {
        self.app.upgrade()
    }

    fn open(&self, e: &Entry, how: Open) {
        let (Some(app), Some(top)) = (self.app(), self.repo.borrow().as_ref().map(|r| r.top.clone())) else {
            return;
        };
        editor::open_diff(&app, self.workspace, e, &top, how, false);
    }

    fn open_file(&self, path: &Path) {
        let Some(app) = self.app() else { return };
        let Some(pane) = app.inner.borrow().state.workspace(self.workspace).map(|w| w.focused()) else {
            return;
        };
        let target = super::links::FileTarget {
            path: path.to_path_buf(),
            location: None,
        };
        editor::open(&app, pane, target, Open::Pin, true);
    }

    fn top(&self) -> Option<PathBuf> {
        self.repo.borrow().as_ref().map(|r| r.top.clone())
    }

    fn with_top(self: &Rc<Self>, job: impl FnOnce(PathBuf) -> Job) {
        if let Some(top) = self.top() {
            self.run(job(top), None);
        }
    }

    fn toggle_stage(self: &Rc<Self>, e: &Entry) {
        if e.group == Group::Staged {
            self.unstage(vec![e.rel.clone()]);
        } else {
            self.stage(vec![e.rel.clone()]);
        }
    }

    fn stage(self: &Rc<Self>, rels: Vec<String>) {
        self.with_top(|top| {
            Box::new(move || {
                let r: Vec<&str> = rels.iter().map(String::as_str).collect();
                scm::stage(&top, &r).map(|_| String::new())
            })
        });
    }

    fn unstage(self: &Rc<Self>, rels: Vec<String>) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        self.run(
            Box::new(move || {
                let r: Vec<&str> = rels.iter().map(String::as_str).collect();
                scm::unstage(&repo, &r).map(|_| String::new())
            }),
            None,
        );
    }

    /// Throw away changes: tracked files are restored, untracked ones go to
    /// the Trash. Asks first unless `[git] confirm_discard` is off.
    fn discard(self: &Rc<Self>, entries: Vec<Entry>) {
        let Some(app) = self.app() else { return };
        if entries.is_empty() {
            return;
        }
        let confirm = app.inner.borrow().config.git.confirm_discard;
        let weak = Rc::downgrade(self);
        let go = {
            let entries = entries.clone();
            move || {
                let Some(p) = weak.upgrade() else { return };
                let Some(top) = p.top() else { return };
                let mut untracked = Vec::new();
                let mut tracked = Vec::new();
                for e in &entries {
                    if e.mark == Mark::Untracked {
                        untracked.push(e.path.clone());
                    } else {
                        tracked.push(e.rel.clone());
                    }
                }
                for path in untracked {
                    if let Err(err) = gio::File::for_path(&path).trash(gio::Cancellable::NONE) {
                        if let Some(app) = p.app() {
                            app.toast(&format!("Could not move {} to the Trash: {err}", path.display()));
                        }
                    }
                }
                p.run(
                    Box::new(move || {
                        if tracked.is_empty() {
                            return Ok(String::new());
                        }
                        let r: Vec<&str> = tracked.iter().map(String::as_str).collect();
                        scm::discard(&top, &r).map(|_| String::new())
                    }),
                    None,
                );
            }
        };
        if !confirm {
            go();
            return;
        }
        let (heading, body, verb) = match entries.as_slice() {
            [e] if e.mark == Mark::Untracked => (
                format!("Move {} to the Trash?", e.rel),
                "It is not tracked by git.".to_string(),
                "Move to Trash",
            ),
            [e] => (
                format!("Discard changes in {}?", e.rel),
                "This can't be undone.".to_string(),
                "Discard",
            ),
            many => (
                format!("Discard changes in {} files?", many.len()),
                "Untracked files go to the Trash. Other changes can't be undone.".to_string(),
                "Discard All",
            ),
        };
        super::dialogs::confirm(&app, &heading, &body, verb, go);
    }

    /// Commit the staged changes (all changes when nothing is staged and
    /// smart commit allows it), then push or sync if asked.
    fn commit_now(self: &Rc<Self>, amend: bool, then: Option<RemoteOp>) {
        self.commit_with(amend, then, false);
    }

    /// `stage_all_ok`: the user already agreed to stage everything.
    fn commit_with(self: &Rc<Self>, amend: bool, then: Option<RemoteOp>, stage_all_ok: bool) {
        let Some(app) = self.app() else { return };
        let Some(repo) = self.repo.borrow().clone() else { return };
        if self.busy.get() {
            return;
        }
        let message = self.message_text();
        if !amend && message.trim().is_empty() {
            self.focus_message();
            return;
        }
        if repo.group(Group::Merge).next().is_some() {
            app.toast("Resolve the merge conflicts first.");
            return;
        }
        let nothing_staged = repo.group(Group::Staged).next().is_none();
        if !amend && nothing_staged && !stage_all_ok {
            if repo.entries.is_empty() {
                app.toast("There are no changes to commit.");
                return;
            }
            let smart = app.inner.borrow().config.git.smart_commit.clone();
            match smart.as_str() {
                "never" => {
                    app.toast("There are no staged changes to commit.");
                    return;
                }
                "always" => {}
                _ => {
                    self.ask_smart_commit(then);
                    return;
                }
            }
        }
        let stage_all = !amend && nothing_staged;
        let top = repo.top.clone();
        let staged = if stage_all {
            repo.change_count()
        } else {
            repo.group(Group::Staged).count()
        };
        self.run(
            Box::new(move || {
                if stage_all {
                    scm::stage(&top, &["."])?;
                }
                let sha = scm::commit(&top, &message, amend)?;
                let mut note = if amend {
                    format!("Amended the last commit · {sha}")
                } else {
                    format!("Committed {staged} file{} · {sha}", if staged == 1 { "" } else { "s" })
                };
                if let Some(op) = then {
                    scm::remote(&top, op)?;
                    note.push_str(if op == RemoteOp::Push { " · pushed" } else { " · synced" });
                }
                Ok(note)
            }),
            then,
        );
        self.clear_message.set(true);
    }

    fn ask_smart_commit(self: &Rc<Self>, then: Option<RemoteOp>) {
        let Some(app) = self.app() else { return };
        let d = adw::AlertDialog::new(
            Some("Stage all changes and commit?"),
            Some("There are no staged changes. oxishell can stage all changes and commit them directly."),
        );
        d.set_widget_name("scm-smart-dialog");
        d.add_response("cancel", "Cancel");
        d.add_response("always", "Always");
        d.add_response("stage", "Stage All & Commit");
        d.set_response_appearance("stage", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("stage"));
        d.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        d.connect_response(None, move |_, r| {
            let (Some(p), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                return;
            };
            if r == "always" {
                app.inner.borrow_mut().config.git.smart_commit = "always".into();
                app.save_config();
            }
            if r == "always" || r == "stage" {
                p.commit_with(false, then, true);
            }
        });
        d.present(Some(&app.window));
    }

    fn remote(self: &Rc<Self>, op: RemoteOp) {
        let Some(top) = self.top() else { return };
        self.run(
            Box::new(move || {
                scm::remote(&top, op).map(|_| match op {
                    RemoteOp::Pull => "Pulled".into(),
                    RemoteOp::Push => "Pushed".into(),
                    RemoteOp::Fetch => "Fetched".into(),
                    RemoteOp::Sync => "Synced with upstream".into(),
                })
            }),
            Some(op),
        );
    }

    fn undo_last_commit(self: &Rc<Self>) {
        let Some(app) = self.app() else { return };
        let weak = Rc::downgrade(self);
        super::dialogs::confirm(
            &app,
            "Undo the last commit?",
            "Its changes stay staged, so you can commit them again.",
            "Undo Commit",
            move || {
                if let Some(p) = weak.upgrade() {
                    p.with_top(|top| Box::new(move || scm::undo_last_commit(&top).map(|_| "Undid the last commit".into())));
                }
            },
        );
    }

    /// Run a git write on a worker: spinner while it runs, a toast with its
    /// note on success, the error card on failure, then refresh.
    fn run(self: &Rc<Self>, job: Job, op: Option<RemoteOp>) {
        self.busy.set(true);
        self.spinner.set_visible(true);
        self.spinner.start();
        self.sync.set_sensitive(false);
        self.sync_commit_button();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(job).await;
            let Some(p) = weak.upgrade() else { return };
            p.busy.set(false);
            p.spinner.stop();
            p.spinner.set_visible(false);
            p.sync.set_sensitive(true);
            match result {
                Ok(Ok(note)) => {
                    if p.clear_message.get() {
                        p.message.buffer().set_text("");
                    }
                    p.error.set_visible(false);
                    if let (false, Some(app)) = (note.is_empty(), p.app()) {
                        app.toast(&note);
                    }
                }
                Ok(Err(e)) => p.show_error(op, &e),
                Err(_) => p.show_error(
                    op,
                    &GitError {
                        message: "Git was interrupted.".into(),
                        detail: String::new(),
                        needs_terminal: false,
                    },
                ),
            }
            // A failed commit keeps the message for another try.
            p.clear_message.set(false);
            p.sync_commit_button();
            if let Some(app) = p.app() {
                editor::git_changed(&app);
            }
            p.refresh();
        });
    }

    /// Show a failed command under the branch line; offer the terminal when
    /// git wanted a password.
    pub fn show_error(&self, op: Option<RemoteOp>, e: &GitError) {
        self.error_label.set_label(&e.message);
        self.error_detail.set_label(e.detail.trim());
        self.error_detail.parent().inspect(|w| w.set_visible(!e.detail.trim().is_empty()));
        self.error_op.set(op.filter(|_| e.needs_terminal));
        self.run_in_terminal.set_visible(e.needs_terminal && op.is_some());
        self.error.set_visible(true);
        super::motion::once(&self.error, "scm-error-in", 180);
    }

    fn run_error_in_terminal(&self) {
        let (Some(app), Some(op), Some(top)) = (self.app(), self.error_op.get(), self.top()) else {
            return;
        };
        match app.new_tab(Some(self.workspace), Some(top)) {
            Ok((_, pane)) => {
                if let Some(p) = app.inner.borrow().panes.get(&pane) {
                    p.send_input(format!("{}\n", scm::command_line(op)).as_bytes());
                }
                self.error.set_visible(false);
            }
            Err(e) => app.toast(&e),
        }
    }

    /// Watch git's index, HEAD and refs, so commits and checkouts made in a
    /// terminal show up (inotify on Linux, FSEvents/kqueue on macOS, via GIO).
    fn watch(self: &Rc<Self>, top: &Path) {
        if self.monitored.borrow().as_deref() == Some(top) {
            return;
        }
        self.monitored.replace(Some(top.to_path_buf()));
        let mut monitors = Vec::new();
        let git_dir = {
            let dot = top.join(".git");
            if dot.is_dir() {
                dot
            } else {
                // A worktree or submodule: `.git` is a file naming the real folder.
                std::fs::read_to_string(&dot)
                    .ok()
                    .and_then(|s| s.strip_prefix("gitdir:").map(|p| top.join(p.trim())))
                    .unwrap_or(dot)
            }
        };
        for (path, dir) in [("index", false), ("HEAD", false), ("refs", true)] {
            let file = gio::File::for_path(git_dir.join(path));
            let m = if dir {
                file.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            } else {
                file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            };
            let Ok(m) = m else { continue };
            let weak = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, _| {
                let Some(p) = weak.upgrade() else { return };
                if let Some(t) = p.monitor_timer.take() {
                    t.remove();
                }
                let weak = Rc::downgrade(&p);
                let t = glib::timeout_add_local_once(MONITOR_DELAY, move || {
                    if let Some(p) = weak.upgrade() {
                        p.monitor_timer.take();
                        if !p.busy.get() {
                            p.refresh();
                            if let Some(app) = p.app() {
                                editor::git_changed(&app);
                            }
                        }
                    }
                });
                p.monitor_timer.replace(Some(t));
            });
            monitors.push(m);
        }
        self.monitors.replace(monitors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_names_the_key_and_branch() {
        let key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
        assert_eq!(placeholder(Some("main")), format!("Message ({key} to commit on 'main')"));
        assert_eq!(placeholder(None), format!("Message ({key} to commit)"));
    }

    #[test]
    fn ahead_behind_reads_like_vs_code() {
        let r = |a, b| Repo {
            ahead: a,
            behind: b,
            ..Repo::default()
        };
        assert_eq!(ahead_behind(&r(0, 0)), "");
        assert_eq!(ahead_behind(&r(2, 0)), "↑2");
        assert_eq!(ahead_behind(&r(2, 1)), "↑2 ↓1");
        assert_eq!(ahead_behind(&r(0, 3)), "↓3");
    }
}
