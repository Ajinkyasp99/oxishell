//! Workspace tabs: one tab bar per workspace, above a stack holding each
//! tab's split layout. Terminal tabs come first, then the workspace's open
//! files (editor tabs, `editor.rs`). Bars are rebuilt with the workspace
//! (pane frames and editors are only re-parented, never recreated); `sync`
//! shows the active tab and updates labels, state dots and unread marks.

use super::agent_status::{Glyph, GlyphWidget};
use super::editor::{self, Doc, DocId};
use super::tab_strip::TabStrip;
use super::{AppRc, Inner};
use crate::model::{Tab, TabId, WorkspaceId};
use gtk4::prelude::*;
use gtk4::{gdk, glib, graphene, Orientation};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Width of every tab, so tabs line up and a title change never moves its
/// neighbours. Longer titles are ellipsized. Height is `--tab-h` in style.css.
pub(super) const TAB_WIDTH: i32 = 196;
/// Narrowest file tab; file tabs otherwise fit their name (up to `TAB_WIDTH`).
const FILE_TAB_MIN_WIDTH: i32 = 96;

/// A tab of the bar: a terminal tab of the model, or an open file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Entry {
    Term(TabId),
    File(DocId),
}

impl Entry {
    /// Name of the tab's page in the bar's stack.
    pub fn page(self) -> String {
        match self {
            Entry::Term(id) => id.to_string(),
            Entry::File(id) => format!("doc-{id}"),
        }
    }

    fn is_file(self) -> bool {
        matches!(self, Entry::File(_))
    }
}

pub(super) struct TabBar {
    tabs: Vec<(Entry, TabWidgets)>,
    stack: gtk4::Stack,
    strip: TabStrip,
    scroll: gtk4::ScrolledWindow,
    /// The tab last scrolled into view, and its widget.
    revealed: Rc<RefCell<Option<(Entry, gtk4::Widget)>>>,
    /// Scroll position to start from once the new bar has a size (the old
    /// bar's, so a rebuild does not jump back to the first tab).
    start_scroll: Rc<Cell<Option<f64>>>,
}

struct TabWidgets {
    widget: gtk4::Box,
    /// Terminal, or the logo of the agent running in the tab.
    icon: gtk4::Image,
    /// The same state glyph as the sidebar: spinner, `?`, `✓` or `·`.
    glyph: GlyphWidget,
    label: gtk4::Label,
}

/// What `sync` shows on a file tab.
struct FileLook {
    title: String,
    tooltip: String,
    preview: bool,
    dirty: bool,
}

/// Where the tabs of a bar were drawn just before a rebuild, so the new bar
/// can slide each tab from there into its new place.
pub(super) struct BarSnapshot {
    x: HashMap<Entry, f64>,
    /// A still image of each tab and its size, to fade out the ones that
    /// are gone (a closed tab) where they were.
    images: HashMap<Entry, (gtk4::gdk::Paintable, f64, f64)>,
    scroll: f64,
}

impl TabBar {
    pub fn stack(&self) -> &gtk4::Stack {
        &self.stack
    }

    pub(super) fn show_tab(&self, tab: TabId) {
        self.show(Entry::Term(tab));
    }

    /// Show the page of `tab` and scroll the bar to it.
    pub(super) fn show(&self, tab: Entry) {
        let name = tab.page();
        if self.stack.visible_child_name().as_deref() != Some(name.as_str()) && self.stack.child_by_name(&name).is_some() {
            self.stack.set_visible_child_name(&name);
        }
        if self.revealed.borrow().as_ref().map(|(e, _)| *e) != Some(tab) {
            let Some(widget) = self.widget_of(tab).cloned() else { return };
            self.revealed.replace(Some((tab, widget.clone().upcast())));
            self.reveal(widget.upcast());
        }
    }

    fn widget_of(&self, tab: Entry) -> Option<&gtk4::Box> {
        self.tabs.iter().find(|(id, _)| *id == tab).map(|(_, t)| &t.widget)
    }

    /// Where each tab is drawn now (mid-slide included). `None` while the bar
    /// is not on screen: nothing to slide from.
    pub(super) fn snapshot(&self) -> Option<BarSnapshot> {
        if !self.strip.is_mapped() {
            return None;
        }
        let x = self
            .strip
            .layout()
            .into_iter()
            .filter_map(|(w, x, _)| {
                let id = self.tabs.iter().find(|(_, t)| t.widget.upcast_ref::<gtk4::Widget>() == &w)?.0;
                Some((id, x + self.strip.offset(&w)))
            })
            .collect();
        let images = self
            .tabs
            .iter()
            .filter(|(_, t)| t.widget.width() > 0)
            .map(|(id, t)| {
                let image = gtk4::WidgetPaintable::new(Some(&t.widget)).current_image();
                (*id, (image, t.widget.width() as f64, t.widget.height() as f64))
            })
            .collect();
        Some(BarSnapshot {
            x,
            images,
            scroll: self.scroll.hadjustment().value(),
        })
    }

    /// Continue from the bar this one replaces: tabs that were there slide
    /// from their old place to the new one (a tab closed, opened or moved),
    /// new tabs fade in, closed ones fade out where they were, and the
    /// scroll position carries over.
    pub(super) fn carry_over(&self, old: Option<BarSnapshot>) {
        let Some(old) = old else { return };
        self.start_scroll.set(Some(old.scroll));
        for (id, (image, width, height)) in &old.images {
            if self.widget_of(*id).is_none() {
                if let Some(x) = old.x.get(id) {
                    self.strip.fade_out(image, *x, *width, *height);
                }
            }
        }
        for (w, x, _) in self.strip.layout() {
            let Some((id, t)) = self.tabs.iter().find(|(_, t)| t.widget.upcast_ref::<gtk4::Widget>() == &w) else {
                continue;
            };
            match old.x.get(id) {
                Some(was) if (was - x).abs() >= 0.5 => {
                    self.strip.slide(&w, was - x, false);
                    self.strip.slide(&w, 0.0, true);
                }
                Some(_) => {}
                None => super::motion::once(&t.widget, "oxi-enter", super::motion::NORMAL_MS as u64),
            }
        }
    }

    /// Scroll the bar so tab `widget` is fully in view, once the bar has a size.
    fn reveal(&self, widget: gtk4::Widget) {
        let (strip, adj, start) = (self.strip.clone(), self.scroll.hadjustment(), self.start_scroll.clone());
        let place = move || {
            if adj.page_size() <= 0.0 || adj.upper() <= 0.0 {
                return false;
            }
            if let Some(v) = start.take() {
                adj.set_value(v);
            }
            scroll_to(&strip, &adj, &widget);
            true
        };
        if !place() {
            // Not laid out yet: try again on the next frames.
            self.strip.add_tick_callback(move |_, _| {
                if place() {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        }
    }
}

/// Scroll `adj` just enough to have tab `widget` of `strip` in view.
fn scroll_to(strip: &TabStrip, adj: &gtk4::Adjustment, widget: &gtk4::Widget) {
    let Some((_, x, w)) = strip.layout().into_iter().find(|(c, _, _)| c == widget) else {
        return;
    };
    let x = x + strip.target(widget);
    let (v, page) = (adj.value(), adj.page_size());
    if x < v || w > page {
        adj.set_value(x);
    } else if x + w > v + page {
        adj.set_value(x + w - page);
    }
}

/// The pane a tab is "about": its focused pane if an agent runs there, else
/// its first pane with an agent, else its focused pane.
pub(super) fn primary_pane(i: &Inner, tab: &Tab) -> crate::model::PaneId {
    let has_agent = |p: &crate::model::PaneId| i.panes.get(p).is_some_and(|p| p.agent_id().is_some());
    if has_agent(&tab.focused) {
        return tab.focused;
    }
    tab.layout.panes().into_iter().find(has_agent).unwrap_or(tab.focused)
}

/// Label of a tab: the name the user gave it, else the agent and its task
/// (never its state, which the glyph shows, so "needs input" or "done" does
/// not rename the tab), else the busy program, else the folder.
pub(super) fn tab_label(i: &Inner, tab: &Tab) -> String {
    if let Some(name) = &tab.name {
        return name.clone();
    }
    let Some(p) = i.panes.get(&primary_pane(i, tab)) else {
        return "Terminal".into();
    };
    crate::agent_info::tab_text(
        p.agent_id(),
        p.agent_title.as_deref().or(p.agent_prompt.as_deref()),
        p.fg_program.as_deref(),
        p.cwd.as_deref(),
    )
}

/// Build the bar for workspace `wid` with terminal tabs `tabs` and file tabs
/// `docs`, and the stack their pages go in (the caller adds one page per
/// tab, named by `Entry::page`).
pub(super) fn build_bar(app: &AppRc, wid: WorkspaceId, tabs: &[TabId], docs: &[Rc<Doc>]) -> (gtk4::Box, TabBar) {
    let bar = gtk4::Box::new(Orientation::Horizontal, 0);
    bar.add_css_class("tab-bar");
    let tabs_box = TabStrip::default();
    tabs_box.add_css_class("tab-list");
    // Double-clicking the empty bar after the tabs opens a new tab.
    let fill = gtk4::Box::new(Orientation::Horizontal, 0);
    fill.set_hexpand(true);
    fill.add_css_class("tab-fill");
    let new_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    new_btn.add_css_class("flat");
    new_btn.add_css_class("tab-new");
    new_btn.set_tooltip_text(Some("New terminal or agent…"));
    new_btn.set_focus_on_click(false);
    new_btn.set_valign(gtk4::Align::Center);
    // Only the tabs scroll: "+" follows the last one while they fit and stays
    // at the end of the bar when they do not.
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::External)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .child(&tabs_box)
        .build();
    // The bar scrolls itself to the shown tab (`TabBar::reveal`); the
    // viewport's own scroll-to-focus would fight it .
    if let Some(vp) = scroll.child().and_downcast::<gtk4::Viewport>() {
        vp.set_scroll_to_focus(false);
    }
    let revealed: Rc<RefCell<Option<(Entry, gtk4::Widget)>>> = Rc::default();
    let scroller = attach_scrolling(&scroll, &tabs_box, &revealed);
    bar.append(&scroller);
    bar.append(&new_btn);
    bar.append(&fill);

    let stack = gtk4::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_hexpand(true);
    stack.set_vexpand(true);

    let mut built = Vec::new();
    for &tab in tabs {
        let t = build_tab(app, tab);
        tabs_box.append(&t.widget);
        built.push((Entry::Term(tab), t));
    }
    for doc in docs {
        let t = build_file_tab(app, wid, doc);
        tabs_box.append(&t.widget);
        built.push((Entry::File(doc.id), t));
    }
    let members: Vec<Entry> = built.iter().map(|(e, _)| *e).collect();

    // "+" opens the launcher; the New tab shortcut and a double click on the
    // empty bar still open a terminal straight away.
    let w = app.weak();
    new_btn.connect_clicked(move |b| {
        if let Some(a) = w.upgrade() {
            super::launcher::open(&a, wid, b);
        }
    });
    let dbl = gtk4::GestureClick::new();
    let w = app.weak();
    dbl.connect_pressed(move |_, n, _, _| {
        if n == 2 {
            if let Some(a) = w.upgrade() {
                glib::idle_add_local_once(move || a.report(a.new_tab(Some(wid), None).map(|_| ())));
            }
        }
    });
    fill.add_controller(dbl);
    attach_reorder(app, wid, &bar, &tabs_box, &scroll, &members);
    let bar_state = TabBar {
        tabs: built,
        stack,
        strip: tabs_box,
        scroll,
        revealed,
        start_scroll: Rc::new(Cell::new(None)),
    };
    (bar, bar_state)
}

/// Ways to scroll a bar whose tabs do not fit, besides a sideways swipe and
/// Shift + wheel, which `scroll` handles itself: a plain wheel over the tabs,
/// and a thin scrollbar over their bottom edge while the pointer is on the bar
/// (style.css). Our own scrollbar rather than the window's, which would make
/// the bar taller where the system always shows scrollbars. Same on Linux and
/// macOS. Returns the widget to put in the bar.
fn attach_scrolling(
    scroll: &gtk4::ScrolledWindow,
    strip: &TabStrip,
    revealed: &Rc<RefCell<Option<(Entry, gtk4::Widget)>>>,
) -> gtk4::Overlay {
    let adj = scroll.hadjustment();
    let wheel = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    let a = adj.clone();
    wheel.connect_scroll(move |c, dx, dy| {
        if dy.abs() <= dx.abs() || a.upper() <= a.page_size() {
            return glib::Propagation::Proceed;
        }
        // GTK's own distances: a wheel step grows with the view, a touchpad
        // reports pixels.
        let step = match c.unit() {
            gdk::ScrollUnit::Wheel => a.page_size().powf(2.0 / 3.0),
            _ => 1.0,
        };
        a.set_value(a.value() + dy * step);
        glib::Propagation::Stop
    });
    scroll.add_controller(wheel);

    let scrollbar = gtk4::Scrollbar::new(Orientation::Horizontal, Some(&adj));
    scrollbar.add_css_class("tab-scrollbar");
    scrollbar.set_valign(gtk4::Align::End);
    scrollbar.set_visible(false);
    let weak = scrollbar.downgrade();
    adj.connect_changed(move |a| {
        let (weak, crowded) = (weak.clone(), a.upper() > a.page_size() + 0.5);
        // Emitted during layout: change the scrollbar after it.
        glib::idle_add_local_once(move || {
            if let Some(s) = weak.upgrade() {
                s.set_visible(crowded);
            }
        });
    });
    // A narrower bar (window or side panel resized) must not cut off the shown
    // tab. Also after the layout.
    let (strip, revealed) = (strip.downgrade(), Rc::downgrade(revealed));
    adj.connect_page_size_notify(move |a| {
        let (a, strip, revealed) = (a.clone(), strip.clone(), revealed.clone());
        glib::idle_add_local_once(move || {
            let (Some(strip), Some(revealed)) = (strip.upgrade(), revealed.upgrade()) else {
                return;
            };
            let shown = revealed.borrow().as_ref().map(|(_, w)| w.clone());
            if let Some(w) = shown.filter(|_| a.page_size() > 0.0) {
                scroll_to(&strip, &a, &w);
            }
        });
    });

    let scroller = gtk4::Overlay::new();
    scroller.set_child(Some(scroll));
    scroller.add_overlay(&scrollbar);
    scroller
}

fn build_tab(app: &AppRc, tab: TabId) -> TabWidgets {
    let widget = gtk4::Box::new(Orientation::Horizontal, 0);
    widget.add_css_class("tab");
    widget.set_widget_name(&format!("tab-{tab}"));
    widget.set_size_request(TAB_WIDTH, -1);
    let icon = gtk4::Image::from_icon_name("utilities-terminal-symbolic");
    icon.add_css_class("tab-icon");
    let glyph = GlyphWidget::new();
    glyph.widget.add_css_class("tab-glyph");
    // Fills the fixed width; asks for almost nothing so a long title never
    // widens the tab.
    let label = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(1)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    label.add_css_class("tab-label");
    let unread = gtk4::Label::new(Some("•"));
    unread.add_css_class("tab-unread-dot");
    let close = gtk4::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.add_css_class("circular");
    close.add_css_class("tab-close");
    close.set_tooltip_text(Some("Close tab"));
    close.set_focus_on_click(false);
    close.set_can_focus(false);
    close.set_valign(gtk4::Align::Center);
    let w = app.weak();
    close.connect_clicked(move |_| {
        if let Some(a) = w.upgrade() {
            glib::idle_add_local_once(move || a.report(a.close_tab(tab, false, true)));
        }
    });
    // Between this tab and the next; hidden beside the shown tab (style.css).
    let sep = gtk4::Separator::new(Orientation::Vertical);
    sep.add_css_class("tab-sep");
    widget.append(&icon);
    widget.append(&label);
    widget.append(&glyph.widget);
    widget.append(&unread);
    widget.append(&close);
    widget.append(&sep);

    // Primary click shows the tab; middle click closes it.
    let click = gtk4::GestureClick::new();
    click.set_button(0);
    let w = app.weak();
    click.connect_released(move |g, _, _, _| {
        let Some(a) = w.upgrade() else { return };
        let button = g.current_button();
        glib::idle_add_local_once(move || match button {
            gdk::BUTTON_MIDDLE => a.report(a.close_tab(tab, false, true)),
            gdk::BUTTON_PRIMARY => a.report(a.select_tab(tab)),
            _ => {}
        });
    });
    widget.add_controller(click);

    // Double click renames.
    let dbl = gtk4::GestureClick::new();
    let w = app.weak();
    dbl.connect_pressed(move |_, n, _, _| {
        if n == 2 {
            if let Some(a) = w.upgrade() {
                glib::idle_add_local_once(move || super::dialogs::rename_tab(&a, tab));
            }
        }
    });
    widget.add_controller(dbl);

    // Right click: Rename… / Close Tab.
    let menu = gtk4::gio::Menu::new();
    for (label, action) in [("Rename…", "app.tab-rename"), ("Close Tab", "app.tab-close")] {
        let it = gtk4::gio::MenuItem::new(Some(label), None);
        it.set_action_and_target_value(Some(action), Some(&tab.to_variant()));
        menu.append_item(&it);
    }
    let ctx = gtk4::GestureClick::new();
    ctx.set_button(gdk::BUTTON_SECONDARY);
    ctx.connect_pressed(move |g, _, x, y| {
        let Some(t) = g.widget() else { return };
        let pop = gtk4::PopoverMenu::from_model(Some(&menu));
        pop.set_parent(&t);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        // Unparent once closed (the tab may be rebuilt meanwhile).
        pop.connect_closed(super::motion::unparent_closed_popover);
        pop.popup();
    });
    widget.add_controller(ctx);

    TabWidgets {
        widget,
        icon,
        glyph,
        label,
    }
}

/// What a file tab's context-menu item does.
type TabAction = Box<dyn Fn(&AppRc)>;

/// A file tab: the file's icon and name (italic while it is a preview), a
/// dot for unsaved edits, and a close button.
fn build_file_tab(app: &AppRc, wid: WorkspaceId, doc: &Doc) -> TabWidgets {
    let id = doc.id;
    let widget = gtk4::Box::new(Orientation::Horizontal, 0);
    widget.add_css_class("tab");
    widget.add_css_class("file-tab");
    widget.set_widget_name(&format!("file-tab-{id}"));
    widget.set_size_request(FILE_TAB_MIN_WIDTH, -1);
    let (icon_name, class) = if doc.is_diff() {
        ("view-dual-symbolic", "ft-diff")
    } else {
        super::file_icons::for_path(&doc.path, false)
    };
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.add_css_class("tab-icon");
    icon.add_css_class("file-icon");
    icon.add_css_class(class);
    // Fits the name, up to the width of a terminal tab.
    let label = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(22)
        .ellipsize(gtk4::pango::EllipsizeMode::Middle)
        .label(doc.title())
        .build();
    label.add_css_class("tab-label");
    let glyph = GlyphWidget::new();
    // Unsaved edits; the close button takes its place on hover.
    let dot = gtk4::Box::new(Orientation::Horizontal, 0);
    dot.add_css_class("tab-dirty-dot");
    dot.set_can_target(false);
    let close = gtk4::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.add_css_class("circular");
    close.add_css_class("tab-close");
    close.set_tooltip_text(Some("Close tab"));
    close.set_focus_on_click(false);
    close.set_can_focus(false);
    close.set_valign(gtk4::Align::Center);
    let w = app.weak();
    close.connect_clicked(move |_| {
        if let Some(a) = w.upgrade() {
            glib::idle_add_local_once(move || editor::close(&a, wid, id));
        }
    });
    let end = gtk4::Overlay::new();
    end.set_child(Some(&close));
    end.add_overlay(&dot);
    dot.set_halign(gtk4::Align::Center);
    dot.set_valign(gtk4::Align::Center);
    let sep = gtk4::Separator::new(Orientation::Vertical);
    sep.add_css_class("tab-sep");
    widget.append(&icon);
    widget.append(&label);
    widget.append(&end);
    widget.append(&sep);

    // Primary click shows the file; middle click closes it; a double click keeps it.
    let click = gtk4::GestureClick::new();
    click.set_button(0);
    let w = app.weak();
    click.connect_released(move |g, n, _, _| {
        let Some(a) = w.upgrade() else { return };
        let button = g.current_button();
        glib::idle_add_local_once(move || match button {
            gdk::BUTTON_MIDDLE => editor::close(&a, wid, id),
            gdk::BUTTON_PRIMARY => {
                if n == 2 {
                    editor::pin(&a, wid, id);
                }
                editor::show(&a, wid, id, true);
            }
            _ => {}
        });
    });
    widget.add_controller(click);

    // Right click: Keep Open / Copy Path / Close Tab.
    let group = gtk4::gio::SimpleActionGroup::new();
    let actions: [(&str, TabAction); 3] = [
        ("pin", Box::new(move |a: &AppRc| editor::pin(a, wid, id))),
        (
            "copy-path",
            Box::new({
                let path = doc.path.clone();
                move |a: &AppRc| {
                    a.window.clipboard().set_text(&path.to_string_lossy());
                    a.toast("Path copied");
                }
            }),
        ),
        ("close", Box::new(move |a: &AppRc| editor::close(a, wid, id))),
    ];
    for (name, run) in actions {
        let action = gtk4::gio::SimpleAction::new(name, None);
        let w = app.weak();
        let run = Rc::new(run);
        action.connect_activate(move |_, _| {
            if let Some(a) = w.upgrade() {
                let run = run.clone();
                glib::idle_add_local_once(move || run(&a));
            }
        });
        group.add_action(&action);
    }
    widget.insert_action_group("file", Some(&group));
    let menu = gtk4::gio::Menu::new();
    menu.append(Some("Keep Open"), Some("file.pin"));
    menu.append(Some("Copy Path"), Some("file.copy-path"));
    menu.append(Some("Close Tab"), Some("file.close"));
    let ctx = gtk4::GestureClick::new();
    ctx.set_button(gdk::BUTTON_SECONDARY);
    ctx.connect_pressed(move |g, _, x, y| {
        let Some(t) = g.widget() else { return };
        let pop = gtk4::PopoverMenu::from_model(Some(&menu));
        pop.set_parent(&t);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        // Unparent once closed (the tab may be rebuilt meanwhile).
        pop.connect_closed(super::motion::unparent_closed_popover);
        pop.popup();
    });
    widget.add_controller(ctx);

    TabWidgets {
        widget,
        icon,
        glyph,
        label,
    }
}

/// How far the pointer moves before a press on a tab becomes a drag.
const DRAG_THRESHOLD: f64 = 5.0;
/// Width of the zones at either end of the bar that scroll it during a drag.
const AUTOSCROLL_EDGE: f64 = 32.0;
/// Fastest autoscroll, in pixels per frame.
const AUTOSCROLL_MAX: f64 = 14.0;

/// One tab being dragged along its bar.
struct Drag {
    tab: gtk4::Widget,
    /// Index the tab started at, and the one it would drop at now.
    from: usize,
    to: usize,
    /// The places it may take: terminal tabs move among terminal tabs, file
    /// tabs among file tabs.
    lo: usize,
    hi: usize,
    /// Every tab's place (child, x, width) when the drag started.
    slots: Vec<(gtk4::Widget, f64, f64)>,
    /// Press point in the scrolled window's coordinates, and its scroll then.
    start_x: f64,
    value0: f64,
    dx: f64,
    lifted: bool,
    /// Far enough above or below the bar that letting go cancels.
    out: bool,
    esc: Option<(gtk4::Widget, gtk4::EventControllerKey)>,
    autoscroll: Option<gtk4::TickCallbackId>,
}

/// Where a tab sits once the others have made room for it at `to`.
fn slot_x(slots: &[(gtk4::Widget, f64, f64)], from: usize, to: usize) -> f64 {
    slots
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != from)
        .take(to)
        .map(|(_, (_, _, w))| w)
        .sum()
}

/// Index the dragged tab would take with its centre at `centre`: the number
/// of other tabs whose centre is left of it.
fn drop_slot(slots: &[(gtk4::Widget, f64, f64)], from: usize, centre: f64) -> usize {
    slots
        .iter()
        .enumerate()
        .filter(|(j, (_, x, w))| *j != from && x + w / 2.0 < centre)
        .count()
}

/// How far tab `j` moves aside while the tab from `from` hovers at `to`.
fn make_room(j: usize, from: usize, to: usize, width: f64) -> f64 {
    if from < to && j > from && j <= to {
        -width
    } else if to < from && j >= to && j < from {
        width
    } else {
        0.0
    }
}

impl Drag {
    /// Follow the pointer: the tab moves with it, the others make room.
    fn follow(&mut self, strip: &TabStrip, adj: &gtk4::Adjustment) {
        let offset = self.dx + (adj.value() - self.value0);
        let (_, x0, width) = self.slots[self.from];
        // Drawn within the strip, whose ends clip it.
        let end: f64 = self.slots.iter().map(|(_, _, w)| w).sum();
        strip.slide(&self.tab, offset.clamp(-x0, (end - width - x0).max(-x0)), false);
        let to = drop_slot(&self.slots, self.from, x0 + offset + width / 2.0).clamp(self.lo, self.hi);
        if to != self.to {
            self.to = to;
            for (j, (c, _, _)) in self.slots.iter().enumerate() {
                if j != self.from {
                    strip.slide(c, make_room(j, self.from, to, width), true);
                }
            }
        }
    }

    /// Stop listening for Esc and autoscrolling.
    fn release(&mut self) {
        if let Some((w, key)) = self.esc.take() {
            w.remove_controller(&key);
        }
        if let Some(id) = self.autoscroll.take() {
            id.remove();
        }
    }

    /// Glide every tab back to where it was.
    fn put_back(&mut self, strip: &TabStrip) {
        self.release();
        self.to = self.from;
        for (c, _, _) in &self.slots {
            strip.slide(c, 0.0, true);
        }
        settle(strip, &self.tab);
    }
}

/// Drop the lifted look of `tab` and draw it in order again once it has
/// glided into place.
fn settle(strip: &TabStrip, tab: &gtk4::Widget) {
    tab.remove_css_class("lifted");
    tab.remove_css_class("drag-out");
    let (strip, tab) = (strip.downgrade(), tab.downgrade());
    glib::timeout_add_local_once(std::time::Duration::from_millis(super::motion::NORMAL_MS as u64), move || {
        if let (Some(strip), Some(_)) = (strip.upgrade(), tab.upgrade()) {
            strip.lift(None);
        }
    });
}

/// Drag a tab along the bar to reorder it: past 5 px it lifts and follows
/// the pointer, the other tabs slide aside, the bar scrolls near its ends,
/// and on release it settles into its new place. Esc, or letting go well
/// above or below the bar, puts it back. Same on Linux and macOS.
fn attach_reorder(app: &AppRc, wid: WorkspaceId, bar: &gtk4::Box, strip: &TabStrip, scroll: &gtk4::ScrolledWindow, members: &[Entry]) {
    // Index range of each tab's group (terminals first, then files).
    let files_from = members.iter().position(|e| e.is_file()).unwrap_or(members.len());
    let group = move |i: usize| {
        if i < files_from {
            (0, files_from.saturating_sub(1))
        } else {
            (files_from, usize::MAX)
        }
    };
    let gesture = gtk4::GestureDrag::new();
    gesture.set_button(gdk::BUTTON_PRIMARY);
    // Sees the press before the tab's own click handlers, and claims it only
    // once it is a drag, so a plain click still selects the tab.
    gesture.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let state: Rc<RefCell<Option<Drag>>> = Rc::default();
    // The strip and scrolled window are children of `bar`, which owns this
    // gesture, so holding them makes no cycle; `bar` comes from the gesture.
    {
        let (strip, scroll, state) = (strip.clone(), scroll.clone(), state.clone());
        gesture.connect_drag_begin(move |g, x, y| {
            *state.borrow_mut() = None;
            let Some(bar) = g.widget() else { return };
            // Not from the close button (or any button), nor the scrollbar.
            let within = |w: &gtk4::Widget, t| w.type_().is_a(t) || w.ancestor(t).is_some();
            if bar
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| within(&w, gtk4::Button::static_type()) || within(&w, gtk4::Scrollbar::static_type()))
            {
                return;
            }
            let (Some(in_strip), Some(in_scroll)) = (
                bar.compute_point(&strip, &graphene::Point::new(x as f32, y as f32)),
                bar.compute_point(&scroll, &graphene::Point::new(x as f32, y as f32)),
            ) else {
                return;
            };
            let slots = strip.layout();
            let px = in_strip.x() as f64;
            let Some(from) = slots.iter().position(|(_, sx, w)| px >= *sx && px < sx + w) else {
                return;
            };
            // A tab still gliding from the last drop: wait for it.
            if slots.iter().any(|(c, _, _)| strip.offset(c) != 0.0) {
                return;
            }
            let (lo, hi) = group(from);
            let hi = hi.min(slots.len().saturating_sub(1));
            *state.borrow_mut() = Some(Drag {
                tab: slots[from].0.clone(),
                from,
                to: from,
                lo,
                hi,
                slots,
                start_x: in_scroll.x() as f64,
                value0: scroll.hadjustment().value(),
                dx: 0.0,
                lifted: false,
                out: false,
                esc: None,
                autoscroll: None,
            });
        });
    }
    {
        let (strip, scroll, state) = (strip.clone(), scroll.clone(), state.clone());
        gesture.connect_drag_update(move |g, dx, dy| {
            let mut st = state.borrow_mut();
            let Some(d) = st.as_mut() else { return };
            d.dx = dx;
            if !d.lifted {
                if dx.hypot(dy) < DRAG_THRESHOLD {
                    return;
                }
                d.lifted = true;
                g.set_state(gtk4::EventSequenceState::Claimed);
                d.tab.add_css_class("lifted");
                strip.lift(Some(&d.tab));
                // Esc puts the tab back. Keys go to the focused terminal, so
                // listen on the window for the length of the drag.
                if let Some(root) = strip.root() {
                    let key = gtk4::EventControllerKey::new();
                    key.set_propagation_phase(gtk4::PropagationPhase::Capture);
                    let (strip, state) = (strip.downgrade(), Rc::downgrade(&state));
                    let gesture = g.downgrade();
                    key.connect_key_pressed(move |_, keyval, _, _| {
                        if keyval != gdk::Key::Escape {
                            return glib::Propagation::Proceed;
                        }
                        let (Some(strip), Some(state)) = (strip.upgrade(), state.upgrade()) else {
                            return glib::Propagation::Proceed;
                        };
                        // Take it first: resetting the gesture ends the drag.
                        let drag = state.borrow_mut().take();
                        if let Some(mut d) = drag {
                            d.put_back(&strip);
                        }
                        if let Some(g) = gesture.upgrade() {
                            g.reset();
                        }
                        glib::Propagation::Stop
                    });
                    let root: gtk4::Widget = root.upcast();
                    root.add_controller(key.clone());
                    d.esc = Some((root, key));
                }
                // Near either end, scroll the bar a little every frame.
                let (adj, weak) = (scroll.hadjustment(), Rc::downgrade(&state));
                d.autoscroll = Some(strip.add_tick_callback(move |strip, _| {
                    let Some(state) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let mut st = state.borrow_mut();
                    let Some(d) = st.as_mut() else {
                        return glib::ControlFlow::Break;
                    };
                    let (px, page) = (d.start_x + d.dx, adj.page_size());
                    let speed = if px < AUTOSCROLL_EDGE {
                        -(AUTOSCROLL_EDGE - px).min(AUTOSCROLL_EDGE) / AUTOSCROLL_EDGE
                    } else if px > page - AUTOSCROLL_EDGE {
                        (px - (page - AUTOSCROLL_EDGE)).min(AUTOSCROLL_EDGE) / AUTOSCROLL_EDGE
                    } else {
                        0.0
                    };
                    let max = (adj.upper() - page).max(0.0);
                    let next = (adj.value() + speed * AUTOSCROLL_MAX).clamp(0.0, max);
                    if next != adj.value() {
                        adj.set_value(next);
                        d.follow(strip, &adj);
                    }
                    glib::ControlFlow::Continue
                }));
            }
            d.out = dy.abs() > super::tokens::TAB_HEIGHT as f64 * 1.5;
            set_class(&d.tab, "drag-out", d.out);
            d.follow(&strip, &scroll.hadjustment());
        });
    }
    {
        let (strip, state) = (strip.clone(), state.clone());
        gesture.connect_cancel(move |_, _| {
            let drag = state.borrow_mut().take();
            if let Some(mut d) = drag.filter(|d| d.lifted) {
                d.put_back(&strip);
            }
        });
    }
    let w = app.weak();
    let members = members.to_vec();
    let strip = strip.clone();
    gesture.connect_drag_end(move |_, _, _| {
        let drag = state.borrow_mut().take();
        let Some(mut d) = drag.filter(|d| d.lifted) else { return };
        if d.out {
            d.put_back(&strip);
            return;
        }
        d.release();
        let (from, to) = (d.from, d.to);
        strip.slide(&d.tab, slot_x(&d.slots, from, to) - d.slots[from].1, true);
        settle(&strip, &d.tab);
        if from == to {
            return;
        }
        let (Some(a), Some(&tab)) = (w.upgrade(), members.get(from)) else {
            return;
        };
        // Commit once it has landed: the move rebuilds the bar, which then
        // starts from exactly these places, so nothing jumps.
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(super::motion::NORMAL_MS as u64),
            move || match tab {
                Entry::Term(tab) => a.report(a.move_tab(tab, to)),
                Entry::File(id) => editor::move_doc(&a, wid, id, to - files_from),
            },
        );
    });
    bar.add_controller(gesture);
}

fn set_class(w: &impl IsA<gtk4::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}

/// Bring every tab bar in line with the model: shown tab, labels, state dots
/// and unread marks.
pub(super) fn sync(app: &AppRc) {
    sync_bars(app);
    super::editor::sync_position(app);
    super::project_files::follow_shown(app);
}

fn sync_bars(app: &AppRc) {
    let i = app.inner.borrow();
    let bars = app.tab_bars.borrow();
    let panels = app.file_panels.borrow();
    for (wid, bar) in bars.iter() {
        let Some(ws) = i.state.workspace(*wid) else { continue };
        let docs = panels.get(wid).map(|p| p.docs.clone());
        let shown_doc = docs.as_ref().and_then(|d| d.shown());
        let shown_entry = shown_doc.as_ref().map_or(Entry::Term(ws.tab().id), |d| Entry::File(d.id));
        bar.show(shown_entry);
        let shown = bar.tabs.iter().position(|(e, _)| *e == shown_entry);
        for (k, (entry, t)) in bar.tabs.iter().enumerate() {
            let active = *entry == shown_entry;
            set_class(&t.widget, "tab-active", active);
            set_class(&t.widget, "tab-before-active", shown == Some(k + 1));
            let id = match *entry {
                Entry::Term(id) => id,
                Entry::File(id) => {
                    let Some(doc) = docs.as_ref().and_then(|d| d.get(id)) else {
                        continue;
                    };
                    sync_file_tab(
                        t,
                        &FileLook {
                            title: doc.title(),
                            tooltip: crate::meta::display_path(&doc.path),
                            preview: doc.is_preview(),
                            dirty: doc.is_dirty(),
                        },
                    );
                    continue;
                }
            };
            let Some(tab) = ws.tabs.iter().find(|x| x.id == id) else {
                continue;
            };
            let unread = tab.layout.panes().iter().any(|p| i.notes.unread_for_pane(*p) > 0);
            set_class(&t.widget, "tab-unread", unread && !active);
            let text = tab_label(&i, tab);
            if t.label.label() != text {
                t.label.set_label(&text);
            }
            let primary = i.panes.get(&primary_pane(&i, tab));
            let icon = match primary.and_then(|p| p.agent_id()) {
                Some(agent) => super::icons::agent(agent),
                None => "utilities-terminal-symbolic",
            };
            if t.icon.icon_name().as_deref() != Some(icon) {
                t.icon.set_icon_name(Some(icon));
            }
            let tip = match primary.and_then(|p| Some((p.agent_id()?, p.agent_summary()?))) {
                Some((agent, s)) => format!("{} · {s}", crate::agents::display_name(agent)),
                None => primary
                    .and_then(|p| p.cwd.as_deref())
                    .map(crate::meta::display_path)
                    .unwrap_or_else(|| text.clone()),
            };
            if t.widget.tooltip_text().as_deref() != Some(tip.as_str()) {
                t.widget.set_tooltip_text(Some(&tip));
            }
            // Most urgent agent of the tab (a split tab can run several).
            let glyph = tab
                .layout
                .panes()
                .iter()
                .filter_map(|id| i.panes.get(id))
                .map(|p| Glyph::of(p.agent_id().is_some(), p.agent_state()))
                .max_by_key(|g| g.rank())
                .unwrap_or(Glyph::None);
            t.glyph.set(glyph);
        }
    }
}

fn sync_file_tab(t: &TabWidgets, look: &FileLook) {
    if t.label.label() != look.title {
        t.label.set_label(&look.title);
    }
    if t.widget.tooltip_text().as_deref() != Some(look.tooltip.as_str()) {
        t.widget.set_tooltip_text(Some(&look.tooltip));
    }
    set_class(&t.widget, "preview", look.preview);
    set_class(&t.widget, "tab-dirty", look.dirty);
}

#[cfg(test)]
mod tests {
    use super::make_room;

    #[test]
    fn tabs_between_the_old_and_new_place_make_room() {
        // Tab 1 dragged to 3: tabs 2 and 3 move left by its width, 0 and 4 stay.
        let moved: Vec<f64> = (0..5).map(|j| make_room(j, 1, 3, 196.0)).collect();
        assert_eq!(moved, vec![0.0, 0.0, -196.0, -196.0, 0.0]);
        // Tab 3 dragged to 1: tabs 1 and 2 move right.
        let moved: Vec<f64> = (0..5).map(|j| make_room(j, 3, 1, 196.0)).collect();
        assert_eq!(moved, vec![0.0, 196.0, 196.0, 0.0, 0.0]);
        // Back where it started: nothing moves.
        assert!((0..5).all(|j| make_room(j, 2, 2, 196.0) == 0.0));
    }
}
