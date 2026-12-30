//! Editor tabs: each open file is a tab in its workspace's tab bar, beside
//! the terminal tabs, with a GtkSourceView editor (syntax highlighting, line
//! numbers) under a path bar. A file opened with a single click in the
//! explorer is a preview tab (italic) that the next single click replaces;
//! a double click, or any edit, pins it. Same on Linux and macOS; saving is
//! Ctrl+S on Linux and ⌘S on macOS.

use super::diff_view::{DiffView, Pair};
use super::file_tree::GitMarks;
use super::file_view::FileView;
use super::links::{self, FileTarget};
use super::AppRc;
use crate::gitfiles::{self, DiffLine};
use crate::lsp::client::OpenFile;
use crate::model::{PaneId, WorkspaceId};
use crate::scm;
use crate::viewers::{self, Kind};
use gtk4::prelude::*;
use gtk4::{gio, glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::AdwDialogExt;
use sourceview5::prelude::*;
use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

pub(super) const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;
const DISK_CHANGED: &str = "The file changed on disk. Your edits are still here. Reload from disk to use the latest version.";
pub(super) const WATCH_DELAY: Duration = Duration::from_millis(100);
/// A load faster than this never shows "Loading…", so it does not flash.
const LOADING_DELAY: Duration = Duration::from_millis(150);

pub(super) type DocId = u64;

fn next_id() -> DocId {
    thread_local!(static NEXT: Cell<DocId> = const { Cell::new(1) });
    NEXT.with(|n| n.replace(n.get() + 1))
}

#[derive(Debug)]
pub(super) enum PreviewError {
    Io(io::Error),
    SpecialFile,
    TooLarge(u64),
    Binary(u64),
}

impl From<io::Error> for PreviewError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl PreviewError {
    fn message(&self) -> String {
        match self {
            Self::Io(err) if err.kind() == io::ErrorKind::NotFound => "This file no longer exists.".into(),
            Self::Io(err) => format!("Couldn't read file: {err}"),
            Self::SpecialFile => "Only regular files can be opened.".into(),
            Self::TooLarge(_) => "This file exceeds the 1 MiB editor limit.".into(),
            Self::Binary(_) => "oxishell can't show this file: it is binary or uses an encoding other than UTF-8.".into(),
        }
    }

    fn can_open(&self) -> bool {
        !matches!(self, Self::Io(err) if err.kind() == io::ErrorKind::NotFound) && !matches!(self, Self::SpecialFile)
    }
}

fn read_text(path: &Path) -> Result<String, PreviewError> {
    use viewers::ReadError;
    let bytes = viewers::read_capped(path, MAX_PREVIEW_BYTES).map_err(|error| match error {
        ReadError::Missing => PreviewError::Io(io::ErrorKind::NotFound.into()),
        ReadError::Io(err) => PreviewError::Io(err),
        ReadError::TooLarge(size) => PreviewError::TooLarge(size),
        ReadError::NotRegular => PreviewError::SpecialFile,
    })?;
    let size = bytes.len() as u64;
    if bytes.contains(&0) {
        return Err(PreviewError::Binary(size));
    }
    String::from_utf8(bytes).map_err(|_| PreviewError::Binary(size))
}

#[derive(Clone, PartialEq, Eq)]
struct LoadedText {
    path: PathBuf,
    text: String,
}

fn load_text(path: &Path) -> Result<LoadedText, PreviewError> {
    let path = path.canonicalize()?;
    let text = read_text(&path)?;
    Ok(LoadedText { path, text })
}

fn save_text(path: &Path, original: &LoadedText, text: &str) -> Result<(), String> {
    static SAVE_LOCK: Mutex<()> = Mutex::new(());
    if text.len() as u64 > MAX_PREVIEW_BYTES {
        return Err("This file exceeds the 1 MiB editor limit.".into());
    }
    // Two tabs (or workspaces) can be editing the same file. Serialize the
    // comparison and replacement so two saves cannot pass the same check.
    let _guard = SAVE_LOCK.lock().map_err(|e| e.to_string())?;
    if path.canonicalize().as_ref().ok() != Some(&original.path) {
        return Err(DISK_CHANGED.into());
    }
    let file = gio::File::for_path(&original.path);
    let info = file
        .query_info(
            "standard::type,etag::value,access::can-write",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .map_err(|e| e.to_string())?;
    if info.file_type() != gio::FileType::Regular {
        return Err(DISK_CHANGED.into());
    }
    if !info.boolean("access::can-write") {
        return Err("This file is read-only.".into());
    }
    let etag = info.etag().ok_or("Couldn't verify the current version of this file.")?;
    if !matches!(read_text(&original.path), Ok(current) if current == original.text) {
        return Err(DISK_CHANGED.into());
    }
    file.replace_contents(
        text.as_bytes(),
        Some(etag.as_str()),
        false,
        gio::FileCreateFlags::NONE,
        gio::Cancellable::NONE,
    )
    .map(|_| ())
    .map_err(|e| {
        if e.matches(gio::IOErrorEnum::WrongEtag) {
            DISK_CHANGED.into()
        } else {
            e.to_string()
        }
    })
}

pub(super) fn default_app_button(action: &gtk4::Button) -> gtk4::Button {
    let button = gtk4::Button::with_label("Open with Default App");
    button.set_widget_name("card-default-app");
    button.add_css_class("suggested-action");
    button.set_halign(gtk4::Align::Start);
    let weak = action.downgrade();
    button.connect_clicked(move |_| {
        if let Some(action) = weak.upgrade().filter(|b| b.is_sensitive()) {
            action.emit_clicked();
        }
    });
    button
}

fn bar_button(icon_name: &str, tooltip: &str, name: &str) -> gtk4::Button {
    let button = gtk4::Button::builder()
        .icon_name(icon_name)
        .tooltip_text(tooltip)
        .focus_on_click(false)
        .valign(gtk4::Align::Center)
        .build();
    button.set_widget_name(name);
    button.add_css_class("flat");
    button.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    button
}

/// Editor colours that follow the app's light or dark look.
fn style_scheme() -> Option<sourceview5::StyleScheme> {
    let dark = adw::StyleManager::default().is_dark();
    let manager = sourceview5::StyleSchemeManager::default();
    [
        if dark { "Adwaita-dark" } else { "Adwaita" },
        if dark { "classic-dark" } else { "classic" },
    ]
    .into_iter()
    .find_map(|id| manager.scheme(id))
}

type AfterSave = Box<dyn FnOnce()>;

/// Where a diff tab's two sides come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiffSource {
    pub pair: Pair,
    /// Repository top level and the file's path in it.
    pub top: PathBuf,
    pub rel: String,
    /// Index mode for staging blocks (`100644`…); empty if unknown.
    pub index_mode: String,
}

/// What a file tab shows: the editor, or a diff of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mode {
    Edit,
    Diff(DiffSource),
}

/// What a file tab with a viewer shows: the viewer, or the text editor (CSV Text mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Viewer,
    Text,
}

/// One open file: its tab's state and the editor shown under the tab bar.
pub(super) struct Doc {
    pub id: DocId,
    /// The path as opened (may be a link); the saved one is `loaded.path`.
    pub path: PathBuf,
    /// The pane the file was opened from, for "Open with Default App".
    source: Cell<PaneId>,
    /// A preview tab: replaced by the next file opened with a single click.
    preview: Cell<bool>,
    /// Path bar and editor; a page of the tab bar's stack.
    pub root: gtk4::Box,
    view: sourceview5::View,
    buffer: sourceview5::Buffer,
    find: std::cell::OnceCell<FindBar>,
    content: gtk4::Stack,
    status_title: gtk4::Label,
    status: gtk4::Label,
    retry: gtk4::Button,
    /// Opens the file's diff tab (editor tabs of changed files).
    diff_button: gtk4::Button,
    mode: Mode,
    /// The side-by-side view of a diff tab.
    diff: Option<Rc<DiffView>>,
    save: gtk4::Button,
    reload: gtk4::Button,
    default_app: gtk4::Button,
    edit_status: gtk4::Label,
    git: Rc<GitMarks>,
    loaded: RefCell<Option<LoadedText>>,
    saving: Cell<bool>,
    save_error: RefCell<Option<String>>,
    autosave_delay: Cell<Option<Duration>>,
    autosave_timer: RefCell<Option<glib::SourceId>>,
    autosave_due: Cell<bool>,
    after_save: RefCell<Option<AfterSave>>,
    reloading: Cell<bool>,
    file_monitor: RefCell<Option<gio::FileMonitor>>,
    disk_timer: RefCell<Option<glib::SourceId>>,
    disk_generation: Cell<u64>,
    file_request: Cell<u64>,
    /// Text is being replaced from disk: not an edit.
    replacing: Cell<bool>,
    /// Shows "Saved <file>" after a save the user asked for (not autosave).
    toasts: adw::ToastOverlay,
    announce_save: Cell<bool>,
    /// Tells the tab bar that the title, preview or dirty state changed.
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
    /// Image or table viewer of an image, CSV/TSV or spreadsheet file.
    viewer: Option<Rc<FileView>>,
    view_mode: Cell<ViewMode>,
    /// The Table | Text switch of a CSV/TSV tab.
    mode_buttons: Option<(gtk4::ToggleButton, gtk4::ToggleButton)>,
    /// "Open with Default App" on the card of a file that can't be shown.
    card_default_app: gtk4::Button,
    /// Go to definition, in languages that have it.
    link: std::cell::OnceCell<super::code_nav::Link>,
    /// Code colours, in languages that have them.
    colours: std::cell::OnceCell<super::code_colours::Colours>,
    /// Suggestions while typing.
    suggest: std::cell::OnceCell<super::code_suggest::Suggest>,
    /// Opened by a jump into a package or the standard library: read-only, so
    /// autosave can't write a stray key press there. Holds the project it was
    /// opened from, if any.
    library: RefCell<Option<Option<PathBuf>>>,
    /// Characters to select at the next place shown.
    select: Cell<u32>,
    finding: Cell<bool>,
}

/// "~ / proj / src / <b>main.rs</b>": the folders muted, the file name in bold.
fn path_markup(path: &str) -> String {
    let parts: Vec<String> = path
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| glib::markup_escape_text(p).to_string())
        .collect();
    let lead = if path.starts_with('/') { "/ " } else { "" };
    match parts.split_last() {
        Some((name, dirs)) if !dirs.is_empty() => format!("{lead}{} / <b>{name}</b>", dirs.join(" / ")),
        Some((name, _)) => format!("{lead}<b>{name}</b>"),
        None => glib::markup_escape_text(path).to_string(),
    }
}

impl Doc {
    fn new(app: &AppRc, source: PaneId, path: PathBuf, preview: bool, git: Rc<GitMarks>, mode: Mode) -> Rc<Self> {
        let path_label = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::Start)
            .tooltip_text(path.to_string_lossy())
            .build();
        path_label.set_markup(&path_markup(&crate::meta::display_path(&path)));
        path_label.add_css_class("editor-path");
        // Shortened to fit the bar; the tooltip has the whole message.
        let edit_status = gtk4::Label::builder()
            .xalign(1.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .max_width_chars(48)
            .build();
        edit_status.add_css_class("editor-status");
        edit_status.set_widget_name("project-edit-status");
        edit_status.set_visible(false);
        let diff_button = gtk4::Button::builder()
            .label("Diff")
            .tooltip_text("Open the changes side by side")
            .focus_on_click(false)
            .valign(gtk4::Align::Center)
            .visible(false)
            .build();
        diff_button.set_widget_name("project-diff");
        diff_button.add_css_class("flat");
        let reload = bar_button("view-refresh-symbolic", "Reload from Disk", "project-reload");
        let default_app = bar_button("document-open-symbolic", "Open with Default App", "project-default-app");
        let save = bar_button(
            "document-save-symbolic",
            if cfg!(target_os = "macos") {
                "Save File (⌘S)"
            } else {
                "Save File (Ctrl+S)"
            },
            "project-save",
        );
        let kind = match mode {
            Mode::Edit => viewers::kind(&path),
            Mode::Diff(_) => Kind::Text,
        };
        let viewer = (kind != Kind::Text).then(|| FileView::new(kind, path.clone(), &default_app));
        let mode_buttons = (kind == Kind::Delimited).then(|| {
            let table = gtk4::ToggleButton::builder()
                .label("Table")
                .active(true)
                .focus_on_click(false)
                .tooltip_text("Show as a table")
                .build();
            table.set_widget_name("csv-mode-table");
            let text = gtk4::ToggleButton::builder()
                .label("Text")
                .group(&table)
                .focus_on_click(false)
                .tooltip_text("Edit as text")
                .build();
            text.set_widget_name("csv-mode-text");
            (table, text)
        });
        let bar = gtk4::Box::new(Orientation::Horizontal, 2);
        bar.add_css_class("editor-bar");
        bar.append(&path_label);
        if let Some(v) = &viewer {
            bar.append(&v.meta);
            bar.append(&v.chip);
        }
        bar.append(&edit_status);
        bar.append(&diff_button);
        if let Some((table, text)) = &mode_buttons {
            let switch = gtk4::Box::new(Orientation::Horizontal, 0);
            switch.add_css_class("linked");
            switch.add_css_class("viewer-mode");
            switch.set_valign(gtk4::Align::Center);
            switch.append(table);
            switch.append(text);
            bar.append(&switch);
        }
        if let Some(v) = &viewer {
            bar.append(&v.controls);
        }
        bar.append(&reload);
        bar.append(&default_app);
        bar.append(&save);

        let buffer = sourceview5::Buffer::new(None);
        buffer.set_highlight_syntax(true);
        buffer.set_highlight_matching_brackets(true);
        buffer.set_enable_undo(true);
        buffer.set_style_scheme(style_scheme().as_ref());
        let language = sourceview5::LanguageManager::default().guess_language(Some(&path), None);
        buffer.set_language(language.as_ref());
        let view: sourceview5::View = super::code_view::CodeView::new(&buffer).upcast();
        view.set_widget_name("editor-text");
        view.add_css_class("editor-view");
        view.set_monospace(true);
        view.set_editable(false);
        view.set_show_line_numbers(true);
        view.set_highlight_current_line(true);
        view.set_auto_indent(true);
        view.set_tab_width(4);
        view.set_left_margin(8);
        view.set_top_margin(6);
        view.set_bottom_margin(6);
        view.update_property(&[gtk4::accessible::Property::Label("File contents")]);
        let diff = match &mode {
            Mode::Edit => None,
            Mode::Diff(src) => {
                let (colors, opts, layout) = {
                    let i = app.inner.borrow();
                    let g = &i.config.git;
                    let opts = crate::textdiff::Options {
                        ignore_trim_whitespace: g.ignore_whitespace,
                        ..Default::default()
                    };
                    (i.theme.diff_colors(), opts, g.diff_layout.clone())
                };
                let d = DiffView::new(&view, src.pair, colors, opts);
                let dir = Path::new(&src.rel)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                d.set_title(&path.file_name().unwrap_or_default().to_string_lossy(), &dir);
                match layout.as_str() {
                    "side-by-side" => d.set_layout(super::diff_view::Layout::SideBySide),
                    "inline" => d.set_layout(super::diff_view::Layout::Inline),
                    _ => d.set_auto_layout(true),
                }
                d.stage_file.set_visible(true);
                if src.pair == Pair::HeadIndex {
                    d.stage_file.set_icon_name("list-remove-symbolic");
                    d.stage_file.set_tooltip_text(Some("Unstage file"));
                }
                Some(d)
            }
        };
        let text_page: gtk4::Widget = match &diff {
            Some(d) => d.root.clone().upcast(),
            None => gtk4::ScrolledWindow::builder().child(&view).build().upcast(),
        };
        bar.set_visible(diff.is_none());
        super::zoom::attach_scroll(app, &text_page);

        // Loading and errors: a small card in the middle ("Unable to load file").
        let status_title = gtk4::Label::new(Some("Unable to load file"));
        status_title.add_css_class("editor-card-title");
        status_title.set_xalign(0.0);
        let status = gtk4::Label::builder().wrap(true).xalign(0.0).max_width_chars(48).build();
        status.add_css_class("dim-label");
        status.set_widget_name("file-preview-status");
        let retry = gtk4::Button::with_label("Retry");
        retry.set_halign(gtk4::Align::Start);
        retry.add_css_class("editor-retry");
        let card = gtk4::Box::new(Orientation::Vertical, 6);
        card.add_css_class("editor-card");
        card.set_halign(gtk4::Align::Center);
        card.set_valign(gtk4::Align::Center);
        card.append(&status_title);
        card.append(&status);
        card.append(&retry);
        let card_default_app = default_app_button(&default_app);
        card_default_app.set_visible(false);
        card.append(&card_default_app);

        let content = gtk4::Stack::new();
        super::motion::crossfade(&content);
        content.set_vexpand(true);
        content.add_named(&gtk4::Box::new(Orientation::Vertical, 0), Some("blank"));
        content.add_named(&card, Some("status"));
        content.add_named(&text_page, Some("text"));
        if let Some(v) = &viewer {
            content.add_named(&v.root, Some("viewer"));
        }
        content.set_visible_child_name("blank");

        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("editor");
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.append(&bar);
        root.append(&content);

        let doc = Rc::new(Self {
            id: next_id(),
            path,
            source: Cell::new(source),
            preview: Cell::new(preview),
            root,
            view,
            buffer,
            find: Default::default(),
            content,
            status_title,
            status,
            retry,
            diff_button,
            mode,
            diff,
            save,
            reload,
            default_app,
            edit_status,
            git,
            loaded: RefCell::new(None),
            saving: Cell::new(false),
            save_error: RefCell::new(None),
            autosave_delay: Cell::new(app.inner.borrow().config.editor.autosave_delay()),
            autosave_timer: RefCell::new(None),
            autosave_due: Cell::new(false),
            after_save: RefCell::new(None),
            reloading: Cell::new(false),
            file_monitor: RefCell::new(None),
            disk_timer: RefCell::new(None),
            disk_generation: Cell::new(0),
            file_request: Cell::new(0),
            replacing: Cell::new(false),
            toasts: app.toasts.clone(),
            announce_save: Cell::new(false),
            on_change: RefCell::new(None),
            viewer,
            view_mode: Cell::new(ViewMode::Viewer),
            mode_buttons,
            card_default_app,
            link: Default::default(),
            colours: Default::default(),
            suggest: Default::default(),
            library: RefCell::new(None),
            select: Cell::new(0),
            finding: Cell::new(false),
        });
        doc.connect(app);
        doc
    }

    fn connect(self: &Rc<Self>, app: &AppRc) {
        // The cursor position in the status bar follows the caret.
        {
            let app_weak = app.weak();
            self.buffer.connect_cursor_position_notify(move |_| {
                if let Some(app) = app_weak.upgrade() {
                    sync_position(&app);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            self.default_app.connect_clicked(move |_| {
                let (Some(doc), Some(app)) = (weak.upgrade(), app_weak.upgrade()) else {
                    return;
                };
                let i = app.inner.borrow();
                let source = doc.source.get();
                let pane = if i.panes.contains_key(&source) {
                    Some(source)
                } else {
                    i.state.active_workspace().map(|w| w.focused())
                };
                let term = pane.and_then(|pane| i.panes.get(&pane).map(|p| p.term.clone()));
                drop(i);
                if let Some(term) = term {
                    links::open(&app.weak(), &term, &gio::File::for_path(&doc.path).uri());
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            self.diff_button.connect_clicked(move |_| {
                if let (Some(doc), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                    doc.flush_autosave();
                    open_changes_of(&app, doc.source.get(), &doc.path, false, Open::Pin);
                }
            });
        }
        if self.mode == Mode::Edit && crate::lsp::lang_of(&self.path).is_some() {
            super::code_nav::attach(app, self);
        }
        if self.mode == Mode::Edit {
            super::code_colours::attach(app, self);
            super::code_suggest::attach(app, self);
        }
        if let (Some(d), Mode::Diff(src)) = (&self.diff, &self.mode) {
            self.connect_diff(app, d, src.clone());
        }
        if let Some(v) = &self.viewer {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            v.set_on_change(Rc::new(move || {
                if let Some(doc) = weak.upgrade() {
                    doc.sync_viewer_actions();
                    doc.changed();
                }
                if let Some(app) = app_weak.upgrade() {
                    sync_position(&app);
                }
            }));
        }
        if let Some((table, text)) = &self.mode_buttons {
            for (button, mode) in [(table, ViewMode::Viewer), (text, ViewMode::Text)] {
                let weak = Rc::downgrade(self);
                button.connect_toggled(move |b| {
                    if let Some(doc) = weak.upgrade().filter(|_| b.is_active()) {
                        doc.set_view_mode(mode);
                    }
                });
            }
        }
        {
            let weak = Rc::downgrade(self);
            self.save.connect_clicked(move |_| {
                if let Some(doc) = weak.upgrade() {
                    doc.save_now();
                }
            });
        }
        for button in [&self.reload, &self.retry] {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            button.connect_clicked(move |_| {
                if let (Some(doc), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                    doc.reload_file(&app);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.buffer.connect_modified_changed(move |b| {
                if let Some(doc) = weak.upgrade() {
                    // Editing a preview tab keeps it.
                    if b.is_modified() && !doc.replacing.get() {
                        doc.preview.set(false);
                    }
                    doc.sync_edit_actions();
                    doc.schedule_autosave();
                    doc.changed();
                }
            });
            let weak = Rc::downgrade(self);
            self.buffer.connect_changed(move |_| {
                if let Some(doc) = weak.upgrade() {
                    if let Some(find) = doc.find.get() {
                        find.current.set(None);
                    }
                    doc.schedule_autosave();
                }
            });
            let focus = gtk4::EventControllerFocus::new();
            let weak = Rc::downgrade(self);
            focus.connect_leave(move |_| {
                if let Some(doc) = weak.upgrade() {
                    doc.flush_autosave();
                }
            });
            self.root.add_controller(focus);
        }
        {
            let buffer = self.buffer.downgrade();
            let id = adw::StyleManager::default().connect_dark_notify(move |_| {
                if let Some(b) = buffer.upgrade() {
                    b.set_style_scheme(style_scheme().as_ref());
                }
            });
            // The style manager lives for the whole app: drop the handler with the editor.
            let handler = RefCell::new(Some(id));
            self.root.connect_destroy(move |_| {
                if let Some(id) = handler.take() {
                    adw::StyleManager::default().disconnect(id);
                }
            });
        }
    }

    /// Whether this is a preview tab (italic, replaced by the next single click).
    pub fn is_preview(&self) -> bool {
        self.preview.get()
    }

    /// Keep this tab: the next single click opens a new one beside it.
    pub fn pin(&self) {
        if self.preview.replace(false) {
            self.changed();
        }
    }

    /// Unsaved edits (or a save still running).
    pub fn is_dirty(&self) -> bool {
        self.buffer.is_modified() || self.saving.get()
    }

    pub fn title(&self) -> String {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match &self.mode {
            Mode::Edit => name,
            Mode::Diff(s) if s.pair == Pair::HeadIndex => format!("{name} (Index)"),
            Mode::Diff(_) => format!("{name} (Working Tree)"),
        }
    }

    fn set_on_change(&self, f: Rc<dyn Fn()>) {
        self.on_change.replace(Some(f));
    }

    fn changed(&self) {
        let f = self.on_change.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// Put the cursor in the editor once it is on screen.
    pub fn focus(&self) {
        let page = self.content.visible_child_name();
        let target: gtk4::Widget = if let Some(v) = self.viewer.as_ref().filter(|_| page.as_deref() == Some("viewer")) {
            v.focus_widget()
        } else if page.as_deref() == Some("text") {
            if let Some(d) = &self.diff {
                d.grab_focus();
                return;
            }
            self.view.clone().upcast()
        } else {
            self.root.clone().upcast()
        };
        if target.is_mapped() {
            target.grab_focus();
        } else {
            let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
            let h = handler.clone();
            let id = target.connect_map(move |t| {
                if let Some(id) = h.take() {
                    t.disconnect(id);
                }
                t.grab_focus();
            });
            handler.set(Some(id));
        }
    }

    pub(super) fn has_focus_within(&self, focus: &gtk4::Widget) -> bool {
        focus.is_ancestor(&self.root) || focus == self.root.upcast_ref::<gtk4::Widget>()
    }

    /// Saving takes focus within the editor (Ctrl+S / ⌘S).
    pub(super) fn can_save(&self) -> bool {
        self.editing()
    }

    fn editing(&self) -> bool {
        self.loaded.borrow().is_some()
            && self.library.borrow().is_none()
            && !matches!(&self.mode, Mode::Diff(s) if s.pair == Pair::HeadIndex)
    }

    fn show_status(&self, title: Option<&str>, message: &str, retry: bool) {
        self.status_title.set_visible(title.is_some());
        if let Some(title) = title {
            self.status_title.set_label(title);
        }
        self.status.set_label(message);
        self.retry.set_visible(retry);
        self.card_default_app.set_visible(false);
        self.content.set_visible_child_name("status");
    }

    /// The card for a file that didn't load. A binary file, or one too large
    /// for the editor, names its type and size and offers the default app.
    fn show_error(&self, error: &PreviewError) {
        match error {
            PreviewError::Binary(size) | PreviewError::TooLarge(size) => {
                let (content_type, _) = gio::content_type_guess(Some(&self.path), &[]);
                let description = gio::content_type_get_description(&content_type);
                let title = format!("{description} · {}", viewers::format_size(*size));
                self.show_status(Some(&title), &error.message(), false);
                self.card_default_app.set_visible(true);
            }
            _ => self.show_status(Some("Unable to load file"), &error.message(), true),
        }
    }

    fn sync_viewer_actions(&self) {
        let Some(viewer) = &self.viewer else { return };
        let showing = self.view_mode.get() == ViewMode::Viewer;
        viewer.meta.set_visible(showing);
        if showing {
            self.default_app.set_sensitive(viewer.can_open.get());
        }
        if let Some((_, text)) = &self.mode_buttons {
            let enabled = !showing || viewer.can_edit.get();
            text.set_sensitive(enabled);
            text.set_tooltip_text(Some(if enabled {
                "Edit as text"
            } else {
                "Too large or not UTF-8 for the text editor"
            }));
        }
    }

    /// Switch a CSV/TSV tab between its table and the text editor.
    fn set_view_mode(self: &Rc<Self>, mode: ViewMode) {
        if self.viewer.is_none() || self.view_mode.replace(mode) == mode {
            return;
        }
        if mode == ViewMode::Viewer {
            self.close_find();
        }
        self.load(None, true);
    }

    fn set_text(&self, text: &str) {
        self.replacing.set(true);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(text);
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
        self.replacing.set(false);
    }

    fn reset(&self) {
        self.cancel_autosave();
        self.autosave_due.set(false);
        self.stop_file_watch();
        self.file_request.set(self.file_request.get().wrapping_add(1));
        self.loaded.borrow_mut().take();
        self.save_error.borrow_mut().take();
        self.view.set_editable(false);
    }

    /// Read the file and show it, at `location` if given.
    fn load(self: &Rc<Self>, location: Option<(u32, Option<u32>)>, focus: bool) {
        self.reset();
        if matches!(&self.mode, Mode::Diff(s) if s.pair == Pair::HeadIndex) {
            self.load_index(focus);
            return;
        }
        if matches!(&self.mode, Mode::Diff(_)) && !self.path.exists() {
            self.load_deleted(focus);
            return;
        }
        if let Some(v) = &self.viewer {
            if self.view_mode.get() == ViewMode::Viewer {
                self.set_text("");
                v.load();
                self.content.set_visible_child_name("viewer");
                self.sync_viewer_actions();
                self.sync_edit_actions();
                self.changed();
                if focus {
                    self.focus();
                }
                return;
            }
            v.stop();
            self.sync_viewer_actions();
        }
        self.default_app.set_sensitive(false);
        let request = self.file_request.get();
        {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(LOADING_DELAY, move || {
                if let Some(doc) = weak
                    .upgrade()
                    .filter(|d| d.file_request.get() == request && d.loaded.borrow().is_none())
                {
                    if doc.content.visible_child_name().as_deref() == Some("blank") {
                        doc.show_status(None, "Loading editor…", false);
                    }
                }
            });
        }
        let weak = Rc::downgrade(self);
        let path = self.path.clone();
        glib::spawn_future_local(async move {
            let read_path = path.clone();
            let result = gio::spawn_blocking(move || load_text(&read_path))
                .await
                .unwrap_or_else(|_| Err(io::Error::other("File read interrupted").into()));
            let Some(doc) = weak.upgrade().filter(|d| d.file_request.get() == request) else {
                return;
            };
            doc.default_app
                .set_sensitive(result.as_ref().err().is_none_or(PreviewError::can_open));
            match result {
                Ok(document) => {
                    doc.content.set_visible_child_name("text");
                    doc.show_text(&document.text, location);
                    doc.loaded.replace(Some(document));
                    doc.watch_file(&path);
                    doc.view.set_editable(true);
                    doc.load_diff_base();
                    if focus {
                        doc.focus();
                    }
                }
                Err(err) => doc.show_error(&err),
            }
            doc.sync_edit_actions();
            doc.changed();
        });
    }

    /// Jump to `location` in an already open file.
    fn goto(&self, location: (u32, Option<u32>)) {
        if self.loaded.borrow().is_some() {
            self.place_cursor(Some(location));
        }
    }

    fn show_text(&self, text: &str, location: Option<(u32, Option<u32>)>) {
        self.set_text(text);
        self.place_cursor(location);
    }

    fn place_cursor(&self, location: Option<(u32, Option<u32>)>) {
        let buffer = &self.buffer;
        let (line, column) = location.unwrap_or((1, None));
        let line = (line.max(1) - 1).min((buffer.line_count() - 1) as u32) as i32;
        let start = buffer.iter_at_line(line).unwrap_or_else(|| buffer.start_iter());
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        let column = (column.unwrap_or(1).max(1) - 1).min(end.line_offset() as u32) as i32;
        // The current-line highlight marks the target line.
        let position = buffer.iter_at_line_offset(line, column).unwrap_or(start);
        buffer.place_cursor(&position);
        let mut selected = position;
        selected.forward_chars(self.select.take() as i32);
        if selected != position && selected.line() == line {
            buffer.select_range(&position, &selected);
        }
        if location.is_none() {
            for adjustment in [self.view.hadjustment(), self.view.vadjustment()].into_iter().flatten() {
                adjustment.set_value(adjustment.lower());
            }
            return;
        }
        let mark = buffer.get_insert();
        let scroll = move |v: &sourceview5::View| v.scroll_to_mark(&mark, 0.05, true, 0.0, 0.36);
        scroll(&self.view);
        // A tab just opened is not laid out yet, so that did nothing: again
        // once it is (after layout, or when the tab comes on screen).
        if self.view.is_mapped() {
            let view = self.view.downgrade();
            let scroll = scroll.clone();
            glib::idle_add_local_full(glib::Priority::LOW, move || {
                if let Some(view) = view.upgrade() {
                    scroll(&view);
                }
                glib::ControlFlow::Break
            });
        } else {
            let handler: std::rc::Rc<Cell<Option<glib::SignalHandlerId>>> = Default::default();
            let h = handler.clone();
            let id = self.view.connect_map(move |view| {
                if let Some(id) = h.take() {
                    view.disconnect(id);
                }
                let view = view.downgrade();
                let scroll = scroll.clone();
                glib::idle_add_local_full(glib::Priority::LOW, move || {
                    if let Some(view) = view.upgrade() {
                        scroll(&view);
                    }
                    glib::ControlFlow::Break
                });
            });
            handler.set(Some(id));
        }
    }

    pub(super) fn pending_edits(&self) -> Option<&'static str> {
        if self.saving.get() {
            Some("Wait for the file to finish saving.")
        } else if self.buffer.is_modified() {
            Some("Save your edits or reload from disk before closing this file.")
        } else {
            None
        }
    }

    /// Run `next` once autosave has written the edits. False if autosave is
    /// off or cannot save them.
    pub(super) fn after_autosave(self: &Rc<Self>, next: AfterSave) -> bool {
        if !self.can_autosave() || self.after_save.borrow().is_some() {
            return false;
        }
        self.after_save.replace(Some(next));
        self.flush_autosave();
        true
    }

    pub(super) fn set_autosave(self: &Rc<Self>, delay: Option<Duration>) {
        if self.autosave_delay.replace(delay) != delay {
            if delay.is_none() {
                self.autosave_due.set(false);
                self.after_save.borrow_mut().take();
            }
            self.schedule_autosave();
            self.sync_edit_actions();
        }
    }

    fn can_autosave(&self) -> bool {
        self.autosave_delay.get().is_some()
            && self.editing()
            && self.buffer.is_modified()
            && !self.reloading.get()
            && self.save_error.borrow().is_none()
    }

    fn cancel_autosave(&self) {
        if let Some(timer) = self.autosave_timer.borrow_mut().take() {
            timer.remove();
        }
    }

    fn schedule_autosave(self: &Rc<Self>) {
        self.cancel_autosave();
        let Some(delay) = self.autosave_delay.get().filter(|_| self.can_autosave()) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(delay, move || {
            if let Some(doc) = weak.upgrade() {
                doc.autosave_timer.borrow_mut().take();
                doc.flush_autosave();
            }
        });
        self.autosave_timer.replace(Some(timer));
    }

    pub(super) fn flush_autosave(self: &Rc<Self>) {
        if self.can_autosave() {
            self.cancel_autosave();
            if self.saving.get() {
                self.autosave_due.set(true);
            } else {
                self.save_file();
            }
        }
    }

    fn mark(&self) -> Option<gitfiles::Mark> {
        self.git.mark(&self.path)
    }

    pub(super) fn sync_edit_actions(&self) {
        let loaded = self.loaded.borrow().is_some();
        let editing = self.editing();
        let modified = self.buffer.is_modified();
        self.view.set_editable(editing);
        self.diff_button
            .set_visible(self.mode == Mode::Edit && self.mark().is_some() && !modified && loaded);
        self.save.set_visible(editing);
        self.save.set_sensitive(modified && !self.saving.get());
        if let Some((table, _)) = &self.mode_buttons {
            // Edits not yet saved would be lost behind the table.
            let unsaved = modified || self.saving.get();
            table.set_sensitive(!unsaved || self.view_mode.get() == ViewMode::Viewer);
            table.set_tooltip_text(Some(if unsaved { "Save your edits first" } else { "Show as a table" }));
        }
        self.reload.set_visible(true);
        self.reload.set_sensitive(!self.saving.get());
        let error = self.save_error.borrow();
        let autosave_error = error
            .as_ref()
            .filter(|_| self.autosave_delay.get().is_some())
            .map(|message| format!("Autosave paused. {message}"));
        let library = self.library.borrow().is_some() && loaded;
        let status = if self.finding.get() {
            "Finding definition…"
        } else if library {
            "Read-only"
        } else if self.saving.get() {
            "Saving…"
        } else if let Some(message) = autosave_error.as_deref() {
            message
        } else if let Some(message) = error.as_deref() {
            message
        } else if modified {
            "Unsaved changes"
        } else {
            ""
        };
        self.edit_status.set_label(status);
        self.edit_status.set_tooltip_text(if library {
            Some("This file is outside your project. To edit it, open it from the explorer or a terminal.")
        } else {
            Some(status).filter(|s| !s.is_empty())
        });
        self.edit_status.set_visible((editing || library) && !status.is_empty());
    }

    /// Save because the user asked (Save button, Ctrl+S / ⌘S), and say so
    /// once it is on disk; already saved (e.g. by autosave) says so at once.
    pub(super) fn save_now(self: &Rc<Self>) {
        if !self.editing() {
            return;
        }
        if !self.buffer.is_modified() && !self.saving.get() {
            self.announce_saved();
            return;
        }
        self.announce_save.set(true);
        self.save_file();
    }

    fn announce_saved(&self) {
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(&format!("Saved {}", self.title())).as_str())
            .timeout(2)
            .build();
        self.toasts.add_toast(toast);
    }

    pub(super) fn save_file(self: &Rc<Self>) {
        if !self.editing() || !self.buffer.is_modified() || self.saving.get() {
            return;
        }
        let Some(original) = self.loaded.borrow().clone() else { return };
        let buffer = self.buffer.clone();
        let draft = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).to_string();
        let path = self.path.clone();
        self.cancel_autosave();
        self.autosave_due.set(false);
        self.invalidate_disk_check();
        self.saving.set(true);
        self.save_error.borrow_mut().take();
        self.sync_edit_actions();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                save_text(&path, &original, &draft)?;
                Ok::<_, String>(LoadedText {
                    path: original.path,
                    text: draft,
                })
            })
            .await
            .unwrap_or_else(|_| Err("File save was interrupted.".into()));
            let Some(doc) = weak.upgrade() else { return };
            doc.saving.set(false);
            match result {
                Ok(document) => {
                    let current = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
                    let modified = current.as_str() != document.text;
                    doc.loaded.replace(Some(document));
                    buffer.set_modified(modified);
                    doc.queue_disk_check();
                    if let Some(viewer) = &doc.viewer {
                        viewer.refresh_after_save();
                    }
                    if doc.announce_save.replace(false) {
                        doc.announce_saved();
                    }
                    if !modified {
                        let next = doc.after_save.borrow_mut().take();
                        if let Some(next) = next {
                            next();
                        }
                    } else if doc.autosave_due.replace(false) || doc.after_save.borrow().is_some() {
                        doc.flush_autosave();
                    } else if doc.autosave_timer.borrow().is_none() {
                        doc.schedule_autosave();
                    }
                }
                Err(message) => {
                    doc.announce_save.set(false);
                    doc.cancel_autosave();
                    doc.after_save.borrow_mut().take();
                    doc.save_error.replace(Some(message));
                }
            }
            doc.sync_edit_actions();
            doc.changed();
        });
    }

    fn reload_file(self: &Rc<Self>, app: &AppRc) {
        if self.saving.get() {
            return;
        }
        if let Some(v) = self.viewer.as_ref().filter(|_| self.view_mode.get() == ViewMode::Viewer) {
            v.load();
            return;
        }
        if !self.buffer.is_modified() {
            self.load(None, false);
            return;
        }
        let weak = Rc::downgrade(self);
        let request = self.file_request.get();
        self.reloading.set(true);
        self.cancel_autosave();
        let dialog = super::dialogs::confirm(
            app,
            "Discard unsaved edits?",
            "Reloading will discard the edits in this tab.",
            "Discard and Reload",
            move || {
                if let Some(doc) = weak.upgrade().filter(|d| d.file_request.get() == request && !d.saving.get()) {
                    doc.load(None, true);
                }
            },
        );
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.reloading.set(false);
                doc.schedule_autosave();
            }
        });
    }

    fn watch_file(self: &Rc<Self>, path: &Path) {
        let Ok(monitor) = gio::File::for_path(path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else {
            return;
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(doc) = weak.upgrade() {
                doc.queue_disk_check();
            }
        });
        self.file_monitor.replace(Some(monitor));
        // Catch an external write between the initial read and watch registration.
        self.queue_disk_check();
    }

    fn invalidate_disk_check(&self) {
        self.disk_generation.set(self.disk_generation.get().wrapping_add(1));
        if let Some(timer) = self.disk_timer.borrow_mut().take() {
            timer.remove();
        }
    }

    fn stop_file_watch(&self) {
        if let Some(monitor) = self.file_monitor.borrow_mut().take() {
            monitor.cancel();
        }
        self.invalidate_disk_check();
    }

    fn queue_disk_check(self: &Rc<Self>) {
        self.invalidate_disk_check();
        if self.saving.get() || self.loaded.borrow().is_none() {
            return;
        }
        let generation = self.disk_generation.get();
        let path = self.path.clone();
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(WATCH_DELAY, move || {
            let Some(doc) = weak.upgrade() else { return };
            doc.disk_timer.borrow_mut().take();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || load_text(&path)).await;
                if let (Some(doc), Ok(result)) = (weak.upgrade(), result) {
                    if doc.disk_generation.get() == generation {
                        doc.apply_disk_change(result);
                    }
                }
            });
        });
        self.disk_timer.replace(Some(timer));
    }

    fn apply_disk_change(&self, result: Result<LoadedText, PreviewError>) {
        if result
            .as_ref()
            .is_ok_and(|document| self.loaded.borrow().as_ref() == Some(document))
        {
            return;
        }
        if self.buffer.is_modified() {
            self.cancel_autosave();
            self.save_error.replace(Some(DISK_CHANGED.into()));
        } else {
            self.save_error.borrow_mut().take();
            self.default_app
                .set_sensitive(result.as_ref().err().is_none_or(PreviewError::can_open));
            match result {
                Ok(document) => {
                    let buffer = &self.buffer;
                    let offset = buffer.iter_at_mark(&buffer.get_insert()).offset();
                    self.set_text(&document.text);
                    buffer.place_cursor(&buffer.iter_at_offset(offset.min(buffer.char_count())));
                    self.view.scroll_mark_onscreen(&buffer.get_insert());
                    self.loaded.replace(Some(document));
                    self.content.set_visible_child_name("text");
                }
                Err(error) => {
                    self.loaded.borrow_mut().take();
                    self.set_text("");
                    self.show_error(&error);
                }
            }
        }
        self.sync_edit_actions();
        self.changed();
    }

    /// The diff view of a diff tab.
    pub(super) fn diff_view(&self) -> Option<Rc<DiffView>> {
        self.diff.clone()
    }

    pub(super) fn is_diff(&self) -> bool {
        self.diff.is_some()
    }

    /// Wire a diff tab's buttons: stage or unstage the file or one block,
    /// open the file in an editor tab.
    fn connect_diff(self: &Rc<Self>, app: &AppRc, d: &Rc<DiffView>, src: DiffSource) {
        let write = {
            let app_weak = app.weak();
            move |job: Box<dyn FnOnce() -> Result<(), scm::GitError> + Send>| {
                let app_weak = app_weak.clone();
                glib::spawn_future_local(async move {
                    let result = gio::spawn_blocking(job).await;
                    let Some(app) = app_weak.upgrade() else { return };
                    match result {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => app.toast(&e.message),
                        Err(_) => app.toast("Git was interrupted."),
                    }
                    git_changed(&app);
                });
            }
        };
        let block = || -> Rc<dyn Fn(String)> {
            let (top, rel, mode) = (src.top.clone(), src.rel.clone(), src.index_mode.clone());
            let write = write.clone();
            Rc::new(move |text: String| {
                let (top, rel, mode) = (top.clone(), rel.clone(), mode.clone());
                write(Box::new(move || scm::set_index_text(&top, &rel, &mode, &text)));
            })
        };
        if src.pair == Pair::HeadIndex {
            d.set_block_actions(None, Some(block()));
        } else {
            d.set_block_actions(Some(block()), None);
        }
        {
            let (top, rel, pair) = (src.top.clone(), src.rel.clone(), src.pair);
            let write = write.clone();
            let weak = Rc::downgrade(self);
            d.stage_file.connect_clicked(move |_| {
                if let Some(doc) = weak.upgrade() {
                    doc.flush_autosave();
                }
                let (top, rel) = (top.clone(), rel.clone());
                write(Box::new(move || {
                    if pair == Pair::HeadIndex {
                        let repo = scm::status(&top)?;
                        scm::unstage(&repo, &[&rel])
                    } else {
                        scm::stage(&top, &[&rel])
                    }
                }));
            });
        }
        {
            let weak = Rc::downgrade(self);
            let app_weak = app.weak();
            d.open_file.connect_clicked(move |_| {
                if let (Some(doc), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                    open(
                        &app,
                        doc.source.get(),
                        FileTarget {
                            path: doc.path.clone(),
                            location: None,
                        },
                        Open::Pin,
                        true,
                    );
                }
            });
        }
    }

    /// Fetch the left side of a working-tree diff tab (the index, or
    /// nothing for a new file).
    fn load_diff_base(self: &Rc<Self>) {
        let (Some(d), Mode::Diff(src)) = (self.diff.clone(), self.mode.clone()) else {
            return;
        };
        let request = self.file_request.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || match src.pair {
                Pair::NewFile => Ok(None),
                _ => scm::show(&src.top, &src.rel, scm::Rev::Index),
            })
            .await;
            if weak.upgrade().is_none_or(|doc| doc.file_request.get() != request) {
                return;
            }
            match result {
                Ok(Ok(text)) => d.set_base(text),
                Ok(Err(e)) => d.show_message(&e.message, None),
                Err(_) => d.show_message("Git was interrupted.", None),
            }
        });
    }

    /// A staged-changes tab: the index on the right, HEAD on the left, both
    /// read-only.
    fn load_index(self: &Rc<Self>, focus: bool) {
        let (Some(d), Mode::Diff(src)) = (self.diff.clone(), self.mode.clone()) else {
            return;
        };
        let request = self.file_request.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                Ok::<_, scm::GitError>((
                    scm::show(&src.top, &src.rel, scm::Rev::Index)?,
                    scm::show(&src.top, &src.rel, scm::Rev::Head)?,
                ))
            })
            .await;
            let Some(doc) = weak.upgrade().filter(|d| d.file_request.get() == request) else {
                return;
            };
            match result {
                Ok(Ok((index, head))) => {
                    doc.set_text(&index.unwrap_or_default());
                    doc.view.set_editable(false);
                    doc.content.set_visible_child_name("text");
                    d.set_base(head);
                    if focus {
                        doc.focus();
                    }
                }
                Ok(Err(e)) => doc.show_status(Some("Unable to show changes"), &e.message, true),
                Err(_) => doc.show_status(Some("Unable to show changes"), "Git was interrupted.", true),
            }
            doc.sync_edit_actions();
            doc.changed();
        });
    }

    /// A file deleted from the working tree: its staged text on the left,
    /// nothing (read-only) on the right.
    fn load_deleted(self: &Rc<Self>, focus: bool) {
        let (Some(d), Mode::Diff(src)) = (self.diff.clone(), self.mode.clone()) else {
            return;
        };
        let request = self.file_request.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || match scm::show(&src.top, &src.rel, scm::Rev::Index)? {
                Some(text) => Ok(Some(text)),
                None => scm::show(&src.top, &src.rel, scm::Rev::Head),
            })
            .await;
            let Some(doc) = weak.upgrade().filter(|d| d.file_request.get() == request) else {
                return;
            };
            match result {
                Ok(Ok(base)) => {
                    doc.set_text("");
                    doc.view.set_editable(false);
                    doc.content.set_visible_child_name("text");
                    d.set_base(base);
                    if focus {
                        doc.focus();
                    }
                }
                Ok(Err(e)) => doc.show_status(Some("Unable to show changes"), &e.message, true),
                Err(_) => doc.show_status(Some("Unable to show changes"), "Git was interrupted.", true),
            }
            doc.sync_edit_actions();
            doc.changed();
        });
    }

    /// The index changed (staged, unstaged, committed): fetch the left side again.
    pub(super) fn refresh_diff_base(self: &Rc<Self>) {
        match &self.mode {
            Mode::Diff(s) if s.pair == Pair::HeadIndex => self.load(None, false),
            Mode::Diff(_) if !self.path.exists() => self.load(None, false),
            Mode::Diff(_) if self.loaded.borrow().is_some() => self.load_diff_base(),
            _ => {}
        }
    }

    /// Stop timers and watches before the tab goes away.
    fn dispose(&self) {
        self.reset();
        if let Some(v) = &self.viewer {
            v.stop();
        }
        self.on_change.borrow_mut().take();
        if let Some(stack) = self.root.parent().and_downcast::<gtk4::Stack>() {
            stack.remove(&self.root);
        }
    }
}

impl Drop for Doc {
    fn drop(&mut self) {
        self.cancel_autosave();
        self.stop_file_watch();
    }
}

/// Full-width line backgrounds for added and removed lines, a dim hunk
/// header. Tints work on light and dark themes alike.
pub(super) fn add_diff_tags(buffer: &gtk4::TextBuffer) {
    let tags = buffer.tag_table();
    let rgba = |r: f32, g: f32, b: f32, a: f32| gtk4::gdk::RGBA::new(r, g, b, a);
    tags.add(
        &gtk4::TextTag::builder()
            .name("added")
            .paragraph_background_rgba(&rgba(0.18, 0.63, 0.26, 0.20))
            .build(),
    );
    tags.add(
        &gtk4::TextTag::builder()
            .name("removed")
            .paragraph_background_rgba(&rgba(0.97, 0.32, 0.29, 0.20))
            .build(),
    );
    tags.add(
        &gtk4::TextTag::builder()
            .name("hunk")
            .foreground_rgba(&rgba(0.5, 0.5, 0.55, 1.0))
            .pixels_above_lines(6)
            .build(),
    );
}

/// Show a unified diff without its file headers, tagging each line.
pub(super) fn fill_diff(buffer: &gtk4::TextBuffer, diff: &str) {
    buffer.set_text("");
    let mut end = buffer.end_iter();
    for (kind, line) in gitfiles::classify(diff) {
        let tag = match kind {
            DiffLine::Meta => continue,
            DiffLine::Hunk => Some("hunk"),
            DiffLine::Added => Some("added"),
            DiffLine::Removed => Some("removed"),
            DiffLine::Context => None,
        };
        let text = format!("{line}\n");
        match tag {
            Some(tag) => buffer.insert_with_tags_by_name(&mut end, &text, &[tag]),
            None => buffer.insert(&mut end, &text),
        }
    }
    buffer.place_cursor(&buffer.start_iter());
}

// ---- tabs of a workspace ----------------------------------------------------

/// How a file opens: as a preview tab (single click, terminal link) or a
/// kept one (double click, "Open in Editor").
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Open {
    Preview,
    Pin,
}

/// The open files of one workspace, in tab order, and the one shown (if a
/// file rather than a terminal tab is on screen).
#[derive(Default)]
pub(super) struct Docs {
    list: RefCell<Vec<Rc<Doc>>>,
    shown: Cell<Option<DocId>>,
}

impl Docs {
    pub fn all(&self) -> Vec<Rc<Doc>> {
        self.list.borrow().clone()
    }

    pub fn get(&self, id: DocId) -> Option<Rc<Doc>> {
        self.list.borrow().iter().find(|d| d.id == id).cloned()
    }

    /// The file tab on screen, if any.
    pub fn shown(&self) -> Option<Rc<Doc>> {
        self.shown.get().and_then(|id| self.get(id))
    }

    /// A terminal tab is shown now.
    pub fn hide(&self) {
        self.shown.set(None);
    }

    /// The editor tab (`pair` None) or diff tab of `path`.
    fn find(&self, path: &Path, pair: Option<Pair>) -> Option<Rc<Doc>> {
        let canonical = path.canonicalize().ok();
        let kind = |d: &Doc| match &d.mode {
            Mode::Edit => None,
            Mode::Diff(s) => Some(s.pair),
        };
        self.list
            .borrow()
            .iter()
            .find(|d| kind(d) == pair && (d.path == path || (canonical.is_some() && d.path.canonicalize().ok() == canonical)))
            .cloned()
    }

    /// The name of an open file at or under `path` that has unsaved edits.
    pub fn unsaved_in(&self, path: &Path) -> Option<String> {
        let list = self.list.borrow();
        let doc = list.iter().find(|d| d.path.starts_with(path) && d.pending_edits().is_some())?;
        Some(doc.title())
    }

    pub fn pending_edits(&self) -> Option<(Rc<Doc>, &'static str)> {
        self.list.borrow().iter().find_map(|d| d.pending_edits().map(|m| (d.clone(), m)))
    }

    pub fn set_autosave(&self, delay: Option<Duration>) {
        for d in self.all() {
            d.set_autosave(delay);
        }
    }

    pub fn flush_autosave(&self) {
        for d in self.all() {
            d.flush_autosave();
        }
    }

    pub fn sync_edit_actions(&self) {
        for d in self.list.borrow().iter() {
            d.sync_edit_actions();
        }
    }
}

fn docs_of(app: &AppRc, wid: WorkspaceId) -> Option<(Rc<super::project_files::Panel>, Rc<Docs>)> {
    let panel = app.file_panels.borrow().get(&wid).cloned()?;
    let docs = panel.docs.clone();
    Some((panel, docs))
}

/// Open `target` in an editor tab of the workspace holding `pane`, or show
/// its tab if it is open already. A preview replaces the previous preview
/// tab; `Pin` keeps the tab. `focus` puts the cursor in the editor.
pub(super) fn open(app: &AppRc, pane: PaneId, target: FileTarget, how: Open, focus: bool) {
    let Some(wid) = app.inner.borrow().state.workspace_of(pane) else {
        return;
    };
    let Some((panel, docs)) = docs_of(app, wid) else { return };
    if let Some(doc) = docs.find(&target.path, None) {
        if how == Open::Pin {
            doc.pin();
        }
        if doc.library.take().is_some() {
            // Asked for by name: theirs to edit.
            doc.sync_edit_actions();
        }
        if let Some(location) = target.location {
            doc.goto(location);
        }
        show(app, wid, doc.id, focus);
        return;
    }
    let doc = Doc::new(app, pane, target.path.clone(), how == Open::Preview, panel.git.clone(), Mode::Edit);
    add_doc(app, wid, &docs, doc.clone(), how);
    doc.load(target.location, focus);
    app.rebuild_workspace(wid);
    show(app, wid, doc.id, focus);
}

/// Show `place` in workspace `wid`: in its tab, or a new preview tab. False if
/// the workspace is gone.
pub(super) fn open_place(app: &AppRc, wid: WorkspaceId, place: &super::code_nav::Place) -> bool {
    let Some(pane) = app.inner.borrow().state.workspace(wid).map(|w| w.focused()) else {
        return false;
    };
    let Some((panel, docs)) = docs_of(app, wid) else { return false };
    let location = (place.line, Some(place.col));
    if let Some(doc) = docs.find(&place.path, None) {
        doc.select.set(place.len);
        doc.goto(location);
        show(app, wid, doc.id, true);
        return true;
    }
    let doc = Doc::new(app, pane, place.path.clone(), true, panel.git.clone(), Mode::Edit);
    doc.library.replace(place.library.clone());
    doc.select.set(place.len);
    add_doc(app, wid, &docs, doc.clone(), Open::Preview);
    doc.load(Some(location), true);
    app.rebuild_workspace(wid);
    show(app, wid, doc.id, true);
    true
}

/// Files of workspace `wid` with edits not on disk yet.
pub(super) fn unsaved_files(app: &AppRc, wid: WorkspaceId) -> Vec<OpenFile> {
    let docs = docs_of(app, wid).map(|(_, docs)| docs.all()).unwrap_or_default();
    docs.iter()
        .filter(|d| d.editing() && d.is_dirty())
        .filter_map(|d| d.open_file())
        .collect()
}

/// What go to definition needs of a tab.
impl Doc {
    pub(super) fn view(&self) -> &sourceview5::View {
        &self.view
    }

    pub(super) fn link(&self) -> Option<&super::code_nav::Link> {
        self.link.get()
    }

    pub(super) fn set_link(&self, link: super::code_nav::Link) {
        let _ = self.link.set(link);
    }

    pub(super) fn colours(&self) -> Option<&super::code_colours::Colours> {
        self.colours.get()
    }

    pub(super) fn set_colours(&self, colours: super::code_colours::Colours) {
        let _ = self.colours.set(colours);
    }

    pub(super) fn suggest(&self) -> Option<&super::code_suggest::Suggest> {
        self.suggest.get()
    }

    pub(super) fn set_suggest(&self, suggest: super::code_suggest::Suggest) {
        let _ = self.suggest.set(suggest);
    }

    /// The text is being replaced by the file's.
    pub(super) fn is_replacing(&self) -> bool {
        self.replacing.get()
    }

    pub(super) fn library_root(&self) -> Option<Option<PathBuf>> {
        self.library.borrow().clone()
    }

    pub(super) fn set_finding(&self, on: bool) {
        if self.finding.replace(on) != on {
            self.sync_edit_actions();
        }
    }

    /// The file as it is in the editor, once loaded.
    pub(super) fn open_file(&self) -> Option<OpenFile> {
        let path = self.loaded.borrow().as_ref()?.path.clone();
        let (_, language) = crate::lsp::lang_of(&path)?;
        let (start, end) = self.buffer.bounds();
        let text = self.buffer.text(&start, &end, true).to_string();
        Some(OpenFile { path, language, text })
    }
}

/// The tab bar follows the title, preview and unsaved state of `doc`.
fn sync_tab_of(app: &AppRc, doc: &Doc) {
    let w = app.weak();
    doc.set_on_change(Rc::new(move || {
        if let Some(a) = w.upgrade() {
            super::tabs::sync(&a);
        }
    }));
}

/// `from` is called `to` now: its tab, or those of the files in it, show the
/// file at its new place, at the same line. Diff tabs close, as git compares by
/// path. The files have no unsaved edits.
pub(super) fn path_moved(app: &AppRc, wid: WorkspaceId, from: &Path, to: &Path) {
    let Some((panel, docs)) = docs_of(app, wid) else { return };
    let shown = docs.shown.get();
    let focused = has_focus(app);
    for old in docs.all() {
        let Some(path) = crate::filetree::moved(&old.path, from, to) else {
            continue;
        };
        if old.mode != Mode::Edit {
            discard(app, wid, old.id);
            continue;
        }
        let doc = Doc::new(app, old.source.get(), path, old.is_preview(), panel.git.clone(), Mode::Edit);
        sync_tab_of(app, &doc);
        let cursor = old.buffer.iter_at_mark(&old.buffer.get_insert());
        let location = (cursor.line() as u32 + 1, Some(cursor.line_offset() as u32 + 1));
        if let Some(slot) = docs.list.borrow_mut().iter_mut().find(|d| d.id == old.id) {
            *slot = doc.clone();
        }
        let was_shown = shown == Some(old.id);
        if was_shown {
            docs.shown.set(Some(doc.id));
        }
        old.dispose();
        doc.load(Some(location), was_shown && focused);
        app.rebuild_workspace(wid);
        if was_shown {
            show(app, wid, doc.id, focused);
        }
    }
}

/// `path` went to the trash: close its tab, or those of the files in it.
pub(super) fn path_removed(app: &AppRc, wid: WorkspaceId, path: &Path) {
    let Some((panel, docs)) = docs_of(app, wid) else { return };
    let tree_had_focus = !has_focus(app);
    for doc in docs.all().into_iter().filter(|d| d.path.starts_with(path)) {
        discard(app, wid, doc.id);
    }
    // The next tab took the focus; keep it where the user is working.
    if tree_had_focus {
        panel.focus_tree();
    }
}

/// Put a new tab in the list: in place of the preview tab when `how` is
/// Preview, else at the end.
fn add_doc(app: &AppRc, _wid: WorkspaceId, docs: &Docs, doc: Rc<Doc>, how: Open) {
    sync_tab_of(app, &doc);
    let replaced = {
        let mut list = docs.list.borrow_mut();
        let old = (how == Open::Preview)
            .then(|| list.iter().position(|d| d.preview.get() && d.pending_edits().is_none()))
            .flatten();
        match old {
            Some(i) => Some(std::mem::replace(&mut list[i], doc.clone())),
            None => {
                list.push(doc.clone());
                None
            }
        }
    };
    if let Some(old) = replaced {
        old.dispose();
    }
}

/// Open the diff tab of a Source Control entry (`top` is its repository).
/// Conflicted files open in an editor tab.
pub(super) fn open_diff(app: &AppRc, wid: WorkspaceId, entry: &scm::Entry, top: &Path, how: Open, focus: bool) {
    let Some(pane) = app.inner.borrow().state.workspace(wid).map(|w| w.focused()) else {
        return;
    };
    let pair = match (entry.group, entry.mark) {
        (scm::Group::Merge, _) => {
            open(
                app,
                pane,
                FileTarget {
                    path: entry.path.clone(),
                    location: None,
                },
                how,
                focus,
            );
            return;
        }
        (scm::Group::Staged, _) => Pair::HeadIndex,
        (scm::Group::Changes, gitfiles::Mark::Untracked) => Pair::NewFile,
        (scm::Group::Changes, _) => Pair::IndexWorking,
    };
    let Some((panel, docs)) = docs_of(app, wid) else { return };
    if let Some(doc) = docs.find(&entry.path, Some(pair)) {
        if how == Open::Pin {
            doc.pin();
        }
        show(app, wid, doc.id, focus);
        return;
    }
    let src = DiffSource {
        pair,
        top: top.to_path_buf(),
        rel: entry.rel.clone(),
        index_mode: entry.mode.clone(),
    };
    let doc = Doc::new(
        app,
        pane,
        entry.path.clone(),
        how == Open::Preview,
        panel.git.clone(),
        Mode::Diff(src),
    );
    add_doc(app, wid, &docs, doc.clone(), how);
    doc.load(None, focus);
    app.rebuild_workspace(wid);
    show(app, wid, doc.id, focus);
}

/// Open the changes of `path` (staged or not) in a diff tab of the
/// workspace holding `pane`. Looks the file up with `git status` first.
pub(super) fn open_changes_of(app: &AppRc, pane: PaneId, path: &Path, staged: bool, how: Open) {
    let Some(wid) = app.inner.borrow().state.workspace_of(pane) else {
        return;
    };
    let dir = path.parent().unwrap_or(path).to_path_buf();
    let want = path.to_path_buf();
    let app_weak = app.weak();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || scm::status(&dir)).await;
        let Some(app) = app_weak.upgrade() else { return };
        match result {
            Ok(Ok(repo)) => match pick_entry(&repo, &want, staged) {
                Some(entry) => open_diff(&app, wid, &entry, &repo.top, how, true),
                None => app.toast("This file has no changes."),
            },
            Ok(Err(e)) => app.toast(&e.message),
            Err(_) => app.toast("Git was interrupted."),
        }
    });
}

/// The entry of `path` in `repo`: staged or not as asked, else whichever exists.
pub(super) fn pick_entry(repo: &scm::Repo, path: &Path, staged: bool) -> Option<scm::Entry> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mine: Vec<&scm::Entry> = repo
        .entries
        .iter()
        .filter(|e| e.path == path || e.path.canonicalize().ok().as_deref() == Some(canonical.as_path()))
        .collect();
    let want = if staged { scm::Group::Staged } else { scm::Group::Changes };
    mine.iter()
        .find(|e| e.group == want)
        .or_else(|| mine.iter().find(|e| e.group == scm::Group::Merge))
        .or_else(|| mine.first())
        .map(|e| (*e).clone())
}

/// Theme or `[git]` settings changed: restyle open diff tabs.
pub(super) fn apply_diff_settings(app: &AppRc) {
    let (colors, git) = {
        let i = app.inner.borrow();
        (i.theme.diff_colors(), i.config.git.clone())
    };
    let panels: Vec<_> = app.file_panels.borrow().values().cloned().collect();
    for p in &panels {
        p.scm.set_tree(git.default_view == "tree");
    }
    for d in panels.iter().flat_map(|p| p.docs.all()).filter_map(|d| d.diff_view()) {
        d.set_colors(colors);
        d.set_ignore_whitespace(git.ignore_whitespace);
        match git.diff_layout.as_str() {
            "side-by-side" => d.set_layout(super::diff_view::Layout::SideBySide),
            "inline" => d.set_layout(super::diff_view::Layout::Inline),
            _ => d.set_auto_layout(true),
        }
    }
}

/// The zoom changed the text size: diffs line their sides up again.
pub(super) fn text_size_changed(app: &AppRc) {
    let panels: Vec<_> = app.file_panels.borrow().values().cloned().collect();
    for d in panels.iter().flat_map(|p| p.docs.all()).filter_map(|d| d.diff_view()) {
        d.refit();
    }
}

/// Git state changed (a stage, commit, checkout…): refresh every diff tab's
/// left side and the explorer letters.
pub(super) fn git_changed(app: &AppRc) {
    let panels: Vec<_> = app.file_panels.borrow().values().cloned().collect();
    for panel in panels {
        for doc in panel.docs.all() {
            doc.refresh_diff_base();
        }
        panel.git_changed();
    }
}

/// Show file tab `id` of workspace `wid` (switching workspace if needed).
pub(super) fn show(app: &AppRc, wid: WorkspaceId, id: DocId, focus: bool) {
    let Some((_, docs)) = docs_of(app, wid) else { return };
    let Some(doc) = docs.get(id) else { return };
    docs.shown.set(Some(id));
    if app.inner.borrow().state.active != Some(wid) {
        // Shows the file tab, since it is now the workspace's shown tab.
        app.select_workspace(wid);
    } else if let Some(bar) = app.tab_bars.borrow().get(&wid) {
        bar.show(super::tabs::Entry::File(id));
    }
    if focus {
        doc.focus();
    }
    app.refresh();
}

/// Close file tab `id`. Unsaved edits are saved first when autosave is on;
/// otherwise the user is asked before they are thrown away.
pub(super) fn close(app: &AppRc, wid: WorkspaceId, id: DocId) {
    let Some((_, docs)) = docs_of(app, wid) else { return };
    let Some(doc) = docs.get(id) else { return };
    if let Some(message) = doc.pending_edits() {
        let w = app.weak();
        if doc.after_autosave(Box::new(move || {
            if let Some(a) = w.upgrade() {
                close(&a, wid, id);
            }
        })) {
            return;
        }
        if doc.saving.get() {
            app.toast(message);
            return;
        }
        let w = app.weak();
        super::dialogs::confirm(
            app,
            "Close without saving?",
            &format!("Your edits to {} will be lost.", doc.title()),
            "Close Without Saving",
            move || {
                if let Some(a) = w.upgrade() {
                    discard(&a, wid, id);
                }
            },
        );
        return;
    }
    discard(app, wid, id);
}

fn discard(app: &AppRc, wid: WorkspaceId, id: DocId) {
    let Some((_, docs)) = docs_of(app, wid) else { return };
    let (doc, next) = {
        let mut list = docs.list.borrow_mut();
        let Some(i) = list.iter().position(|d| d.id == id) else { return };
        let doc = list.remove(i);
        // The tab that takes its place on screen: its right neighbour, else its left.
        let next = list.get(i).or_else(|| i.checked_sub(1).and_then(|j| list.get(j))).map(|d| d.id);
        (doc, next)
    };
    let was_shown = docs.shown.get() == Some(id);
    doc.dispose();
    if was_shown {
        docs.shown.set(next);
    }
    app.rebuild_workspace(wid);
    if !was_shown {
        return;
    }
    match next {
        Some(next) => show(app, wid, next, true),
        None => {
            let pane = app.inner.borrow().state.workspace(wid).map(|w| w.focused());
            if let Some(pane) = pane {
                app.focus_pane(pane);
            }
        }
    }
}

/// Move file tab `id` to place `index` among the file tabs.
pub(super) fn move_doc(app: &AppRc, wid: WorkspaceId, id: DocId, index: usize) {
    let Some((_, docs)) = docs_of(app, wid) else { return };
    {
        let mut list = docs.list.borrow_mut();
        let Some(i) = list.iter().position(|d| d.id == id) else { return };
        let doc = list.remove(i);
        let index = index.min(list.len());
        list.insert(index, doc);
    }
    app.rebuild_workspace(wid);
    app.refresh();
}

/// Keep file tab `id` (double click on the tab or the explorer row).
pub(super) fn pin(app: &AppRc, wid: WorkspaceId, id: DocId) {
    if let Some(doc) = docs_of(app, wid).and_then(|(_, docs)| docs.get(id)) {
        doc.pin();
    }
}

/// "Ln 12, Col 4 · Rust" at the right of the status bar while a loaded file
/// tab is on screen; hidden otherwise.
pub(super) fn sync_position(app: &AppRc) {
    let text = shown(app).and_then(|(_, d)| d.position_text());
    app.editor_position.set_visible(text.is_some());
    if let Some(text) = text.filter(|t| app.editor_position.label() != *t) {
        app.editor_position.set_label(&text);
    }
}

impl Doc {
    fn position_text(&self) -> Option<String> {
        if let Some(v) = self.viewer.as_ref().filter(|_| self.view_mode.get() == ViewMode::Viewer) {
            return v.status_text();
        }
        self.loaded.borrow().as_ref()?;
        let at = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let column = self.view.visual_column(&at) + 1;
        let language = self
            .buffer
            .language()
            .map_or_else(|| "Plain text".to_string(), |l| l.name().to_string());
        Some(format!("Ln {}, Col {column} · {language}", at.line() + 1))
    }
}

/// The file tab on screen in the active workspace, if any.
pub(super) fn shown(app: &AppRc) -> Option<(WorkspaceId, Rc<Doc>)> {
    let wid = app.inner.borrow().state.active?;
    let (_, docs) = docs_of(app, wid)?;
    Some((wid, docs.shown()?))
}

/// The shown file tab, if the keyboard focus is in it.
fn focused(app: &AppRc) -> Option<Rc<Doc>> {
    let focus = gtk4::prelude::GtkWindowExt::focus(&app.window)?;
    shown(app).map(|(_, d)| d).filter(|d| d.has_focus_within(&focus))
}

fn focused_view(app: &AppRc) -> Option<sourceview5::View> {
    let doc = focused(app)?;
    let focus = gtk4::prelude::GtkWindowExt::focus(&app.window)?;
    (focus == *doc.view.upcast_ref::<gtk4::Widget>()).then(|| doc.view.clone())
}

pub fn has_focus(app: &AppRc) -> bool {
    focused(app).is_some()
}

pub fn copy_text(app: &AppRc) -> bool {
    let Some(view) = focused_view(app) else { return false };
    view.buffer().copy_clipboard(&view.clipboard());
    true
}

pub fn paste_text(app: &AppRc) -> bool {
    let Some(view) = focused_view(app).filter(|v| v.is_editable()) else {
        return false;
    };
    view.buffer().paste_clipboard(&view.clipboard(), None, true);
    true
}

#[derive(Clone, Copy)]
enum FindStep {
    Incremental,
    Next,
    Previous,
}

struct FindBar {
    row: gtk4::Grid,
    entry: gtk4::Entry,
    toggle: gtk4::ToggleButton,
    replacement: gtk4::Entry,
    actions: gtk4::Box,
    count: gtk4::Label,
    context: sourceview5::SearchContext,
    current: Cell<Option<(i32, i32)>>,
}

impl FindBar {
    fn new(doc: &Rc<Doc>) -> Self {
        let settings = sourceview5::SearchSettings::builder()
            .wrap_around(true)
            .case_sensitive(false)
            .build();
        let context = sourceview5::SearchContext::new(&doc.buffer, Some(&settings));
        let row = gtk4::Grid::builder()
            .column_spacing(4)
            .row_spacing(4)
            .halign(gtk4::Align::End)
            .build();
        row.add_css_class("editor-find-bar");
        let toggle = gtk4::ToggleButton::builder()
            .icon_name("pan-end-symbolic")
            .tooltip_text("Toggle Replace")
            .focus_on_click(false)
            .build();
        toggle.add_css_class("flat");
        toggle.set_widget_name("toggle-replace");
        row.attach(&toggle, 0, 0, 1, 2);
        let entry = gtk4::Entry::builder().placeholder_text("Find in file").width_chars(22).build();
        entry.set_widget_name("editor-find");
        row.attach(&entry, 1, 0, 1, 1);
        let nav = gtk4::Box::new(Orientation::Horizontal, 2);
        let count = gtk4::Label::builder().width_chars(9).build();
        count.add_css_class("dim-label");
        nav.append(&count);
        row.attach(&nav, 2, 0, 1, 1);

        let replacement = gtk4::Entry::builder().placeholder_text("Replace").visible(false).build();
        replacement.set_widget_name("editor-replace");
        row.attach(&replacement, 1, 1, 1, 1);
        let actions = gtk4::Box::new(Orientation::Horizontal, 4);
        actions.set_visible(false);
        actions.set_sensitive(false);
        row.attach(&actions, 2, 1, 1, 1);
        for (label, name, tooltip, all) in [
            ("Replace", "replace-one", "Replace (Enter)", false),
            ("Replace All", "replace-all", "Replace All (Ctrl+Alt+Enter)", true),
        ] {
            let button = gtk4::Button::builder()
                .label(label)
                .tooltip_text(tooltip)
                .focus_on_click(false)
                .build();
            button.set_widget_name(name);
            let weak = Rc::downgrade(doc);
            button.connect_clicked(move |_| {
                if let Some(doc) = weak.upgrade() {
                    doc.replace_matches(all);
                }
            });
            actions.append(&button);
        }
        let weak = Rc::downgrade(doc);
        toggle.connect_toggled(move |toggle| {
            let Some(doc) = weak.upgrade() else { return };
            let Some(find) = doc.find.get() else { return };
            let open = toggle.is_active();
            toggle.set_icon_name(if open { "pan-down-symbolic" } else { "pan-end-symbolic" });
            find.replacement.set_visible(open);
            find.actions.set_visible(open);
            if open && !find.entry.text().is_empty() {
                find.replacement.grab_focus();
            } else {
                find.entry.grab_focus();
            }
        });
        let weak = Rc::downgrade(doc);
        context.connect_occurrences_count_notify(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.update_find_count();
            }
        });
        let weak = Rc::downgrade(doc);
        doc.buffer.connect_cursor_position_notify(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.update_find_count();
            }
        });
        let weak = Rc::downgrade(doc);
        entry.connect_changed(move |entry| {
            let Some(doc) = weak.upgrade() else { return };
            let query = entry.text();
            settings.set_search_text((!query.is_empty()).then_some(query.as_str()));
            if !query.is_empty() {
                doc.find_match(FindStep::Incremental);
            } else if let Some(find) = doc.find.get() {
                if let Some((start, _)) = find.bounds(&doc.buffer) {
                    doc.buffer.place_cursor(&start);
                }
                find.current.set(None);
                doc.update_find_count();
            }
        });
        for (icon, tooltip, backwards) in [
            ("go-up-symbolic", "Previous match (Shift+Enter)", true),
            ("go-down-symbolic", "Next match (Enter)", false),
        ] {
            let button = bar_button(icon, tooltip, if backwards { "find-previous" } else { "find-next" });
            let weak = Rc::downgrade(doc);
            button.connect_clicked(move |_| {
                if let Some(doc) = weak.upgrade() {
                    doc.find_match(if backwards { FindStep::Previous } else { FindStep::Next });
                }
            });
            nav.append(&button);
        }
        let close = bar_button("window-close-symbolic", "Close search (Esc)", "find-close");
        let weak = Rc::downgrade(doc);
        close.connect_clicked(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.close_find();
            }
        });
        nav.append(&close);
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(doc);
        keys.connect_key_pressed(move |_, key, _, state| {
            use gtk4::gdk::{Key, ModifierType};
            let Some(doc) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let Some(find) = doc.find.get().filter(|f| f.row.is_visible()) else {
                return glib::Propagation::Proceed;
            };
            let mods = state & gtk4::accelerator_get_default_mod_mask();
            if key == Key::Escape && mods.is_empty() {
                doc.close_find();
            } else if matches!(key, Key::Return | Key::KP_Enter) {
                let in_find = find.entry.focus_child().is_some();
                let in_replace = find.replacement.focus_child().is_some();
                if (in_find || in_replace) && find.toggle.is_active() && mods == (ModifierType::CONTROL_MASK | ModifierType::ALT_MASK) {
                    doc.replace_matches(true);
                } else if in_replace && mods.is_empty() {
                    doc.replace_matches(false);
                } else if in_find && (mods.is_empty() || mods == ModifierType::SHIFT_MASK) {
                    doc.find_match(if mods.is_empty() { FindStep::Next } else { FindStep::Previous });
                } else {
                    return glib::Propagation::Proceed;
                }
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
        doc.root.add_controller(keys);
        doc.root.insert_child_after(&row, doc.root.first_child().as_ref());
        Self {
            row,
            entry,
            toggle,
            replacement,
            actions,
            count,
            context,
            current: Cell::new(None),
        }
    }

    fn bulk_edit_fits(&self, buffer: &sourceview5::Buffer, inserted: u64) -> bool {
        let (mut cursor, end) = buffer.bounds();
        let original = buffer.text(&cursor, &end, true);
        let mut bytes = original.len() as u64 + inserted;
        if bytes > MAX_PREVIEW_BYTES && original.is_ascii() && self.entry.text().is_ascii() {
            let removed = self.context.occurrences_count() as u64 * self.entry.text().len() as u64;
            return bytes - removed <= MAX_PREVIEW_BYTES;
        }
        while bytes > MAX_PREVIEW_BYTES {
            let Some((start, stop, false)) = self.context.forward(&cursor) else {
                return false;
            };
            bytes -= buffer.text(&start, &stop, true).len() as u64;
            cursor = stop;
        }
        true
    }

    // On X11, selecting text in an entry can take the primary selection
    // away from the editor. Keep the match only while its caret stays put.
    fn bounds(&self, buffer: &sourceview5::Buffer) -> Option<(gtk4::TextIter, gtk4::TextIter)> {
        buffer.selection_bounds().or_else(|| {
            let (start, end) = self.current.get()?;
            (buffer.cursor_position() == end).then(|| (buffer.iter_at_offset(start), buffer.iter_at_offset(end)))
        })
    }
}

impl Doc {
    fn update_find_count(&self) {
        let Some(find) = self.find.get().filter(|f| f.row.is_visible()) else {
            return;
        };
        find.count.set_tooltip_text(None);
        let total = find.context.occurrences_count();
        find.actions.set_sensitive(total > 0 && self.view.is_editable());
        if total < 0 || find.entry.text().is_empty() {
            find.count.set_label("");
        } else if total == 0 {
            find.count.set_label("No matches");
        } else {
            let position = find
                .bounds(&self.buffer)
                .map_or(0, |(a, b)| find.context.occurrence_position(&a, &b));
            find.count.set_label(&format!("{} of {total}", position.max(0)));
        }
    }

    fn replace_matches(&self, all: bool) {
        let Some(find) = self.find.get() else { return };
        let total = find.context.occurrences_count();
        if !self.view.is_editable() || !self.editing() || self.reloading.get() || total <= 0 || find.entry.text().is_empty() {
            return;
        }
        let text = find.replacement.text();
        let result = if all {
            // Avoid building an oversized buffer. Case-insensitive matches can
            // differ in UTF-8 length, so measure actual matches near the limit.
            let inserted = total as u64 * text.len() as u64;
            if inserted > MAX_PREVIEW_BYTES || !find.bulk_edit_fits(&self.buffer, inserted) {
                find.count.set_label("Over 1 MiB");
                find.count
                    .set_tooltip_text(Some("Replace All would exceed the 1 MiB editor limit."));
                return;
            }
            find.context.replace_all(&text)
        } else {
            // The user may have moved the caret or selected unrelated text.
            let Some((mut start, mut end)) = find
                .bounds(&self.buffer)
                .filter(|(a, b)| find.context.occurrence_position(a, b) > 0)
            else {
                self.find_match(FindStep::Incremental);
                return;
            };
            find.context.replace(&mut start, &mut end, &text).map(|()| {
                self.buffer.place_cursor(&end);
                self.find_match(FindStep::Next);
            })
        };
        if let Err(error) = result {
            find.count.set_label("Replace failed");
            find.count.set_tooltip_text(Some(&error.to_string()));
        }
    }

    fn find_match(&self, step: FindStep) {
        let Some(find) = self.find.get() else { return };
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let (start, end) = find.bounds(&self.buffer).unwrap_or((cursor, cursor));
        let hit = match step {
            FindStep::Previous => find.context.backward(&start),
            FindStep::Next => find.context.forward(&end),
            // Keep the current occurrence while the query is being refined.
            FindStep::Incremental => find.context.forward(&start),
        };
        find.current.set(hit.map(|(start, end, _)| (start.offset(), end.offset())));
        if let Some((mut start, end, _)) = hit {
            self.buffer.select_range(&end, &start);
            self.view.scroll_to_iter(&mut start, 0.1, false, 0.0, 0.0);
        } else if matches!(step, FindStep::Incremental) {
            self.buffer.place_cursor(&start);
        }
    }

    fn close_find(&self) {
        if let Some(find) = self.find.get() {
            find.current.set(None);
            find.row.set_visible(false);
            find.context.settings().set_search_text(None);
            self.view.grab_focus();
        }
    }
}

/// Single-click previews leave keyboard focus in Explorer.
pub fn find_in_file(app: &AppRc, replace: bool) -> bool {
    let Some((_, doc)) = shown(app) else { return false };
    if doc.diff.is_some()
        || doc.content.visible_child_name().as_deref() != Some("text")
        || !(has_focus(app) || super::project_files::has_focus(app))
    {
        return false;
    }
    let find = doc.find.get_or_init(|| FindBar::new(&doc));
    find.row.set_visible(true);
    find.toggle.set_active(replace);
    if replace && !find.entry.text().is_empty() {
        find.replacement.grab_focus();
        find.replacement.select_region(0, -1);
    } else {
        find.entry.grab_focus();
        find.entry.select_region(0, -1);
    }
    let query = find.entry.text();
    if !query.is_empty() {
        find.context.settings().set_search_text(Some(&query));
        doc.find_match(FindStep::Incremental);
    }
    true
}

/// Zoom keys (Ctrl on Linux, ⌘ on macOS) with the focus in an image tab
/// zoom the image instead of the terminal font.
pub(super) fn zoom_shown(app: &AppRc, action: &str) -> bool {
    focused(app)
        .filter(|d| d.view_mode.get() == ViewMode::Viewer)
        .and_then(|d| d.viewer.clone())
        .is_some_and(|v| v.zoom(action))
}

/// Ctrl+S (⌘S on macOS) with the focus in an editor tab.
pub fn save_focused(app: &AppRc) -> bool {
    match focused(app).filter(|d| d.can_save()) {
        Some(doc) => {
            doc.save_now();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_path_bar_shows_folders_then_the_file_name_in_bold() {
        assert_eq!(super::path_markup("~/proj/src/main.rs"), "~ / proj / src / <b>main.rs</b>");
        assert_eq!(super::path_markup("/etc/a&b.conf"), "/ etc / <b>a&amp;b.conf</b>");
        assert_eq!(super::path_markup("notes.md"), "<b>notes.md</b>");
    }

    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn save_preserves_permissions_and_serializes_competing_edits() {
        let dir = std::env::temp_dir().join(format!("oxishell-save-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("script");
        std::fs::write(&path, "initial\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        let original = load_text(&path).unwrap();
        let writes = std::thread::scope(|scope| {
            let a = scope.spawn(|| save_text(&path, &original, "first edit\n"));
            let b = scope.spawn(|| save_text(&path, &original, "second edit\n"));
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(writes.iter().filter(|result| result.is_ok()).count(), 1, "{writes:?}");
        let expected = if writes[0].is_ok() { "first edit\n" } else { "second edit\n" };
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o750);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_refuses_a_removed_file_or_retargeted_symlink() {
        let dir = std::env::temp_dir().join(format!("oxishell-save-links-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("file");
        let other = dir.join("other");
        let link = dir.join("link");
        std::fs::write(&path, "initial").unwrap();
        std::fs::write(&other, "initial").unwrap();
        symlink(&path, &link).unwrap();
        let original = load_text(&link).unwrap();
        std::fs::remove_file(&link).unwrap();
        symlink(&other, &link).unwrap();
        assert!(save_text(&link, &original, "draft").is_err());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "initial");
        std::fs::remove_file(&path).unwrap();
        assert!(save_text(&path, &original, "draft").is_err());
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
