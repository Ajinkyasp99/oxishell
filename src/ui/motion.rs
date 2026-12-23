//! Shared motion for panels and lists (the "subtle" level).
//!
//! There is one switch: GTK's `gtk-enable-animations`. GTK's own transitions
//! (Stack, Revealer, CSS animations) and libadwaita animations already follow
//! it, so nothing here checks it per widget. GNOME's "Reduce animation" reaches
//! it on Linux; on macOS [`follow_os`] mirrors System Settings' "Reduce motion"
//! into it, because GTK does not read that setting there.
//!
//! Nothing here runs while nothing moves: no timers, no idle frame ticks.

#[cfg(target_os = "macos")]
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Motion tokens (also `--t-fast`, `--t-norm`, `--t-slow` in style.css, see
/// `tokens.rs`). Hover, focus and crossfades.
pub const FAST_MS: u32 = 120;
/// Tabs sliding, toggles, panels and rows opening.
pub const NORMAL_MS: u32 = 180;
/// Meters filling and numbers counting.
pub const SLOW_MS: u32 = 250;
/// [`ease_out_cubic`] as a CSS timing function (`--ease`).
pub const EASE_OUT_CSS: &str = "cubic-bezier(0.33, 1, 0.68, 1)";

/// Crossfades between views (workspace, tab, panel content).
pub const FADE_MS: u32 = FAST_MS;
/// Panels and rows sliding in or out.
pub const SLIDE_MS: u32 = NORMAL_MS;

// The "subtle" motion level: nothing slower than this.
const _: () = assert!(FADE_MS <= 150 && SLIDE_MS <= 200 && SLOW_MS <= 250);

/// Fast start, gentle stop. `t` is clamped to 0..=1.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Switch views with a short crossfade.
pub fn crossfade(stack: &gtk4::Stack) {
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(FADE_MS);
}

/// A revealer that fades (`Crossfade`, [`FADE_MS`]) or slides (other kinds,
/// [`SLIDE_MS`]) its child in and out.
pub fn reveal(revealer: &gtk4::Revealer, kind: gtk4::RevealerTransitionType) {
    revealer.set_transition_type(kind);
    revealer.set_transition_duration(match kind {
        gtk4::RevealerTransitionType::Crossfade => FADE_MS,
        _ => SLIDE_MS,
    });
}

/// Fade and lift a newly added item into place (`.oxi-enter`, [`NORMAL_MS`]), once.
/// Does nothing while `parent` is unmapped (startup, a hidden workspace), so
/// only additions the user sees animate. The class is dropped afterwards, so a
/// later reparent (reorder) does not replay it.
pub fn enter(widget: &impl IsA<gtk4::Widget>, parent: &impl IsA<gtk4::Widget>) {
    if parent.is_mapped() {
        once(widget, "oxi-enter", NORMAL_MS as u64);
    }
}

/// Run the CSS animation that `class` starts on `widget` once: add the class,
/// then drop it after `ms` (the animation's length in style.css), so it can
/// run again later. Skipped while animations are off.
pub fn once(widget: &impl IsA<gtk4::Widget>, class: &'static str, ms: u64) {
    let widget = widget.as_ref();
    if !widget.settings().is_gtk_enable_animations() {
        return;
    }
    // Restart an animation that is still running.
    widget.remove_css_class(class);
    widget.add_css_class(class);
    let weak = widget.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(ms + 50), move || {
        if let Some(w) = weak.upgrade() {
            w.remove_css_class(class);
        }
    });
}

#[cfg(target_os = "macos")]
thread_local! {
    /// Whether oxishell itself turned animations off for macOS "Reduce motion".
    static WE_DISABLED: Cell<bool> = const { Cell::new(false) };
}

/// Mirror the OS "reduce motion" request into `gtk-enable-animations`. Call at
/// startup and whenever the window becomes active. Linux: does nothing (GTK
/// already follows GNOME). macOS: reads the setting off the GTK thread.
pub fn follow_os() {
    #[cfg(target_os = "macos")]
    glib::spawn_future_local(async {
        let reduce = gio::spawn_blocking(crate::platform::reduce_motion).await.unwrap_or(false);
        let Some(settings) = gtk4::Settings::default() else { return };
        apply_os(&settings, reduce);
    });
}

/// Turn animations off while the OS asks to reduce motion, and back on only if
/// we were the ones who turned them off.
#[cfg(target_os = "macos")]
fn apply_os(settings: &gtk4::Settings, reduce: bool) {
    WE_DISABLED.with(|we| {
        if reduce && settings.is_gtk_enable_animations() {
            settings.set_gtk_enable_animations(false);
            we.set(true);
        } else if !reduce && we.replace(false) {
            settings.set_gtk_enable_animations(true);
        }
    });
}

/// Unparent a popover that was made for one use, once it has closed.
///
/// On the next idle, so the chosen item's action still finds its window. Until
/// then the window can take the closed popover for the widget under the pointer
/// (GTK asks its hidden surface for a motion event after a relayout). Left like
/// that, the popover swallows the next click, and unparenting it crashes GTK
/// 4.14 at the next layout (`gdk_surface_request_motion` on NULL). Making it
/// insensitive has the window look up the widget under the pointer again, but
/// only below a sensitive parent, and the parent may be a button that the choice
/// just disabled: so do it as a child of the window. All in one go, so there is
/// no moment for the popover to be picked once more.
///
/// If the parent is destroyed first, let go of it then, so the popover never
/// points at a freed parent.
pub fn unparent_closed_popover(popover: &impl IsA<gtk4::Popover>) {
    let popover = popover.as_ref().clone();
    let Some(parent) = popover.parent() else { return };
    let weak = popover.downgrade();
    let on_destroy = parent.connect_destroy(move |_| {
        if let Some(p) = weak.upgrade().filter(|p| p.parent().is_some()) {
            p.unparent();
        }
    });
    let parent = parent.downgrade();
    glib::idle_add_local_once(move || {
        let Some(parent) = parent.upgrade() else { return };
        parent.disconnect(on_destroy);
        if popover.parent().as_ref() == Some(&parent) {
            let root = popover.root();
            popover.unparent();
            if let Some(root) = root {
                popover.set_parent(&root);
                popover.set_sensitive(false);
                popover.unparent();
            }
        }
    });
}

/// Two toggle buttons over a track whose thumb slides to the active one
/// (0 = first button, 1 = second) instead of jumping. The buttons should be
/// `flat` toggle buttons in one group, in a homogeneous box. CSS: `.oxi-seg`.
pub fn segmented(buttons: &gtk4::Box, first: &gtk4::ToggleButton) -> gtk4::Overlay {
    let pos = Rc::new(Cell::new(if first.is_active() { 0.0 } else { 1.0 }));
    let thumb = gtk4::DrawingArea::new();
    thumb.add_css_class("oxi-seg-thumb");
    let p = pos.clone();
    thumb.set_draw_func(move |area, cr, w, h| {
        let half = w as f64 / 2.0;
        let c = area.color();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
        super::themes::rounded(cr, p.get() * half, 0.0, half, h as f64, 4.0);
        let _ = cr.fill();
    });
    let anim: Rc<RefCell<Option<adw::TimedAnimation>>> = Rc::default();
    let area = thumb.clone();
    first.connect_toggled(move |b| {
        if let Some(a) = anim.borrow_mut().take() {
            a.pause();
        }
        let to = if b.is_active() { 0.0 } else { 1.0 };
        if !area.is_mapped() {
            pos.set(to);
            area.queue_draw();
            return;
        }
        let (p, redraw) = (pos.clone(), area.clone());
        let target = adw::CallbackAnimationTarget::new(move |v| {
            p.set(v);
            redraw.queue_draw();
        });
        let a = adw::TimedAnimation::new(&area, pos.get(), to, NORMAL_MS, target);
        a.set_easing(adw::Easing::EaseOutCubic);
        a.play();
        anim.replace(Some(a));
    });
    let seg = gtk4::Overlay::new();
    seg.add_css_class("oxi-seg");
    seg.set_child(Some(&thumb));
    seg.add_overlay(buttons);
    seg.set_measure_overlay(buttons, true);
    seg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_is_clamped_monotonic_and_front_loaded() {
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5, "most of the distance is covered early");
        let mut last = 0.0;
        for i in 1..=20 {
            let v = ease_out_cubic(i as f64 / 20.0);
            assert!(v > last);
            last = v;
        }
    }
}
