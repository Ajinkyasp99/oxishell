//! Diff tabs: the original text and the working copy side by side, aligned
//! line by line, VS Code style. Same on Linux and macOS.
//!
//! Both sides are GtkSourceView views holding exactly their file's text.
//! Rows one side lacks are made with `pixels-above-lines` tags, so the two
//! scrolled windows have the same height and share one vertical
//! adjustment; an overlay above each view hatches those rows. Folded runs
//! of unchanged lines are `invisible` on both sides, with a bar button in
//! the space above the next line. The diff is computed on a worker thread
//! (`textdiff`) and re-run 200 ms after the working copy is edited.

use super::AppRc;
use crate::textdiff::{self, Diff, Options};
use crate::theme::{DiffColors, Rgba};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, graphene, Orientation};
use libadwaita as adw;
use libadwaita::prelude::{AnimationExt, BreakpointBinExt};
use sourceview5::prelude::*;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

/// Rows of context kept next to each change when unchanged runs fold.
const CONTEXT: u32 = 3;
/// Height of a folded-lines bar.
const BAR_HEIGHT: i32 = 26;
/// Lines one "Show more" click reveals.
const SHOW_MORE: u32 = 20;
/// Narrower than this, `auto` layout shows the inline diff.
const INLINE_BELOW: i32 = 800;
const REDIFF_DELAY: Duration = Duration::from_millis(200);

/// What is compared with what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pair {
    /// Index on the left, the file on disk (editable) on the right.
    IndexWorking,
    /// HEAD on the left, the index on the right; read-only.
    HeadIndex,
    /// An untracked file: nothing on the left.
    NewFile,
}

impl Pair {
    pub fn label(self) -> &'static str {
        match self {
            Pair::IndexWorking => "Index ↔ Working Tree",
            Pair::HeadIndex => "HEAD ↔ Index",
            Pair::NewFile => "New file",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    SideBySide,
    Inline,
}

/// The text "N of M" for the change position label.
pub(super) fn position_label(current: Option<usize>, total: usize) -> String {
    match (current, total) {
        (_, 0) => "No changes".into(),
        (Some(i), n) => format!("{} of {n}", i + 1),
        (None, 1) => "1 change".into(),
        (None, n) => format!("{n} changes"),
    }
}

/// Lines of a fold's run that stay hidden after `expanded` lines were shown.
/// A fold at the top of the file reveals from its end (next to the change);
/// any other from its start.
pub(super) fn visible_fold(run: &Range<u32>, at_top: bool, expanded: u32) -> Range<u32> {
    let len = run.len() as u32;
    let shown = expanded.min(len);
    if at_top {
        run.start..run.end - shown
    } else {
        run.start + shown..run.end
    }
}

struct Fold {
    /// The whole unchanged run (modified-side lines) that may hide.
    run: Range<u32>,
    at_top: bool,
    /// Lines shown again with "Show more"; `u32::MAX` = all.
    expanded: Cell<u32>,
}

impl Fold {
    fn hidden(&self) -> Range<u32> {
        visible_fold(&self.run, self.at_top, self.expanded.get())
    }
}

/// One side of the split: the view, its scroller and the overlay.
struct Pane {
    view: sourceview5::View,
    overlay: gtk4::Overlay,
    hatch: gtk4::DrawingArea,
    /// (line, pixels above it) of every filler, for the hatching.
    gaps: RefCell<Vec<(i32, i32)>>,
    /// Bars of folded runs, one per fold, positioned on scroll.
    bars: RefCell<Vec<gtk4::Box>>,
    /// Tags made for one diff; removed before the next.
    temp_tags: RefCell<Vec<gtk4::TextTag>>,
}

impl Pane {
    fn new(view: &sourceview5::View, name: &str) -> Rc<Pane> {
        view.set_widget_name(name);
        view.add_css_class("editor-view");
        view.set_monospace(true);
        view.set_show_line_numbers(true);
        view.set_tab_width(4);
        view.set_left_margin(8);
        view.set_top_margin(6);
        view.set_bottom_margin(6);
        view.set_wrap_mode(gtk4::WrapMode::None);
        let scroll = gtk4::ScrolledWindow::builder().child(view).hexpand(true).vexpand(true).build();
        let hatch = gtk4::DrawingArea::new();
        hatch.set_can_target(false);
        let overlay = gtk4::Overlay::new();
        overlay.set_child(Some(&scroll));
        overlay.add_overlay(&hatch);
        let buffer = view.buffer();
        let table = buffer.tag_table();
        for name in [DEL_LINE, ADD_LINE, DEL_CHAR, ADD_CHAR, FOLDED] {
            if table.lookup(name).is_none() {
                let tag = gtk4::TextTag::new(Some(name));
                if name == FOLDED {
                    tag.set_invisible(true);
                }
                table.add(&tag);
            }
        }
        Rc::new(Pane {
            view: view.clone(),
            overlay,
            hatch,
            gaps: RefCell::default(),
            bars: RefCell::default(),
            temp_tags: RefCell::default(),
        })
    }

    fn scroll(&self) -> gtk4::ScrolledWindow {
        self.overlay.child().and_downcast().expect("pane child is its scroller")
    }

    fn buffer(&self) -> gtk4::TextBuffer {
        self.view.buffer()
    }

    fn line_height(&self) -> i32 {
        self.view.create_pango_layout(Some("Ag")).pixel_size().1.max(1)
    }

    /// Top of `line` in overlay coordinates and its height.
    fn line_box(&self, line: i32) -> Option<(f64, f64)> {
        let iter = self.buffer().iter_at_line(line)?;
        let (y, h) = self.view.line_yrange(&iter);
        let (_, wy) = self.view.buffer_to_window_coords(gtk4::TextWindowType::Widget, 0, y);
        let p = self.view.compute_point(&self.overlay, &graphene::Point::new(0.0, wy as f32))?;
        Some((p.y() as f64, h as f64))
    }

    fn clear(&self) {
        let buffer = self.buffer();
        let (start, end) = buffer.bounds();
        for name in [DEL_LINE, ADD_LINE, DEL_CHAR, ADD_CHAR, FOLDED] {
            buffer.remove_tag_by_name(name, &start, &end);
        }
        let table = buffer.tag_table();
        for tag in self.temp_tags.take() {
            table.remove(&tag);
        }
        self.gaps.borrow_mut().clear();
    }

    fn lines(&self, lines: Range<u32>, tag: &str) {
        let buffer = self.buffer();
        let (Some(start), end) = (buffer.iter_at_line(lines.start as i32), buffer.iter_at_line(lines.end as i32)) else {
            return;
        };
        let end = end.unwrap_or_else(|| buffer.end_iter());
        buffer.apply_tag_by_name(tag, &start, &end);
    }

    /// Tag byte range `range` of the block that starts at `first_line`
    /// (lines joined with `\n`, as `textdiff` reports them).
    fn chars(&self, first_line: u32, block: &str, range: &Range<usize>, tag: &str) {
        let at = |offset: usize| {
            let before = &block[..offset.min(block.len())];
            let line = before.matches('\n').count() as i32;
            let col = before.rfind('\n').map_or(before.len(), |i| before.len() - i - 1) as i32;
            self.buffer().iter_at_line_index(first_line as i32 + line, col)
        };
        if let (Some(s), Some(e)) = (at(range.start), at(range.end)) {
            self.buffer().apply_tag_by_name(tag, &s, &e);
        }
    }

    /// Reserve `px` pixels above `line` (or below the last line if `line`
    /// is past the end).
    fn space(&self, line: i32, px: i32, filler: bool) {
        let buffer = self.buffer();
        let count = buffer.line_count();
        let tag = gtk4::TextTag::new(None);
        let (target, above) = if line < count { (line, true) } else { (count - 1, false) };
        if above {
            tag.set_pixels_above_lines(px);
        } else {
            tag.set_pixels_below_lines(px);
        }
        buffer.tag_table().add(&tag);
        if let Some(start) = buffer.iter_at_line(target) {
            let mut end = start;
            end.forward_to_line_end();
            buffer.apply_tag(&tag, &start, &end);
        }
        self.temp_tags.borrow_mut().push(tag);
        if filler {
            self.gaps.borrow_mut().push((if above { target } else { -target - 1 }, px));
        }
    }
}

const DEL_LINE: &str = "diff-del-line";
const ADD_LINE: &str = "diff-add-line";
const DEL_CHAR: &str = "diff-del-char";
const ADD_CHAR: &str = "diff-add-char";
const FOLDED: &str = "diff-folded";

fn rgba(c: Rgba) -> gdk::RGBA {
    gdk::RGBA::new(c.0, c.1, c.2, c.3)
}

fn set_colors(buffer: &gtk4::TextBuffer, colors: &DiffColors) {
    let table = buffer.tag_table();
    for (name, c) in [
        (DEL_LINE, colors.del_line),
        (ADD_LINE, colors.add_line),
        (DEL_CHAR, colors.del_char),
        (ADD_CHAR, colors.add_char),
    ] {
        if let Some(tag) = table.lookup(name) {
            if name.ends_with("line") {
                tag.set_paragraph_background_rgba(Some(&rgba(c)));
            } else {
                tag.set_background_rgba(Some(&rgba(c)));
            }
        }
    }
}

/// What a line of the inline view shows.
#[derive(Clone, Copy)]
enum Row {
    Same(u32, u32),
    Removed(u32),
    Added(u32),
    Fold(usize),
}

type TextAction = Rc<dyn Fn(String)>;

pub(super) struct DiffView {
    pub root: gtk4::Box,
    pair: Pair,
    name: gtk4::Label,
    dir: gtk4::Label,
    stats: gtk4::Label,
    position: gtk4::Label,
    left: Rc<Pane>,
    right: Rc<Pane>,
    ruler: gtk4::DrawingArea,
    body: gtk4::Stack,
    inline: sourceview5::View,
    inline_rows: RefCell<Vec<Row>>,
    /// Line numbers of the inline view.
    inline_gutter: RefCell<Vec<sourceview5::GutterRendererText>>,
    /// Line height the fillers were made for; 0 before the first diff.
    painted_height: Cell<i32>,
    message: gtk4::Label,
    fallback: gtk4::TextView,
    layout_split: gtk4::ToggleButton,
    layout_inline: gtk4::ToggleButton,
    hide: gtk4::ToggleButton,
    pub stage_file: gtk4::Button,
    pub open_file: gtk4::Button,
    block_actions: gtk4::Box,
    colors: Cell<DiffColors>,
    opts: RefCell<Options>,
    base: RefCell<String>,
    diff: RefCell<Diff>,
    folds: RefCell<Vec<Fold>>,
    current: Cell<Option<usize>>,
    request: Cell<u64>,
    pending: RefCell<Option<glib::SourceId>>,
    layout: Cell<Layout>,
    auto: Cell<bool>,
    narrow: Cell<bool>,
    hover_change: Cell<Option<usize>>,
    on_stage_block: RefCell<Option<TextAction>>,
    on_unstage_block: RefCell<Option<TextAction>>,
    /// Shown instead of the split while a message is up.
    showing_message: Cell<bool>,
    /// The first diff scrolled to its first change already.
    scrolled_once: Cell<bool>,
}

fn tool_button(icon: &str, tip: &str, name: &str) -> gtk4::Button {
    let b = gtk4::Button::from_icon_name(icon);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tip));
    b.set_widget_name(name);
    b.update_property(&[gtk4::accessible::Property::Label(tip)]);
    b
}

fn toggle(label: &str, tip: &str, name: &str) -> gtk4::ToggleButton {
    let b = gtk4::ToggleButton::with_label(label);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tip));
    b.set_widget_name(name);
    b.set_focus_on_click(false);
    b
}

impl DiffView {
    /// A diff view whose right side is `right` (not yet in a parent). The
    /// left view gets the same language and colour scheme.
    pub fn new(right: &sourceview5::View, pair: Pair, colors: DiffColors, opts: Options) -> Rc<DiffView> {
        let rbuf: sourceview5::Buffer = right.buffer().downcast().expect("a sourceview buffer");
        let lbuf = sourceview5::Buffer::new(None);
        lbuf.set_language(rbuf.language().as_ref());
        lbuf.set_style_scheme(rbuf.style_scheme().as_ref());
        lbuf.set_highlight_matching_brackets(false);
        let left_view = sourceview5::View::with_buffer(&lbuf);
        left_view.set_editable(false);
        left_view.set_cursor_visible(false);
        left_view.update_property(&[gtk4::accessible::Property::Label("Original text")]);
        right.update_property(&[gtk4::accessible::Property::Label("Changed text")]);
        let left = Pane::new(&left_view, "diff-left");
        let right = Pane::new(right, "diff-right");
        right.view.set_editable(pair != Pair::HeadIndex);
        set_colors(&left.buffer(), &colors);
        set_colors(&right.buffer(), &colors);
        // One vertical position for both sides; horizontal kept in step.
        right.scroll().set_vadjustment(Some(&left.scroll().vadjustment()));
        {
            let (lh, rh) = (left.scroll().hadjustment(), right.scroll().hadjustment());
            let r = rh.clone();
            lh.connect_value_changed(move |a| {
                if (r.value() - a.value()).abs() > 0.5 {
                    r.set_value(a.value());
                }
            });
            let l = lh.clone();
            rh.connect_value_changed(move |a| {
                if (l.value() - a.value()).abs() > 0.5 {
                    l.set_value(a.value());
                }
            });
        }

        // Toolbar.
        let name = gtk4::Label::builder().xalign(0.0).build();
        name.add_css_class("diff-name");
        let dir = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Start)
            .build();
        dir.add_css_class("dim-label");
        let pair_label = gtk4::Label::new(Some(pair.label()));
        pair_label.add_css_class("diff-pair");
        pair_label.set_widget_name("diff-pair");
        let stats = gtk4::Label::new(None);
        stats.add_css_class("diff-stats");
        stats.set_use_markup(true);
        let spacer = gtk4::Box::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let position = gtk4::Label::new(Some("No changes"));
        position.set_widget_name("diff-position");
        position.add_css_class("diff-position");
        let prev = tool_button("go-up-symbolic", "Previous change", "diff-prev");
        let next = tool_button("go-down-symbolic", "Next change", "diff-next");
        let layout_split = toggle("Side by side", "Side by side", "diff-layout-split");
        let layout_inline = toggle("Inline", "Inline", "diff-layout-inline");
        layout_inline.set_group(Some(&layout_split));
        layout_split.set_active(true);
        let seg = gtk4::Box::new(Orientation::Horizontal, 0);
        seg.add_css_class("linked");
        seg.add_css_class("diff-layout");
        seg.append(&layout_split);
        seg.append(&layout_inline);
        let hide = gtk4::ToggleButton::new();
        hide.set_icon_name("view-restore-symbolic");
        hide.add_css_class("flat");
        hide.set_tooltip_text(Some("Hide unchanged regions"));
        hide.set_widget_name("diff-hide-unchanged");
        let whitespace = gtk4::ToggleButton::new();
        whitespace.set_icon_name("format-justify-fill-symbolic");
        whitespace.add_css_class("flat");
        whitespace.set_tooltip_text(Some("Ignore leading and trailing whitespace"));
        whitespace.set_widget_name("diff-ignore-whitespace");
        whitespace.set_active(opts.ignore_trim_whitespace);
        let stage_file = tool_button("list-add-symbolic", "Stage file", "diff-stage-file");
        stage_file.set_visible(false);
        let open_file = tool_button("document-open-symbolic", "Open file", "diff-open-file");
        let bar = gtk4::Box::new(Orientation::Horizontal, 6);
        bar.add_css_class("diff-toolbar");
        for w in [
            name.upcast_ref::<gtk4::Widget>(),
            dir.upcast_ref(),
            pair_label.upcast_ref(),
            stats.upcast_ref(),
            spacer.upcast_ref(),
            position.upcast_ref(),
            prev.upcast_ref(),
            next.upcast_ref(),
            seg.upcast_ref(),
            hide.upcast_ref(),
            whitespace.upcast_ref(),
            stage_file.upcast_ref(),
            open_file.upcast_ref(),
        ] {
            bar.append(w);
        }

        // Split body: left | separator | right | ruler.
        let ruler = gtk4::DrawingArea::new();
        ruler.set_widget_name("diff-ruler");
        ruler.add_css_class("diff-ruler");
        ruler.set_content_width(12);
        let split = gtk4::Box::new(Orientation::Horizontal, 0);
        split.add_css_class("diff-view");
        split.append(&left.overlay);
        split.append(&gtk4::Separator::new(Orientation::Vertical));
        split.append(&right.overlay);
        split.append(&ruler);
        // Revert / stage block buttons, shown over the right side.
        let block_actions = gtk4::Box::new(Orientation::Horizontal, 2);
        block_actions.add_css_class("diff-block-actions");
        block_actions.set_halign(gtk4::Align::Start);
        block_actions.set_valign(gtk4::Align::Start);
        block_actions.set_visible(false);
        right.overlay.add_overlay(&block_actions);

        // Inline body.
        let ibuf = sourceview5::Buffer::new(None);
        ibuf.set_language(rbuf.language().as_ref());
        ibuf.set_style_scheme(rbuf.style_scheme().as_ref());
        let inline = sourceview5::View::with_buffer(&ibuf);
        inline.set_widget_name("diff-inline");
        inline.add_css_class("editor-view");
        inline.set_monospace(true);
        inline.set_editable(false);
        inline.set_cursor_visible(false);
        inline.set_left_margin(8);
        inline.set_top_margin(6);
        inline.update_property(&[gtk4::accessible::Property::Label("Changes, inline")]);
        let ipane = Pane::new(&inline, "diff-inline");
        inline.set_show_line_numbers(false);
        set_colors(&ibuf.upcast(), &colors);
        let edit = gtk4::Button::with_label("Edit side by side");
        edit.add_css_class("flat");
        edit.set_widget_name("diff-inline-edit");
        edit.set_halign(gtk4::Align::End);
        edit.set_valign(gtk4::Align::Start);
        edit.set_margin_end(18);
        edit.set_margin_top(6);
        edit.set_visible(pair != Pair::HeadIndex);
        ipane.overlay.add_overlay(&edit);

        // Message (binary file, too slow to diff) with a plain diff under it.
        let message = gtk4::Label::builder().xalign(0.0).wrap(true).build();
        message.set_widget_name("diff-message");
        message.add_css_class("diff-message");
        let fallback = gtk4::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .build();
        fallback.add_css_class("file-diff");
        super::editor::add_diff_tags(&fallback.buffer());
        let message_box = gtk4::Box::new(Orientation::Vertical, 8);
        message_box.append(&message);
        message_box.append(&gtk4::ScrolledWindow::builder().child(&fallback).vexpand(true).build());

        let body = gtk4::Stack::new();
        super::motion::crossfade(&body);
        body.add_named(&split, Some("split"));
        body.add_named(&ipane.overlay, Some("inline"));
        body.add_named(&message_box, Some("message"));
        body.set_vexpand(true);

        // Auto layout follows the width.
        let bin = adw::BreakpointBin::new();
        bin.set_size_request(240, 120);
        bin.set_child(Some(&body));
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse(&format!("max-width: {INLINE_BELOW}px")).unwrap());
        bin.add_breakpoint(narrow.clone());

        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("diff-tab");
        root.append(&bar);
        root.append(&bin);

        let this = Rc::new(DiffView {
            root,
            pair,
            name,
            dir,
            stats,
            position,
            left,
            right,
            ruler,
            body,
            inline,
            inline_rows: RefCell::default(),
            inline_gutter: RefCell::default(),
            painted_height: Cell::new(0),
            message,
            fallback,
            layout_split,
            layout_inline,
            hide,
            stage_file,
            open_file,
            block_actions,
            colors: Cell::new(colors),
            opts: RefCell::new(opts),
            base: RefCell::default(),
            diff: RefCell::default(),
            folds: RefCell::default(),
            current: Cell::new(None),
            request: Cell::new(0),
            pending: RefCell::default(),
            layout: Cell::new(Layout::SideBySide),
            auto: Cell::new(true),
            narrow: Cell::new(false),
            hover_change: Cell::new(None),
            on_stage_block: RefCell::default(),
            on_unstage_block: RefCell::default(),
            showing_message: Cell::new(false),
            scrolled_once: Cell::new(false),
        });
        this.connect(&prev, &next, &whitespace, &edit, &narrow, ipane);
        this
    }

    fn connect(
        self: &Rc<Self>,
        prev: &gtk4::Button,
        next: &gtk4::Button,
        whitespace: &gtk4::ToggleButton,
        edit: &gtk4::Button,
        narrow: &adw::Breakpoint,
        ipane: Rc<Pane>,
    ) {
        let weak = Rc::downgrade(self);
        let with = move |f: fn(&Rc<DiffView>)| {
            let weak = weak.clone();
            move || {
                if let Some(v) = weak.upgrade() {
                    f(&v);
                }
            }
        };
        let step_up = with(|v| {
            v.step(-1);
        });
        prev.connect_clicked(move |_| step_up());
        let step_down = with(|v| {
            v.step(1);
        });
        next.connect_clicked(move |_| step_down());
        let pick = with(|v| {
            v.auto.set(false);
            let l = if v.layout_inline.is_active() {
                Layout::Inline
            } else {
                Layout::SideBySide
            };
            v.show_layout(l);
        });
        self.layout_inline.connect_toggled(move |_| pick());
        let hide = with(|v| v.refresh_folds());
        self.hide.connect_toggled(move |_| hide());
        {
            let weak = Rc::downgrade(self);
            whitespace.connect_toggled(move |b| {
                if let Some(v) = weak.upgrade() {
                    v.opts.borrow_mut().ignore_trim_whitespace = b.is_active();
                    v.rediff_now();
                }
            });
        }
        let to_split = with(|v| {
            v.auto.set(false);
            v.layout_split.set_active(true);
            v.show_layout(Layout::SideBySide);
        });
        edit.connect_clicked(move |_| to_split());
        {
            let on = with(|v| {
                v.narrow.set(true);
                v.follow_width();
            });
            narrow.connect_apply(move |_| on());
            let off = with(|v| {
                v.narrow.set(false);
                v.follow_width();
            });
            narrow.connect_unapply(move |_| off());
        }
        // Redraw overlays when scrolling.
        for pane in [&self.left, &self.right, &ipane] {
            let weak = Rc::downgrade(self);
            let p = Rc::downgrade(pane);
            pane.scroll().vadjustment().connect_value_changed(move |_| {
                if let (Some(v), Some(p)) = (weak.upgrade(), p.upgrade()) {
                    v.place_bars(&p);
                    p.hatch.queue_draw();
                    v.ruler.queue_draw();
                }
            });
            let weak = Rc::downgrade(self);
            pane.hatch.connect_resize(move |_, _, _| {
                if let Some(v) = weak.upgrade() {
                    v.schedule_place();
                }
            });
            let weak = Rc::downgrade(self);
            let p2 = Rc::downgrade(pane);
            pane.hatch.set_draw_func(move |_, cr, w, h| {
                if let (Some(v), Some(p)) = (weak.upgrade(), p2.upgrade()) {
                    v.draw_overlay(&p, cr, w, h);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ruler.set_draw_func(move |_, cr, w, h| {
                if let Some(v) = weak.upgrade() {
                    v.draw_ruler(cr, w, h);
                }
            });
            let click = gtk4::GestureClick::new();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |g, _, _, y| {
                if let Some(v) = weak.upgrade() {
                    v.ruler_jump(y, g.widget().map_or(1, |w| w.height()));
                }
            });
            self.ruler.add_controller(click);
            let drag = gtk4::GestureDrag::new();
            let weak = Rc::downgrade(self);
            drag.connect_drag_update(move |g, _, dy| {
                if let (Some(v), Some((_, y0))) = (weak.upgrade(), g.start_point()) {
                    v.ruler_jump(y0 + dy, g.widget().map_or(1, |w| w.height()));
                }
            });
            self.ruler.add_controller(drag);
        }
        // Hovering a change shows its block buttons.
        {
            let motion = gtk4::EventControllerMotion::new();
            let weak = Rc::downgrade(self);
            motion.connect_motion(move |_, x, y| {
                if let Some(v) = weak.upgrade() {
                    v.hover(x, y);
                }
            });
            self.right.view.add_controller(motion);
        }
        // A click on a fold line of the inline view expands it.
        {
            let click = gtk4::GestureClick::new();
            let weak = Rc::downgrade(self);
            click.connect_released(move |_, _, x, y| {
                if let Some(v) = weak.upgrade() {
                    let (bx, by) = v.inline.window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
                    if let Some(iter) = v.inline.iter_at_location(bx, by) {
                        let row = v.inline_rows.borrow().get(iter.line() as usize).copied();
                        if let Some(Row::Fold(i)) = row {
                            v.expand_fold(i, Some(SHOW_MORE));
                        }
                    }
                }
            });
            self.inline.add_controller(click);
        }
        self.install_inline_gutter();
        // Zoomed while hidden, or first painted before its style was known.
        let weak = Rc::downgrade(self);
        self.root.connect_map(move |_| {
            if let Some(v) = weak.upgrade() {
                v.refit();
            }
        });
        // Keep a reference to the inline pane's overlay drawing.
        let keep = ipane.clone();
        self.root.connect_destroy(move |_| drop(keep.clone()));
        if self.pair != Pair::HeadIndex {
            let weak = Rc::downgrade(self);
            self.right.buffer().connect_changed(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.rediff();
                }
            });
        }
    }

    fn install_inline_gutter(self: &Rc<Self>) {
        let gutter = sourceview5::prelude::ViewExt::gutter(&self.inline, gtk4::TextWindowType::Left);
        for (pos, new_side) in [(0, false), (1, true)] {
            let r = sourceview5::GutterRendererText::new();
            r.set_xalign(1.0);
            r.set_xpad(6);
            let weak = Rc::downgrade(self);
            r.connect_query_data(move |r, _, line| {
                let Some(v) = weak.upgrade() else { return };
                let text = match v.inline_rows.borrow().get(line as usize) {
                    Some(Row::Same(o, n)) => (if new_side { n } else { o } + 1).to_string(),
                    Some(Row::Removed(o)) if !new_side => (o + 1).to_string(),
                    Some(Row::Added(n)) if new_side => (n + 1).to_string(),
                    _ => String::new(),
                };
                r.set_text(&text);
            });
            gutter.insert(&r, pos);
            self.inline_gutter.borrow_mut().push(r);
        }
        self.size_inline_gutter();
    }

    /// Make the inline line numbers wide enough for five digits.
    fn size_inline_gutter(&self) {
        let digits = self.inline.create_pango_layout(Some("00000")).pixel_size().0;
        for r in self.inline_gutter.borrow().iter() {
            r.set_width_request(digits.max(44));
        }
    }

    /// The text size may have changed: make the fillers again if the line
    /// height did. The new style is there from the next frame on.
    pub fn refit(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let frames = Cell::new(0);
        self.root.add_tick_callback(move |_, _| {
            let Some(v) = weak.upgrade() else { return glib::ControlFlow::Break };
            v.size_inline_gutter();
            let painted = v.painted_height.get();
            if painted != 0 && painted != v.right.line_height() {
                v.paint();
            }
            frames.set(frames.get() + 1);
            if frames.get() < 3 {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    pub fn set_title(&self, name: &str, dir: &str) {
        self.name.set_label(name);
        self.dir.set_label(dir);
    }

    pub fn set_colors(&self, colors: DiffColors) {
        self.colors.set(colors);
        for b in [self.left.buffer(), self.right.buffer(), self.inline.buffer()] {
            set_colors(&b, &colors);
        }
        self.ruler.queue_draw();
    }

    pub fn set_hide_unchanged(&self, on: bool) {
        self.hide.set_active(on);
    }

    pub fn set_ignore_whitespace(self: &Rc<Self>, on: bool) {
        if self.opts.borrow().ignore_trim_whitespace != on {
            self.opts.borrow_mut().ignore_trim_whitespace = on;
            self.rediff_now();
        }
    }

    pub fn set_layout(&self, l: Layout) {
        self.auto.set(false);
        self.show_layout(l);
    }

    pub fn set_auto_layout(&self, on: bool) {
        self.auto.set(on);
        self.follow_width();
    }

    fn follow_width(&self) {
        if self.auto.get() {
            self.show_layout(if self.narrow.get() { Layout::Inline } else { Layout::SideBySide });
        }
    }

    fn show_layout(&self, l: Layout) {
        self.layout.set(l);
        let toggle = if l == Layout::Inline {
            &self.layout_inline
        } else {
            &self.layout_split
        };
        if !toggle.is_active() {
            let auto = self.auto.get();
            toggle.set_active(true);
            self.auto.set(auto);
        }
        if !self.showing_message.get() {
            self.body
                .set_visible_child_name(if l == Layout::Inline { "inline" } else { "split" });
        }
    }

    /// Callbacks for the block buttons: each receives the new index text.
    pub fn set_block_actions(&self, on_stage: Option<TextAction>, on_unstage: Option<TextAction>) {
        *self.on_stage_block.borrow_mut() = on_stage;
        *self.on_unstage_block.borrow_mut() = on_unstage;
    }

    /// Fill the left side (`None`: empty) and diff.
    pub fn set_base(self: &Rc<Self>, text: Option<String>) {
        let text = text.unwrap_or_default();
        self.left.buffer().set_text(&text);
        *self.base.borrow_mut() = text;
        self.showing_message.set(false);
        self.show_layout(self.layout.get());
        self.rediff_now();
    }

    /// Show `text` in place of the diff, with a plain diff under it if given.
    pub fn show_message(&self, text: &str, unified: Option<&str>) {
        self.message.set_label(text);
        let buffer = self.fallback.buffer();
        buffer.set_text("");
        if let Some(u) = unified {
            super::editor::fill_diff(&buffer, u);
        }
        self.fallback
            .parent()
            .and_then(|p| p.parent())
            .inspect(|w| w.set_visible(unified.is_some()));
        self.showing_message.set(true);
        self.body.set_visible_child_name("message");
    }

    fn right_text(&self) -> String {
        let b = self.right.buffer();
        let (s, e) = b.bounds();
        // Include folded (invisible) lines: they are part of the file.
        b.text(&s, &e, true).to_string()
    }

    /// Diff again 200 ms after the last call (typing in the right side).
    pub fn rediff(self: &Rc<Self>) {
        if let Some(id) = self.pending.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(REDIFF_DELAY, move || {
            if let Some(v) = weak.upgrade() {
                v.pending.take();
                v.rediff_now();
            }
        });
        *self.pending.borrow_mut() = Some(id);
    }

    fn rediff_now(self: &Rc<Self>) {
        let request = self.request.get() + 1;
        self.request.set(request);
        let (base, modi, opts) = (self.base.borrow().clone(), self.right_text(), self.opts.borrow().clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let d = textdiff::diff(&base, &modi, &opts);
                let unified = d.timed_out.then(|| {
                    similar::TextDiff::configure()
                        .timeout(Duration::from_secs(2))
                        .diff_lines(&base, &modi)
                        .unified_diff()
                        .context_radius(3)
                        .header("a", "b")
                        .to_string()
                });
                (d, unified)
            })
            .await;
            let Some(v) = weak.upgrade() else { return };
            if v.request.get() != request {
                return;
            }
            let Ok((d, unified)) = result else { return };
            if let Some(u) = unified {
                v.show_message("This diff took too long to work out. Showing a plain diff instead.", Some(&u));
                *v.diff.borrow_mut() = Diff::default();
                v.update_labels();
                return;
            }
            if v.showing_message.get() {
                v.showing_message.set(false);
                v.show_layout(v.layout.get());
            }
            v.apply(d);
        });
    }

    /// Paint a new diff on both sides.
    fn apply(self: &Rc<Self>, d: Diff) {
        let folds: Vec<Fold> = {
            let old = self.folds.borrow();
            textdiff::folds(&d, CONTEXT, CONTEXT)
                .into_iter()
                .map(|run| {
                    // Keep "Show more" state of a fold that is still there.
                    let expanded = old.iter().find(|f| f.run == run).map_or(0, |f| f.expanded.get());
                    Fold {
                        at_top: run.start == 0,
                        run,
                        expanded: Cell::new(expanded),
                    }
                })
                .collect()
        };
        *self.folds.borrow_mut() = folds;
        let count = d.changes.len();
        *self.diff.borrow_mut() = d;
        if self.current.get().is_some_and(|c| c >= count) {
            self.current.set(None);
        }
        self.paint();
        self.update_labels();
        if count > 0 && !self.scrolled_once.replace(true) {
            // Once laid out, bring the first change into view.
            let weak = Rc::downgrade(self);
            let frames = Cell::new(0);
            self.root.add_tick_callback(move |_, _| {
                let Some(v) = weak.upgrade() else { return glib::ControlFlow::Break };
                frames.set(frames.get() + 1);
                if frames.get() < 2 {
                    return glib::ControlFlow::Continue;
                }
                v.scroll_to_change(0);
                glib::ControlFlow::Break
            });
        }
    }

    fn update_labels(&self) {
        let d = self.diff.borrow();
        let (adds, dels) = d.changes.iter().fold((0, 0), |(a, r), c| (a + c.modi.len(), r + c.orig.len()));
        let hex = |c: Rgba| format!("#{:02x}{:02x}{:02x}", (c.0 * 255.0) as u8, (c.1 * 255.0) as u8, (c.2 * 255.0) as u8);
        let colors = self.colors.get();
        self.stats.set_markup(&format!(
            "<span foreground=\"{}\">+{adds}</span> <span foreground=\"{}\">−{dels}</span>",
            hex(colors.add_char),
            hex(colors.del_char)
        ));
        self.position.set_label(&position_label(self.current.get(), d.changes.len()));
    }

    fn paint(self: &Rc<Self>) {
        let d = self.diff.borrow();
        let base = self.base.borrow().clone();
        let modi = self.right_text();
        let (olines, mlines) = (textdiff::lines(&base), textdiff::lines(&modi));
        self.left.clear();
        self.right.clear();
        let lh = self.right.line_height();
        self.painted_height.set(lh);
        for c in &d.changes {
            self.left.lines(c.orig.clone(), DEL_LINE);
            self.right.lines(c.modi.clone(), ADD_LINE);
            if c.inner.is_empty() {
                continue;
            }
            let ob = olines.get(c.orig.start as usize..c.orig.end as usize).map(|l| l.join("\n"));
            let mb = mlines.get(c.modi.start as usize..c.modi.end as usize).map(|l| l.join("\n"));
            let (Some(ob), Some(mb)) = (ob, mb) else { continue };
            for (o, m) in &c.inner {
                if !o.is_empty() {
                    self.left.chars(c.orig.start, &ob, o, DEL_CHAR);
                }
                if !m.is_empty() {
                    self.right.chars(c.modi.start, &mb, m, ADD_CHAR);
                }
            }
        }
        for g in textdiff::align(&d) {
            let pane = if g.side == textdiff::Side::Orig { &self.left } else { &self.right };
            let line = g.after_line.map_or(0, |l| l as i32 + 1);
            pane.space(line, g.lines as i32 * lh, true);
        }
        drop(d);
        self.paint_folds();
        self.paint_inline(&olines, &mlines);
        for p in [&self.left, &self.right] {
            p.hatch.queue_draw();
        }
        self.ruler.queue_draw();
    }

    fn paint_folds(self: &Rc<Self>) {
        let d = self.diff.borrow();
        for pane in [&self.left, &self.right] {
            for b in pane.bars.take() {
                pane.overlay.remove_overlay(&b);
            }
            let buffer = pane.buffer();
            let (s, e) = buffer.bounds();
            buffer.remove_tag_by_name(FOLDED, &s, &e);
        }
        if !self.hide.is_active() {
            return;
        }
        for (i, f) in self.folds.borrow().iter().enumerate() {
            let hidden = f.hidden();
            if hidden.is_empty() {
                continue;
            }
            let orig_start = textdiff::orig_line(&d, hidden.start);
            let orig = orig_start..orig_start + hidden.len() as u32;
            for (pane, range) in [(&self.left, orig), (&self.right, hidden.clone())] {
                pane.lines(range.clone(), FOLDED);
                pane.space(range.end as i32, BAR_HEIGHT, false);
                let bar = self.fold_bar(i, hidden.len() as u32);
                bar.set_valign(gtk4::Align::Start);
                bar.set_visible(false);
                pane.overlay.add_overlay(&bar);
                pane.bars.borrow_mut().push(bar);
            }
        }
        drop(d);
        self.schedule_place();
    }

    /// Position the fold bars on the next few frames, once the views have
    /// laid out their new line heights.
    fn schedule_place(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let frames = Cell::new(0);
        self.root.add_tick_callback(move |_, _| {
            let Some(v) = weak.upgrade() else { return glib::ControlFlow::Break };
            v.place_bars(&v.left);
            v.place_bars(&v.right);
            frames.set(frames.get() + 1);
            if frames.get() < 3 {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    fn fold_bar(self: &Rc<Self>, index: usize, hidden: u32) -> gtk4::Box {
        let more = gtk4::Button::with_label(&format!("{hidden} hidden lines · show {}", SHOW_MORE.min(hidden)));
        more.add_css_class("flat");
        let all = gtk4::Button::with_label("Show all");
        all.add_css_class("flat");
        let weak = Rc::downgrade(self);
        more.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.expand_fold(index, Some(SHOW_MORE));
            }
        });
        let weak = Rc::downgrade(self);
        all.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.expand_fold(index, None);
            }
        });
        let bar = gtk4::Box::new(Orientation::Horizontal, 4);
        bar.add_css_class("diff-fold-bar");
        bar.set_widget_name(&format!("diff-fold-{index}"));
        bar.set_height_request(BAR_HEIGHT);
        bar.append(&more);
        bar.append(&all);
        bar
    }

    /// Put each fold bar in the space above the first line after its run.
    fn place_bars(&self, pane: &Pane) {
        let folds = self.folds.borrow();
        let bars = pane.bars.borrow();
        let left = std::ptr::eq(pane, Rc::as_ptr(&self.left));
        let d = self.diff.borrow();
        let mut b = bars.iter();
        for f in folds.iter() {
            let hidden = f.hidden();
            if hidden.is_empty() {
                continue;
            }
            let Some(bar) = b.next() else { break };
            let line = if left { textdiff::orig_line(&d, hidden.end) } else { hidden.end };
            let count = pane.buffer().line_count();
            let at = if (line as i32) < count {
                pane.line_box(line as i32).map(|(y, _)| y)
            } else {
                pane.line_box(count - 1).map(|(y, h)| y + h - BAR_HEIGHT as f64)
            };
            match at {
                Some(y) if y > -(BAR_HEIGHT as f64) && y < pane.overlay.height() as f64 => {
                    bar.set_margin_top(y.max(0.0) as i32);
                    bar.set_visible(true);
                }
                _ => bar.set_visible(false),
            }
        }
    }

    pub fn expand_fold(self: &Rc<Self>, index: usize, lines: Option<u32>) {
        if let Some(f) = self.folds.borrow().get(index) {
            let e = match lines {
                Some(n) => f.expanded.get().saturating_add(n),
                None => u32::MAX,
            };
            f.expanded.set(e);
        } else {
            return;
        }
        self.paint();
    }

    fn refresh_folds(self: &Rc<Self>) {
        self.paint();
    }

    fn paint_inline(&self, olines: &[&str], mlines: &[&str]) {
        let d = self.diff.borrow();
        let folds = self.folds.borrow();
        let hide = self.hide.is_active();
        let mut rows = Vec::new();
        let mut text = String::new();
        let mut marks: Vec<(usize, &str)> = Vec::new();
        let mut m = 0u32;
        let push_same = |m: u32, rows: &mut Vec<Row>, text: &mut String| {
            let o = textdiff::orig_line(&d, m);
            rows.push(Row::Same(o, m));
            text.push_str(mlines.get(m as usize).copied().unwrap_or(""));
            text.push('\n');
        };
        let mut changes = d.changes.iter().peekable();
        while m < mlines.len() as u32 || changes.peek().is_some() {
            if let Some(c) = changes.peek().filter(|c| c.modi.start == m) {
                for o in c.orig.clone() {
                    marks.push((rows.len(), DEL_LINE));
                    rows.push(Row::Removed(o));
                    text.push_str(olines.get(o as usize).copied().unwrap_or(""));
                    text.push('\n');
                }
                for n in c.modi.clone() {
                    marks.push((rows.len(), ADD_LINE));
                    rows.push(Row::Added(n));
                    text.push_str(mlines.get(n as usize).copied().unwrap_or(""));
                    text.push('\n');
                }
                m = c.modi.end;
                changes.next();
                continue;
            }
            if m >= mlines.len() as u32 {
                break;
            }
            if hide {
                if let Some((i, f)) = folds
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.hidden().start == m && !f.hidden().is_empty())
                {
                    let h = f.hidden();
                    rows.push(Row::Fold(i));
                    text.push_str(&format!(
                        "⋯ {} hidden lines · click to show {}\n",
                        h.len(),
                        SHOW_MORE.min(h.len() as u32)
                    ));
                    m = h.end;
                    continue;
                }
            }
            push_same(m, &mut rows, &mut text);
            m += 1;
        }
        let buffer = self.inline.buffer();
        buffer.set_text(text.trim_end_matches('\n'));
        for (row, tag) in marks {
            if let (Some(s), e) = (buffer.iter_at_line(row as i32), buffer.iter_at_line(row as i32 + 1)) {
                buffer.apply_tag_by_name(tag, &s, &e.unwrap_or_else(|| buffer.end_iter()));
            }
        }
        *self.inline_rows.borrow_mut() = rows;
        self.inline.queue_draw();
    }

    pub fn changes(&self) -> usize {
        self.diff.borrow().changes.len()
    }

    /// Go to the next (`dir > 0`) or previous change, wrapping around, and
    /// scroll it to the middle. False when there is no change.
    pub fn step(&self, dir: i32) -> bool {
        let n = self.changes();
        if n == 0 {
            return false;
        }
        let next = match self.current.get() {
            None if dir > 0 => 0,
            None => n - 1,
            Some(c) if dir > 0 => (c + 1) % n,
            Some(c) => (c + n - 1) % n,
        };
        self.current.set(Some(next));
        self.update_labels();
        self.scroll_to_change(next);
        for p in [&self.left, &self.right] {
            p.hatch.queue_draw();
        }
        self.ruler.queue_draw();
        true
    }

    fn scroll_to_change(&self, index: usize) {
        let Some(c) = self.diff.borrow().changes.get(index).cloned() else {
            return;
        };
        if self.layout.get() == Layout::Inline && !self.showing_message.get() {
            let row = self
                .inline_rows
                .borrow()
                .iter()
                .position(|r| matches!(r, Row::Removed(o) if *o == c.orig.start) || matches!(r, Row::Added(n) if *n == c.modi.start));
            if let Some(iter) = row.and_then(|r| self.inline.buffer().iter_at_line(r as i32)) {
                let mut iter = iter;
                self.inline.scroll_to_iter(&mut iter, 0.0, true, 0.0, 0.5);
            }
            return;
        }
        // Pure deletions have no right-side line: use the left one.
        let (pane, line) = if c.modi.is_empty() {
            (&self.left, c.orig.start)
        } else {
            (&self.right, c.modi.start)
        };
        let Some(iter) = pane.buffer().iter_at_line(line as i32) else {
            return;
        };
        let (y, _) = pane.view.line_yrange(&iter);
        let adj = self.left.scroll().vadjustment();
        let target = (y as f64 - adj.page_size() / 3.0).clamp(adj.lower(), (adj.upper() - adj.page_size()).max(0.0));
        let a = adj.clone();
        let anim = adw::TimedAnimation::new(
            &self.root,
            adj.value(),
            target,
            250,
            adw::CallbackAnimationTarget::new(move |v| a.set_value(v)),
        );
        anim.set_easing(adw::Easing::EaseOutCubic);
        anim.play();
    }

    fn ruler_jump(&self, y: f64, height: i32) {
        let adj = self.left.scroll().vadjustment();
        let v = y / height.max(1) as f64 * adj.upper() - adj.page_size() / 2.0;
        adj.set_value(v.clamp(adj.lower(), (adj.upper() - adj.page_size()).max(0.0)));
    }

    fn draw_ruler(&self, cr: &gtk4::cairo::Context, w: i32, h: i32) {
        let adj = self.left.scroll().vadjustment();
        let upper = adj.upper().max(1.0);
        let (w, h) = (w as f64, h as f64);
        let colors = self.colors.get();
        let fg = colors.hatch;
        cr.set_source_rgba(fg.0 as f64, fg.1 as f64, fg.2 as f64, 0.10);
        cr.rectangle(1.0, adj.value() / upper * h, w - 2.0, (adj.page_size() / upper * h).max(8.0));
        let _ = cr.fill();
        let d = self.diff.borrow();
        for (i, c) in d.changes.iter().enumerate() {
            let (pane, line, rows) = if c.modi.is_empty() {
                (&self.left, c.orig.start, c.orig.len())
            } else {
                (&self.right, c.modi.start, c.modi.len().max(c.orig.len()))
            };
            let Some(iter) = pane.buffer().iter_at_line(line as i32) else {
                continue;
            };
            let (y, lh) = pane.view.line_yrange(&iter);
            let col = if !c.orig.is_empty() && !c.modi.is_empty() {
                colors.modified
            } else if c.modi.is_empty() {
                colors.del_char
            } else {
                colors.add_char
            };
            cr.set_source_rgba(col.0 as f64, col.1 as f64, col.2 as f64, 1.0);
            let top = y as f64 / upper * h;
            let height = (rows as f64 * lh as f64 / upper * h).max(3.0);
            cr.rectangle(3.0, top, w - 6.0, height);
            let _ = cr.fill();
            if Some(i) == self.current.get() {
                cr.set_source_rgba(fg.0 as f64, fg.1 as f64, fg.2 as f64, 0.9);
                cr.rectangle(1.0, top - 1.0, w - 2.0, 1.0);
                let _ = cr.fill();
            }
        }
    }

    /// Hatch the filler rows of `pane` and mark the current change.
    fn draw_overlay(&self, pane: &Pane, cr: &gtk4::cairo::Context, w: i32, _h: i32) {
        let c = self.colors.get().hatch;
        cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, (c.3 as f64 * 2.5).min(1.0));
        cr.set_line_width(1.0);
        for (line, px) in pane.gaps.borrow().iter() {
            let (line, above) = if *line >= 0 { (*line, true) } else { (-line - 1, false) };
            let Some((y, h)) = pane.line_box(line) else { continue };
            let top = if above { y } else { y + h - *px as f64 };
            let px = *px as f64;
            let _ = cr.save();
            cr.rectangle(0.0, top, w as f64, px);
            cr.clip();
            let mut x = -px;
            while x < w as f64 {
                cr.move_to(x, top + px);
                cr.line_to(x + px, top);
                x += 8.0;
            }
            let _ = cr.stroke();
            let _ = cr.restore();
        }
        // A bar beside every changed block; a wider accent one beside the current change.
        let left = std::ptr::eq(pane, Rc::as_ptr(&self.left));
        let colors = self.colors.get();
        let current = self.current.get();
        for (i, ch) in self.diff.borrow().changes.iter().enumerate() {
            let lines = if left { ch.orig.clone() } else { ch.modi.clone() };
            if lines.is_empty() {
                continue;
            }
            let (Some((y0, _)), Some((y1, h1))) = (pane.line_box(lines.start as i32), pane.line_box(lines.end as i32 - 1)) else {
                continue;
            };
            let (c, width) = if Some(i) == current {
                (colors.modified, 4.0)
            } else if left {
                (colors.del_char, 2.0)
            } else {
                (colors.add_char, 2.0)
            };
            cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, 1.0);
            cr.rectangle(0.0, y0, width, y1 + h1 - y0);
            let _ = cr.fill();
        }
    }

    /// Show the block buttons beside the change under the pointer.
    fn hover(self: &Rc<Self>, x: f64, y: f64) {
        let (_, by) = self
            .right
            .view
            .window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
        let (iter, _) = self.right.view.line_at_y(by);
        let line = iter.line() as u32;
        let found = self
            .diff
            .borrow()
            .changes
            .iter()
            .position(|c| (c.modi.contains(&line)) || (c.modi.is_empty() && c.modi.start == line));
        if found == self.hover_change.get() {
            return;
        }
        self.hover_change.set(found);
        let Some(i) = found else {
            self.block_actions.set_visible(false);
            return;
        };
        while let Some(c) = self.block_actions.first_child() {
            self.block_actions.remove(&c);
        }
        if self.pair != Pair::HeadIndex {
            let revert = tool_button("edit-undo-symbolic", "Revert block", "diff-revert-block");
            let weak = Rc::downgrade(self);
            revert.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.revert_block(i);
                }
            });
            self.block_actions.append(&revert);
        }
        let (icon, tip, name, stage) = if self.pair == Pair::HeadIndex {
            ("list-remove-symbolic", "Unstage block", "diff-unstage-block", false)
        } else {
            ("list-add-symbolic", "Stage block", "diff-stage-block", true)
        };
        let b = tool_button(icon, tip, name);
        let weak = Rc::downgrade(self);
        b.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.block_to_index(i, stage);
            }
        });
        self.block_actions.append(&b);
        let line = self.diff.borrow().changes[i].modi.start as i32;
        let count = self.right.buffer().line_count();
        if let Some((y, _)) = self.right.line_box(line.min(count - 1)) {
            self.block_actions.set_margin_top(y.max(0.0) as i32);
            self.block_actions.set_margin_start(2);
            self.block_actions.set_visible(true);
        }
    }

    /// The texts now and a fresh diff of them, with the index of the change
    /// that was shown as change `index` (None if it is gone).
    fn fresh(&self, index: usize) -> Option<(String, String, Diff, usize)> {
        let shown = self.diff.borrow().changes.get(index).cloned()?;
        let (base, modi) = (self.base.borrow().clone(), self.right_text());
        let d = textdiff::diff(&base, &modi, &self.opts.borrow());
        let i = d.changes.iter().position(|c| c.orig == shown.orig && c.modi == shown.modi)?;
        Some((base, modi, d, i))
    }

    /// Put change `index` of the right side back to how the left side has it.
    pub fn revert_block(&self, index: usize) {
        let Some((base, _, d, i)) = self.fresh(index) else { return };
        let c = d.changes[i].clone();
        let olines = textdiff::lines(&base);
        let Some(old) = olines.get(c.orig.start as usize..c.orig.end as usize) else {
            return;
        };
        let buffer = self.right.buffer();
        let mut start = buffer.iter_at_line(c.modi.start as i32).unwrap_or_else(|| buffer.end_iter());
        let mut end = buffer.iter_at_line(c.modi.end as i32).unwrap_or_else(|| buffer.end_iter());
        let at_end = buffer.iter_at_line(c.modi.end as i32).is_none();
        let mut text = old.join("\n");
        if !text.is_empty() && !at_end {
            text.push('\n');
        }
        buffer.begin_user_action();
        buffer.delete(&mut start, &mut end);
        buffer.insert(&mut start, &text);
        buffer.end_user_action();
        self.hover_change.set(None);
        self.block_actions.set_visible(false);
    }

    /// Stage (or unstage) change `index` by handing the new index text on.
    pub fn block_to_index(&self, index: usize, stage: bool) {
        let Some((base, modi, d, i)) = self.fresh(index) else { return };
        if stage {
            if let Some(f) = self.on_stage_block.borrow().clone() {
                f(textdiff::apply_change(&base, &modi, &d, i));
            }
        } else if let Some(f) = self.on_unstage_block.borrow().clone() {
            f(textdiff::revert_change(&base, &modi, &d, i));
        }
        self.hover_change.set(None);
        self.block_actions.set_visible(false);
    }

    pub fn grab_focus(&self) {
        if self.layout.get() == Layout::Inline {
            self.inline.grab_focus();
        } else {
            self.right.view.grab_focus();
        }
    }
}

/// Move to the next (`dir > 0`) or previous change of the diff tab on
/// screen. False when no diff tab is shown, so the key goes on to the
/// terminal.
pub(super) fn step_shown(app: &AppRc, dir: i32) -> bool {
    super::editor::shown(app)
        .and_then(|(_, doc)| doc.diff_view())
        .is_some_and(|v| v.step(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_label_reads_naturally() {
        assert_eq!(position_label(None, 0), "No changes");
        assert_eq!(position_label(None, 1), "1 change");
        assert_eq!(position_label(None, 7), "7 changes");
        assert_eq!(position_label(Some(1), 7), "2 of 7");
    }

    #[test]
    fn folds_reveal_lines_next_to_the_change() {
        assert_eq!(visible_fold(&(0..26), true, 20), 0..6, "top fold shows its end");
        assert_eq!(visible_fold(&(33..60), false, 20), 53..60, "other folds show their start");
        assert!(visible_fold(&(33..60), false, u32::MAX).is_empty());
    }
}
