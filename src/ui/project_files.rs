//! The project tree beside a workspace's terminals. Files open from it as
//! editor tabs in the workspace's tab bar (`editor.rs`).

use super::editor;
use super::links::FileTarget;
use super::AppRc;
use crate::gitfiles;
use crate::model::{PaneId, WorkspaceId};
use gtk4::prelude::*;
use gtk4::{gio, glib, Orientation};
use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    LinkedDirectory,
    File,
}

enum Item {
    Entry { path: PathBuf, kind: Kind },
    Message(String),
}

fn list_dir(dir: &Path) -> io::Result<Vec<Item>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let entry = item?;
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let path = entry.path();
        let kind = if file_type.is_dir() {
            Kind::Directory
        } else if file_type.is_symlink() && path.is_dir() {
            Kind::LinkedDirectory
        } else {
            Kind::File
        };
        entries.push((path, kind));
    }
    entries.sort_unstable_by(|(a, a_kind), (b, b_kind)| {
        (*a_kind == Kind::File)
            .cmp(&(*b_kind == Kind::File))
            .then_with(|| a.file_name().cmp(&b.file_name()))
    });
    Ok(entries.into_iter().map(|(path, kind)| Item::Entry { path, kind }).collect())
}

fn show_entries(store: &gio::ListStore, entries: Vec<Item>) {
    let entries: Vec<_> = entries.into_iter().map(glib::BoxedAnyObject::new).collect();
    store.splice(0, store.n_items(), &entries);
}

fn show_message(store: &gio::ListStore, message: impl Into<String>) {
    show_entries(store, vec![Item::Message(message.into())]);
}

fn show_directory(store: &gio::ListStore, entries: io::Result<Vec<Item>>) {
    match entries {
        Ok(entries) if entries.is_empty() => show_message(store, "Empty folder"),
        Ok(entries) => show_entries(store, entries),
        Err(err) => show_message(store, format!("Couldn't read folder: {err}")),
    }
}

fn child_model(item: &glib::Object) -> Option<gio::ListModel> {
    let item = item.downcast_ref::<glib::BoxedAnyObject>()?.borrow::<Item>();
    let Item::Entry {
        path,
        kind: Kind::Directory,
    } = &*item
    else {
        return None;
    };
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    show_message(&store, "Loading folder…");
    let dest = store.downgrade();
    let path = path.clone();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || {
            if !std::fs::symlink_metadata(&path)?.is_dir() {
                return Err(io::Error::other("This entry is no longer a folder"));
            }
            list_dir(&path)
        })
        .await;
        if let Some(store) = dest.upgrade() {
            show_directory(&store, result.unwrap_or_else(|_| Err(io::Error::other("Folder read interrupted"))));
        }
    });
    Some(store.upcast())
}

/// Git letters (M, A, U…) of the explorer rows on screen. Rows register their
/// letter label when bound, so a new status repaints only what is visible.
#[derive(Default)]
pub(super) struct GitMarks {
    status: RefCell<gitfiles::Status>,
    rows: RefCell<Vec<(glib::WeakRef<gtk4::Label>, PathBuf, bool)>>,
}

impl GitMarks {
    /// The git mark of `path`, if it has changes.
    pub(super) fn mark(&self, path: &Path) -> Option<gitfiles::Mark> {
        self.status.borrow().file(path)
    }

    /// The path (and whether it is a folder) of the explorer row holding `w`.
    fn path_at(&self, w: &gtk4::Widget) -> Option<(PathBuf, bool)> {
        let rows = self.rows.borrow();
        let mut cur = Some(w.clone());
        while let Some(c) = cur {
            for (label, path, folder) in rows.iter() {
                if label.upgrade().and_then(|l| l.parent()).as_ref() == Some(&c) {
                    return Some((path.clone(), *folder));
                }
            }
            cur = c.parent();
        }
        None
    }

    fn paint(&self, label: &gtk4::Label, path: &Path, folder: bool) {
        let status = self.status.borrow();
        for class in gitfiles::CSS_CLASSES.iter().chain(["git-folder"].iter()) {
            label.remove_css_class(class);
        }
        let (text, class) = match status.file(path) {
            Some(mark) => (mark.letter(), mark.css_class()),
            None if folder && status.folder_changed(path) => ("•", "git-folder"),
            None => ("", ""),
        };
        label.set_label(text);
        label.set_visible(!text.is_empty());
        if !class.is_empty() {
            label.add_css_class(class);
        }
    }

    fn bind(&self, label: &gtk4::Label, path: &Path, folder: bool) {
        self.unbind(label);
        self.rows.borrow_mut().push((label.downgrade(), path.to_path_buf(), folder));
        self.paint(label, path, folder);
    }

    fn unbind(&self, label: &gtk4::Label) {
        self.rows.borrow_mut().retain(|(w, _, _)| w.upgrade().is_some_and(|l| &l != label));
    }

    fn set(&self, status: gitfiles::Status) {
        if *self.status.borrow() == status {
            return;
        }
        self.status.replace(status);
        for (label, path, folder) in self.rows.borrow().iter() {
            if let Some(label) = label.upgrade() {
                self.paint(&label, path, *folder);
            }
        }
    }
}

fn tree_factory(marks: Rc<GitMarks>) -> gtk4::SignalListItemFactory {
    let factory = gtk4::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk4::ListItem>().unwrap();
        let row = gtk4::Box::new(Orientation::Horizontal, 6);
        let icon = gtk4::Image::new();
        icon.add_css_class("file-icon");
        row.append(&icon);
        let label = header_label();
        label.set_hexpand(true);
        row.append(&label);
        let mark = gtk4::Label::new(None);
        mark.add_css_class("git-mark");
        mark.set_visible(false);
        row.append(&mark);
        let expander = gtk4::TreeExpander::new();
        expander.set_child(Some(&row));
        item.set_child(Some(&expander));
    });
    let bind_marks = marks.clone();
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk4::ListItem>().unwrap();
        let row = item.item().and_downcast::<gtk4::TreeListRow>().unwrap();
        let entry = row.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let expander = item.child().and_downcast::<gtk4::TreeExpander>().unwrap();
        let children = expander.child().unwrap();
        let icon = children.first_child().and_downcast::<gtk4::Image>().unwrap();
        let label = icon.next_sibling().and_downcast::<gtk4::Label>().unwrap();
        let mark = children.last_child().and_downcast::<gtk4::Label>().unwrap();
        expander.set_list_row(Some(&row));
        let entry = entry.borrow::<Item>();
        match &*entry {
            Item::Entry { path, kind } => {
                label.set_label(&path.file_name().unwrap_or_default().to_string_lossy());
                label.remove_css_class("dim-label");
                let tooltip = if *kind == Kind::LinkedDirectory {
                    format!("{} (linked folder)", path.display())
                } else {
                    path.display().to_string()
                };
                label.set_tooltip_text(Some(&tooltip));
                let (name, class) = super::file_icons::for_path(path, *kind != Kind::File);
                icon.set_icon_name(Some(name));
                for c in super::file_icons::CLASSES {
                    icon.remove_css_class(c);
                }
                icon.add_css_class(class);
                icon.set_visible(true);
                bind_marks.bind(&mark, path, *kind != Kind::File);
                item.set_selectable(true);
                item.set_activatable(*kind != Kind::LinkedDirectory);
            }
            Item::Message(message) => {
                label.set_label(message);
                label.set_tooltip_text(Some(message));
                label.add_css_class("dim-label");
                icon.set_visible(false);
                bind_marks.unbind(&mark);
                mark.set_visible(false);
                item.set_selectable(false);
                item.set_activatable(false);
            }
        }
    });
    factory.connect_unbind(move |_, item| {
        let item = item.downcast_ref::<gtk4::ListItem>().unwrap();
        if let Some(expander) = item.child().and_downcast::<gtk4::TreeExpander>() {
            if let Some(mark) = expander.child().and_then(|c| c.last_child()).and_downcast::<gtk4::Label>() {
                marks.unbind(&mark);
            }
            expander.set_list_row(None);
        }
    });
    factory
}

/// `text` as markup with the first match of `query` marked.
fn marked(text: &str, query: &str) -> String {
    match crate::project_search::match_range(text, query) {
        Some((a, b)) => format!(
            "{}<span background=\"#4c8dff\" bgalpha=\"30%\">{}</span>{}",
            glib::markup_escape_text(&text[..a]),
            glib::markup_escape_text(&text[a..b]),
            glib::markup_escape_text(&text[b..])
        ),
        None => glib::markup_escape_text(text).to_string(),
    }
}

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

/// The project explorer beside a workspace's terminals, and the workspace's
/// open files (shown as editor tabs in its tab bar, see `editor.rs`).
pub(super) struct Panel {
    pub split: gtk4::Paned,
    pub terminal_area: gtk4::Overlay,
    panel: gtk4::Box,
    /// Fades the panel in and out. Its region of the split is fixed, so the
    /// terminal resizes once instead of reflowing on every animation frame.
    reveal: gtk4::Revealer,
    path_label: gtk4::Label,
    refresh: gtk4::Button,
    directory: gio::ListStore,
    tree: gtk4::TreeListModel,
    list: gtk4::ListView,
    pub(super) git: Rc<GitMarks>,
    git_request: Cell<u64>,
    cwd: RefCell<Option<PathBuf>>,
    root: RefCell<Option<PathBuf>>,
    root_request: Cell<u64>,
    positioned: Cell<bool>,
    /// The tree is being activated with Enter rather than a double click.
    key_activate: Cell<bool>,
    /// A double click kept a file: the editor takes the focus once the
    /// click is over (the row takes it back while handling the click).
    focus_after_click: Cell<bool>,
    /// Open files of this workspace.
    pub(super) docs: Rc<editor::Docs>,
    /// "Find files": by name or by contents, results in place of the tree.
    search: gtk4::SearchEntry,
    contents: gtk4::ToggleButton,
    body: gtk4::Stack,
    results: gtk4::ListBox,
    results_note: gtk4::Label,
    /// What each result row opens: (path, line).
    hits: RefCell<Vec<(PathBuf, Option<u32>)>>,
    search_request: Cell<u64>,
    /// The project's files, listed once per root until Refresh.
    files: RefCell<Option<(PathBuf, std::sync::Arc<Vec<PathBuf>>)>>,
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
        let switch_explorer = gtk4::ToggleButton::new();
        let ex_box = gtk4::Box::new(Orientation::Horizontal, 6);
        ex_box.set_halign(gtk4::Align::Center);
        ex_box.append(&gtk4::Image::from_icon_name("folder-symbolic"));
        ex_box.append(&gtk4::Label::new(Some("Explorer")));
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
        sc_box.append(&gtk4::Label::new(Some("Source Control")));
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
        let path_label = header_label();
        path_label.add_css_class("dim-label");
        path_label.add_css_class("monospace");
        path_label.add_css_class("project-file-path");
        let collapse = header_button("pan-up-symbolic", "Collapse All Folders", "project-collapse");
        let refresh = header_button("view-refresh-symbolic", "Refresh Project", "project-refresh");
        let close = header_button("window-close-symbolic", "Close Explorer", "project-close");
        let header = gtk4::Box::new(Orientation::Horizontal, 2);
        header.append(&title);
        header.append(&collapse);
        header.append(&refresh);
        header.append(&close);

        // Names / Contents and the "Find files" box.
        let names = gtk4::ToggleButton::with_label("Names");
        let contents = gtk4::ToggleButton::with_label("Contents");
        contents.set_group(Some(&names));
        names.set_active(true);
        names.set_widget_name("project-find-names");
        contents.set_widget_name("project-find-contents");
        for b in [&names, &contents] {
            b.add_css_class("flat");
            b.set_focus_on_click(false);
        }
        let mode_buttons = gtk4::Box::new(Orientation::Horizontal, 0);
        mode_buttons.set_homogeneous(true);
        mode_buttons.append(&names);
        mode_buttons.append(&contents);
        let mode = super::motion::segmented(&mode_buttons, &names);
        let search = gtk4::SearchEntry::builder().placeholder_text("Find files").build();
        search.set_widget_name("project-find");
        search.update_property(&[gtk4::accessible::Property::Label("Find files")]);
        let tools = gtk4::Box::new(Orientation::Vertical, 6);
        tools.add_css_class("project-tools");
        tools.append(&mode);
        tools.append(&search);

        let directory = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tree = gtk4::TreeListModel::new(directory.clone(), false, false, child_model);
        let selection = gtk4::SingleSelection::new(Some(tree.clone()));
        selection.set_autoselect(false);
        let git = Rc::new(GitMarks::default());
        let list = gtk4::ListView::new(Some(selection), Some(tree_factory(git.clone())));
        list.set_widget_name("project-tree");
        // A click selects (and `connect` previews); a double click or Enter activates.
        list.set_single_click_activate(false);
        list.update_property(&[gtk4::accessible::Property::Label("Project files and folders")]);
        let tree_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let results = gtk4::ListBox::new();
        results.set_widget_name("project-results");
        results.add_css_class("project-results");
        results.set_selection_mode(gtk4::SelectionMode::Browse);
        results.set_activate_on_single_click(true);
        let results_note = gtk4::Label::builder().xalign(0.0).wrap(true).build();
        results_note.add_css_class("dim-label");
        results_note.add_css_class("project-results-note");
        let results_box = gtk4::Box::new(Orientation::Vertical, 0);
        results_box.append(&results_note);
        results_box.append(&results);
        let results_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&results_box)
            .build();
        let body = gtk4::Stack::new();
        super::motion::crossfade(&body);
        body.add_named(&tree_scroll, Some("tree"));
        body.add_named(&results_scroll, Some("results"));

        let explorer_page = gtk4::Box::new(Orientation::Vertical, 0);
        explorer_page.append(&path_label);
        explorer_page.append(&tools);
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

        let this = Rc::new(Self {
            split,
            terminal_area,
            panel,
            reveal,
            path_label,
            refresh,
            directory,
            tree,
            list,
            git,
            git_request: Cell::new(0),
            cwd: RefCell::new(None),
            root: RefCell::new(None),
            root_request: Cell::new(0),
            positioned: Cell::new(false),
            key_activate: Cell::new(false),
            focus_after_click: Cell::new(false),
            docs: Rc::default(),
            search,
            contents,
            body,
            results,
            results_note,
            hits: RefCell::new(Vec::new()),
            search_request: Cell::new(0),
            files: RefCell::new(None),
            collapse,
            pages,
            scm,
            switch_explorer,
            switch_scm,
            badge,
        });
        this.connect(app, workspace, &close);
        this
    }

    fn connect(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, close: &gtk4::Button) {
        self.connect_find(app, workspace);
        // Right-click on a row: Open Changes (changed files), Copy Path.
        {
            let menu = gtk4::GestureClick::new();
            menu.set_button(3);
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            menu.connect_pressed(move |_, _, x, y| {
                let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                    return;
                };
                let Some(w) = panel.list.pick(x, y, gtk4::PickFlags::DEFAULT) else {
                    return;
                };
                let Some((path, folder)) = panel.git.path_at(&w) else { return };
                panel.row_menu(&app, workspace, &path, folder, x, y);
            });
            self.list.add_controller(menu);
        }
        // "Reveal in Explorer" from the Source Control page.
        {
            let weak = Rc::downgrade(self);
            self.scm.set_on_reveal(move |path| {
                if let Some(panel) = weak.upgrade() {
                    panel.show_page("explorer");
                    panel.follow(Some(path));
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
                panel.collapse.set_visible(!b.is_active());
                panel.refresh.set_visible(!b.is_active());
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
                    panel.collapse_all();
                }
            });
        }
        // A single click or Enter opens a file as a preview tab and leaves the
        // focus in the tree, so the next one replaces it; a single click on a
        // folder opens or closes it. A double click keeps the tab and moves the
        // cursor into the editor.
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        self.list.connect_activate(move |_, position| {
            let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                return;
            };
            if panel.key_activate.replace(false) {
                panel.open_row(&app, workspace, position, editor::Open::Preview, false);
            } else {
                panel.open_row(&app, workspace, position, editor::Open::Pin, false);
                panel.focus_after_click.set(true);
            }
        });
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk4::gdk::Key;
            if let Some(panel) = weak.upgrade() {
                panel.key_activate.set(matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter));
            }
            glib::Propagation::Proceed
        });
        self.list.add_controller(keys);
        // The rows claim their clicks, so this sees each click of a double
        // click as a single one; it acts on the row the click selected.
        let click = gtk4::GestureClick::new();
        click.set_button(gtk4::gdk::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        click.connect_released(move |g, _, x, y| {
            // The expander arrow opens and closes its folder by itself.
            let on_arrow = g
                .widget()
                .and_then(|w| w.pick(x, y, gtk4::PickFlags::DEFAULT))
                .is_some_and(|w| w.css_name() == "expander");
            let (weak, app_weak) = (weak.clone(), app_weak.clone());
            glib::idle_add_local_once(move || {
                let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                    return;
                };
                if panel.focus_after_click.replace(false) {
                    if let Some(doc) = panel.docs.shown() {
                        doc.focus();
                    }
                    return;
                }
                let Some(selection) = panel.list.model().and_downcast::<gtk4::SingleSelection>() else {
                    return;
                };
                let position = selection.selected();
                if position == gtk4::INVALID_LIST_POSITION {
                    return;
                }
                let is_dir = panel
                    .tree
                    .row(position)
                    .and_then(|r| r.item().and_downcast::<glib::BoxedAnyObject>())
                    .is_some_and(|i| matches!(&*i.borrow::<Item>(), Item::Entry { kind: Kind::Directory, .. }));
                if !(is_dir && on_arrow) {
                    panel.open_row(&app, workspace, position, editor::Open::Preview, false);
                }
            });
        });
        self.list.add_controller(click);
        {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            self.refresh.connect_clicked(move |_| {
                if let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                    panel.files.borrow_mut().take();
                    panel.open_explorer(pane_cwd(&app, workspace), true);
                    panel.find();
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
                stop_scrolling(&panel.list);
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

    /// Open the file of row `position` (a preview leaves the focus in the
    /// tree; a kept tab takes it), or open or close the folder.
    fn open_row(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, position: u32, how: editor::Open, focus: bool) {
        let Some(row) = self.tree.row(position) else { return };
        let Some(item) = row.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let item = item.borrow::<Item>();
        match &*item {
            Item::Entry { kind: Kind::Directory, .. } => row.set_expanded(!row.is_expanded()),
            Item::Entry { path, kind: Kind::File } => {
                if let Some(pane) = panel_pane(app, workspace) {
                    let target = FileTarget {
                        path: path.clone(),
                        location: None,
                    };
                    editor::open(app, pane, target, how, focus);
                }
            }
            _ => {}
        }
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
                    .set_placeholder_text(Some(if b.is_active() { "Search contents" } else { "Find files" }));
                panel.find();
            }
        });
        // Esc clears the search, then hands the keys back to the tree (where
        // Esc closes the explorer).
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |s| {
            if let Some(panel) = weak.upgrade() {
                if s.text().is_empty() {
                    panel.list.grab_focus();
                } else {
                    s.set_text("");
                }
            }
        });
        // Enter in the box opens the first result as a preview.
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        self.search.connect_activate(move |_| {
            if let (Some(panel), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                panel.open_hit(&app, workspace, 0, editor::Open::Preview, false);
            }
        });
        // A click (or Enter on a row) previews; a double click keeps the tab.
        let weak = Rc::downgrade(self);
        let app_weak = app.weak();
        self.results.connect_row_activated(move |_, row| {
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
                if let Some(row) = panel.results.row_at_y(y as i32) {
                    let index = row.index();
                    glib::idle_add_local_once(move || panel.open_hit(&app, workspace, index, editor::Open::Pin, true));
                }
            }
        });
        self.results.add_controller(click);
    }

    /// Search the project for the "Find files" text: names or contents. An
    /// empty box shows the tree again.
    fn find(self: &Rc<Self>) {
        let request = self.search_request.get().wrapping_add(1);
        self.search_request.set(request);
        let query = self.search.text().trim().to_string();
        let Some(root) = self.root.borrow().clone() else { return };
        if query.is_empty() {
            self.body.set_visible_child_name("tree");
            return;
        }
        let contents = self.contents.is_active();
        let cached = self.files.borrow().clone().filter(|(r, _)| *r == root).map(|(_, f)| f);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let search_root = root.clone();
            let q = query.clone();
            let result = gio::spawn_blocking(move || {
                let files = cached.unwrap_or_else(|| std::sync::Arc::new(crate::project_search::project_files(&search_root)));
                let hits: Vec<(PathBuf, Option<u32>, String)> = if contents {
                    crate::project_search::find_contents(&search_root, &files, &q)
                        .into_iter()
                        .map(|h| (h.path, Some(h.line), h.text))
                        .collect()
                } else {
                    crate::project_search::find_names(&files, &q)
                        .into_iter()
                        .map(|p| (p, None, String::new()))
                        .collect()
                };
                (files, hits)
            })
            .await;
            let Some(panel) = weak.upgrade().filter(|p| p.search_request.get() == request) else {
                return;
            };
            let Ok((files, hits)) = result else { return };
            panel.files.replace(Some((root.clone(), files)));
            panel.show_hits(&root, &query, contents, hits);
        });
    }

    fn show_hits(&self, root: &Path, query: &str, contents: bool, hits: Vec<(PathBuf, Option<u32>, String)>) {
        while let Some(row) = self.results.row_at_index(0) {
            self.results.remove(&row);
        }
        let note = match (hits.len(), contents) {
            (0, false) => format!("No files named “{query}”"),
            (0, true) => format!("Nothing contains “{query}”"),
            (n, _) if n >= crate::project_search::MAX_HITS => format!("First {n} results"),
            _ => String::new(),
        };
        self.results_note.set_label(&note);
        self.results_note.set_visible(!note.is_empty());
        let mut opens = Vec::new();
        for (rel, line, text) in hits {
            let name = rel.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let dir = rel.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let row_box = gtk4::Box::new(Orientation::Horizontal, 6);
            let (icon_name, class) = super::file_icons::for_path(&rel, false);
            let icon = gtk4::Image::from_icon_name(icon_name);
            icon.add_css_class("file-icon");
            icon.add_css_class(class);
            icon.set_valign(gtk4::Align::Start);
            row_box.append(&icon);
            let lines = gtk4::Box::new(Orientation::Vertical, 1);
            let title = header_label();
            let sub = header_label();
            sub.add_css_class("dim-label");
            sub.add_css_class("project-result-sub");
            match line {
                Some(n) => {
                    title.set_markup(&format!("{} <span alpha=\"55%\">:{n}</span>", glib::markup_escape_text(&name)));
                    sub.add_css_class("monospace");
                    // Start just before the match so it is never cut off.
                    sub.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    sub.set_markup(&marked(&around_match(&text, query), query));
                }
                None => {
                    title.set_markup(&marked(&name, query));
                    sub.set_label(&dir);
                }
            }
            sub.set_visible(!sub.label().is_empty());
            lines.append(&title);
            lines.append(&sub);
            row_box.append(&lines);
            let row = gtk4::ListBoxRow::builder().child(&row_box).build();
            row.set_tooltip_text(Some(&root.join(&rel).to_string_lossy()));
            self.results.append(&row);
            opens.push((root.join(&rel), line));
        }
        self.hits.replace(opens);
        self.body.set_visible_child_name("results");
    }

    /// Open result `index` of the search (at its line for a contents hit).
    fn open_hit(&self, app: &AppRc, workspace: WorkspaceId, index: i32, how: editor::Open, focus: bool) {
        let Some((path, line)) = usize::try_from(index).ok().and_then(|i| self.hits.borrow().get(i).cloned()) else {
            return;
        };
        if let Some(pane) = panel_pane(app, workspace) {
            let target = FileTarget {
                path,
                location: line.map(|l| (l, None)),
            };
            editor::open(app, pane, target, how, focus);
        }
    }

    /// Close every open folder of the tree.
    fn collapse_all(&self) {
        for i in (0..self.tree.n_items()).rev() {
            if let Some(row) = self.tree.row(i).filter(|r| r.is_expanded()) {
                row.set_expanded(false);
            }
        }
    }

    /// Select the tree row of `path` (the file tab on screen) if its folder
    /// is open, so the tree shows which file you are in; nothing otherwise.
    pub(super) fn follow(&self, path: Option<&Path>) {
        if !self.reveal.reveals_child() {
            return;
        }
        let Some(selection) = self.list.model().and_downcast::<gtk4::SingleSelection>() else {
            return;
        };
        let found = path.and_then(|path| {
            (0..self.tree.n_items()).find(|i| {
                self.tree
                    .row(*i)
                    .and_then(|r| r.item().and_downcast::<glib::BoxedAnyObject>())
                    .is_some_and(|item| matches!(&*item.borrow::<Item>(), Item::Entry { path: p, .. } if p == path))
            })
        });
        let want = found.unwrap_or(gtk4::INVALID_LIST_POSITION);
        if selection.selected() != want {
            selection.set_selected(want);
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

    fn set_path(&self, path: &Path) {
        self.path_label.set_label(&crate::meta::display_path(path));
        self.path_label.set_tooltip_text(Some(&path.to_string_lossy()));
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

    /// Re-read the git status of the explorer root (one `git status`, off the
    /// GTK thread) and repaint the letters on screen.
    fn refresh_git(self: &Rc<Self>) {
        let Some(root) = self.root.borrow().clone() else { return };
        let request = self.git_request.get().wrapping_add(1);
        self.git_request.set(request);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let status = gio::spawn_blocking(move || {
                let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
                gitfiles::status(&root).rebase(&canonical, &root)
            })
            .await
            .unwrap_or_default();
            if let Some(panel) = weak.upgrade().filter(|p| p.git_request.get() == request) {
                panel.git.set(status);
                panel.docs.sync_edit_actions();
            }
        });
    }

    /// Refresh git letters if the panel is on screen (after an agent's turn,
    /// or when the window comes back to the front). Hidden panels wait until
    /// they are opened.
    fn row_menu(self: &Rc<Self>, app: &AppRc, workspace: WorkspaceId, path: &Path, folder: bool, x: f64, y: f64) {
        let pop = gtk4::Popover::new();
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let items = gtk4::Box::new(Orientation::Vertical, 0);
        let item = |label: &str, f: Box<dyn Fn()>| {
            let b = gtk4::Button::with_label(label);
            b.add_css_class("flat");
            if let Some(l) = b.child().and_downcast::<gtk4::Label>() {
                l.set_xalign(0.0);
            }
            let p = pop.downgrade();
            b.connect_clicked(move |_| {
                if let Some(p) = p.upgrade() {
                    p.popdown();
                }
                f();
            });
            items.append(&b);
        };
        if !folder && self.git.mark(path).is_some() {
            let app_weak = app.weak();
            let target = path.to_path_buf();
            item(
                "Open Changes",
                Box::new(move || {
                    let Some(app) = app_weak.upgrade() else { return };
                    let pane = app.inner.borrow().state.workspace(workspace).map(|w| w.focused());
                    if let Some(pane) = pane {
                        editor::open_changes_of(&app, pane, &target, false, editor::Open::Preview);
                    }
                }),
            );
        }
        let copy = path.to_path_buf();
        item(
            "Copy Path",
            Box::new(move || {
                if let Some(d) = gtk4::gdk::Display::default() {
                    d.clipboard().set_text(&copy.to_string_lossy());
                }
            }),
        );
        pop.set_child(Some(&items));
        pop.set_parent(&self.list);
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

    fn open_explorer(self: &Rc<Self>, cwd: Option<PathBuf>, refresh: bool) {
        self.show();
        if !refresh && self.list.is_sensitive() && self.cwd.borrow().as_ref() == cwd.as_ref() {
            if let Some(root) = self.root.borrow().as_ref() {
                self.set_path(root);
                self.list.grab_focus();
                return;
            }
        }
        let request = self.root_request.get().wrapping_add(1);
        self.root_request.set(request);
        self.cwd.replace(cwd.clone());
        let Some(cwd) = cwd else {
            self.root.borrow_mut().take();
            self.path_label.set_label("");
            self.path_label.set_tooltip_text(None);
            show_message(&self.directory, "No working directory for this terminal");
            self.list.set_sensitive(true);
            return;
        };
        self.set_path(&cwd);
        self.list.set_sensitive(false);
        self.refresh.grab_focus();
        if self.root.borrow().is_none() {
            show_message(&self.directory, "Loading project…");
        }
        let existing = self.root.borrow().clone().filter(|_| !refresh);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let root = crate::compose::repo_root(&cwd);
                let entries = (existing.as_ref() != Some(&root)).then(|| list_dir(&root));
                (root, entries)
            })
            .await;
            let Some(panel) = weak.upgrade().filter(|p| p.root_request.get() == request) else {
                return;
            };
            panel.list.set_sensitive(true);
            if panel.refresh.has_focus() {
                panel.list.grab_focus();
            }
            match result {
                Ok((root, entries)) => {
                    panel.root.replace(Some(root.clone()));
                    panel.refresh_git();
                    panel.set_path(&root);
                    if let Some(entries) = entries {
                        show_directory(&panel.directory, entries);
                    }
                    // Text typed while the project was loading.
                    if !panel.search.text().is_empty() {
                        panel.find();
                    }
                }
                Err(_) => {
                    panel.root.borrow_mut().take();
                    show_message(&panel.directory, "Couldn't load project");
                }
            }
        });
    }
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
            panel.open_explorer(pane_cwd(app, workspace), false);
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
    panel.open_explorer(pane_cwd(app, workspace), false);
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
