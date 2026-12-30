//! Code colours in editor tabs, for Python, JavaScript and TypeScript: brackets,
//! JSX tags and Python keywords by depth, a line down each block, a colour per
//! variable. Also "Highlight block" and "Dim outside block" (F8, Shift+F8, or a
//! right click with Ctrl or Alt; ⌘ or ⌥ on macOS).
//!
//! [`crate::syntax`] reads the text on a worker thread a moment after each
//! change. Colours are text tags on the lines in sight, so they move with the text
//! until the next read; lines and boxes are drawn by [`CodeView`]. Neither is an
//! edit: nothing here changes the text, undo or the unsaved state.

use super::code_view::CodeView;
use super::editor::{self, Doc};
use super::AppRc;
use crate::config::CodeColors;
use crate::syntax::{self, Grammar, MarkKind, Names, Scope, Structure};
use crate::theme::{CodeColours, Rgb};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, graphene, gsk};
use sourceview5::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The text is read again this long after the last change.
const PAUSE: Duration = Duration::from_millis(50);
/// Lines above and below the visible ones that are coloured too.
const MARGINS: [i32; 4] = [200, 50, 10, 0];
/// The widest of [`MARGINS`] with no more marks than this is used: tagging runs on
/// the main thread, and code squeezed into long lines has a hundred marks on each.
const MARKS: usize = 3_000;
/// With more marks than this in sight, code is left plain, like minified code.
const MOST_IN_SIGHT: usize = 8_000;

const NO_BLOCK: &str = "No block at the cursor";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    /// A tinted box around the block.
    Highlight,
    /// Everything else in grey.
    Dim,
}

#[derive(Clone, Copy)]
struct Focused {
    how: Focus,
    /// 0 for the innermost block at the cursor, 1 for the one around it…
    level: usize,
    /// Where the cursor was.
    at: u32,
    scope: Scope,
    /// The lines whose first and last characters are the box's sides.
    left: i32,
    right: i32,
}

/// One editor's part.
pub(super) struct Colours {
    app: Weak<super::App>,
    grammar: Grammar,
    view: CodeView,
    depth: Vec<gtk4::TextTag>,
    names: Vec<gtk4::TextTag>,
    dim: gtk4::TextTag,
    palette: Cell<CodeColours>,
    on: Cell<CodeColors>,
    structure: RefCell<Structure>,
    /// The numbers of variable names; with the worker while it reads.
    known: RefCell<Names>,
    /// Counts changes of the text; `read` is the change the structure is from.
    change: Cell<u64>,
    read: Cell<u64>,
    reading: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    /// First and last line coloured from the current structure.
    painted: Cell<Option<(i32, i32)>>,
    /// The guide of the block at the cursor.
    current: Cell<Option<usize>>,
    focus: Cell<Option<Focused>>,
    /// Asked for while the text was still being read.
    wanted: Cell<Option<Focus>>,
    raising: Cell<bool>,
}

fn rgba(c: Rgb, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, alpha)
}

/// Colour the code of an editor tab, if its language is one we read.
pub(super) fn attach(app: &AppRc, doc: &Rc<Doc>) {
    let (Some(grammar), Some(view)) = (syntax::grammar_of(&doc.path), doc.view().downcast_ref::<CodeView>()) else {
        return;
    };
    let (palette, on) = settings(app);
    let table = view.buffer().tag_table();
    let tag = || {
        let tag = gtk4::TextTag::new(None);
        table.add(&tag);
        tag
    };
    let colours = Colours {
        app: app.weak(),
        grammar,
        view: view.clone(),
        depth: palette.depth.iter().map(|_| tag()).collect(),
        names: palette.names.iter().map(|_| tag()).collect(),
        dim: tag(),
        palette: Cell::new(palette),
        on: Cell::new(on),
        structure: Default::default(),
        known: Default::default(),
        change: Cell::new(0),
        read: Cell::new(0),
        reading: Cell::new(false),
        timer: Default::default(),
        painted: Cell::new(None),
        current: Cell::new(None),
        focus: Cell::new(None),
        wanted: Cell::new(None),
        raising: Cell::new(false),
    };
    colours.tint();
    doc.set_colours(colours);

    connect_text(doc, view);
    // The lines in sight change with the scroll position and the window's height.
    if let Some(scroll) = view.vadjustment() {
        let on_screen = |doc: &Weak<Doc>| {
            if let Some(doc) = doc.upgrade() {
                with(&doc, Colours::paint);
            }
        };
        let weak = Rc::downgrade(doc);
        scroll.connect_value_changed(move |_| on_screen(&weak));
        let weak = Rc::downgrade(doc);
        scroll.connect_page_size_notify(move |_| on_screen(&weak));
    }
    let weak = Rc::downgrade(doc);
    view.set_under_text(move |snapshot| {
        if let Some(doc) = weak.upgrade() {
            with(&doc, |c| c.draw(snapshot));
        }
    });
    connect_input(app, doc, view);
}

fn with(doc: &Doc, f: impl FnOnce(&Colours)) {
    if let Some(c) = doc.colours() {
        f(c);
    }
}

fn settings(app: &AppRc) -> (CodeColours, CodeColors) {
    let i = app.inner.borrow();
    (i.theme.code_colours(), i.config.editor.colors)
}

/// The theme or the switches changed.
pub(super) fn restyle(app: &AppRc) {
    let (palette, on) = settings(app);
    let panels: Vec<_> = app.file_panels.borrow().values().cloned().collect();
    for doc in panels.iter().flat_map(|p| p.docs.all()) {
        with(&doc, |c| {
            if c.palette.replace(palette) != palette {
                c.tint();
            }
            if c.on.replace(on) != on {
                c.painted.set(None);
                c.paint();
            }
            c.view.queue_draw();
        });
    }
}

fn connect_text(doc: &Rc<Doc>, view: &CodeView) {
    let buffer = view.buffer();
    // Before the change is made: the guides below it move at once.
    let weak = Rc::downgrade(doc);
    buffer.connect_insert_text(move |_, at, text| {
        let lines = text.matches('\n').count() as i32;
        if let Some(doc) = weak.upgrade().filter(|_| lines > 0) {
            with(&doc, |c| c.structure.borrow_mut().shift_lines(at.line() as u32, lines));
        }
    });
    let weak = Rc::downgrade(doc);
    buffer.connect_delete_range(move |_, start, end| {
        let lines = end.line() - start.line();
        if let Some(doc) = weak.upgrade().filter(|_| lines > 0) {
            with(&doc, |c| c.structure.borrow_mut().shift_lines(start.line() as u32, -lines));
        }
    });
    let weak = Rc::downgrade(doc);
    buffer.connect_changed(move |_| {
        let Some(doc) = weak.upgrade() else { return };
        with(&doc, |c| {
            c.change.set(c.change.get() + 1);
            c.clear_focus();
            if doc.is_replacing() {
                // Another text: nothing known about the old one holds.
                c.structure.take();
                c.current.set(None);
                c.painted.set(None);
            }
        });
        read_later(&doc, if doc.is_replacing() { Duration::ZERO } else { PAUSE });
    });
    let weak = Rc::downgrade(doc);
    buffer.connect_cursor_position_notify(move |_| {
        if let Some(doc) = weak.upgrade() {
            with(&doc, |c| {
                // Placing it where it already is counts as a move to GTK.
                if c.focus.get().is_some_and(|f| f.at != c.cursor().offset() as u32) {
                    c.clear_focus();
                }
                c.find_current();
            });
        }
    });
    // The highlighter makes its tags as it reads on, each above ours.
    let weak = Rc::downgrade(doc);
    buffer.tag_table().connect_tag_added(move |_, _| {
        let Some(doc) = weak.upgrade() else { return };
        with(&doc, |c| {
            if !c.raising.replace(true) {
                let weak = Rc::downgrade(&doc);
                glib::idle_add_local_once(move || {
                    if let Some(doc) = weak.upgrade() {
                        with(&doc, Colours::raise);
                    }
                });
            }
        });
    });
}

fn read_later(doc: &Rc<Doc>, pause: Duration) {
    let weak = Rc::downgrade(doc);
    let timer = glib::timeout_add_local_once(pause, move || {
        if let Some(doc) = weak.upgrade() {
            with(&doc, |c| _ = c.timer.take());
            read(&doc);
        }
    });
    with(doc, |c| {
        if let Some(old) = c.timer.replace(Some(timer)) {
            old.remove();
        }
    });
}

/// Read the text on a worker thread, one read at a time.
fn read(doc: &Rc<Doc>) {
    let Some(c) = doc.colours() else { return };
    if c.reading.replace(true) {
        return; // The running one sees that its text is old and reads again.
    }
    let buffer = c.view.buffer();
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let (grammar, change) = (c.grammar, c.change.get());
    let mut names = c.known.take();
    let weak = Rc::downgrade(doc);
    glib::spawn_future_local(async move {
        let done = gio::spawn_blocking(move || {
            let structure = syntax::read(grammar, &text, &mut names);
            (structure, names)
        })
        .await;
        let Some(doc) = weak.upgrade() else { return };
        let Some(c) = doc.colours() else { return };
        c.reading.set(false);
        let (structure, names) = done.unwrap_or_default();
        c.known.replace(names);
        if c.change.get() != change {
            if c.timer.borrow().is_none() {
                read(&doc);
            }
            return;
        }
        c.structure.replace(structure);
        c.read.set(change);
        c.painted.set(None);
        c.paint();
        c.find_current();
        c.view.queue_draw();
        if let Some(how) = c.wanted.take() {
            if let (false, Some(app)) = (c.focus_on(how), c.app.upgrade()) {
                app.toast(NO_BLOCK);
            }
        }
    });
}

impl Colours {
    /// Give the tags their colours.
    fn tint(&self) {
        let p = self.palette.get();
        for (tag, c) in self.depth.iter().zip(p.depth).chain(self.names.iter().zip(p.names)) {
            tag.set_foreground_rgba(Some(&rgba(c, 1.0)));
        }
        self.dim.set_foreground_rgba(Some(&rgba(p.dim, 1.0)));
    }

    /// Put our colours above the syntax colours, and anything with a background
    /// (search results) above ours, so its text stays readable.
    fn raise(&self) {
        self.raising.set(false);
        let table = self.view.buffer().tag_table();
        let marked = RefCell::new(vec![]);
        table.foreach(|t| {
            if t.is_background_set() {
                marked.borrow_mut().push(t.clone());
            }
        });
        let top = table.size() - 1;
        for tag in self.depth.iter().chain(&self.names).chain(&*marked.borrow()).chain([&self.dim]) {
            tag.set_priority(top);
        }
    }

    fn is_current(&self) -> bool {
        self.read.get() == self.change.get()
    }

    fn tag_of(&self, mark: &syntax::Mark) -> Option<&gtk4::TextTag> {
        let on = self.on.get();
        let (shown, tags) = match mark.kind {
            MarkKind::Bracket => (on.brackets, &self.depth),
            MarkKind::Tag => (on.jsx_tags, &self.depth),
            MarkKind::Keyword => (on.keywords, &self.depth),
            MarkKind::Variable => (on.variables, &self.names),
        };
        shown.then(|| &tags[mark.colour % tags.len()])
    }

    /// First and last visible line.
    fn visible(&self) -> (i32, i32) {
        let seen = self.view.visible_rect();
        let line = |y| self.view.line_at_y(y).0.line();
        (line(seen.y()), line(seen.y() + seen.height()))
    }

    /// Colour the lines in sight, unless they are already.
    fn paint(&self) {
        if !self.is_current() {
            return; // Its offsets are from before a change.
        }
        let (top, bottom) = self.visible();
        let painted = self.painted.get();
        if painted.is_some_and(|(a, b)| a <= top && bottom <= b) {
            return;
        }
        let buffer = self.view.buffer();
        let last = buffer.line_count() - 1;
        let ends = |a: i32, b: i32| {
            let start = buffer.iter_at_line(a).unwrap_or(buffer.start_iter());
            let mut end = buffer.iter_at_line(b).unwrap_or(buffer.end_iter());
            if !end.ends_line() {
                end.forward_to_line_end();
            }
            (start, end)
        };
        let structure = self.structure.borrow();
        let marks = |start: &gtk4::TextIter, end: &gtk4::TextIter| {
            let from = structure.marks.partition_point(|m| m.end <= start.offset() as u32);
            let to = structure.marks.partition_point(|m| m.start < end.offset() as u32);
            &structure.marks[from..to.max(from)]
        };
        let around = |margin: i32| ((top - margin).max(0), (bottom + margin).min(last));
        let count = |(a, b): (i32, i32)| {
            let (start, end) = ends(a, b);
            marks(&start, &end).len()
        };
        let mut lines = MARGINS.map(around).into_iter().find(|l| count(*l) <= MARKS).unwrap_or(around(0));
        let plain = count(around(0)) > MOST_IN_SIGHT;
        // While scrolling, only the lines that were not coloured before.
        let parts = match painted {
            Some((a, b)) if a <= lines.1 + 1 && lines.0 <= b + 1 => {
                let parts = [(lines.0, a - 1), (b + 1, lines.1)];
                lines = (lines.0.min(a), lines.1.max(b));
                parts
            }
            _ => [lines, (0, -1)],
        };
        for (a, b) in parts.into_iter().filter(|(a, b)| a <= b) {
            let (start, end) = ends(a, b);
            for tag in self.depth.iter().chain(&self.names) {
                buffer.remove_tag(tag, &start, &end);
            }
            for mark in marks(&start, &end).iter().filter(|_| !plain) {
                if let Some(tag) = self.tag_of(mark) {
                    let (a, b) = (buffer.iter_at_offset(mark.start as i32), buffer.iter_at_offset(mark.end as i32));
                    buffer.apply_tag(tag, &a, &b);
                }
            }
        }
        self.painted.set(Some(lines));
    }

    fn cursor(&self) -> gtk4::TextIter {
        let buffer = self.view.buffer();
        buffer.iter_at_mark(&buffer.get_insert())
    }

    fn find_current(&self) {
        let now = self.structure.borrow().guide_at(self.cursor().line() as u32);
        if self.current.replace(now) != now {
            self.view.queue_draw();
        }
    }

    /// Where the text of `line` starts; none for a blank line.
    fn text_start(&self, line: i32) -> Option<gtk4::TextIter> {
        let mut at = self.view.buffer().iter_at_line(line)?;
        while matches!(at.char(), ' ' | '\t') {
            at.forward_char();
        }
        (!at.ends_line()).then_some(at)
    }

    fn draw(&self, snapshot: &gtk4::Snapshot) {
        let palette = self.palette.get();
        let of = |depth: usize| palette.depth[depth % palette.depth.len()];
        let (top, bottom) = self.visible();
        if let Some(f) = self.focus.get().filter(|f| f.how == Focus::Highlight) {
            self.draw_box(snapshot, &f, of(f.scope.depth));
        }
        let structure = self.structure.borrow();
        if !self.on.get().guides || structure.guides.is_empty() {
            return;
        }
        // Where the text of each visible line starts.
        let starts: Vec<Option<i32>> = (top..=bottom)
            .map(|l| self.text_start(l).map(|at| self.view.iter_location(&at).x()))
            .collect();
        // First and last line of the block that is not dimmed.
        let kept = self.focus.get().filter(|f| f.how == Focus::Dim).map(|f| {
            let (start, end) = self.scope_ends(&f.scope);
            (start.line() as u32, end.line() as u32)
        });
        for (i, guide) in structure.guides.iter().enumerate() {
            let (first, last) = ((guide.first as i32).max(top), (guide.last as i32).min(bottom));
            if first > last {
                continue;
            }
            let Some(head) = self.text_start(guide.head as i32) else { continue };
            let x = self.view.iter_location(&head).x();
            let current = self.current.get() == Some(i);
            let outside = kept.is_some_and(|(a, b)| guide.first < a || guide.last > b);
            let alpha = match (outside, current) {
                (true, _) => 0.12,
                (_, true) => 1.0,
                _ => 0.38,
            };
            let colour = rgba(of(guide.depth), alpha);
            let width = if current && !outside { 2.0 } else { 1.0 };
            // In pieces, around lines whose text reaches the guide.
            let mut from: Option<i32> = None;
            for line in first..=last + 1 {
                let free = line <= last && starts[(line - top) as usize].is_none_or(|start| start > x);
                match (free, from) {
                    (true, None) => from = Some(line),
                    (false, Some(a)) => {
                        let (y, height) = self.rows(a, line - 1);
                        snapshot.append_color(&colour, &graphene::Rect::new(x as f32 + 1.0, y, width, height));
                        from = None;
                    }
                    _ => {}
                }
            }
        }
    }

    /// Top and height of lines `a` to `b`.
    fn rows(&self, a: i32, b: i32) -> (f32, f32) {
        let buffer = self.view.buffer();
        let range = |line| {
            let at = buffer.iter_at_line(line).unwrap_or(buffer.end_iter());
            self.view.line_yrange(&at)
        };
        let (y, (last, height)) = (range(a).0, range(b));
        (y as f32, (last + height - y) as f32)
    }

    fn draw_box(&self, snapshot: &gtk4::Snapshot, f: &Focused, colour: Rgb) {
        let buffer = self.view.buffer();
        let (start, end) = self.scope_ends(&f.scope);
        let x_of = |at: &gtk4::TextIter| self.view.iter_location(at).x() as f32;
        let (left, right) = if start.line() == end.line() {
            (x_of(&start), x_of(&end))
        } else {
            let mut longest = buffer.iter_at_line(f.right).unwrap_or(end);
            if !longest.ends_line() {
                longest.forward_to_line_end();
            }
            (x_of(&self.text_start(f.left).unwrap_or(start)), x_of(&longest))
        };
        let (y, height) = self.rows(start.line(), end.line());
        let area = graphene::Rect::new(left - 3.0, y, right - left + 6.0, height);
        let shape = gsk::RoundedRect::from_rect(area, 4.0);
        snapshot.push_rounded_clip(&shape);
        snapshot.append_color(&rgba(colour, 0.16), &area);
        snapshot.pop();
        snapshot.append_border(&shape, &[1.0; 4], &[rgba(colour, 1.0); 4]);
    }

    fn scope_ends(&self, scope: &Scope) -> (gtk4::TextIter, gtk4::TextIter) {
        let buffer = self.view.buffer();
        (buffer.iter_at_offset(scope.start as i32), buffer.iter_at_offset(scope.end as i32))
    }

    /// Show the block at the cursor, or the one around the block already shown.
    /// False if there is none.
    fn focus_on(&self, how: Focus) -> bool {
        if !self.is_current() {
            self.wanted.set(Some(how));
            return true;
        }
        let shown = self.focus.get();
        let at = self.cursor().offset() as u32;
        let structure = self.structure.borrow();
        let level = shown.map_or(0, |f| {
            let next = structure.scope_at(at, f.level + 1);
            // The same command again grows it; the other shows the same block.
            f.level + usize::from(f.how == how && next.is_some_and(|n| n != f.scope))
        });
        let Some(scope) = structure.scope_at(at, level) else { return false };
        drop(structure);
        self.clear_focus();
        let (start, end) = self.scope_ends(&scope);
        let column = |at: &gtk4::TextIter| self.view.visual_column(at);
        let text = |line| self.text_start(line).map(|at| (column(&at), line));
        let left = (start.line()..=end.line()).filter_map(text).min().map_or(start.line(), |x| x.1);
        let right = (start.line()..=end.line())
            .filter_map(|line| {
                let mut at = self.text_start(line)?;
                at.forward_to_line_end();
                Some((column(&at), line))
            })
            .max()
            .map_or(end.line(), |x| x.1);
        self.focus.set(Some(Focused {
            how,
            level,
            at,
            scope,
            left,
            right,
        }));
        if how == Focus::Dim {
            let buffer = self.view.buffer();
            self.raise();
            buffer.apply_tag(&self.dim, &buffer.start_iter(), &start);
            buffer.apply_tag(&self.dim, &end, &buffer.end_iter());
        }
        self.view.queue_draw();
        true
    }

    /// Back to normal. False if nothing was shown.
    fn clear_focus(&self) -> bool {
        self.wanted.set(None);
        let Some(f) = self.focus.take() else { return false };
        if f.how == Focus::Dim {
            let buffer = self.view.buffer();
            buffer.remove_tag(&self.dim, &buffer.start_iter(), &buffer.end_iter());
        }
        self.view.queue_draw();
        true
    }
}

impl Drop for Colours {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

/// "Highlight block" or "Dim outside block" in the shown editor tab.
pub(super) fn focus_block(app: &AppRc, how: Focus) {
    let Some((_, doc)) = editor::shown(app) else { return };
    match doc.colours() {
        Some(c) if c.focus_on(how) => {}
        Some(_) => app.toast(NO_BLOCK),
        None if doc.is_diff() => app.toast("Blocks are shown in the editor tab, not in a diff"),
        None => app.toast("Blocks are known in Python, JavaScript and TypeScript files"),
    }
}

/// Right clicks with Ctrl/⌘ or Alt/⌥, and Esc.
fn connect_input(app: &AppRc, doc: &Rc<Doc>, view: &CodeView) {
    let click = gtk4::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    // Before the text view, which would open its menu.
    click.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let (weak, w) = (Rc::downgrade(doc), app.weak());
    click.connect_pressed(move |g, _, x, y| {
        let (Some(doc), Some(app)) = (weak.upgrade(), w.upgrade()) else {
            return;
        };
        let held = g.current_event_state() & gtk4::accelerator_get_default_mod_mask();
        let how = if held == super::primary_mask() {
            Focus::Highlight
        } else if held == gdk::ModifierType::ALT_MASK {
            Focus::Dim
        } else {
            return;
        };
        g.set_state(gtk4::EventSequenceState::Claimed);
        let view = doc.view();
        let (x, y) = view.window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
        // Past the end of a line: its end.
        let at = view.iter_at_location(x, y).unwrap_or_else(|| {
            let mut at = view.line_at_y(y).0;
            if !at.ends_line() {
                at.forward_to_line_end();
            }
            at
        });
        view.grab_focus();
        view.buffer().place_cursor(&at);
        focus_block(&app, how);
    });
    view.add_controller(click);

    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let weak = Rc::downgrade(doc);
    keys.connect_key_pressed(move |_, key, _, state| {
        let plain = (state & gtk4::accelerator_get_default_mod_mask()).is_empty();
        let cleared = key == gdk::Key::Escape && plain && {
            let doc = weak.upgrade();
            doc.is_some_and(|d| !super::code_suggest::takes_key(&d) && d.colours().is_some_and(Colours::clear_focus))
        };
        if cleared {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    view.add_controller(keys);
}
