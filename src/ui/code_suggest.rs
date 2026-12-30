//! Suggestions while typing in editor tabs: GtkSourceView's popup, filled with
//! names from the language servers of Go to definition or, in other languages
//! and without a server, with the words of the file. The same on Linux and macOS.
//!
//! A question goes to a worker thread, one per tab at a time. Until its answer
//! is there, the list is narrowed from the names known so far.

use super::code_nav::{CodeNav, Question};
use super::editor::Doc;
use super::{App, AppRc};
use crate::completion::{self, in_word, Item, Kind, Match};
use crate::lsp::install::{self, Missing};
use crate::lsp::service::Error;
use crate::lsp::{lang_of, Lang};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, gio, glib, pango, Orientation};
use sourceview5::prelude::*;
use sourceview5::subclass::prelude::*;
use sourceview5::{CompletionCell, CompletionColumn, CompletionContext, CompletionProposal, CompletionProvider};
use std::cell::{Cell, OnceCell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Rows in sight; the rest scrolls.
const ROWS: u32 = 9;
/// Prose, where every word would open a list.
const PROSE: [&str; 5] = ["markdown", "rst", "asciidoc", "text", "latex"];

mod imp {
    use super::*;

    /// A row of the list.
    #[derive(Default)]
    pub struct Suggestion {
        pub row: OnceCell<(Rc<Vec<Item>>, usize, Match)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Suggestion {
        const NAME: &'static str = "OxiSuggestion";
        type Type = super::Suggestion;
        type Interfaces = (CompletionProposal,);
    }
    impl ObjectImpl for Suggestion {}
    impl CompletionProposalImpl for Suggestion {}

    /// Where the popup gets its rows.
    #[derive(Default)]
    pub struct Suggestions {
        pub(in crate::ui) of: OnceCell<(Weak<App>, Weak<Doc>)>,
    }

    impl Suggestions {
        fn tab(&self) -> Option<(AppRc, Rc<Doc>)> {
            let (app, doc) = self.of.get()?;
            Some((app.upgrade()?, doc.upgrade()?))
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Suggestions {
        const NAME: &'static str = "OxiSuggestions";
        type Type = super::Suggestions;
        type Interfaces = (CompletionProvider,);
    }
    impl ObjectImpl for Suggestions {}

    // Every method is here: the interface has no defaults to fall back on.
    impl CompletionProviderImpl for Suggestions {
        fn title(&self) -> Option<glib::GString> {
            None
        }

        fn priority(&self, _: &CompletionContext) -> i32 {
            0
        }

        fn is_trigger(&self, _: &gtk4::TextIter, c: char) -> bool {
            c == '.' && self.tab().is_some_and(|(_, doc)| lang_of(&doc.path).is_some())
        }

        fn key_activates(&self, _: &CompletionContext, _: &CompletionProposal, _: gdk::Key, _: gdk::ModifierType) -> bool {
            false
        }

        fn list_alternates(&self, _: &CompletionContext, _: &CompletionProposal) -> Vec<CompletionProposal> {
            Vec::new()
        }

        fn populate(&self, _: &CompletionContext) -> Result<gio::ListModel, glib::Error> {
            Ok(rows(&Rc::default(), Vec::new()).upcast())
        }

        fn populate_future(&self, context: &CompletionContext) -> Pin<Box<dyn Future<Output = Result<gio::ListModel, glib::Error>>>> {
            let (tab, context) = (self.tab(), context.downgrade());
            Box::pin(async move {
                let list = match tab {
                    Some((app, doc)) => begin(app.weak(), Rc::downgrade(&doc), context).await,
                    None => None,
                };
                Ok(list.unwrap_or_else(|| rows(&Rc::default(), Vec::new())).upcast())
            })
        }

        fn refilter(&self, context: &CompletionContext, _: &gio::ListModel) {
            if let Some((app, doc)) = self.tab() {
                refilter(&app, &doc, context);
            }
        }

        fn activate(&self, _: &CompletionContext, proposal: &CompletionProposal) {
            let row = proposal.downcast_ref::<super::Suggestion>().and_then(|p| p.imp().row.get());
            // Not `context.bounds()`: the popup ends a name at a vowel sign.
            let at = self.tab().and_then(|(app, doc)| Some((place(&app, &doc)?, doc)));
            if let (Some((items, i, _)), Some((at, doc))) = (row, at) {
                insert(&doc, &at, &items[*i].insert);
            }
        }

        fn display(&self, _: &CompletionContext, proposal: &CompletionProposal, cell: &CompletionCell) {
            let row = proposal.downcast_ref::<super::Suggestion>().and_then(|p| p.imp().row.get());
            let (Some((app, doc)), Some((items, i, found))) = (self.tab(), row) else {
                return;
            };
            let item = &items[*i];
            match cell.column() {
                CompletionColumn::Icon => cell.set_widget(&icon(item.kind)),
                CompletionColumn::TypedText => cell.set_text_with_attributes(&item.label, &bold(&item.label, found)),
                CompletionColumn::Details => show_details(&app, &doc, item, cell),
                _ => {}
            }
        }
    }
}

glib::wrapper! {
    pub struct Suggestion(ObjectSubclass<imp::Suggestion>) @implements CompletionProposal;
}
glib::wrapper! {
    pub struct Suggestions(ObjectSubclass<imp::Suggestions>) @implements CompletionProvider;
}

/// The names for one place, asked for with some of its letters.
struct Known {
    items: Rc<Vec<Item>>,
    /// More letters only narrow them.
    all: bool,
}

/// The box beside the list.
struct Details {
    item: Item,
    signature: gtk4::Label,
    docs: gtk4::Label,
}

/// One editor's part.
pub(super) struct Suggest {
    provider: Suggestions,
    known: RefCell<Option<Known>>,
    /// The names in the list.
    shown: RefCell<Vec<String>>,
    /// The popup's latest list; answers for an older one are dropped.
    turn: Cell<u64>,
    /// A question is on its way; the next one waits for it.
    asking: Cell<bool>,
    details: RefCell<Option<Details>>,
    /// The list was open when the latest key came in.
    was_open: Cell<bool>,
    /// The bar that offers to download the server.
    setup: RefCell<Option<gtk4::Box>>,
    /// [`adjust`] was done.
    adjusted: Cell<bool>,
}

/// The name being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    line: i32,
    /// Its first character and the cursor, in the line.
    start: i32,
    end: i32,
    word: String,
    /// What the name has before that in JavaScript, where the popup's word
    /// starts later: `$` of `$el`, `a$` of `a$bar`, `#` of `#name`.
    before: String,
}

impl Place {
    /// All letters typed so far.
    fn typed(&self) -> String {
        format!("{}{}", self.before, self.word)
    }

    /// The items to show. What is before the word stays as it is, so the name
    /// must have it too.
    fn rank(&self, items: &[Item]) -> Vec<(usize, Match)> {
        let mut found = completion::rank(items, &self.typed());
        found.retain(|(i, _)| items[*i].insert.starts_with(&self.before));
        found
    }
}

/// Suggestions for an editor tab (not a diff).
pub(super) fn attach(app: &AppRc, doc: &Rc<Doc>) {
    let provider: Suggestions = glib::Object::new();
    let _ = provider.imp().of.set((app.weak(), Rc::downgrade(doc)));
    let popup = doc.view().completion();
    popup.set_page_size(ROWS);
    popup.set_select_on_show(true);
    popup.set_remember_info_visibility(true);
    popup.add_provider(&provider);
    doc.set_suggest(Suggest {
        provider,
        known: RefCell::default(),
        shown: RefCell::default(),
        turn: Cell::default(),
        asking: Cell::default(),
        details: RefCell::default(),
        was_open: Cell::default(),
        setup: RefCell::default(),
        adjusted: Cell::default(),
    });
    connect_pointer(doc);
    connect_keys(app, doc);
}

/// The popup, once GtkSourceView has made it: a child of the text view with a
/// type of its own, but no function that returns it.
fn popup(doc: &Doc) -> Option<gtk4::Widget> {
    let first = doc.view().first_child();
    std::iter::successors(first, |w| w.next_sibling()).find(|w| w.type_().name() == "GtkSourceCompletionList")
}

/// The list was open when the key being handled came in. By now it can have
/// closed itself, as it does at Esc.
pub(super) fn takes_key(doc: &Doc) -> bool {
    doc.suggest().is_some_and(|s| s.was_open.get())
}

/// Keys before the list and the text view get them.
fn connect_keys(app: &AppRc, doc: &Rc<Doc>) {
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let (w, weak) = (app.weak(), Rc::downgrade(doc));
    keys.connect_key_pressed(move |_, key, _, state| {
        let (Some(app), Some(doc)) = (w.upgrade(), weak.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        let open = popup(&doc).filter(|p| p.is_visible());
        if let Some(s) = doc.suggest() {
            s.was_open.set(open.is_some());
        }
        let plain = (state & gtk4::accelerator_get_default_mod_mask()).is_empty();
        if let Some(open) = open.filter(|_| plain && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)) {
            // Enter after a name typed in full is a new line, not the same name again.
            let typed = place(&app, &doc).map(|p| p.typed());
            if typed.is_some() && selected(&open) == typed {
                open.set_visible(false);
            }
        }
        glib::Propagation::Proceed
    });
    doc.root.add_controller(keys);
}

/// What the selected row inserts.
fn selected(popup: &gtk4::Widget) -> Option<String> {
    let list = find(popup, &|w| w.type_().name() == "GtkSourceCompletionListBox")?;
    let row = part::<glib::Object>(&list, "proposal")?.downcast::<Suggestion>().ok()?;
    row.imp().row.get().map(|(items, i, _)| items[*i].insert.clone())
}

fn details_shown(doc: &Doc) -> bool {
    popup(doc).is_some_and(|p| p.find_property("show-details").is_some() && p.property::<bool>("show-details"))
}

/// The shortcut: open the list or, with the list open, show or hide the details.
pub(super) fn show_or_details(app: &AppRc) {
    let Some((_, doc)) = super::editor::shown(app) else { return };
    if doc.suggest().is_none() {
        return;
    }
    match popup(&doc).filter(|p| p.is_visible()) {
        None => doc.view().completion().show(),
        Some(p) if p.find_property("show-details").is_some() => {
            let show = !p.property::<bool>("show-details");
            p.set_property("show-details", show);
            if show {
                ask_details(app, &doc);
            }
        }
        Some(_) => {}
    }
}

/// The name before the cursor, or None where nothing is suggested.
fn place(app: &AppRc, doc: &Doc) -> Option<Place> {
    let view = doc.view();
    // Borrowed while a setting is being changed: not typing then.
    let on = app.inner.try_borrow().is_ok_and(|i| i.config.editor.suggestions);
    if !on || !view.is_editable() || doc.is_replacing() {
        return None;
    }
    let buffer = view.buffer().downcast::<sourceview5::Buffer>().ok()?;
    let end = buffer.iter_at_mark(&buffer.get_insert());
    let mut start = end;
    while !start.starts_line() {
        let mut before = start;
        before.backward_char();
        if !in_word(before.char()) {
            break;
        }
        start = before;
    }
    let word = buffer.text(&start, &end, true).to_string();
    if word.starts_with(|c: char| c.is_numeric()) {
        return None;
    }
    let mut before = start;
    if !start.starts_line() {
        before.backward_char();
        if before.char() == '.' && ends_a_number(&buffer, before) {
            return None;
        }
    }
    // The character just typed has no colours yet.
    let mut line = end;
    line.set_line_offset(0);
    buffer.ensure_highlight(&line, &end);
    if ["comment", "string"].iter().any(|c| buffer.iter_has_context_class(&before, c)) {
        return None;
    }
    let mut name = start;
    if lang_of(&doc.path).is_some_and(|(l, _)| l == Lang::TypeScript) {
        while !name.starts_line() {
            let mut c = name;
            c.backward_char();
            if c.char() != '#' && c.char() != '$' && !in_word(c.char()) {
                break;
            }
            name = c;
            if c.char() == '#' {
                break;
            }
        }
    }
    Some(Place {
        line: start.line(),
        start: start.line_offset(),
        end: end.line_offset(),
        word,
        before: buffer.text(&name, &start, true).into(),
    })
}

/// Whether the characters before `at` are a number, as in `12.`.
fn ends_a_number(buffer: &sourceview5::Buffer, at: gtk4::TextIter) -> bool {
    let mut line = at;
    line.set_line_offset(0);
    let text = buffer.text(&line, &at, true);
    let word = text.rsplit(|c| !in_word(c)).next().unwrap_or("");
    word.starts_with(|c: char| c.is_numeric())
}

/// The names for `place`. Blocking parts run on a worker.
async fn ask(app: &AppRc, doc: &Rc<Doc>, place: &Place) -> Option<Known> {
    let buffer = doc.view().buffer();
    let mut all = true;
    if lang_of(&doc.path).is_some() {
        let start = place.start - place.before.chars().count() as i32;
        let question = Question::new(app, doc, (place.line, start, place.end))?;
        let service = app.code_nav.service();
        let cursor = place.end as usize;
        let answer = gio::spawn_blocking(move || {
            let mut query = question.query();
            query.col = cursor;
            service.complete(&query)
        });
        let answer = answer.await;
        CodeNav::stop_later(app);
        match answer {
            Ok(Ok((mut items, all))) => {
                if items.iter().any(|i| i.kind == Kind::Word) {
                    let at = buffer.iter_at_line_offset(place.line, place.end)?.offset() as usize;
                    let (start, end) = buffer.bounds();
                    let text = buffer.text(&start, &end, true).to_string();
                    let typed = place.typed();
                    let left = gio::spawn_blocking(move || {
                        completion::drop_echo(&mut items, &typed, &text, at);
                        items
                    });
                    items = left.await.ok()?;
                }
                return Some(Known {
                    items: Rc::new(items),
                    all,
                });
            }
            other => {
                if let Ok(Err(Error::Missing(_))) = other {
                    offer(app, doc);
                }
                // The words of the file until a server answers.
                if place.word.is_empty() {
                    return None;
                }
                all = false;
            }
        }
    } else {
        let language = buffer.downcast_ref::<sourceview5::Buffer>()?.language()?;
        if PROSE.contains(&language.id().as_str()) {
            return None;
        }
    }
    let at = buffer.iter_at_line_offset(place.line, place.end)?.offset() as usize;
    let (start, end) = buffer.bounds();
    let text = buffer.text(&start, &end, true).to_string();
    let items = gio::spawn_blocking(move || completion::words(&text, at)).await.ok()?;
    Some(Known {
        items: Rc::new(items),
        all,
    })
}

/// A question of this tab is on its way, until dropped: also when the popup
/// gives up on the future that asks.
struct Asking(Rc<Doc>);

impl Asking {
    /// None: another one is.
    fn begin(doc: &Rc<Doc>) -> Option<Asking> {
        let free = !doc.suggest()?.asking.replace(true);
        free.then(|| Asking(doc.clone()))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(s) = self.0.suggest() {
            s.asking.set(false);
        }
    }
}

type ContextRef = glib::WeakRef<CompletionContext>;

/// The popup starts a list: its first rows.
async fn begin(app: Weak<App>, doc: Weak<Doc>, context: ContextRef) -> Option<gio::ListStore> {
    let turn = {
        let doc = doc.upgrade()?;
        let s = doc.suggest()?;
        s.turn.set(s.turn.get() + 1);
        s.known.take();
        s.turn.get()
    };
    let latest = || doc.upgrade().filter(|d| d.suggest().is_some_and(|s| s.turn.get() == turn));
    while latest()?.suggest()?.asking.get() {
        glib::timeout_future(Duration::from_millis(15)).await;
    }
    let (asked, known) = {
        let (app, doc) = (app.upgrade()?, latest()?);
        let at = place(&app, &doc)?;
        let _asking = Asking::begin(&doc)?;
        let known = ask(&app, &doc, &at).await;
        (at, known?)
    };
    let (app, doc) = (app.upgrade()?, latest()?);
    let now = place(&app, &doc).filter(|p| (p.line, p.start) == (asked.line, asked.start))?;
    let list = rows(&known.items, now.rank(&known.items));
    let again = !known.all && now.word != asked.word;
    let s = doc.suggest()?;
    s.shown.replace(labels(&list));
    s.known.replace(Some(known));
    if again {
        ask_again(&app, &doc, context);
    }
    Some(list)
}

/// Letters were typed or removed with the list open.
fn refilter(app: &AppRc, doc: &Rc<Doc>, context: &CompletionContext) {
    let Some(s) = doc.suggest() else { return };
    let all = match &*s.known.borrow() {
        Some(known) => known.all,
        None => return,
    };
    show(app, doc, context, true);
    if !all {
        ask_again(app, doc, context.downgrade());
    }
}

/// Put the names known for the word at the cursor in the list. Unless `always`,
/// leave a list with the same names alone: a new one selects its first row.
fn show(app: &AppRc, doc: &Rc<Doc>, context: &CompletionContext, always: bool) {
    let Some(s) = doc.suggest() else { return };
    let list = {
        let known = s.known.borrow();
        let Some(known) = &*known else { return };
        let found = place(app, doc).map_or_else(Vec::new, |p| p.rank(&known.items));
        rows(&known.items, found)
    };
    let labels = labels(&list);
    if always || *s.shown.borrow() != labels {
        s.shown.replace(labels);
        context.set_proposals_for_provider(&s.provider, Some(&list));
    }
}

fn labels(list: &gio::ListStore) -> Vec<String> {
    let label = |row: Suggestion| row.imp().row.get().map(|(items, i, _)| items[*i].label.clone());
    list.iter::<Suggestion>().flatten().filter_map(label).collect()
}

/// Ask with the letters typed by now, until an answer fits them.
fn ask_again(app: &AppRc, doc: &Rc<Doc>, context: ContextRef) {
    let Some(s) = doc.suggest() else { return };
    let Some(asking) = Asking::begin(doc) else { return };
    let turn = s.turn.get();
    let app = app.weak();
    glib::spawn_future_local(async move {
        let doc = &asking.0;
        loop {
            let (Some(app), Some(s)) = (app.upgrade(), doc.suggest()) else {
                return;
            };
            let current = || s.turn.get() == turn && context.upgrade().is_some();
            let Some(asked) = place(&app, doc).filter(|_| current()) else {
                return;
            };
            let known = ask(&app, doc, &asked).await;
            let now = place(&app, doc).filter(|p| current() && (p.line, p.start) == (asked.line, asked.start));
            let (Some(known), Some(now), Some(context)) = (known, now, context.upgrade()) else {
                return;
            };
            let done = known.all || now.word == asked.word;
            s.known.replace(Some(known));
            show(&app, doc, &context, false);
            if done {
                return;
            }
        }
    });
}

fn rows(items: &Rc<Vec<Item>>, found: Vec<(usize, Match)>) -> gio::ListStore {
    let mut list = gio::ListStore::new::<Suggestion>();
    let row = |(i, m): (usize, Match)| {
        let row: Suggestion = glib::Object::new();
        let _ = row.imp().row.set((items.clone(), i, m));
        row
    };
    list.extend(found.into_iter().map(row));
    list
}

/// Replace the typed letters by `name`, as one step to undo.
fn insert(doc: &Doc, at: &Place, name: &str) {
    let buffer = doc.view().buffer();
    let places = (
        buffer.iter_at_line_offset(at.line, at.start),
        buffer.iter_at_line_offset(at.line, at.end),
    );
    let ((Some(mut start), Some(mut end)), Some(name)) = (places, name.strip_prefix(&at.before)) else {
        return;
    };
    // Letters after the cursor that end the name are not doubled.
    let mut rest = end;
    while !rest.ends_line() && in_word(rest.char()) {
        rest.forward_char();
    }
    let after = buffer.text(&end, &rest, true);
    if name
        .strip_suffix(after.as_str())
        .is_some_and(|n| n.chars().count() as i32 >= at.end - at.start)
    {
        end = rest;
    }
    buffer.begin_user_action();
    buffer.delete(&mut start, &mut end);
    buffer.insert(&mut start, name);
    buffer.place_cursor(&start);
    buffer.end_user_action();
}

fn icon(kind: Kind) -> gtk4::Image {
    let (name, class) = super::icons::suggestion(kind);
    let image = gtk4::Image::from_icon_name(name);
    image.add_css_class(class);
    image
}

/// The typed letters of `label` in bold.
fn bold(label: &str, found: &Match) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    for (i, (byte, c)) in label.char_indices().enumerate() {
        if found.at.contains(&i) {
            let mut weight = pango::AttrInt::new_weight(pango::Weight::Bold);
            weight.set_start_index(byte as u32);
            weight.set_end_index((byte + c.len_utf8()) as u32);
            attrs.insert(weight);
        }
    }
    attrs
}

/// The box beside the list for the selected row. It is filled whether or not it
/// is on screen, but the server is asked only when it is.
fn show_details(app: &AppRc, doc: &Rc<Doc>, item: &Item, cell: &CompletionCell) {
    let Some(s) = doc.suggest() else { return };
    let signature = gtk4::Label::builder()
        .label(&item.label)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(48)
        .css_classes(["monospace"])
        .build();
    let docs = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(48)
        .css_classes(["nav-docs"])
        .build();
    let content = gtk4::Box::new(Orientation::Vertical, 6);
    content.set_widget_name("suggest-details");
    content.set_size_request(260, -1);
    content.append(&signature);
    content.append(&docs);
    if item.raw.is_null() {
        docs.set_label("A word in this file");
    }
    docs.set_visible(item.raw.is_null());
    cell.set_widget(&content);
    s.details.replace(Some(Details {
        item: item.clone(),
        signature,
        docs,
    }));
    if !s.adjusted.get() {
        s.adjusted.set(popup(doc).is_some_and(|p| adjust(&p)));
    }
    fit(doc);
    if details_shown(doc) {
        ask_details(app, doc);
    }
}

/// Hide the popup's own "Details" button: the shortcut does that. False until
/// its parts are there.
fn adjust(popup: &gtk4::Widget) -> bool {
    let Some(bar) = find(popup, &|w| w.has_css_class("details")) else {
        return false;
    };
    for child in std::iter::successors(bar.first_child(), |w| w.next_sibling()) {
        child.set_visible(false);
    }
    true
}

/// The rows of the popup, if `event` is over it.
fn list_under(doc: &Doc, event: &gdk::Event) -> Option<gtk4::Widget> {
    let popup = popup(doc).filter(|p| p.is_mapped())?;
    let surface = popup.native()?.surface()?;
    if event.surface()? != surface {
        return None;
    }
    find(&popup, &|w| w.type_().name() == "GtkSourceCompletionListBox")
}

/// Clicks and the wheel over the popup. It is a child of the text view, so they
/// come by here first, and always: on X11 GTK takes a pointer resting on the
/// popup to be over the text below, and the click would go there.
fn connect_pointer(doc: &Rc<Doc>) {
    let view = doc.view();
    let click = gtk4::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let weak = Rc::downgrade(doc);
    click.connect_pressed(move |g, _, _, _| {
        let (Some(doc), Some(event)) = (weak.upgrade(), g.current_event()) else {
            return;
        };
        let Some(list) = list_under(&doc, &event) else { return };
        let Some((x, y)) = point_in(&list, &event) else { return };
        // Else the border or the scrollbar.
        let row = list.pick(x, y, gtk4::PickFlags::DEFAULT);
        let row = std::iter::successors(row, |w| w.parent()).any(|w| w.type_().name() == "GtkSourceCompletionListBoxRow");
        if row {
            g.set_state(gtk4::EventSequenceState::Claimed);
            press(&list, x, y);
        }
    });
    view.add_controller(click);

    // GtkSourceView closes the list at any scrolling.
    let wheel = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let weak = Rc::downgrade(doc);
    wheel.connect_scroll(move |c, _, dy| {
        let (Some(doc), Some(event)) = (weak.upgrade(), c.current_event()) else {
            return glib::Propagation::Proceed;
        };
        let Some(list) = list_under(&doc, &event) else {
            return glib::Propagation::Proceed;
        };
        // Its adjustment counts rows.
        let rows = match c.unit() {
            gdk::ScrollUnit::Surface => dy / 24.0,
            _ => dy * 3.0,
        };
        if let Some(at) = part::<gtk4::Adjustment>(&list, "vadjustment") {
            at.set_value(at.value() + rows);
        }
        glib::Propagation::Stop
    });
    view.add_controller(wheel);
}

/// An object that a part of the popup has; None too if GtkSourceView no longer
/// has that property.
fn part<T: IsA<glib::Object>>(of: &gtk4::Widget, name: &str) -> Option<T> {
    of.find_property(name)?;
    of.property_value(name).get::<Option<glib::Object>>().ok()??.downcast().ok()
}

fn point_in(list: &gtk4::Widget, event: &gdk::Event) -> Option<(f64, f64)> {
    let (x, y) = event.position()?;
    let native = list.native()?;
    let (left, top) = native.surface_transform();
    let at = gtk4::graphene::Point::new((x - left) as f32, (y - top) as f32);
    let at = native.upcast::<gtk4::Widget>().compute_point(list, &at)?;
    Some((at.x() as f64, at.y() as f64))
}

/// Insert the row at (`x`, `y`). GtkSourceView's own click selects a row, and
/// inserts it if it was selected already.
fn press(list: &gtk4::Widget, x: f64, y: f64) {
    let controllers = list.observe_controllers();
    let click = controllers
        .iter::<glib::Object>()
        .flatten()
        .find_map(|c| c.downcast::<gtk4::GestureClick>().ok());
    let Some(click) = click else { return };
    for _ in 0..2 {
        if part::<CompletionContext>(list, "context").is_some() {
            click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
        }
    }
}

/// The popup is shown before its rows are filled in, in the next frame, and can
/// stay at the height it had without them: measure it anew after that.
fn fit(doc: &Rc<Doc>) {
    let weak = Rc::downgrade(doc);
    let frames = Cell::new(0);
    doc.view().add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 3 {
            return glib::ControlFlow::Continue;
        }
        if let Some(popup) = weak.upgrade().and_then(|d| popup(&d)).filter(|p| p.is_mapped()) {
            let height = popup.native().and_then(|n| n.surface()).map(|s| s.height());
            if height != Some(popup.measure(Orientation::Vertical, -1).1) {
                popup.queue_resize();
            }
        }
        glib::ControlFlow::Break
    });
}

fn find(root: &gtk4::Widget, is: &dyn Fn(&gtk4::Widget) -> bool) -> Option<gtk4::Widget> {
    if is(root) {
        return Some(root.clone());
    }
    std::iter::successors(root.first_child(), |w| w.next_sibling()).find_map(|w| find(&w, is))
}

/// The first `lines` lines, 600 characters at most: the box stays near the list.
fn clip(text: &str, lines: usize) -> String {
    let mut short: String = text.lines().take(lines).collect::<Vec<_>>().join("\n").chars().take(600).collect();
    if short.len() < text.trim_end().len() {
        short.truncate(short.trim_end().len());
        short.push('…');
    }
    short
}

/// Offer to download the server that `doc` lacks, in a bar above its text.
fn offer(app: &AppRc, doc: &Rc<Doc>) {
    let (Some(s), Some(lang)) = (doc.suggest(), lang_of(&doc.path).map(|l| l.0)) else {
        return;
    };
    if s.setup.borrow().is_some() || app.code_nav.declined.borrow().contains(&lang) {
        return;
    }
    let bar = gtk4::Box::new(Orientation::Horizontal, 8);
    bar.set_widget_name("suggest-setup");
    bar.add_css_class("suggest-setup");
    doc.root.insert_child_after(&bar, doc.root.first_child().as_ref());
    s.setup.replace(Some(bar));
    fill_setup(app, doc, lang);
}

/// A download began or ended, or was declined.
pub(super) fn setup_changed(app: &AppRc) {
    let panels: Vec<_> = app.file_panels.borrow().values().cloned().collect();
    for doc in panels.iter().flat_map(|p| p.docs.all()) {
        if let Some((lang, _)) = lang_of(&doc.path) {
            fill_setup(app, &doc, lang);
        }
    }
}

fn setup_text(lang: Lang, downloading: bool, npm: bool) -> String {
    let (name, what) = (lang.name(), install::describe(lang));
    if downloading {
        format!("Downloading {what}…")
    } else if npm {
        format!("Suggestions for {name} need {what} (about 40 MB, from the npm registry).")
    } else {
        format!("Suggestions for {name} need Node.js, which was not found.")
    }
}

/// The tab in front shows the state of the download itself.
pub(super) fn setup_shown(app: &AppRc) -> bool {
    let doc = super::editor::shown(app).map(|(_, d)| d);
    doc.is_some_and(|d| d.suggest().is_some_and(|s| s.setup.borrow().is_some()))
}

/// Bring the bar of `doc`, if it has one, up to date.
fn fill_setup(app: &AppRc, doc: &Rc<Doc>, lang: Lang) {
    let Some(s) = doc.suggest() else { return };
    let Some(bar) = s.setup.borrow().clone() else { return };
    let server = install::command(lang);
    if server.is_ok() || app.code_nav.declined.borrow().contains(&lang) {
        s.setup.take();
        doc.root.remove(&bar);
        return;
    }
    while let Some(child) = bar.first_child() {
        bar.remove(&child);
    }
    let downloading = app.code_nav.installing() == Some(lang);
    let npm = server == Err(Missing::Server) && install::find_tool("npm").is_some();
    let label = gtk4::Label::builder()
        .label(setup_text(lang, downloading, npm))
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    bar.append(&label);
    if downloading {
        return;
    }
    let button = |label: &str, action: fn(&AppRc, Lang)| {
        let button = gtk4::Button::with_label(label);
        button.set_valign(gtk4::Align::Center);
        // Typing goes on where it was.
        button.set_focus_on_click(false);
        let w = app.weak();
        button.connect_clicked(move |_| {
            if let Some(app) = w.upgrade() {
                action(&app, lang);
            }
        });
        bar.append(&button);
        button
    };
    if npm {
        button("Download", |app, lang| super::code_nav::download(app, lang, |_| ())).add_css_class("suggested-action");
    }
    button("Not now", |app, lang| {
        app.code_nav.declined.borrow_mut().push(lang);
        setup_changed(app);
    });
}

/// Ask for signature and documentation of the selected row.
fn ask_details(app: &AppRc, doc: &Rc<Doc>) {
    let raw = {
        let Some(s) = doc.suggest() else { return };
        let details = s.details.borrow();
        match &*details {
            Some(d) if !d.item.raw.is_null() => d.item.raw.clone(),
            _ => return,
        }
    };
    let Some(at) = place(app, doc) else { return };
    let Some(question) = Question::new(app, doc, (at.line, at.start, at.end)) else {
        return;
    };
    let service = app.code_nav.service();
    let weak = Rc::downgrade(doc);
    glib::spawn_future_local(async move {
        let of = raw.clone();
        let answer = gio::spawn_blocking(move || service.details(&question.query(), &raw)).await;
        let (Some(doc), Ok(Ok(Some(hover)))) = (weak.upgrade(), answer) else {
            return;
        };
        let Some(s) = doc.suggest() else { return };
        let details = s.details.borrow();
        // Another row by now?
        if let Some(d) = details.as_ref().filter(|d| d.item.raw == of) {
            if !hover.signature.is_empty() {
                d.signature.set_label(&clip(&hover.signature, 8));
            }
            d.docs.set_label(&clip(&hover.docs, 10));
            d.docs.set_visible(!hover.docs.is_empty());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_says_what_is_missing() {
        let node = "Suggestions for Python need Node.js, which was not found.";
        assert_eq!(setup_text(Lang::Python, false, false), node);
        let get = setup_text(Lang::TypeScript, false, true);
        assert!(
            get.contains("TypeScript 7") && get.contains("about 40 MB, from the npm registry"),
            "{get}"
        );
        assert!(setup_text(Lang::Python, true, true).starts_with("Downloading Pyright"));
    }

    #[test]
    fn long_details_are_cut() {
        assert_eq!(clip("one\ntwo\n", 2), "one\ntwo");
        assert_eq!(clip("one\n\nthree", 2), "one…");
        assert_eq!(clip(&"é".repeat(700), 2), format!("{}…", "é".repeat(600)));
    }
}
