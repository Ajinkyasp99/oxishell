//! Go to definition in editor tabs. With Ctrl (⌘ on macOS) held, the name under
//! the pointer is underlined and a box shows its signature; a click goes to its
//! definition, or on the definition to its uses. F12 does the same at the cursor.
//!
//! The answers come from [`crate::lsp`] on worker threads. A server that isn't
//! there yet is offered for download on a click, never on a hover.

use super::editor::{self, Doc};
use super::AppRc;
use crate::lsp::client::OpenFile;
use crate::lsp::install::{self, Missing};
use crate::lsp::project;
use crate::lsp::service::{Answer, Error, Query, Service};
use crate::lsp::{lang_of, name_at, Hover, Lang, Target};
use crate::model::WorkspaceId;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The pointer rests on a name this long before a server is asked.
const REST: Duration = Duration::from_millis(80);
/// A lookup slower than this shows "Finding definition…".
const SLOW: Duration = Duration::from_millis(300);
/// Servers stop when unused for this long.
const IDLE: Duration = Duration::from_secs(600);
const MAX_BACK: usize = 50;
/// Most results listed.
const MAX_LISTED: usize = 200;

/// Somewhere in a file, to open or go back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Place {
    pub path: PathBuf,
    /// From 1.
    pub line: u32,
    pub col: u32,
    /// Characters to select.
    pub len: u32,
    /// Opened read-only, and looked up in this project.
    pub library: Option<Option<PathBuf>>,
}

/// The window's part: the servers, and where jumps came from.
#[derive(Default)]
pub struct CodeNav {
    service: Arc<Service>,
    back: RefCell<Vec<(WorkspaceId, Place)>>,
    /// The latest jump asked for; an older answer is ignored.
    turn: Cell<u64>,
    installing: Cell<Option<Lang>>,
    idle: RefCell<Option<glib::SourceId>>,
    /// Languages whose server the user doesn't want now: suggestions ask again
    /// after a restart.
    pub(super) declined: RefCell<Vec<Lang>>,
}

impl CodeNav {
    pub(super) fn service(&self) -> Arc<Service> {
        self.service.clone()
    }

    /// The language whose server is being downloaded.
    pub(super) fn installing(&self) -> Option<Lang> {
        self.installing.get()
    }

    /// The app closes.
    pub fn stop(&self) {
        self.service.stop_idle(Duration::ZERO);
    }

    /// Check for unused servers once, [`IDLE`] after the last question.
    pub(super) fn stop_later(app: &AppRc) {
        let w = app.weak();
        let timer = glib::timeout_add_local_once(IDLE, move || {
            let Some(app) = w.upgrade() else { return };
            app.code_nav.idle.take();
            let service = app.code_nav.service.clone();
            glib::spawn_future_local(async move {
                if gio::spawn_blocking(move || service.stop_idle(IDLE)).await.unwrap_or(false) {
                    Self::stop_later(&app);
                }
            });
        });
        if let Some(old) = app.code_nav.idle.replace(Some(timer)) {
            old.remove();
        }
    }
}

/// A name in the text, counted from 0: its line, first column, and the column
/// after its last.
pub(super) type Word = (i32, i32, i32);

/// One editor's part: the underlined name and the box above it.
pub(super) struct Link {
    pointer: Cell<Option<(f64, f64)>>,
    word: Cell<Option<Word>>,
    timer: RefCell<Option<glib::SourceId>>,
    /// A question about a name is on its way; the next one waits for it.
    asking: Cell<bool>,
    tag: gtk4::TextTag,
    /// Drawn in the text view, not a popover: a popover's surface, even its
    /// shadow, takes the pointer from the text, which would hide it again.
    hint: gtk4::Box,
    signature: gtk4::Label,
    docs: gtk4::Label,
}

fn primary_key(key: gdk::Key) -> bool {
    if cfg!(target_os = "macos") {
        matches!(key, gdk::Key::Meta_L | gdk::Key::Meta_R)
    } else {
        matches!(key, gdk::Key::Control_L | gdk::Key::Control_R)
    }
}

fn is_primary(state: gdk::ModifierType) -> bool {
    state & gtk4::accelerator_get_default_mod_mask() == super::primary_mask()
}

/// Ctrl/⌘ pressed or released with the pointer already on a name.
pub(super) fn install(app: &AppRc) {
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let w = app.weak();
    keys.connect_key_pressed(move |_, key, _, state| {
        if let Some((app, doc)) = w.upgrade().and_then(|a| editor::shown(&a).map(|(_, d)| (a, d))) {
            let held = primary_key(key) && (state & gtk4::accelerator_get_default_mod_mask()).is_empty();
            point(&app, &doc, held);
        }
        glib::Propagation::Proceed
    });
    let w = app.weak();
    keys.connect_key_released(move |_, _, _, _| {
        if let Some((_, doc)) = w.upgrade().and_then(|a| editor::shown(&a)) {
            clear(&doc);
        }
    });
    app.window.add_controller(keys);
}

/// Pointer handling for an editor tab whose language has a server.
pub(super) fn attach(app: &AppRc, doc: &Rc<Doc>) {
    let view = doc.view();
    let signature = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(80)
        .build();
    signature.add_css_class("monospace");
    signature.set_widget_name("nav-signature");
    let docs = gtk4::Label::builder().xalign(0.0).wrap(true).max_width_chars(80).lines(14).build();
    docs.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    docs.add_css_class("nav-docs");
    let hint = gtk4::Box::new(Orientation::Vertical, 6);
    hint.append(&signature);
    hint.append(&docs);
    hint.set_widget_name("nav-hint");
    hint.add_css_class("nav-hint");
    hint.set_can_target(false);
    hint.set_visible(false);
    view.add_overlay(&hint, 0, 0);
    let tag = gtk4::TextTag::builder().underline(gtk4::pango::Underline::Single).build();
    view.buffer().tag_table().add(&tag);
    doc.set_link(Link {
        pointer: Cell::default(),
        word: Cell::default(),
        timer: RefCell::default(),
        asking: Cell::default(),
        tag,
        hint,
        signature,
        docs,
    });

    let motion = gtk4::EventControllerMotion::new();
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    motion.connect_motion(move |c, x, y| {
        if let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) {
            if let Some(link) = doc.link() {
                link.pointer.set(Some((x, y)));
            }
            point(&app, &doc, is_primary(c.current_event_state()));
        }
    });
    let weak = Rc::downgrade(doc);
    motion.connect_leave(move |_| {
        if let Some(doc) = weak.upgrade() {
            if let Some(link) = doc.link() {
                link.pointer.set(None);
            }
            clear(&doc);
        }
    });
    view.add_controller(motion);

    let click = gtk4::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    // Before the text view, which would move the cursor and start a selection.
    click.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let pressed: Rc<Cell<Option<Word>>> = Rc::default();
    let (weak, p) = (Rc::downgrade(doc), pressed.clone());
    click.connect_pressed(move |g, _, x, y| {
        let word = weak
            .upgrade()
            .filter(|_| is_primary(g.current_event_state()))
            .and_then(|d| word_under(&d, x, y));
        p.set(word);
        if word.is_some() {
            g.set_state(gtk4::EventSequenceState::Claimed);
        }
    });
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    click.connect_released(move |_, _, x, y| {
        let (Some(doc), Some(app), Some(word)) = (weak.upgrade(), w.upgrade(), pressed.take()) else {
            return;
        };
        // Moved off the name before letting go: changed their mind.
        if word_under(&doc, x, y) == Some(word) {
            clear(&doc);
            go(&app, &doc, word);
        }
    });
    view.add_controller(click);

    let weak = Rc::downgrade(doc);
    view.buffer().connect_changed(move |_| {
        if let Some(doc) = weak.upgrade() {
            clear(&doc);
        }
    });
    let weak = Rc::downgrade(doc);
    view.connect_unmap(move |_| {
        if let Some(doc) = weak.upgrade() {
            clear(&doc);
        }
    });
}

fn line_text(doc: &Doc, line: i32) -> Option<String> {
    let buffer = doc.view().buffer();
    let start = buffer.iter_at_line(line)?;
    let mut end = start;
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    Some(buffer.text(&start, &end, true).to_string())
}

fn word_at(doc: &Doc, line: i32, col: i32) -> Option<Word> {
    let (start, end) = name_at(&line_text(doc, line)?, col as usize)?;
    Some((line, start as i32, end as i32))
}

fn word_under(doc: &Doc, x: f64, y: f64) -> Option<Word> {
    let view = doc.view();
    let (x, y) = view.window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
    let at = view.iter_at_location(x, y)?;
    word_at(doc, at.line(), at.line_offset())
}

fn bounds(doc: &Doc, (line, start, end): Word) -> Option<(gtk4::TextIter, gtk4::TextIter)> {
    let buffer = doc.view().buffer();
    Some((buffer.iter_at_line_offset(line, start)?, buffer.iter_at_line_offset(line, end)?))
}

/// Where a name is in its view, to put a popover at.
fn rectangle(doc: &Doc, word: Word) -> Option<gdk::Rectangle> {
    let (start, end) = bounds(doc, word)?;
    let view = doc.view();
    let (a, b) = (view.iter_location(&start), view.iter_location(&end));
    let (x, y) = view.buffer_to_window_coords(gtk4::TextWindowType::Widget, a.x(), a.y());
    Some(gdk::Rectangle::new(x, y, (b.x() - a.x()).max(1), a.height()))
}

/// The pointer is where it is, with Ctrl/⌘ held or not.
fn point(app: &AppRc, doc: &Rc<Doc>, held: bool) {
    let Some(link) = doc.link() else { return };
    let word = link.pointer.get().filter(|_| held).and_then(|(x, y)| word_under(doc, x, y));
    if word == link.word.get() {
        return;
    }
    clear(doc);
    if word.is_none() {
        return;
    }
    link.word.set(word);
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    link.timer.replace(Some(glib::timeout_add_local_once(REST, move || {
        if let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) {
            if let Some(link) = doc.link() {
                link.timer.take();
            }
            ask_hover(&app, &doc);
        }
    })));
}

fn clear(doc: &Doc) {
    let Some(link) = doc.link() else { return };
    if let Some(timer) = link.timer.take() {
        timer.remove();
    }
    if link.word.take().is_none() {
        return;
    }
    let view = doc.view();
    let buffer = view.buffer();
    buffer.remove_tag(&link.tag, &buffer.start_iter(), &buffer.end_iter());
    view.set_cursor_from_name(Some("text"));
    link.hint.set_visible(false);
}

fn ask_hover(app: &AppRc, doc: &Rc<Doc>) {
    let Some(link) = doc.link() else { return };
    let Some(word) = link.word.get().filter(|_| !link.asking.get()) else {
        return;
    };
    let Some(question) = Question::new(app, doc, word) else { return };
    link.asking.set(true);
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    let service = app.code_nav.service.clone();
    glib::spawn_future_local(async move {
        let answer = gio::spawn_blocking(move || service.hover(&question.query())).await;
        let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) else {
            return;
        };
        CodeNav::stop_later(&app);
        let Some(link) = doc.link() else { return };
        link.asking.set(false);
        if link.word.get() != Some(word) {
            // On another name by now.
            if link.word.get().is_some() && link.timer.borrow().is_none() {
                ask_hover(&app, &doc);
            }
            return;
        }
        match answer {
            Ok(Ok((hover, found))) => show_link(&doc, word, hover, found),
            // A click offers the download.
            Ok(Err(Error::Missing(_))) => show_link(&doc, word, None, true),
            _ => {}
        }
    });
}

fn show_link(doc: &Doc, word: Word, hover: Option<Hover>, found: bool) {
    let (Some(link), Some((start, end))) = (doc.link(), bounds(doc, word)) else {
        return;
    };
    let view = doc.view();
    if found {
        let dark = adw::StyleManager::default().is_dark();
        let color = if dark { "#62a0ea" } else { "#1a5fb4" };
        link.tag.set_foreground(Some(color));
        // Over the syntax colours, whose tags are made as the text is read.
        link.tag.set_priority(view.buffer().tag_table().size() - 1);
        view.buffer().apply_tag(&link.tag, &start, &end);
        view.set_cursor_from_name(Some("pointer"));
    }
    let Some(hover) = hover else { return };
    link.signature.set_label(&hover.signature);
    link.signature.set_visible(!hover.signature.is_empty());
    link.docs.set_label(&hover.docs);
    link.docs.set_visible(!hover.docs.is_empty());
    link.hint.set_size_request(-1, -1);
    link.hint.set_visible(true);
    // Above the name, or below it near the top; moved left to stay in sight.
    let (at, seen) = (view.iter_location(&start), view.visible_rect());
    let (_, wide, ..) = link.hint.measure(Orientation::Horizontal, -1);
    let wide = wide.min(seen.width());
    let (_, high, ..) = link.hint.measure(Orientation::Vertical, wide);
    let x = at.x().min(seen.x() + seen.width() - wide).max(seen.x());
    let above = at.y() - high - 4;
    let y = if above >= seen.y() { above } else { at.y() + at.height() + 4 };
    link.hint.set_size_request(wide, -1);
    view.move_overlay(&link.hint, x, y);
}

/// What the window knows, gathered on its thread; the rest of the question is
/// read from the disk on a worker.
pub(super) struct Question {
    lang: Lang,
    file: OpenFile,
    word: Word,
    name: String,
    /// The project of a library file is the one it was opened from.
    root: Option<Option<PathBuf>>,
    folder: Option<PathBuf>,
    python: String,
    env_files: Vec<PathBuf>,
    unsaved: Vec<OpenFile>,
}

impl Question {
    pub(super) fn new(app: &AppRc, doc: &Rc<Doc>, word: Word) -> Option<Question> {
        let file = doc.open_file()?;
        let (lang, _) = lang_of(&file.path)?;
        let (line, start, end) = word;
        let name = line_text(doc, line)?
            .chars()
            .skip(start as usize)
            .take((end - start) as usize)
            .collect();
        let (wid, _) = editor::shown(app)?;
        let i = app.inner.borrow();
        let ws = i.state.workspace(wid)?;
        let focused = ws.focused();
        // The terminal in use first; its environment is the one people mean.
        let mut panes = ws.panes();
        panes.sort_by_key(|p| *p != focused);
        Some(Question {
            lang,
            word,
            name,
            root: doc.library_root(),
            folder: i.panes.get(&focused).and_then(|p| p.cwd.clone()),
            python: i.config.editor.python_path.clone(),
            env_files: panes.into_iter().map(crate::shellint::env_file).collect(),
            unsaved: editor::unsaved_files(app, wid)
                .into_iter()
                .filter(|f| f.path != file.path && lang_of(&f.path).is_some_and(|(l, _)| l == lang))
                .collect(),
            file,
        })
    }

    /// Blocking: looks at folders.
    pub(super) fn query(self) -> Query {
        let home = crate::paths::home();
        let home = home.canonicalize().unwrap_or(home);
        let folder = self.folder.and_then(|f| f.canonicalize().ok());
        let root = self
            .root
            .unwrap_or_else(|| project::root_of(&self.file.path, folder.as_deref(), &home));
        let env = if self.lang == Lang::Python {
            let active = self
                .env_files
                .iter()
                .find_map(|f| crate::shellint::parse_env_dir(&std::fs::read_to_string(f).ok()?));
            project::python_env(&self.python, active.as_deref(), &self.file.path, root.as_deref())
        } else {
            Default::default()
        };
        Query {
            lang: self.lang,
            file: self.file,
            line: self.word.0 as usize,
            col: self.word.1 as usize,
            name: self.name,
            root,
            env,
            unsaved: self.unsaved,
        }
    }
}

/// F12 or the palette: the name at the cursor of the tab on screen.
pub(super) fn go_at_cursor(app: &AppRc) {
    let Some((_, doc)) = editor::shown(app) else { return };
    if doc.link().is_none() {
        app.toast("Go to definition works in Python, JavaScript and TypeScript editor tabs.");
        return;
    }
    let buffer = doc.view().buffer();
    let at = buffer.iter_at_mark(&buffer.get_insert());
    if let Some(word) = word_at(&doc, at.line(), at.line_offset()) {
        go(app, &doc, word);
    }
}

fn go(app: &AppRc, doc: &Rc<Doc>, word: Word) {
    let Some(question) = Question::new(app, doc, word) else { return };
    let (lang, name) = (question.lang, question.name.clone());
    let nav = &app.code_nav;
    let turn = nav.turn.get() + 1;
    nav.turn.set(turn);
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    let slow = glib::timeout_add_local_once(SLOW, {
        let (weak, w) = (weak.clone(), w.clone());
        move || {
            if let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) {
                doc.set_finding(app.code_nav.turn.get() == turn);
            }
        }
    });
    let service = nav.service.clone();
    glib::spawn_future_local(async move {
        let answer = gio::spawn_blocking(move || {
            let query = question.query();
            (service.go(&query), query.root)
        })
        .await;
        if glib::MainContext::default().find_source_by_id(&slow).is_some() {
            slow.remove();
        }
        let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) else {
            return;
        };
        doc.set_finding(false);
        CodeNav::stop_later(&app);
        // Another jump, or another tab, in the meantime.
        if app.code_nav.turn.get() != turn || !editor::shown(&app).is_some_and(|(_, d)| Rc::ptr_eq(&d, &doc)) {
            return;
        }
        let Ok((answer, root)) = answer else { return };
        match answer {
            Ok(Answer::Definition(found)) if found.is_empty() => app.toast(&format!("No definition found for {name}")),
            Ok(Answer::Uses(found)) if found.is_empty() => app.toast(&format!("{name} is defined here, and not used elsewhere")),
            Ok(Answer::Definition(found)) => offer(&app, &doc, word, found, root, "definitions"),
            Ok(Answer::Uses(found)) => offer(&app, &doc, word, found, root, "uses"),
            Err(Error::Missing(missing)) => set_up(&app, &doc, word, lang, missing),
            Err(Error::Failed(message)) => app.toast(&message),
        }
    });
}

/// Go to the only result, or list them.
fn offer(app: &AppRc, doc: &Rc<Doc>, word: Word, mut found: Vec<Target>, root: Option<PathBuf>, what: &str) {
    if found.len() == 1 {
        jump(app, doc, word, &found.remove(0), root);
        return;
    }
    let Some(at) = rectangle(doc, word) else { return };
    let title = gtk4::Label::builder()
        .label(format!("{} {what}", found.len()))
        .xalign(0.0)
        .css_classes(["nav-title"])
        .build();
    let list = gtk4::ListBox::new();
    list.set_widget_name("nav-results");
    list.add_css_class("nav-results");
    list.set_activate_on_single_click(true);
    found.truncate(MAX_LISTED);
    for t in &found {
        let row = gtk4::Box::new(Orientation::Vertical, 1);
        let place = gtk4::Box::new(Orientation::Horizontal, 8);
        let name = t.path.file_name().unwrap_or_default().to_string_lossy();
        place.append(&gtk4::Label::new(Some(&format!("{name}:{}", t.line))));
        let folder = t.path.parent().unwrap_or(&t.path);
        let shown = root.as_deref().and_then(|r| folder.strip_prefix(r).ok());
        let shown = shown.map_or_else(|| crate::meta::display_path(folder), |f| f.display().to_string());
        place.append(
            &gtk4::Label::builder()
                .label(shown)
                .ellipsize(gtk4::pango::EllipsizeMode::Start)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
        row.append(&place);
        row.append(
            &gtk4::Label::builder()
                .label(&t.text)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .max_width_chars(70)
                .xalign(0.0)
                .css_classes(["monospace", "nav-line"])
                .build(),
        );
        list.append(&row);
    }
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(320)
        .child(&list)
        .build();
    let content = gtk4::Box::new(Orientation::Vertical, 4);
    content.set_size_request(320, -1);
    content.append(&title);
    content.append(&scroll);
    let pop = gtk4::Popover::builder().child(&content).has_arrow(false).build();
    pop.add_css_class("nav-list");
    pop.set_parent(doc.view());
    pop.set_pointing_to(Some(&at));
    pop.connect_closed(super::motion::unparent_closed_popover);
    let (p, weak, w) = (pop.downgrade(), Rc::downgrade(doc), app.weak());
    list.connect_row_activated(move |_, row| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        if let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) {
            jump(&app, &doc, word, &found[row.index() as usize], root.clone());
        }
    });
    pop.popup();
    if let Some(first) = list.row_at_index(0) {
        list.select_row(Some(&first));
        first.grab_focus();
    }
}

fn jump(app: &AppRc, doc: &Rc<Doc>, word: Word, to: &Target, root: Option<PathBuf>) {
    let Some((wid, _)) = editor::shown(app) else { return };
    let Some(from) = doc.open_file() else { return };
    {
        let mut back = app.code_nav.back.borrow_mut();
        back.push((
            wid,
            Place {
                line: word.0 as u32 + 1,
                col: word.1 as u32 + 1,
                len: 0,
                library: doc.library_root(),
                path: from.path.clone(),
            },
        ));
        if back.len() > MAX_BACK {
            back.remove(0);
        }
    }
    // Without a project, the file's own folder stands for it.
    let own = root.as_deref().or(from.path.parent()).unwrap_or(&from.path);
    let library = project::is_library(&to.path, own).then_some(root.clone());
    let place = Place {
        path: to.path.clone(),
        line: to.line,
        col: to.col,
        len: to.end_col - to.col,
        library,
    };
    editor::open_place(app, wid, &place);
}

/// Back to where the last jump started.
pub(super) fn go_back(app: &AppRc) {
    loop {
        let Some((wid, place)) = app.code_nav.back.borrow_mut().pop() else {
            return;
        };
        // Its workspace or file may be gone: then the one before it.
        if place.path.is_file() && editor::open_place(app, wid, &place) {
            return;
        }
    }
}

/// The server isn't there: say what is needed, or ask to download it, and
/// carry on with the jump afterwards.
fn set_up(app: &AppRc, doc: &Rc<Doc>, word: Word, lang: Lang, missing: Missing) {
    let node = install::find_tool(if missing == Missing::Node { "node" } else { "npm" });
    if node.is_none() {
        let dialog = adw::AlertDialog::new(
            Some("Node.js is needed"),
            Some(&format!(
                "Go to definition for {} uses a language server that oxishell gets with npm, and npm was not found.\n\nInstall Node.js from nodejs.org or your package manager, then try again.",
                lang.name()
            )),
        );
        dialog.add_response("close", "Close");
        dialog.present(Some(&app.window));
        return;
    }
    if app.code_nav.installing.get().is_some() {
        app.toast("Still downloading. Try again in a moment.");
        return;
    }
    let what = install::describe(lang);
    let dialog = adw::AlertDialog::new(
        Some(&format!("Set up go to definition for {}?", lang.name())),
        Some(&format!(
            "oxishell will download {what} from the npm registry (about 40 MB on disk) into {}.\n\nIt runs on this computer, only while you use it. Your code is not sent anywhere.",
            crate::meta::display_path(&crate::paths::data_dir())
        )),
    );
    dialog.set_widget_name("nav-setup");
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("download", "Download");
    dialog.set_response_appearance("download", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("download"));
    dialog.set_close_response("cancel");
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    dialog.connect_response(None, move |_, response| {
        let Some(app) = w.upgrade().filter(|_| response == "download") else {
            return;
        };
        let weak = weak.clone();
        download(&app, lang, move |app| {
            let here = editor::shown(app).map(|(_, d)| d);
            if let Some(doc) = weak.upgrade().filter(|d| here.is_some_and(|h| Rc::ptr_eq(&h, d))) {
                go(app, &doc, word);
            }
        });
    });
    dialog.present(Some(&app.window));
}

/// Download the server of `lang`, then do `then` if that worked.
pub(super) fn download(app: &AppRc, lang: Lang, then: impl FnOnce(&AppRc) + 'static) {
    if app.code_nav.installing.get().is_some() {
        app.toast("Still downloading. Try again in a moment.");
        return;
    }
    app.code_nav.installing.set(Some(lang));
    super::code_suggest::setup_changed(app);
    let what = install::describe(lang);
    if !super::code_suggest::setup_shown(app) {
        app.toast(&format!("Downloading {what}…"));
    }
    let w = app.weak();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || install::install(lang)).await;
        let Some(app) = w.upgrade() else { return };
        app.code_nav.installing.set(None);
        super::code_suggest::setup_changed(&app);
        match result {
            Ok(Ok(())) => {
                app.toast(&format!("{what} is ready"));
                then(&app);
            }
            Ok(Err(message)) => app.toast(&message),
            Err(_) => app.toast("The download was interrupted."),
        }
    });
}
