//! The project explorer beside a workspace's terminals: the tree (`file_tree.rs`),
//! "Find files", and what can be done with a file. Files open from it as editor
//! tabs in the workspace's tab bar (`editor.rs`).
//!
//! Linux and macOS differ in three places: the trash (`trash.rs`), showing a file
//! in the file manager, and ⌘⌫ besides Delete (`file_tree.rs`).

use super::editor;
use super::file_tree::{marked, Action, FileTree, GitMarks};
use super::links::FileTarget;
use super::AppRc;
use crate::agents::AgentState;
use crate::model::{PaneId, WorkspaceId};
use crate::{filetree, gitfiles, project_search};
use gtk4::prelude::*;
use gtk4::{gio, glib, Orientation};
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Disk events are gathered this long before git is asked again, and at least
/// [`GIT_INTERVAL`] passes between two such questions.
const GIT_DELAY: Duration = Duration::from_millis(400);
const GIT_INTERVAL: Duration = Duration::from_secs(2);
/// How long a search reuses the list of the project's files.
const FILES_FRESH: Duration = Duration::from_secs(10);
/// "Show in File Manager", as the platform calls it.
const REVEAL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else {
    "Show in File Manager"
};

/// `line` from a few characters before the first match of `query`, with
/// "…" where the start was cut.
fn around_match(line: &str, query: &str) -> String {
    const BEFORE: usize = 16;
    let Some((at, _)) = crate::project_search::match_range(line, query) else {
        return line.to_string();
    };
    let lead = line[..at].chars().count();
    if lead <= BEFORE {
        return line.to_string();
    }
    let start = line.char_indices().nth(lead - BEFORE).map_or(0, |(i, _)| i);
    format!("…{}", &line[start..])
}

/// Keep the tree's selection on the file tab shown in the active workspace.
pub(super) fn follow_shown(app: &AppRc) {
    let Some(wid) = app.inner.borrow().state.active else { return };
    let Some(panel) = app.file_panels.borrow().get(&wid).cloned() else {
        return;
    };
    let shown = panel.docs.shown().map(|d| d.path.clone());
    panel.follow(shown.as_deref());
}

fn header_label() -> gtk4::Label {
    gtk4::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::Middle)
        .build()
}

fn header_button(icon_name: &str, tooltip: &str, name: &str) -> gtk4::Button {
    let button = gtk4::Button::builder().icon_name(icon_name).tooltip_text(tooltip).build();
    button.set_widget_name(name);
    button.add_css_class("flat");
    button.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    button
}

type Navigate = Box<dyn FnOnce(&Rc<Panel>)>;
type MenuAction = Box<dyn Fn(&Rc<Panel>, &AppRc)>;
/// A project's root, its files, and when they were listed.
type Listed = (PathBuf, Arc<Vec<PathBuf>>, Instant);

/// The project explorer beside a workspace's terminals, and the workspace's
/// open files (shown as editor tabs in its tab bar, see `editor.rs`).
pub(super) struct Panel {
    pub split: gtk4::Paned,
    pub terminal_area: gtk4::Overlay,
    panel: gtk4::Box,
    /// Fades the panel in and out. Its region of the split is fixed, so the
    /// terminal resizes once instead of reflowing on every animation frame.
    reveal: gtk4::Revealer,
    /// The project's folder and branch, above the tree.
    project: gtk4::Label,
    branch: gtk4::Label,
    tree: Rc<FileTree>,
    pub(super) git: Rc<GitMarks>,
    git_request: Cell<u64>,
    git_timer: RefCell<Option<glib::SourceId>>,
    git_asked: Cell<Option<Instant>>,
    /// Git's index and HEAD, for commits and checkouts made in a terminal.
    git_monitors: RefCell<Vec<gio::FileMonitor>>,
    cwd: RefCell<Option<PathBuf>>,
    root: RefCell<Option<PathBuf>>,
    root_request: Cell<u64>,
    /// The project folder is being looked up.
    loading: Cell<bool>,
    positioned: Cell<bool>,
    /// Open files of this workspace.
    pub(super) docs: Rc<editor::Docs>,
    /// "Find files": names filter the tree, "In files" lists matching lines.
    search: gtk4::SearchEntry,
    contents: gtk4::ToggleButton,
    /// "tree" or "results".
    body: gtk4::Stack,
    /// "names" or "lines".
    results: gtk4::Stack,
    results_note: gtk4::Label,
    matches: Rc<FileTree>,
    lines: gtk4::ListBox,
    /// What each row of `lines` opens: (path, line). A file's own row has no line.
    hits: RefCell<Vec<(PathBuf, Option<u32>)>>,
    /// What Enter in the search box opens.
    best: RefCell<Option<(PathBuf, Option<u32>)>>,
    search_request: Cell<u64>,
    /// The project's files, when they were listed, and for which root.
    files: RefCell<Option<Listed>>,
    collapse: gtk4::Button,
    /// "explorer" or "scm".
    pages: gtk4::Stack,
    pub(super) scm: Rc<super::scm_panel::ScmPanel>,
    switch_explorer: gtk4::ToggleButton,
    switch_scm: gtk4::ToggleButton,
    badge: gtk4::Label,
}

impl Panel {
    pub fn new(app: &AppRc, workspace: WorkspaceId, page: &gtk4::Box) -> Rc<Self> {
        // Explorer | Source Control, with the change count on the second.
        // The names shorten when zoomed text does not fit, so the buttons beside
        // them stay in the window.
        let name = |text| {
            gtk4::Label::builder()
                .label(text)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .build()
        };
        let switch_explorer = gtk4::ToggleButton::new();
        let ex_box = gtk4::Box::new(Orientation::Horizontal, 6);
        ex_box.set_halign(gtk4::Align::Center);
        ex_box.append(&gtk4::Image::from_icon_name("folder-symbolic"));
        ex_box.append(&name("Explorer"));
        switch_explorer.set_child(Some(&ex_box));
        switch_explorer.set_widget_name("panel-switch-explorer");
        switch_explorer.set_tooltip_text(Some("Project Explorer"));
        let switch_scm = gtk4::ToggleButton::new();
        let badge = gtk4::Label::new(None);
        badge.add_css_class("scm-badge");
        badge.set_widget_name("scm-badge");
        badge.set_visible(false);
        let sc_box = gtk4::Box::new(Orientation::Horizontal, 6);
        sc_box.set_halign(gtk4::Align::Center);
        sc_box.append(&gtk4::Image::from_icon_name(super::icons::resolve(super::icons::BRANCH)));
        sc_box.append(&name("Source Control"));
        sc_box.append(&badge);
        switch_scm.set_child(Some(&sc_box));
        switch_scm.set_widget_name("panel-switch-scm");
        switch_scm.set_tooltip_text(Some(&crate::config::with_shortcut("Source Control", "source-control")));
        switch_scm.set_group(Some(&switch_explorer));
        switch_explorer.set_active(true);
        for b in [&switch_explorer, &switch_scm] {
            b.add_css_class("flat");
            b.set_focus_on_click(false);
        }
        let switch_buttons = gtk4::Box::new(Orientation::Horizontal, 0);
        switch_buttons.set_homogeneous(true);
        switch_buttons.append(&switch_explorer);
        switch_buttons.append(&switch_scm);
        let title = super::motion::segmented(&switch_buttons, &switch_explorer);
        title.add_css_class("panel-switch");
        title.set_hexpand(true);
        let close = header_button("window-close-symbolic", "Close Explorer", "project-close");
        let header = gtk4::Box::new(Orientation::Horizontal, 2);
        header.append(&title);
        header.append(&close);

        // One field: "Find files", with "In files" for searching their text.
        let search = gtk4::SearchEntry::builder()
            .placeholder_text("Find files")
            .hexpand(true)
            .width_chars(4)
            .build();
        search.set_widget_name("project-find");
        search.update_property(&[gtk4::accessible::Property::Label("Find files")]);
        let contents = gtk4::ToggleButton::with_label("In files");
        contents.set_widget_name("project-find-contents");
        contents.set_tooltip_text(Some("Search the text in files"));
        contents.add_css_class("flat");
        contents.add_css_class("find-in-files");
        contents.set_can_shrink(true);
        contents.set_focus_on_click(false);
        contents.set_valign(gtk4::Align::Center);
        let find = gtk4::Box::new(Orientation::Horizontal, 0);
        find.add_css_class("project-find");
        find.append(&search);
        find.append(&contents);

        // The project: its folder, its branch, and what to add to it.
        let project = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        project.set_widget_name("project-title");
        project.add_css_class("project-title");
        let branch_icon = gtk4::Image::from_icon_name(super::icons::resolve(super::icons::BRANCH));
        let branch = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .build();
        branch.set_widget_name("project-branch");
        let branch_box = gtk4::Box::new(Orientation::Horizontal, 3);
        branch_box.add_css_class("project-branch");
        branch_box.append(&branch_icon);
        branch_box.append(&branch);
        branch_box.set_hexpand(true);
        branch_box.set_opacity(0.0);
        let new_file = header_button("document-new-symbolic", "New File", "project-new-file");
        let new_folder = header_button("folder-new-symbolic", "New Folder", "project-new-folder");
        let collapse = header_button("pan-up-symbolic", "Collapse All Folders", "project-collapse");
        let project_row = gtk4::Box::new(Orientation::Horizontal, 0);
        project_row.add_css_class("project-row");
        project_row.append(&project);
        project_row.append(&branch_box);
        for b in [&new_file, &new_folder, &collapse] {
            b.set_valign(gtk4::Align::Center);
            project_row.append(b);
        }

        let git = Rc::new(GitMarks::default());
        let tree = FileTree::new("project-tree", "Project files and folders", &git, false);
        let tree_page = gtk4::Box::new(Orientation::Vertical, 0);
        tree_page.append(&project_row);
        tree_page.append(&tree.root);

        let matches = FileTree::new("project-matches", "Files found", &git, true);
        let lines = gtk4::ListBox::new();
        lines.set_widget_name("project-lines");
        lines.add_css_class("project-results");
        lines.set_selection_mode(gtk4::SelectionMode::Browse);
        lines.set_activate_on_single_click(true);
        let lines_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&lines)
            .build();
        let results = gtk4::Stack::new();
        results.add_named(&matches.root, Some("names"));
        results.add_named(&lines_scroll, Some("lines"));
        let results_note = gtk4::Label::builder().xalign(0.0).wrap(true).build();
        results_note.add_css_class("project-results-note");
        let results_page = gtk4::Box::new(Orientation::Vertical, 0);
        results_page.set_widget_name("project-results");
        results_page.append(&results_note);
        results_page.append(&results);
        let body = gtk4::Stack::new();
        super::motion::crossfade(&body);
        body.add_named(&tree_page, Some("tree"));
        body.add_named(&results_page, Some("results"));

        let explorer_page = gtk4::Box::new(Orientation::Vertical, 0);
        explorer_page.append(&find);
        explorer_page.append(&body);
        let scm = super::scm_panel::ScmPanel::new(app, workspace);
        let pages = gtk4::Stack::new();
        super::motion::crossfade(&pages);
        pages.set_vexpand(true);
        pages.add_named(&explorer_page, Some("explorer"));
        pages.add_named(&scm.root, Some("scm"));

        let panel = gtk4::Box::new(Orientation::Vertical, 0);
        panel.add_css_class("project-files");
        panel.set_size_request(156, -1);
        super::zoom::attach_scroll(app, &panel);
        panel.append(&header);
        panel.append(&pages);

        let terminal_area = gtk4::Overlay::new();
        terminal_area.set_child(Some(page));
        let split = gtk4::Paned::new(Orientation::Horizontal);
        split.set_start_child(Some(&terminal_area));
        let reveal = gtk4::Revealer::builder().child(&panel).visible(false).build();
        super::motion::reveal(&reveal, gtk4::RevealerTransitionType::Crossfade);
        // Leave the split once faded out, so the terminal takes the whole width.
        reveal.connect_child_revealed_notify(|r| {
            if !r.reveals_child() && !r.is_child_revealed() {
                r.set_visible(false);
            }
        });
        split.set_end_child(Some(&reveal));
        split.set_resize_start_child(true);
        split.set_resize_end_child(true);
        // Never narrower than its buttons need (more when zoomed): the terminals
        // give way instead.
        split.set_shrink_end_child(false);

        let this = Rc::new(Self {
            split,
            terminal_area,
            panel,
            reveal,
            project,
            branch,
            tree,
            git,
            git_request: Cell::new(0),
            git_timer: RefCell::default(),
            git_asked: Cell::new(None),
            git_monitors: RefCell::default(),
            cwd: RefCell::new(None),
            root: RefCell::new(None),
            root_request: Cell::new(0),
            loading: Cell::new(false),
            positioned: Cell::new(false),
            docs: Rc::default(),
            search,
            contents,
            body,
            results,
            results_note,
            matches,
            lines,
            hits: RefCell::default(),
            best: RefCell::default(),
            search_request: Cell::new(0),
            files: RefCell::new(None),
            collapse,
            pages,
            scm,
            switch_explorer,
            switch_scm,
            badge,
        });
        this.connect(app, workspace, &close, [&new_file, &new_folder]);
        this
    }

    fn connect(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, close: &gtk4::Button, new: [&gtk4::Button; 2]) {
        self.connect_find(app, workspace);
        for tree in [&self.tree, &self.matches] {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            let own = Rc::downgrade(tree);
            tree.set_on_action(move |action| {
                if let (Some(panel), Some(app), Some(tree)) = (weak.upgrade(), app_weak.upgrade(), own.upgrade()) {
                    panel.act(&app, workspace, &tree, action);
                }
            });
        }
        for (button, folder) in new.into_iter().zip([false, true]) {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                let Some(panel) = weak.upgrade() else { return };
                let Some(root) = panel.root.borrow().clone() else { return };
                panel.tree.begin_new(&panel.tree.target_dir(&root), folder);
            });
        }
        // "Reveal in Explorer" from the Source Control page.
        {
            let weak = Rc::downgrade(self);
            self.scm.set_on_reveal(move |path| {
                if let Some(panel) = weak.upgrade() {
                    panel.show_page("explorer");
                    panel.search.set_text("");
                    panel.tree.reveal(path);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            self.switch_scm.connect_toggled(move |b| {
                let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                    return;
                };
                let page = if b.is_active() { "scm" } else { "explorer" };
                panel.pages.set_visible_child_name(page);
                if b.is_active() {
                    if let Some(dir) = panel.root.borrow().clone().or_else(|| pane_cwd(&app, workspace)) {
                        panel.scm.set_root(&dir);
                    }
                }
            });
            let badge = self.badge.downgrade();
            self.scm.set_on_count(move |count| {
                if let Some(b) = badge.upgrade() {
                    b.set_label(&count.unwrap_or(0).to_string());
                    b.set_visible(count.is_some_and(|c| c > 0));
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.collapse.connect_clicked(move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.tree.collapse_all();
                }
            });
        }
        let hide = {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            move || {
                let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                    return;
                };
                for list in [&panel.tree.list, &panel.matches.list] {
                    stop_scrolling(list);
                }
                panel.reveal.set_reveal_child(false);
                // Back to what the workspace shows: a file tab or a terminal.
                if let Some(doc) = panel.docs.shown() {
                    doc.focus();
                } else if let Some(pane) = panel_pane(&app, workspace) {
                    app.focus_pane(pane);
                }
            }
        };
        let on_close = hide.clone();
        close.connect_clicked(move |_| on_close());
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                hide();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.panel.add_controller(keys);
    }

    /// Do what the user asked for in a tree.
    fn act(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, tree: &Rc<FileTree>, action: Action) {
        match action {
            Action::Open { path, pin } => {
                let how = if pin { editor::Open::Pin } else { editor::Open::Preview };
                self.open_file(app, workspace, path, None, how, false);
            }
            Action::FocusEditor => {
                if let Some(doc) = self.docs.shown() {
                    doc.focus();
                }
            }
            Action::Menu { path, folder, x, y } => self.row_menu(app, workspace, tree, &path, folder, x, y),
            Action::Send { path, folder } => send_to_agent(app, workspace, &path, folder),
            Action::Trash { path } => self.trash(app, workspace, &path),
            Action::Create { dir, name, folder } => {
                let weak = Rc::downgrade(self);
                let (app, tree) = (app.clone(), tree.clone());
                glib::spawn_future_local(async move {
                    let made = gio::spawn_blocking(move || filetree::create(&dir, &name, folder)).await;
                    let Some(panel) = weak.upgrade() else { return };
                    match made.unwrap_or_else(|_| Err("Couldn't create it".into())) {
                        Ok(path) => {
                            tree.edit_done(&path);
                            panel.disk_changed();
                            if !folder {
                                panel.open_file(&app, workspace, path, None, editor::Open::Pin, true);
                            }
                        }
                        Err(problem) => {
                            tree.cancel_edit();
                            app.toast(&problem);
                        }
                    }
                });
            }
            Action::Rename { path, name } => self.rename(app, workspace, tree, path, name),
            Action::Reload => {
                self.files.take();
                self.tree.reload();
                self.refresh_git_if_shown();
                self.find();
            }
            Action::DiskChanged => self.disk_changed(),
            Action::Listed => {
                // Put there by `open_explorer` until the list had rows.
                if self.collapse.has_focus() {
                    self.tree.list.grab_focus();
                }
            }
            Action::Say(text) => app.toast(&text),
        }
    }

    fn open_file(&self, app: &AppRc, workspace: WorkspaceId, path: PathBuf, line: Option<u32>, how: editor::Open, focus: bool) {
        if let Some(pane) = panel_pane(app, workspace) {
            let target = FileTarget {
                path,
                location: line.map(|l| (l, None)),
            };
            editor::open(app, pane, target, how, focus);
        }
    }

    /// Run `next` once no open file under `path` has unsaved edits. False (with
    /// a message) if they cannot be saved now.
    fn when_saved(self: &Rc<Self>, app: &AppRc, path: &Path, what: &str, next: impl FnOnce(&Rc<Self>) + 'static) -> bool {
        let Some(name) = self.docs.unsaved_in(path) else {
            next(self);
            return true;
        };
        let started = self.after_autosave(next);
        if !started {
            app.toast(&format!("{name} has unsaved edits. Save it before you {what} it."));
        }
        started
    }

    fn rename(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, tree: &Rc<FileTree>, path: PathBuf, name: String) {
        let (app_now, tree_now) = (app.clone(), tree.clone());
        let from = path.clone();
        let started = self.when_saved(app, &path, "rename", move |panel| {
            let weak = Rc::downgrade(panel);
            glib::spawn_future_local(async move {
                let old = from.clone();
                let renamed = gio::spawn_blocking(move || filetree::rename(&old, &name)).await;
                let Some(panel) = weak.upgrade() else { return };
                match renamed.unwrap_or_else(|_| Err("Couldn't rename it".into())) {
                    Ok(to) => {
                        tree_now.edit_done(&to);
                        editor::path_moved(&app_now, workspace, &from, &to);
                        panel.disk_changed();
                        // A renamed search result is read from disk again.
                        panel.files.take();
                        panel.find();
                    }
                    Err(problem) => {
                        tree_now.cancel_edit();
                        app_now.toast(&problem);
                    }
                }
            });
        });
        if !started {
            tree.cancel_edit();
        }
    }

    /// Move `path` to the trash, with Undo in the message about it.
    fn trash(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, path: &Path) {
        let app_now = app.clone();
        let target = path.to_path_buf();
        self.when_saved(app, path, "delete", move |panel| {
            let weak = Rc::downgrade(panel);
            glib::spawn_future_local(async move {
                let old = target.clone();
                let done = gio::spawn_blocking(move || crate::trash::trash(&old)).await;
                let Some(panel) = weak.upgrade() else { return };
                let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let item = match done.unwrap_or_else(|_| Err("interrupted".into())) {
                    Ok(item) => item,
                    Err(err) => {
                        app_now.toast(&format!("Couldn't move {name} to the Trash: {err}"));
                        return;
                    }
                };
                panel.tree.removed(&target);
                editor::path_removed(&app_now, workspace, &target);
                panel.disk_changed();
                panel.files.take();
                panel.find();
                let toast = adw::Toast::builder()
                    .title(glib::markup_escape_text(&format!("{name} moved to Trash")).as_str())
                    .timeout(8)
                    .build();
                if item.can_restore() {
                    toast.set_button_label(Some("Undo"));
                    let weak = Rc::downgrade(&panel);
                    let app = app_now.weak();
                    toast.connect_button_clicked(move |_| {
                        let (item, target) = (item.clone(), target.clone());
                        let (weak, app) = (weak.clone(), app.clone());
                        glib::spawn_future_local(async move {
                            let restored = gio::spawn_blocking(move || item.restore()).await;
                            let (Some(panel), Some(app)) = (weak.upgrade(), app.upgrade()) else {
                                return;
                            };
                            match restored.unwrap_or_else(|_| Err("Couldn't restore it".into())) {
                                Ok(()) => {
                                    panel.tree.reload();
                                    panel.tree.reveal(&target);
                                    panel.disk_changed();
                                    panel.files.take();
                                    panel.find();
                                }
                                Err(problem) => app.toast(&problem),
                            }
                        });
                    });
                }
                app_now.toasts.add_toast(toast);
            });
        });
    }

    /// Files changed: ask git again soon, but not for every event.
    fn disk_changed(self: &Rc<Self>) {
        if self.git_timer.borrow().is_some() {
            return;
        }
        let since = self.git_asked.get().map_or(GIT_INTERVAL, |t| t.elapsed());
        let wait = GIT_INTERVAL.saturating_sub(since).max(GIT_DELAY);
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(wait, move || {
            if let Some(panel) = weak.upgrade() {
                panel.git_timer.take();
                panel.refresh_git_if_shown();
            }
        });
        self.git_timer.replace(Some(timer));
    }

    /// Watch git's index and HEAD (inotify on Linux, kqueue/FSEvents on macOS).
    fn watch_git(self: &Rc<Self>, root: &Path) {
        let dir = gitfiles::git_dir(root);
        let monitors = ["index", "HEAD"]
            .iter()
            .filter_map(|name| {
                let monitor = gio::File::for_path(dir.join(name))
                    .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                    .ok()?;
                let weak = Rc::downgrade(self);
                monitor.connect_changed(move |_, _, _, _| {
                    if let Some(panel) = weak.upgrade() {
                        panel.disk_changed();
                    }
                });
                Some(monitor)
            })
            .collect();
        self.git_monitors.replace(monitors);
    }

    fn connect_find(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId) {
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.find();
            }
        });
        let weak = Rc::downgrade(self);
        self.contents.connect_toggled(move |b| {
            if let Some(panel) = weak.upgrade() {
                panel
                    .search
                    .set_placeholder_text(Some(if b.is_active() { "Search in files" } else { "Find files" }));
                panel.find();
            }
        });
        // Esc clears the search, then hands the keys back to the tree (where
        // Esc closes the explorer).
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |s| {
            if let Some(panel) = weak.upgrade() {
                if s.text().is_empty() {
                    panel.tree.list.grab_focus();
                } else {
                    s.set_text("");
                }
            }
        });
        // Enter in the box opens the best result as a preview; ↓ goes to the results.
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        self.search.connect_activate(move |_| {
            if let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                let best = panel.best.borrow().clone();
                if let Some((path, line)) = best {
                    panel.open_file(&app, workspace, path, line, editor::Open::Preview, false);
                }
            }
        });
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let down = key == gtk4::gdk::Key::Down && (mods & gtk4::accelerator_get_default_mod_mask()).is_empty();
            match weak.upgrade() {
                Some(panel) if down => {
                    if panel.body.visible_child_name().as_deref() != Some("results") {
                        panel.tree.list.grab_focus();
                    } else if panel.contents.is_active() {
                        panel.lines.child_focus(gtk4::DirectionType::TabForward);
                    } else {
                        panel.matches.list.grab_focus();
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.search.add_controller(keys);
        // A click (or Enter on a row) previews; a double click keeps the tab.
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        self.lines.connect_row_activated(move |_, row| {
            if let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                panel.open_hit(&app, workspace, row.index(), editor::Open::Preview, false);
            }
        });
        let click = gtk4::GestureClick::new();
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        click.connect_pressed(move |_, n, _, y| {
            let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                return;
            };
            if n == 2 {
                if let Some(row) = panel.lines.row_at_y(y as i32) {
                    let index = row.index();
                    glib::idle_add_local_once(move || panel.open_hit(&app, workspace, index, editor::Open::Pin, true));
                }
            }
        });
        self.lines.add_controller(click);
    }

    /// Search the project for the "Find files" text: names or contents. An
    /// empty box shows the tree again.
    fn find(self: &Rc<Self>) {
        let request = self.search_request.get().wrapping_add(1);
        self.search_request.set(request);
        let query = self.search.text().trim().to_string();
        let Some(root) = self.root.borrow().clone() else { return };
        if query.is_empty() {
            self.best.take();
            self.body.set_visible_child_name("tree");
            return;
        }
        let contents = self.contents.is_active();
        let cached = self
            .files
            .borrow()
            .as_ref()
            .filter(|(r, _, listed)| *r == root && listed.elapsed() < FILES_FRESH)
            .map(|(_, files, listed)| (files.clone(), *listed));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let search_root = root.clone();
            let q = query.clone();
            let result = gio::spawn_blocking(move || {
                let (files, listed) = cached.unwrap_or_else(|| (Arc::new(project_search::project_files(&search_root)), Instant::now()));
                let found = if contents {
                    Found::Lines(project_search::find_contents(&search_root, &files, &q))
                } else {
                    let hits = project_search::find_names(&files, &q);
                    Found::Names {
                        tree: filetree::match_tree(&files, &hits),
                        hits,
                    }
                };
                (files, listed, found)
            })
            .await;
            let Some(panel) = weak.upgrade().filter(|p| p.search_request.get() == request) else {
                return;
            };
            let Ok((files, listed, found)) = result else { return };
            panel.files.replace(Some((root.clone(), files, listed)));
            match found {
                Found::Names { tree, hits } => {
                    panel.best.replace(hits.first().map(|p| (root.join(p), None)));
                    panel.matches.show_matches(&root, &tree, &query);
                    panel.show_note(&match hits.len() {
                        0 => format!("No files named “{query}”"),
                        n if n >= project_search::MAX_HITS => format!("First {n} files"),
                        _ => String::new(),
                    });
                    panel.results.set_visible_child_name("names");
                }
                Found::Lines(hits) => {
                    panel.show_lines(&root, &query, hits);
                    panel.results.set_visible_child_name("lines");
                }
            }
            panel.body.set_visible_child_name("results");
        });
    }

    fn show_note(&self, note: &str) {
        self.results_note.set_label(note);
        self.results_note.set_visible(!note.is_empty());
    }

    /// Matching lines under the file they are in.
    fn show_lines(&self, root: &Path, query: &str, hits: Vec<project_search::ContentHit>) {
        self.lines.remove_all();
        let count = hits.len();
        let mut opens = Vec::new();
        let mut files = 0;
        for in_file in hits.chunk_by(|a, b| a.path == b.path) {
            files += 1;
            let rel = &in_file[0].path;
            let path = root.join(rel);
            let head = gtk4::Box::new(Orientation::Horizontal, 6);
            let (icon_name, class) = super::file_icons::for_path(rel, false);
            let icon = gtk4::Image::from_icon_name(icon_name);
            icon.add_css_class("file-icon");
            icon.add_css_class(class);
            head.append(&icon);
            let name = header_label();
            name.set_label(&rel.file_name().unwrap_or_default().to_string_lossy());
            head.append(&name);
            let dir = header_label();
            dir.set_label(&rel.parent().unwrap_or(Path::new("")).to_string_lossy());
            dir.set_hexpand(true);
            dir.add_css_class("project-result-sub");
            head.append(&dir);
            let badge = gtk4::Label::new(Some(&in_file.len().to_string()));
            badge.add_css_class("project-result-count");
            badge.set_valign(gtk4::Align::Center);
            head.append(&badge);
            self.add_line(&head, "project-result-file", &path);
            opens.push((path.clone(), None));
            for hit in in_file {
                let line = gtk4::Box::new(Orientation::Horizontal, 8);
                let number = gtk4::Label::builder()
                    .label(hit.line.to_string())
                    .xalign(1.0)
                    .width_chars(5)
                    .build();
                number.add_css_class("project-result-sub");
                number.add_css_class("monospace");
                line.append(&number);
                let text = header_label();
                text.add_css_class("monospace");
                text.add_css_class("project-result-text");
                // Start just before the match so it is never cut off.
                text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                text.set_markup(&marked(&around_match(&hit.text, query), query));
                line.append(&text);
                self.add_line(&line, "project-result-line", &path);
                opens.push((path.clone(), Some(hit.line)));
            }
        }
        self.show_note(&found_note(query, count, files));
        self.best.replace(opens.iter().find(|(_, line)| line.is_some()).cloned());
        self.hits.replace(opens);
    }

    fn add_line(&self, child: &gtk4::Box, class: &str, path: &Path) {
        let row = gtk4::ListBoxRow::builder().child(child).build();
        row.add_css_class(class);
        row.set_tooltip_text(Some(&path.to_string_lossy()));
        self.lines.append(&row);
    }

    /// Open row `index` of the matching lines.
    fn open_hit(&self, app: &AppRc, workspace: WorkspaceId, index: i32, how: editor::Open, focus: bool) {
        let hit = usize::try_from(index).ok().and_then(|i| self.hits.borrow().get(i).cloned());
        if let Some((path, line)) = hit {
            self.open_file(app, workspace, path, line, how, focus);
        }
    }

    /// Select the tree row of `path` (the file tab on screen) if its folder
    /// is open, so the tree shows which file you are in; nothing otherwise.
    pub(super) fn follow(&self, path: Option<&Path>) {
        if self.reveal.reveals_child() {
            self.tree.select(path);
        }
    }

    fn show(&self) {
        self.reveal.set_visible(true);
        self.reveal.set_reveal_child(true);
        let width = self.split.width();
        if width > 0 && !self.positioned.replace(true) {
            self.split.set_position(width - (width * 2 / 5).clamp(156, 360));
        }
    }

    /// Give the tree the focus if the explorer is open.
    pub(super) fn focus_tree(&self) {
        if self.reveal.reveals_child() {
            self.tree.list.grab_focus();
        }
    }

    /// Name the project above the tree.
    fn set_title(&self, root: Option<&Path>) {
        let name = root.map(|r| r.file_name().unwrap_or(r.as_os_str()).to_string_lossy().into_owned());
        self.project.set_label(name.as_deref().unwrap_or("Project"));
        self.project.set_tooltip_text(root.map(crate::meta::display_path).as_deref());
        if root.is_none() {
            self.set_branch(None);
        }
    }

    fn set_branch(&self, branch: Option<&str>) {
        self.branch.set_label(branch.unwrap_or_default());
        self.branch.set_tooltip_text(branch);
        if let Some(b) = self.branch.parent() {
            b.set_opacity(if branch.is_some() { 1.0 } else { 0.0 });
        }
    }

    /// Why the workspace cannot close yet: an open file has unsaved edits.
    pub(super) fn pending_edits(&self) -> Option<&'static str> {
        self.docs.pending_edits().map(|(_, message)| message)
    }

    /// Run `navigate` once autosave has written every open file's edits.
    /// False if autosave is off or cannot save them.
    pub(super) fn after_autosave(self: &Rc<Self>, navigate: impl FnOnce(&Rc<Self>) + 'static) -> bool {
        self.after_autosave_boxed(Box::new(navigate))
    }

    fn after_autosave_boxed(self: &Rc<Self>, navigate: Navigate) -> bool {
        let Some((doc, _)) = self.docs.pending_edits() else {
            navigate(self);
            return true;
        };
        let weak = Rc::downgrade(self);
        doc.after_autosave(Box::new(move || {
            if let Some(panel) = weak.upgrade() {
                // Another tab may still have edits: save it next.
                panel.after_autosave_boxed(navigate);
            }
        }))
    }

    pub(super) fn set_autosave(&self, delay: Option<Duration>) {
        self.docs.set_autosave(delay);
    }

    pub(super) fn flush_autosave(&self) {
        self.docs.flush_autosave();
    }

    /// Re-read the git status and branch of the explorer root (off the GTK
    /// thread) and repaint the letters on screen.
    fn refresh_git(self: &Rc<Self>) {
        let Some(root) = self.root.borrow().clone() else { return };
        let request = self.git_request.get().wrapping_add(1);
        self.git_request.set(request);
        self.git_asked.set(Some(Instant::now()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (status, branch) = gio::spawn_blocking(move || {
                let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
                (gitfiles::status(&root).rebase(&canonical, &root), gitfiles::branch(&root))
            })
            .await
            .unwrap_or_default();
            if let Some(panel) = weak.upgrade().filter(|p| p.git_request.get() == request) {
                panel.git.set(status);
                panel.set_branch(branch.as_deref());
                panel.docs.sync_edit_actions();
            }
        });
    }

    /// What can be done with an entry, at a point of the tree's list.
    #[allow(clippy::too_many_arguments)]
    fn row_menu(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, tree: &Rc<FileTree>, path: &Path, folder: bool, x: f64, y: f64) {
        tree.select(Some(path));
        let pop = gtk4::Popover::new();
        pop.set_has_arrow(false);
        pop.set_halign(gtk4::Align::Start);
        pop.add_css_class("file-menu");
        pop.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let items = gtk4::Box::new(Orientation::Vertical, 0);
        let item = |label: &str, key: &str, f: MenuAction| {
            let b = gtk4::Button::new();
            if key.is_empty() {
                b.set_label(label);
                if let Some(l) = b.child().and_downcast::<gtk4::Label>() {
                    l.set_xalign(0.0);
                }
            } else {
                let row = gtk4::Box::new(Orientation::Horizontal, 16);
                row.append(&gtk4::Label::builder().label(label).xalign(0.0).hexpand(true).build());
                let key = gtk4::Label::new(Some(key));
                key.add_css_class("dim-label");
                key.add_css_class("file-menu-key");
                row.append(&key);
                b.set_child(Some(&row));
            }
            b.add_css_class("flat");
            let name = label.trim_end_matches('…').to_lowercase().replace(' ', "-");
            b.set_widget_name(&format!("file-menu-{name}"));
            let p = pop.downgrade();
            let weak = Rc::downgrade(self);
            let app = app.weak();
            b.connect_clicked(move |_| {
                if let Some(p) = p.upgrade() {
                    p.popdown();
                }
                if let (Some(panel), Some(app)) = (weak.upgrade(), app.upgrade()) {
                    f(&panel, &app);
                }
            });
            items.append(&b);
        };
        let line = || {
            let s = gtk4::Separator::new(Orientation::Horizontal);
            items.append(&s);
        };
        let at = || path.to_path_buf();
        if folder {
            for (label, is_folder) in [("New File…", false), ("New Folder…", true)] {
                let (tree, dir) = (self.tree.clone(), at());
                item(
                    label,
                    "",
                    Box::new(move |panel, _| {
                        panel.search.set_text("");
                        // Once the menu has given the focus back.
                        let (tree, dir) = (tree.clone(), dir.clone());
                        glib::idle_add_local_once(move || tree.begin_new(&dir, is_folder));
                    }),
                );
            }
            line();
        } else if self.git.mark(path).is_some_and(|m| m != gitfiles::Mark::Deleted) {
            let target = at();
            item(
                "Open Changes",
                "",
                Box::new(move |_, app| {
                    if let Some(pane) = panel_pane(app, workspace) {
                        editor::open_changes_of(app, pane, &target, false, editor::Open::Preview);
                    }
                }),
            );
        }
        let target = at();
        item(
            "Send Path to Agent",
            "@",
            Box::new(move |_, app| send_to_agent(app, workspace, &target, folder)),
        );
        if folder {
            let target = at();
            item(
                "Open Terminal Here",
                "",
                Box::new(move |_, app| {
                    if let Err(err) = app.new_tab(Some(workspace), Some(target.clone())) {
                        app.toast(&err);
                    }
                }),
            );
        }
        line();
        let (own, target) = (tree.clone(), at());
        item(
            "Rename…",
            "F2",
            Box::new(move |_, _| {
                let (own, target) = (own.clone(), target.clone());
                glib::idle_add_local_once(move || own.begin_rename(&target));
            }),
        );
        let target = at();
        item(
            "Move to Trash",
            if cfg!(target_os = "macos") { "⌘⌫" } else { "Del" },
            Box::new(move |panel, app| panel.trash(app, workspace, &target)),
        );
        line();
        let target = at();
        item("Copy Path", "", Box::new(move |_, _| copy(&target)));
        let target = at();
        item(
            "Copy Relative Path",
            "",
            Box::new(move |panel, _| {
                let root = panel.root.borrow();
                let rel = root.as_ref().and_then(|r| target.strip_prefix(r).ok());
                copy(rel.unwrap_or(&target));
            }),
        );
        let target = at();
        item(REVEAL, "", Box::new(move |_, app| show_in_file_manager(app, &target)));
        pop.set_child(Some(&items));
        pop.set_parent(&tree.list);
        pop.connect_closed(super::motion::unparent_closed_popover);
        pop.popup();
    }

    /// Show the explorer ("explorer") or Source Control ("scm") page.
    pub(super) fn show_page(&self, page: &str) {
        if page == "scm" {
            self.switch_scm.set_active(true);
        } else {
            self.switch_explorer.set_active(true);
        }
    }

    /// Refresh git letters if the panel is on screen (after a change on disk, an
    /// agent's turn, or when the window comes back to the front). Hidden panels
    /// wait until they are opened.
    pub(super) fn refresh_git_if_shown(self: &Rc<Self>) {
        if (self.reveal.reveals_child() && self.reveal.is_mapped()) || self.docs.shown().is_some() {
            self.refresh_git();
        }
        if self.reveal.reveals_child() && self.switch_scm.is_active() {
            self.scm.refresh();
        }
    }

    /// Git state changed: repaint the explorer letters and the Source Control page.
    pub(super) fn git_changed(self: &Rc<Self>) {
        self.refresh_git_if_shown();
    }

    fn open_explorer(self: &Rc<Self>, cwd: Option<PathBuf>) {
        self.show();
        if !self.loading.get() && *self.cwd.borrow() == cwd && self.root.borrow().is_some() {
            self.tree.list.grab_focus();
            self.refresh_git();
            return;
        }
        let request = self.root_request.get().wrapping_add(1);
        self.root_request.set(request);
        self.cwd.replace(cwd.clone());
        let Some(cwd) = cwd else {
            self.root.take();
            self.git_monitors.take();
            self.set_title(None);
            self.tree.show_message("No working directory for this terminal");
            return;
        };
        self.loading.set(true);
        // The list takes no focus while it is empty, and Esc has to work.
        if self.root.borrow().is_none() {
            self.set_title(Some(&cwd));
            self.collapse.grab_focus();
        } else {
            self.tree.list.grab_focus();
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let root = gio::spawn_blocking(move || crate::compose::repo_root(&cwd)).await;
            let Some(panel) = weak.upgrade().filter(|p| p.root_request.get() == request) else {
                return;
            };
            panel.loading.set(false);
            let Ok(root) = root else {
                panel.root.take();
                panel.tree.show_message("Couldn't load project");
                return;
            };
            panel.set_title(Some(&root));
            if panel.root.borrow().as_ref() != Some(&root) {
                panel.root.replace(Some(root.clone()));
                panel.watch_git(&root);
                panel.tree.set_root(&root);
            }
            panel.refresh_git();
            // Text typed while the project was loading.
            if !panel.search.text().is_empty() {
                panel.find();
            }
        });
    }
}

/// Results of a search.
enum Found {
    Names { tree: Vec<filetree::Node>, hits: Vec<PathBuf> },
    Lines(Vec<project_search::ContentHit>),
}

/// "11 matches in 6 files".
fn found_note(query: &str, count: usize, files: usize) -> String {
    if count == 0 {
        return format!("Nothing contains “{query}”");
    }
    let first = if count >= project_search::MAX_HITS { "First " } else { "" };
    let matches = if count == 1 { "match" } else { "matches" };
    let files_word = if files == 1 { "file" } else { "files" };
    format!("{first}{count} {matches} in {files} {files_word}")
}

fn copy(path: &Path) {
    if let Some(display) = gtk4::gdk::Display::default() {
        display.clipboard().set_text(&path.to_string_lossy());
    }
}

/// Open the folder of `path` in the file manager, with `path` selected.
#[cfg(target_os = "macos")]
fn show_in_file_manager(app: &AppRc, path: &Path) {
    if let Err(err) = crate::platform::macos::reveal_in_finder(path) {
        app.toast(&format!("Couldn't open Finder: {err}"));
    }
}

/// Open the folder of `path` in the file manager, with `path` selected (over
/// D-Bus: `org.freedesktop.FileManager1` or the desktop portal).
#[cfg(not(target_os = "macos"))]
fn show_in_file_manager(app: &AppRc, path: &Path) {
    let weak = app.weak();
    let launcher = gtk4::FileLauncher::new(Some(&gio::File::for_path(path)));
    launcher.open_containing_folder(Some(&app.window), gio::Cancellable::NONE, move |result| {
        if let (Err(err), Some(app)) = (result, weak.upgrade()) {
            app.toast(&format!("Couldn't open the file manager: {err}"));
        }
    });
}

/// Type `@path` at the prompt of the workspace's agent: the one in the focused
/// pane, else the first one. Nothing is sent, so more can be added.
fn send_to_agent(app: &AppRc, workspace: WorkspaceId, path: &Path, folder: bool) {
    let result = (|| {
        let i = app.inner.borrow();
        let ws = i.state.workspace(workspace).ok_or("This workspace is closed")?;
        let pane = std::iter::once(ws.focused())
            .chain(ws.panes())
            .filter_map(|id| i.panes.get(&id))
            .find(|p| p.agent_id().is_some())
            .ok_or("No agent is running in this workspace")?;
        let agent = crate::agents::display_name(pane.agent_id().unwrap_or_default());
        // The answer to a question is often a single key: typing would give one.
        if pane.agent_state() == Some(AgentState::Waiting) {
            return Err(format!("{agent} is waiting for your answer"));
        }
        let text = filetree::agent_reference(path, folder, pane.cwd.as_deref())?;
        pane.type_input(&format!("{text} "));
        Ok(format!("Sent to {agent}: {}", text.trim_start_matches('@').trim_matches('"')))
    })();
    app.toast(&result.unwrap_or_else(|problem: String| problem));
}

/// GTK 4.14 can disconnect the scroll animation's frame-clock handler twice
/// during unmap. Stop at the current position before hiding the view.
fn stop_scrolling(view: &impl IsA<gtk4::Scrollable>) {
    for adjustment in [view.hadjustment(), view.vadjustment()].into_iter().flatten() {
        adjustment.set_value(adjustment.value());
    }
}

fn panel_pane(app: &AppRc, workspace: WorkspaceId) -> Option<PaneId> {
    app.inner.borrow().state.workspace(workspace).map(|w| w.focused())
}

fn pane_cwd(app: &AppRc, workspace: WorkspaceId) -> Option<PathBuf> {
    let i = app.inner.borrow();
    let pane = i.state.workspace(workspace)?.focused();
    i.panes.get(&pane)?.cwd.clone()
}

pub fn explore(app: &AppRc) {
    let workspace = app.inner.borrow().state.active;
    if let Some(workspace) = workspace {
        if let Some(panel) = app.file_panels.borrow().get(&workspace).cloned() {
            panel.open_explorer(pane_cwd(app, workspace));
        }
    }
}

/// Show the Source Control page of the active workspace's panel, with the
/// cursor in the commit message box.
pub fn show_source_control(app: &AppRc) {
    let Some(workspace) = app.inner.borrow().state.active else { return };
    let Some(panel) = app.file_panels.borrow().get(&workspace).cloned() else {
        return;
    };
    panel.open_explorer(pane_cwd(app, workspace));
    panel.show_page("scm");
    if let Some(dir) = panel.root.borrow().clone().or_else(|| pane_cwd(app, workspace)) {
        panel.scm.set_root(&dir);
    }
    panel.scm.focus_message();
}

/// Run a Source Control command (`commit`, `stage-all`, `pull`, `push`) on
/// the active workspace, showing its Source Control page.
pub fn scm_command(app: &AppRc, name: &str) {
    show_source_control(app);
    let Some(workspace) = app.inner.borrow().state.active else { return };
    let Some(panel) = app.file_panels.borrow().get(&workspace).cloned() else {
        return;
    };
    panel.scm.run_named(name);
}

/// Whether the keyboard focus is in the explorer of the active workspace.
pub fn has_focus(app: &AppRc) -> bool {
    let Some(focus) = gtk4::prelude::GtkWindowExt::focus(&app.window) else {
        return false;
    };
    let workspace = app.inner.borrow().state.active;
    let panels = app.file_panels.borrow();
    workspace
        .and_then(|id| panels.get(&id))
        .is_some_and(|p| focus.is_ancestor(&p.panel))
}

#[cfg(test)]
mod tests {
    #[test]
    fn content_results_start_just_before_the_match() {
        assert_eq!(super::around_match("let x = 1;", "x"), "let x = 1;");
        let long = "let seg = super::motion::segmented(&buttons, &linux);";
        assert_eq!(
            super::around_match(long, "segmented"),
            "… super::motion::segmented(&buttons, &linux);"
        );
        assert_eq!(super::around_match("no match here", "zzz"), "no match here");
    }
}
