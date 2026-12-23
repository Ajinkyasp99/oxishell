//! A row of tabs that can slide without relayout.
//!
//! Children are laid out left to right at their natural width. Each child also
//! has an x offset, applied as a transform when it is allocated, so a tab can
//! follow the pointer or glide to a new slot while its neighbours keep their
//! layout. Offsets animate on the frame clock with [`motion::ease_out_cubic`]
//! over [`motion::NORMAL_MS`]; with GTK animations off (GNOME "Reduce
//! animation", macOS "Reduce motion" via `motion::follow_os`) they jump.
//! Nothing ticks while nothing moves.
//!
//! The same on Linux and macOS: only GTK API is used.

use super::motion;
use gtk4::subclass::prelude::*;
use gtk4::{glib, graphene, gsk, prelude::*};

mod imp {
    use super::*;
    use std::cell::RefCell;

    pub struct Slot {
        pub widget: gtk4::Widget,
        pub offset: f64,
        pub from: f64,
        pub to: f64,
        /// Frame time (µs) the current slide started.
        pub start: i64,
    }

    /// A closed tab's last image, fading out where it was.
    pub struct Ghost {
        pub image: gtk4::gdk::Paintable,
        pub x: f64,
        pub width: f64,
        pub height: f64,
        /// Frame time (µs) the fade started; 0 until the first frame.
        pub start: i64,
        pub progress: f64,
    }

    #[derive(Default)]
    pub struct TabStrip {
        pub slots: RefCell<Vec<Slot>>,
        pub ghosts: RefCell<Vec<Ghost>>,
        pub tick: RefCell<Option<gtk4::TickCallbackId>>,
        /// Drawn last, so a dragged tab passes over its neighbours.
        pub lifted: RefCell<Option<gtk4::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TabStrip {
        const NAME: &'static str = "OxiTabStrip";
        type Type = super::TabStrip;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("tabstrip");
        }
    }

    impl ObjectImpl for TabStrip {
        fn dispose(&self) {
            if let Some(id) = self.tick.borrow_mut().take() {
                id.remove();
            }
            self.lifted.borrow_mut().take();
            self.slots.borrow_mut().clear();
            self.ghosts.borrow_mut().clear();
            while let Some(c) = self.obj().first_child() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for TabStrip {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (mut min, mut nat) = (0, 0);
            for w in self.obj().children() {
                let (m, n, _, _) = w.measure(orientation, -1);
                if orientation == gtk4::Orientation::Horizontal {
                    // Tabs are always laid out at their natural width, so the
                    // strip needs all of it. With less, a viewport (which gives
                    // its child the minimum) would cut the last tabs off.
                    min += n;
                    nat += n;
                } else {
                    min = min.max(m);
                    nat = nat.max(n);
                }
            }
            (min, nat, -1, -1)
        }

        fn size_allocate(&self, _width: i32, height: i32, _baseline: i32) {
            let slots = self.slots.borrow();
            let mut x = 0;
            for w in self.obj().children() {
                let (_, width, _, _) = w.measure(gtk4::Orientation::Horizontal, -1);
                let offset = slots.iter().find(|s| s.widget == w).map_or(0.0, |s| s.offset);
                let t = gsk::Transform::new().translate(&graphene::Point::new(x as f32 + offset as f32, 0.0));
                w.allocate(width, height, -1, Some(t));
                x += width;
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let lifted = self.lifted.borrow().clone();
            // Closed tabs fade and sink a little under the ones that stay.
            for g in self.ghosts.borrow().iter() {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(g.x as f32, (4.0 * g.progress) as f32));
                snapshot.push_opacity(1.0 - g.progress);
                g.image.snapshot(snapshot, g.width, g.height);
                snapshot.pop();
                snapshot.restore();
            }
            for w in obj.children() {
                if Some(&w) != lifted.as_ref() {
                    obj.snapshot_child(&w, snapshot);
                }
            }
            if let Some(l) = lifted.filter(|l| l.parent().as_ref() == Some(obj.upcast_ref())) {
                obj.snapshot_child(&l, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct TabStrip(ObjectSubclass<imp::TabStrip>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for TabStrip {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TabStrip {
    /// Add `w` after the last child.
    pub fn append(&self, w: &impl IsA<gtk4::Widget>) {
        let w = w.as_ref();
        w.set_parent(self);
        self.imp().slots.borrow_mut().push(imp::Slot {
            widget: w.clone(),
            offset: 0.0,
            from: 0.0,
            to: 0.0,
            start: 0,
        });
        self.queue_resize();
    }

    /// Children in layout order.
    pub fn children(&self) -> Vec<gtk4::Widget> {
        let mut out = Vec::new();
        let mut c = self.first_child();
        while let Some(w) = c {
            c = w.next_sibling();
            out.push(w);
        }
        out
    }

    /// Where each child sits without its offset: `(child, x, width)`.
    pub fn layout(&self) -> Vec<(gtk4::Widget, f64, f64)> {
        let mut x = 0.0;
        self.children()
            .into_iter()
            .map(|w| {
                let width = w.measure(gtk4::Orientation::Horizontal, -1).1 as f64;
                let item = (w, x, width);
                x += width;
                item
            })
            .collect()
    }

    /// The current (possibly mid-slide) offset of `w`.
    pub fn offset(&self, w: &gtk4::Widget) -> f64 {
        self.imp().slots.borrow().iter().find(|s| &s.widget == w).map_or(0.0, |s| s.offset)
    }

    /// The offset `w` is moving to.
    pub fn target(&self, w: &gtk4::Widget) -> f64 {
        self.imp().slots.borrow().iter().find(|s| &s.widget == w).map_or(0.0, |s| s.to)
    }

    /// Move `w` to offset `to`: at once, or gliding there from where it is.
    pub fn slide(&self, w: &gtk4::Widget, to: f64, animate: bool) {
        let animate = animate && self.settings().is_gtk_enable_animations() && self.frame_clock().is_some();
        let now = self.frame_clock().map_or_else(glib::monotonic_time, |c| c.frame_time());
        {
            let mut slots = self.imp().slots.borrow_mut();
            let Some(s) = slots.iter_mut().find(|s| &s.widget == w) else {
                return;
            };
            if !animate {
                s.offset = to;
                s.from = to;
                s.to = to;
            } else if s.to != to {
                s.from = s.offset;
                s.to = to;
                s.start = now;
            }
        }
        if animate {
            self.ensure_tick();
        }
        self.queue_allocate();
    }

    /// Fade out `image` (a closed tab) at `x` over [`motion::FAST_MS`].
    /// Drawn only, never a widget, so nothing waits for it. Skipped with
    /// animations off.
    pub fn fade_out(&self, image: &gtk4::gdk::Paintable, x: f64, width: f64, height: f64) {
        if !self.settings().is_gtk_enable_animations() || self.frame_clock().is_none() {
            return;
        }
        self.imp().ghosts.borrow_mut().push(imp::Ghost {
            image: image.clone(),
            x,
            width,
            height,
            start: 0,
            progress: 0.0,
        });
        self.ensure_tick();
        self.queue_draw();
    }

    /// Draw `w` above the others (a dragged tab), or nothing special.
    pub fn lift(&self, w: Option<&gtk4::Widget>) {
        *self.imp().lifted.borrow_mut() = w.cloned();
        self.queue_draw();
    }

    fn ensure_tick(&self) {
        if self.imp().tick.borrow().is_some() {
            return;
        }
        let id = self.add_tick_callback(|strip, clock| {
            let now = clock.frame_time();
            let duration = motion::NORMAL_MS as f64 * 1000.0;
            let mut busy = false;
            for s in strip.imp().slots.borrow_mut().iter_mut() {
                if s.offset == s.to {
                    continue;
                }
                let t = (now - s.start) as f64 / duration;
                if t >= 1.0 {
                    s.offset = s.to;
                } else {
                    s.offset = s.from + (s.to - s.from) * motion::ease_out_cubic(t);
                    busy = true;
                }
            }
            let fade = motion::FAST_MS as f64 * 1000.0;
            let mut ghosts = strip.imp().ghosts.borrow_mut();
            for g in ghosts.iter_mut() {
                if g.start == 0 {
                    g.start = now;
                }
                g.progress = ((now - g.start) as f64 / fade).clamp(0.0, 1.0);
            }
            ghosts.retain(|g| g.progress < 1.0);
            busy |= !ghosts.is_empty();
            drop(ghosts);
            strip.queue_allocate();
            strip.queue_draw();
            if busy {
                glib::ControlFlow::Continue
            } else {
                strip.imp().tick.borrow_mut().take();
                glib::ControlFlow::Break
            }
        });
        *self.imp().tick.borrow_mut() = Some(id);
    }
}
