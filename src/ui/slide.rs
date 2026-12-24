//! Motion for a list whose rows come and go: opening a folder uncovers its rows
//! while the rows below glide down, closing it plays the same backwards.
//!
//! `GtkListView` puts rows at their new place at once. [`SlideFrame`] holds the
//! list's scrolled window and, for [`motion::NORMAL_MS`] after a change, draws
//! the list in parts: what is above the change, the rows that come or go, and
//! what is below, moved. Rows that are gone (or pushed out of view) come from
//! an image taken before the change. No row is laid out again and nothing ticks
//! while nothing moves. With animations off (GNOME "Reduce animation", macOS
//! "Reduce motion" via `motion::follow_os`) rows jump.
//!
//! The same on Linux and macOS: only GTK API is used.

use super::motion;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, prelude::*};
use std::cell::{Cell, RefCell};

/// Where the parts of the list are drawn at one moment of a change.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Parts {
    /// Where the rows that come or go start.
    edge: f64,
    /// How much of them shows, and how strongly.
    open: f64,
    opacity: f64,
}

/// `before` and `after` are where the change starts in the old and the new
/// list (they differ when the list had to scroll), `height` is that of the rows.
fn parts(before: f64, after: f64, height: f64, opening: bool, progress: f64) -> Parts {
    let shown = if opening { progress } else { 1.0 - progress };
    Parts {
        edge: before + (after - before) * progress,
        open: height * shown,
        opacity: shown,
    }
}

mod imp {
    use super::*;

    #[derive(Clone, Copy, PartialEq)]
    pub enum Change {
        Open,
        Close,
        /// Several places changed at once: the new list fades in over the old.
        Fade,
    }

    pub struct Motion {
        /// The list before the change, scrolled to `scrolled`.
        pub image: gdk::Paintable,
        pub scrolled: f64,
        pub change: Change,
        /// Top of the changed rows and their height, in list coordinates.
        pub y: f64,
        pub height: f64,
        /// Frame time (µs) of the first frame; 0 before it.
        pub start: i64,
        pub progress: f64,
    }

    #[derive(Default)]
    pub struct SlideFrame {
        pub scroll: RefCell<Option<gtk4::ScrolledWindow>>,
        /// Holds the list as last drawn. One made when it is needed would be
        /// empty: GTK drops a widget's drawing as soon as a new one is due.
        pub live: RefCell<Option<gtk4::WidgetPaintable>>,
        pub motion: RefCell<Option<Motion>>,
        pub tick: RefCell<Option<gtk4::TickCallbackId>>,
        /// Height at the top covered by the pinned folders: not drawn.
        pub inset: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SlideFrame {
        const NAME: &'static str = "OxiSlideFrame";
        type Type = super::SlideFrame;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk4::BinLayout>();
        }
    }

    impl ObjectImpl for SlideFrame {
        fn dispose(&self) {
            if let Some(tick) = self.tick.take() {
                tick.remove();
            }
            if let Some(scroll) = self.scroll.take() {
                scroll.unparent();
            }
        }
    }

    impl WidgetImpl for SlideFrame {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let scroll = self.scroll.borrow();
            let Some(scroll) = scroll.as_ref() else { return };
            let (w, h) = (obj.width() as f64, obj.height() as f64);
            let inset = self.inset.get();
            let clip = |y: f64, height: f64| {
                snapshot.push_clip(&graphene::Rect::new(0.0, y as f32, w as f32, height.max(0.0) as f32));
            };
            clip(inset, h - inset);
            let motion = self.motion.borrow();
            match (motion.as_ref(), scroll.child()) {
                (Some(m), Some(list)) => {
                    // The list alone moves; its scroll bar stays.
                    let part = |y: f64, height: f64, offset: f64, opacity: f64, old: bool| {
                        if height <= 0.0 || y >= h || y + height <= 0.0 || opacity <= 0.0 {
                            return;
                        }
                        clip(y, height);
                        snapshot.push_opacity(opacity);
                        snapshot.save();
                        snapshot.translate(&graphene::Point::new(0.0, offset as f32));
                        if old {
                            m.image
                                .snapshot(snapshot, m.image.intrinsic_width() as f64, m.image.intrinsic_height() as f64);
                        } else {
                            scroll.snapshot_child(&list, snapshot);
                        }
                        snapshot.restore();
                        snapshot.pop();
                        snapshot.pop();
                    };
                    let (before, after) = (m.y - m.scrolled, m.y - scroll.vadjustment().value());
                    if m.change == Change::Fade {
                        part(0.0, h, 0.0, 1.0 - m.progress, true);
                        part(0.0, h, 0.0, m.progress, false);
                    } else {
                        let opening = m.change == Change::Open;
                        // Rows past the bottom need no time to come into view.
                        let height = m.height.min(h - before.min(after)).max(0.0);
                        let at = parts(before, after, height, opening, m.progress);
                        let below = at.edge + at.open;
                        part(0.0, at.edge, at.edge - after, 1.0, false);
                        let own = if opening { after } else { before };
                        part(at.edge, at.open, at.edge - own, at.opacity, !opening);
                        let from = if opening { before } else { after };
                        part(below, h - below, below - from, 1.0, opening);
                    }
                    scroll.snapshot_child(&scroll.vscrollbar(), snapshot);
                }
                _ => obj.snapshot_child(scroll, snapshot),
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct SlideFrame(ObjectSubclass<imp::SlideFrame>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl SlideFrame {
    pub fn new(scroll: &gtk4::ScrolledWindow) -> Self {
        let this: Self = glib::Object::new();
        scroll.set_parent(&this);
        this.imp().scroll.replace(Some(scroll.clone()));
        this.imp().live.replace(Some(gtk4::WidgetPaintable::new(scroll.child().as_ref())));
        this
    }

    /// Do not draw the top `height` pixels: the pinned folders are there.
    pub fn set_inset(&self, height: f64) {
        if self.imp().inset.replace(height) != height {
            self.queue_draw();
        }
    }

    /// Rows of height `row` are about to change at `position`. Call this before
    /// the list hears of it, while it still draws the old rows.
    pub fn rows_changed(&self, position: u32, removed: u32, added: u32, row: f64) {
        use imp::{Change, Motion};
        let imp = self.imp();
        let Some(scroll) = imp.scroll.borrow().clone() else { return };
        let Some(image) = imp.live.borrow().as_ref().map(|l| l.current_image()) else {
            return;
        };
        if !self.is_mapped() || !self.settings().is_gtk_enable_animations() {
            self.stop();
            return;
        }
        // A second change before the first was drawn.
        if let Some(m) = imp.motion.borrow_mut().as_mut().filter(|m| m.start == 0) {
            m.change = Change::Fade;
            return;
        }
        let change = match (removed, added) {
            (0, n) if n > 0 => Change::Open,
            (n, 0) if n > 0 => Change::Close,
            // Rows replaced in place, as while typing a search: no motion.
            _ => {
                self.stop();
                return;
            }
        };
        imp.motion.replace(Some(Motion {
            image,
            scrolled: scroll.vadjustment().value(),
            change,
            y: position as f64 * row,
            height: removed.max(added) as f64 * row,
            start: 0,
            progress: 0.0,
        }));
        self.queue_draw();
        if imp.tick.borrow().is_none() {
            let tick = self.add_tick_callback(|frame, clock| frame.advance(clock.frame_time()));
            imp.tick.replace(Some(tick));
        }
    }

    fn advance(&self, now: i64) -> glib::ControlFlow {
        let imp = self.imp();
        let running = imp.motion.borrow_mut().as_mut().is_some_and(|m| {
            if m.start == 0 {
                m.start = now;
            }
            let t = (now - m.start) as f64 / (motion::NORMAL_MS as f64 * 1000.0);
            m.progress = motion::ease_out_cubic(t.min(1.0));
            t < 1.0
        });
        self.queue_draw();
        if running {
            return glib::ControlFlow::Continue;
        }
        imp.motion.take();
        // Dropping the id does not remove the callback; `Break` does.
        imp.tick.take();
        glib::ControlFlow::Break
    }

    fn stop(&self) {
        let imp = self.imp();
        if imp.motion.take().is_some() {
            self.queue_draw();
        }
        if let Some(tick) = imp.tick.take() {
            tick.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_starts_as_the_old_list_and_ends_as_the_new_one() {
        // Opening: nothing of the new rows at first, all of them at the end.
        let p = |opening, t| parts(48.0, 48.0, 100.0, opening, t);
        assert_eq!((p(true, 0.0).open, p(true, 1.0).open), (0.0, 100.0));
        assert_eq!((p(false, 0.0).open, p(false, 1.0).open), (100.0, 0.0));
        // Closing at the end of the list scrolls it: the edge moves along.
        assert_eq!(parts(10.0, 60.0, 100.0, false, 0.0).edge, 10.0);
        assert_eq!(parts(10.0, 60.0, 100.0, false, 1.0).edge, 60.0);
    }
}
