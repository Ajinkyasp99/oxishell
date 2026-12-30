//! Real pointer input against the GTK widgets. Run under Xvfb with xdotool.
// Linux only: needs X11/Xvfb, xdotool and /proc.
#![cfg(target_os = "linux")]
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use oxishell::ui::{App, AppRc};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vte4::prelude::*;

#[link(name = "gtk-4")]
unsafe extern "C" {
    fn gdk_x11_surface_get_xid(surface: *mut gtk4::gdk::ffi::GdkSurface) -> libc::c_ulong;
}

struct Harness {
    app: AppRc,
    root: PathBuf,
    window: String,
}

fn pump(ms: u64) {
    let context = glib::MainContext::default();
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn xdo(args: &[&str]) -> String {
    let output = Command::new("xdotool").args(args).output().unwrap();
    assert!(output.status.success(), "xdotool {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn have_input() -> bool {
    // GLib reads this once: files the tests delete go to a trash of their own.
    if std::env::var_os("XDG_DATA_HOME").is_none() {
        let data = std::env::temp_dir().join(format!("oxishell-pointer-data-{}", std::process::id()));
        std::env::set_var("XDG_DATA_HOME", data);
    }
    let available = std::env::var_os("DISPLAY").is_some() && Command::new("xdotool").arg("version").output().is_ok();
    if !available {
        eprintln!("SKIPPED: pointer tests require X11 and xdotool; run under xvfb-run");
    }
    available
}

impl Harness {
    fn new(name: &str) -> Self {
        Self::with_history(name, &[])
    }

    /// Like `new`, with `history` (oldest first) as the shell's ~/.bash_history.
    fn with_history(name: &str, history: &[&str]) -> Self {
        // As the app does at startup: without it VTE 0.76 crashes ~30 s after
        // a terminal closes, i.e. in whichever test runs next.
        oxishell::ui::vte_fix::install();
        let root = std::env::temp_dir().join(format!("oxishell-pointer-{}-{name}", std::process::id()));
        for dir in ["home", "config/oxishell", "state", "run"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        if !history.is_empty() {
            std::fs::write(root.join("home/.bash_history"), history.join("\n") + "\n").unwrap();
        }
        for (key, dir) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_RUNTIME_DIR", "run"),
        ] {
            std::env::set_var(key, root.join(dir));
        }
        std::env::remove_var("OXISHELL_SOCKET");
        std::env::set_var("GSETTINGS_BACKEND", "memory");
        std::fs::write(
            root.join("config/oxishell/config.toml"),
            "[terminal]\nshell = '/bin/bash'\nsuggestions = false\n[session]\nrestore = false\n[notifications]\ndesktop = false\n",
        )
        .unwrap();
        let application = libadwaita::Application::builder()
            .application_id(format!("dev.oxishell.PointerTest.{name}"))
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gio::Cancellable::NONE).unwrap();
        let app = App::build(&application);
        pump(500);
        let surface = app.window.surface().expect("test window has a surface");
        let x11_type = glib::Type::from_name("GdkX11Surface").expect("X11 surface type is registered");
        assert!(surface.type_().is_a(x11_type), "pointer tests require an X11 surface");
        // SAFETY: the surface belongs to the live test window and was checked
        // above to be a GdkX11Surface.
        let window = unsafe { gdk_x11_surface_get_xid(surface.as_ptr()) }.to_string();
        xdo(&["windowfocus", "--sync", &window]);
        Self { app, root, window }
    }

    fn point(&self, widget: &impl IsA<gtk4::Widget>) {
        let p = widget
            .as_ref()
            .compute_point(&self.app.window, &gtk4::graphene::Point::new(20.0, 15.0))
            .unwrap();
        xdo(&[
            "mousemove",
            "--window",
            &self.window,
            &(p.x() as i32).to_string(),
            &(p.y() as i32).to_string(),
        ]);
        pump(30);
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.app.window.close();
        pump(100);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Drag `row` onto `target` with the real pointer and drop it there.
///
/// GTK ignores motion in the first 100 ms after a press and accepts a drop only
/// on a motion after the one that entered the target, so fixed waits fail on a
/// slow machine. Like a hand, keep moving a little until each step has happened.
/// `before_drop` runs while the row is held over the target.
#[track_caller]
fn drag_row(h: &Harness, row: &gtk4::ListBoxRow, target: &gtk4::ListBoxRow, before_drop: impl Fn()) {
    let source = row
        .observe_controllers()
        .iter::<glib::Object>()
        .find_map(|c| c.unwrap().downcast::<gtk4::DragSource>().ok())
        .expect("the row can be dragged");
    let move_until = |done: &dyn Fn() -> bool| {
        let until = Instant::now() + Duration::from_secs(5);
        let mut dx = 2;
        while !done() && Instant::now() < until {
            xdo(&["mousemove_relative", "--", &dx.to_string(), "0"]);
            dx = -dx;
            pump(40);
        }
        done()
    };
    h.point(row);
    xdo(&["mousedown", "1"]);
    pump(30);
    xdo(&["mousemove_relative", "--", "12", "0"]);
    assert!(move_until(&|| source.drag().is_some()), "the drag never started");
    h.point(target);
    let accepted = || source.drag().is_some_and(|d| d.selected_action() == gtk4::gdk::DragAction::MOVE);
    assert!(move_until(&accepted), "the target row never accepted the drag");
    before_drop();
    pump(50);
    xdo(&["mouseup", "1"]);
    assert!(wait_until(&|| source.drag().is_none(), 5), "the drag never ended");
    pump(100);
}

#[test]
fn workspace_switches_on_each_single_click_during_refresh() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("workspace");
        let first = h.app.inner.borrow().state.active.unwrap();
        // All in the first workspace's folder, so one project group holds them
        // and the sidebar lists them in their own order.
        let here = std::env::current_dir().unwrap();
        let (second, _) = h.app.new_workspace(Some("Second"), Some(here.clone())).unwrap();
        pump(300);
        for (index, expected) in [(0, first), (1, second), (0, first), (1, second)] {
            let row = h.app.sidebar_list.row_at_index(index).unwrap();
            h.point(&row);
            xdo(&["mousedown", "1"]);
            pump(30);
            // Metadata/notification updates can arrive between press and release.
            h.app.refresh();
            assert_eq!(h.app.sidebar_list.row_at_index(index).as_ref(), Some(&row));
            pump(30);
            xdo(&["mouseup", "1"]);
            pump(100);
            assert_eq!(
                h.app.inner.borrow().state.active,
                Some(expected),
                "one click must switch workspace {expected}"
            );
            assert_eq!(h.app.stack.visible_child_name().as_deref(), Some(expected.to_string().as_str()));
        }

        // Holding and dragging a workspace must work through live refreshes.
        let (third, _) = h.app.new_workspace(Some("Third"), Some(here)).unwrap();
        pump(300);
        let row = h.app.sidebar_list.row_at_index(2).unwrap();
        let target = h.app.sidebar_list.row_at_index(0).unwrap();
        drag_row(&h, &row, &target, || h.app.refresh());
        let order = || h.app.inner.borrow().state.workspaces.iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!(
            order(),
            vec![third, first, second],
            "dragging last workspace above first must reorder it"
        );
        h.app.refresh();
        assert_eq!(order(), vec![third, first, second], "refresh must preserve the dragged order");
        for (index, expected) in [third, first, second].into_iter().enumerate() {
            assert_eq!(
                h.app.sidebar_list.row_at_index(index as i32).unwrap().widget_name(),
                expected.to_string()
            );
        }
        h.app.inner.borrow_mut().config.session.restore = true;
        h.app.save_session(false);
        let saved = oxishell::session::Snapshot::load(&h.root.join("state/oxishell/session.json"))
            .unwrap()
            .unwrap();
        assert_eq!(saved.state.workspaces.iter().map(|w| w.id).collect::<Vec<_>>(), order());
    });
}

#[test]
fn quick_clicks_across_rows_are_not_a_double_click_but_a_real_one_renames() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use libadwaita::prelude::*;
        let h = Harness::new("dblclick");
        let first = h.app.inner.borrow().state.active.unwrap();
        let (second, _) = h.app.new_workspace(Some("Second"), Some(h.root.join("home"))).unwrap();
        pump(300);
        // Widen the double-click window so A, B, A, B clicks always land inside it.
        let settings = gtk4::Settings::default().unwrap();
        let saved = settings.gtk_double_click_time();
        settings.set_gtk_double_click_time(1500);
        for (index, expected) in [(0, first), (1, second), (0, first), (1, second)] {
            let row = h.app.sidebar_list.row_at_index(index).unwrap();
            h.point(&row);
            xdo(&["click", "1"]);
            pump(100);
            assert!(
                h.app.window.visible_dialog().is_none(),
                "clicking another row in between must reset the double-click count"
            );
            assert_eq!(
                h.app.inner.borrow().state.active,
                Some(expected),
                "one click must switch workspace {expected}"
            );
        }

        // A genuine double click on one row still opens the rename dialog.
        pump(1600);
        let row = h.app.sidebar_list.row_at_index(0).unwrap();
        h.point(&row);
        xdo(&["click", "--repeat", "2", "--delay", "60", "1"]);
        pump(200);
        let dialog = h.app.window.visible_dialog().expect("double click must open rename");
        // While a dialog is still visible, closing the window (Harness::drop)
        // only closes the dialog and leaves this window and its terminals alive
        // under the next test.
        close_dialog(&h, &dialog);
        settings.set_gtk_double_click_time(saved);
    });
}

#[test]
fn scrollback_uses_pixels_and_preserves_terminal_app_wheel_input() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scroll");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        let output: String = (0..500).map(|i| format!("SCROLL-{i}\r\n")).collect();
        term.feed(output.as_bytes());
        pump(200);
        h.point(&term);
        let adjustment = term.vadjustment().unwrap();
        let bottom = adjustment.upper() - adjustment.page_size();
        adjustment.set_value(bottom);
        pump(50);
        let animated = Rc::new(Cell::new(false));
        let intermediate = animated.clone();
        let expected = adjustment.page_size().powf(2.0 / 3.0);
        let scroll = adjustment.connect_value_changed(move |adj| {
            let moved = bottom - adj.value();
            if moved > 1.0 && moved < expected - 1.0 {
                intermediate.set(true);
            }
        });
        xdo(&["click", "4"]);
        pump(220);
        adjustment.disconnect(scroll);
        let distance = bottom - adjustment.value();
        assert!(animated.get(), "a wheel step should move the viewport over multiple frames");
        assert!(
            (distance - expected).abs() < 1.0,
            "wheel moved {distance}, expected GTK pixel step {expected}"
        );
        assert!((adjustment.page_size() / term.row_count() as f64 - term.char_height() as f64).abs() < 1.0);
        xdo(&["click", "5"]);
        pump(220);
        assert!((adjustment.value() - bottom).abs() < 1.0, "reverse scroll must return to bottom");

        xdo(&["click", "--repeat", "3", "--delay", "0", "4"]);
        pump(220);
        assert!(
            (adjustment.value() - (bottom - 3.0 * expected)).abs() < 1.0,
            "quick wheel steps must accumulate"
        );
        let pinned = adjustment.value();
        term.feed(b"MORE-OUTPUT\r\n");
        pump(120);
        assert!(
            (adjustment.value() - pinned).abs() < 1.0,
            "output must preserve the reader's position"
        );
        xdo(&["key", "a"]);
        pump(100);
        let bottom = adjustment.upper() - adjustment.page_size();
        assert!((adjustment.value() - bottom).abs() < 1.0, "typing must return to the live prompt");

        let settings = term.settings();
        let wheel_updates = Rc::new(Cell::new(0));
        let updates = wheel_updates.clone();
        let scroll = adjustment.connect_value_changed(move |_| updates.set(updates.get() + 1));
        let animations = settings.is_gtk_enable_animations();
        settings.set_gtk_enable_animations(false);
        xdo(&["click", "4"]);
        pump(150);
        settings.set_gtk_enable_animations(animations);
        adjustment.disconnect(scroll);
        assert_eq!(wheel_updates.get(), 1, "reduced motion should scroll in one adjustment");
        assert!((adjustment.value() - (bottom - expected)).abs() < 1.0);

        // Sub-line movement must survive the shared adjustment.
        adjustment.set_value(bottom - 0.5 * term.char_height() as f64);
        pump(50);
        assert!((adjustment.value() - (bottom - 0.5 * term.char_height() as f64)).abs() < 0.1);
        adjustment.set_value(bottom);
        let committed = Rc::new(RefCell::new(String::new()));
        let input = committed.clone();
        term.connect_commit(move |_, text, _| input.borrow_mut().push_str(text));
        term.feed(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        pump(100);
        xdo(&["click", "4"]);
        pump(100);
        assert!(
            committed.borrow().contains("\x1b[<64;"),
            "mouse-aware app must receive wheel up: {committed:?}"
        );
        term.feed(b"\x1b[?1000l");
        pump(50);
        committed.borrow_mut().clear();
        xdo(&["click", "5"]);
        pump(100);
        assert!(
            committed.borrow().contains("\x1b[B"),
            "alternate screen must retain arrow-key fallback: {committed:?}"
        );
        term.feed(b"\x1b[?1049l");
    });
}

#[test]
fn wheel_can_leave_the_live_view_while_output_is_streaming() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scroll-stream");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        term.feed("Startup output\r\n".repeat(500).as_bytes());
        pump(150);
        h.point(&term);
        let adj = term.vadjustment().unwrap();
        let step = adj.page_size().powf(2.0 / 3.0);
        let output = term.clone();
        let producer = glib::timeout_add_local(Duration::from_millis(3), move || {
            output.feed(b"Streaming output\r\n");
            glib::ControlFlow::Continue
        });
        let mut distances = Vec::new();
        for _ in 0..3 {
            adj.set_value(adj.upper() - adj.page_size());
            pump(50);
            xdo(&["click", "--delay", "0", "4"]);
            pump(220);
            distances.push(adj.upper() - adj.page_size() - adj.value());
        }
        producer.remove();
        assert!(
            distances.iter().all(|distance| *distance >= step - 1.0),
            "each wheel step must leave the live view even during output: {distances:?}"
        );
    });
}

#[test]
fn terminal_suggestions_batch_signals_and_refresh_when_revealed() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::with_history("suggest-batch", &["echo suggestions-work"]);
        let pane = h.app.focused_pane().unwrap();
        let (term, ghost, tab) = {
            let mut i = h.app.inner.borrow_mut();
            i.config.terminal.suggestions = true;
            let p = &i.panes[&pane];
            (
                p.term.clone(),
                p.suggest.ghost.clone(),
                i.state.active_workspace().unwrap().tab().id,
            )
        };
        xdo(&["type", "echo sugg"]);
        pump(250);
        assert!(ghost.is_visible(), "typing must show the history suggestion");
        assert_eq!(ghost.label(), "estions-work");

        let updates = Rc::new(Cell::new(0));
        let seen = updates.clone();
        ghost.connect_attributes_notify(move |_| seen.set(seen.get() + 1));
        for _ in 0..8 {
            term.emit_by_name::<()>("contents-changed", &[]);
            term.emit_by_name::<()>("cursor-moved", &[]);
        }
        pump(80);
        assert_eq!(updates.get(), 1, "one terminal signal burst must render one suggestion");

        h.app.new_tab(None, None).unwrap();
        pump(200);
        assert!(!term.is_mapped());
        updates.set(0);
        term.emit_by_name::<()>("contents-changed", &[]);
        pump(80);
        assert_eq!(updates.get(), 0, "hidden terminal output must skip suggestion rendering");
        h.app.select_tab(tab).unwrap();
        pump(150);
        assert!(ghost.is_visible());
        assert!(updates.get() > 0, "revealing the tab must refresh its suggestion");
        xdo(&["key", "Right"]);
        pump(100);
        let i = h.app.inner.borrow();
        assert_eq!(i.panes[&pane].suggest.tracker.borrow().line, "echo suggestions-work");
    });
}

/// VTE 0.76 does not invalidate its visible-row cache ("ringview") when the
/// view moves through the GtkAdjustment (scrollbar, wheel, kinetic scroll),
/// and check_hyperlink_at/check_match_at only rebuild a cache marked invalid.
/// Hit-testing (our link hover runs before VTE's own motion handler) between
/// such a scroll and the next redraw read outside the cache and crashed.
#[test]
fn link_hit_testing_right_after_an_adjustment_scroll_is_safe() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("hittest");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        let output: String = (0..600).map(|i| format!("LINE-{i} https://example.com/{i}\r\n")).collect();
        term.feed(output.as_bytes());
        // Let VTE draw: its row cache now covers the bottom of the scrollback.
        pump(300);
        let adjustment = term.vadjustment().unwrap();
        let height = term.height() as f64;
        for pages in [3.0, 1.5, 6.0, 0.25] {
            // Scroll up as the scrollbar or wheel would, then hit-test before
            // any redraw, at the top, middle and bottom of the view.
            adjustment.set_value((adjustment.value() - pages * adjustment.page_size()).max(adjustment.lower()));
            for y in [2.0, height / 2.0, height - 3.0] {
                let _ = term.check_hyperlink_at(12.0, y);
                let _ = term.check_match_at(12.0, y);
            }
        }
        // The cache is correct again: the link under the pointer is found.
        let (link, _) = term.check_match_at(12.0 + 12.0 * term.char_width() as f64, 2.0);
        assert!(
            link.as_deref().is_some_and(|l| l.starts_with("https://example.com/")),
            "link under the pointer after scrolling: {link:?}"
        );
    });
}

#[test]
fn mouse_wheel_scales_real_reports_to_a_mouse_reporting_pty_app() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("appwheel");
        let ready = h.root.join("ready");
        let captured = h.root.join("mouse-input");
        let script = h.root.join("mouse-app.py");
        std::fs::write(
            &script,
            r#"import os, pathlib, sys, tty
tty.setraw(0)
log = open(sys.argv[1], 'wb', buffering=0)
os.write(1, b'\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[2J\x1b[HMouse-reporting app')
pathlib.Path(sys.argv[2]).touch()
while True:
    log.write(os.read(0, 4096))
"#,
        )
        .unwrap();
        let term = {
            let i = h.app.inner.borrow();
            let pane = i.panes.values().next().unwrap();
            pane.send_input(format!("python3 {} {} {}\r", script.display(), captured.display(), ready.display()).as_bytes());
            pane.term.clone()
        };
        let start = Instant::now();
        while !ready.exists() {
            assert!(start.elapsed() < Duration::from_secs(5), "PTY mouse app did not start");
            pump(20);
        }
        pump(50);
        h.point(&term);
        xdo(&["click", "4"]);
        pump(100);
        let input = std::fs::read_to_string(&captured).unwrap();
        assert_eq!(
            input.matches("\x1b[<64;").count(),
            3,
            "one mouse notch should deliver three reports, received {input:?}"
        );
        let reports: Vec<_> = input.split_inclusive('M').collect();
        assert!(
            reports.iter().all(|report| *report == reports[0]),
            "coordinates and encoding must be preserved"
        );
        xdo(&["click", "5"]);
        xdo(&["click", "--repeat", "5", "--delay", "8", "4"]);
        pump(100);
        let input = std::fs::read_to_string(&captured).unwrap();
        assert_eq!(
            input.matches("\x1b[<64;").count(),
            18,
            "a burst must deliver a bounded number of reports"
        );
        assert_eq!(input.matches("\x1b[<65;").count(), 3, "downward scrolling must use the same speed");

        // IPC/synthetic input that looks like a wheel packet must stay literal.
        let before = input.len();
        let literal = "\x1b[<64;7;8M";
        term.feed_child(literal.as_bytes());
        xdo(&["key", "a"]);
        pump(100);
        let input = std::fs::read_to_string(&captured).unwrap();
        assert_eq!(&input[before..], format!("{literal}a"));

        let before = input.len();
        let scale = term.font_scale();
        xdo(&["keydown", "ctrl", "click", "4", "keyup", "ctrl"]);
        pump(100);
        assert!(term.font_scale() > scale, "Ctrl-wheel must still zoom");
        assert_eq!(
            std::fs::read_to_string(&captured).unwrap().len(),
            before,
            "Ctrl-wheel must not scroll the app"
        );
    });
}

fn find_by_class(root: &gtk4::Widget, class: &str) -> Option<gtk4::Widget> {
    if root.has_css_class(class) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_by_class(&c, class) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[test]
fn dragging_a_pane_handle_onto_another_pane_swaps_them() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("pane-swap");
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = h.app.focused_pane().unwrap();
        let second = h.app.split(Some(first), oxishell::model::Orient::Horizontal, None).unwrap();
        pump(400);
        let layout = || h.app.inner.borrow().state.workspace(wid).unwrap().tab().layout.panes();
        assert_eq!(layout(), vec![first, second]);
        let (first_frame, second_frame, first_term) = {
            let i = h.app.inner.borrow();
            (
                i.panes[&first].frame.clone(),
                i.panes[&second].frame.clone(),
                i.panes[&first].term.clone(),
            )
        };
        let handle = find_by_class(first_frame.upcast_ref(), "pane-drag").expect("pane has a drag handle");
        // The bundled four-way move icon is installed and found by GTK.
        let icon = handle.downcast_ref::<gtk4::Image>().unwrap().icon_name();
        assert_eq!(icon.as_deref(), Some("oxishell-pane-move-symbolic"));
        assert!(gtk4::IconTheme::for_display(&handle.display()).has_icon("oxishell-pane-move-symbolic"));
        let center = |w: &gtk4::Widget| {
            let p = w
                .compute_point(
                    &h.app.window,
                    &gtk4::graphene::Point::new(w.width() as f32 / 2.0, w.height() as f32 / 2.0),
                )
                .unwrap();
            (p.x() as i32, p.y() as i32)
        };
        let to = |(x, y): (i32, i32)| {
            xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
            pump(60);
        };
        // While dragging, move in small real steps: the drag only follows
        // pointer motion, not warps.
        let drag_to = |from: (i32, i32), (x, y): (i32, i32)| {
            let steps = 12;
            let (dx, dy) = ((x - from.0) / steps, (y - from.1) / steps);
            for _ in 0..steps {
                xdo(&["mousemove_relative", "--", &dx.to_string(), &dy.to_string()]);
                pump(25);
            }
            pump(100);
        };

        // Dropping a pane on itself changes nothing.
        to(center(&handle));
        xdo(&["mousedown", "1"]);
        pump(60);
        drag_to(center(&handle), center(first_frame.upcast_ref()));
        xdo(&["mouseup", "1"]);
        pump(200);
        assert_eq!(layout(), vec![first, second], "dropping on itself must not swap");

        // Drag the left pane's handle onto the right pane.
        to(center(&handle));
        xdo(&["mousedown", "1"]);
        pump(60);
        drag_to(center(&handle), center(second_frame.upcast_ref()));
        let hint = find_by_class(second_frame.upcast_ref(), "pane-drop-hint").unwrap();
        assert!(hint.has_css_class("active"), "the target pane shows the swap hint");
        assert!(handle.has_css_class("pressed"), "the held handle shows it is pressed");
        xdo(&["mouseup", "1"]);
        pump(400);

        assert_eq!(layout(), vec![second, first], "drop must swap the panes");
        assert!(!hint.has_css_class("active"), "hint hides after the drop");
        assert!(!handle.has_css_class("pressed"));
        assert!(first_frame.has_css_class("pane-landed"), "swapped panes play the settle animation");
        pump(500);
        assert!(!first_frame.has_css_class("pane-landed"), "settle class clears so it can replay");
        assert_eq!(h.app.focused_pane(), Some(first), "the dragged pane keeps focus");
        assert!(h.app.dragging_pane.get().is_none());
        // The same terminal (and its shell) moved; nothing was recreated.
        assert!(first_term.is_mapped());
        assert_eq!(h.app.inner.borrow().panes[&first].term, first_term);
        let (fx, _) = center(first_frame.upcast_ref());
        let (sx, _) = center(second_frame.upcast_ref());
        assert!(fx > sx, "the dragged pane is now on the right");
    });
}

fn paned_handle(p: &gtk4::Paned) -> gtk4::Widget {
    let mut child = p.first_child();
    while let Some(c) = child {
        if c.css_name() == "separator" {
            return c;
        }
        child = c.next_sibling();
    }
    panic!("paned without a handle");
}

#[test]
fn dragging_where_dividers_meet_resizes_both_directions() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("corner-resize");
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = h.app.focused_pane().unwrap();
        // ├ layout: first | (second over third).
        let second = h.app.split(Some(first), oxishell::model::Orient::Horizontal, None).unwrap();
        h.app.split(Some(second), oxishell::model::Orient::Vertical, None).unwrap();
        pump(700);
        let page = h.app.inner.borrow().pages[&wid].clone();
        // The page is the tab bar over the shown tab's split tree.
        let root = find_descendant::<gtk4::Paned>(page.upcast_ref()).unwrap();
        let column = root.end_child().and_downcast::<gtk4::Paned>().unwrap();
        let (root_handle, column_handle) = (paned_handle(&root), paned_handle(&column));
        // Exact X coordinates: include the window's client-side shadow, which
        // sits between the X window's origin and the GTK window's.
        let (sx, sy) = h.app.window.surface_transform();
        let at = |w: &gtk4::Widget, fx: f32, fy: f32| {
            let p = w
                .compute_point(
                    &h.app.window,
                    &gtk4::graphene::Point::new(w.width() as f32 * fx, w.height() as f32 * fy),
                )
                .unwrap();
            ((p.x() as f64 + sx).round() as i32, (p.y() as f64 + sy).round() as i32)
        };
        let to = |(x, y): (i32, i32)| {
            xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
            pump(80);
        };
        let drag = |dx: i32, dy: i32| {
            xdo(&["mousedown", "1"]);
            pump(60);
            for _ in 0..10 {
                xdo(&["mousemove_relative", "--", &(dx / 10).to_string(), &(dy / 10).to_string()]);
                pump(25);
            }
            pump(100);
            xdo(&["mouseup", "1"]);
            pump(200);
        };
        let cursor = |w: &gtk4::Widget| w.cursor().and_then(|c| c.name()).map(|n| n.to_string());

        // The ├ junction: on the vertical divider, level with the horizontal one.
        let junction = (at(&root_handle, 0.5, 0.0).0, at(&column_handle, 0.0, 0.5).1);
        to(junction);
        assert_eq!(cursor(&root_handle).as_deref(), Some("move"), "junction shows the four-way cursor");

        let (root_before, column_before) = (root.position(), column.position());
        drag(-60, -40);
        assert!(
            (root.position() - (root_before - 60)).abs() <= 3,
            "vertical divider follows x: {root_before} -> {}",
            root.position()
        );
        assert!(
            (column.position() - (column_before - 40)).abs() <= 3,
            "horizontal divider follows y: {column_before} -> {}",
            column.position()
        );
        // Both new ratios are saved in the layout.
        let rects = h.app.inner.borrow().state.workspace(wid).unwrap().tab().layout.rects();
        assert!(rects[0].1.w < 0.49, "first pane got narrower: {rects:?}");
        assert!(rects[1].1.h < 0.49, "top-right pane got shorter: {rects:?}");

        // Away from the junction a divider still moves in one direction only.
        let (root_before, column_before) = (root.position(), column.position());
        to(at(&root_handle, 0.5, 0.85));
        assert_ne!(cursor(&root_handle).as_deref(), Some("move"), "cursor restored off the junction");
        drag(30, 30);
        assert!((root.position() - (root_before + 30)).abs() <= 3, "plain divider drag still works");
        assert_eq!(column.position(), column_before, "the other divider stays put");
    });
}

fn find_descendant<T: IsA<gtk4::Widget>>(root: &gtk4::Widget) -> Option<T> {
    if let Some(w) = root.downcast_ref::<T>() {
        return Some(w.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_descendant::<T>(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[test]
fn history_panel_shows_the_newest_command_in_full() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        // More commands than the panel shows at once, so it has to scroll.
        let cmds: Vec<String> = (1..=25).map(|n| format!("echo history-entry-{n:02}")).collect();
        let refs: Vec<&str> = cmds.iter().map(String::as_str).collect();
        let h = Harness::with_history("history-panel", &refs);
        let pane = h.app.focused_pane().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        // Wait for the shell prompt, then open the panel with ↑.
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        xdo(&["key", "Up"]);
        pump(600);

        let mut pop = None;
        let mut child = term.first_child();
        while let Some(c) = child {
            if c.has_css_class("history-panel") {
                pop = Some(c.clone());
            }
            child = c.next_sibling();
        }
        let pop = pop.expect("↑ at the prompt opens the history panel");
        assert!(pop.is_visible());
        let scroll: gtk4::ScrolledWindow = find_descendant(&pop).unwrap();
        let list: gtk4::ListBox = find_descendant(scroll.upcast_ref()).unwrap();
        let newest = list.row_at_index(cmds.len() as i32 - 1).unwrap();
        assert_eq!(list.selected_row().as_ref(), Some(&newest), "the newest command is selected");
        let b = newest.compute_bounds(&scroll).unwrap();
        let (top, bottom, view) = (b.y(), b.y() + b.height(), scroll.height() as f32);
        assert!(
            top >= -0.5 && bottom <= view + 0.5,
            "newest row must be fully visible: row {top}..{bottom}, viewport 0..{view}"
        );
        // Moving up past the top of the visible rows scrolls each one fully in.
        for _ in 0..12 {
            xdo(&["key", "Up"]);
            pump(60);
        }
        pump(200);
        let selected = list.selected_row().unwrap();
        assert_eq!(selected.index(), cmds.len() as i32 - 13);
        let b = selected.compute_bounds(&scroll).unwrap();
        assert!(
            b.y() >= -0.5 && b.y() + b.height() <= scroll.height() as f32 + 0.5,
            "selected row must be fully visible after moving up: {}..{}",
            b.y(),
            b.y() + b.height()
        );
        xdo(&["key", "Escape"]);
        pump(200);
    });
}

#[test]
fn history_panel_survives_dismissal_under_the_pointer() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::with_history("history-dismiss", &["echo first", "echo second"]);
        let pane = h.app.focused_pane().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        pump(2500);
        h.point(&term);
        xdo(&["click", "1", "key", "Up"]);
        pump(300);

        let pop = find_by_class(term.upcast_ref(), "history-panel")
            .and_downcast::<gtk4::Popover>()
            .expect("Up opens the history panel");
        assert!(pop.is_mapped());
        let (x, y) = window_point(&h, pop.upcast_ref());
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(100);
        let pointer = pop.display().default_seat().unwrap().pointer().unwrap();
        assert_eq!(pointer.surface_at_position().0, pop.surface(), "pointer is over the popup surface");
        xdo(&["key", "Escape"]);
        h.app.window.queue_allocate();
        pump(200);

        assert!(!pop.is_visible());
        assert_eq!(pop.parent().as_ref(), Some(term.upcast_ref()));
        assert!(pop.surface().is_some(), "GTK can still address the last pointer target");
        assert!(term.has_focus());
        xdo(&["key", "Up"]);
        pump(200);
        assert!(pop.is_mapped(), "Up reopens the same popover");
        xdo(&["key", "Tab"]);
        pump(200);
        assert!(!pop.is_visible());
        assert!(term.has_focus());
        assert_eq!(h.app.inner.borrow().panes[&pane].suggest.tracker.borrow().line, "echo second");
    });
}

/// Centre of terminal cell (`col`, `row`) in terminal widget coordinates.
fn cell(term: &vte4::Terminal, col: usize, row: usize) -> (f64, f64) {
    (
        (col as f64 + 0.5) * term.char_width() as f64,
        (row as f64 + 0.5) * term.char_height() as f64,
    )
}

#[test]
fn project_file_links_open_an_editor_tab_at_the_location() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("file-links");
        // The file the compiler talks about.
        std::fs::create_dir_all(h.root.join("home/src")).unwrap();
        std::fs::write(h.root.join("home/src/model.rs"), "fn main() {\n  println!(\"agent\");\n}\n").unwrap();
        std::fs::write(h.root.join("home/README"), "readme\n").unwrap();
        let quoted = h.root.join("home/src/log file");
        std::fs::write(&quoted, "first\nsecond\n").unwrap();
        let file_uri = glib::filename_to_uri(&quoted, None).unwrap();

        // A workspace whose pane runs in that folder.
        let (wid, pane) = h.app.new_workspace(Some("proj"), Some(h.root.join("home"))).unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        pump(1500);
        term.feed(
            format!(
                concat!(
                    "\x1b[2J\x1b[H",
                    "  --> src/model.rs:2:3-3:1\r\n",
                    "time 12:30:45 ip 10.0.0.1:8080\r\n",
                    "  File \"app/main.py\", line 12, in <module>\r\n",
                    "see https://example.com/a.rs:12\r\n",
                    "See README and `src/log file`\r\n",
                    "\x1b]8;;{}#L2C2\x07OSC file\x1b]8;;\x07\r\n",
                ),
                file_uri
            )
            .as_bytes(),
        );
        pump(300);

        let at = |col, row| {
            let (x, y) = cell(&term, col, row);
            term.check_match_at(x, y).0.map(|s| s.to_string())
        };
        assert_eq!(at(10, 0).as_deref(), Some("src/model.rs:2:3-3:1"));
        assert_eq!(at(7, 1), None, "a clock time is not a file reference");
        assert_eq!(at(20, 1), None, "an IP address and port is not a file reference");
        assert_eq!(at(8, 2).as_deref(), Some("File \"app/main.py\", line 12"));
        assert_eq!(at(10, 3).as_deref(), Some("https://example.com/a.rs:12"), "URLs stay URLs");

        assert_eq!(at(5, 4).as_deref(), Some("README"));
        assert_eq!(at(19, 4).as_deref(), Some("`src/log file`"));

        let page = h.app.stack.visible_child().unwrap();
        move_to_cell(&h, &term, 7, 0);
        xdo(&["mousedown", "1"]);
        move_to_cell(&h, &term, 19, 0);
        xdo(&["mouseup", "1"]);
        pump(150);
        assert!(term.has_selection());
        assert!(shown_editor(&page).is_none(), "dragging across a file link selects terminal text");
        term.unselect_all();

        // Ctrl+click opens the file in a preview tab, shown in the terminal's place.
        click_cell(&h, &term, 10, 0, 1, true);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v).contains("println!")),
            3
        ));
        let view = shown_editor(&page).unwrap();
        assert!(view.is_editable());
        let buffer = view.buffer();
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        assert_eq!((cursor.line(), cursor.line_offset()), (1, 2));
        assert!(wait_until(&|| view.has_focus(), 2));
        assert_eq!(file_tabs(&page), [("model.rs".to_string(), true)]);
        assert_eq!(h.app.inner.borrow().state.workspace(wid).unwrap().panes(), [pane]);
        assert!(!term.is_mapped(), "the file tab is shown instead of the terminal tab");

        // Back on the terminal, the next link replaces the preview tab.
        let back_to_terminal = || {
            h.app.focus_pane(pane);
            assert!(wait_until(&|| term.is_mapped() && term.has_focus(), 3));
        };
        back_to_terminal();
        let find_match = |ref_text| {
            (0..term.row_count() as usize)
                .flat_map(|row| (0..term.column_count() as usize).map(move |col| (col, row)))
                .find(|&(col, row)| at(col, row).as_deref() == Some(ref_text))
                .unwrap_or_else(|| panic!("{ref_text:?} missing ({} columns)", term.column_count()))
        };
        let (col, row) = find_match("README");
        click_cell(&h, &term, col + 1, row, 1, true);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v) == "readme\n"),
            3
        ));
        assert_eq!(file_tabs(&page), [("README".to_string(), true)]);
        back_to_terminal();
        let (col, row) = find_match("`src/log file`");
        click_cell(&h, &term, col + 1, row, 1, true);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v) == "first\nsecond\n"),
            3
        ));
        back_to_terminal();
        let (col, row) = (0..term.row_count() as usize)
            .flat_map(|row| (0..term.column_count() as usize).map(move |col| (col, row)))
            .find(|&(col, row)| {
                let (x, y) = cell(&term, col, row);
                term.check_hyperlink_at(x, y).is_some_and(|uri| uri.starts_with(file_uri.as_str()))
            })
            .expect("OSC 8 file target");
        let (x, y) = cell(&term, col + 4, row);
        assert_eq!(term.check_hyperlink_at(x, y).as_deref(), Some(format!("{file_uri}#L2C2").as_str()));
        let pop = open_link_popover(&h, &term, col + 4, row);
        let labels = label_texts(&pop);
        assert!(
            labels.iter().any(|label| label == &format!("{}:2:2", quoted.display())),
            "{labels:?}"
        );
        let preview = widgets(&pop)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.action_name().as_deref() == Some("link.open"))
            .unwrap();
        preview.emit_clicked();
        // The file is open already: its tab comes back, at the new location.
        let cursor_at = || {
            shown_editor(&page).map(|v| {
                let b = v.buffer();
                let c = b.iter_at_mark(&b.get_insert());
                (c.line(), c.line_offset())
            })
        };
        assert!(wait_until(&|| cursor_at() == Some((1, 1)), 3), "cursor at {:?}", cursor_at());
        assert_eq!(file_tabs(&page).len(), 1);

        // Close (the close-pane shortcut) closes the file tab, not the terminal.
        h.app.run_action("close-pane");
        assert!(wait_until(&|| term.has_focus() && shown_editor(&page).is_none(), 3));
        assert!(file_tabs(&page).is_empty());
        assert_eq!(h.app.inner.borrow().state.workspace(wid).unwrap().panes(), [pane]);
    });
}

#[test]
fn changing_directory_keeps_the_workspace_and_tab() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("cd-same-workspace");
        let project = h.root.join("home/project");
        let service = project.join("service");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(service.join(".git")).unwrap();
        let (created, _) = h.app.new_workspace(Some("main project"), Some(project.clone())).unwrap();
        let (wid, tab, pane, count, term) = {
            let i = h.app.inner.borrow();
            let wid = i.state.active.unwrap();
            let ws = i.state.workspace(wid).unwrap();
            let tab = &ws.tabs[ws.active_tab];
            (
                wid,
                tab.id,
                tab.focused,
                i.state.workspaces.len(),
                i.panes[&tab.focused].term.clone(),
            )
        };
        assert_eq!(wid, created);
        let list: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let headers = || {
            widgets(&list)
                .into_iter()
                .filter(|w| w.widget_name() == "ws-group")
                .flat_map(|w| label_texts(&w))
                .collect::<Vec<_>>()
        };
        assert!(wait_until(&|| headers().iter().any(|name| name == "project"), 5));
        assert!(wait_until(&|| h.app.inner.borrow().panes[&pane].pid.get().is_some(), 5));
        term.feed_child(format!("cd '{}'\r", service.display()).as_bytes());
        assert!(wait_until(
            &|| h.app.inner.borrow().panes[&pane].cwd.as_deref() == Some(service.as_path()),
            10
        ));
        let i = h.app.inner.borrow();
        assert_eq!(i.state.workspaces.len(), count);
        assert_eq!(i.state.active, Some(wid));
        let ws = i.state.workspace(wid).unwrap();
        assert_eq!(ws.tabs[ws.active_tab].id, tab);
        assert_eq!(ws.tabs[ws.active_tab].focused, pane);
        assert_eq!(ws.project_dir.as_deref(), Some(project.as_path()));
        drop(i);
        pump(500);
        assert!(headers().iter().any(|name| name == "project"));
        assert!(!headers().iter().any(|name| name == "service"));
        let snapshot = h.app.snapshot();
        let json = serde_json::to_string(&snapshot).unwrap();
        let restored: oxishell::session::Snapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(
            restored.state.workspace(wid).unwrap().project_dir.as_deref(),
            Some(project.as_path())
        );
    });
}

#[test]
fn folders_open_as_tabs_in_the_same_workspace() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("folders-in-tabs");
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = h.root.join("home/project/auth");
        let second = h.root.join("home/project/billing");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let count = h.app.inner.borrow().state.workspaces.len();
        let (tab1, pane1) = h.app.open_folder_in_tab(wid, &first).unwrap();
        let (tab2, pane2) = h.app.open_folder_in_tab(wid, &second).unwrap();
        let i = h.app.inner.borrow();
        assert_eq!(i.state.workspaces.len(), count);
        assert_eq!(i.state.active, Some(wid));
        let ws = i.state.workspace(wid).unwrap();
        assert_eq!(ws.tabs[ws.active_tab].id, tab2);
        assert_ne!(tab1, tab2);
        assert_eq!(i.panes[&pane1].cwd.as_deref(), Some(first.as_path()));
        assert_eq!(i.panes[&pane2].cwd.as_deref(), Some(second.as_path()));
        drop(i);
        assert!(h.app.open_folder_in_tab(wid, &h.root.join("missing")).is_err());
        assert_eq!(h.app.inner.borrow().state.workspace(wid).unwrap().tabs.len(), 3);
    });
}

#[test]
fn opening_a_folder_starts_a_named_workspace_in_its_project_group() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-open-folder");
        let repo = h.root.join("home/billing");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let list: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let names = || {
            h.app
                .inner
                .borrow()
                .state
                .workspaces
                .iter()
                .map(|w| w.name.clone())
                .collect::<Vec<_>>()
        };
        let group = |name: &str| {
            widgets(&list)
                .into_iter()
                .find(|w| w.has_css_class("ws-group-row") && label_texts(w).contains(&name.to_string()))
        };

        // The sidebar and the main menu offer it; the picker hands the folder over.
        let open = named_widget(&h.app.window, "ws-open-folder").downcast::<gtk4::Button>().unwrap();
        assert_eq!(open.action_name().as_deref(), Some("app.open-folder"));
        let first = h.app.open_folder(&repo).unwrap();
        assert_eq!(h.app.inner.borrow().state.active, Some(first));
        assert_eq!(names().last().unwrap(), "billing", "named after the folder");
        assert!(wait_until(&|| group("billing").is_some(), 8), "a group for the new repository");

        // The group's + starts another workspace in the same repository.
        let add = named_widget(&group("billing").unwrap(), "ws-group-add");
        h.point(&add);
        pump(250);
        click_widget(&h, &add);
        assert!(wait_until(&|| names().iter().filter(|n| n.starts_with("billing")).count() == 2, 3));
        assert_eq!(names().last().unwrap(), "billing 2");
        assert!(wait_until(
            &|| group("billing").is_some_and(|g| label_texts(&g).iter().any(|label| label == "2 workspaces")),
            8
        ));

        assert!(h.app.open_folder(&h.root.join("home/missing")).is_err());
        assert!(h.app.open_folder(&repo.join(".git/HEAD")).is_err(), "only folders");
    });
}

#[test]
fn sidebar_groups_workspaces_by_project_and_folds_a_group() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-groups");
        let repo = h.root.join("home/shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let elsewhere = h.root.join("home/notes");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let (a, _) = h.app.new_workspace(Some("api"), Some(repo.clone())).unwrap();
        let (b, _) = h.app.new_workspace(Some("loose"), Some(elsewhere)).unwrap();
        let (c, _) = h.app.new_workspace(Some("web"), Some(repo.join("."))).unwrap();
        let list: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let headers = || {
            widgets(&list)
                .into_iter()
                .filter(|w| w.widget_name() == "ws-group")
                .map(|w| label_texts(&w))
                .collect::<Vec<_>>()
        };
        // The terminals report their folders; the shop workspaces then share a group.
        assert!(
            wait_until(
                &|| headers()
                    .iter()
                    .any(|l| l.iter().any(|s| s == "shop") && l.iter().any(|s| s == "2 workspaces")),
                8
            ),
            "{:?}",
            headers()
        );
        let order = |h: &Harness| {
            (0..4)
                .filter_map(|n| h.app.sidebar_list.row_at_index(n))
                .map(|r| r.widget_name().to_string())
                .collect::<Vec<_>>()
        };
        let pos = |id: u64| order(&h).iter().position(|n| *n == id.to_string()).unwrap();
        assert_eq!(pos(c), pos(a) + 1, "a project's workspaces sit together: {:?}", order(&h));
        assert!(pos(b) != pos(a) + 1);

        // Folding the group slides its cards away; the chevron turns.
        let header = widgets(&list)
            .into_iter()
            .find(|w| w.widget_name() == "ws-group" && label_texts(w).contains(&"shop".to_string()))
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .unwrap();
        let reveal_of = |id: u64| {
            let row = h.app.sidebar_list.row_at_index(pos(id) as i32).unwrap();
            row.child().and_downcast::<gtk4::Revealer>().unwrap()
        };
        h.app.select_workspace(b);
        pump(100);
        click_widget(&h, &header);
        assert!(header.has_css_class("collapsed"));
        assert!(!reveal_of(a).reveals_child() && !reveal_of(c).reveals_child());
        assert!(reveal_of(b).reveals_child(), "other groups stay open");
        assert!(wait_until(&|| !reveal_of(a).is_child_revealed(), 2));

        // Switching to a workspace of a folded group unfolds it.
        h.app.select_workspace(a);
        pump(100);
        assert!(reveal_of(a).reveals_child() && reveal_of(c).reveals_child());

        // The section chevron folds the whole list.
        let toggle = named_widget(&h.app.window, "ws-section-toggle");
        click_widget(&h, &toggle);
        assert!(wait_until(&|| !h.app.sidebar_list.is_mapped(), 2));
        click_widget(&h, &toggle);
        assert!(wait_until(&|| h.app.sidebar_list.is_mapped(), 2));
    });
}

#[test]
fn project_header_edit_saves_the_name_and_icon_and_child_cards_can_rename() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-project-edit");
        let repo = h.root.join("home/catalog");
        let sub = repo.join("api");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        h.app.new_workspace(Some("Catalog root"), Some(repo.clone())).unwrap();
        let (child, pane) = h.app.new_workspace(Some("Catalog API"), Some(sub.clone())).unwrap();
        let list: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let header = |name: &str| {
            widgets(&list)
                .into_iter()
                .find(|w| w.has_css_class("ws-group-row") && label_texts(w).iter().any(|label| label == name))
        };
        assert!(wait_until(&|| header("catalog").is_some(), 8));
        let menu = named_widget(&header("catalog").unwrap(), "ws-project-menu")
            .downcast::<gtk4::MenuButton>()
            .unwrap();
        menu.popup();
        let popover = menu.popover().unwrap();
        let edit = named_widget(&popover, "ws-group-edit");
        assert!(wait_until(&|| edit.is_mapped() && edit.width() > 0, 3));
        click_widget(&h, &edit);
        assert!(wait_until(&|| h.app.window.visible_dialog().is_some(), 3));
        let dialog = h.app.window.visible_dialog().unwrap();
        let entry = named_widget(&dialog, "ws-project-name").downcast::<gtk4::Entry>().unwrap();
        assert_eq!(entry.text(), "catalog");
        entry.set_text("  Product Catalog  ");
        let icon = named_widget(&dialog, "ws-project-icon-choice")
            .downcast::<gtk4::DropDown>()
            .unwrap();
        let database = oxishell::model::WORKSPACE_ICONS
            .iter()
            .position(|(key, _)| *key == "database")
            .unwrap();
        icon.set_selected(database as u32 + 1);
        dialog.emit_by_name::<()>("response", &[&"save"]);
        close_dialog(&h, &dialog);
        assert!(wait_until(&|| header("Product Catalog").is_some(), 8));

        let project = header("Product Catalog").unwrap();
        let emblem = named_widget(&project, "ws-group-icon").downcast::<gtk4::Image>().unwrap();
        assert_eq!(emblem.icon_name().as_deref(), oxishell::model::icon_name("database"));
        assert!(label_texts(&project).iter().any(|label| label == "2 workspaces"));
        let data = std::fs::read(h.root.join("state/oxishell/sidebar-projects.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(saved[0]["name"], "Product Catalog");
        assert_eq!(saved[0]["icon"], "database");
        assert!(repo.join(".git").is_dir());

        let row = named_widget(&list, &child.to_string());
        assert!(!widgets(&row).into_iter().any(|w| {
            w.downcast::<gtk4::Button>()
                .is_ok_and(|button| button.action_name().as_deref() == Some("app.ws-rename"))
        }));
        right_click_row(&h, row.clone().downcast::<gtk4::ListBoxRow>().unwrap().index());
        choose_menu_item(&h, "Rename…");
        let dialog = h.app.window.visible_dialog().unwrap();
        let entry = find_descendant::<gtk4::Entry>(dialog.upcast_ref()).unwrap();
        assert_eq!(entry.text(), "Catalog API");
        entry.set_text("Public API");
        dialog.emit_by_name::<()>("response", &[&"ok"]);
        close_dialog(&h, &dialog);
        assert!(wait_until(&|| label_texts(&row).iter().any(|label| label == "Public API"), 3));
        assert_eq!(h.app.inner.borrow().panes[&pane].cwd.as_deref(), Some(sub.as_path()));
        assert!(header("Product Catalog").is_some());
    });
}

#[test]
fn closing_a_project_confirms_and_preserves_every_workspace_if_a_file_is_unsaved() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-project-close");
        let outside = h.app.inner.borrow().state.active.unwrap();
        let repo = h.root.join("home/service");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("web")).unwrap();
        let file = repo.join("notes.txt");
        std::fs::write(&file, "original\n").unwrap();
        h.app.inner.borrow_mut().config.editor.autosave = false;
        let (first, _) = h.app.new_workspace(Some("Service"), Some(repo.join("web"))).unwrap();
        let (second, _) = h.app.new_workspace(Some("Service Notes"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("explore-project");
        let tree = named_widget(&page, "project-tree");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|s| s == "notes.txt"), 5));
        let note = widgets(&tree)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .find(|l| l.label() == "notes.txt")
            .unwrap();
        click_widget(&h, &note);
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|text| text.is_editable()), 3));
        let editor = shown_editor(&page).unwrap();
        editor.buffer().insert_at_cursor("draft ");

        let respond = |response: &str| {
            let header = widgets(&h.app.sidebar_list)
                .into_iter()
                .find(|w| w.has_css_class("ws-group-row") && label_texts(w).iter().any(|s| s == "service"))
                .unwrap();
            let menu = named_widget(&header, "ws-project-menu").downcast::<gtk4::MenuButton>().unwrap();
            menu.popup();
            let close = named_widget(&menu.popover().unwrap(), "ws-group-close");
            assert!(wait_until(&|| close.is_mapped() && close.width() > 0, 3));
            click_widget(&h, &close);
            assert!(wait_until(&|| h.app.window.visible_dialog().is_some(), 3));
            let dialog = h.app.window.visible_dialog().unwrap().downcast::<adw::AlertDialog>().unwrap();
            assert_eq!(dialog.heading().as_deref(), Some("Close project “service”?"));
            assert!(dialog.body().contains("all 2 workspaces"));
            dialog.emit_by_name::<()>("response", &[&response]);
            close_dialog(&h, &dialog);
        };
        let exists = |wid| h.app.inner.borrow().state.workspace(wid).is_some();
        respond("cancel");
        assert!(exists(first) && exists(second));
        respond("yes");
        assert!(
            exists(first) && exists(second),
            "a draft must prevent closing any member of the project"
        );
        assert!(editor.buffer().is_modified());

        click_widget(&h, &named_widget(&shown_doc(&page), "project-save"));
        assert!(wait_until(&|| !editor.buffer().is_modified(), 3));
        respond("yes");
        assert!(!exists(first) && !exists(second));
        assert!(exists(outside), "closing a project keeps other workspaces open");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "draft original\n");
    });
}

#[test]
fn workspace_colour_and_icon_show_in_the_sidebar_row() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-look");
        let wid = h.app.inner.borrow().state.workspaces[0].id;
        let row: gtk4::Widget = h.app.sidebar_list.row_at_index(0).unwrap().upcast();
        let stripe = find_by_class(&row, "ws-stripe").expect("row has a colour stripe");
        let icon = find_by_class(&row, "ws-icon")
            .and_then(|w| w.downcast::<gtk4::Image>().ok())
            .expect("row has an icon");
        assert!(!stripe.is_visible() && !icon.is_visible(), "nothing shown by default");

        h.app.set_workspace_look(wid, Some(Some("red")), Some(Some("server"))).unwrap();
        pump(50);
        assert!(stripe.is_visible() && stripe.has_css_class("ws-color-red"));
        assert!(icon.is_visible());
        assert_eq!(icon.icon_name().as_deref(), Some("network-server-symbolic"));
        assert!(icon.has_css_class("ws-color-red"), "the icon takes the colour too");

        // The context menu's "Colour" items run this action.
        h.app.app.activate_action("ws-color", Some(&format!("{wid}:green").to_variant()));
        pump(50);
        assert!(stripe.has_css_class("ws-color-green") && !stripe.has_css_class("ws-color-red"));
        h.app.app.activate_action("ws-icon", Some(&format!("{wid}:").to_variant()));
        h.app.app.activate_action("ws-color", Some(&format!("{wid}:").to_variant()));
        pump(50);
        assert!(!stripe.is_visible() && !icon.is_visible(), "cleared");
        assert_eq!(h.app.inner.borrow().state.workspaces[0].color, None);
    });
}

#[test]
fn pane_action_icons_are_symbolic() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("symbolic-icons");
        let theme = gtk4::IconTheme::for_display(&gtk4::prelude::WidgetExt::display(&h.app.window));
        for name in ["oxishell-compose-symbolic", "oxishell-pane-move-symbolic", "window-close-symbolic"] {
            assert!(theme.has_icon(name), "pane action icon exists: {name}");
            let icon = theme.lookup_icon(name, &[], 12, 1, gtk4::TextDirection::Ltr, gtk4::IconLookupFlags::empty());
            assert!(
                icon.is_symbolic(),
                "{name} must follow the widget's foreground color; SVG icons require an SVG pixbuf loader (librsvg2-common on Ubuntu)"
            );
        }
        // GTK draws a broken picture for a name no theme has, so every icon
        // named in the source must exist.
        let mut names = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                names.extend(source.split('"').filter(|s| s.ends_with("-symbolic")).map(str::to_string));
            }
        }
        assert!(names.len() > 40, "{names:?}");
        let missing: Vec<_> = names.iter().filter(|n| !theme.has_icon(n)).collect();
        assert!(missing.is_empty(), "icons no theme provides: {missing:?}");
    });
}

#[test]
fn system_status_trend_strip_updates_and_fits_a_narrow_window() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("system-status");
        let root = find_by_class(h.app.window.upcast_ref(), "system-status").unwrap();
        let cpu = find_by_class(&root, "system-cpu-value").unwrap().downcast::<gtk4::Label>().unwrap();
        let ram = find_by_class(&root, "system-memory-value")
            .unwrap()
            .downcast::<gtk4::Label>()
            .unwrap();
        let chart = find_by_class(&root, "system-cpu-history").unwrap();
        let capacity = find_by_class(&root, "system-memory-capacity")
            .unwrap()
            .downcast::<gtk4::Label>()
            .unwrap();
        let bar = find_by_class(&root, "system-memory-bar")
            .unwrap()
            .downcast::<gtk4::ProgressBar>()
            .unwrap();
        wait_for(6_000, || cpu.text().ends_with('%'));
        let percent = |label: &gtk4::Label| label.text().trim_end_matches('%').parse::<f64>().unwrap();
        assert!((0.0..=100.0).contains(&percent(&cpu)));
        assert!((0.0..=100.0).contains(&percent(&ram)));
        assert!((percent(&ram) / 100.0 - bar.fraction()).abs() <= 0.0051);
        assert!(capacity.text().ends_with(" GiB"));
        assert!(chart.is_visible());
        assert_eq!(chart.width(), 76);
        assert!(bar.width() <= 54, "RAM meter stays compact: {}", bar.width());
        let status = find_by_class(h.app.window.upcast_ref(), "statusbar").unwrap();
        for (theme, dark) in [("warp_dark", true), ("snowy", false)] {
            h.app.set_theme(theme);
            pump(150);
            assert_eq!(h.app.inner.borrow().theme.is_dark(), dark);
            screenshot(&status, &format!("system-status-{theme}"));
            screenshot(&h.app.window, &format!("system-status-window-{theme}"));
        }
        h.app.window.set_default_size(480, 400);
        pump(300);
        // GTK's client-side decorations can inset the content below 480px.
        assert!(h.app.window.width() <= 480, "the strip must not raise the minimum window width");
        let bounds = root.compute_bounds(&h.app.window).unwrap();
        assert!(
            bounds.x() >= 0.0 && bounds.x() + bounds.width() <= h.app.window.width() as f32,
            "the resource strip fits at minimum window width"
        );
        screenshot(&status, "system-status-narrow");
        screenshot(&h.app.window, "system-status-window-narrow");
    });
}

#[test]
fn bundled_and_theme_css_parse_without_errors() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let _ = gtk4::init();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let check = |name: &str, css: &str| {
            let provider = gtk4::CssProvider::new();
            let e = errors.clone();
            let name = name.to_string();
            provider.connect_parsing_error(move |_, section, err| {
                e.borrow_mut().push(format!("{name}: {section}: {err}"));
            });
            provider.load_from_string(css);
        };
        // The check itself works: a broken rule is reported.
        check("broken", ".x { color: nope(1); }");
        assert_eq!(errors.borrow().len(), 1, "parse errors are caught");
        errors.borrow_mut().clear();

        // As the app loads it: with the design tokens filled in.
        check("style.css", &oxishell::ui::tokens::stylesheet());
        for theme in oxishell::theme::all(true).into_iter().chain(oxishell::theme::all(false)) {
            check(&theme.id, &theme.css());
            check(&format!("{} at 80% opacity", theme.id), &theme.opacity_css(80));
        }
        assert!(errors.borrow().is_empty(), "{:#?}", errors.borrow());
    });
}

#[test]
fn background_opacity_setting_makes_only_the_background_see_through() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("opacity");
        assert!(h.app.window.has_css_class("oxishell-window"));
        // GTK prints loaded CSS back in its own expanded form: look for the
        // window rule, which only the opacity CSS contains.
        let css = || h.app.theme_css.to_str().to_string();
        assert!(!css().contains(".oxishell-window"), "opaque by default");

        h.app.inner.borrow_mut().config.appearance.opacity = 80;
        h.app.apply_config();
        pump(50);
        let text = css();
        assert!(text.contains(".oxishell-window"), "{text}");
        assert!(text.contains(",0.8)") || text.contains(", 0.8)"), "80% alpha: {text}");

        h.app.inner.borrow_mut().config.appearance.opacity = 100;
        h.app.apply_config();
        pump(50);
        assert!(!css().contains(".oxishell-window"), "back to opaque");
    });
}

/// A one-route HTTP server answering every request with `body`; returns its
/// URL and how many requests it has seen.
fn release_server(body: &'static str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/latest", listener.local_addr().unwrap());
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, hits)
}

#[test]
fn update_check_is_off_by_default_and_announces_a_newer_release_once() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let (url, hits) = release_server(
            r#"{"tag_name":"v99.0.0","html_url":"https://github.com/Ajinkyasp99/oxishell/releases/tag/v99.0.0","draft":false,"prerelease":false}"#,
        );
        std::env::set_var("OXISHELL_UPDATE_URL", &url);
        let h = Harness::new("update-check");
        let count = || hits.load(std::sync::atomic::Ordering::SeqCst);
        let wait_for = |f: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !f() && Instant::now() < until {
                pump(50);
            }
        };

        // Off by default: no request at all.
        h.app.check_for_updates();
        pump(500);
        assert_eq!(count(), 0, "no network request while the setting is off");
        assert!(h.app.update_notice.borrow().is_none());

        h.app.inner.borrow_mut().config.updates.check = true;
        h.app.check_for_updates();
        wait_for(&|| h.app.update_notice.borrow().is_some());
        assert_eq!(count(), 1);
        let title = h.app.update_notice.borrow().as_ref().unwrap().title();
        assert_eq!(title.as_deref(), Some("oxishell 99.0.0 is out"));

        // Within a day: no second request.
        h.app.check_for_updates();
        pump(500);
        assert_eq!(count(), 1, "at most one check a day");
        std::env::remove_var("OXISHELL_UPDATE_URL");
    });
}

// ---- Deep UI checks for the picked features (T1, A4, W4, L2, D4) ----------
//
// Real pointer and keyboard input through xdotool wherever GTK lets a test
// address the widget. Set OXISHELL_SCREENSHOTS=<dir> to save what each step
// looks like.

/// Render `w` to `<$OXISHELL_SCREENSHOTS>/<name>.png` (no-op without the variable).
fn screenshot(w: &impl IsA<gtk4::Widget>, name: &str) {
    let Some(dir) = std::env::var_os("OXISHELL_SCREENSHOTS") else {
        return;
    };
    let w = w.as_ref();
    let paintable = gtk4::WidgetPaintable::new(Some(w));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, w.width() as f64, w.height() as f64);
    let (Some(node), Some(renderer)) = (snapshot.to_node(), w.native().and_then(|n| n.renderer())) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    renderer
        .render_texture(&node, None)
        .save_to_png(PathBuf::from(dir).join(format!("{name}.png")))
        .unwrap();
}

/// `root` and every widget below it.
fn widgets(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    fn walk(w: &gtk4::Widget, out: &mut Vec<gtk4::Widget>) {
        out.push(w.clone());
        let mut c = w.first_child();
        while let Some(x) = c {
            walk(&x, out);
            c = x.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(root.as_ref(), &mut out);
    out
}

fn named_widget(root: &impl IsA<gtk4::Widget>, name: &str) -> gtk4::Widget {
    widgets(root)
        .into_iter()
        .find(|w| w.widget_name() == name)
        .unwrap_or_else(|| panic!("missing {name}"))
}

/// The editor of the file tab on screen under `page`, if one is shown.
fn shown_editor(page: &gtk4::Widget) -> Option<gtk4::TextView> {
    widgets(page)
        .into_iter()
        .filter(|w| w.widget_name() == "editor-text" && w.is_mapped())
        .find_map(|w| w.downcast().ok())
}

/// The file tab on screen under `page` (path bar and editor).
fn shown_doc(page: &gtk4::Widget) -> gtk4::Widget {
    widgets(page)
        .into_iter()
        .find(|w| w.has_css_class("editor") && w.is_mapped())
        .expect("a file tab is shown")
}

/// Title and preview (italic) state of each file tab in the bar of `page`.
fn file_tabs(page: &gtk4::Widget) -> Vec<(String, bool)> {
    widgets(page)
        .into_iter()
        .filter(|w| w.has_css_class("file-tab"))
        .map(|t| {
            let label = widgets(&t)
                .into_iter()
                .find(|w| w.has_css_class("tab-label"))
                .and_then(|w| w.downcast::<gtk4::Label>().ok())
                .unwrap();
            (label.label().to_string(), t.has_css_class("preview"))
        })
        .collect()
}

fn preview_text(view: &gtk4::TextView) -> glib::GString {
    let buffer = view.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false)
}

/// Text of every visible label below `root`.
fn label_texts(root: &impl IsA<gtk4::Widget>) -> Vec<String> {
    widgets(root)
        .into_iter()
        .filter(|w| w.is_mapped())
        .filter_map(|w| w.downcast::<gtk4::Label>().ok())
        .map(|l| l.label().to_string())
        .collect()
}

/// A program at `<root>/bin/<name>` that writes its arguments, one per line, to `record`.
fn fake_program(h: &Harness, name: &str, record: &std::path::Path) -> PathBuf {
    let bin = h.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    std::fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", record.display())).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}

fn move_to_cell(h: &Harness, term: &vte4::Terminal, col: usize, row: usize) {
    let (x, y) = cell(term, col, row);
    let p = term
        .compute_point(&h.app.window, &gtk4::graphene::Point::new(x as f32, y as f32))
        .unwrap();
    xdo(&[
        "mousemove",
        "--window",
        &h.window,
        &(p.x() as i32).to_string(),
        &(p.y() as i32).to_string(),
    ]);
    pump(60);
}

/// Real click with `button` on terminal cell (`col`, `row`), optionally holding Ctrl.
fn click_cell(h: &Harness, term: &vte4::Terminal, col: usize, row: usize, button: u32, ctrl: bool) {
    move_to_cell(h, term, col, row);
    if ctrl {
        xdo(&["keydown", "ctrl"]);
    }
    xdo(&["click", &button.to_string()]);
    if ctrl {
        xdo(&["keyup", "ctrl"]);
    }
    pump(300);
}

/// Labels of the first section of the terminal's current context menu.
fn context_menu_head(term: &vte4::Terminal) -> Vec<String> {
    let model: gio::MenuModel = term.property::<Option<gio::MenuModel>>("context-menu-model").unwrap();
    let section = model.item_link(0, gio::MENU_LINK_SECTION).unwrap();
    (0..section.n_items())
        .filter_map(|i| {
            section
                .item_attribute_value(i, "label", Some(glib::VariantTy::STRING))
                .and_then(|v| v.get::<String>())
        })
        .collect()
}

/// Left-click a link cell until its popover is visible (at most 3 tries).
///
/// Under Xvfb the first click after a link popover closes is sometimes
/// swallowed. The same happens with the code before these features (checked
/// on a clean copy of the last commit), so it is not what these tests are
/// about.
fn open_link_popover(h: &Harness, term: &vte4::Terminal, col: usize, row: usize) -> gtk4::Widget {
    let popover = || find_by_class(term.upcast_ref(), "link-popover").expect("link popover");
    for _ in 0..3 {
        click_cell(h, term, col, row, 1, false);
        if popover().is_visible() {
            return popover();
        }
    }
    panic!("no popover after clicking cell {col},{row}");
}

fn wait_until(f: &dyn Fn() -> bool, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while !f() && Instant::now() < until {
        pump(50);
    }
    f()
}

/// Close `dialog` and wait until it is gone. libadwaita lists a dialog as
/// visible as soon as it is presented but opens its sheet two frames later, and
/// `force_close` before that does nothing, so ask again until it closes.
#[track_caller]
fn close_dialog(h: &Harness, dialog: &impl IsA<adw::Dialog>) {
    let closed = wait_until(
        &|| {
            dialog.force_close();
            h.app.window.visible_dialog().is_none()
        },
        8,
    );
    assert!(closed, "the dialog did not close");
}

#[test]
fn project_editor_autosaves_and_preserves_external_edits() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-autosave");
        let repo = h.root.join("project");
        std::fs::create_dir(&repo).unwrap();
        let file = repo.join("main.rs");
        let second = repo.join("notes.txt");
        std::fs::write(&file, "initial\n").unwrap();
        std::fs::write(&second, "notes\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("autosave"), Some(repo)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|l| l == "main.rs"), 3));
        tree.emit_by_name::<()>("activate", &[&0u32]);
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| t.is_editable()), 3));
        let text = shown_editor(&page).unwrap();
        text.grab_focus();
        let buffer = text.buffer();
        buffer.insert_at_cursor("first ");
        pump(400);
        buffer.insert_at_cursor("second ");
        pump(700);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "initial\n", "typing resets the idle timer");
        assert!(wait_until(
            &|| !buffer.is_modified() && std::fs::read_to_string(&file).unwrap() == "first second initial\n",
            3
        ));

        buffer.insert_at_cursor("blur ");
        // Showing the terminal tab takes the focus away.
        h.app.focus_pane(pane);
        pump(400);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "first second blur initial\n",
            "focus loss flushes before the idle deadline"
        );

        std::fs::write(&file, "agent edit\n").unwrap();
        assert!(wait_until(&|| preview_text(&text) == "agent edit\n", 3));
        // Opening it again shows its tab.
        tree.emit_by_name::<()>("activate", &[&0u32]);
        assert!(wait_until(&|| text.is_mapped(), 3));
        assert_eq!(file_tabs(&page).len(), 1);
        text.grab_focus();
        buffer.insert_at_cursor("draft");
        std::fs::write(&file, "newer agent edit\n").unwrap();
        let doc = shown_doc(&page);
        let status = named_widget(&doc, "project-edit-status").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| status.label().contains("changed on disk"), 3));
        pump(1100);
        assert!(buffer.is_modified() && preview_text(&text).contains("draft"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "newer agent edit\n");
        h.app.run_action("explore-project");
        assert!(text.is_mapped(), "a conflict keeps the draft open");

        // Hover first: the path bar has just been laid out again.
        let reload = named_widget(&doc, "project-reload");
        let (x, y) = window_point(&h, &reload);
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(300);
        click_widget(&h, &reload);
        let dialog = h.app.window.visible_dialog().unwrap();
        let discard = widgets(&dialog)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.label().as_deref() == Some("Discard and Reload"))
            .unwrap();
        click_widget(&h, &discard);
        assert!(wait_until(
            &|| h.app.window.visible_dialog().is_none() && text.is_editable() && preview_text(&text) == "newer agent edit\n",
            3
        ));

        buffer.insert_at_cursor("before ");
        named_widget(&doc, "project-save")
            .downcast::<gtk4::Button>()
            .unwrap()
            .emit_clicked();
        // This edit lands after the first snapshot was taken; autosave writes it next.
        buffer.insert_at_cursor("back ");
        assert!(wait_until(&|| std::fs::read_to_string(&file).unwrap().contains("before back "), 3));
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "notes\n");

        tree.emit_by_name::<()>("activate", &[&1u32]);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|t| t.is_editable() && preview_text(&t) == "notes\n"),
            3
        ));
        let notes = shown_editor(&page).unwrap();
        assert_eq!(file_tabs(&page).len(), 2, "an edited file keeps its tab");
        notes.buffer().insert_at_cursor("before close ");
        h.app.window.close();
        assert!(wait_until(&|| !h.app.window.is_mapped(), 3));
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "before close notes\n");
    });
}

#[test]
fn project_editor_find_searches_the_preview_without_editing_it() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("editor-find-preview");
        let repo = h.root.join("project");
        std::fs::create_dir(&repo).unwrap();
        let contents = "One two ONE\n";
        std::fs::write(repo.join("example.txt"), contents).unwrap();
        let (_, pane) = h.app.new_workspace(Some("find"), Some(repo)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let tree = named_widget(&page, "project-tree");
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|t| t == "example.txt"), 3));
        let row = widgets(&tree)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .find(|label| label.label() == "example.txt")
            .unwrap();
        click_widget(&h, &row);
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| preview_text(&t) == contents), 3));
        let view = shown_editor(&page).unwrap();
        let selected = || view.buffer().selection_bounds().map(|(start, end)| (start.offset(), end.offset()));
        xdo(&["key", "ctrl+f"]);
        pump(100);
        let doc = shown_doc(&page);
        let find = named_widget(&doc, "editor-find");
        assert!(find.is_mapped());
        xdo(&["type", "one"]);
        assert!(wait_until(&|| label_texts(&doc).iter().any(|t| t == "1 of 2"), 2));
        assert_eq!(selected(), Some((0, 3)));
        for (key, offset) in [("Return", 8), ("Return", 0), ("shift+Return", 8)] {
            xdo(&["key", key]);
            assert!(wait_until(&|| selected() == Some((offset, offset + 3)), 2), "{key} to {offset}");
        }
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| view.has_focus() && !find.is_mapped(), 2));
        xdo(&["key", "ctrl+f"]);
        pump(100);
        xdo(&["type", "missing"]);
        assert!(wait_until(&|| label_texts(&doc).iter().any(|t| t == "No matches"), 2));
        assert_eq!(preview_text(&view), contents);
        assert!(!view.buffer().is_modified());
        assert_eq!(file_tabs(&page), [("example.txt".to_string(), true)]);
        assert_eq!(selected(), None);
        let scrollback = h.app.inner.borrow().panes[&pane].search.clone();
        assert!(!scrollback.is_search_mode());
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| view.has_focus(), 2));
        h.app.focus_pane(pane);
        assert!(wait_until(&|| shown_editor(&page).is_none(), 2));
        xdo(&["key", "ctrl+shift+f"]);
        assert!(wait_until(&|| scrollback.is_search_mode(), 2));
    });
}

/// The names in the explorer tree, top to bottom.
fn label_rows(list: &gtk4::ListView) -> Vec<String> {
    let mut rows: Vec<(f32, String)> = widgets(list)
        .into_iter()
        .filter(|w| w.is_mapped() && !w.has_css_class("git-mark"))
        .filter_map(|w| w.downcast::<gtk4::Label>().ok())
        .map(|l| (l.compute_bounds(list).unwrap().y(), l.label().to_string()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, name)| name).collect()
}

/// Height of one line of text in `v`, spacing excluded.
fn text_height(v: &gtk4::TextView) -> i32 {
    v.create_pango_layout(Some("Ag")).pixel_size().1
}

#[test]
fn zoom_scales_editor_diffs_and_side_panels_with_the_terminals() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("zoom-text");
        let long: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let repo = test_repo(
            &h,
            "zoomproj",
            &[("small.txt", "a\nb\nc\nd\ne\n"), ("long.txt", &long)],
            &[("small.txt", "a\nB\nc\nx\ny\nd\ne\n")],
        );
        let (_, pane) = h.app.new_workspace(Some("zoomproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|l| l == "long.txt"), 3));
        let tree_label = widgets(&tree)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .find(|l| l.label() == "long.txt")
            .unwrap();
        // Tab names keep their size; the workspaces sidebar, the explorer and
        // Source Control follow, in their text, icons and rows.
        let line = |w: &gtk4::Widget| w.create_pango_layout(Some("Ag")).pixel_size().1;
        let fixed = || line(&by_class(&h, "tab-label")[0]);
        let fixed_before = fixed();
        let sidebar_width = h.app.split.position();
        let icon = widgets(&tree_label.parent().unwrap())
            .into_iter()
            .find(|w| w.has_css_class("file-icon"))
            .unwrap();
        let natural = |w: &gtk4::Widget| w.measure(gtk4::Orientation::Vertical, -1).1;
        let panels = || {
            vec![
                ("workspace name", line(&by_class(&h, "ws-name")[0])),
                ("sidebar heading", line(&by_class(&h, "ws-section-toggle")[0])),
                ("sidebar button", natural(&by_class(&h, "ws-section-button")[0])),
                ("explorer name", line(tree_label.upcast_ref())),
                ("explorer icon", natural(&icon)),
                ("panel switch", line(&named_widget(&page, "panel-switch-scm"))),
                ("find box", line(&named_widget(&page, "project-find"))),
            ]
        };
        let panels_before = panels();
        let grown = |by: f64| {
            panels()
                .iter()
                .zip(&panels_before)
                .filter(|(now, before)| (now.1 as f64) < before.1 as f64 * by)
                .map(|(now, before)| format!("{}: {} -> {}", now.0, before.1, now.1))
                .collect::<Vec<_>>()
        };

        // The keys zoom an editor and the terminals together.
        click_widget(&h, &tree_label);
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| t.is_editable()), 3));
        let view = shown_editor(&page).unwrap();
        view.grab_focus();
        pump(200);
        let normal = text_height(&view);
        let top_line = || {
            let (_, y) = view.window_to_buffer_coords(gtk4::TextWindowType::Widget, 0, 0);
            view.line_at_y(y).0.line()
        };
        view.scroll_to_iter(&mut view.buffer().iter_at_line(100).unwrap(), 0.0, true, 0.0, 0.0);
        pump(400);
        let top = top_line();
        assert!((98..=101).contains(&top), "{top}");
        for _ in 0..5 {
            xdo(&["key", "ctrl+equal"]);
        }
        assert!(
            wait_until(&|| text_height(&view) as f64 > normal as f64 * 1.35, 3),
            "{normal} -> {}",
            text_height(&view)
        );
        assert!((term.font_scale() - 1.5).abs() < 0.01, "terminals too: {}", term.font_scale());
        pump(300);
        assert!(
            (top_line() - top).abs() <= 1,
            "the same text stays in view: {top} -> {}",
            top_line()
        );
        assert_eq!(fixed(), fixed_before, "tab names keep their size");
        assert_eq!(grown(1.3), Vec::<String>::new(), "side panels zoom along");
        screenshot(&h.app.window, "zoom-editor");

        // Ctrl + wheel over the text; a plain wheel only scrolls.
        let zoomed = text_height(&view);
        let (x, y) = window_point(&h, view.parent().unwrap().upcast_ref());
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(80);
        xdo(&["click", "5"]);
        pump(200);
        assert_eq!(text_height(&view), zoomed);
        xdo(&["keydown", "ctrl", "click", "--repeat", "2", "5", "keyup", "ctrl"]);
        assert!(wait_until(&|| text_height(&view) < zoomed, 3), "Ctrl + wheel zooms out");
        assert!((term.font_scale() - 1.3).abs() < 0.01, "{}", term.font_scale());

        // A diff opened while zoomed is zoomed, and its sides line up.
        // The explorer makes room for it.
        click_widget(&h, &named_widget(&page, "project-close"));
        assert!(wait_until(&|| !tree.is_mapped(), 3));
        h.app.open_changes(&repo.join("small.txt"), false).unwrap();
        let doc = shown_doc(&page);
        let left = named_widget(&doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        click_widget(&h, &named_widget(&doc, "diff-layout-split"));
        let position = named_widget(&doc, "diff-position").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| position.label() == "2 changes" && right.is_mapped(), 3));
        // "d" is line 3 on the left, 5 on the right (bottoms: see the diff test).
        let level = || {
            let y = |v: &gtk4::TextView, line: i32| {
                let (top, height) = v.line_yrange(&v.buffer().iter_at_line(line).unwrap());
                top + height
            };
            y(&left, 3) == y(&right, 5) && y(&left, 4) == y(&right, 6)
        };
        assert!(wait_until(&level, 3), "level when opened zoomed");
        let at_130 = text_height(&right);
        assert!(at_130 > normal);
        right.grab_focus();
        for _ in 0..4 {
            xdo(&["key", "ctrl+equal"]);
        }
        assert!(wait_until(&|| text_height(&right) > at_130 && level(), 3), "level after zooming");
        assert_eq!(text_height(&left), text_height(&right));
        pump(300);
        screenshot(&h.app.window, "zoom-diff");
        click_widget(&h, &named_widget(&doc, "diff-layout-inline"));
        let inline = named_widget(&doc, "diff-inline").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| inline.is_mapped(), 3));
        assert_eq!(text_height(&inline), text_height(&right));
        pump(400);
        screenshot(&h.app.window, "zoom-diff-inline");
        click_widget(&h, &named_widget(&doc, "diff-layout-split"));

        // Reset from a terminal while the diff is hidden.
        h.app.focus_pane(pane);
        assert!(wait_until(&|| !right.is_mapped() && term.has_focus(), 3));
        xdo(&["key", "ctrl+0"]);
        assert!(wait_until(&|| term.font_scale() == 1.0, 3));
        pump(200);
        h.app.open_changes(&repo.join("small.txt"), false).unwrap();
        assert!(wait_until(&|| right.is_mapped(), 3), "the same diff tab");
        assert!(
            wait_until(&|| text_height(&right) == normal && level(), 3),
            "level after a hidden reset"
        );
        assert_eq!(text_height(&view), normal);
        assert_eq!(fixed(), fixed_before);

        // Ctrl + wheel over the workspaces and over the right panel zooms too.
        h.app.run_action("source-control");
        let branch = named_widget(&page, "scm-branch");
        assert!(wait_until(&|| branch.is_mapped() && branch.width() > 0, 3));
        pump(400);
        h.app.run_action("zoom-reset");
        pump(200);
        // GTK does not restyle a hidden page, so this one is measured while shown.
        let scm = || {
            [
                line(&branch),
                line(&named_widget(&page, "scm-message")),
                natural(&named_widget(&page, "scm-commit")),
                natural(&named_widget(&page, "scm-row-small.txt")),
            ]
        };
        assert!(wait_until(
            &|| widgets(&page).iter().any(|w| w.widget_name() == "scm-row-small.txt"),
            5
        ));
        // Restyled at 100% once its text is as high as the sidebar's was then.
        assert_eq!(term.font_scale(), 1.0);
        assert!(wait_until(&|| line(&branch) == panels_before[0].1, 5), "{:?}", scm());
        let scm_before = scm();
        for (n, over) in [by_class(&h, "ws-name")[0].clone(), branch.clone()].iter().enumerate() {
            let (x, y) = window_point(&h, over);
            xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
            pump(80);
            xdo(&["keydown", "ctrl", "click", "4", "keyup", "ctrl"]);
            let want = 1.1 + n as f64 * 0.1;
            assert!(wait_until(&|| (term.font_scale() - want).abs() < 0.01, 3), "{}", term.font_scale());
        }
        for (action, times, name) in [
            ("zoom-in", 3, "150"),
            ("zoom-in", 15, "300"),
            ("zoom-out", 25, "50"),
            ("zoom-reset", 1, "100"),
        ] {
            for _ in 0..times {
                h.app.run_action(action);
            }
            pump(400);
            screenshot(&h.app.window, &format!("zoom-panels-scm-{name}"));
            match name {
                "150" => assert!(
                    wait_until(
                        &|| scm().iter().zip(&scm_before).all(|(now, was)| *now as f64 >= *was as f64 * 1.3),
                        5
                    ),
                    "Source Control zooms: {scm_before:?} -> {:?}",
                    scm()
                ),
                "100" => assert!(wait_until(&|| scm() == scm_before, 5), "{scm_before:?} -> {:?}", scm()),
                _ => {}
            }
            click_widget(&h, &named_widget(&page, "panel-switch-explorer"));
            pump(400);
            screenshot(&h.app.window, &format!("zoom-panels-explorer-{name}"));
            if name == "100" {
                assert!(
                    wait_until(&|| panels() == panels_before, 5),
                    "reset puts the side panels back: {panels_before:?} -> {:?}",
                    panels()
                );
                assert_eq!(h.app.split.position(), sidebar_width, "and the sidebar's width");
            }
            if name == "50" {
                // A width dragged while zoomed is kept.
                h.app.split.set_position(420);
                pump(100);
                h.app.run_action("zoom-reset");
                pump(300);
                assert_eq!(h.app.split.position(), 420);
                h.app.split.set_position(sidebar_width);
                pump(100);
            }
            // The panel's own buttons stay inside the window at every zoom.
            let close = named_widget(&page, "project-close");
            let b = close.compute_bounds(&h.app.window).unwrap();
            assert!(b.x() + b.width() <= h.app.window.width() as f32, "{name}%: close button cut off");
            h.app.run_action("source-control");
            pump(300);
        }
    });
}

#[test]
fn project_editor_replace_one_and_all_are_file_local_and_undoable() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-replace");
        h.app.inner.borrow_mut().config.editor.autosave = false;
        let repo = h.root.join("project");
        std::fs::create_dir(&repo).unwrap();
        let file = repo.join("a.txt");
        let other = repo.join("b.txt");
        let contents = "One two ONE one\n";
        std::fs::write(&file, contents).unwrap();
        std::fs::write(&other, contents).unwrap();
        h.app.new_workspace(Some("replace"), Some(repo)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|l| l == "a.txt"), 3));
        tree.emit_by_name::<()>("activate", &[&0u32]);
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| t.is_editable()), 3));
        let view = shown_editor(&page).unwrap();
        view.grab_focus();
        let doc = shown_doc(&page);
        xdo(&["key", "ctrl+f"]);
        pump(120);
        let replace = named_widget(&doc, "editor-replace");
        assert!(!replace.is_mapped());
        xdo(&["type", "one"]);
        assert!(wait_until(&|| label_texts(&doc).iter().any(|t| t == "1 of 3"), 2));
        click_widget(&h, &named_widget(&doc, "toggle-replace"));
        assert!(replace.is_mapped());
        xdo(&["type", "three"]);
        pump(150);
        screenshot(&h.app.window, "editor-replace");
        click_widget(&h, &named_widget(&doc, "replace-one"));
        assert_eq!(preview_text(&view), "three two ONE one\n");
        assert_eq!(view.buffer().selection_bounds().unwrap().0.offset(), 10);
        click_widget(&h, &named_widget(&doc, "replace-all"));
        assert_eq!(preview_text(&view), "three two three three\n");
        assert_eq!(file_tabs(&page), [("a.txt".to_string(), false)]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| view.has_focus(), 2));
        xdo(&["key", "ctrl+z"]);
        assert!(wait_until(&|| preview_text(&view) == "three two ONE one\n", 2));
        view.buffer().place_cursor(&view.buffer().start_iter());
        xdo(&["key", "ctrl+h"]);
        assert!(wait_until(&|| replace.is_mapped() && replace.focus_child().is_some(), 2));
        assert!(
            wait_until(&|| label_texts(&doc).iter().any(|t| t == "1 of 2"), 2),
            "{:?}",
            label_texts(&doc)
        );
        xdo(&["key", "ctrl+a", "BackSpace"]);
        pump(100);
        assert!(replace.clone().downcast::<gtk4::Entry>().unwrap().text().is_empty());
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| preview_text(&view) == "three two  one\n", 2),
            "{:?}",
            preview_text(&view)
        );
        xdo(&["key", "ctrl+alt+Return"]);
        assert!(wait_until(&|| preview_text(&view) == "three two  \n", 2));
        assert!(!named_widget(&doc, "replace-all").is_sensitive());
        xdo(&["key", "ctrl+alt+Return", "ctrl+s"]);
        assert!(wait_until(&|| std::fs::read_to_string(&file).unwrap() == "three two  \n", 3));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), contents);

        // Even a short replacement can push an otherwise editable file over the limit.
        let large = "one ".repeat(1024);
        view.buffer().set_text(&large);
        assert!(wait_until(&|| named_widget(&doc, "replace-all").is_sensitive(), 2));
        replace.downcast::<gtk4::Entry>().unwrap().set_text(&"x".repeat(1024));
        click_widget(&h, &named_widget(&doc, "replace-all"));
        assert_eq!(preview_text(&view), large);
        assert!(label_texts(&doc).iter().any(|label| label == "Over 1 MiB"));
        view.buffer().set_modified(false);
    });
}

#[test]
fn project_explorer_opens_files_in_editor_tabs_that_edit_and_save() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-edit");
        let repo = h.root.join("project");
        std::fs::create_dir(&repo).unwrap();
        let file = repo.join("main.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let external_log = h.root.join("external-editor");
        let external = fake_program(&h, "code", &external_log);
        {
            let mut i = h.app.inner.borrow_mut();
            i.config.editor.command = external.display().to_string();
            i.config.editor.autosave = false;
        }
        let (wid, pane) = h.app.new_workspace(Some("edit"), Some(repo)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|t| t == "main.rs"), 3));
        let file_row = widgets(&tree)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .find(|label| label.label() == "main.rs")
            .unwrap();
        // A single click opens a preview tab and leaves the focus in the tree.
        click_widget(&h, &file_row);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|t| preview_text(&t) == "fn main() {}\n"),
            3
        ));
        let text = shown_editor(&page).unwrap();
        assert_eq!(file_tabs(&page), [("main.rs".to_string(), true)]);
        // A double click (well after that click) keeps the tab and moves the
        // cursor into the editor.
        pump(600);
        let (x, y) = window_point(&h, file_row.upcast_ref());
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(80);
        xdo(&["click", "--repeat", "2", "--delay", "60", "1"]);
        assert!(
            wait_until(&|| text.is_editable() && text.has_focus(), 2),
            "a double click in Explorer must focus the in-app editor"
        );
        assert_eq!(file_tabs(&page), [("main.rs".to_string(), false)]);
        assert!(!external_log.exists(), "the configured external editor must stay closed");
        xdo(&["key", "ctrl+End"]);
        xdo(&["type", "// edited here"]);
        pump(1200);
        assert!(text.buffer().is_modified());
        assert!(
            widgets(&page)
                .iter()
                .any(|w| w.has_css_class("file-tab") && w.has_css_class("tab-dirty")),
            "the tab marks unsaved edits"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn main() {}\n");
        xdo(&["key", "ctrl+s"]);
        assert!(wait_until(
            &|| { !text.buffer().is_modified() && std::fs::read_to_string(&file).unwrap().ends_with("// edited here") },
            3
        ));
        assert_eq!(h.app.inner.borrow().state.workspace(wid).unwrap().panes(), [pane]);

        // Simulate a coding agent writing the file while the editor has it open.
        xdo(&["type", " and a draft"]);
        pump(100);
        std::fs::write(&file, "// agent edit\n").unwrap();
        let doc = shown_doc(&page);
        click_widget(&h, &named_widget(&doc, "project-save"));
        let status = named_widget(&doc, "project-edit-status").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| status.label().contains("changed on disk"), 3));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "// agent edit\n");
        assert!(preview_text(&text).ends_with(" and a draft"));

        assert!(text.is_mapped() && text.buffer().is_modified());
        assert!(h.app.close_pane(pane, true, false).is_err());
        assert!(h.app.close_workspace(wid, true, false).is_err());
        h.app.window.close();
        assert!(h.app.window.is_mapped());

        let reload = named_widget(&doc, "project-reload");
        click_widget(&h, &reload);
        let dialog = h.app.window.visible_dialog().unwrap().downcast::<adw::AlertDialog>().unwrap();
        let discard = widgets(&dialog)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.label().as_deref() == Some("Discard and Reload"))
            .unwrap();
        click_widget(&h, &discard);
        assert!(wait_until(&|| h.app.window.visible_dialog().is_none(), 3));
        assert!(wait_until(
            &|| !text.buffer().is_modified() && preview_text(&text) == "// agent edit\n",
            3
        ));
        assert!(text.is_editable());

        // Closing the file tab goes back to the terminal.
        h.app.run_action("close-pane");
        assert!(wait_until(&|| term.has_focus(), 3));
        assert!(file_tabs(&page).is_empty());
        term.feed(b"\x1b[2J\x1b[H  --> main.rs:1:4\r\n");
        pump(300);
        let pop = open_link_popover(&h, &term, 9, 0);
        let edit = widgets(&pop)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.action_name().as_deref() == Some("link.edit"))
            .unwrap();
        edit.emit_clicked();
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|t| t.is_editable() && t.has_focus()),
            3
        ));
        assert_eq!(file_tabs(&page), [("main.rs".to_string(), false)], "Open in Editor keeps the tab");
        let text = shown_editor(&page).unwrap();
        let buffer = text.buffer();
        assert_eq!(buffer.iter_at_mark(&buffer.get_insert()).line_offset(), 3);
        xdo(&["type", "accepted "]);
        xdo(&["key", "ctrl+s"]);
        assert!(wait_until(
            &|| { !buffer.is_modified() && std::fs::read_to_string(&file).unwrap() == "// accepted agent edit\n" },
            3
        ));
        assert!(!external_log.exists());
    });
}

#[test]
fn project_editor_shows_the_first_line_and_scrolls_with_the_mouse() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-scroll");
        let repo = h.root.join("home/project");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("short.txt"), "first line\nsecond line\nthird line\n").unwrap();
        let long = (1..=200).map(|n| format!("line {n}\n")).collect::<String>();
        std::fs::write(repo.join("long.txt"), &long).unwrap();

        h.app.new_workspace(Some("scroll"), Some(repo)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("explore-project");
        let tree = named_widget(&page, "project-tree");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|label| label == "short.txt"), 3));
        let open = |name: &str| {
            let row = widgets(&tree)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .find(|label| label.label() == name)
                .unwrap();
            click_widget(&h, &row);
            assert!(wait_until(&|| shown_editor(&page).is_some_and(|view| view.is_editable()), 3));
            pump(350);
            shown_editor(&page).unwrap()
        };
        let assert_first_line_visible = |view: &gtk4::TextView| {
            let (y, height) = view.line_yrange(&view.buffer().start_iter());
            let visible = view.visible_rect();
            assert!(
                y >= visible.y() && y + height <= visible.y() + visible.height(),
                "first line at {y} with height {height}, viewport {visible:?}"
            );
        };
        assert_first_line_visible(&open("short.txt"));
        let view = open("long.txt");
        assert_first_line_visible(&view);
        let top = view.visible_rect().y();
        let (x, y) = window_point(&h, view.upcast_ref());
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        xdo(&["click", "--repeat", "6", "--delay", "30", "5"]);
        assert!(
            wait_until(&|| view.visible_rect().y() > top, 3),
            "the wheel scrolls down over the editor"
        );
        xdo(&["click", "--repeat", "12", "--delay", "30", "4"]);
        assert!(wait_until(&|| view.visible_rect().y() <= top, 3), "the wheel returns to the top");
        assert_first_line_visible(&view);
    });
}

#[test]
fn project_explorer_browses_and_previews_in_one_tab_with_workspace_local_state() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-tree");
        let repo = h.root.join("home/project");
        let src = repo.join("src");
        std::fs::create_dir_all(&src).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        std::os::unix::fs::symlink(&repo, repo.join("linked")).unwrap();
        std::fs::write(repo.join(".gitignore"), ".ignored\n").unwrap();
        std::fs::write(repo.join(".ignored"), "ignored\n").unwrap();
        std::fs::write(src.join("binary"), b"\xff\0").unwrap();
        std::fs::write(src.join("large"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
        for i in 0..40 {
            std::fs::write(src.join(format!("row-{i:02}")), format!("file {i}\n")).unwrap();
        }

        let (workspace, pane) = h.app.new_workspace(Some("project"), Some(src.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let list = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        let selection = list.model().and_downcast::<gtk4::SingleSelection>().unwrap();
        let tree = selection.model().and_downcast::<gtk4::TreeListModel>().unwrap();
        let status = || {
            named_widget(&shown_doc(&page), "file-preview-status")
                .downcast::<gtk4::Label>()
                .unwrap()
        };
        let default_app = || named_widget(&shown_doc(&page), "project-default-app");
        let header_button = widgets(&h.app.window)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.action_name().as_deref() == Some("app.explore-project"))
            .unwrap();
        click_widget(&h, &header_button);
        // linked, src, .gitignore, .ignored
        assert!(wait_until(&|| tree.n_items() == 4 && list.is_mapped(), 4));
        let labels = label_texts(&list);
        assert!(labels.iter().any(|text| text == ".ignored"), "{labels:?}");
        assert!(!labels.iter().any(|text| text == ".git"), "{labels:?}");
        assert!(!tree.row(0).unwrap().is_expandable(), "linked folders stay leaf rows");

        let enter = |position| {
            list.scroll_to(position, gtk4::ListScrollFlags::FOCUS | gtk4::ListScrollFlags::SELECT, None);
            pump(150);
            xdo(&["key", "Return"]);
        };
        enter(1);
        assert!(wait_until(&|| tree.n_items() == 46, 4));
        assert!(tree.row(1).unwrap().is_expanded());
        enter(43);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v) == "file 39\n"),
            3
        ));
        let scroll = list.parent().and_downcast::<gtk4::ScrolledWindow>().unwrap().vadjustment();
        let previous_scroll = scroll.value();
        assert!(previous_scroll > 0.0);
        // The tree stays beside the file, where it was.
        assert!(list.is_mapped() && tree.row(1).unwrap().is_expanded());
        assert_eq!(selection.selected(), 43);
        assert!((scroll.value() - previous_scroll).abs() < 2.0);

        enter(2);
        assert!(wait_until(&|| status().is_mapped() && status().label().contains("binary"), 3));
        assert!(default_app().is_sensitive());
        assert_eq!(file_tabs(&page).len(), 1, "each preview replaces the last one");
        enter(3);
        assert!(wait_until(&|| status().is_mapped() && status().label().contains("1 MiB"), 3));
        enter(4);
        assert!(wait_until(&|| file_tabs(&page) == [("row-00".to_string(), true)], 3));
        std::fs::remove_file(src.join("row-00")).unwrap();
        assert!(wait_until(&|| tree.n_items() == 45, 3), "a deleted file leaves the tree");
        assert!(wait_until(
            &|| status().is_mapped() && status().label().contains("no longer exists"),
            3
        ));
        assert!(!default_app().is_sensitive());
        assert_eq!(file_tabs(&page), [("row-00".to_string(), true)]);

        let elsewhere = h.root.join("home/elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("different"), "other workspace\n").unwrap();
        let (other, _) = h.app.new_workspace(Some("other"), Some(elsewhere)).unwrap();
        assert_ne!(other, workspace);
        let other_page = h.app.stack.visible_child().unwrap();
        let other_tree = named_widget(&other_page, "project-tree");
        assert!(!other_tree.is_mapped(), "new workspaces start closed");
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&other_tree).iter().any(|l| l == "different"), 4));
        h.app.select_workspace(workspace);
        assert!(
            status().is_mapped() && status().label().contains("no longer exists"),
            "switching back shows the same file tab"
        );

        h.app.window.set_default_size(480, 400);
        pump(350);
        assert!(status().is_mapped() && status().width() > 0);
        assert!(h.app.window.width() <= 480);
        screenshot(&h.app.window, "project-preview-narrow");
        h.app.focus_pane(pane);
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        assert!(wait_until(&|| term.is_mapped() && term.width() >= page.width() / 2, 3));
        screenshot(&h.app.window, "project-tree-narrow");
    });
}

#[test]
fn project_explorer_shows_file_kinds_git_letters_and_a_diff_of_the_open_file() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-git");
        let repo = h.root.join("home/gitproj");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("app.rs"), "one\ntwo\n-- kept comment\nfour\n").unwrap();
        git(&["add", "app.rs"]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("app.rs"), "one\nTWO\nfour\n").unwrap();
        std::fs::write(repo.join("notes.md"), "new\n").unwrap();

        let (_workspace, pane) = h.app.new_workspace(Some("gitproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let list = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        let marks = || {
            let mut found = Vec::new();
            all_by_class(&list.clone().upcast(), "git-mark", &mut found);
            found
                .into_iter()
                .filter(|w| w.is_visible())
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .map(|l| l.label().to_string())
                .collect::<Vec<_>>()
        };
        assert!(
            wait_until(&|| marks().contains(&"M".to_string()) && marks().contains(&"U".to_string()), 5),
            "{:?}",
            marks()
        );
        let mut icons = Vec::new();
        all_by_class(&list.clone().upcast(), "ft-rust", &mut icons);
        assert_eq!(icons.len(), 1, "app.rs gets the Rust icon colour");
        let mut docs = Vec::new();
        all_by_class(&list.clone().upcast(), "ft-doc", &mut docs);
        assert_eq!(docs.len(), 1, "notes.md gets the document icon colour");

        // Open app.rs (rows: app.rs, notes.md) and show its diff.
        list.scroll_to(0, gtk4::ListScrollFlags::FOCUS | gtk4::ListScrollFlags::SELECT, None);
        pump(150);
        xdo(&["key", "Return"]);
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v) == "one\nTWO\nfour\n"),
            3
        ));
        let view = shown_editor(&page).unwrap();
        let doc = shown_doc(&page);
        let diff_button = named_widget(&doc, "project-diff").downcast::<gtk4::Button>().unwrap();
        assert!(wait_until(&|| diff_button.is_mapped(), 3), "a changed file offers its diff");
        click_widget(&h, &diff_button);
        // The diff opens as its own tab, side by side.
        assert!(
            wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "app.rs (Working Tree)"), 3),
            "{:?}",
            file_tabs(&page)
        );
        let diff_doc = shown_doc(&page);
        // The test window is narrow, so "auto" goes inline: pick side by side.
        let split = named_widget(&diff_doc, "diff-layout-split");
        assert!(wait_until(&|| split.is_mapped() && split.width() > 0, 3));
        click_widget(&h, &split);
        let left = named_widget(&diff_doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        let right = named_widget(&diff_doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(
            &|| left.is_mapped() && preview_text(&left) == "one\ntwo\n-- kept comment\nfour\n",
            3
        ));
        assert_eq!(preview_text(&right), "one\nTWO\nfour\n");
        let position = named_widget(&diff_doc, "diff-position").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| position.label() == "1 change", 3), "{}", position.label());
        let tagged = |v: &gtk4::TextView, line: i32, tag: &str| {
            let b = v.buffer();
            let t = b.tag_table().lookup(tag).unwrap();
            b.iter_at_line(line).unwrap().has_tag(&t)
        };
        assert!(tagged(&right, 1, "diff-add-line") && !tagged(&right, 0, "diff-add-line"));
        assert!(tagged(&left, 1, "diff-del-line") && tagged(&left, 2, "diff-del-line"));
        assert!(!tagged(&left, 3, "diff-del-line"));
        screenshot(&h.app.window, "project-diff");

        // Back to the editor tab of the same file.
        let editor_tab = widgets(&page)
            .into_iter()
            .find(|w| {
                w.has_css_class("file-tab")
                    && widgets(w)
                        .iter()
                        .any(|l| l.downcast_ref::<gtk4::Label>().is_some_and(|l| l.label() == "app.rs"))
            })
            .unwrap();
        click_widget(&h, &editor_tab);
        assert!(wait_until(&|| view.is_mapped() && !left.is_mapped(), 3));

        assert!(view.is_editable());

        // Closing fades the explorer out; the file tab stays and takes the whole width.
        let narrow = view.width();
        click_widget(&h, &named_widget(&page, "project-close"));
        assert!(wait_until(&|| !list.is_mapped() && view.is_mapped() && view.width() > narrow, 3));
        assert!(view.has_focus());
        // Its terminal is one tab away.
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        h.app.run_action("prev-tab");
        assert!(wait_until(&|| term.is_mapped() && term.has_focus() && !view.is_mapped(), 3));
    });
}

#[test]
fn project_explorer_greys_out_what_git_ignores() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-ignored");
        let repo = test_repo(&h, "ignoreproj", &[(".gitignore", "build/\n*.log\n"), ("app.rs", "a\n")], &[]);
        std::fs::create_dir_all(repo.join("build/deep")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        for f in ["build/out.py", "build/deep/x.txt", "src/lib.rs", "src/run.log", "top.log"] {
            std::fs::write(repo.join(f), "x\n").unwrap();
        }
        h.app.new_workspace(Some("ignoreproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let list = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        let names = |ignored: bool| {
            let mut names: Vec<String> = widgets(&list)
                .into_iter()
                .filter(|w| w.is_mapped() && !w.has_css_class("git-mark") && w.has_css_class("git-ignored") == ignored)
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .map(|l| l.label().to_string())
                .collect();
            names.sort();
            names
        };
        assert!(wait_until(&|| names(true) == ["build", "top.log"], 5), "{:?}", names(true));
        assert_eq!(names(false), [".gitignore", "app.rs", "src"]);

        // Folders opened later: all of an ignored one, only the match in another.
        let expand = |name: &str| {
            let model = list.model().unwrap();
            let row = (0..model.n_items())
                .filter_map(|i| model.item(i).and_downcast::<gtk4::TreeListRow>())
                .zip(label_rows(&list))
                .find(|(_, l)| l == name)
                .unwrap()
                .0;
            row.set_expanded(true);
        };
        expand("src");
        assert!(
            wait_until(&|| names(true) == ["build", "run.log", "top.log"], 3),
            "{:?}",
            names(true)
        );
        expand("build");
        assert!(
            wait_until(&|| names(true) == ["build", "deep", "out.py", "run.log", "top.log"], 3),
            "{:?}",
            names(true)
        );
        assert!(names(false).contains(&"lib.rs".to_string()));
        pump(300);
        screenshot(&h.app.window, "project-ignored");

        // A changed .gitignore repaints the rows on screen by itself.
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        assert!(
            wait_until(
                &|| names(true) == ["run.log", "top.log"] && names(false).contains(&"build".to_string()),
                5
            ),
            "{:?}",
            names(true)
        );
    });
}

/// The row of `name` in the explorer tree on screen.
fn tree_label(page: &gtk4::Widget, name: &str) -> Option<gtk4::Widget> {
    widgets(&named_widget(page, "project-tree"))
        .into_iter()
        .find(|w| w.is_mapped() && w.has_css_class("tree-name") && w.downcast_ref::<gtk4::Label>().is_some_and(|l| l.label() == name))
}

/// The names in the explorer tree, top to bottom, and its open explorer page.
fn open_tree(h: &Harness, name: &str, repo: &std::path::Path, first: &str) -> (gtk4::Widget, gtk4::ListView) {
    h.app.new_workspace(Some(name), Some(repo.to_path_buf())).unwrap();
    let page = h.app.stack.visible_child().unwrap();
    h.app.run_action("explore-project");
    let list = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
    assert!(wait_until(&|| tree_label(&page, first).is_some(), 5), "{:?}", label_rows(&list));
    pump(400); // Let the panel slide into place before aiming the pointer.
    (page, list)
}

/// The entry in which a name is being typed.
fn name_entry(page: &gtk4::Widget) -> Option<gtk4::Entry> {
    widgets(page)
        .into_iter()
        .filter(|w| w.widget_name() == "project-name" && w.is_mapped())
        .find_map(|w| w.downcast().ok())
}

fn wait_name_entry(page: &gtk4::Widget) -> gtk4::Entry {
    assert!(
        wait_until(&|| name_entry(page).is_some_and(|e| e.focus_child().is_some()), 3),
        "a name can be typed"
    );
    pump(80);
    name_entry(page).unwrap()
}

fn toast_texts(h: &Harness) -> Vec<String> {
    widgets(&h.app.window)
        .into_iter()
        .filter(|w| w.css_name() == "toast" && w.is_mapped())
        .flat_map(|t| label_texts(&t))
        .collect()
}

#[test]
fn explorer_makes_and_renames_files_in_place() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-names");
        let repo = test_repo(&h, "namesproj", &[("a.txt", "a\n"), ("main.rs", "fn main() {}\n")], &[]);
        std::fs::create_dir(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/lib.rs"), "\n").unwrap();
        let (page, list) = open_tree(&h, "namesproj", &repo, "src");

        // New File with a folder selected: the folder opens and the name is typed in it.
        click_widget(&h, &tree_label(&page, "src").unwrap());
        assert!(wait_until(&|| tree_label(&page, "lib.rs").is_some(), 3));
        pump(300);
        click_widget(&h, &named_widget(&page, "project-new-file"));
        let entry = wait_name_entry(&page);
        xdo(&["type", "health.rs"]);
        assert!(wait_until(&|| entry.text() == "health.rs", 2));
        // A file made by a program meanwhile must not disturb the typing.
        std::fs::write(repo.join("src/agent.rs"), "\n").unwrap();
        pump(500);
        assert_eq!(name_entry(&page).unwrap().text(), "health.rs");
        screenshot(&h.app.window, "explorer-new-file");
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| repo.join("src/health.rs").is_file(), 3));
        assert!(
            wait_until(&|| file_tabs(&page) == [("health.rs".to_string(), false)], 3),
            "opened to edit"
        );
        assert!(
            wait_until(
                &|| label_rows(&list) == ["src", "agent.rs", "health.rs", "lib.rs", "a.txt", "main.rs"],
                3
            ),
            "{:?}",
            label_rows(&list)
        );

        // F2 selects the name without its extension; the open tab follows.
        click_widget(&h, &tree_label(&page, "main.rs").unwrap());
        assert!(wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "main.rs"), 3));
        xdo(&["key", "F2"]);
        let entry = wait_name_entry(&page);
        assert_eq!(entry.selection_bounds(), Some((0, 4)));
        // A name that is taken is refused and stays to be corrected.
        xdo(&["type", "a.txt"]);
        xdo(&["key", "shift+End", "BackSpace"]);
        assert!(wait_until(&|| entry.text() == "a.txt", 2), "{}", entry.text());
        assert!(entry.has_css_class("error"));
        xdo(&["key", "Return"]);
        pump(200);
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
        assert!(name_entry(&page).is_some());
        screenshot(&h.app.window, "explorer-rename-taken");
        xdo(&["key", "ctrl+a"]);
        xdo(&["type", "app.rs"]);
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| repo.join("app.rs").is_file() && !repo.join("main.rs").exists(), 3));
        assert!(
            wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "app.rs"), 3),
            "{:?}",
            file_tabs(&page)
        );
        assert!(wait_until(
            &|| shown_editor(&page).is_some_and(|v| preview_text(&v) == "fn main() {}\n"),
            3
        ));
        assert!(wait_until(
            &|| tree_label(&page, "app.rs").is_some() && tree_label(&page, "main.rs").is_none(),
            3
        ));

        // Esc drops a new name; the explorer stays open.
        list.grab_focus();
        click_widget(&h, &named_widget(&page, "project-new-folder"));
        wait_name_entry(&page);
        xdo(&["type", "nothing"]);
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| name_entry(&page).is_none(), 2));
        assert!(!repo.join("nothing").exists() && !repo.join("src/nothing").exists());
        assert!(list.is_mapped());
    });
}

#[test]
fn explorer_trash_closes_the_tab_and_undo_brings_the_file_back() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-trash");
        let repo = test_repo(&h, "trashproj", &[("keep.txt", "keep\n"), ("old notes.txt", "old\n")], &[]);
        let (page, _) = open_tree(&h, "trashproj", &repo, "old notes.txt");
        click_widget(&h, &tree_label(&page, "old notes.txt").unwrap());
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| t.is_editable()), 3));

        // Unsaved edits are never thrown away.
        h.app.inner.borrow_mut().config.editor.autosave = false;
        h.app.apply_config();
        shown_editor(&page).unwrap().buffer().insert_at_cursor("draft ");
        named_widget(&page, "project-tree").grab_focus();
        pump(100);
        xdo(&["key", "Delete"]);
        assert!(
            wait_until(&|| toast_texts(&h).iter().any(|t| t.contains("unsaved edits")), 3),
            "{:?}",
            toast_texts(&h)
        );
        assert!(repo.join("old notes.txt").exists());
        let buffer = shown_editor(&page).unwrap().buffer();
        buffer.set_text("old\n");
        buffer.set_modified(false);

        xdo(&["key", "Delete"]);
        assert!(wait_until(&|| !repo.join("old notes.txt").exists(), 3));
        assert!(wait_until(&|| tree_label(&page, "old notes.txt").is_none(), 3));
        assert!(wait_until(&|| file_tabs(&page).is_empty(), 3), "{:?}", file_tabs(&page));
        // The message about the refused try is dismissed first.
        let undo = || {
            widgets(&h.app.window)
                .into_iter()
                .filter(|w| w.is_mapped() && w.width() > 0)
                .find(|w| {
                    w.downcast_ref::<gtk4::Button>()
                        .is_some_and(|b| b.label().as_deref() == Some("Undo"))
                })
        };
        assert!(wait_until(&|| undo().is_some(), 10), "{:?}", toast_texts(&h));
        pump(400);
        screenshot(&h.app.window, "explorer-trash");
        click_widget(&h, &undo().unwrap());
        assert!(wait_until(&|| repo.join("old notes.txt").exists(), 3), "{:?}", toast_texts(&h));
        assert_eq!(std::fs::read_to_string(repo.join("old notes.txt")).unwrap(), "old\n");
        assert!(wait_until(&|| tree_label(&page, "old notes.txt").is_some(), 3));
    });
}

#[test]
fn explorer_follows_the_disk_and_counts_changes_in_closed_folders() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-live");
        let repo = h.root.join("home/liveproj");
        for dir in ["helm/atlas", "src/api", "docs"] {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
        }
        for file in [
            "helm/atlas/Chart.yaml",
            "src/api/users.rs",
            "src/main.rs",
            "docs/file10.md",
            "docs/file2.md",
        ] {
            std::fs::write(repo.join(file), "one\n").unwrap();
        }
        let repo = test_repo(&h, "liveproj", &[("README.md", "one\n")], &[]);
        let (page, list) = open_tree(&h, "liveproj", &repo, "helm/atlas");
        assert_eq!(label_rows(&list), ["docs", "helm/atlas", "src", "README.md"]);
        let left = |name: &str| tree_label(&page, name).unwrap().compute_bounds(&list).unwrap().x();
        assert_eq!(left("docs"), left("README.md"), "names of folders and files line up");
        assert!(wait_until(
            &|| named_widget(&page, "project-branch").downcast::<gtk4::Label>().unwrap().label() == "main",
            3
        ));
        let mark = |name: &str| {
            let line = tree_label(&page, name)?.parent()?;
            let mark = widgets(&line).into_iter().find(|w| w.has_css_class("git-mark") && w.is_mapped())?;
            Some(mark.downcast::<gtk4::Label>().unwrap().label().to_string())
        };
        click_widget(&h, &tree_label(&page, "src").unwrap());
        assert!(wait_until(&|| tree_label(&page, "api").is_some(), 3));
        // An agent changes a file and adds another: letters, and a count on the closed folder.
        std::fs::write(repo.join("src/api/users.rs"), "two\n").unwrap();
        std::fs::write(repo.join("src/main.rs"), "two\n").unwrap();
        std::fs::write(repo.join("src/new.rs"), "new\n").unwrap();
        assert!(
            wait_until(&|| mark("api").as_deref() == Some("1") && mark("new.rs").as_deref() == Some("U"), 6),
            "{:?} {:?}",
            mark("api"),
            mark("new.rs")
        );
        assert_eq!(mark("main.rs").as_deref(), Some("M"));
        assert_eq!(mark("src"), None, "an open folder shows the changes itself");
        assert!(tree_label(&page, "main.rs").unwrap().has_css_class("git-modified"));
        assert_eq!(
            label_rows(&list),
            ["docs", "helm/atlas", "src", "api", "main.rs", "new.rs", "README.md"]
        );
        pump(400);
        screenshot(&h.app.window, "explorer-live");
        // Closed, the folder adds them up.
        click_widget(&h, &tree_label(&page, "src").unwrap());
        assert!(wait_until(&|| mark("src").as_deref() == Some("3"), 3), "{:?}", mark("src"));
        // A second folder beside `atlas` ends the shared row.
        std::fs::create_dir(repo.join("helm/other")).unwrap();
        assert!(wait_until(&|| tree_label(&page, "helm").is_some(), 3), "{:?}", label_rows(&list));
        // Numbers sort as numbers; ← closes, → opens.
        click_widget(&h, &tree_label(&page, "docs").unwrap());
        assert!(wait_until(&|| label_rows(&list)[..3] == ["docs", "file2.md", "file10.md"], 3));
        pump(300);
        xdo(&["key", "Left"]);
        assert!(wait_until(&|| tree_label(&page, "file2.md").is_none(), 3));
        xdo(&["key", "Right"]);
        assert!(wait_until(&|| tree_label(&page, "file2.md").is_some(), 3));
        // A commit in a terminal clears the letters without a click.
        for args in [
            &["add", "-A"][..],
            &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "x"],
        ] {
            assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
        }
        assert!(wait_until(&|| mark("src").is_none(), 6), "{:?}", mark("src"));
    });
}

#[test]
fn explorer_pins_the_open_folders_while_scrolling() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-pin");
        let repo = h.root.join("home/pinproj");
        std::fs::create_dir_all(repo.join("src/api")).unwrap();
        for i in 0..60 {
            std::fs::write(repo.join(format!("src/api/handler-{i:02}.rs")), "\n").unwrap();
        }
        std::fs::write(repo.join("src/main.rs"), "\n").unwrap();
        let (page, list) = open_tree(&h, "pinproj", &repo, "src");
        for name in ["src", "api"] {
            click_widget(&h, &tree_label(&page, name).unwrap());
            pump(500);
        }
        assert!(wait_until(&|| tree_label(&page, "handler-05.rs").is_some(), 3));
        let pinned = || {
            widgets(&page)
                .into_iter()
                .filter(|w| w.has_css_class("tree-pinned-row") && w.is_mapped())
                .flat_map(|w| label_texts(&w))
                .collect::<Vec<_>>()
        };
        assert!(pinned().is_empty());
        let scroll = list.parent().and_downcast::<gtk4::ScrolledWindow>().unwrap().vadjustment();
        h.point(&tree_label(&page, "handler-05.rs").unwrap());
        xdo(&["click", "--repeat", "5", "--delay", "40", "5"]);
        assert!(
            wait_until(&|| pinned() == ["src", "api"], 3),
            "{:?} at {}",
            pinned(),
            scroll.value()
        );
        pump(400);
        screenshot(&h.app.window, "explorer-pinned");
        // Moving up with the keys never hides the selected row under them.
        let selection = list.model().and_downcast::<gtk4::SingleSelection>().unwrap();
        list.scroll_to(20, gtk4::ListScrollFlags::FOCUS | gtk4::ListScrollFlags::SELECT, None);
        pump(150);
        for _ in 0..12 {
            xdo(&["key", "Up"]);
            pump(40);
            let y = selection.selected() as f64 * 24.0 - scroll.value();
            assert!(y >= 47.0 || scroll.value() == 0.0, "row {} is at {y}", selection.selected());
        }
        // A click on a pinned folder goes to it and leaves it open.
        scroll.set_value(400.0);
        assert!(wait_until(&|| pinned() == ["src", "api"], 3));
        let api = widgets(&page)
            .into_iter()
            .filter(|w| w.has_css_class("tree-pinned-row") && w.is_mapped())
            .nth(1)
            .unwrap();
        click_widget(&h, &api);
        assert!(wait_until(&|| scroll.value() == 0.0, 3), "{}", scroll.value());
        assert!(tree_label(&page, "handler-00.rs").is_some());
    });
}

#[test]
fn explorer_types_a_path_at_the_agents_prompt() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-send");
        let repo = test_repo(&h, "sendproj", &[("a.txt", "a\n"), ("my notes.md", "n\n")], &[]);
        let (page, _) = open_tree(&h, "sendproj", &repo, "a.txt");
        let pane = h.app.focused_pane().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let text = || term.text_format(vte4::Format::Text).map(|t| t.to_string()).unwrap_or_default();
        let send = |name: &str| {
            h.point(&tree_label(&page, name).unwrap());
            let line = tree_label(&page, name).unwrap().parent().unwrap();
            let button = || widgets(&line).into_iter().find(|w| w.has_css_class("row-send") && w.is_mapped());
            assert!(wait_until(&|| button().is_some_and(|b| b.width() > 0), 3), "shown on hover");
            click_widget(&h, &button().unwrap());
        };
        send("a.txt");
        assert!(
            wait_until(&|| toast_texts(&h).iter().any(|t| t == "No agent is running in this workspace"), 3),
            "{:?}",
            toast_texts(&h)
        );
        h.app.inner.borrow().panes[&pane].send_input(b"cat\n");
        pump(500);
        h.app.inner.borrow_mut().panes.get_mut(&pane).unwrap().fg_agent = Some("claude");
        send("my notes.md");
        assert!(wait_until(&|| text().contains("@\"my notes.md\" "), 3), "{}", text());
        assert!(file_tabs(&page).is_empty(), "the button does not open the file");
        // While it waits for an answer, nothing is typed.
        h.app.inner.borrow_mut().panes.get_mut(&pane).unwrap().agent = Some(("claude".into(), oxishell::agents::AgentState::Waiting, None));
        send("a.txt");
        pump(300);
        assert!(!text().contains("@a.txt"), "{}", text());
        screenshot(&h.app.window, "explorer-send");
    });
}

#[test]
fn explorer_menu_acts_on_the_entry_and_folders_slide_open() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-actions");
        h.app.inner.borrow_mut().config.appearance.theme = "github_light".into();
        h.app.apply_config();
        let repo = h.root.join("home/actproj");
        std::fs::create_dir_all(repo.join("src/api")).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        for f in [
            "src/api/users.rs",
            "src/api/teams.rs",
            "src/lib.rs",
            "src/main.rs",
            "docs/guide.md",
            "Cargo.toml",
        ] {
            std::fs::write(repo.join(f), "x\n").unwrap();
        }
        let repo = test_repo(&h, "actproj", &[("README.md", "one\n")], &[("README.md", "two\n")]);
        let (page, list) = open_tree(&h, "actproj", &repo, "src");
        let y = |name: &str| tree_label(&page, name).and_then(|l| l.compute_bounds(&list)).map(|b| b.y());
        let menu_item = |name: &str| {
            widgets(&list)
                .into_iter()
                .find(|w| w.widget_name() == format!("file-menu-{name}") && w.is_mapped() && w.width() > 0)
        };
        let choose = |row: &str, item: &str| {
            h.point(&tree_label(&page, row).unwrap());
            xdo(&["click", "3"]);
            assert!(wait_until(&|| menu_item(item).is_some(), 3), "{item} in the menu of {row}");
            click_widget(&h, &menu_item(item).unwrap());
            assert!(wait_until(&|| menu_item(item).is_none(), 3));
        };

        // The rows are at their new place at once; what is drawn slides there.
        let frames = |name: &str| {
            let start = Instant::now();
            let mut frames = Vec::new();
            while start.elapsed() < Duration::from_millis(450) {
                let w = &h.app.window;
                let snapshot = gtk4::Snapshot::new();
                gtk4::WidgetPaintable::new(Some(&list.parent().unwrap().parent().unwrap())).snapshot(&snapshot, 300.0, 300.0);
                // Nothing to draw between a change and the next layout.
                let Some(node) = snapshot.to_node() else {
                    pump(1);
                    continue;
                };
                let texture = w.renderer().unwrap().render_texture(node, None);
                let mut bytes = vec![0; (texture.width() * texture.height() * 4) as usize];
                texture.download(&mut bytes, texture.width() as usize * 4);
                frames.push((bytes, texture));
                pump(12);
            }
            if let Some(dir) = std::env::var_os("OXISHELL_SCREENSHOTS") {
                for (i, (_, t)) in frames.iter().enumerate().take(14) {
                    t.save_to_png(PathBuf::from(&dir).join(format!("{name}-{i:02}.png"))).unwrap();
                }
            }
            let mut steps: Vec<_> = frames.into_iter().map(|(bytes, _)| bytes).collect();
            steps.dedup();
            steps.len()
        };
        // Not with a click: waiting for it to be handled takes most of the motion.
        let rows = list.model().and_downcast::<gtk4::SingleSelection>().unwrap();
        let rows = rows.model().and_downcast::<gtk4::TreeListModel>().unwrap();
        let src = rows.row(1).unwrap();
        src.set_expanded(true);
        while y("lib.rs").is_none() {
            pump(1);
        }
        assert!(frames("slide-open") > 4, "the rows glide open");
        src.set_expanded(false);
        assert!(frames("slide-close") > 4, "the rows glide shut");
        assert!(y("lib.rs").is_none());

        // New File… on a closed folder opens it first.
        h.point(&tree_label(&page, "docs").unwrap());
        xdo(&["click", "3"]);
        assert!(wait_until(&|| menu_item("new-file").is_some(), 3));
        pump(200);
        screenshot(&menu_item("new-file").unwrap().parent().unwrap(), "explorer-menu-folder");
        assert!(menu_item("open-changes").is_none());
        click_widget(&h, &menu_item("new-file").unwrap());
        wait_name_entry(&page);
        xdo(&["type", "api/v1.md"]);
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| repo.join("docs/api/v1.md").is_file(), 3));
        assert!(wait_until(&|| tree_label(&page, "v1.md").is_some(), 4), "{:?}", label_rows(&list));

        // Rename a folder: it stays open and keeps its files.
        choose("docs", "rename");
        let entry = wait_name_entry(&page);
        assert_eq!(entry.text(), "docs");
        xdo(&["type", "manual"]);
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| repo.join("manual/guide.md").is_file(), 3));
        assert!(
            wait_until(&|| tree_label(&page, "guide.md").is_some(), 3),
            "{:?}",
            label_rows(&list)
        );
        assert!(
            wait_until(&|| file_tabs(&page) == [("v1.md".to_string(), false)], 3),
            "{:?}",
            file_tabs(&page)
        );

        // Copy Relative Path, and the menu from the keyboard.
        click_widget(&h, &tree_label(&page, "README.md").unwrap());
        assert!(wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "README.md"), 3));
        pump(200);
        xdo(&["key", "shift+F10"]);
        assert!(wait_until(&|| menu_item("open-changes").is_some(), 3), "README.md is changed");
        pump(200);
        screenshot(&menu_item("rename").unwrap().parent().unwrap(), "explorer-menu-file");
        screenshot(&h.app.window, "explorer-light");
        click_widget(&h, &menu_item("copy-relative-path").unwrap());
        let copied = Rc::new(RefCell::new(None));
        let to = copied.clone();
        gtk4::gdk::Display::default()
            .unwrap()
            .clipboard()
            .read_text_async(gio::Cancellable::NONE, move |text| {
                to.replace(text.ok().flatten().map(|t| t.to_string()));
            });
        assert!(wait_until(&|| copied.borrow().as_deref() == Some("README.md"), 3), "{copied:?}");

        // A terminal in the folder.
        let before = h.app.inner.borrow().panes.len();
        choose("src", "open-terminal-here");
        assert!(wait_until(&|| h.app.inner.borrow().panes.len() == before + 1, 3));
        let pane = h.app.focused_pane().unwrap();
        assert!(wait_until(
            &|| h.app.inner.borrow().panes[&pane].cwd.as_deref() == Some(repo.join("src").as_path()),
            5
        ));
    });
}

#[test]
fn terminal_padding_and_line_spacing_follow_the_settings() {
    gtk4::test_synced(|| {
        let h = Harness::new("term-pad");
        let (_, pane) = h.app.new_workspace(Some("pad"), Some(h.root.join("home"))).unwrap();
        pump(800);
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let set = |padding: i32, line_height: f64| {
            {
                let mut i = h.app.inner.borrow_mut();
                i.config.terminal.padding = padding;
                i.config.terminal.line_height = line_height;
            }
            h.app.apply_config();
            pump(400);
            (term.column_count(), term.row_count())
        };
        let (cols_tight, rows_tight) = set(0, 1.0);
        let (cols_wide, rows_wide) = set(32, 1.0);
        assert!(
            cols_wide < cols_tight,
            "more padding leaves fewer columns ({cols_wide} vs {cols_tight})"
        );
        assert!(rows_wide < rows_tight);
        assert!((term.cell_height_scale() - 1.0).abs() < 1e-9);
        let (_, rows_spaced) = set(32, 1.5);
        assert!((term.cell_height_scale() - 1.5).abs() < 1e-9);
        assert!(rows_spaced < rows_wide, "taller lines leave fewer rows");
    });
}

#[test]
fn a_pane_taking_focus_from_its_neighbour_flashes_once() {
    gtk4::test_synced(|| {
        let h = Harness::new("focus-flash");
        let (_, first) = h.app.new_workspace(Some("flash"), Some(h.root.join("home"))).unwrap();
        pump(500);
        let second = h.app.split(Some(first), oxishell::model::Orient::Horizontal, None).unwrap();
        pump(300);
        let frame = |p| h.app.inner.borrow().panes[&p].frame.clone();
        // Splitting moves focus to the new pane, which flashes once.
        assert!(frame(second).has_css_class("focus-flash"));
        assert!(
            wait_until(&|| !frame(second).has_css_class("focus-flash"), 3),
            "the flash runs once"
        );
        h.app.focus_pane(first);
        pump(100);
        assert!(frame(first).has_css_class("focus-flash"));
        assert!(!frame(second).has_css_class("focus-flash"));
        assert!(wait_until(&|| !frame(first).has_css_class("focus-flash"), 3));

        let settings = frame(first).settings();
        let animations = settings.is_gtk_enable_animations();
        settings.set_gtk_enable_animations(false);
        h.app.focus_pane(second);
        pump(100);
        assert!(!frame(second).has_css_class("focus-flash"), "no flash with animations off");
        settings.set_gtk_enable_animations(animations);
    });
}

#[test]
fn deep_t1_file_link_popover_menus_copy_and_open_keep_url_links_unchanged() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("t1-deep");
        std::fs::create_dir_all(h.root.join("home/src")).unwrap();
        std::fs::write(h.root.join("home/src/model.rs"), "").unwrap();
        let record = h.root.join("editor-args");
        let code = fake_program(&h, "code", &record);
        h.app.inner.borrow_mut().config.editor.command = code.display().to_string();
        let (_, pane) = h.app.new_workspace(Some("proj"), Some(h.root.join("home"))).unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        pump(1500);
        term.feed(b"\x1b[2J\x1b[H  --> src/model.rs:230:9\r\nsee https://example.com/docs\r\nmissing src/nope.rs:3 here\r\n");
        pump(300);
        let file = h.root.join("home/src/model.rs");
        let location = format!("{}:230:9", file.display());
        let popover = || find_by_class(term.upcast_ref(), "link-popover").expect("link popover");

        // Plain click on a file position offers both preview and editor.
        let texts = label_texts(&open_link_popover(&h, &term, 10, 0));
        for want in [
            "Edit File",
            "Preview",
            "Open in External Editor",
            "Copy Path",
            location.as_str(),
            "Tip: Ctrl+Click previews the file",
        ] {
            assert!(texts.iter().any(|t| t == want), "missing {want:?} in {texts:?}");
        }
        screenshot(&h.app.window, "t1-1-file-link-popover");
        xdo(&["key", "Escape"]);
        pump(200);
        assert!(!popover().is_visible(), "Escape closes it");

        // URLs keep their own popover (unchanged behaviour).
        let texts = label_texts(&open_link_popover(&h, &term, 8, 1));
        for want in ["Open Link", "Copy Link", "https://example.com/docs"] {
            assert!(texts.iter().any(|t| t == want), "missing {want:?} in {texts:?}");
        }
        screenshot(&h.app.window, "t1-2-url-popover-unchanged");
        xdo(&["key", "Escape"]);
        pump(200);

        // A path to a file that does not exist stays plain text: no popover,
        // even after several clicks.
        for _ in 0..3 {
            click_cell(&h, &term, 12, 2, 1, false);
            assert!(!popover().is_visible(), "no popover for a missing file");
        }

        // Right-click menus put the matching actions on top.
        click_cell(&h, &term, 10, 0, 3, false);
        assert_eq!(
            context_menu_head(&term),
            ["Edit File", "Preview", "Open in External Editor", "Copy Path"]
        );
        screenshot(&h.app.window, "t1-3-file-link-context-menu");
        xdo(&["key", "Escape"]);
        pump(200);
        click_cell(&h, &term, 8, 1, 3, false);
        assert_eq!(context_menu_head(&term), ["Open Link", "Copy Link"]);
        xdo(&["key", "Escape"]);
        pump(200);
        click_cell(&h, &term, 2, 2, 3, false);
        assert_eq!(
            context_menu_head(&term),
            ["Copy", "Paste", "Search…"],
            "plain text: the normal menu"
        );
        xdo(&["key", "Escape"]);
        pump(200);

        // "Copy Path" (the menu's action) copies the full location.
        click_cell(&h, &term, 10, 0, 3, false);
        xdo(&["key", "Escape"]);
        pump(100);
        term.activate_action("link.copy", None).unwrap();
        let copied: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let c = copied.clone();
        term.clipboard().read_text_async(gio::Cancellable::NONE, move |r| {
            *c.borrow_mut() = r.ok().flatten().map(|s| s.to_string());
        });
        assert!(wait_until(&|| copied.borrow().is_some(), 3));
        assert_eq!(copied.borrow().as_deref(), Some(location.as_str()));

        // "Open in External Editor" in the popover. The popover is its own X window,
        // which xdotool cannot address, so its button is clicked directly.
        let open = widgets(&open_link_popover(&h, &term, 10, 0))
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| label_texts(b).iter().any(|t| t == "Open in External Editor"))
            .unwrap();
        open.emit_clicked();
        assert!(wait_until(&|| record.exists(), 5), "the editor was started");
        assert_eq!(std::fs::read_to_string(&record).unwrap(), format!("-g\n{location}\n"));
        pump(200);
        assert!(!popover().is_visible(), "the popover closes after choosing");
    });
}

#[test]
fn deep_t1_terminal_editors_open_in_a_new_pane() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("t1-vim");
        std::fs::create_dir_all(h.root.join("home/src")).unwrap();
        std::fs::write(h.root.join("home/src/model.rs"), "").unwrap();
        let record = h.root.join("vim-args");
        let vim = fake_program(&h, "vim", &record);
        h.app.inner.borrow_mut().config.editor.command = vim.display().to_string();
        let (wid, pane) = h.app.new_workspace(Some("proj"), Some(h.root.join("home"))).unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        pump(1500);
        term.feed(b"\x1b[2J\x1b[Hsrc/model.rs:42\r\n");
        pump(300);
        let panes = || h.app.inner.borrow().state.workspace(wid).unwrap().tab().layout.panes().len();
        assert_eq!(panes(), 1);
        let popover = open_link_popover(&h, &term, 3, 0);
        let editor = widgets(&popover)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::Button>().ok())
            .find(|b| b.action_name().as_deref() == Some("link.editor"))
            .unwrap();
        editor.emit_clicked();
        assert!(wait_until(&|| panes() == 2, 3), "vim gets its own pane");
        assert!(wait_until(&|| record.exists(), 8), "the command ran in the new pane");
        let file = h.root.join("home/src/model.rs");
        assert_eq!(std::fs::read_to_string(&record).unwrap(), format!("+42\n{}\n", file.display()));
        screenshot(&h.app.window, "t1-4-terminal-editor-split");
    });
}

/// With a popover menu open, press Down until the item labelled `text` has
/// keyboard focus, then Return.
fn choose_menu_item(h: &Harness, text: &str) {
    for _ in 0..30 {
        let focused = gtk4::prelude::RootExt::focus(&h.app.window).map(|w| label_texts(&w));
        if focused.as_ref().is_some_and(|t| t.iter().any(|x| x == text)) {
            xdo(&["key", "Return"]);
            pump(300);
            return;
        }
        xdo(&["key", "Down"]);
        pump(60);
    }
    panic!("menu item {text:?} never got focus");
}

fn right_click_row(h: &Harness, index: i32) {
    let row = h.app.sidebar_list.row_at_index(index).unwrap();
    let p = row.compute_point(&h.app.window, &gtk4::graphene::Point::new(60.0, 12.0)).unwrap();
    xdo(&[
        "mousemove",
        "--window",
        &h.window,
        &(p.x() as i32).to_string(),
        &(p.y() as i32).to_string(),
    ]);
    pump(60);
    xdo(&["click", "3"]);
    pump(400);
}

/// A closed context menu used to stay attached for a second, and could swallow
/// the click that came next.
#[test]
fn a_closed_context_menu_does_not_swallow_the_next_click() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("menu-click");
        let (ws, _) = h.app.new_workspace(Some("prod"), None).unwrap();
        pump(300);
        let menus = || {
            widgets(h.app.sidebar_list.upcast_ref::<gtk4::Widget>())
                .into_iter()
                .filter(|w| w.is::<gtk4::PopoverMenu>())
                .collect::<Vec<_>>()
        };
        for (n, colour) in ["Red", "Green", "Blue", "Red", "Green"].into_iter().enumerate() {
            right_click_row(&h, 1);
            assert!(menus().iter().any(|m| m.is_mapped()), "right-click {n} did not open the menu");
            choose_menu_item(&h, "Colour");
            choose_menu_item(&h, colour);
            let set = h.app.inner.borrow().state.workspace(ws).unwrap().color.clone();
            assert_eq!(set.as_deref(), Some(colour.to_lowercase().as_str()));
            assert!(menus().is_empty(), "the closed menu is still attached");
        }
    });
}

#[test]
fn deep_w4_colour_and_icon_from_the_real_menu_survive_reordering() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("w4-deep");
        let (prod, _) = h.app.new_workspace(Some("prod"), None).unwrap();
        pump(300);
        let ws = |id| h.app.inner.borrow().state.workspace(id).unwrap().clone();

        right_click_row(&h, 1);
        screenshot(&h.app.window, "w4-1-workspace-menu");
        choose_menu_item(&h, "Colour");
        screenshot(&h.app.window, "w4-2-colour-submenu");
        choose_menu_item(&h, "Red");
        assert_eq!(ws(prod).color.as_deref(), Some("red"));

        right_click_row(&h, 1);
        choose_menu_item(&h, "Icon");
        choose_menu_item(&h, "Server");
        assert_eq!(ws(prod).icon.as_deref(), Some("server"));
        let row: gtk4::Widget = h.app.sidebar_list.row_at_index(1).unwrap().upcast();
        assert!(find_by_class(&row, "ws-stripe").unwrap().has_css_class("ws-color-red"));
        screenshot(&h.app.window, "w4-3-red-server-row");

        // Old behaviour: dragging a row reorders workspaces; the look moves with it.
        let row = h.app.sidebar_list.row_at_index(1).unwrap();
        let top = h.app.sidebar_list.row_at_index(0).unwrap();
        drag_row(&h, &row, &top, || {});
        let first = h.app.inner.borrow().state.workspaces[0].clone();
        assert_eq!(first.name, "prod", "dragged to the top");
        assert_eq!((first.color.as_deref(), first.icon.as_deref()), (Some("red"), Some("server")));
        let top: gtk4::Widget = h.app.sidebar_list.row_at_index(0).unwrap().upcast();
        assert!(find_by_class(&top, "ws-stripe").unwrap().has_css_class("ws-color-red"));
        screenshot(&h.app.window, "w4-4-after-reorder");

        // And "None" clears it from the menu.
        right_click_row(&h, 0);
        choose_menu_item(&h, "Colour");
        choose_menu_item(&h, "None");
        assert_eq!(ws(prod).color, None);
        assert!(!find_by_class(&top, "ws-stripe").unwrap().is_visible());
    });
}

/// The settings row titled `title`, on whatever page it is.
fn settings_row<T: IsA<gtk4::Widget>>(view: &gtk4::Widget, title: &str) -> T {
    // While searching, titles carry markup that marks the match.
    let plain = |t: &str| {
        gtk4::pango::parse_markup(t, '\0')
            .map(|(_, text, _)| text.to_string())
            .unwrap_or_else(|_| t.to_string())
    };
    widgets(view)
        .into_iter()
        .filter(|w| w.downcast_ref::<adw::PreferencesRow>().is_some_and(|r| plain(&r.title()) == title))
        .find_map(|w| w.downcast::<T>().ok())
        .unwrap_or_else(|| panic!("no settings row {title:?}"))
}

#[test]
fn settings_is_a_full_window_view_with_categories_search_and_back() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("settings-view");
        let p = h.app.focused_pane().unwrap();
        let term = h.app.inner.borrow().panes[&p].term.clone();
        let sidebar = h.app.sidebar_list.clone();
        h.app.run_action("settings");
        let view = named_widget(&h.app.window, "settings-view");
        assert!(wait_until(&|| view.is_mapped() && !sidebar.is_mapped() && !term.is_mapped(), 3));
        let search = named_widget(&view, "settings-search").downcast::<gtk4::SearchEntry>().unwrap();
        assert!(
            wait_until(&|| search.has_focus() || search.focus_child().is_some(), 2),
            "search has the focus"
        );
        let crumb = || {
            widgets(&view)
                .into_iter()
                .filter(|w| w.has_css_class("settings-crumb"))
                .find_map(|w| w.downcast::<gtk4::Label>().ok())
                .unwrap()
                .label()
                .to_string()
        };
        assert_eq!(crumb(), "Appearance");

        // A category shows its page and the breadcrumb follows.
        click_widget(&h, &named_widget(&view, "settings-nav-shortcuts"));
        pump(250);
        assert_eq!(crumb(), "Shortcuts");
        let row = |title: &str| settings_row::<gtk4::Widget>(&view, title);
        assert!(row("Open folder as workspace").is_mapped());

        // Search lists the matching rows of every category on one page,
        // grouped "Category › Section", the match marked.
        search.set_text("autosave");
        pump(300);
        assert_eq!(crumb(), "Search", "one list of results");
        let autosave = settings_row::<adw::PreferencesRow>(&view, "Autosave files");
        assert!(autosave.is_mapped());
        assert!(autosave.title().contains("<span"), "the match is marked: {}", autosave.title());
        let results = named_widget(&view, "settings-pages")
            .downcast::<gtk4::Stack>()
            .unwrap()
            .child_by_name("search")
            .unwrap();
        assert!(
            label_texts(&results).iter().any(|l| l.starts_with("Editor ›")),
            "{:?}",
            label_texts(&results)
        );
        assert!(!row("Editor command").is_mapped(), "rows that do not match are hidden");
        let nav_visible = |id: &str| named_widget(&view, &format!("settings-nav-{id}")).is_visible();
        assert!(nav_visible("editor") && !nav_visible("shortcuts") && !nav_visible("appearance"));
        search.set_text("no such setting at all");
        pump(300);
        assert_eq!(crumb(), "Search");
        assert!(label_texts(&view).iter().any(|l| l == "No settings match"));

        // Esc clears the search first, then goes back to the app.
        search.grab_focus();
        xdo(&["key", "Escape"]);
        pump(200);
        assert_eq!(search.text(), "");
        assert!(nav_visible("shortcuts") && row("Editor command").is_visible());
        assert_eq!(autosave.title(), "Autosave files", "titles are unmarked again");
        assert_ne!(crumb(), "Search", "back on a category page");
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !view.is_mapped() && term.is_mapped() && term.has_focus(), 3));

        // Opened again: fresh, on its first page; Back to app returns too.
        h.app.run_action("settings");
        let view = named_widget(&h.app.window, "settings-view");
        let back = named_widget(&view, "settings-back");
        // Mapped comes before laid out: wait for a size before aiming at it.
        assert!(wait_until(&|| view.is_mapped() && back.width() > 0, 3));
        click_widget(&h, &back);
        assert!(wait_until(&|| !view.is_mapped() && sidebar.is_mapped(), 3));
    });
}

#[test]
fn status_bar_omits_workspace_summary_and_keeps_system_usage_on_the_right() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("status-bar");
        h.app.window.set_default_size(480, 400);
        pump(200);
        let footer = by_class(&h, "statusbar").pop().unwrap();
        let metrics = by_class(&h, "system-status").pop().unwrap();
        let labels = label_texts(&footer);
        assert!(!labels.iter().any(|label| label.starts_with("Workspace:")), "{labels:?}");
        let bounds = metrics.compute_bounds(&footer).unwrap();
        assert!((bounds.x() + bounds.width() - footer.width() as f32).abs() <= 1.0, "{bounds:?}");
    });
}

#[test]
fn usage_status_bar_popover_switches_counts_details_and_opens_its_settings() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("usage-popover");
        let config_file = || std::fs::read_to_string(h.root.join("config/oxishell/config.toml")).unwrap_or_default();
        let status = named_widget(&h.app.window, "usage-status").downcast::<gtk4::MenuButton>().unwrap();
        pump(200);
        assert!(!status.is_visible(), "no agent session: nothing in the status bar");

        // Keep a mock Claude process in the foreground so the metadata worker
        // still sees an active provider while the popover is exercised.
        let p = h.app.focused_pane().unwrap();
        let claude = h.root.join("claude");
        std::fs::copy("/bin/sleep", &claude).unwrap();
        h.app.inner.borrow().panes[&p].send_input(format!("{} 120\n", claude.display()).as_bytes());
        assert!(wait_until(&|| h.app.inner.borrow().panes[&p].fg_agent == Some("claude"), 8));
        let now = glib::DateTime::now_local().unwrap().to_unix();
        let window = |used: f64, secs: i64| {
            Some(oxishell::usage::Window {
                used_percent: used,
                resets_at: Some(now + secs),
            })
        };
        h.app.usage_footer.claude.borrow_mut().update(
            p,
            oxishell::usage::Usage {
                five_hour: window(32.0, 2 * 3600 + 600),
                weekly: window(86.0, 4 * 86400),
            },
        );
        h.app.refresh();
        assert!(wait_until(&|| status.is_mapped() && status.width() > 0, 3));
        assert!(
            wait_until(&|| label_texts(&status).iter().any(|l| l == "32"), 2),
            "{:?}",
            label_texts(&status)
        );

        // The popover: one row per agent with a session, compact by default.
        click_widget(&h, &status);
        let pop = status.popover().unwrap();
        assert!(wait_until(&|| pop.is_mapped(), 2));
        let row = named_widget(&pop, "usage-row-claude");
        assert!(wait_until(&|| row.width() > 0, 2));
        assert!(!named_widget(&pop, "usage-row-codex").is_visible());
        let details = row.parent().unwrap().last_child().unwrap().downcast::<gtk4::Revealer>().unwrap();
        assert!(!details.reveals_child());
        assert!(
            wait_until(&|| label_texts(&row).iter().any(|l| l == "32"), 2),
            "the number counts up to 32"
        );

        // Each card opens in place and can be collapsed independently.
        click_widget(&h, &row);
        assert!(wait_until(&|| details.reveals_child(), 2));
        assert!(named_widget(&details, "usage-add-account-claude").is_mapped());
        assert!(wait_until(&|| details.is_child_revealed(), 2));
        click_widget(&h, &row);
        assert!(wait_until(&|| !details.reveals_child() && !details.is_child_revealed(), 2));

        // Show all limits expands every card and remembers the preference.
        click_widget(&h, &named_widget(&pop, "usage-detailed"));
        assert!(wait_until(&|| details.is_child_revealed(), 2));
        assert!(config_file().contains("detailed = true"), "{}", config_file());

        // Used ⇅ Left switches the footer and compact card summary.
        named_widget(&pop, "usage-count").downcast::<gtk4::Button>().unwrap().emit_clicked();
        assert!(
            wait_until(&|| label_texts(&row).iter().any(|l| l == "68"), 2),
            "{:?}",
            label_texts(&row)
        );
        assert!(wait_until(&|| label_texts(&status).iter().any(|l| l == "68"), 2));
        assert!(config_file().contains("show = \"left\""), "{}", config_file());

        // Expanded limits keep showing usage even when the summary shows what is left.
        let expanded = label_texts(&details);
        assert!(expanded.windows(2).any(|pair| pair == ["32", "% used"]), "{expanded:?}");
        assert!(expanded.windows(2).any(|pair| pair == ["86", "% used"]), "{expanded:?}");
        assert!(expanded.iter().any(|text| text.starts_with("Updated ")));

        // The link opens Settings on Stats & usage.
        click_widget(&h, &named_widget(&pop, "usage-details-link"));
        let view = named_widget(&h.app.window, "settings-view");
        assert!(wait_until(&|| view.is_mapped() && !pop.is_visible(), 3));
        let crumb = widgets(&view)
            .into_iter()
            .filter(|w| w.has_css_class("settings-crumb"))
            .find_map(|w| w.downcast::<gtk4::Label>().ok())
            .unwrap();
        assert_eq!(crumb.label(), "Stats & usage");
        assert!(named_widget(&view, "usage-track-claude").is_mapped(), "the provider card's switch");
    });
}

#[test]
fn deep_settings_rows_for_the_new_options_work_with_the_keyboard() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let (url, hits) =
            release_server(r#"{"tag_name":"v99.0.0","html_url":"https://github.com/Ajinkyasp99/oxishell/releases/tag/v99.0.0"}"#);
        std::env::set_var("OXISHELL_UPDATE_URL", &url);
        let h = Harness::new("settings-deep");
        let config_file = || std::fs::read_to_string(h.root.join("config/oxishell/config.toml")).unwrap();

        // Open Settings with its real shortcut: it takes the whole window.
        xdo(&["key", "ctrl+comma"]);
        let settings_view = || {
            widgets(&h.app.window)
                .into_iter()
                .find(|w| w.widget_name() == "settings-view" && w.is_mapped())
        };
        assert!(wait_until(&|| settings_view().is_some(), 3));
        let dialog = settings_view().unwrap();
        let open_page = |id: &str| {
            click_widget(&h, &named_widget(&dialog, &format!("settings-nav-{id}")));
            pump(250);
        };

        // Every new option has its row, with the documented defaults.
        let editor: adw::EntryRow = settings_row(&dialog, "Editor command");
        let autosave: adw::SwitchRow = settings_row(&dialog, "Autosave files");
        let autosave_delay: adw::SpinRow = settings_row(&dialog, "Autosave delay (ms)");
        let alerts: adw::SwitchRow = settings_row(&dialog, "Usage limit alerts");
        let updates: adw::SwitchRow = settings_row(&dialog, "Check for updates");
        let opacity: adw::SpinRow = settings_row(&dialog, "Background opacity (%)");
        assert_eq!(editor.text(), "");
        assert!(autosave.is_active());
        assert_eq!(autosave_delay.value(), 1000.0);
        assert!(alerts.is_active());
        assert!(!updates.is_active());
        assert_eq!(opacity.value(), 100.0);
        let composited = gtk4::gdk::Display::default().unwrap().is_composited();
        assert_eq!(opacity.is_sensitive(), composited, "greyed out without a compositor");
        assert_eq!((opacity.adjustment().lower(), opacity.adjustment().upper()), (50.0, 100.0));
        screenshot(&dialog, "settings-1-appearance-opacity");

        // Editor command: type it and press Enter (the apply button).
        open_page("editor");
        assert!(editor.is_mapped());
        editor.grab_focus();
        pump(100);
        xdo(&["type", "--delay", "20", "nano"]);
        xdo(&["key", "Return"]);
        pump(300);
        assert_eq!(h.app.inner.borrow().config.editor.command, "nano");
        assert!(config_file().contains("command = \"nano\""), "{}", config_file());
        autosave.set_active(false);
        autosave_delay.set_value(750.0);
        assert!(!h.app.inner.borrow().config.editor.autosave);
        assert_eq!(h.app.inner.borrow().config.editor.autosave_delay_ms, 750);
        assert!(config_file().contains("autosave = false"));
        assert!(config_file().contains("autosave_delay_ms = 750"));
        screenshot(&dialog, "settings-2-terminal-editor");

        // Usage limit alerts: Space toggles it off and it is saved.
        open_page("notifications");
        assert!(alerts.is_mapped());
        alerts.grab_focus();
        pump(100);
        xdo(&["key", "space"]);
        pump(300);
        assert!(!h.app.inner.borrow().config.notifications.usage_alerts);
        assert!(config_file().contains("usage_alerts = false"));

        // Check for updates: turning it on checks right away.
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing requested while off");
        updates.grab_focus();
        pump(100);
        xdo(&["key", "space"]);
        assert!(
            wait_until(&|| h.app.update_notice.borrow().is_some(), 5),
            "notice after turning it on"
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(config_file().contains("check = true"));
        screenshot(&dialog, "settings-3-notifications");

        // Opacity: a new value reaches the window CSS at once.
        opacity.set_value(80.0);
        pump(300);
        assert_eq!(h.app.inner.borrow().config.appearance.opacity, 80);
        assert!(h.app.theme_css.to_str().contains(".oxishell-window"));
        // Settings shortcut again: back to the app.
        xdo(&["key", "ctrl+comma"]);
        assert!(wait_until(&|| settings_view().is_none(), 3));
        std::env::remove_var("OXISHELL_UPDATE_URL");
    });
}

#[test]
fn deep_a4_and_d4_notices_show_in_the_window() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let (url, _) =
            release_server(r#"{"tag_name":"v99.0.0","html_url":"https://github.com/Ajinkyasp99/oxishell/releases/tag/v99.0.0"}"#);
        std::env::set_var("OXISHELL_UPDATE_URL", &url);
        let h = Harness::new("notices-deep");
        let pane = h.app.focused_pane().unwrap();

        // A4: a Claude report past 80% shows up in the notifications panel.
        let usage = oxishell::usage::Usage {
            five_hour: Some(oxishell::usage::Window {
                used_percent: 84.0,
                resets_at: Some(oxishell::usage::now() + 5400),
            }),
            weekly: None,
        };
        h.app.usage_footer.claude.borrow_mut().update(pane, usage);
        h.app.refresh();
        pump(200);
        xdo(&["key", "ctrl+shift+i"]);
        pump(500);
        let panel = h.app.notif_button.popover().unwrap();
        let texts = label_texts(&panel);
        assert!(
            texts.iter().any(|t| t.contains("Claude Code usage at 80%")),
            "notifications panel: {texts:?}"
        );
        assert!(texts.iter().any(|t| t.contains("84% of the 5-hour limit used")), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.starts_with("closed")),
            "an alert that belongs to no workspace must not say \"closed\": {texts:?}"
        );
        screenshot(&panel, "a4-notifications-panel");
        xdo(&["key", "Escape"]);
        pump(200);

        // D4: the update notice is a toast that stays, with Release notes and close.
        h.app.inner.borrow_mut().config.updates.check = true;
        h.app.check_for_updates();
        assert!(wait_until(&|| h.app.update_notice.borrow().is_some(), 5));
        pump(400);
        let texts = label_texts(&h.app.toasts);
        assert!(texts.iter().any(|t| t == "oxishell 99.0.0 is out"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Release notes"), "{texts:?}");
        assert_eq!(h.app.update_notice.borrow().as_ref().unwrap().timeout(), 0, "stays until dismissed");
        screenshot(&h.app.window, "d4-update-toast");
        std::env::remove_var("OXISHELL_UPDATE_URL");
    });
}

/// Reproduces a block header drawn over a running program's own UI (seen with
/// Claude Code's input box): the program clears the scrollback (`ESC[3J`), the
/// rows the old blocks sat on are gone, but their headers were still drawn
/// using the row offset measured at the last shell prompt.
#[test]
fn command_block_headers_stay_put_when_a_running_program_clears_the_scrollback() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-clear");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        xdo(&["type", "--delay", "15", "echo first-block"]);
        xdo(&["key", "Return"]);
        pump(1500);
        let height = term.height() as f64;
        let on_screen = || -> Vec<(f64, String)> {
            blocks
                .visible_headers()
                .into_iter()
                .filter(|(y, _)| *y >= 0.0 && *y < height)
                .collect()
        };
        assert!(!on_screen().is_empty(), "the echo block has a header on screen");

        // A program that fills the screen, clears the scrollback and keeps running.
        xdo(&["type", "--delay", "15", "seq 1 400; printf '\\033[3J'; echo PROGRAM-UI; sleep 30"]);
        xdo(&["key", "Return"]);
        pump(3000);
        assert!(term.text_format(vte4::Format::Text).unwrap().contains("PROGRAM-UI"));
        let headers = on_screen();
        assert!(
            headers.is_empty(),
            "headers of commands whose rows were cleared must not be drawn over the program: {headers:?}"
        );
        // Scrolling, redraws and the program's output keep it that way.
        term.feed(b"more program output\r\n");
        pump(300);
        assert!(on_screen().is_empty(), "{:?}", on_screen());
        xdo(&["key", "ctrl+c"]);
        pump(1500);

        // Back at the prompt, the next command's header sits right above it.
        xdo(&["type", "--delay", "15", "echo after-clear"]);
        xdo(&["key", "Return"]);
        pump(1500);
        let ch = term.char_height() as f64;
        let text = term.text_format(vte4::Format::Text).unwrap().to_string();
        let row = text
            .lines()
            .position(|l| l.contains("echo after-clear"))
            .expect("command on screen") as f64;
        // The first row starts below the terminal's padding.
        let pad = f64::from(h.app.inner.borrow().config.terminal.padding);
        let headers = on_screen();
        assert!(
            headers.iter().any(|(y, _)| (*y - ((row - 1.0) * ch + pad)).abs() <= 2.0),
            "header on the row above the command (row {row}, {ch}px rows, {pad}px padding): {headers:?}"
        );
    });
}

/// A block header scrolled partly above the terminal was drawn over the chip
/// row above it (the overlay is not clipped by GTK).
#[test]
fn command_block_header_scrolled_above_the_terminal_is_not_drawn_outside_it() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-overflow");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        for cmd in ["echo one", "echo two", "seq 1 200"] {
            xdo(&["type", "--delay", "15", cmd]);
            xdo(&["key", "Return"]);
            pump(1500);
        }
        let adj = term.vadjustment().unwrap();
        let ch = term.char_height() as f64;
        adj.set_value(adj.lower());
        pump(300);
        let top = blocks
            .visible_headers()
            .into_iter()
            .map(|(y, _)| y)
            .find(|y| *y > 0.0)
            .expect("a header below the top of the scrollback");
        // Scroll so that header sits half a row above the terminal.
        adj.set_value(adj.lower() + top + ch / 2.0);
        pump(300);
        let headers = blocks.visible_headers();
        assert!(
            headers.iter().any(|(y, _)| *y < 0.0 && *y > -ch),
            "a header partly above the terminal: {headers:?}"
        );
        let bounds = blocks.drawn_bounds().expect("headers drawn");
        assert!(
            bounds.y() >= 0.0 && bounds.y() + bounds.height() <= blocks.area.height() as f32,
            "drawing stays inside the terminal ({} px high): {bounds:?}",
            blocks.area.height()
        );
    });
}

#[test]
fn hidden_input_and_program_input_never_reach_the_command_history() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("history-secrets");
        let pane = h.app.focused_pane().unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let screen = || term.text_format(vte4::Format::Text).unwrap().to_string();
        // A substring also matches the command as the shell echoes it, before
        // the read/program has finished. Only a complete output line counts.
        let output_line = |text: &str| screen().lines().any(|line| line == text);
        let shell_ready = || {
            let i = h.app.inner.borrow();
            let p = &i.panes[&pane];
            p.pid
                .get()
                .is_some_and(|pid| oxishell::meta::foreground_pgrp(p.pty_fd()) == Some(pid))
                && p.shell_reads_commands()
        };
        let typed = |text: &str| {
            xdo(&["type", "--delay", "15", text]);
            xdo(&["key", "Return"]);
        };
        wait_for(5000, shell_ready);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);

        // A shell builtin reading with echo off: no child process owns the terminal.
        typed("read -s SECRET; echo READ-DONE");
        wait_for(5000, || {
            let i = h.app.inner.borrow();
            let p = &i.panes[&pane];
            !p.has_running_child() && oxishell::meta::canonical_mode(p.pty_fd()) == Some(true)
        });
        typed("builtin-secret-123");
        wait_for(5000, || output_line("READ-DONE"));
        wait_for(5000, shell_ready);
        // A program asking for a password (the foreground is the program).
        typed("python3 -c 'import getpass; getpass.getpass(); print(\"PY-DONE\")'");
        wait_for(5000, || screen().lines().any(|line| line.trim_end() == "Password:"));
        typed("child-secret-456");
        wait_for(5000, || output_line("PY-DONE"));
        wait_for(5000, shell_ready);
        // Visible input to a program is not a shell command either.
        typed("python3 -c 'input(\"Name: \"); print(\"IN-DONE\")'");
        wait_for(5000, || screen().lines().any(|line| line.trim_end() == "Name:"));
        typed("program-answer-789");
        wait_for(5000, || output_line("IN-DONE"));
        // Back at the prompt (the line editor has the terminal again), ordinary
        // commands are still recorded.
        wait_for(5000, shell_ready);
        typed("echo visible-command");
        wait_for(5000, || output_line("visible-command"));
        pump(300);

        let i = h.app.inner.borrow();
        for secret in ["builtin-secret-123", "child-secret-456", "program-answer-789"] {
            assert!(i.history.search(secret, 5).is_empty(), "{secret} leaked into history");
        }
        let recent = i.history.search("", 10);
        assert!(recent.contains(&"echo visible-command"), "{recent:?}");
        assert!(recent.contains(&"read -s SECRET; echo READ-DONE"), "{recent:?}");
    });
}

/// Rows also drop when output passes the scrollback limit while a command is
/// still running (long builds, agents): the same drift must not happen.
#[test]
fn command_block_headers_stay_put_when_output_passes_the_scrollback_limit() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-limit");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        term.set_scrollback_lines(100);
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        // Fill the scrollback first, so the next block sits near its end, as
        // it does in any long session.
        xdo(&["type", "--delay", "15", "seq 1 150"]);
        xdo(&["key", "Return"]);
        pump(1200);
        xdo(&["type", "--delay", "15", "echo first-block"]);
        xdo(&["key", "Return"]);
        pump(1500);
        let height = term.height() as f64;
        let on_screen = || -> Vec<(f64, String)> {
            blocks
                .visible_headers()
                .into_iter()
                .filter(|(y, _)| *y >= 0.0 && *y < height)
                .collect()
        };
        assert!(!on_screen().is_empty());
        xdo(&["type", "--delay", "15", "seq 1 500; sleep 30"]);
        xdo(&["key", "Return"]);
        pump(3000);
        let headers = on_screen();
        assert!(headers.is_empty(), "rows past the scrollback limit are gone: {headers:?}");
        xdo(&["key", "ctrl+c"]);
        pump(800);
    });
}

/// Every block header on screen is on an empty row right above a prompt, and
/// there are `commands` of them.
#[track_caller]
fn check_block_headers(term: &vte4::Terminal, headers: &[(f64, String)], pad: f64, commands: usize, what: &str) {
    let text = term.text_format(vte4::Format::Text).unwrap().to_string();
    let cols = term.column_count() as usize;
    // The text joins wrapped rows; split them again.
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let chars: Vec<char> = line.chars().collect();
        lines.extend(chars.chunks(cols).map(String::from_iter));
        if chars.is_empty() {
            lines.push(String::new());
        }
    }
    let ch = term.char_height() as f64;
    let rows: Vec<usize> = headers
        .iter()
        .filter(|(y, _)| *y >= 0.0 && *y < term.height() as f64 - ch)
        .map(|(y, _)| ((y - pad) / ch).round() as usize)
        .collect();
    for r in &rows {
        assert!(
            lines[*r].trim().is_empty() && lines[r + 1].starts_with('❯'),
            "{what}: header on row {r} covers text; headers {rows:?}\n{text}"
        );
    }
    assert_eq!(rows.len(), commands, "{what}: headers {rows:?}\n{text}");
}

/// A new width (window resize, split, zoom) wraps long lines to another number
/// of rows: headers must move with their commands.
#[test]
fn command_block_headers_follow_their_commands_when_the_width_changes() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-resize");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        let pad = f64::from(h.app.inner.borrow().config.terminal.padding);
        let check = |commands: usize, what: &str| check_block_headers(&term, &blocks.visible_headers(), pad, commands, what);
        let run = |cmd: &str| {
            xdo(&["type", "--delay", "15", cmd]);
            xdo(&["key", "Return"]);
            pump(1000);
        };
        let zoom = |scale: f64| {
            let before = term.column_count();
            term.set_font_scale(scale);
            pump(800);
            assert_ne!(term.column_count(), before);
        };
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        run("echo same");
        run("printf 'x%.0s' {1..150}; echo");
        run("echo same");
        check(3, "before");
        zoom(1.3);
        check(3, "narrower");
        zoom(0.7);
        check(3, "wider");
        // While a program runs, and with rows in the scrollback.
        run("seq 1 60; printf 'y%.0s' {1..150}; echo; sleep 4");
        zoom(1.0);
        term.vadjustment().unwrap().set_value(0.0);
        pump(200);
        check(4, "scrolled up while a program runs");
        pump(4000);
        run("echo last");
        zoom(1.2);
        check(1, "after the program ended");
        // A resize while a full-screen program is open is made up for after it.
        xdo(&["type", "--delay", "15", "printf '\\033[?1049h'; sleep 3; printf '\\033[?1049l'"]);
        pump(300);
        xdo(&["key", "Return"]);
        pump(1000);
        zoom(0.8);
        pump(3500);
        assert!(!blocks.visible_headers().is_empty(), "headers are back");
        run("echo end");
        let n = blocks.visible_headers().iter().filter(|(y, _)| *y >= 0.0).count();
        check(n, "after a full-screen program");
        assert_eq!(n, 3);
    });
}

/// Text copied with its line break and pasted at the prompt: the shell only
/// inserts it, the command runs on Enter. The line break used to start a block
/// of its own, and Enter a second one whose header covered the command.
#[test]
fn pasted_and_multi_line_commands_get_one_header_on_the_empty_row_above() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-paste");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        let pad = f64::from(h.app.inner.borrow().config.terminal.padding);
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        let check = |commands: usize, what: &str| check_block_headers(&term, &blocks.visible_headers(), pad, commands, what);
        let enter = || {
            xdo(&["key", "Return"]);
            pump(1200);
        };

        term.paste_text("echo one\n");
        pump(400);
        check(0, "pasted, not run yet");
        enter();
        check(1, "paste ending in a line break");

        // Copied from the terminal, prompts included: looks like two prompts.
        term.paste_text("echo two\n\n❯ echo three\nE: some output\n");
        pump(400);
        enter();
        check(2, "several pasted lines");

        // An unfinished command continues on the shell's `> ` lines.
        for line in ["for i in 1 2; do", "echo loop", "done"] {
            xdo(&["type", "--delay", "15", line]);
            enter();
        }
        check(3, "continued command");

        // A line break typed into the command, with the cursor moved back up.
        xdo(&["type", "--delay", "15", "echo four"]);
        xdo(&["key", "ctrl+v", "ctrl+j"]);
        xdo(&["type", "--delay", "15", "echo five"]);
        xdo(&["key", "ctrl+a"]);
        pump(200);
        enter();
        check(4, "typed line break");

        // The next plain command is unaffected.
        xdo(&["type", "--delay", "15", "echo six"]);
        enter();
        check(5, "plain command");
        screenshot(&h.app.window, "blocks-paste");
    });
}

/// A failed command's prompt and output pasted back by mistake, then commands
/// pasted with their line break, one of them full-screen (such as `watch`).
#[test]
fn pasting_output_and_full_screen_commands_keeps_headers_off_the_text() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("blocks-paste-output");
        let pane = h.app.focused_pane().unwrap();
        let (term, blocks) = {
            let i = h.app.inner.borrow();
            (i.panes[&pane].term.clone(), i.panes[&pane].blocks.clone())
        };
        let pad = f64::from(h.app.inner.borrow().config.terminal.padding);
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        let paste = |text: &str, wait: u64, commands: usize| {
            term.paste_text(text);
            pump(400);
            xdo(&["key", "Return"]);
            pump(wait);
            check_block_headers(&term, &blocks.visible_headers(), pad, commands, text);
        };
        paste(
            "❯ upgrade -y\nE: Could not get lock /var/lib/lock. It is held by process 650042 (unattended-upgr)\n\
             N: Be aware that removing the lock file is not a solution.\n\
             E: Unable to acquire the lock (/var/lib/lock), is another process using it?\n",
            1200,
            1,
        );
        paste("printf '\\033[?1049h'; sleep 1; printf '\\033[?1049l'\n", 2500, 2);
        paste("echo done -o Lock::Timeout=-1\n", 1200, 3);
        screenshot(&h.app.window, "blocks-paste-output");
    });
}

/// Pump until `f` is true; panic after `ms` milliseconds.
#[track_caller]
fn wait_for(ms: u64, f: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_millis(ms);
    while !f() {
        assert!(Instant::now() < until, "condition not met within {ms} ms");
        pump(50);
    }
}

/// A `docker` stand-in: records its arguments, answers `compose version`, prints
/// `ps.json` for `ps`, and stays in the foreground for `up`, `up --build` and
/// `logs -f` until Ctrl+C. Returns (script, record file, ps.json).
fn fake_docker(h: &Harness) -> (PathBuf, PathBuf, PathBuf) {
    let bin = h.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let record = h.root.join("docker-args");
    let ps = h.root.join("ps.json");
    std::fs::write(&ps, "").unwrap();
    let docker = bin.join("docker");
    std::fs::write(
        &docker,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{rec}'\necho \"$* | P=${{COMPOSE_PROJECT_NAME-unset}} | D=$(pwd)\" >> '{rec}.env'\ncase \"$*\" in\n  'compose version') exit 0;;\n  *' ps --all --format json') cat '{ps}'; exit 0;;\n  *' up -d') sleep 0.3;;\n  *' up'|*' up --build'|*' logs -f') trap 'exit 130' INT; while :; do sleep 0.1; done;;\nesac\nexit 0\n",
            rec = record.display(),
            ps = ps.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    h.app.inner.borrow_mut().config.compose.command = format!("{} compose", docker.display());
    (docker, record, ps)
}

#[test]
fn panes_learn_the_repos_compose_files_and_busy_state() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-scan");
        fake_docker(&h);
        std::fs::write(h.root.join("home/docker-compose.yml"), "services:\n  api: {}\n  web: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.scan.is_some());
        {
            let i = h.app.inner.borrow();
            let scan = i.panes[&pane].compose.scan.as_ref().unwrap();
            assert_eq!(scan.files.len(), 1);
            assert_eq!(scan.files[0].services, Some(vec!["api".into(), "web".into()]));
            assert!(scan.command.is_some());
        }
        assert!(!h.app.inner.borrow().panes[&pane].busy);
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        term.feed_child(b"sleep 30\n");
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].busy);
    });
}

#[test]
fn choosing_a_compose_file_runs_it_in_the_pane_and_disables_the_button() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-run");
        let (_, record, _) = fake_docker(&h);
        std::fs::write(h.root.join("home/docker-compose.yml"), "services:\n  api: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let button = h.app.inner.borrow().panes[&pane].compose.button.clone();
        assert!(button.is_sensitive());
        assert_eq!(button.tooltip_text().as_deref(), Some("Compose files in this repo (Ctrl+Shift+L)"));

        let file = h.root.join("home/docker-compose.yml");
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up"));
        assert!(ran().contains("compose -f docker-compose.yml up"), "{}", ran());
        wait_for(8_000, || !button.is_sensitive());
        assert_eq!(button.tooltip_text().as_deref(), Some("Busy: wait for the command to finish"));
    });
}

#[test]
fn the_launcher_never_runs_together_with_unfinished_prompt_input() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-prompt");
        let (_, record, _) = fake_docker(&h);
        std::fs::write(h.root.join("home/docker-compose.yml"), "services:\n  api: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let screen = || term.text_format(vte4::Format::Text).unwrap().to_string();
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        let file = h.root.join("home/docker-compose.yml");
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);

        // Unfinished input: running the launcher now would execute it too.
        let marker = h.root.join("prefix-ran");
        xdo(&["type", "--delay", "15", &format!("touch {}; ", marker.display())]);
        pump(300);
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        pump(1500);
        assert!(!marker.exists(), "the unfinished prefix was executed");
        assert!(!ran().contains(" up"), "{}", ran());
        assert!(
            !screen().contains("compose -f"),
            "nothing appended to the user's input:\n{}",
            screen()
        );
        assert!(screen().contains("prefix-ran; "), "the user's input stays as it was");

        // Once the prompt is empty, it runs.
        xdo(&["key", "ctrl+u"]);
        pump(300);
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        wait_for(8_000, || ran().contains(" up"));
        assert!(!marker.exists());
    });
}

#[test]
fn a_typed_but_unsent_launch_is_not_typed_twice() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-twice");
        let (_, record, _) = fake_docker(&h);
        h.app.inner.borrow_mut().config.compose.run_immediately = false;
        std::fs::write(h.root.join("home/docker-compose.yml"), "services:\n  api: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let file = h.root.join("home/docker-compose.yml");
        pump(2500);
        let up = oxishell::compose::Action::Up;
        oxishell::ui::compose_ui::run(&h.app, pane, &file, up.clone());
        pump(500);
        oxishell::ui::compose_ui::run(&h.app, pane, &file, up);
        pump(500);
        let text = term.text_format(vte4::Format::Text).unwrap().to_string();
        assert_eq!(text.matches("compose -f").count(), 1, "{text}");
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        xdo(&["key", "Return"]);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up"));
        assert!(ran().contains("compose -f docker-compose.yml up\n"), "{}", ran());
    });
}

#[test]
fn no_compose_files_means_no_button() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-none");
        fake_docker(&h);
        let (_, pane) = h.app.new_workspace(Some("empty"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.scan.is_some());
        pump(300);
        assert!(!h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        h.app.run_action("compose-files");
        pump(200);
        assert!(find_by_class(h.app.window.upcast_ref(), "compose-picker").is_none());
    });
}

#[test]
fn compose_picker_opens_from_the_shortcut_action_and_works_from_the_keyboard() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-picker");
        let (_, record, _) = fake_docker(&h);
        std::fs::create_dir_all(h.root.join("home/proj/services/pay")).unwrap();
        std::fs::write(h.root.join("home/proj/docker-compose.yml"), "services:\n  api: {}\n  web: {}\n").unwrap();
        std::fs::write(h.root.join("home/proj/services/pay/compose.yaml"), "services:\n  pay: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home/proj"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let button = h.app.inner.borrow().panes[&pane].compose.button.clone();

        h.app.run_action("compose-files");
        pump(400);
        let pop = find_by_class(button.upcast_ref(), "compose-picker").expect("the picker opened");
        assert!(pop.is_visible());
        let list: gtk4::ListBox = find_descendant(&pop).unwrap();
        // Folder headers: the repo root's files first, then each folder's files under it.
        let groups: Vec<String> = widgets(&pop)
            .into_iter()
            .filter(|w| w.has_css_class("compose-group"))
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert_eq!(groups, ["▾ repo root", "▾ services/pay/"]);
        let selected = || list.selected_row().map(|r| r.widget_name().to_string());
        assert_eq!(selected().as_deref(), Some("docker-compose.yml"), "the first file is selected");
        screenshot(&pop, "compose-picker");
        screenshot(&h.app.window, "compose-pane");

        // Filtering hides folders with no matching file.
        let entry: gtk4::SearchEntry = find_descendant(&pop).unwrap();
        let shown_groups = || {
            widgets(&list)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::ListBoxRow>().ok())
                .filter(|r| r.is_child_visible() && r.widget_name().starts_with("group:"))
                .map(|r| r.widget_name().to_string())
                .collect::<Vec<_>>()
        };
        entry.set_text("pay");
        pump(400);
        assert_eq!(shown_groups(), ["group:services/pay/"]);
        assert_eq!(selected().as_deref(), Some("services/pay/compose.yaml"));
        entry.set_text("");
        pump(400);
        assert_eq!(shown_groups().len(), 2);
        assert_eq!(selected().as_deref(), Some("docker-compose.yml"));
        assert!(
            entry.state_flags().contains(gtk4::StateFlags::FOCUS_WITHIN),
            "the filter has the keyboard from the start"
        );

        xdo(&["key", "--window", &h.window, "Down"]);
        pump(200);
        assert_eq!(
            selected().as_deref(),
            Some("services/pay/compose.yaml"),
            "Down moves to the next file, skipping the folder header"
        );
        // Tab moves to the first action chip (up -d); Enter runs it.
        xdo(&["key", "--window", &h.window, "Tab"]);
        pump(200);
        xdo(&["key", "--window", &h.window, "Return"]);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up -d"));
        assert!(ran().contains("compose -f services/pay/compose.yaml up -d"), "{}", ran());
        assert!(!pop.is_visible(), "the picker closes after an action");
    });
}

#[test]
fn compose_picker_keeps_keyboard_selection_fully_visible() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-picker-scroll");
        fake_docker(&h);
        let files: Vec<String> = (0..24).map(|n| format!("group-{}/compose-{n:02}.yaml", n / 8)).collect();
        for rel in &files {
            let file = h.root.join("home").join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "services:\n  api: {}\n").unwrap();
        }
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let button = h.app.inner.borrow().panes[&pane].compose.button.clone();
        h.app.run_action("compose-files");
        pump(400);
        let pop = find_by_class(button.upcast_ref(), "compose-picker").unwrap();
        let scroll: gtk4::ScrolledWindow = find_descendant(&pop).unwrap();
        let list: gtk4::ListBox = find_descendant(scroll.upcast_ref()).unwrap();
        let entry: gtk4::SearchEntry = find_descendant(&pop).unwrap();
        assert!(
            scroll.vadjustment().upper() > scroll.vadjustment().page_size(),
            "the file list must overflow"
        );
        let visible = |index: usize| {
            let row = list.selected_row().unwrap();
            assert_eq!(row.widget_name().as_str(), files[index]);
            let bounds = row.compute_bounds(&scroll.child().unwrap()).unwrap();
            let bottom = bounds.y() + bounds.height();
            let height = scroll.vadjustment().page_size() as f32;
            assert!(
                bounds.y() >= -0.5 && bottom <= height + 0.5,
                "selected file {} must be fully visible: {}..{bottom}, viewport 0..{height}",
                files[index],
                bounds.y()
            );
        };
        visible(0);
        // Arrows skip headers, scroll in both directions and wrap at either end.
        // They also work while typing a filter, without taking its keyboard focus.
        for in_filter in [true] {
            for (key, indices) in [
                ("Down", (1..files.len()).collect::<Vec<_>>()),
                ("Up", (0..files.len() - 1).rev().collect()),
                ("Up", vec![files.len() - 1]),
                ("Down", vec![0]),
            ] {
                for index in indices {
                    xdo(&["key", key]);
                    pump(80);
                    visible(index);
                    assert_eq!(entry.state_flags().contains(gtk4::StateFlags::FOCUS_WITHIN), in_filter);
                }
            }
        }
        // Filtering to a file near the end, then clearing, must reveal the new selection.
        entry.set_text("compose-23");
        pump(400);
        visible(23);
        entry.set_text("");
        pump(400);
        visible(0);
        for (key, index) in [("Up", 23), ("Down", 0), ("KP_Up", 23), ("KP_Down", 0)] {
            xdo(&["key", key]);
            pump(80);
            visible(index);
        }
        xdo(&["key", "Escape"]);
        pump(100);
    });
}

/// A compose file declaring `service-number-0` .. `service-number-{n-1}`.
fn declare_services(n: usize) -> String {
    (0..n).fold("services:\n".to_string(), |y, i| y + &format!("  service-number-{i}: {{}}\n"))
}

const PS_API_RUNNING: &str = r#"{"Service":"api","State":"running","Health":"","ExitCode":0,"Publishers":[{"URL":"0.0.0.0","TargetPort":8000,"PublishedPort":8000,"Protocol":"tcp"}]}"#;

/// A workspace in `home` with one compose file whose launcher button is showing.
fn compose_workspace(h: &Harness, name: &str) -> (oxishell::model::PaneId, PathBuf) {
    let file = h.root.join("home/docker-compose.yml");
    std::fs::write(&file, "services:\n  api: {}\n").unwrap();
    let (_, pane) = h.app.new_workspace(Some(name), Some(h.root.join("home"))).unwrap();
    wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
    (pane, file)
}

#[test]
fn an_old_crash_notifications_restart_never_acts_on_a_newer_stack() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-old-crash");
        let (_, record, ps) = fake_docker(&h);
        std::fs::create_dir_all(h.root.join("home/other")).unwrap();
        let file_b = h.root.join("home/other/compose.yaml");
        std::fs::write(&file_b, "services:\n  api: {}\n").unwrap();
        let (pane, file_a) = compose_workspace(&h, "shop");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        let ready = || h.app.inner.borrow().panes[&pane].prompt_is_empty();
        let stack_file = || h.app.inner.borrow().panes[&pane].compose.stack.as_ref().map(|s| s.file.clone());
        let seen_running = || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running)
        };
        let crash_notes = || -> Vec<u64> {
            let i = h.app.inner.borrow();
            i.notes
                .all()
                .iter()
                .filter(|n| n.title == "api exited with code 1")
                .map(|n| n.id)
                .collect()
        };
        let exited = r#"{"Service":"api","State":"exited","Health":"","ExitCode":1,"Publishers":[]}"#;
        let detached = oxishell::compose::Action::UpDetached;

        // Stack A crashes and its notification offers "Restart api".
        wait_for(8_000, ready);
        oxishell::ui::compose_ui::run(&h.app, pane, &file_a, detached.clone());
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(8_000, seen_running);
        std::fs::write(&ps, exited).unwrap();
        wait_for(8_000, || crash_notes().len() == 1);
        let old = crash_notes()[0];

        // Stack B now runs from the same pane.
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(8_000, ready);
        oxishell::ui::compose_ui::run(&h.app, pane, &file_b, detached);
        wait_for(8_000, || stack_file().as_deref() == Some(file_b.as_path()));
        wait_for(8_000, seen_running);

        // A's old button must not restart B's service.
        h.app.compose_notification_action(old, "restart");
        pump(2_000);
        assert!(!ran().contains(" restart"), "{}", ran());

        // B's own crash notification still restarts B.
        std::fs::write(&ps, exited).unwrap();
        wait_for(8_000, || crash_notes().len() == 2);
        let new = *crash_notes().iter().find(|&&n| n != old).unwrap();
        h.app.compose_notification_action(new, "restart");
        wait_for(8_000, || ran().contains(" restart"));
        let b_restart = format!("-f {} restart api", file_b.display());
        assert!(ran().contains(&b_restart), "{}", ran());
    });
}

#[test]
fn status_and_bar_actions_use_the_environment_and_folder_the_stack_was_started_with() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-context");
        let (_, record, ps) = fake_docker(&h);
        let env_log = PathBuf::from(format!("{}.env", record.display()));
        let (pane, file) = compose_workspace(&h, "shop");
        let sub = h.root.join("home/sub");
        std::fs::create_dir_all(&sub).unwrap();
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        let ready = || h.app.inner.borrow().panes[&pane].prompt_is_empty();
        let log = || std::fs::read_to_string(&env_log).unwrap_or_default();
        pump(2500);
        h.point(&term);
        xdo(&["click", "1"]);
        pump(200);
        // Only the pane's shell has this variable and this folder.
        xdo(&["type", "--delay", "15", "export COMPOSE_PROJECT_NAME=review-stack; cd sub"]);
        xdo(&["key", "Return"]);
        pump(800);
        wait_for(8_000, ready);

        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(10_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running)
        });
        oxishell::ui::compose_ui::run_background(&h.app, pane, oxishell::compose::Action::Stop);
        wait_for(8_000, || log().contains(" stop |"));

        let context = format!("P=review-stack | D={}", sub.display());
        let log_text = log();
        let up = log_text.lines().find(|l| l.contains(" up -d |")).expect("up -d ran");
        assert!(up.ends_with(&context), "{log_text}");
        let ps_lines: Vec<&str> = log_text.lines().filter(|l| l.contains(" ps --all ")).collect();
        assert!(!ps_lines.is_empty());
        for l in &ps_lines {
            assert!(l.ends_with(&context), "status polled outside the stack's context: {l}\n{log_text}");
        }
        let stop = log_text.lines().find(|l| l.contains(" stop |")).unwrap();
        assert!(stop.ends_with(&context), "{log_text}");

        // A compose program found by a later scan does not replace the one that started the stack.
        let idle = || h.app.inner.borrow().panes[&pane].compose.stack.as_ref().is_some_and(|s| !s.working);
        wait_for(8_000, idle);
        h.app.inner.borrow_mut().config.compose.command = "/nonexistent/docker compose".into();
        oxishell::ui::compose_ui::rescan(&h.app, pane);
        pump(1_000);
        oxishell::ui::compose_ui::run_background(&h.app, pane, oxishell::compose::Action::Restart);
        wait_for(8_000, || log().contains(" restart |"));
        let restart = log().lines().find(|l| l.contains(" restart |")).unwrap().to_string();
        assert!(restart.ends_with(&context), "{restart}");
    });
}

#[test]
fn stack_bar_follows_ps_and_stop_runs_in_the_background() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-bar");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        assert!(!bar.is_visible());

        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        pump(4_000);
        assert!(bar.is_visible(), "no containers yet but the pane is busy: the bar stays");

        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running)
        });
        screenshot(&h.app.window, "compose-stack-bar");

        oxishell::ui::compose_ui::run_background(&h.app, pane, oxishell::compose::Action::Stop);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" stop"));
        assert!(h.app.inner.borrow().panes[&pane].busy, "stop does not type into the pane");

        std::fs::write(&ps, "").unwrap();
        wait_for(8_000, || !bar.is_visible());
    });
}

#[test]
fn stop_logs_sends_ctrl_c_and_hides_the_logs_line() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-logs");
        let (_, record, _) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let logs_bar = h.app.inner.borrow().panes[&pane].compose.bars().logs_bar.clone();

        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Logs);
        wait_for(8_000, || logs_bar.is_visible());
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" logs -f"));
        pump(500);

        oxishell::ui::compose_ui::stop_logs(&h.app, pane);
        wait_for(8_000, || !h.app.inner.borrow().panes[&pane].busy);
        wait_for(8_000, || !logs_bar.is_visible());
        assert!(!ran().contains(" stop") && !ran().contains(" down"), "{}", ran());
    });
}

#[test]
fn a_crashing_service_is_reported_once() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-crash");
        let (_, _, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running)
        });
        let crashed = || {
            h.app
                .inner
                .borrow()
                .notes
                .all()
                .iter()
                .filter(|n| n.title == "api exited with code 1")
                .count()
        };
        let exited = r#"{"Service":"api","State":"exited","Health":"","ExitCode":1,"Publishers":[]}"#;
        std::fs::write(&ps, exited).unwrap();
        wait_for(8_000, || crashed() == 1);
        pump(7_000);
        assert_eq!(crashed(), 1, "one notification per crash");

        h.app.inner.borrow_mut().config.compose.notify_on_crash = false;
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        pump(4_000);
        std::fs::write(&ps, exited).unwrap();
        pump(7_000);
        assert_eq!(crashed(), 1, "notify_on_crash = false sends nothing");
    });
}

#[test]
fn compose_bars_are_built_only_when_a_stack_starts() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-lazy-bars");
        let (_, _, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let clips = || {
            let i = h.app.inner.borrow();
            let c = &i.panes[&pane].compose;
            (c.stack_clip.clone(), c.logs_clip.clone())
        };
        let (stack_clip, logs_clip) = clips();
        assert!(stack_clip.first_child().is_none(), "a fresh pane builds no stack bar");
        assert!(logs_clip.first_child().is_none(), "a fresh pane builds no logs bar");
        assert!(!stack_clip.is_visible() && !logs_clip.is_visible());

        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running)
        });
        wait_for(8_000, || stack_clip.first_child().is_some_and(|b| b.is_visible()));
        assert!(stack_clip.is_visible(), "the clip shows with its bar");
        assert!(
            stack_clip.first_child().unwrap().has_css_class("compose-stack"),
            "the stack clip holds the stack bar"
        );
        assert!(
            logs_clip.first_child().is_some_and(|b| b.has_css_class("compose-logs")),
            "the logs bar is built with the stack bar"
        );
        assert!(!logs_clip.is_visible(), "no logs are followed, so the logs bar stays hidden");
    });
}

#[test]
fn rebuild_stops_the_attached_up_then_runs_up_build_in_the_pane() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-rebuild");
        let (_, record, _) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Up);
        wait_for(8_000, || ran().ends_with(" up\n"));
        pump(500);

        oxishell::ui::compose_ui::rebuild(&h.app, pane);
        wait_for(15_000, || ran().contains(" up --build"));
        let log = ran();
        assert!(
            log.find(" up\n").unwrap() < log.find(" up --build").unwrap(),
            "up --build runs after the attached up: {log}"
        );
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].busy);
        let i = h.app.inner.borrow();
        let stack = i.panes[&pane].compose.stack.as_ref().expect("the stack bar stays");
        assert!(stack.attached);
    });
}

#[test]
fn rebuild_with_another_program_in_the_pane_opens_a_split() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-rebuild-split");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running && !s.attached)
        });
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        term.feed_child(b"sleep 30\n");
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].busy);
        let before = h.app.inner.borrow().panes.len();

        oxishell::ui::compose_ui::rebuild(&h.app, pane);
        wait_for(8_000, || h.app.inner.borrow().panes.len() == before + 1);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(15_000, || ran().contains(" up --build"));
        assert!(h.app.inner.borrow().panes[&pane].busy, "sleep still runs in the first pane");
    });
}

#[test]
fn turning_the_launcher_off_hides_everything_and_stops_nothing() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-off");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let (button, bar) = {
            let i = h.app.inner.borrow();
            let bar = i.panes[&pane].compose.bars().stack_bar.clone();
            (i.panes[&pane].compose.button.clone(), bar)
        };
        wait_for(8_000, || bar.is_visible() && button.is_sensitive());

        h.app.inner.borrow_mut().config.compose.enabled = false;
        h.app.apply_config();
        pump(300);
        assert!(!button.is_visible() && !bar.is_visible());
        h.app.run_action("compose-files");
        pump(200);
        assert!(find_by_class(button.upcast_ref(), "compose-picker").is_none());
        pump(3_500);
        let ran = std::fs::read_to_string(&record).unwrap_or_default();
        assert!(!ran.contains(" stop") && !ran.contains(" down"), "{ran}");

        h.app.inner.borrow_mut().config.compose.enabled = true;
        h.app.apply_config();
        pump(300);
        assert!(button.is_visible() && bar.is_visible());
    });
}

#[test]
fn compose_bars_do_not_widen_the_pane() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-resize");
        let (_, _, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let frame = h.app.inner.borrow().panes[&pane].frame.clone();
        let min_w = || frame.measure(gtk4::Orientation::Horizontal, -1).0;
        let min_h = || frame.measure(gtk4::Orientation::Vertical, -1).0;
        let (w0, h0) = (min_w(), min_h());

        // Many services with ports make the chip row and status line long.
        let many: String = (0..12)
            .map(|i| format!(r#"{{"Service":"service-number-{i}","State":"running","Health":"","ExitCode":0,"Publishers":[{{"URL":"0.0.0.0","TargetPort":80,"PublishedPort":{},"Protocol":"tcp"}}]}}"#, 8000 + i))
            .collect::<Vec<_>>()
            .join("\n");
        // The bar shows only the services the file declares.
        std::fs::write(&file, declare_services(12)).unwrap();
        std::fs::write(&ps, many).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let (bar, logs_bar) = {
            let i = h.app.inner.borrow();
            let bars = i.panes[&pane].compose.bars();
            (bars.stack_bar.clone(), bars.logs_bar.clone())
        };
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.services.len() == 12)
        });
        wait_for(8_000, || {
            !h.app.inner.borrow().panes[&pane].term.pty().is_none() && !h.app.inner.borrow().panes[&pane].has_running_child()
        });
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::Logs);
        wait_for(8_000, || logs_bar.is_visible());
        pump(300);
        assert!(bar.is_visible());
        let (w1, h1) = (min_w(), min_h());
        eprintln!("pane minimum: before {w0}x{h0}, with bars {w1}x{h1}");
        assert!(w1 <= w0, "the bars must not raise the pane's minimum width ({w0} -> {w1})");
        // Height depends on how the chips wrap at the pane's real width; the
        // wrap test checks the bar takes only what its rows need.
        let _ = (h0, h1);
    });
}

#[test]
fn compose_stack_bar_wraps_its_chips_and_keeps_its_buttons_in_view_in_a_narrow_pane() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-wrap");
        let (_, _, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        // Two panes side by side: the launcher pane is about half the window.
        h.app.split(Some(pane), oxishell::model::Orient::Horizontal, None).unwrap();
        let many: String = (0..12)
            .map(|i| format!(r#"{{"Service":"service-number-{i}","State":"running","Health":"","ExitCode":0,"Publishers":[{{"URL":"0.0.0.0","TargetPort":80,"PublishedPort":{},"Protocol":"tcp"}}]}}"#, 8000 + i))
            .collect::<Vec<_>>()
            .join("\n");
        // The bar shows only the services the file declares.
        std::fs::write(&file, declare_services(12)).unwrap();
        std::fs::write(&ps, many).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        wait_for(8_000, || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.services.len() == 12)
        });
        pump(500);
        let (clip, frame, bar) = {
            let i = h.app.inner.borrow();
            let c = &i.panes[&pane].compose;
            let bar = c.bars().stack_bar.clone();
            (c.stack_clip.clone(), i.panes[&pane].frame.clone(), bar)
        };
        pump(800);
        screenshot(&h.app.window, "compose-stack-bar-narrow");
        let check = |label: &str| {
            let width = clip.width() as f32;
            let inside = |w: &gtk4::Widget| {
                let b = w.compute_bounds(&clip).unwrap();
                b.x() >= 0.0 && b.x() + b.width() <= width + 1.0
            };
            let all = widgets(&clip);
            let chips: Vec<_> = all.iter().filter(|w| w.has_css_class("compose-chip")).collect();
            assert_eq!(chips.len(), 12, "{label}");
            for c in &chips {
                assert!(inside(c), "{label}: chip {:?} is cut off", c.compute_bounds(&clip));
            }
            let stop = all.iter().find(|w| w.has_css_class("compose-stop")).expect("stop button");
            assert!(inside(stop), "{label}: [stop] is out of view: {:?}", stop.compute_bounds(&clip));
            let rows: std::collections::BTreeSet<i32> = chips.iter().map(|c| c.compute_bounds(&clip).unwrap().y() as i32).collect();
            assert!(rows.len() > 1, "{label}: chips wrap onto more lines");
            let needed = bar.measure(gtk4::Orientation::Vertical, clip.width()).1;
            assert!(
                clip.height() <= needed + 4,
                "{label}: the bar takes only the height its wrapped rows need ({} > {needed})",
                clip.height()
            );
            width
        };
        let half = check("half width");
        assert!(half < frame.root().unwrap().width() as f32 * 0.75, "pane is narrow: {half}");

        // Narrower still: split the launcher pane again (about a quarter of the window).
        h.app.split(Some(pane), oxishell::model::Orient::Horizontal, None).unwrap();
        pump(800);
        screenshot(&h.app.window, "compose-stack-bar-quarter");
        let quarter = check("quarter width");
        assert!(quarter < half * 0.75, "pane got narrower: {half} -> {quarter}");
    });
}

#[test]
fn typing_a_filter_in_the_compose_picker_narrows_the_list() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-filter-typed");
        let (_, record, _) = fake_docker(&h);
        std::fs::create_dir_all(h.root.join("home/proj/services/pay")).unwrap();
        std::fs::write(h.root.join("home/proj/docker-compose.yml"), "services:\n  api: {}\n").unwrap();
        std::fs::write(h.root.join("home/proj/services/pay/compose.yaml"), "services:\n  pay: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home/proj"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        let button = h.app.inner.borrow().panes[&pane].compose.button.clone();
        h.app.run_action("compose-files");
        pump(400);
        let pop = find_by_class(button.upcast_ref(), "compose-picker").expect("the picker opened");
        let list: gtk4::ListBox = find_descendant(&pop).unwrap();
        let entry: gtk4::SearchEntry = find_descendant(&pop).unwrap();
        let visible_files = || {
            widgets(&list)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::ListBoxRow>().ok())
                .filter(|r| r.is_child_visible() && !r.widget_name().starts_with("group:"))
                .map(|r| r.widget_name().to_string())
                .collect::<Vec<_>>()
        };

        // Real keys, as a user types them: the filter has the keyboard already.
        xdo(&["type", "--window", &h.window, "--delay", "40", "pay"]);
        pump(600);
        assert_eq!(entry.text().as_str(), "pay", "the letters go into the filter");
        assert_eq!(visible_files(), ["services/pay/compose.yaml"]);
        assert!(pop.is_visible(), "typing letters does not run actions");
        assert!(!std::fs::read_to_string(&record).unwrap_or_default().contains(" logs"));

        xdo(&["key", "--window", &h.window, "Return"]);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up"));
        assert!(ran().contains("compose -f services/pay/compose.yaml up"), "{}", ran());
        pump(300);
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        assert!(term.has_focus(), "typing goes back to the terminal after the picker closes");
    });
}

#[test]
fn compose_picker_shows_last_starts_service_matches_and_chips_for_the_selected_file() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-picker-history");
        let (_, record, _) = fake_docker(&h);
        std::fs::create_dir_all(h.root.join("home/proj/services/pay")).unwrap();
        std::fs::write(h.root.join("home/proj/docker-compose.yml"), "services:\n  api: {}\n  redis: {}\n").unwrap();
        std::fs::write(h.root.join("home/proj/services/pay/compose.yaml"), "services:\n  pay: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home/proj"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.scan.is_some());
        let button = h.app.inner.borrow().panes[&pane].compose.button.clone();

        // One earlier start of the root file, one of a file in another repo.
        let root_file = h.app.inner.borrow().panes[&pane].compose.scan.as_ref().unwrap().files[0]
            .path
            .clone();
        let now = oxishell::history::now_secs();
        let mut starts = Vec::new();
        oxishell::compose::record_start(
            &mut starts,
            std::path::Path::new("/elsewhere/compose.yml"),
            &oxishell::compose::Action::Up,
            now - 50,
        );
        oxishell::compose::record_start(&mut starts, &root_file, &oxishell::compose::Action::UpDetached, now - 240);
        oxishell::compose::save_starts(&starts);

        h.app.run_action("compose-files");
        pump(400);
        let pop = find_by_class(button.upcast_ref(), "compose-picker").expect("the picker opened");
        let list: gtk4::ListBox = find_descendant(&pop).unwrap();
        let entry: gtk4::SearchEntry = find_descendant(&pop).unwrap();

        // Last starts: only this repo's, with the action it ran.
        let pills: Vec<String> = widgets(&pop)
            .into_iter()
            .filter(|w| w.has_css_class("compose-pill"))
            .flat_map(|b| widgets(&b))
            .filter_map(|w| w.downcast::<gtk4::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert_eq!(pills.len(), 1, "{pills:?}");
        assert!(pills[0].contains("docker-compose") && pills[0].contains("up -d"), "{pills:?}");

        // Only the selected file shows its action chips.
        let shown_chips = || {
            widgets(&list)
                .into_iter()
                .filter(|w| w.has_css_class("compose-chips") && w.is_child_visible() && w.is_visible())
                .count()
        };
        assert_eq!(shown_chips(), 1);

        // The filter finds a file by one of its service names.
        xdo(&["type", "--window", &h.window, "--delay", "40", "redis"]);
        pump(600);
        assert_eq!(entry.text().as_str(), "redis");
        let visible_files = widgets(&list)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::ListBoxRow>().ok())
            .filter(|r| r.is_child_visible() && !r.widget_name().starts_with("group:"))
            .map(|r| r.widget_name().to_string())
            .collect::<Vec<_>>();
        assert_eq!(visible_files, ["docker-compose.yml"]);

        // The picker's own chord runs `down` for the selected file.
        xdo(&["key", "--window", &h.window, "ctrl+x"]);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" down"));
        assert!(ran().contains("compose -f docker-compose.yml down"), "{}", ran());
        assert!(!pop.is_visible(), "the picker closes after an action");
        // `down` is not a start: the saved list is unchanged.
        assert_eq!(oxishell::compose::load_starts().len(), 2);
    });
}

#[test]
fn the_typed_compose_path_follows_the_shells_real_folder() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-stale-cwd");
        let (_, record, _) = fake_docker(&h);
        std::fs::write(h.root.join("home/docker-compose.yml"), "services:\n  api: {}\n").unwrap();
        std::fs::create_dir_all(h.root.join("home/services/pay")).unwrap();
        let file = h.root.join("home/services/pay/compose.yaml");
        std::fs::write(&file, "services:\n  pay: {}\n").unwrap();
        let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home"))).unwrap();
        wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());

        // The shell is in `home`, but the pane's recorded folder is stale (the
        // meta worker refreshes it only every few seconds).
        h.app.inner.borrow_mut().panes.get_mut(&pane).unwrap().cwd = Some(h.root.join("home/services/pay"));
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up -d"));
        assert!(ran().contains("compose -f services/pay/compose.yaml up -d"), "{}", ran());
    });
}

/// Where the middle of `w` is in the main X window (the coordinates xdotool's
/// `--window` uses): includes the window's client-side shadow, and works for a
/// widget inside a popover (a separate surface placed relative to the window).
fn window_point(h: &Harness, w: &gtk4::Widget) -> (i32, i32) {
    let mid = gtk4::graphene::Point::new(w.width() as f32 / 2.0, w.height() as f32 / 2.0);
    let native = w.native().expect("widget is shown");
    let native_widget: gtk4::Widget = native.clone().upcast();
    let p = w.compute_point(&native_widget, &mid).expect("widget is in its native");
    let (tx, ty) = native.surface_transform();
    let (mut x, mut y) = (p.x() as f64 + tx, p.y() as f64 + ty);
    if native_widget != *h.app.window.upcast_ref::<gtk4::Widget>() {
        let popup = native
            .surface()
            .unwrap()
            .dynamic_cast::<gtk4::gdk::Popup>()
            .expect("a popup surface");
        x += popup.position_x() as f64;
        y += popup.position_y() as f64;
    }
    (x.round() as i32, y.round() as i32)
}

/// Click the middle of `w` with the real pointer.
fn click_widget(h: &Harness, w: &impl IsA<gtk4::Widget>) {
    // A layout still pending when the point is taken moves the widget from under
    // the pointer (a new chip row pushes a bar's buttons up): follow it until it
    // stays put.
    let mut at = window_point(h, w.as_ref());
    for _ in 0..20 {
        xdo(&["mousemove", "--window", &h.window, &at.0.to_string(), &at.1.to_string()]);
        pump(80);
        let now = window_point(h, w.as_ref());
        if now == at {
            break;
        }
        at = now;
    }
    xdo(&["click", "1"]);
    pump(150);
}

/// The first widget under `root` with CSS class `class` whose label contains `text`.
fn button_with(root: &impl IsA<gtk4::Widget>, class: &str, text: &str) -> Option<gtk4::Button> {
    widgets(root)
        .into_iter()
        .filter(|w| w.has_css_class(class))
        .filter_map(|w| w.downcast::<gtk4::Button>().ok())
        .find(|b| b.label().is_some_and(|l| l.contains(text)))
}

#[test]
fn a_single_service_crash_keeps_its_red_chip_and_clicking_it_restarts_the_service() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-crash-chip");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
        assert!(
            button_with(&bar, "compose-chip", "api").unwrap().has_css_class("compose-up"),
            "a running service's chip is green"
        );

        std::fs::write(
            &ps,
            r#"{"Service":"api","State":"exited","Health":"","ExitCode":1,"Publishers":[]}"#,
        )
        .unwrap();
        wait_for(8_000, || {
            button_with(&bar, "compose-chip", "api").is_some_and(|c| c.has_css_class("compose-down"))
        });
        pump(7_000);
        assert!(bar.is_visible(), "the bar stays after the only service crashed");
        let chip = button_with(&bar, "compose-chip", "api").expect("the red api chip");
        assert!(chip.label().unwrap().starts_with('✗'));

        click_widget(&h, &chip);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" restart api"));
    });
}

#[test]
fn the_stack_bar_shows_only_the_services_its_file_declares() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-own-services");
        let (_, _, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        // `ps` lists the whole project: another compose file in the same
        // folder started `postgres`, which this file does not declare.
        let postgres = r#"{"Service":"postgres","State":"exited","Health":"","ExitCode":0,"Publishers":[]}"#;
        std::fs::write(&ps, format!("{PS_API_RUNNING}\n{postgres}\n")).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
        pump(500);
        assert!(
            button_with(&bar, "compose-chip", "postgres").is_none(),
            "postgres is another file's service"
        );
        assert_eq!(h.app.inner.borrow().panes[&pane].compose.stack.as_ref().unwrap().services.len(), 1);
    });
}

#[test]
fn clicking_stop_sends_no_crash_alert_for_killed_containers_and_removes_the_bar() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-stop-137");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
        pump(5_500); // past the start-up grace period

        let stop = button_with(&bar, "compose-bar-btn", "[stop]").expect("[stop]");
        click_widget(&h, &stop);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" stop"));
        // The service ignored SIGTERM and was killed: exit 137.
        std::fs::write(
            &ps,
            r#"{"Service":"api","State":"exited","Health":"","ExitCode":137,"Publishers":[]}"#,
        )
        .unwrap();
        wait_for(8_000, || !bar.is_visible());
        let alerts = h
            .app
            .inner
            .borrow()
            .notes
            .all()
            .iter()
            .filter(|n| n.title.contains("exited"))
            .count();
        assert_eq!(alerts, 0, "a stop the user asked for is not a crash");
    });
}

#[test]
fn a_stopped_stack_leaves_a_run_again_strip_for_two_commands() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-rerun");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        let starts = || ran().lines().filter(|l| l.ends_with(" up -d")).count();
        let exited = r#"{"Service":"api","State":"exited","Health":"","ExitCode":137,"Publishers":[]}"#;
        let (term, bar, strip) = {
            let i = h.app.inner.borrow();
            let term = i.panes[&pane].term.clone();
            let bars = i.panes[&pane].compose.bars();
            let (bar, strip) = (bars.stack_bar.clone(), bars.rerun_bar.clone());
            drop(bars);
            (term, bar, strip)
        };
        let strip_text = || {
            widgets(&strip)
                .into_iter()
                .filter(|w| w.has_css_class("compose-rerun-text"))
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .map(|l| l.label().to_string())
                .next()
                .unwrap_or_default()
        };
        // Wait on state, not on fixed pauses or on effects of an earlier round:
        // a slow runner (CI) must not see the previous round's ` stop`, click a
        // button before it can act, or type before the shell reads commands.
        let ready = || h.app.inner.borrow().panes[&pane].prompt_is_empty();
        let seen_running = || {
            h.app.inner.borrow().panes[&pane]
                .compose
                .stack
                .as_ref()
                .is_some_and(|s| s.seen_running && !s.capturing)
        };
        let stops = || ran().lines().filter(|l| l.ends_with(" stop")).count();
        let commands = || h.app.inner.borrow().panes[&pane].compose.stopped.as_ref().map(|s| s.commands);
        let stop_and_wait_for_strip = |round: usize| {
            std::fs::write(&ps, PS_API_RUNNING).unwrap();
            wait_for(8_000, seen_running);
            wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
            pump(5_500); // past the start-up grace period
            let stop = button_with(&bar, "compose-bar-btn", "[stop]").expect("[stop]");
            wait_for(2_000, || stop.is_mapped() && stop.is_sensitive());
            click_widget(&h, &stop);
            wait_for(8_000, || stops() == round);
            std::fs::write(&ps, exited).unwrap();
            wait_for(8_000, || !bar.is_visible());
            wait_for(2_000, || strip.is_visible());
        };

        wait_for(8_000, ready);
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        stop_and_wait_for_strip(1);
        assert_eq!(strip_text(), "docker-compose.yml  stopped just now · 1 service");
        screenshot(&h.app.window, "compose-rerun-strip");

        // [up -d] starts the same stack again: the strip makes way for the bar.
        let up_d = button_with(&strip, "compose-bar-btn", "[up -d]").expect("[up -d]");
        wait_for(8_000, ready);
        wait_for(2_000, || up_d.is_mapped() && up_d.is_sensitive() && up_d.width() > 0);
        click_widget(&h, &up_d);
        wait_for(8_000, || starts() == 2);
        assert!(!strip.is_visible(), "the stack runs again: no strip");
        assert!(h.app.inner.borrow().panes[&pane].compose.stopped.is_none());

        stop_and_wait_for_strip(2);
        assert_eq!(commands(), Some(0));
        wait_for(8_000, ready);
        h.point(&term);
        xdo(&["click", "1"]);
        wait_for(2_000, || term.has_focus());
        xdo(&["type", "--delay", "15", "echo one"]);
        xdo(&["key", "Return"]);
        wait_for(4_000, || commands() == Some(1));
        wait_for(8_000, ready);
        xdo(&["key", "Return"]); // an empty line is not a command
        pump(500);
        wait_for(8_000, ready);
        assert_eq!(commands(), Some(1), "an empty line is not a command");
        assert!(strip.is_visible(), "one command run: the strip stays");
        xdo(&["type", "--delay", "15", "echo two"]);
        xdo(&["key", "Return"]);
        wait_for(4_000, || !strip.is_visible());
        assert!(h.app.inner.borrow().panes[&pane].compose.stopped.is_none());
        assert_eq!(starts(), 2, "typing commands starts nothing");
    });
}

#[test]
fn with_run_immediately_off_pressing_enter_starts_the_stack_bar() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("compose-no-auto-run");
        let (_, record, ps) = fake_docker(&h);
        let (pane, file) = compose_workspace(&h, "shop");
        h.app.inner.borrow_mut().config.compose.run_immediately = false;
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        let (term, bar) = {
            let i = h.app.inner.borrow();
            let bar = i.panes[&pane].compose.bars().stack_bar.clone();
            (i.panes[&pane].term.clone(), bar)
        };
        term.grab_focus();
        pump(200);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();

        // Typed, then cancelled with Ctrl+C: nothing starts.
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        pump(300);
        assert!(!ran().contains(" up"), "only typed, not run");
        xdo(&["key", "--window", &h.window, "ctrl+c"]);
        pump(200);
        xdo(&["key", "--window", &h.window, "Return"]);
        pump(1_500);
        assert!(h.app.inner.borrow().panes[&pane].compose.stack.is_none(), "cancelled: no bar");

        // Typed, then Enter pressed by the user: it runs and the bar appears.
        oxishell::ui::compose_ui::run(&h.app, pane, &file, oxishell::compose::Action::UpDetached);
        pump(300);
        xdo(&["key", "--window", &h.window, "Return"]);
        wait_for(8_000, || ran().contains(" up -d"));
        wait_for(8_000, || bar.is_visible());
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
    });
}

// ---- Compose launcher, driven only by real mouse clicks and key presses ----
//
// These tests use the launcher the way a person does: they never call the
// launcher's functions directly. A bug that only shows with real input (focus,
// key routing, layout) must fail here.

/// A workspace in `home/proj` (a project folder: the automatic scan of `$HOME` itself is shallow) with the given compose files (relative path, YAML),
/// once its launcher button shows. Returns the pane and the button.
fn ui_launcher_setup(h: &Harness, files: &[(&str, &str)]) -> (oxishell::model::PaneId, gtk4::Button) {
    for (rel, yaml) in files {
        let p = h.root.join("home/proj").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, yaml).unwrap();
    }
    let (_, pane) = h.app.new_workspace(Some("shop"), Some(h.root.join("home/proj"))).unwrap();
    wait_for(8_000, || h.app.inner.borrow().panes[&pane].compose.button.is_visible());
    let (button, term) = {
        let i = h.app.inner.borrow();
        (i.panes[&pane].compose.button.clone(), i.panes[&pane].term.clone())
    };
    term.grab_focus();
    pump(200);
    (pane, button)
}

fn press(h: &Harness, key: &str) {
    xdo(&["key", "--window", &h.window, key]);
    pump(200);
}

fn type_keys(h: &Harness, text: &str) {
    xdo(&["type", "--window", &h.window, "--delay", "30", text]);
    pump(300);
}

/// The open picker under `button`, if it is showing.
fn open_picker(button: &gtk4::Button) -> Option<gtk4::Widget> {
    find_by_class(button.upcast_ref(), "compose-picker").filter(|p| p.is_visible())
}

/// Names (relative paths) of the file rows the picker shows.
fn picker_files(pop: &gtk4::Widget) -> Vec<String> {
    widgets(pop)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::ListBoxRow>().ok())
        .filter(|r| r.is_child_visible() && !r.widget_name().starts_with("group:"))
        .map(|r| r.widget_name().to_string())
        .collect()
}

fn picker_selected(pop: &gtk4::Widget) -> Option<String> {
    let list: gtk4::ListBox = find_descendant(pop).unwrap();
    list.selected_row().map(|r| r.widget_name().to_string())
}

const UI_FILES: &[(&str, &str)] = &[
    ("docker-compose.yml", "services:\n  api: {}\n  web: {}\n"),
    ("docker-compose-dev.yml", "services:\n  api: {}\n"),
    ("services/pay/compose.yaml", "services:\n  pay: {}\n"),
];

#[test]
fn ui_launcher_clicking_the_button_opens_the_picker_and_esc_gives_typing_back_to_the_shell() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-click-esc");
        fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        click_widget(&h, &button);
        pump(300);
        let pop = open_picker(&button).expect("a click opens the picker");
        assert_eq!(
            picker_selected(&pop).as_deref(),
            Some("docker-compose-dev.yml"),
            "first file selected"
        );
        screenshot(&pop, "ui-launcher-picker");

        press(&h, "Escape");
        assert!(open_picker(&button).is_none(), "Esc closes the picker");
        type_keys(&h, "echo typed-after-esc");
        press(&h, "Return");
        let term = h.app.inner.borrow().panes[&pane].term.clone();
        wait_for(5_000, || {
            term.text_format(vte4::Format::Text).unwrap().matches("typed-after-esc").count() >= 2
        });
        // Open and close it again and again (mouse and keyboard), then type.
        for _ in 0..3 {
            // A real hand always moves a little between clicks; synthetic
            // input with zero motion does not reach the window again.
            xdo(&["mousemove_relative", "--", "40", "40"]);
            pump(100);
            click_widget(&h, &button);
            assert!(wait_until(&|| open_picker(&button).is_some(), 2), "reopens");
            press(&h, "Escape");
            press(&h, "ctrl+shift+l");
            assert!(wait_until(&|| open_picker(&button).is_some(), 2), "reopens from the shortcut");
            press(&h, "Escape");
        }
        type_keys(&h, "echo still-typing");
        press(&h, "Return");
        wait_for(5_000, || {
            term.text_format(vte4::Format::Text).unwrap().matches("still-typing").count() >= 2
        });
    });
}

/// Choosing a file starts a stack, which disables the picker's button while the
/// pointer is still over the closing picker. The window must let go of the
/// picker then too: a layout with a removed popover under the pointer crashes.
#[test]
fn closing_the_picker_of_a_disabled_button_under_the_pointer_is_safe() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("picker-disabled");
        fake_docker(&h);
        let (_, button) = ui_launcher_setup(&h, UI_FILES);
        for _ in 0..12 {
            button.set_sensitive(true);
            press(&h, "ctrl+shift+l");
            assert!(wait_until(&|| open_picker(&button).is_some(), 3), "the picker opens");
            let pop = open_picker(&button).unwrap();
            // Its middle; the picker is its own X window, so aim from the button.
            let p = button.compute_point(&h.app.window, &gtk4::graphene::Point::new(0.0, 0.0)).unwrap();
            let (x, y) = (p.x() as i32 + button.width() / 2, p.y() as i32 + button.height() + 40);
            xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
            pump(80);
            assert!(
                pop.state_flags().contains(gtk4::StateFlags::PRELIGHT),
                "the pointer is over the picker"
            );
            button.set_sensitive(false);
            pop.downcast_ref::<gtk4::Popover>().unwrap().popdown();
            for _ in 0..15 {
                h.app.window.child().unwrap().queue_resize();
                button.queue_resize();
                pump(8);
            }
            assert!(pop.parent().is_none(), "the closed picker is removed");
        }
    });
}

#[test]
fn ui_launcher_shortcut_opens_the_picker_and_the_arrow_keys_skip_folder_headers() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-keys");
        fake_docker(&h);
        let (_, button) = ui_launcher_setup(&h, UI_FILES);
        press(&h, "ctrl+shift+l");
        pump(200);
        let pop = open_picker(&button).expect("Ctrl+Shift+L opens the picker");
        let sel = || picker_selected(&pop);
        assert_eq!(sel().as_deref(), Some("docker-compose-dev.yml"));
        press(&h, "Down");
        assert_eq!(sel().as_deref(), Some("docker-compose.yml"));
        press(&h, "Down");
        assert_eq!(
            sel().as_deref(),
            Some("services/pay/compose.yaml"),
            "skips the services/pay/ header"
        );
        press(&h, "Down");
        assert_eq!(sel().as_deref(), Some("docker-compose-dev.yml"), "wraps to the top");
        press(&h, "Up");
        assert_eq!(sel().as_deref(), Some("services/pay/compose.yaml"), "wraps to the bottom");
        press(&h, "Up");
        assert_eq!(sel().as_deref(), Some("docker-compose.yml"));
    });
}

#[test]
fn ui_launcher_filter_no_match_does_nothing_and_backspace_brings_the_list_back() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-filter");
        let (_, record, _) = fake_docker(&h);
        let (_, button) = ui_launcher_setup(&h, UI_FILES);
        press(&h, "ctrl+shift+l");
        let pop = open_picker(&button).expect("picker");
        type_keys(&h, "zzz");
        pump(400);
        assert!(picker_files(&pop).is_empty(), "nothing matches");
        press(&h, "Return");
        assert!(open_picker(&button).is_some(), "Enter with no match keeps the picker open");
        assert!(
            !std::fs::read_to_string(&record).unwrap_or_default().contains(" up"),
            "and runs nothing"
        );
        for _ in 0..3 {
            press(&h, "BackSpace");
        }
        pump(400);
        assert_eq!(picker_files(&pop).len(), 3, "the full list is back");
        type_keys(&h, "dev");
        pump(400);
        assert_eq!(picker_files(&pop), ["docker-compose-dev.yml"]);
        press(&h, "Down");
        assert_eq!(picker_selected(&pop).as_deref(), Some("docker-compose-dev.yml"));
    });
}

#[test]
fn ui_launcher_row_buttons_clicked_with_the_mouse_run_their_action() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-row-buttons");
        let (_, record, _) = fake_docker(&h);
        let (_, button) = ui_launcher_setup(&h, UI_FILES);
        click_widget(&h, &button);
        let pop = open_picker(&button).expect("picker");
        // Only the selected file shows its action chips: select the pay file first.
        press(&h, "Down");
        press(&h, "Down");
        assert_eq!(picker_selected(&pop).as_deref(), Some("services/pay/compose.yaml"));
        let row = widgets(&pop)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::ListBoxRow>().ok())
            .find(|r| r.widget_name() == "services/pay/compose.yaml")
            .unwrap();
        let down = widgets(&row)
            .into_iter()
            .filter(|w| w.has_css_class("compose-chip-btn"))
            .find(|w| w.tooltip_text().is_some_and(|t| t == "down"))
            .expect("down chip");
        click_widget(&h, &down);
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" down"));
        assert!(ran().contains("compose -f services/pay/compose.yaml down"), "{}", ran());
        assert!(open_picker(&button).is_none(), "the picker closes");
    });
}

#[test]
fn ui_launcher_a_busy_pane_disables_the_button_and_the_shortcut() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-busy");
        fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        type_keys(&h, "sleep 30");
        press(&h, "Return");
        wait_for(8_000, || !button.is_sensitive());
        assert_eq!(button.tooltip_text().as_deref(), Some("Busy: wait for the command to finish"));
        click_widget(&h, &button);
        assert!(open_picker(&button).is_none(), "a click on the disabled button does nothing");
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_none(), "nor does the shortcut");
        press(&h, "ctrl+c");
        wait_for(8_000, || button.is_sensitive());
        assert!(!h.app.inner.borrow().panes[&pane].busy);
    });
}

#[test]
fn ui_launcher_stack_bar_buttons_and_chips_work_with_the_mouse() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-bar-clicks");
        let (_, record, ps) = fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        // Start detached from the keyboard: open, move to docker-compose.yml, `d`.
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_some());
        press(&h, "Down");
        // Tab moves to the first action chip (up -d); Enter runs it.
        press(&h, "Tab");
        press(&h, "Return");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains("compose -f docker-compose.yml up -d"));
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());
        screenshot(&h.app.window, "ui-launcher-stack-bar");

        let restart = button_with(&bar, "compose-bar-btn", "[restart]").unwrap();
        // Each bar action has its own colour: rebuild accent, restart yellow, stop red.
        assert!(restart.has_css_class("compose-restart"));
        assert!(button_with(&bar, "compose-bar-btn", "[rebuild]")
            .unwrap()
            .has_css_class("compose-rebuild"));
        assert!(button_with(&bar, "compose-bar-btn", "[stop]")
            .unwrap()
            .has_css_class("compose-stop"));
        click_widget(&h, &restart);
        wait_for(8_000, || ran().lines().any(|l| l.ends_with(" restart")));
        wait_for(8_000, || restart.is_sensitive());
        let chip = button_with(&bar, "compose-chip", "api").unwrap();
        click_widget(&h, &chip);
        wait_for(8_000, || ran().contains(" restart api"));
        let stop = button_with(&bar, "compose-bar-btn", "[stop]").unwrap();
        wait_for(8_000, || stop.is_sensitive());
        click_widget(&h, &stop);
        wait_for(8_000, || ran().lines().any(|l| l.ends_with(" stop")));
        std::fs::write(&ps, "").unwrap();
        wait_for(10_000, || !bar.is_visible());
    });
}

#[test]
fn ui_launcher_logs_line_stop_logs_clicked_with_the_mouse() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-logs");
        let (_, record, _) = fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_some());
        press(&h, "ctrl+l");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" logs -f"));
        let logs_bar = h.app.inner.borrow().panes[&pane].compose.bars().logs_bar.clone();
        wait_for(8_000, || logs_bar.is_visible());
        let stop_logs = button_with(&logs_bar, "compose-bar-btn", "[stop logs]").unwrap();
        click_widget(&h, &stop_logs);
        wait_for(8_000, || !h.app.inner.borrow().panes[&pane].busy);
        wait_for(8_000, || !logs_bar.is_visible());
        assert!(!ran().contains(" stop\n") && !ran().contains(" down"), "{}", ran());
        wait_for(8_000, || button.is_sensitive());
    });
}

#[test]
fn ui_launcher_dragging_the_divider_narrows_a_pane_that_shows_the_stack_bar() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-drag");
        let (_, record, ps) = fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        let many: String = (0..10)
            .map(|i| format!(r#"{{"Service":"service-number-{i}","State":"running","Health":"","ExitCode":0,"Publishers":[{{"URL":"0.0.0.0","TargetPort":80,"PublishedPort":{},"Protocol":"tcp"}}]}}"#, 8000 + i))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&ps, many).unwrap();
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_some());
        press(&h, "Tab");
        press(&h, "Return");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains(" up -d"));
        // The bar shows only the services the started file declares.
        let started = h.app.inner.borrow().panes[&pane].compose.stack.as_ref().unwrap().file.clone();
        std::fs::write(started, declare_services(10)).unwrap();
        let (bar, frame) = {
            let i = h.app.inner.borrow();
            let bar = i.panes[&pane].compose.bars().stack_bar.clone();
            (bar, i.panes[&pane].frame.clone())
        };
        wait_for(8_000, || {
            bar.is_visible() && button_with(&bar, "compose-chip", "service-number-9").is_some()
        });
        // Split with the real shortcut, then drag the divider far to the left.
        press(&h, "ctrl+shift+e");
        pump(800);
        let paned = frame
            .ancestor(gtk4::Paned::static_type())
            .unwrap()
            .downcast::<gtk4::Paned>()
            .unwrap();
        let before = frame.width();
        let handle = paned_handle(&paned);
        let (x, y) = window_point(&h, &handle);
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(100);
        xdo(&["mousedown", "1"]);
        for step in 1..=10 {
            let nx = x - step * (before / 2 / 10).max(10);
            xdo(&["mousemove", "--window", &h.window, &nx.to_string(), &y.to_string()]);
            pump(40);
        }
        xdo(&["mouseup", "1"]);
        pump(600);
        screenshot(&h.app.window, "ui-launcher-drag");
        let after = frame.width();
        assert!(after < before * 2 / 3, "the divider moved: {before} -> {after}");
        let clip = h.app.inner.borrow().panes[&pane].compose.stack_clip.clone();
        let width = clip.width() as f32;
        let stop = button_with(&bar, "compose-bar-btn", "[stop]").unwrap();
        let b = stop.compute_bounds(&clip).unwrap();
        assert!(b.x() + b.width() <= width + 1.0, "[stop] stays in view after the drag");
        for c in widgets(&clip).into_iter().filter(|w| w.has_css_class("compose-chip")) {
            let b = c.compute_bounds(&clip).unwrap();
            assert!(b.x() + b.width() <= width + 1.0, "a chip is cut off after the drag");
        }
    });
}

#[test]
fn ui_launcher_stop_clicked_during_the_first_pull_interrupts_the_up() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-stop-while-pulling");
        let (_, record, _) = fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        // `up` in the pane, still pulling: no containers exist yet (ps is empty).
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_some());
        press(&h, "Down");
        press(&h, "Return");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains("compose -f docker-compose.yml up"));
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || bar.is_visible());
        pump(1_000);
        assert!(h.app.inner.borrow().panes[&pane].busy, "up is still running");

        let stop = button_with(&bar, "compose-bar-btn", "[stop]").expect("[stop]");
        click_widget(&h, &stop);
        // The up ends (as with Ctrl+C) and the bar goes away; the button is usable again.
        wait_for(8_000, || !h.app.inner.borrow().panes[&pane].busy);
        wait_for(10_000, || !bar.is_visible());
        wait_for(8_000, || button.is_sensitive());
    });
}

#[test]
fn ui_launcher_stop_on_running_containers_uses_docker_compose_stop_not_ctrl_c() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ui-launcher-stop-running");
        let (_, record, ps) = fake_docker(&h);
        let (pane, button) = ui_launcher_setup(&h, UI_FILES);
        std::fs::write(&ps, PS_API_RUNNING).unwrap();
        // Attached `up` in the pane, containers already running (not a first pull).
        press(&h, "ctrl+shift+l");
        assert!(open_picker(&button).is_some());
        press(&h, "Down");
        press(&h, "Return");
        let ran = || std::fs::read_to_string(&record).unwrap_or_default();
        wait_for(8_000, || ran().contains("compose -f docker-compose.yml up"));
        let bar = h.app.inner.borrow().panes[&pane].compose.bars().stack_bar.clone();
        wait_for(8_000, || button_with(&bar, "compose-chip", "api").is_some());

        let stop = button_with(&bar, "compose-bar-btn", "[stop]").expect("[stop]");
        click_widget(&h, &stop);
        wait_for(8_000, || ran().lines().any(|l| l.ends_with(" stop")));
        pump(1_000);
        // The proper stop runs in the background; the pane got no Ctrl+C, so the
        // attached `up` keeps running until compose stops it.
        assert!(h.app.inner.borrow().panes[&pane].busy, "no Ctrl+C was sent to the pane");
    });
}

fn all_by_class(root: &gtk4::Widget, class: &str, out: &mut Vec<gtk4::Widget>) {
    if root.has_css_class(class) {
        out.push(root.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        all_by_class(&c, class, out);
        child = c.next_sibling();
    }
}

fn all_of_type<T: IsA<gtk4::Widget>>(root: &gtk4::Widget, out: &mut Vec<T>) {
    if let Ok(t) = root.clone().downcast::<T>() {
        out.push(t);
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        all_of_type(&c, out);
        child = c.next_sibling();
    }
}

fn widget_text(w: &gtk4::Widget) -> String {
    let mut labels: Vec<gtk4::Label> = Vec::new();
    all_of_type(w, &mut labels);
    labels.iter().map(|l| l.label().to_string()).collect::<Vec<_>>().join(" ")
}

/// The name a tab shows, without its state glyph and unread dot.
fn tab_name(h: &Harness, tab: oxishell::model::TabId) -> String {
    let mut v = Vec::new();
    all_by_class(&tab_of(h, tab), "tab-label", &mut v);
    widget_text(&v[0])
}

/// The state glyph a tab shows ("" for a tab without an agent).
fn tab_glyph(h: &Harness, tab: oxishell::model::TabId) -> String {
    let mut v = Vec::new();
    all_by_class(&tab_of(h, tab), "tab-glyph", &mut v);
    v.first().filter(|g| g.is_visible()).map(widget_text).unwrap_or_default()
}

/// Mapped widgets with `class` anywhere in the window.
fn by_class(h: &Harness, class: &str) -> Vec<gtk4::Widget> {
    let mut out = Vec::new();
    all_by_class(h.app.window.upcast_ref(), class, &mut out);
    out.into_iter().filter(|w| w.is_mapped()).collect()
}

/// Tab ids of a workspace and the shown one.
fn ws_tabs(h: &Harness, wid: u64) -> (Vec<u64>, u64) {
    let i = h.app.inner.borrow();
    let ws = i.state.workspace(wid).unwrap();
    (ws.tabs.iter().map(|t| t.id).collect(), ws.tab().id)
}

fn tab_of(h: &Harness, tab: u64) -> gtk4::Widget {
    by_class(h, "tab")
        .into_iter()
        .find(|t| t.widget_name() == format!("tab-{tab}"))
        .unwrap_or_else(|| panic!("no tab widget for tab {tab}"))
}

fn shown_tab_page(h: &Harness) -> Option<String> {
    let bar_parent = by_class(h, "tab-bar").first()?.parent()?;
    find_descendant::<gtk4::Stack>(&bar_parent)?
        .visible_child_name()
        .map(|n| n.to_string())
}

/// Press on `from`, move in small real steps to `to` (window coordinates), release.
fn drag_between(h: &Harness, from: (i32, i32), to: (i32, i32)) {
    xdo(&["mousemove", "--window", &h.window, &from.0.to_string(), &from.1.to_string()]);
    pump(60);
    xdo(&["mousedown", "1"]);
    pump(60);
    let steps = 12;
    let (dx, dy) = ((to.0 - from.0) / steps, (to.1 - from.1) / steps);
    for _ in 0..steps {
        xdo(&["mousemove_relative", "--", &dx.to_string(), &dy.to_string()]);
        pump(25);
    }
    pump(150);
    xdo(&["mouseup", "1"]);
    pump(400);
}

fn at(h: &Harness, w: &gtk4::Widget, fx: f32) -> (i32, i32) {
    let p = w
        .compute_point(
            &h.app.window,
            &gtk4::graphene::Point::new(w.width() as f32 * fx, w.height() as f32 / 2.0),
        )
        .unwrap();
    (p.x() as i32, p.y() as i32)
}

#[test]
fn tab_bar_new_switch_and_close() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabs");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        pump(300);
        let (term_before, pid) = {
            let i = h.app.inner.borrow();
            (i.panes[&p].term.clone(), i.panes[&p].pid.get().unwrap())
        };
        assert_eq!(by_class(&h, "tab-bar").len(), 1, "one tab bar for the workspace");
        assert_eq!(by_class(&h, "tab").len(), 1);
        // "+" opens the launcher; its first quick action is a terminal.
        h.point(&by_class(&h, "tab-new")[0]);
        xdo(&["click", "1"]);
        pump(400);
        assert_eq!(ws_tabs(&h, wid).0.len(), 1, "the launcher opens no tab by itself");
        click_widget(&h, &by_class(&h, "launcher-terminal")[0]);
        pump(250);
        let (tabs, shown) = ws_tabs(&h, wid);
        assert_eq!(tabs.len(), 2);
        assert!(by_class(&h, "launcher-terminal").is_empty(), "the launcher closes");
        assert_eq!(shown, tabs[1], "the new tab is shown");
        let q = h.app.focused_pane().unwrap();
        assert_ne!(q, p);
        assert!(h.app.inner.borrow().panes[&q].term.has_focus(), "the new tab's terminal has focus");
        assert_eq!(by_class(&h, "tab").len(), 2);
        assert_eq!(by_class(&h, "tab-bar").len(), 1, "still one bar");
        assert!(!term_before.is_mapped(), "the first tab's terminal is hidden");
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "and its shell keeps running");

        h.point(&tab_of(&h, tabs[0]));
        xdo(&["click", "1"]);
        pump(300);
        assert_eq!(h.app.focused_pane(), Some(p));
        assert_eq!(shown_tab_page(&h), Some(tabs[0].to_string()));
        assert!(tab_of(&h, tabs[0]).has_css_class("tab-active"));
        assert_eq!(h.app.inner.borrow().panes[&p].term, term_before, "not recreated");
        assert!(term_before.has_focus());

        let close = find_by_class(&tab_of(&h, tabs[1]), "tab-close").expect("tab has a close button");
        h.point(&close);
        xdo(&["click", "1"]);
        pump(400);
        assert_eq!(ws_tabs(&h, wid).0, vec![tabs[0]]);
        assert!(!h.app.inner.borrow().panes.contains_key(&q));
    });
}

#[test]
fn launcher_search_and_enter_start_an_agent_in_a_new_tab() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wslauncher");
        let wid = h.app.inner.borrow().state.active.unwrap();
        pump(300);
        h.point(&by_class(&h, "tab-new")[0]);
        xdo(&["click", "1"]);
        pump(400);
        // Selecting an agent reveals its options inside the launcher.
        let fly_shown = |h: &Harness| {
            by_class(h, "launcher-options")
                .first()
                .and_then(|f| f.parent())
                .and_downcast::<gtk4::Revealer>()
                .is_some_and(|r| r.reveals_child())
        };
        assert!(!fly_shown(&h), "no options before an agent is picked");
        let search = by_class(&h, "launcher-search")[0].clone().downcast::<gtk4::SearchEntry>().unwrap();
        click_widget(&h, &by_class(&h, "launcher-agent-claude")[0]);
        pump(400);
        assert!(fly_shown(&h), "choosing Claude Code shows its options");
        let options = &by_class(&h, "launcher-options")[0];
        assert!(label_texts(options).iter().any(|t| t == "Claude Code"));
        assert!(label_texts(options).iter().any(|t| t == "Effort"));
        assert_eq!(ws_tabs(&h, wid).0.len(), 1, "choosing a provider does not launch it");
        // The search field has focus: filter to Codex and run it.
        search.grab_focus();
        xdo(&["type", "--delay", "40", "codex"]);
        pump(400);
        assert_eq!(search.text(), "codex", "the search field has the keyboard");
        assert!(!by_class(&h, "launcher-agent-codex").is_empty(), "Codex is listed");
        assert!(by_class(&h, "launcher-agent-claude").is_empty(), "others are filtered out");
        assert!(fly_shown(&h), "the only match shows its options");
        xdo(&["key", "Return"]);
        // Too soon for the new shell to be idle at its prompt, so the command
        // still waits in the new pane's input queue (pane.rs delivers it then).
        pump(120);
        let (tabs, shown) = ws_tabs(&h, wid);
        assert_eq!(tabs.len(), 2, "a new tab");
        assert_eq!(shown, tabs[1]);
        let p = h.app.focused_pane().unwrap();
        let queued = {
            let i = h.app.inner.borrow();
            let q = i.panes[&p].pending_input.borrow().clone();
            q.map(|q| String::from_utf8_lossy(&q).into_owned())
        };
        assert_eq!(queued.as_deref(), Some("codex\n"), "the agent command is typed into the new tab");
        assert!(by_class(&h, "launcher-search").is_empty(), "the launcher closes");
    });
}

#[test]
fn split_inside_a_tab_keeps_one_tab_bar() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabsplit");
        let wid = h.app.inner.borrow().state.active.unwrap();
        h.app.new_tab(Some(wid), None).unwrap();
        pump(300);
        let q = h.app.split(None, oxishell::model::Orient::Horizontal, None).unwrap();
        pump(300);
        assert_eq!(by_class(&h, "tab-bar").len(), 1, "splits get no tab bars");
        assert_eq!(by_class(&h, "tab").len(), 2, "a split adds no tab");
        let (tabs, shown) = ws_tabs(&h, wid);
        assert_eq!(shown, tabs[1]);
        let i = h.app.inner.borrow();
        let ws = i.state.workspace(wid).unwrap();
        assert_eq!(ws.tab().layout.panes().len(), 2, "the split is in the shown tab");
        assert_eq!(ws.tabs[0].layout.panes().len(), 1);
        assert!(i.panes[&q].term.is_mapped());
    });
}

#[test]
fn jump_to_unread_selects_background_tab() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabjump");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        let (t, q) = h.app.new_tab(Some(wid), None).unwrap();
        pump(300);
        h.app.focus_pane(p);
        pump(200);
        h.app.notify(Some(q), "Agent", "needs you", "test");
        pump(200);
        assert!(tab_of(&h, t).has_css_class("tab-unread"), "a hidden tab shows its unread dot");
        assert_eq!(h.app.jump_to_unread(), Some(q));
        pump(300);
        assert_eq!(shown_tab_page(&h), Some(t.to_string()));
        assert!(h.app.inner.borrow().panes[&q].term.has_focus());
        assert!(!tab_of(&h, t).has_css_class("tab-unread"));
    });
}

#[test]
fn a_running_agent_that_went_quiet_shows_as_done() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookInfo};
        let h = Harness::new("agentstall");
        let p = h.app.focused_pane().unwrap();
        h.app.agent_event(p, "claude", AgentState::Running, HookInfo::default()).unwrap();
        pump(200);
        assert_eq!(h.app.inner.borrow().panes[&p].agent_state(), Some(AgentState::Running));
        // An interrupted turn sends no hook: the terminal just stops changing.
        h.app.inner.borrow().panes[&p]
            .last_output
            .set(Instant::now() - Duration::from_secs(60));
        pump(1500);
        assert_eq!(h.app.inner.borrow().panes[&p].agent_state(), Some(AgentState::Idle));
        let sidebar: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let mut lines = Vec::new();
        all_by_class(&sidebar, "ws-session", &mut lines);
        assert!(widget_text(&lines[0]).contains('✓'), "{}", widget_text(&lines[0]));
    });
}

#[test]
fn sidebar_lists_each_tab_and_click_selects_it() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookInfo};
        let h = Harness::new("wstabsidebar");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        let sidebar: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let lines = || {
            let mut v = Vec::new();
            all_by_class(&sidebar, "ws-session", &mut v);
            v
        };
        pump(300);
        assert!(lines().is_empty(), "a single plain tab gets no line");
        let (t, q) = h.app.new_tab(Some(wid), None).unwrap();
        pump(300);
        let prompt = |s: &str| HookInfo {
            prompt: Some(s.into()),
            ..Default::default()
        };
        h.app.agent_event(p, "claude", AgentState::Running, prompt("Fix A")).unwrap();
        h.app.agent_event(q, "codex", AgentState::Waiting, prompt("Fix B")).unwrap();
        h.app.focus_pane(p);
        pump(200);
        let l = lines();
        assert_eq!(l.len(), 2, "one line per tab");
        let texts: Vec<String> = l.iter().map(widget_text).collect();
        let tips: Vec<String> = l.iter().map(|b| b.tooltip_text().unwrap_or_default().to_string()).collect();
        assert!(tips[0].contains("Claude") && texts[0].contains("Fix A"), "{tips:?} {texts:?}");
        assert!(
            tips[1].contains("Codex") && texts[1].contains("Needs input: Fix B"),
            "{tips:?} {texts:?}"
        );
        let mut rings = Vec::new();
        all_by_class(&l[0], "agent-ring", &mut rings);
        assert!(rings.iter().any(|ring| ring.is_mapped()), "a running session shows its ring");
        assert!(l[0].has_css_class("ws-session-active") && !l[1].has_css_class("ws-session-active"));
        h.point(&l[1]);
        xdo(&["click", "1"]);
        pump(300);
        assert_eq!(ws_tabs(&h, wid).1, t, "clicking a line shows its tab");
        assert_eq!(h.app.focused_pane(), Some(q));
        assert_eq!(lines()[1], l[1], "line widgets are reused across refreshes");

        // Only tabs with an AI agent are listed: a plain shell tab gets no line.
        h.app.new_tab(Some(wid), None).unwrap();
        pump(300);
        let l = lines();
        assert_eq!(l.len(), 2, "plain shell tabs are not listed");
        assert!(l
            .iter()
            .all(|x| !widget_text(x).contains("cmux") && !widget_text(x).contains("home")));
    });
}

#[test]
fn sidebar_lists_every_agent_in_a_split_tab() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookInfo};
        use oxishell::model::Orient;
        let h = Harness::new("wssplitagents");
        let p1 = h.app.focused_pane().unwrap();
        let p2 = h.app.split(Some(p1), Orient::Horizontal, None).unwrap();
        let p3 = h.app.split(Some(p2), Orient::Vertical, None).unwrap();
        pump(300);
        let prompt = |s: &str| HookInfo {
            prompt: Some(s.into()),
            ..Default::default()
        };
        h.app.agent_event(p1, "claude", AgentState::Running, prompt("Fix A")).unwrap();
        h.app.agent_event(p2, "codex", AgentState::Waiting, prompt("Fix B")).unwrap();
        h.app.agent_event(p3, "gemini", AgentState::Idle, prompt("Fix C")).unwrap();
        h.app.focus_pane(p1);
        pump(200);
        let sidebar: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let lines = || {
            let mut v = Vec::new();
            all_by_class(&sidebar, "ws-session", &mut v);
            v
        };
        let l = lines();
        let texts: Vec<String> = l.iter().map(widget_text).collect();
        assert_eq!(l.len(), 3, "one line per agent pane of the split tab: {texts:?}");
        assert!(
            texts[0].contains("Fix A") && texts[1].contains("Fix B") && texts[2].contains("Fix C"),
            "{texts:?}"
        );
        assert!(l[0].has_css_class("ws-session-active") && !l[2].has_css_class("ws-session-active"));
        h.point(&l[2]);
        xdo(&["click", "1"]);
        pump(300);
        assert_eq!(h.app.focused_pane(), Some(p3), "clicking a line focuses its pane");
        let l = lines();
        assert!(l[2].has_css_class("ws-session-active") && !l[0].has_css_class("ws-session-active"));

        // A named tab with several agents keeps each agent's own summary.
        let t = ws_tabs(&h, h.app.inner.borrow().state.active.unwrap()).1;
        h.app.rename_tab(t, Some("api")).unwrap();
        pump(200);
        let texts: Vec<String> = lines().iter().map(widget_text).collect();
        assert!(texts[1].contains("Fix B"), "{texts:?}");
        let headers = || {
            let mut v = Vec::new();
            all_by_class(&sidebar, "ws-tab-header", &mut v);
            v
        };
        assert!(headers().is_empty(), "one tab with agents gets no tab header");

        // Agents in a second tab: each tab's lines sit under a "Tab N" header.
        let wid = h.app.inner.borrow().state.active.unwrap();
        let (t2, q) = h.app.new_tab(Some(wid), None).unwrap();
        h.app.agent_event(q, "claude", AgentState::Running, prompt("Fix D")).unwrap();
        h.app.focus_pane(p1);
        pump(300);
        let hs = headers();
        let titles: Vec<String> = hs.iter().map(widget_text).collect();
        assert_eq!(titles, ["api", "Tab 2"], "a named tab shows its name, else its number");
        let mut ordered = Vec::new();
        all_by_class(&sidebar, "ws-session", &mut ordered);
        all_by_class(&sidebar, "ws-tab-header", &mut ordered);
        ordered.sort_by_key(|w| w.compute_point(&sidebar, &gtk4::graphene::Point::zero()).unwrap().y() as i32);
        let order: Vec<String> = ordered.iter().map(widget_text).collect();
        assert!(
            order[0] == "api" && order[1].contains("Fix A") && order[4].contains("Tab 2") && order[5].contains("Fix D"),
            "headers sit above their tab's lines: {order:?}"
        );
        assert!(lines().iter().all(|l| l.has_css_class("ws-session-grouped")));
        assert!(hs[0].has_css_class("ws-tab-header-active") && !hs[1].has_css_class("ws-tab-header-active"));
        h.point(&hs[1]);
        xdo(&["click", "1"]);
        pump(300);
        assert_eq!(ws_tabs(&h, wid).1, t2, "clicking a tab header shows that tab");
    });
}

#[test]
fn dragging_a_tab_reorders_it() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabdrag");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = ws_tabs(&h, wid).0[0];
        let (t1, _) = h.app.new_tab(Some(wid), None).unwrap();
        let (t2, _) = h.app.new_tab(Some(wid), None).unwrap();
        pump(400);
        drag_between(&h, at(&h, &tab_of(&h, t2), 0.5), at(&h, &tab_of(&h, first), 0.2));
        assert_eq!(ws_tabs(&h, wid), (vec![t2, first, t1], t2), "moved to the front, still shown");

        // Dropping a tab on a terminal does nothing: no move, no pasted text.
        h.app.focus_pane(p);
        pump(300);
        let term = h.app.inner.borrow().panes[&p].term.clone();
        let target: gtk4::Widget = term.clone().upcast();
        drag_between(&h, at(&h, &tab_of(&h, t1), 0.5), at(&h, &target, 0.5));
        assert_eq!(ws_tabs(&h, wid).0, vec![t2, first, t1]);
        let text = term.text_format(vte4::Format::Text).unwrap_or_default();
        assert!(!text.contains("oxishell-tab"), "the drag payload must not be pasted: {text}");
    });
}

/// Left and right edge of `w` in window coordinates.
fn span(h: &Harness, w: &gtk4::Widget) -> (f32, f32) {
    let x = w.compute_point(&h.app.window, &gtk4::graphene::Point::zero()).unwrap().x();
    (x, x + w.width() as f32)
}

#[test]
fn crowded_tabs_scroll_and_never_run_under_the_new_tab_button() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabcrowd");
        let name = "application_kvah_billing_plan.md";
        let repo = test_repo(&h, "crowd", &[(name, "a\n")], &[(name, "b\n")]);
        let (wid, _) = h.app.new_workspace(Some("crowd"), Some(repo.clone())).unwrap();
        pump(300);
        let tab_bar = || by_class(&h, "tab-bar")[0].clone();
        let scroller = || find_descendant::<gtk4::ScrolledWindow>(&tab_bar()).unwrap();
        let scrollbar = || by_class(&h, "tab-scrollbar").first().cloned();
        assert!(scrollbar().is_none(), "no scrollbar while the tabs fit");
        for _ in 0..5 {
            h.app.new_tab(Some(wid), None).unwrap();
        }
        h.app.open_changes(&repo.join(name), false).unwrap();
        pump(500);
        let tabs = by_class(&h, "tab");
        let (first, last) = (tabs[0].clone(), tabs.last().unwrap().clone());
        assert!(last.has_css_class("file-tab") && last.has_css_class("tab-active"));
        let plus = by_class(&h, "tab-new")[0].clone();
        let in_view = |w: &gtk4::Widget| {
            let ((l, r), (vl, vr)) = (span(&h, w), span(&h, scroller().upcast_ref()));
            l >= vl - 1.0 && r <= vr + 1.0
        };
        let state = || {
            format!(
                "last {:?}, plus {:?}, view {:?}",
                span(&h, &last),
                span(&h, &plus),
                span(&h, scroller().upcast_ref())
            )
        };
        screenshot(&h.app.window, "tabs-crowded");
        assert!(
            span(&h, &last).1 <= span(&h, &plus).0,
            "the + button covers the last tab: {}",
            state()
        );
        assert!(in_view(&last), "the shown tab is in view as a whole: {}", state());
        assert!(!in_view(&first), "the tabs do not fit: {}", state());
        let plus_at = span(&h, &plus);
        assert!(plus_at.1 <= span(&h, &tab_bar()).1, "the + button stays in the bar: {}", state());

        // A plain mouse wheel over the tabs scrolls them; the + stays put.
        let wheel = |button: &str| {
            let (x, y) = window_point(&h, scroller().upcast_ref());
            xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
            pump(60);
            xdo(&["click", "--repeat", "20", "--delay", "10", button]);
            pump(300);
        };
        wheel("4");
        assert!(in_view(&first), "wheel up reaches the first tab");
        assert!(!in_view(&last));
        assert_eq!(span(&h, &plus), plus_at);
        screenshot(&h.app.window, "tabs-crowded-start");
        wheel("5");
        assert!(in_view(&last), "wheel down reaches the end of the last tab: {}", state());

        // The scrollbar scrolls too, and pulling it does not drag a tab.
        let bar = scrollbar().expect("a scrollbar while the tabs do not fit");
        let order = ws_tabs(&h, wid).0;
        // A few pixels high, so aim with the window's shadow counted in.
        let (x, y) = window_point(&h, &bar);
        drag_between(&h, (x, y), (x - bar.width() / 2 + 10, y));
        screenshot(&h.app.window, "tabs-scrollbar");
        assert!(in_view(&first), "the scrollbar scrolls the tabs");
        assert_eq!(ws_tabs(&h, wid).0, order);

        // A narrower bar (window or side panel resized) keeps the shown tab in view.
        wheel("5");
        h.app.window.set_default_size(900, 700);
        assert!(wait_until(&|| in_view(&last) && span(&h, &plus).0 < plus_at.0, 3), "{}", state());
        assert!(span(&h, &last).1 <= span(&h, &plus).0, "{}", state());
    });
}

#[test]
fn a_dragged_tab_lifts_and_esc_puts_it_back() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabdragesc");
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = ws_tabs(&h, wid).0[0];
        let (t1, _) = h.app.new_tab(Some(wid), None).unwrap();
        let (t2, _) = h.app.new_tab(Some(wid), None).unwrap();
        pump(400);
        // Every tab is the same height as the bar, whatever its title.
        let heights: Vec<i32> = [first, t1, t2].iter().map(|t| tab_of(&h, *t).height()).collect();
        assert!(heights.iter().all(|v| *v == heights[0]), "{heights:?}");
        h.app.rename_tab(t1, Some("a much longer tab title than fits in one tab")).unwrap();
        pump(200);
        assert_eq!(
            tab_of(&h, t1).width(),
            tab_of(&h, t2).width(),
            "a long title does not widen its tab"
        );

        let (x, y) = at(&h, &tab_of(&h, first), 0.5);
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(60);
        xdo(&["mousedown", "1"]);
        pump(60);
        // Under the threshold nothing lifts.
        xdo(&["mousemove_relative", "--", "3", "0"]);
        pump(60);
        assert!(!tab_of(&h, first).has_css_class("lifted"));
        for _ in 0..12 {
            xdo(&["mousemove_relative", "--", "25", "0"]);
            pump(25);
        }
        pump(100);
        assert!(tab_of(&h, first).has_css_class("lifted"), "past the threshold the tab lifts");
        xdo(&["key", "Escape"]);
        pump(100);
        xdo(&["mouseup", "1"]);
        pump(400);
        assert_eq!(ws_tabs(&h, wid).0, vec![first, t1, t2], "Esc cancels the move");
        assert!(!tab_of(&h, first).has_css_class("lifted"));
    });
}

#[test]
fn ctrl_tab_cycles_tabs_and_ctrl_shift_t_opens_one() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabkeys");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        pump(300);
        h.app.inner.borrow().panes[&p].term.grab_focus();
        pump(100);
        xdo(&["key", "--window", &h.window, "ctrl+shift+t"]);
        pump(400);
        let (tabs, shown) = ws_tabs(&h, wid);
        assert_eq!(tabs.len(), 2, "Ctrl+Shift+T opens a tab");
        assert_eq!(shown, tabs[1]);
        let q = h.app.focused_pane().unwrap();
        xdo(&["key", "--window", &h.window, "ctrl+Tab"]);
        pump(300);
        assert_eq!(h.app.focused_pane(), Some(p), "Ctrl+Tab wraps to the first tab");
        xdo(&["key", "--window", &h.window, "ctrl+shift+Tab"]);
        pump(300);
        assert_eq!(h.app.focused_pane(), Some(q), "Ctrl+Shift+Tab goes back");
        assert!(h.app.inner.borrow().panes[&q].term.has_focus());
    });
}

#[test]
fn lifecycle_rings_follow_activity_and_grok_uses_its_own_logo() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookEvent, HookInfo};
        use std::os::unix::fs::PermissionsExt;

        let h = Harness::new("agentquiet");
        let pane = h.app.focused_pane().unwrap();
        let terminal = h.app.inner.borrow().panes[&pane].term.clone();
        let output = h.app.inner.borrow().panes[&pane].last_output.clone();
        for agent in ["codex", "claude", "grok"] {
            let fixture = h.root.join(agent);
            std::fs::write(&fixture, "#!/bin/bash\nread -r line\n").unwrap();
            std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
            terminal.feed_child(format!("{}\r", oxishell::agents::shell_quote(fixture.to_str().unwrap())).as_bytes());
            wait_for(3000, || {
                h.app.inner.borrow().panes[&pane]
                    .foreground_job()
                    .and_then(oxishell::meta::agent_at_pid)
                    == Some(agent)
            });
            let send = |event: HookEvent| {
                let tool = matches!(event, HookEvent::ToolStart | HookEvent::ToolResult);
                let info = HookInfo {
                    event: Some(event),
                    // Grok's tool hooks do not say which turn they belong to.
                    turn: (agent != "grok" || !tool).then(|| "turn".into()),
                    step: (event == HookEvent::ToolStart).then(|| "Running cargo test".into()),
                    ..Default::default()
                };
                h.app.agent_event(pane, agent, event.state(), info).unwrap();
            };
            send(HookEvent::Prompt);
            pump(400); // Let VTE finish drawing the fixture command before simulating silence.
            wait_for(2000, || by_class(&h, "agent-ring").len() == 4);
            output.set(Instant::now() - Duration::from_secs(65));
            wait_for(2500, || by_class(&h, "agent-ring").is_empty());
            assert_eq!(h.app.inner.borrow().panes[&pane].agent_id(), Some(agent));
            assert_eq!(h.app.inner.borrow().panes[&pane].agent_summary().as_deref(), Some("Quiet"));
            assert!(by_class(&h, "strip-done").is_empty());
            send(HookEvent::ToolStart);
            wait_for(2000, || by_class(&h, "agent-ring").len() == 4);
            output.set(Instant::now() - Duration::from_secs(90));
            assert_eq!(h.app.inner.borrow().panes[&pane].agent_state(), Some(AgentState::Running));
            if agent == "grok" {
                let name = "oxishell-agent-grok-symbolic";
                let theme = gtk4::IconTheme::for_display(&gtk4::prelude::WidgetExt::display(&h.app.window));
                assert!(theme.has_icon(name));
                assert!(theme
                    .lookup_icon(name, &[], 16, 1, gtk4::TextDirection::Ltr, gtk4::IconLookupFlags::empty())
                    .is_symbolic());
                let mut images = Vec::new();
                all_of_type::<gtk4::Image>(h.app.sidebar_list.upcast_ref(), &mut images);
                assert!(images.iter().any(|image| image.icon_name().as_deref() == Some(name)));
                wait_for(2000, || {
                    by_class(&h, "ws-session-step")
                        .iter()
                        .any(|w| widget_text(w).contains("Running cargo test"))
                });
            }
            output.set(Instant::now() - Duration::from_secs(301));
            h.app.refresh();
            assert!(by_class(&h, "agent-ring").is_empty());
            send(HookEvent::ToolResult);
            wait_for(2000, || by_class(&h, "agent-ring").len() == 4);
            send(HookEvent::Complete);
            wait_for(2000, || {
                by_class(&h, "agent-ring").is_empty() && !by_class(&h, "strip-done").is_empty()
            });
            terminal.feed_child(b"\r");
            wait_for(3000, || h.app.inner.borrow().panes[&pane].agent_id().is_none());
        }
    });
}

#[test]
fn rings_stop_when_the_agent_title_stops_spinning() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookEvent, HookInfo};
        use std::os::unix::fs::PermissionsExt;

        let h = Harness::new("agenttitle");
        let pane = h.app.focused_pane().unwrap();
        let terminal = h.app.inner.borrow().panes[&pane].term.clone();
        for (agent, busy, idle) in [
            ("claude", "◐ Fix tests", "✳ Fix tests"),
            ("codex", "⠙ Fix tests | api", "Fix tests | api"),
            ("grok", "⠧ - Thinking - Fix tests - grok", "Fix tests - grok"),
        ] {
            // Shows each line it reads as the terminal title.
            let fixture = h.root.join(agent);
            std::fs::write(
                &fixture,
                "#!/bin/bash\nwhile read -r line && [[ $line != quit ]]; do printf '\\033]2;%s\\007' \"$line\"; done\n",
            )
            .unwrap();
            std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
            terminal.feed_child(format!("{}\r", oxishell::agents::shell_quote(fixture.to_str().unwrap())).as_bytes());
            wait_for(3000, || {
                h.app.inner.borrow().panes[&pane]
                    .foreground_job()
                    .and_then(oxishell::meta::agent_at_pid)
                    == Some(agent)
            });
            let title = |text: &str| {
                terminal.feed_child(format!("{text}\r").as_bytes());
                wait_for(2000, || terminal.window_title().as_deref() == Some(text));
            };
            let prompt = |turn: &str| {
                let info = HookInfo {
                    event: Some(HookEvent::Prompt),
                    turn: Some(turn.into()),
                    ..Default::default()
                };
                h.app.agent_event(pane, agent, AgentState::Running, info).unwrap();
            };
            let rings = || by_class(&h, "agent-ring").len();
            // No spinner seen yet: the title says nothing about the turn.
            prompt("turn-1");
            wait_for(2000, || rings() == 4);
            pump(3200);
            assert_eq!(rings(), 4, "{agent}: a plain title must not end a turn");
            title(busy);
            pump(3200);
            assert_eq!(rings(), 4, "{agent}: still working");
            // Esc in Claude Code: no hook, only the title changes.
            title(idle);
            wait_for(4000, || rings() == 0);
            assert!(by_class(&h, "strip-done").is_empty(), "{agent}: interrupted is not done");
            assert!(!by_class(&h, "strip-ready").is_empty(), "{agent}");
            assert_eq!(h.app.inner.borrow().panes[&pane].agent_id(), Some(agent));
            assert_eq!(
                h.app.inner.borrow().panes[&pane]
                    .agent_title
                    .as_deref()
                    .map(|t| t.starts_with("Fix tests")),
                Some(true)
            );
            // A reported interrupt, before the agent sets its title again.
            let info = HookInfo {
                event: Some(HookEvent::Interrupt),
                ..Default::default()
            };
            h.app.agent_event(pane, agent, AgentState::Ended, info).unwrap();
            assert_eq!(
                h.app.inner.borrow().panes[&pane].agent_summary().as_deref(),
                Some("Ready"),
                "{agent}"
            );
            // The next prompt spins again, also when its title comes late.
            prompt("turn-2");
            wait_for(1000, || rings() == 4);
            title(busy);
            pump(2500);
            assert_eq!(rings(), 4, "{agent}: the next turn spins");
            terminal.feed_child(b"quit\r");
            wait_for(3000, || h.app.inner.borrow().panes[&pane].agent_id().is_none());
        }
    });
}

#[test]
fn agent_status_strip_tracks_hook_steps_waiting_and_exit() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use serde_json::{json, Value};
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Stdio;

        let h = Harness::new("agentstrip");
        let pane = h.app.focused_pane().unwrap();
        let terminal = h.app.inner.borrow().panes[&pane].term.clone();
        let fixture = h.root.join("claude");
        std::fs::write(&fixture, "#!/bin/bash\nprintf 'fixture-ready\\n'\nread -r line\n").unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let start = format!("{}\r", oxishell::agents::shell_quote(fixture.to_str().unwrap()));
        terminal.feed_child(start.as_bytes());
        wait_for(3000, || {
            h.app.inner.borrow().panes[&pane]
                .foreground_job()
                .and_then(oxishell::meta::agent_at_pid)
                == Some("claude")
        });
        assert!(
            by_class(&h, "agent-strip").is_empty(),
            "a detected process has no strip before a hook runs"
        );

        let mut hooks = json!({});
        oxishell::agents::install_nested(&mut hooks, "claude", env!("CARGO_BIN_EXE_oxi")).unwrap();
        let send = |event: &str, group: usize, fields: Value| {
            let command = hooks["hooks"][event][group]["hooks"][0]["command"].as_str().unwrap();
            let mut payload = json!({"hook_event_name": event, "session_id": "fixture-session", "prompt_id": "turn-1"});
            payload.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            let mut child = Command::new("/bin/sh")
                .args(["-c", command])
                .env("OXISHELL_SOCKET", oxishell::paths::socket_path())
                .env("OXISHELL_PANE_ID", pane.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
            let child = RefCell::new(child);
            wait_for(3000, || child.borrow_mut().try_wait().unwrap().is_some());
            let output = child.into_inner().wait_with_output().unwrap();
            assert!(
                output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
        };
        let visible = |class: &str| by_class(&h, class).into_iter().next();
        let text = |class: &str| {
            visible(class)
                .map(|w| {
                    let w = w
                        .downcast::<gtk4::Stack>()
                        .ok()
                        .and_then(|s| s.visible_child())
                        .unwrap_or_else(|| visible(class).unwrap());
                    widget_text(&w)
                })
                .unwrap_or_default()
        };

        send("SessionStart", 0, json!({"source": "startup", "model": "claude-opus-5-5"}));
        wait_for(2000, || text("agent-strip-step") == "Ready");
        let strip = visible("agent-strip").unwrap();
        assert!(strip.has_css_class("strip-ready"));
        assert_eq!(strip.height(), 24);
        assert_eq!(text("agent-strip-model"), "opus");
        assert!(visible("agent-strip-timer").is_none() && visible("ws-session-step").is_none());
        let rows = terminal.row_count();

        send("UserPromptSubmit", 0, json!({"prompt": "Fix tests"}));
        assert_eq!(text("agent-strip-step"), "Working");
        let bash = json!({"tool_name": "Bash", "tool_use_id": "bash-1", "tool_input": {
            "command": "cargo test --private-token fixture-secret", "description": "fixture-secret"
        }});
        send("PreToolUse", 1, bash.clone());
        wait_for(2000, || text("ws-session-step") == "Running cargo test");
        assert_eq!(text("agent-strip-step"), "Running cargo test");
        assert!(strip.has_css_class("strip-running"));
        assert_eq!(by_class(&h, "agent-ring").len(), 4, "strip, tab, workspace and sidebar session");
        assert!(h.app.inner.borrow().notes.all().is_empty());
        let first_time = text("agent-strip-timer");
        wait_for(2500, || text("agent-strip-timer") != first_time);
        let mut parallel = bash.clone();
        parallel["tool_use_id"] = json!("bash-2");
        send("PreToolUse", 1, parallel.clone());
        send("PostToolUse", 0, parallel);
        send("PostToolUse", 0, json!({"prompt_id": "stale", "tool_use_id": "bash-1"}));
        let last_output = h.app.inner.borrow().panes[&pane].last_output.clone();
        last_output.set(Instant::now() - Duration::from_secs(60));
        pump(1200);
        assert!(strip.has_css_class("strip-running"), "the first tool is still in flight");
        assert_eq!(text("ws-session-step"), "Running cargo test");
        assert!(visible("agent-strip-timer").is_some());
        screenshot(&h.app.window, "agent-status-strip");

        // The catch-all hook also matches questions, but only the original
        // question group can move the pane to Waiting.
        send("PreToolUse", 1, json!({"tool_name": "AskUserQuestion"}));
        assert_eq!(
            h.app.inner.borrow().panes[&pane].agent.as_ref().map(|(_, state, _)| *state),
            Some(oxishell::agents::AgentState::Running)
        );
        send(
            "Notification",
            0,
            json!({"notification_type": "permission_prompt", "message": "Allow the tool?"}),
        );
        wait_for(2000, || text("ws-session-step") == "Waiting: Running cargo test");
        assert_eq!(text("agent-strip-step"), "Needs approval · Running cargo test");
        assert!(strip.has_css_class("strip-waiting"));
        let frozen = text("agent-strip-timer");
        send(
            "PreToolUse",
            1,
            json!({"tool_name": "Edit", "tool_input": {"file_path": "/tmp/ignored.rs"}}),
        );
        pump(1200);
        assert_eq!(text("agent-strip-timer"), frozen);
        assert_eq!(text("agent-strip-step"), "Needs approval · Running cargo test");
        assert_eq!(terminal.row_count(), rows, "wait and resume keep the same terminal size");

        send("PostToolUse", 0, bash);
        assert_eq!(text("agent-strip-step"), "Running cargo test");
        last_output.set(Instant::now() - Duration::from_secs(60));
        assert!(
            h.app.inner.borrow().panes[&pane].agent_stalled(),
            "silence fallback resumes after the last tool finishes"
        );
        last_output.set(Instant::now());
        send("Stop", 0, json!({"last_assistant_message": "Tests passed"}));
        wait_for(2000, || text("ws-session-step").starts_with("Done in "));
        assert_eq!(text("agent-strip-step"), "Done · Fix tests");
        assert!(strip.has_css_class("strip-done"));
        let tooltip = strip.tooltip_text().unwrap();
        assert!(tooltip.contains("Claude") && tooltip.contains("Fix tests") && tooltip.contains("Running cargo test"));
        assert_eq!(terminal.row_count(), rows, "completion keeps the same terminal size");
        for note in h.app.inner.borrow().notes.all() {
            assert!(!note.body.contains("cargo test") && !note.body.contains("fixture-secret"));
        }
        h.app.inner.borrow_mut().config.session.restore = true;
        h.app.save_session(false);
        let saved = std::fs::read_to_string(h.root.join("state/oxishell/session.json")).unwrap();
        assert!(!saved.contains("cargo test") && !saved.contains("fixture-secret"));

        let settings = |strip: bool, sidebar: bool| {
            h.app.run_action("settings");
            let view = named_widget(&h.app.window, "settings-view");
            let search = named_widget(&view, "settings-search").downcast::<gtk4::SearchEntry>().unwrap();
            search.set_text("live step in sidebar");
            let step: adw::SwitchRow = settings_row(&view, "Live step in sidebar");
            wait_for(3000, || step.is_mapped());
            step.set_active(sidebar);
            search.set_text("status strip on agent panes");
            let status: adw::SwitchRow = settings_row(&view, "Status strip on agent panes");
            wait_for(3000, || status.is_mapped());
            status.set_active(strip);
            named_widget(&view, "settings-back")
                .downcast::<gtk4::Button>()
                .unwrap()
                .emit_clicked();
            wait_for(2000, || view.parent().is_none() && terminal.is_mapped());
        };
        settings(true, false);
        assert!(visible("agent-strip").is_some() && visible("ws-session-step").is_none());
        settings(false, true);
        assert!(visible("agent-strip").is_none() && visible("ws-session-step").is_some());
        settings(true, true);

        send("UserPromptSubmit", 0, json!({"prompt_id": "turn-2", "prompt": "Next task"}));
        send(
            "PreToolUse",
            1,
            json!({"tool_name": "Edit", "tool_input": {"file_path": "/tmp/stale.rs"}}),
        );
        assert_eq!(text("agent-strip-step"), "Working");
        wait_for(2000, || visible("ws-session-step").is_none());
        send("StopFailure", 0, json!({"prompt_id": "turn-2"}));
        assert_eq!(
            text("agent-strip-step"),
            "Ready",
            "interrupt keeps the strip while the agent is open"
        );
        assert_eq!(terminal.row_count(), rows);
        terminal.feed_child(b"exit fixture\r");
        wait_for(3000, || visible("agent-strip").is_none() && visible("ws-session-step").is_none());
    });
}

#[test]
fn agent_tab_shows_its_task_and_an_animated_state_glyph() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookInfo};
        let h = Harness::new("wstabtitle");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        let t = ws_tabs(&h, wid).1;
        pump(300);
        assert_eq!(tab_glyph(&h, t), "", "a plain shell tab has no glyph");
        let info = HookInfo {
            prompt: Some("Fix A".into()),
            ..Default::default()
        };
        h.app.agent_event(p, "claude", AgentState::Running, info).unwrap();
        pump(200);
        assert_eq!(tab_name(&h, t), "Claude: Fix A");
        let rings = by_class(&h, "agent-ring");
        assert_eq!(rings.len(), 3, "workspace, session and tab rings");
        assert_eq!(tab_glyph(&h, t), "", "the running glyph is a widget");
        let glyph = rings[0].parent().unwrap();
        let pixels = || {
            let paintable = gtk4::WidgetPaintable::new(Some(&glyph));
            let snapshot = gtk4::Snapshot::new();
            paintable.snapshot(&snapshot, glyph.width() as f64, glyph.height() as f64);
            let renderer = glyph.native().and_then(|n| n.renderer()).unwrap();
            renderer.render_texture(snapshot.to_node().unwrap(), None).save_to_png_bytes()
        };
        let foreground = pixels();
        wait_for(2000, || pixels() != foreground);

        let other = gtk4::Window::builder()
            .title("Another window")
            .default_width(160)
            .default_height(100)
            .build();
        other.present();
        let surface = other.surface().unwrap();
        assert!(surface.type_().is_a(glib::Type::from_name("GdkX11Surface").unwrap()));
        // SAFETY: this is the live X11 surface of the other window.
        let other_id = unsafe { gdk_x11_surface_get_xid(surface.as_ptr()) }.to_string();
        xdo(&["windowfocus", "--sync", &other_id]);
        wait_for(2_000, || other.is_active() && !h.app.window.is_active());
        assert!(h.app.window.is_mapped() && !h.app.is_hidden());

        // Visible but unfocused (another window, or another monitor, has focus):
        // the agent is still working, so the ring keeps turning.
        let background = pixels();
        wait_for(2000, || pixels() != background);
        assert!(other.is_active() && !h.app.window.is_active());

        // Out of sight (minimized or suspended by the compositor) it stops.
        h.app.set_hidden(true);
        pump(250);
        let hidden = pixels();
        pump(320);
        assert_eq!(pixels(), hidden, "the ring is stationary while the window is hidden");
        h.app.set_hidden(false);
        let shown = pixels();
        wait_for(2000, || pixels() != shown);
        other.close();
        xdo(&["windowfocus", "--sync", &h.window]);
        let settings = gtk4::Settings::default().unwrap();
        let was_animated = settings.is_gtk_enable_animations();
        settings.set_gtk_enable_animations(false);
        pump(250);
        let reduced = pixels();
        pump(320);
        assert_eq!(pixels(), reduced, "the ring follows GTK's reduced-motion setting");
        settings.set_gtk_enable_animations(was_animated);

        h.app.inner.borrow().panes[&p]
            .term
            .feed_child(b"sh -c \"printf '\\033]0;\\342\\234\\263 Title T\\007'; sleep 3\"\r");
        wait_for(5_000, || tab_name(&h, t) == "Claude: Title T");
        h.app.agent_event(p, "claude", AgentState::Waiting, HookInfo::default()).unwrap();
        pump(200);
        assert_eq!(tab_name(&h, t), "Claude: Title T", "needing input does not rename the tab");
        assert_eq!(tab_glyph(&h, t), "?", "needs input is a steady ? on the tab");
        pump(700);
        assert_eq!(tab_glyph(&h, t), "?", "and it does not blink");
        let tip = tab_of(&h, t).tooltip_text().unwrap_or_default();
        assert!(tip.contains("Needs input"), "the state is in the tooltip: {tip}");
        h.app.agent_event(p, "claude", AgentState::Idle, HookInfo::default()).unwrap();
        pump(200);
        assert_eq!(tab_name(&h, t), "Claude: Title T", "finishing does not rename the tab");
        assert_eq!(tab_glyph(&h, t), "✓");
    });
}

#[test]
fn rebuilding_frees_the_old_tab_bar() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstableak");
        let wid = h.app.inner.borrow().state.active.unwrap();
        let t = ws_tabs(&h, wid).1;
        pump(300);
        let (tab, area) = {
            let tab = tab_of(&h, t);
            let fill = by_class(&h, "tab-fill")[0].clone();
            (tab.downgrade(), fill.parent().unwrap().downgrade())
        };
        h.app.rebuild_workspace(wid);
        pump(300);
        assert!(tab.upgrade().is_none(), "the old tab widget is freed");
        assert!(area.upgrade().is_none(), "the old bar (drop target area) is freed");
    });
}

#[test]
fn double_clicking_a_tab_renames_it() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        use oxishell::agents::{AgentState, HookInfo};
        let h = Harness::new("wstabrename");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        h.app.new_tab(Some(wid), None).unwrap();
        let t = ws_tabs(&h, wid).0[0];
        h.app.focus_pane(p);
        let info = HookInfo {
            prompt: Some("Fix A".into()),
            ..Default::default()
        };
        h.app.agent_event(p, "claude", AgentState::Running, info).unwrap();
        pump(300);
        let settings = gtk4::Settings::default().unwrap();
        let saved = settings.gtk_double_click_time();
        settings.set_gtk_double_click_time(1500);
        h.point(&tab_of(&h, t));
        xdo(&["click", "--repeat", "2", "--delay", "60", "1"]);
        pump(300);
        settings.set_gtk_double_click_time(saved);
        let dialog = h.app.window.visible_dialog().expect("double click opens rename");
        let entry = find_descendant::<gtk4::Entry>(dialog.upcast_ref()).expect("name entry");
        entry.set_text("api server");
        dialog.emit_by_name::<()>("response", &[&"ok"]);
        close_dialog(&h, &dialog);
        pump(200);
        assert_eq!(tab_name(&h, t), "api server");
        let tip = tab_of(&h, t).tooltip_text().unwrap_or_default();
        assert!(tip.contains("Fix A"), "the agent's summary moves to the tooltip: {tip}");
        let sidebar: gtk4::Widget = h.app.sidebar_list.clone().upcast();
        let mut lines = Vec::new();
        all_by_class(&sidebar, "ws-session", &mut lines);
        let first = widget_text(&lines[0]);
        assert!(
            lines[0].tooltip_text().unwrap_or_default().contains("Claude") && first.contains("api server"),
            "{first}"
        );
        assert_eq!(h.app.focused_pane(), Some(p), "renaming keeps the tab shown");

        // Clearing the name brings the automatic label back.
        h.app.rename_tab(t, None).unwrap();
        pump(200);
        assert_eq!(tab_name(&h, t), "Claude: Fix A");
    });
}

/// Drain ready events, failing if they continuously reschedule themselves.
#[track_caller]
fn pump_bounded(ms: u64) {
    let context = glib::MainContext::default();
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        // Tab creation runs a 180 ms enter animation plus initial layout and
        // shell startup; allow up to 1 s for a single burst to drain under
        // software rendering while still catching an infinite main-loop spin.
        let deadline = Instant::now() + Duration::from_millis(1000);
        while context.pending() {
            assert!(Instant::now() < deadline, "the main loop did not drain within 1000 ms");
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn switching_back_before_a_new_tab_is_shown_settles() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wstabsettle");
        let p = h.app.focused_pane().unwrap();
        let wid = h.app.inner.borrow().state.active.unwrap();
        let first = ws_tabs(&h, wid).1;
        // New tab, then straight back to the first one before the new tab's
        // terminal was ever shown (as `oxi tab new; oxi tab select` can do).
        h.app.new_tab(Some(wid), None).unwrap();
        h.app.focus_pane(p);
        pump_bounded(1500);
        assert_eq!(ws_tabs(&h, wid).1, first, "the first tab stays shown");
        assert_eq!(h.app.focused_pane(), Some(p));
        pump_bounded(500);
        assert_eq!(ws_tabs(&h, wid).1, first, "later events do not switch tabs");
        assert_eq!(h.app.focused_pane(), Some(p), "later events do not change focus");
    });
}

#[test]
fn workspace_rows_show_the_branch_and_folder_but_no_ports() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("wsrowclean");
        let repo = h.root.join("home/shop");
        std::fs::create_dir_all(repo.join("api")).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q", "-b", "feature/auth"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        let (storefront, root_pane) = h.app.new_workspace(Some("storefront"), Some(repo.clone())).unwrap();
        let (_, p) = h.app.new_workspace(Some("payments"), Some(repo.join("api"))).unwrap();
        let card = |name: &str| {
            let mut i = 0;
            while let Some(row) = h.app.sidebar_list.row_at_index(i) {
                let row: gtk4::Widget = row.upcast();
                if widget_text(&row).contains(name) {
                    return row;
                }
                i += 1;
            }
            panic!("no card {name}")
        };
        assert!(wait_until(
            &|| {
                let i = h.app.inner.borrow();
                [root_pane, p].iter().all(|x| i.panes[x].cwd.is_some())
            },
            8
        ));
        // A listening port is never shown on the card.
        h.app.inner.borrow_mut().panes.get_mut(&p).unwrap().ports = vec![8020];
        h.app.refresh();
        // Under its project the card names the folder relative to it, and
        // nothing more at the project's root (the header names that).
        assert!(
            wait_until(&|| widget_text(&card("payments")).contains("feature/auth · api"), 8),
            "branch and folder: {}",
            widget_text(&card("payments"))
        );
        let sub = widget_text(&card("payments"));
        assert!(sub.contains("feature/auth · api"), "branch and folder: {sub}");
        assert!(!sub.contains("8020") && !sub.contains("ports"), "no ports: {sub}");
        // Inactive workspaces are polled every 15 s; the active one every 3 s.
        h.app.select_workspace(storefront);
        assert!(
            wait_until(&|| widget_text(&card("storefront")).contains("feature/auth"), 8),
            "{}",
            widget_text(&card("storefront"))
        );
        assert!(!widget_text(&card("storefront")).contains(" · "), "no folder at the project root");
        // The cards hang under the group's header; the last one ends the guide.
        let (first, last) = (card("storefront"), card("payments"));
        assert!(first.has_css_class("ws-in-group") && !first.has_css_class("ws-last-in-group"));
        assert!(last.has_css_class("ws-last-in-group"));
    });
}

#[test]
fn explorer_find_searches_names_and_contents_and_opens_a_hit_at_its_line() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("project-find");
        let repo = h.root.join("home/finder");
        let src = repo.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(repo.join("target")).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {\n    start();\n    needle_here();\n}\n").unwrap();
        std::fs::write(src.join("lib.rs"), "pub fn start() {}\n").unwrap();
        std::fs::write(repo.join("target/built.rs"), "needle_here\n").unwrap();

        let (_, _) = h.app.new_workspace(Some("finder"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("explore-project");
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        assert!(wait_until(&|| tree.is_mapped() && label_texts(&tree).iter().any(|l| l == "src"), 6));
        let find = named_widget(&page, "project-find").downcast::<gtk4::SearchEntry>().unwrap();
        let results = named_widget(&page, "project-results");
        // Result labels mark the match; compare their plain text.
        let shown = || {
            if !results.is_mapped() {
                return Vec::new();
            }
            widgets(&results)
                .into_iter()
                .filter(|w| w.is_mapped() && !w.has_css_class("git-mark"))
                .filter_map(|w| w.downcast::<gtk4::Label>().ok().map(|l| l.label().to_string()))
                .map(|t| gtk4::pango::parse_markup(&t, '\0').map_or(t.clone(), |(_, plain, _)| plain.to_string()))
                .collect::<Vec<_>>()
        };

        // Names: the tree with only the files whose name matches, in their folder.
        find.set_text("main");
        assert!(wait_until(&|| shown() == ["src", "main.rs"], 6), "{:?}", shown());
        pump(300);
        screenshot(&h.app.window, "explorer-find-name");
        find.set_text("zzz");
        assert!(wait_until(&|| shown() == ["No files named “zzz”"], 6), "{:?}", shown());

        // Contents: lines that match, ignored folders left out.
        named_widget(&page, "project-find-contents")
            .downcast::<gtk4::ToggleButton>()
            .unwrap()
            .set_active(true);
        find.set_text("needle_here");
        assert!(
            wait_until(&|| shown().iter().any(|l| l.contains("needle_here();")), 6),
            "{:?}",
            shown()
        );
        // Grouped by file; target/ is ignored.
        assert_eq!(shown(), ["1 match in 1 file", "main.rs", "src", "1", "3", "needle_here();"]);
        pump(300);
        screenshot(&h.app.window, "explorer-find-lines");

        // Enter opens the first hit as a preview at its line.
        find.emit_by_name::<()>("activate", &[]);
        assert!(wait_until(&|| shown_editor(&page).is_some(), 4));
        assert_eq!(file_tabs(&page), [("main.rs".to_string(), true)]);
        let buffer = shown_editor(&page).unwrap().buffer();
        let line = || buffer.iter_at_mark(&buffer.get_insert()).line();
        assert!(wait_until(&|| line() == 2, 4), "on the matching line, not {}", line());
        let position = named_widget(&h.app.window, "status-position").downcast::<gtk4::Label>().unwrap();
        assert!(
            wait_until(&|| position.is_visible() && position.label().starts_with("Ln 3, Col 1"), 3),
            "{}",
            position.label()
        );

        // Clearing the search brings the tree back; Collapse All closes it.
        find.set_text("");
        assert!(wait_until(&|| tree.is_mapped(), 3));
        let model = tree.model().and_downcast::<gtk4::SingleSelection>().unwrap();
        let rows = model.model().and_downcast::<gtk4::TreeListModel>().unwrap();
        let top = rows.n_items();
        let folder = (0..top).find(|&i| rows.row(i).unwrap().is_expandable()).expect("a folder");
        rows.row(folder).unwrap().set_expanded(true);
        assert!(wait_until(&|| rows.n_items() > top, 3));
        named_widget(&page, "project-collapse")
            .downcast::<gtk4::Button>()
            .unwrap()
            .emit_clicked();
        assert!(wait_until(&|| rows.n_items() == top, 3), "{} rows, {top} before", rows.n_items());
    });
}

#[test]
fn sidebar_search_and_filter_narrow_the_workspace_list() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("ws-search");
        let (_, agent_pane) = h.app.new_workspace(Some("billing-api"), None).unwrap();
        h.app.new_workspace(Some("docs"), None).unwrap();
        {
            let mut i = h.app.inner.borrow_mut();
            i.panes.get_mut(&agent_pane).unwrap().fg_agent = Some("claude");
        }
        h.app.refresh();
        pump(300);
        let list = h.app.sidebar_list.clone();
        let visible = || {
            let mut names = Vec::new();
            let mut i = 0;
            while let Some(row) = list.row_at_index(i) {
                if row.is_visible() {
                    names.push(widget_text(row.upcast_ref()));
                }
                i += 1;
            }
            names
        };
        let shows = |name: &str| visible().iter().any(|t| t.contains(name));
        assert!(shows("billing-api") && shows("docs") && shows("Workspace 1"));

        let search = named_widget(&h.app.window, "ws-search").downcast::<gtk4::SearchEntry>().unwrap();
        search.set_text("bill");
        assert!(
            wait_until(&|| shows("billing-api") && !shows("docs") && !shows("Workspace 1"), 3),
            "{:?}",
            visible()
        );
        search.set_text("");
        assert!(wait_until(&|| shows("docs") && shows("Workspace 1"), 3));

        // Filter: only the workspaces running an agent.
        let filter = named_widget(&h.app.window, "ws-filter").downcast::<gtk4::MenuButton>().unwrap();
        let popover = filter.popover().unwrap();
        let option = |label: &str| {
            widgets(&popover)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::CheckButton>().ok())
                .find(|c| c.label().as_deref() == Some(label))
                .unwrap()
        };
        option("With agents").set_active(true);
        assert!(wait_until(&|| shows("billing-api") && !shows("docs"), 3), "{:?}", visible());
        option("All workspaces").set_active(true);
        assert!(wait_until(&|| shows("docs") && shows("billing-api"), 3));
    });
}

#[test]
fn the_command_palette_is_available_from_the_shortcut_without_a_tab_bar_button() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("tab-command");
        pump(300);
        let bar = by_class(&h, "tab-bar").into_iter().find(|w| w.is_mapped()).unwrap();
        assert!(!widgets(&bar).into_iter().any(|widget| {
            widget
                .downcast::<gtk4::Button>()
                .is_ok_and(|button| button.action_name().as_deref() == Some("app.command-palette"))
        }));
        xdo(&["key", "ctrl+shift+p"]);
        let palette = || {
            gtk4::Window::list_toplevels()
                .into_iter()
                .flat_map(|w| widgets(&w))
                .any(|w| w.has_css_class("palette-list") && w.is_mapped())
        };
        assert!(wait_until(&palette, 3), "the palette opens");
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !palette(), 3));
        // Leave the pointer outside where the next test's window opens: one
        // that maps under a resting pointer misses its first click.
        pump(300);
        xdo(&["mousemove", "4000", "4000"]);
        pump(200);
    });
}

/// A git repository in the harness home: `files` committed, then `changed`
/// written on top. Returns its path.
fn test_repo(h: &Harness, name: &str, files: &[(&str, &str)], changed: &[(&str, &str)]) -> std::path::PathBuf {
    let repo = h.root.join("home").join(name);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q", "-b", "main"]);
    for (f, text) in files {
        std::fs::write(repo.join(f), text).unwrap();
    }
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);
    for (f, text) in changed {
        std::fs::write(repo.join(f), text).unwrap();
    }
    repo
}

fn git_out(repo: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(repo).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn diff_tab_aligns_steps_shows_whole_files_and_inlines() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("diff-view");
        let long: String = (0..60).map(|i| format!("line {i}\n")).collect();
        let long_changed = long.replace("line 29\n", "line twenty-nine\n");
        let repo = test_repo(
            &h,
            "diffproj",
            &[
                ("small.txt", "a\nb\nc\nd\ne\n"),
                ("long.txt", &long),
                ("blank.txt", "one\n\ntwo\n\nthree\n"),
                ("b.bin", "a\0b"),
            ],
            &[
                ("blank.txt", "one\nA\n\ntwo\nB\nC\nD\n\nthree\nE\nF\n"),
                ("small.txt", "a\nB\nc\nx\ny\nd\ne\n"),
                ("long.txt", &long_changed),
                ("b.bin", "a\0c"),
            ],
        );
        h.app.new_workspace(Some("diffproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();

        h.app.open_changes(&repo.join("small.txt"), false).unwrap();
        let doc = shown_doc(&page);
        let left = named_widget(&doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        let position = named_widget(&doc, "diff-position").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| position.label() == "2 changes", 3), "{}", position.label());
        pump(200);
        // Unchanged lines sit level: "d" is line 3 on the left, 5 on the right.
        // (A line's top includes the filler above it, so compare bottoms.)
        let y = |v: &gtk4::TextView, line: i32| {
            let (top, height) = v.line_yrange(&v.buffer().iter_at_line(line).unwrap());
            top + height
        };
        assert_eq!(y(&left, 3), y(&right, 5), "hatched fillers align the two sides");
        assert_eq!(y(&left, 4), y(&right, 6));
        h.app.run_action("next-change");
        h.app.run_action("next-change");
        assert_eq!(position.label(), "2 of 2");
        h.app.run_action("next-change");
        assert_eq!(position.label(), "1 of 2", "wraps around");
        screenshot(&h.app.window, "diff-split");

        // Inline layout and back.
        click_widget(&h, &named_widget(&doc, "diff-layout-inline"));
        let inline = named_widget(&doc, "diff-inline").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| inline.is_mapped() && !right.is_mapped(), 3));
        let text = preview_text(&inline);
        assert!(text.starts_with("a\nb\nB\nc\nx\ny\nd\n"), "{text:?}");
        let numbers = widgets(&inline)
            .iter()
            .filter(|w| w.is::<sourceview5::GutterRendererText>() && w.is_mapped())
            .count();
        assert_eq!(numbers, 2, "a line number column per side");
        screenshot(&h.app.window, "diff-inline");
        click_widget(&h, &named_widget(&doc, "diff-layout-split"));
        assert!(wait_until(&|| right.is_mapped(), 3));

        // Every line of a long file is there, however far from the change.
        h.app.open_changes(&repo.join("long.txt"), false).unwrap();
        pump(500); // let the tab crossfade finish, so only the new tab is mapped
        let doc = shown_doc(&page);
        // The test window is narrow, so "auto" starts inline: pick side by side.
        let split = named_widget(&doc, "diff-layout-split");
        assert!(wait_until(&|| split.is_mapped() && split.width() > 0, 3));
        let inline = named_widget(&doc, "diff-inline").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| inline.buffer().line_count() == 61, 3), "59 same, 1 removed, 1 added");
        click_widget(&h, &split);
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| right.is_mapped(), 3));
        pump(300);
        for line in 0..60 {
            let (_, height) = right.line_yrange(&right.buffer().iter_at_line(line).unwrap());
            assert!(height > 0, "line {line} is hidden");
        }
        assert!(!widgets(&doc).iter().any(|w| w
            .downcast_ref::<gtk4::Button>()
            .and_then(|b| b.label())
            .is_some_and(|l| l.contains("hidden") || l.contains("Show all"))));

        // Additions before blank lines and at the end of the file: every
        // unchanged line stays level, blank ones too, and both sides end level.
        h.app.open_changes(&repo.join("blank.txt"), false).unwrap();
        pump(500);
        let doc = shown_doc(&page);
        click_widget(&h, &named_widget(&doc, "diff-layout-split"));
        let left = named_widget(&doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        let position = named_widget(&doc, "diff-position").downcast::<gtk4::Label>().unwrap();
        assert!(
            wait_until(&|| right.is_mapped() && position.label() == "3 changes", 3),
            "{}",
            position.label()
        );
        pump(300);
        screenshot(&h.app.window, "diff-blank");
        // (left line, right line): "one", "", "two", "", "three", "" after the last newline.
        let pairs = [(0, 0), (1, 2), (2, 3), (3, 7), (4, 8), (5, 11)];
        let text_y = |v: &gtk4::TextView, line: i32| v.iter_location(&v.buffer().iter_at_line(line).unwrap()).y();
        let off: Vec<_> = pairs
            .iter()
            .map(|(l, r)| (*l, text_y(&left, *l) - text_y(&right, *r)))
            .filter(|(_, d)| *d != 0)
            .collect();
        assert!(off.is_empty(), "(left line, pixels too low): {off:?}");

        // A binary file says so instead of showing bytes.
        h.app.open_changes(&repo.join("b.bin"), false).unwrap();
        pump(500); // let the tab crossfade finish, so only the new tab is mapped
        let doc = shown_doc(&page);
        assert!(
            wait_until(&|| label_texts(&doc).iter().any(|l| l.contains("binary")), 3),
            "{:?}",
            label_texts(&doc)
        );
    });
}

#[test]
fn diff_tab_edits_save_and_stage_a_block() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("diff-edit");
        let repo = test_repo(&h, "editproj", &[("a.rs", "1\n2\n3\n4\n")], &[("a.rs", "1\nTWO\n3\nFOUR\n")]);
        h.app.new_workspace(Some("editproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.open_changes(&repo.join("a.rs"), false).unwrap();
        assert!(
            wait_until(&|| file_tabs(&page) == [("a.rs (Working Tree)".to_string(), true)], 3),
            "{:?}",
            file_tabs(&page)
        );
        let doc = shown_doc(&page);
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        let position = named_widget(&doc, "diff-position").downcast::<gtk4::Label>().unwrap();
        assert!(wait_until(&|| right.is_editable() && position.label() == "2 changes", 3));

        // Typing in the right side re-diffs and saves like any editor.
        let buffer = right.buffer();
        let mut end = buffer.iter_at_line(0).unwrap();
        end.forward_to_line_end();
        buffer.insert(&mut end, "!");
        pump(400);
        assert_eq!(position.label(), "2 changes", "the edit joins the change below it");
        right.grab_focus();
        pump(50);
        xdo(&["key", "ctrl+s"]);
        assert!(wait_until(
            &|| std::fs::read_to_string(repo.join("a.rs")).unwrap() == "1!\nTWO\n3\nFOUR\n",
            3
        ));

        // Hover the first change and stage just that block.
        h.point(&right);
        pump(100);
        let stage = || {
            widgets(&doc)
                .into_iter()
                .find(|w| w.widget_name() == "diff-stage-block" && w.is_mapped())
        };
        assert!(wait_until(&|| stage().is_some(), 3), "hovering a change shows its block buttons");
        click_widget(&h, &stage().unwrap());
        assert!(
            wait_until(&|| git_out(&repo, &["show", ":a.rs"]) == "1!\nTWO\n3\n4\n", 3),
            "{:?}",
            git_out(&repo, &["show", ":a.rs"])
        );
        assert!(
            wait_until(&|| position.label() == "1 change", 3),
            "the diff now starts from the new index: {}",
            position.label()
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("a.rs")).unwrap(),
            "1!\nTWO\n3\nFOUR\n",
            "working tree untouched"
        );

        // The staged side is read-only.
        h.app.open_changes(&repo.join("a.rs"), true).unwrap();
        assert!(
            wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "a.rs (Index)"), 3),
            "{:?}",
            file_tabs(&page)
        );
        pump(500);
        let doc = shown_doc(&page);
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        let left = named_widget(&doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| preview_text(&right) == "1!\nTWO\n3\n4\n", 3));
        assert_eq!(preview_text(&left), "1\n2\n3\n4\n");
        assert!(!right.is_editable() && !left.is_editable());
    });
}

/// Rows (`scm-row-…`) shown under the Source Control group `group`.
fn scm_rows(page: &gtk4::Widget, group: &str) -> Vec<String> {
    widgets(page)
        .into_iter()
        .find(|w| w.widget_name() == group && w.is_mapped())
        .map(|g| {
            widgets(&g)
                .into_iter()
                .filter(|w| w.widget_name().starts_with("scm-row-") && w.is_mapped())
                .map(|w| w.widget_name().trim_start_matches("scm-row-").to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The hover button `name` of row `rel` in group `group`.
fn scm_row_button(page: &gtk4::Widget, group: &str, rel: &str, name: &str) -> Option<gtk4::Widget> {
    let g = widgets(page).into_iter().find(|w| w.widget_name() == group && w.is_mapped())?;
    let row = widgets(&g)
        .into_iter()
        .find(|w| w.widget_name() == format!("scm-row-{rel}").as_str())?;
    widgets(&row).into_iter().find(|w| w.widget_name() == name)
}

#[test]
fn explorer_file_menu_stays_open_until_selection() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("explorer-menu");
        let dir = h.root.join("home/menuproj");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        h.app.new_workspace(Some("menuproj"), Some(dir.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("explore-project");
        let list = named_widget(&page, "project-tree");
        let label = || {
            widgets(&list)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .find(|l| l.text() == "a.txt" && l.is_mapped())
        };
        assert!(wait_until(&|| label().is_some(), 5), "the explorer lists the file");
        pump(400); // Let the panel slide into place before aiming the pointer.
        let (x, y) = window_point(&h, label().unwrap().upcast_ref());
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(80);
        xdo(&["click", "3"]);
        let copy = || button_with(&list, "flat", "Copy Path").filter(|b| b.is_mapped());
        assert!(wait_until(&|| copy().is_some(), 2), "file menu did not open");
        // The menu's cleanup must wait for it to close, however long that takes.
        pump(1300);
        copy().expect("file menu closed before selection").emit_clicked();
        assert!(
            wait_until(&|| button_with(&list, "flat", "Copy Path").is_none(), 2),
            "the closed menu is removed"
        );
    });
}

#[test]
fn source_control_file_menu_stays_open_until_selection() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scm-menu");
        let repo = test_repo(&h, "scmproj", &[("a.txt", "before\n")], &[("a.txt", "after\n")]);
        h.app.new_workspace(Some("scmproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("source-control");
        assert!(wait_until(&|| scm_rows(&page, "scm-group-changes") == ["a.txt"], 5));
        pump(400); // Let the panel slide into place before aiming the pointer.
        let row = named_widget(&page, "scm-row-a.txt");
        let (x, y) = window_point(&h, &row);
        xdo(&["mousemove", "--window", &h.window, &x.to_string(), &y.to_string()]);
        pump(80);
        xdo(&["click", "3"]);
        let stage = || button_with(&row, "flat", "Stage Changes").filter(|b| b.is_mapped());
        assert!(wait_until(&|| stage().is_some(), 2), "file menu did not open");
        // The menu's cleanup must wait for it to close, however long that takes.
        pump(1300);
        click_widget(&h, &stage().expect("file menu closed before selection"));
        assert!(wait_until(
            &|| git_out(&repo, &["diff", "--cached", "--name-only"]).trim() == "a.txt",
            3
        ));
        assert!(stage().is_none());
    });
}

#[test]
fn source_control_lists_groups_stages_and_opens_diffs() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scm-panel");
        let repo = test_repo(
            &h,
            "scmproj",
            &[("config.rs", "c\n"), ("gitfiles.rs", "g\n"), ("old.rs", "o\n")],
            &[("config.rs", "c2\n"), ("gitfiles.rs", "g2\n"), ("new.rs", "n\n")],
        );
        std::fs::remove_file(repo.join("old.rs")).unwrap();
        assert!(Command::new("git")
            .args(["add", "config.rs"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        h.app.inner.borrow_mut().config.git.confirm_discard = false;

        h.app.new_workspace(Some("scmproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("source-control");
        let badge = || {
            widgets(&page)
                .into_iter()
                .find(|w| w.widget_name() == "scm-badge")
                .and_then(|w| w.downcast::<gtk4::Label>().ok())
                .filter(|l| l.is_mapped())
                .map(|l| l.label().to_string())
        };
        assert!(wait_until(&|| badge().as_deref() == Some("4"), 5), "{:?}", badge());
        assert_eq!(scm_rows(&page, "scm-group-staged"), ["config.rs"]);
        let mut changes = scm_rows(&page, "scm-group-changes");
        changes.sort();
        assert_eq!(changes, ["gitfiles.rs", "new.rs", "old.rs"]);
        let old = named_widget(&page, "scm-row-old.rs");
        assert!(
            widgets(&old).iter().any(|w| w.has_css_class("scm-deleted")),
            "a deleted file is struck through"
        );
        screenshot(&h.app.window, "scm-panel");

        // Stage one file from its row.
        click_widget(&h, &scm_row_button(&page, "scm-group-changes", "gitfiles.rs", "scm-stage").unwrap());
        assert!(wait_until(
            &|| git_out(&repo, &["diff", "--cached", "--name-only"]).contains("gitfiles.rs"),
            3
        ));
        assert!(
            wait_until(&|| scm_rows(&page, "scm-group-staged").len() == 2, 3),
            "{:?}",
            scm_rows(&page, "scm-group-staged")
        );

        // A single click opens the file's changes in a preview tab.
        let row = named_widget(&page, "scm-row-new.rs");
        click_widget(&h, &row);
        assert!(
            wait_until(&|| file_tabs(&page).contains(&("new.rs (Working Tree)".to_string(), true)), 3),
            "{:?}",
            file_tabs(&page)
        );

        // Unstage, then discard (no confirmation: confirm_discard is off).
        click_widget(
            &h,
            &scm_row_button(&page, "scm-group-staged", "gitfiles.rs", "scm-unstage").unwrap(),
        );
        assert!(wait_until(
            &|| scm_rows(&page, "scm-group-changes").contains(&"gitfiles.rs".to_string()),
            3
        ));
        click_widget(
            &h,
            &scm_row_button(&page, "scm-group-changes", "gitfiles.rs", "scm-discard").unwrap(),
        );
        assert!(wait_until(
            &|| std::fs::read_to_string(repo.join("gitfiles.rs")).unwrap() == "g\n",
            3
        ));

        // Ctrl+Shift+G shows the page with the message box focused.
        let message = named_widget(&page, "scm-message");
        click_widget(&h, &named_widget(&page, "panel-switch-explorer"));
        assert!(wait_until(&|| !message.is_mapped(), 3));
        xdo(&["key", "ctrl+shift+g"]);
        assert!(wait_until(&|| message.is_mapped() && message.has_focus(), 3));

        // Outside a repository the page says so and shows no badge.
        let plain = h.root.join("home/plain");
        std::fs::create_dir_all(&plain).unwrap();
        h.app.new_workspace(Some("plain"), Some(plain)).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("source-control");
        let state = || {
            widgets(&page)
                .into_iter()
                .find(|w| w.widget_name() == "scm-state" && w.is_mapped())
                .and_then(|w| w.downcast::<gtk4::Label>().ok())
                .map(|l| l.label().to_string())
        };
        assert!(
            wait_until(&|| state().as_deref() == Some("Not a git repository"), 5),
            "{:?}",
            state()
        );
        assert!(widgets(&page).iter().all(|w| w.widget_name() != "scm-badge" || !w.is_mapped()));
    });
}

#[test]
fn commit_box_commits_with_the_keyboard_and_asks_when_nothing_is_staged() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scm-commit");
        let repo = test_repo(&h, "commitproj", &[("a.txt", "1\n"), ("b.txt", "1\n")], &[("a.txt", "2\n")]);
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success())
        };
        git(&["add", "a.txt"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@example.com"]);
        h.app.new_workspace(Some("commitproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("source-control");
        let message = named_widget(&page, "scm-message").downcast::<gtk4::TextView>().unwrap();
        let commit = named_widget(&page, "scm-commit");
        let placeholder = named_widget(&page, "scm-placeholder").downcast::<gtk4::Label>().unwrap();
        assert!(
            wait_until(&|| placeholder.label() == "Message (Ctrl+Enter to commit on 'main')", 5),
            "{}",
            placeholder.label()
        );
        assert!(!commit.is_sensitive(), "nothing to say yet");

        // Ctrl+Enter in the message box commits what is staged.
        message.buffer().set_text("Fix parser");
        assert!(wait_until(&|| commit.is_sensitive(), 2));
        message.grab_focus();
        pump(50);
        xdo(&["key", "ctrl+Return"]);
        assert!(wait_until(
            &|| git_out(&repo, &["log", "-1", "--format=%s"]).trim() == "Fix parser",
            5
        ));
        assert!(wait_until(
            &|| preview_text(&message).is_empty() && scm_rows(&page, "scm-group-staged").is_empty(),
            3
        ));
        screenshot(&h.app.window, "scm-committed");

        // Nothing staged: smart commit asks first, then stages everything.
        std::fs::write(repo.join("b.txt"), "2\n").unwrap();
        h.app.run_action("source-control");
        assert!(
            wait_until(&|| scm_rows(&page, "scm-group-changes") == ["b.txt"], 5),
            "{:?}",
            scm_rows(&page, "scm-group-changes")
        );
        message.buffer().set_text("Update b");
        click_widget(&h, &commit);
        let dialog = || widgets(&h.app.window).into_iter().find(|w| w.widget_name() == "scm-smart-dialog");
        assert!(wait_until(&|| dialog().is_some(), 3), "asks before staging everything");
        let d = dialog().unwrap().downcast::<libadwaita::AlertDialog>().unwrap();
        d.emit_by_name::<()>("response", &[&"stage"]);
        libadwaita::prelude::AdwDialogExt::close(&d);
        assert!(wait_until(
            &|| git_out(&repo, &["log", "-1", "--format=%s"]).trim() == "Update b",
            5
        ));
        assert!(git_out(&repo, &["status", "--porcelain"]).trim().is_empty());

        // "never": no commit without staged changes.
        h.app.inner.borrow_mut().config.git.smart_commit = "never".into();
        std::fs::write(repo.join("b.txt"), "3\n").unwrap();
        h.app.run_action("source-control");
        assert!(wait_until(&|| scm_rows(&page, "scm-group-changes") == ["b.txt"], 5));
        message.buffer().set_text("Not this");
        click_widget(&h, &commit);
        pump(500);
        assert_eq!(git_out(&repo, &["log", "-1", "--format=%s"]).trim(), "Update b");

        // A failed push shows a short error under the branch line.
        git(&["remote", "add", "origin", "https://127.0.0.1:9/none.git"]);
        message.activate_action("scm.push", None).unwrap();
        let error = named_widget(&page, "scm-error");
        assert!(wait_until(&|| error.is_mapped(), 10));
        assert!(
            label_texts(&error).iter().any(|l| l.starts_with("Push failed")),
            "{:?}",
            label_texts(&error)
        );
        assert!(!named_widget(&page, "scm-run-in-terminal").is_mapped(), "no password was asked for");
        screenshot(&h.app.window, "scm-push-error");
    });
}

#[test]
fn settings_source_control_page_explorer_open_changes_and_palette() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scm-settings");
        let long: String = (0..60).map(|i| format!("line {i}\n")).collect();
        let repo = test_repo(
            &h,
            "setproj",
            &[("long.txt", &long), ("small.txt", "a\n")],
            &[("long.txt", &long.replace("line 29\n", "line X\n")), ("small.txt", "b\n")],
        );
        h.app.new_workspace(Some("setproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.open_changes(&repo.join("long.txt"), false).unwrap();
        pump(500);
        // Settings › Source Control is found by search and applies live.
        h.app.run_action("settings");
        let view = named_widget(&h.app.window, "settings-view");
        assert!(wait_until(&|| view.is_mapped(), 3));
        let search = named_widget(&view, "settings-search").downcast::<gtk4::SearchEntry>().unwrap();
        let results = || {
            let r = named_widget(&view, "settings-pages")
                .downcast::<gtk4::Stack>()
                .unwrap()
                .child_by_name("search")
                .unwrap();
            label_texts(&r)
        };
        search.set_text("smart commit");
        pump(300);
        assert!(
            results().iter().any(|l| l.starts_with("Source Control › Commit")),
            "{:?}",
            results()
        );
        search.set_text("ignore trim whitespace");
        pump(300);
        assert!(results().iter().any(|l| l.starts_with("Source Control › Diff")), "{:?}", results());
        settings_row::<libadwaita::SwitchRow>(&view, "Ignore trim whitespace").set_active(true);
        pump(200);
        assert!(h.app.inner.borrow().config.git.ignore_whitespace);
        search.grab_focus();
        xdo(&["key", "Escape"]);
        pump(200);
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !view.is_mapped(), 3));

        // The explorer's right-click menu opens a changed file's diff.
        h.app.run_action("explore-project");
        let list = named_widget(&page, "project-tree");
        let small = || {
            widgets(&list)
                .into_iter()
                .find(|w| w.downcast_ref::<gtk4::Label>().is_some_and(|l| l.label() == "small.txt") && w.is_mapped())
        };
        assert!(wait_until(&|| small().is_some(), 5));
        h.point(&small().unwrap());
        xdo(&["click", "3"]);
        let item = || {
            widgets(&h.app.window).into_iter().filter(|w| w.is_mapped()).find(|w| {
                w.downcast_ref::<gtk4::Button>()
                    .is_some_and(|b| b.label().as_deref() == Some("Open Changes"))
            })
        };
        assert!(wait_until(&|| item().is_some(), 3), "the menu offers Open Changes");
        click_widget(&h, &item().unwrap());
        assert!(
            wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == "small.txt (Working Tree)"), 3),
            "{:?}",
            file_tabs(&page)
        );

        // The palette's Source Control commands run on the active workspace.
        h.app.run_action("scm-stage-all");
        assert!(wait_until(
            &|| {
                let staged = git_out(&repo, &["diff", "--cached", "--name-only"]);
                staged.contains("long.txt") && staged.contains("small.txt")
            },
            5
        ));
    });
}

#[test]
fn diff_tab_scrolls_to_the_first_change_and_shows_deleted_files() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("diff-first");
        let far: String = (0..300).map(|i| format!("row {i}\n")).collect();
        let repo = test_repo(
            &h,
            "farproj",
            &[("far.txt", &far), ("gone.txt", "bye\n")],
            &[("far.txt", &far.replace("row 250\n", "row CHANGED\n"))],
        );
        std::fs::remove_file(repo.join("gone.txt")).unwrap();
        h.app.new_workspace(Some("farproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();

        // A long file opens scrolled to its first change.
        h.app.open_changes(&repo.join("far.txt"), false).unwrap();
        pump(500);
        let doc = shown_doc(&page);
        click_widget(&h, &named_widget(&doc, "diff-layout-split"));
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        let adj = right.vadjustment().unwrap();
        assert!(wait_until(&|| adj.value() > 0.0, 3), "scrolled down to row 250");

        // A deleted file: its old text on the left, nothing on the right.
        h.app.open_changes(&repo.join("gone.txt"), false).unwrap();
        pump(500);
        let doc = shown_doc(&page);
        let left = named_widget(&doc, "diff-left").downcast::<gtk4::TextView>().unwrap();
        let right = named_widget(&doc, "diff-right").downcast::<gtk4::TextView>().unwrap();
        assert!(wait_until(&|| preview_text(&left) == "bye\n", 3), "{:?}", preview_text(&left));
        assert_eq!(preview_text(&right), "");
        assert!(!right.is_editable(), "nothing to edit in a deleted file");
    });
}

#[test]
fn a_failed_commit_keeps_the_message() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("scm-commit-fail");
        let repo = test_repo(&h, "failproj", &[("a.txt", "1\n")], &[("a.txt", "2\n")]);
        let hook = repo.join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho 'lint failed' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(Command::new("git")
            .args(["add", "a.txt"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        h.app.new_workspace(Some("failproj"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        h.app.run_action("source-control");
        let message = named_widget(&page, "scm-message").downcast::<gtk4::TextView>().unwrap();
        let commit = named_widget(&page, "scm-commit");
        assert!(wait_until(&|| scm_rows(&page, "scm-group-staged") == ["a.txt"], 5));
        message.buffer().set_text("Keep me");
        assert!(wait_until(&|| commit.is_sensitive(), 2));
        click_widget(&h, &commit);
        let error = named_widget(&page, "scm-error");
        assert!(wait_until(&|| error.is_mapped(), 5), "the failure is shown");
        assert!(
            label_texts(&error).iter().any(|l| l.starts_with("Commit failed")),
            "{:?}",
            label_texts(&error)
        );
        assert_eq!(preview_text(&message), "Keep me", "the message stays for another try");
    });
}

#[test]
fn file_viewers_show_images_tables_and_reload_from_disk() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("file-viewers");
        let repo = h.root.join("viewers");
        std::fs::create_dir(&repo).unwrap();
        let pixels = glib::Bytes::from_owned(vec![200u8; 40 * 20 * 4]);
        let png = gtk4::gdk::MemoryTexture::new(40, 20, gtk4::gdk::MemoryFormat::R8g8b8a8, &pixels, 40 * 4);
        std::fs::write(repo.join("photo.png"), png.save_to_png_bytes()).unwrap();
        let csv = repo.join("sales.csv");
        std::fs::write(&csv, b"date;region\n2026-11-01;Caf\xe9\n2026-11-02;North\n2026-11-03;South\n").unwrap();
        let workbook = {
            let mut book = rust_xlsxwriter::Workbook::new();
            let summary = book.add_worksheet().set_name("Summary").unwrap();
            summary.write(0, 0, "Region").unwrap();
            summary.write(1, 0, "North").unwrap();
            let notes = book.add_worksheet().set_name("Notes").unwrap();
            notes.write(0, 0, "Item").unwrap();
            book.save_to_buffer().unwrap()
        };
        let xlsx = repo.join("report.xlsx");
        std::fs::write(&xlsx, &workbook).unwrap();
        std::fs::write(repo.join("brochure.pdf"), b"%PDF-1.4\n\0binary").unwrap();

        h.app.new_workspace(Some("viewers"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        let tree = named_widget(&page, "project-tree").downcast::<gtk4::ListView>().unwrap();
        h.app.run_action("explore-project");
        assert!(wait_until(&|| label_texts(&tree).iter().any(|l| l == "sales.csv"), 3));
        let open = |name: &str| {
            let position = label_texts(&tree)
                .iter()
                .filter(|l| l.contains('.'))
                .position(|l| l == name)
                .unwrap_or_else(|| panic!("{name} in {:?}", label_texts(&tree)));
            tree.emit_by_name::<()>("activate", &[&(position as u32)]);
            assert!(wait_until(&|| file_tabs(&page).iter().any(|(t, _)| t == name), 3));
            pump(500); // let the tab crossfade finish, so only the new tab is mapped
            shown_doc(&page)
        };
        let label = |root: &gtk4::Widget, name: &str| named_widget(root, name).downcast::<gtk4::Label>().unwrap().label();
        let columns = |doc: &gtk4::Widget| -> Vec<String> {
            let view = named_widget(doc, "table-view").downcast::<gtk4::ColumnView>().unwrap();
            let columns = view.columns();
            (1..columns.n_items())
                .filter_map(|i| columns.item(i).and_downcast::<gtk4::ColumnViewColumn>())
                .filter_map(|c| c.title().map(|t| t.to_string()))
                .collect()
        };
        let rows = |doc: &gtk4::Widget| {
            named_widget(doc, "table-view")
                .downcast::<gtk4::ColumnView>()
                .unwrap()
                .model()
                .map_or(0, |m| m.n_items())
        };

        // An image: fitted, then 100%, then the zoom keys zoom it.
        let doc = open("photo.png");
        let picture = named_widget(&doc, "image-view");
        assert!(wait_until(
            &|| picture.is_mapped() && label(&doc, "image-zoom-label").starts_with("Fit"),
            3
        ));
        assert!(label(&doc, "viewer-meta").starts_with("40 × 20"), "{}", label(&doc, "viewer-meta"));
        screenshot(&h.app.window, "file-viewers-image");
        click_widget(&h, &named_widget(&doc, "image-actual"));
        assert_eq!(label(&doc, "image-zoom-label"), "100%");
        picture.grab_focus();
        xdo(&["key", "ctrl+equal"]);
        assert!(
            wait_until(&|| label(&doc, "image-zoom-label") == "150%", 2),
            "{}",
            label(&doc, "image-zoom-label")
        );

        std::fs::write(repo.join("photo.png"), b"broken").unwrap();
        let viewer = named_widget(&doc, "file-viewer");
        assert!(wait_until(&|| named_widget(&viewer, "card-default-app").is_mapped(), 3));
        assert_eq!(label(&doc, "viewer-status"), "Couldn't decode this image.");
        std::fs::write(repo.join("photo.png"), png.save_to_png_bytes()).unwrap();
        assert!(wait_until(&|| picture.is_mapped() && label(&doc, "image-zoom-label") == "150%", 3));

        // A CSV: a table with its header; a write on disk reloads it with a chip.
        let doc = open("sales.csv");
        assert!(wait_until(&|| named_widget(&doc, "table-view").is_mapped() && rows(&doc) == 3, 3));
        assert_eq!(columns(&doc), ["date", "region"]);
        assert!(wait_until(&|| label_texts(&doc).iter().any(|text| text == "Café"), 2));
        let text_mode = named_widget(&doc, "csv-mode-text");
        assert!(!text_mode.is_sensitive());
        assert!(!named_widget(&doc, "project-save").is_visible());
        assert!(label(&doc, "viewer-meta").starts_with("3 rows"), "{}", label(&doc, "viewer-meta"));
        let chip = named_widget(&doc, "viewer-chip");
        assert!(!chip.is_visible());
        std::fs::write(
            &csv,
            "date;region\n2026-11-01;Café\n2026-11-02;North\n2026-11-03;South\n2026-11-04;West\n",
        )
        .unwrap();
        assert!(wait_until(&|| rows(&doc) == 4 && chip.is_visible(), 3));
        assert!(text_mode.is_sensitive());
        assert_eq!(label(&doc, "viewer-chip"), "Reloaded from disk");
        assert!(wait_until(
            &|| widgets(&doc).iter().any(|w| w.has_css_class("changed") && w.is_mapped()),
            2
        ));
        screenshot(&h.app.window, "file-viewers-csv-reloaded");

        // Text mode is the editor; unsaved edits keep it out of the table.
        click_widget(&h, &named_widget(&doc, "csv-mode-text"));
        assert!(wait_until(&|| shown_editor(&page).is_some_and(|t| t.is_editable()), 3));
        let text = shown_editor(&page).unwrap();
        assert!(preview_text(&text).contains("Café"));
        assert!(!chip.is_visible());
        assert!(!named_widget(&doc, "viewer-meta").is_visible());
        let table = named_widget(&doc, "csv-mode-table");
        text.grab_focus();
        text.buffer().place_cursor(&text.buffer().start_iter());
        text.buffer().insert_at_cursor("x");
        assert!(wait_until(&|| !table.is_sensitive(), 2), "unsaved edits keep Table off");
        let save = named_widget(&doc, "project-save");
        if save.is_sensitive() {
            click_widget(&h, &save);
        }
        assert!(wait_until(&|| table.is_sensitive() && !text.buffer().is_modified(), 4));
        assert!(
            wait_until(&|| columns(&doc) == ["xdate", "region"], 3),
            "save refreshes the hidden table"
        );
        click_widget(&h, &table);
        assert!(wait_until(
            &|| named_widget(&doc, "table-view").is_mapped() && columns(&doc) == ["xdate", "region"],
            3
        ));

        // Deleted, then written again: says so, then shows it again.
        std::fs::remove_file(&csv).unwrap();
        assert!(wait_until(&|| label(&doc, "viewer-status") == "This file no longer exists.", 3));
        std::fs::write(&csv, "date;region\n2026-12-01;East\n").unwrap();
        assert!(wait_until(&|| named_widget(&doc, "table-view").is_mapped() && rows(&doc) == 1, 3));

        // A large UTF-8 export stays read-only, with the scroll position kept on reload.
        let export = format!("date;region\n{}", "2026-12-01;East\n".repeat(80_000));
        std::fs::write(&csv, &export).unwrap();
        assert!(wait_until(&|| rows(&doc) == 10_000, 5));
        assert!(!text_mode.is_sensitive());
        assert_eq!(label(&doc, "table-banner"), "Showing the first 10,000 of 80,000 rows");
        let view = named_widget(&doc, "table-view").downcast::<gtk4::ColumnView>().unwrap();
        let scroll = view.vadjustment().unwrap();
        assert!(wait_until(&|| scroll.upper() > 5000.0, 3));
        scroll.set_value(1200.0);
        pump(150);
        let offset = scroll.value();
        assert!(offset > 0.0);
        std::fs::write(&csv, format!("{export}2026-12-02;West\n")).unwrap();
        assert!(wait_until(&|| label(&doc, "table-banner").contains("80,001"), 5));
        assert!(wait_until(&|| !chip.is_visible(), 5));
        assert!(!view.has_css_class("highlighting"));
        std::fs::write(&csv, format!("{export}2026-12-02;West\n")).unwrap();
        pump(400);
        assert!(!chip.is_visible(), "identical bytes do not flash");
        assert!(
            (scroll.value() - offset).abs() < 2.0,
            "scroll moved from {offset} to {}",
            scroll.value()
        );

        // A workbook: sheet tabs; a half-written file never flashes an error.
        let doc = open("report.xlsx");
        assert!(wait_until(
            &|| named_widget(&doc, "table-view").is_mapped() && columns(&doc) == ["Region"],
            3
        ));
        let tabs = named_widget(&doc, "sheet-tabs");
        assert!(tabs.is_visible());
        click_widget(&h, &named_widget(&doc, "sheet-1"));
        assert!(wait_until(&|| columns(&doc) == ["Item"], 2));
        let viewer = named_widget(&doc, "file-viewer").downcast::<gtk4::Stack>().unwrap();
        std::fs::write(&xlsx, b"PK\x03\x04 half written").unwrap();
        pump(250); // Let the debounced read see the invalid archive.
        let mut updated = rust_xlsxwriter::Workbook::new();
        updated.add_worksheet().set_name("Notes").unwrap().write(0, 0, "Updated").unwrap();
        updated.add_worksheet().set_name("Summary").unwrap().write(0, 0, "Region").unwrap();
        std::fs::write(&xlsx, updated.save_to_buffer().unwrap()).unwrap();
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            assert_ne!(
                viewer.visible_child_name().as_deref(),
                Some("status"),
                "no error flash on a rewrite"
            );
            pump(25);
        }
        assert_eq!(columns(&doc), ["Updated"], "the open sheet is kept by name");
        screenshot(&h.app.window, "file-viewers-workbook");

        // Anything else: its type and the default app.
        let doc = open("brochure.pdf");
        let button = named_widget(&doc, "card-default-app");
        assert!(wait_until(&|| button.is_mapped(), 3));
        assert!(label(&doc, "file-preview-status").contains("binary"));
        screenshot(&h.app.window, "file-viewers-other");
    });
}

/// Put the fake language server where the downloaded Pyright would be.
fn install_fake_pyright() {
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap());
    let lock = include_str!("../src/lsp/locks/python/package.json");
    let version = lock.split("\"pyright\": \"").nth(1).unwrap().split('"').next().unwrap();
    let dir = data.join(format!("oxishell/language-servers/python-{version}/node_modules/pyright"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("langserver.index.js"), include_str!("fixtures/fake-lsp.js")).unwrap();
}

/// Open `name` from the explorer's Find files box.
fn open_from_explorer(h: &Harness, page: &gtk4::Widget, name: &str) {
    if !widgets(page).iter().any(|w| w.widget_name() == "project-find" && w.is_mapped()) {
        h.app.run_action("explore-project");
    }
    let find = named_widget(page, "project-find").downcast::<gtk4::SearchEntry>().unwrap();
    assert!(wait_until(&|| find.is_mapped(), 6));
    find.set_text(name);
    let results = named_widget(page, "project-results");
    assert!(wait_until(
        &|| results.is_mapped() && label_texts(&results).iter().any(|l| l.contains(name)),
        6
    ));
    pump(200);
    find.emit_by_name::<()>("activate", &[]);
    assert!(wait_until(&|| shown_editor(page).is_some_and(|e| e.is_editable()), 6));
    pump(200);
}

/// Move the pointer onto character `col` of `line` in the shown editor.
fn point_at_text(h: &Harness, view: &gtk4::TextView, line: i32, col: i32) {
    let at = view.iter_location(&view.buffer().iter_at_line_offset(line, col).unwrap());
    let (x, y) = view.buffer_to_window_coords(gtk4::TextWindowType::Widget, at.x() + at.width() / 2, at.y() + at.height() / 2);
    let p = view
        .compute_point(&h.app.window, &gtk4::graphene::Point::new(x as f32, y as f32))
        .unwrap();
    xdo(&[
        "mousemove",
        "--window",
        &h.window,
        &(p.x() as i32).to_string(),
        &(p.y() as i32).to_string(),
    ]);
    pump(60);
}

fn selected_text(view: &gtk4::TextView) -> Option<(i32, String)> {
    let (a, b) = view.buffer().selection_bounds()?;
    Some((a.line(), view.buffer().text(&a, &b, true).to_string()))
}

#[test]
fn ctrl_click_goes_to_the_definition_and_back() {
    if !have_input() {
        return;
    }
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIPPED: the fake language server needs node");
        return;
    }
    gtk4::test_synced(|| {
        install_fake_pyright();
        let h = Harness::new("definition");
        let repo = h.root.join("home/nav");
        let library = h.root.join("env/site-packages/ext.py");
        for dir in [&repo, &library.parent().unwrap().to_path_buf()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        std::fs::write(&library, "x = 0\ndef outside").unwrap();
        std::env::set_var("FAKE_LSP_LIBRARY", &library);
        std::fs::write(repo.join("lib.py"), "# a\n\ndef helper():\n    pass\n\ndef two():\n    pass\n").unwrap();
        std::fs::write(repo.join("other.py"), "def two():\n    pass\n").unwrap();
        std::fs::write(repo.join("main.py"), "x = 1\nhelper()\ntwo()\noutside()\nmissing()\n").unwrap();
        std::fs::write(repo.join("web.js"), "widget();\n").unwrap();
        h.app.new_workspace(Some("nav"), Some(repo.clone())).unwrap();
        let page = h.app.stack.visible_child().unwrap();
        open_from_explorer(&h, &page, "main.py");
        let tabs = || file_tabs(&page).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        let main = shown_editor(&page).unwrap();

        // Ctrl over a name: underlined, with its signature. Letting go hides both.
        let hint = named_widget(&main, "nav-hint");
        let underlined = || {
            main.buffer()
                .iter_at_line_offset(1, 1)
                .unwrap()
                .tags()
                .iter()
                .any(|t| t.is_underline_set())
        };
        point_at_text(&h, &main, 1, 2);
        pump(300);
        assert!(!hint.is_mapped() && !underlined(), "nothing without Ctrl");
        xdo(&["keydown", "ctrl"]);
        assert!(wait_until(&|| hint.is_mapped() && underlined(), 8), "Ctrl shows the link");
        assert!(
            label_texts(&hint).contains(&"function helper()".to_string()),
            "{:?}",
            label_texts(&hint)
        );
        assert!(label_texts(&hint).contains(&"About helper.".to_string()));
        screenshot(&h.app.window, "definition-hover");
        screenshot(&hint, "definition-hover-box");
        xdo(&["keyup", "ctrl"]);
        assert!(wait_until(&|| !hint.is_mapped() && !underlined(), 3), "gone without Ctrl");

        // A plain click still only places the cursor.
        xdo(&["click", "1"]);
        pump(300);
        assert_eq!(tabs(), ["main.py"]);
        assert_eq!(main.buffer().iter_at_mark(&main.buffer().get_insert()).line(), 1);

        // Ctrl+click: the definition, selected, in a preview tab. Main was opened
        // as a preview; keep it so there are two.
        let ctrl_click = |line: i32, col: i32| {
            let view = shown_editor(&page).unwrap();
            point_at_text(&h, &view, line, col);
            xdo(&["keydown", "ctrl"]);
            xdo(&["click", "1"]);
            xdo(&["keyup", "ctrl"]);
        };
        let selection = || shown_editor(&page).and_then(|v| selected_text(&v));
        ctrl_click(1, 2);
        assert!(wait_until(&|| selection() == Some((2, "helper".into())), 8), "{:?}", selection());
        assert!(shown_editor(&page).unwrap().is_editable(), "a project file");

        // Back with the shortcut: the place that was clicked.
        xdo(&["key", "ctrl+alt+minus"]);
        let line = || {
            let b = shown_editor(&page).map(|v| v.buffer())?;
            Some((
                b.iter_at_mark(&b.get_insert()).line(),
                b.text(&b.start_iter(), &b.end_iter(), true).starts_with("x = 1"),
            ))
        };
        assert!(wait_until(&|| line() == Some((1, true)), 6), "{:?}", line());

        // F12 at the cursor does the same; on the definition it goes to the use.
        pump(300);
        xdo(&["key", "F12"]);
        assert!(wait_until(&|| selection() == Some((2, "helper".into())), 8));
        pump(300);
        xdo(&["key", "F12"]);
        assert!(wait_until(&|| selection() == Some((1, "helper".into())), 8), "{:?}", selection());

        // Two definitions: a list.
        pump(300);
        ctrl_click(2, 1);
        let list = || {
            widgets(&page)
                .into_iter()
                .find(|w| w.widget_name() == "nav-results" && w.is_mapped())
        };
        assert!(wait_until(&|| list().is_some(), 8));
        let texts = label_texts(&list().unwrap());
        assert!(
            texts.contains(&"lib.py:6".to_string()) && texts.contains(&"other.py:1".to_string()),
            "{texts:?}"
        );
        pump(200);
        let popover = list().unwrap().ancestor(gtk4::Popover::static_type()).unwrap();
        screenshot(&popover.first_child().unwrap(), "definition-list");
        xdo(&["key", "Down"]);
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| selection() == Some((0, "two".into())), 8), "{:?}", selection());
        assert!(wait_until(&|| list().is_none(), 3));

        // A package's file is read-only, until it is opened by hand.
        xdo(&["key", "ctrl+alt+minus"]);
        assert!(wait_until(&|| line() == Some((2, true)), 6), "{:?}", line());
        pump(300);
        ctrl_click(3, 2);
        assert!(wait_until(&|| selection() == Some((1, "outside".into())), 8), "{:?}", selection());
        assert!(!shown_editor(&page).unwrap().is_editable());
        let status = named_widget(&shown_doc(&page), "project-edit-status")
            .downcast::<gtk4::Label>()
            .unwrap();
        assert_eq!((status.is_visible(), status.label().as_str()), (true, "Read-only"));
        screenshot(&h.app.window, "definition-library");
        xdo(&["type", "zz"]);
        pump(1500);
        assert_eq!(std::fs::read_to_string(&library).unwrap(), "x = 0\ndef outside");

        // No definition: says so and stays.
        xdo(&["key", "ctrl+alt+minus"]);
        assert!(wait_until(&|| line() == Some((3, true)), 6));
        pump(300);
        ctrl_click(4, 2);
        let said = |text: &str| label_texts(&h.app.window).iter().any(|l| l.contains(text));
        assert!(wait_until(&|| said("No definition found for missing"), 8));

        // No server for this language yet: a hover downloads nothing, a click asks.
        open_from_explorer(&h, &page, "web.js");
        let web = shown_editor(&page).unwrap();
        point_at_text(&h, &web, 0, 2);
        xdo(&["keydown", "ctrl"]);
        pump(500);
        assert!(h.app.window.visible_dialog().is_none());
        xdo(&["keyup", "ctrl"]);
        ctrl_click(0, 2);
        assert!(wait_until(&|| h.app.window.visible_dialog().is_some(), 6));
        pump(400);
        screenshot(&h.app.window, "definition-setup");
        let dialog = h.app.window.visible_dialog().unwrap().downcast::<adw::AlertDialog>().unwrap();
        assert!(dialog.heading().unwrap().contains("JavaScript and TypeScript"));
        close_dialog(&h, &dialog);

        // Closing a tab while its answer is on the way.
        open_from_explorer(&h, &page, "main.py");
        ctrl_click(1, 2);
        h.app.run_action("close-pane");
        pump(800);
    });
}

#[test]
fn f12_reaches_the_terminal_program() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("f12");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        let text = || term.text_format(vte4::Format::Text).unwrap_or_default().to_string();
        assert!(wait_until(&|| !text().trim().is_empty(), 8));
        h.point(&term);
        xdo(&["click", "1"]);
        xdo(&["type", "cat -v\n"]);
        pump(500);
        xdo(&["key", "F12"]);
        assert!(wait_until(&|| text().contains("^[[24~"), 5), "{}", text());
        xdo(&["key", "ctrl+c"]);
        pump(200);
    });
}

const COLOURS_PY: &str = "import os\n\ndef load(path, limit=10):\n    # A note\n    total = sum([1, (2 + 3)])\n\n    if path:\n        for name in os.listdir(path):\n            total += len(name)\n    else:\n        total = limit\n    return total\n\nprint(load(\"x\"))\n";
const COLOURS_TSX: &str = "export function List({ rows }: Props) {\n  const items = rows.map((row) => (\n    <li key={row.id}>\n      <b>{row.name}</b>\n    </li>\n  ));\n  return <ul>{items}</ul>;\n}\n";

/// A project with `files`, and its page.
fn colours_project(h: &Harness, name: &str, files: &[(&str, &str)]) -> (PathBuf, gtk4::Widget) {
    let repo = test_repo(h, name, files, &[]);
    h.app.new_workspace(Some(name), Some(repo.clone())).unwrap();
    let page = h.app.stack.visible_child().unwrap();
    (repo, page)
}

/// Text colour of character `col` of `line`, as `#rrggbb`.
fn colour_at(view: &gtk4::TextView, line: i32, col: i32) -> String {
    let at = view.buffer().iter_at_line_offset(line, col).unwrap();
    // Lowest priority first.
    let tags = at.tags();
    let Some(c) = tags.iter().rev().find(|t| t.is_foreground_set()).and_then(|t| t.foreground_rgba()) else {
        return String::new();
    };
    let byte = |x: f32| (x * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.red()), byte(c.green()), byte(c.blue()))
}

/// Where the `nth` (from 0) `text` is: line and column.
fn place_of(view: &gtk4::TextView, text: &str, nth: usize) -> (i32, i32) {
    let buffer = view.buffer();
    let all = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let byte = all.match_indices(text).nth(nth).unwrap_or_else(|| panic!("no {text:?}")).0;
    let at = buffer.iter_at_offset(all[..byte].chars().count() as i32);
    (at.line(), at.line_offset())
}

fn colour_of(view: &gtk4::TextView, text: &str, nth: usize) -> String {
    let (line, col) = place_of(view, text, nth);
    colour_at(view, line, col)
}

fn put_cursor(view: &gtk4::TextView, text: &str, nth: usize) {
    let (line, col) = place_of(view, text, nth);
    let buffer = view.buffer();
    buffer.place_cursor(&buffer.iter_at_line_offset(line, col).unwrap());
    view.grab_focus();
    pump(100);
}

fn code_colours(h: &Harness) -> (Vec<String>, Vec<String>, String) {
    let c = h.app.inner.borrow().theme.code_colours();
    (
        c.depth.iter().map(|c| c.hex()).collect(),
        c.names.iter().map(|c| c.hex()).collect(),
        c.dim.hex(),
    )
}

/// Colour of the pixel at (`x`, `y`) of the text, in buffer coordinates.
fn pixel(view: &gtk4::TextView, x: i32, y: i32) -> [u8; 3] {
    let (x, y) = view.buffer_to_window_coords(gtk4::TextWindowType::Widget, x, y);
    let snapshot = gtk4::Snapshot::new();
    gtk4::WidgetPaintable::new(Some(view)).snapshot(&snapshot, view.width() as f64, view.height() as f64);
    let area = gtk4::graphene::Rect::new(x as f32, y as f32, 1.0, 1.0);
    let renderer = view.native().unwrap().renderer().unwrap();
    let texture = renderer.render_texture(snapshot.to_node().unwrap(), Some(&area));
    let mut data = [0u8; 4];
    texture.download(&mut data, 4);
    [data[2], data[1], data[0]]
}

/// The pixel of the guide under the first text of `head`, on `line`; and one beside it.
fn guide_pixels(view: &gtk4::TextView, head: i32, line: i32) -> ([u8; 3], [u8; 3]) {
    let mut at = view.buffer().iter_at_line(head).unwrap();
    while at.char() == ' ' {
        at.forward_char();
    }
    let x = view.iter_location(&at).x() + 1;
    let (y, height) = view.line_yrange(&view.buffer().iter_at_line(line).unwrap());
    (pixel(view, x, y + height / 2), pixel(view, x + 5, y + height / 2))
}

#[test]
fn colours_brackets_guides_and_names() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-kinds");
        let files = [
            ("load.py", COLOURS_PY),
            ("list.tsx", COLOURS_TSX),
            ("main.rs", "fn main() { a(b(1)) }\n"),
        ];
        let (repo, page) = colours_project(&h, "kinds", &files);
        let (depth, names, _) = code_colours(&h);

        open_from_explorer(&h, &page, "load.py");
        let py = shown_editor(&page).unwrap();
        assert!(wait_until(&|| colour_of(&py, "(path, limit", 0) == depth[0], 5));
        assert_eq!(colour_of(&py, "):\n    # A", 0), depth[0]);
        assert_eq!(colour_of(&py, "([1", 0), depth[0]);
        assert_eq!(colour_of(&py, "[1", 0), depth[1]);
        assert_eq!(colour_of(&py, "(2 +", 0), depth[2]);
        assert_eq!(colour_of(&py, ")])", 0), depth[2]);
        assert_eq!(colour_of(&py, "])", 0), depth[1]);
        assert_eq!(colour_of(&py, "def", 0), depth[0]);
        assert_eq!(colour_of(&py, "if path", 0), colour_of(&py, "else:", 0));
        assert_eq!(colour_of(&py, "if path", 0), depth[1]);
        assert_eq!(colour_of(&py, "for name", 0), depth[2]);
        let total = colour_of(&py, "total", 0);
        assert!(names.contains(&total), "{total}");
        for i in 1..4 {
            assert_eq!(colour_of(&py, "total", i), total, "one name, one colour");
        }
        assert_ne!(colour_of(&py, "path", 0), total);
        // The line of `def` runs through the blank line, `if`'s stops at `else`.
        let (on, beside) = guide_pixels(&py, 2, 5);
        assert_ne!(on, beside, "a guide on a blank line");
        let (on, beside) = guide_pixels(&py, 6, 8);
        assert_ne!(on, beside);
        // Only the current block's is bright.
        put_cursor(&py, "len(name)", 0);
        let far = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).map(|(a, b)| a.abs_diff(b) as u32).sum::<u32>();
        let contrast = |head, line| {
            let (on, beside) = guide_pixels(&py, head, line);
            far(on, beside)
        };
        let (current, other) = (contrast(7, 8), contrast(2, 8));
        assert!(current > other + 40, "{current} {other}");
        put_cursor(&py, "return", 0);
        assert!(contrast(2, 5) > contrast(6, 7) + 40);
        screenshot(&h.app.window, "colours-python");

        open_from_explorer(&h, &page, "list.tsx");
        let tsx = shown_editor(&page).unwrap();
        assert!(wait_until(&|| depth.contains(&colour_of(&tsx, "<li", 0)), 5));
        let li = colour_of(&tsx, "<li", 0);
        assert_eq!(colour_of(&tsx, "</li", 0), li);
        assert_ne!(colour_of(&tsx, "<b>", 0), li);
        assert_eq!(colour_of(&tsx, "<b>", 0), colour_of(&tsx, "</b", 0));
        assert!(names.contains(&colour_of(&tsx, "items", 0)));
        assert_eq!(colour_of(&tsx, "items", 0), colour_of(&tsx, "items", 1));
        screenshot(&h.app.window, "colours-tsx");

        // Another language, and a diff, are left alone.
        open_from_explorer(&h, &page, "main.rs");
        let rs = shown_editor(&page).unwrap();
        pump(400);
        assert!(!depth.contains(&colour_of(&rs, "(b", 0)));
        std::fs::write(repo.join("load.py"), COLOURS_PY.replace("limit=10", "limit=11")).unwrap();
        open_from_explorer(&h, &page, "load.py");
        click_widget(&h, &named_widget(&shown_doc(&page), "project-diff"));
        let diff = || {
            widgets(&page).into_iter().filter(|w| w.is_mapped()).find_map(|w| {
                w.downcast::<gtk4::TextView>()
                    .ok()
                    .filter(|v| v.widget_name() != "editor-text" || v.has_css_class("diff") || file_tabs(&page).len() > 3)
            })
        };
        assert!(wait_until(&|| diff().is_some_and(|v| v.buffer().char_count() > 100), 6));
        pump(400);
        assert!(
            !names.contains(&colour_of(&diff().unwrap(), "total", 0)),
            "a diff has its own colours"
        );
    });
}

#[test]
fn colours_never_edit_the_file() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-clean");
        let long = COLOURS_PY.repeat(60);
        let (repo, page) = colours_project(&h, "clean", &[("load.py", &long)]);
        let time = || std::fs::metadata(repo.join("load.py")).unwrap().modified().unwrap();
        let before = time();
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        let depth = code_colours(&h).0;
        assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 5));
        view.vadjustment().unwrap().set_value(4000.0);
        put_cursor(&view, "len(name)", 3);
        xdo(&["key", "shift+F8"]);
        xdo(&["key", "F8"]);
        pump(1500);
        let buffer = view.buffer();
        assert!(!buffer.is_modified() && !buffer.can_undo());
        assert_eq!(time(), before);
        assert_eq!(std::fs::read_to_string(repo.join("load.py")).unwrap(), long);
    });
}

#[test]
fn colours_follow_typing_and_disk() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-typing");
        let (repo, page) = colours_project(&h, "typing", &[("load.py", COLOURS_PY)]);
        let depth = code_colours(&h).0;
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 5));
        let buffer = view.buffer();
        buffer.insert(&mut buffer.start_iter(), "a = (b\n");
        assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 3));
        pump(300);
        assert!(!depth.contains(&colour_at(&view, 0, 4)), "no partner yet");
        assert_eq!(colour_of(&view, "def", 0), depth[0], "nor does it change what follows");
        buffer.insert(&mut buffer.iter_at_line_offset(0, 6).unwrap(), ")");
        assert!(wait_until(&|| colour_at(&view, 0, 4) == depth[0], 3));
        assert_eq!(colour_at(&view, 0, 6), depth[0]);

        // An agent writes the file.
        pump(1200);
        std::fs::write(repo.join("load.py"), "new = [(1)]\n").unwrap();
        assert!(wait_until(&|| buffer.char_count() < 20, 6));
        assert!(wait_until(&|| colour_at(&view, 0, 6) == depth[0], 3));
        assert_eq!(colour_at(&view, 0, 7), depth[1]);

        // Emptied, and closed while its text is being read.
        buffer.set_text("");
        pump(200);
        buffer.set_text(&COLOURS_PY.repeat(400));
        pump(60);
        view.grab_focus();
        h.app.run_action("close-pane");
        pump(800);
    });
}

#[test]
fn colours_reach_the_end_of_a_long_file() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-long");
        let long = COLOURS_PY.repeat(5000 / COLOURS_PY.lines().count());
        let (_repo, page) = colours_project(&h, "long", &[("load.py", &long)]);
        let depth = code_colours(&h).0;
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 5));
        let last = view.buffer().line_count() - 2;
        assert!(!depth.contains(&colour_at(&view, last, 5)), "not before it is in sight");
        view.grab_focus();
        xdo(&["key", "ctrl+End"]);
        assert!(wait_until(&|| colour_at(&view, last, 5) == depth[0], 5));
        // The highlighter comes by later.
        pump(1500);
        assert_eq!(colour_at(&view, last, 5), depth[0]);
        assert_eq!(colour_at(&view, last, 10), depth[1]);
    });
}

#[test]
fn colours_follow_theme_and_switches() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-switches");
        let (_repo, page) = colours_project(&h, "switches", &[("load.py", COLOURS_PY), ("list.tsx", COLOURS_TSX)]);
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        for theme in ["dracula", "github_light"] {
            h.app.set_theme(theme);
            let (depth, names, _) = code_colours(&h);
            assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 5), "{theme}");
            assert!(names.contains(&colour_of(&view, "total", 0)), "{theme}");
            put_cursor(&view, "len(name)", 0);
            screenshot(&h.app.window, &format!("colours-python-{theme}"));
        }
        let (depth, names, _) = code_colours(&h);
        let switch = |f: fn(&mut oxishell::config::CodeColors)| {
            f(&mut h.app.inner.borrow_mut().config.editor.colors);
            h.app.apply_config();
            pump(150);
        };
        switch(|c| c.brackets = false);
        assert!(!depth.contains(&colour_of(&view, "(path", 0)));
        assert_eq!(colour_of(&view, "if path", 0), depth[1], "the others stay");
        switch(|c| c.keywords = false);
        assert!(!depth.contains(&colour_of(&view, "if path", 0)));
        assert!(names.contains(&colour_of(&view, "total", 0)));
        switch(|c| c.variables = false);
        assert!(!names.contains(&colour_of(&view, "total", 0)));
        let (on, beside) = guide_pixels(&view, 2, 5);
        assert_ne!(on, beside);
        switch(|c| c.guides = false);
        let (on, beside) = guide_pixels(&view, 2, 5);
        assert_eq!(on, beside);

        // An edited tab stays when another file is opened.
        view.buffer().insert(&mut view.buffer().end_iter(), "# end\n");
        open_from_explorer(&h, &page, "list.tsx");
        assert_eq!(file_tabs(&page).len(), 2);
        let tsx = shown_editor(&page).unwrap();
        assert!(wait_until(&|| depth.contains(&colour_of(&tsx, "<li", 0)), 5));
        switch(|c| c.jsx_tags = false);
        assert!(!depth.contains(&colour_of(&tsx, "<li", 0)));
        switch(|c| *c = Default::default());
        assert!(depth.contains(&colour_of(&tsx, "<li", 0)));
        assert_eq!(colour_of(&view, "(path", 0), depth[0], "a tab behind it too");
        for theme in ["github_light", "dracula"] {
            h.app.set_theme(theme);
            put_cursor(&tsx, "row.name", 0);
            screenshot(&h.app.window, &format!("colours-tsx-{theme}"));
        }
    });
}

#[test]
fn colours_switch_in_settings() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-settings");
        let (_repo, page) = colours_project(&h, "settings", &[("load.py", COLOURS_PY)]);
        let depth = code_colours(&h).0;
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        assert!(wait_until(&|| colour_of(&view, "(path", 0) == depth[0], 5));
        h.app.run_action("settings");
        let settings = named_widget(&h.app.window, "settings-view");
        assert!(wait_until(&|| settings.is_mapped(), 3));
        for title in ["Brackets", "Block guides", "JSX tags", "Python keywords", "Variables"] {
            let row: adw::SwitchRow = settings_row(&settings, title);
            assert!(row.is_active(), "{title}");
            row.set_active(false);
        }
        let off = |c: oxishell::config::CodeColors| !(c.brackets || c.guides || c.jsx_tags || c.keywords || c.variables);
        assert!(off(h.app.inner.borrow().config.editor.colors));
        pump(200);
        assert!(!depth.contains(&colour_of(&view, "(path", 0)));
        assert!(!depth.contains(&colour_of(&view, "def", 0)));
        let search = named_widget(&settings, "settings-search").downcast::<gtk4::SearchEntry>().unwrap();
        search.set_text("block guides");
        let row: adw::SwitchRow = settings_row(&settings, "Block guides");
        assert!(wait_until(&|| row.is_mapped(), 3));
        pump(500);
        screenshot(&h.app.window, "colours-settings");
    });
}

#[test]
fn colours_skip_minified_code() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-minified");
        let text = format!("{}\n", "f([1],{a:(2)});".repeat(60_000));
        let (_repo, page) = colours_project(&h, "minified", &[("plain.txt", &text), ("app.min.js", &text)]);
        let time = |name: &str| {
            let start = Instant::now();
            open_from_explorer(&h, &page, name);
            let view = shown_editor(&page).unwrap();
            assert!(wait_until(&|| view.buffer().char_count() > 800_000, 30));
            pump(300);
            (view, start.elapsed())
        };
        let (_, plain) = time("plain.txt");
        let (view, coloured) = time("app.min.js");
        assert!(!code_colours(&h).0.contains(&colour_at(&view, 0, 1)));
        // Most of the difference is the JavaScript highlighter; this only
        // catches the whole line being read or tagged.
        assert!(coloured < plain * 4, "{plain:?} {coloured:?}");
    });
}

#[test]
fn focus_grows_and_clears() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("focus-keys");
        let (_repo, page) = colours_project(&h, "keys", &[("load.py", COLOURS_PY)]);
        // It works with every colour off.
        let off = "brackets = false\nguides = false\njsx_tags = false\nkeywords = false\nvariables = false\n";
        h.app.inner.borrow_mut().config.editor.colors = toml::from_str(off).unwrap();
        h.app.apply_config();
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        pump(400);
        let dim = code_colours(&h).2;
        let grey = |text: &str| colour_of(&view, text, 0) == dim;

        put_cursor(&view, "2 + 3", 0);
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&|| grey("import"), 3));
        assert!(!grey("(2 +") && !grey(")])") && grey("[1") && grey("return"));
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&|| !grey("[1"), 3), "grows to the list");
        assert!(grey("sum"));
        for _ in 0..6 {
            xdo(&["key", "shift+F8"]);
            pump(60);
        }
        assert!(
            !grey("def") && !grey("return") && grey("import") && grey("print"),
            "stops at the outermost"
        );
        screenshot(&h.app.window, "focus-dim");

        // Highlight shows the same block, in a tinted box.
        let inside = || {
            let (line, _) = place_of(&view, "# A note", 0);
            let (y, height) = view.line_yrange(&view.buffer().iter_at_line(line).unwrap());
            let below = view.line_yrange(&view.buffer().iter_at_line(1).unwrap());
            let x = view.iter_location(&view.buffer().iter_at_line_offset(line, 2).unwrap()).x();
            (pixel(&view, x, y + height / 2), pixel(&view, x, below.0 + below.1 / 2))
        };
        let (a, b) = inside();
        assert_eq!(a, b);
        xdo(&["key", "F8"]);
        assert!(wait_until(&|| !grey("import"), 3));
        let (a, b) = inside();
        assert_ne!(a, b, "a box");
        screenshot(&h.app.window, "focus-box");
        xdo(&["key", "Escape"]);
        pump(150);
        let (a, b) = inside();
        assert_eq!(a, b, "Esc clears it");

        // The cursor moving, and an edit, clear it too.
        put_cursor(&view, "2 + 3", 0);
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&|| grey("import"), 3));
        xdo(&["key", "Right"]);
        assert!(wait_until(&|| !grey("import"), 3));
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&|| grey("import"), 3));
        let buffer = view.buffer();
        buffer.insert(&mut buffer.end_iter(), "# end\n");
        assert!(!grey("import"));
        // Asked for before the text is read again: shown right after.
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&|| grey("import"), 3));

        // The search bar's Esc first.
        xdo(&["key", "ctrl+f"]);
        let find = || widgets(&page).iter().any(|w| w.widget_name() == "editor-find" && w.is_mapped());
        assert!(wait_until(&find, 3));
        assert!(grey("import"));
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !find(), 3));
        assert!(grey("import"), "only the search bar closed");
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !grey("import"), 3));

        put_cursor(&view, "import", 0);
        xdo(&["key", "F8"]);
        let said = |text: &str| label_texts(&h.app.window).iter().any(|l| l.contains(text));
        assert!(wait_until(&|| said("No block at the cursor"), 3));
    });
}

#[test]
fn focus_keeps_the_guide_of_the_block() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("focus-guide");
        let js = "function f() {\n  one;\n  two;\n}\n";
        let (repo, page) = colours_project(&h, "guide", &[("a.js", js), ("b.py", "a = 1\n")]);
        open_from_explorer(&h, &page, "a.js");
        let view = shown_editor(&page).unwrap();
        pump(400);
        put_cursor(&view, "one", 0);
        let before = guide_pixels(&view, 0, 2);
        assert_ne!(before.0, before.1);
        xdo(&["key", "shift+F8"]);
        let dim = code_colours(&h).2;
        assert!(wait_until(&|| colour_of(&view, "function", 0) == dim, 3));
        assert_eq!(guide_pixels(&view, 0, 2), before, "it is inside the block");

        // Asked for while an edit is still to be read: it says so afterwards.
        let said = |text: &str| label_texts(&h.app.window).iter().any(|l| l.contains(text));
        open_from_explorer(&h, &page, "b.py");
        let view = shown_editor(&page).unwrap();
        put_cursor(&view, "1", 0);
        view.buffer().insert_at_cursor("2");
        h.app.run_action("highlight-block");
        assert!(wait_until(&|| said("No block at the cursor"), 3));

        // A diff is no editor tab.
        pump(1500);
        std::fs::write(repo.join("b.py"), "a = 3\n").unwrap();
        pump(500);
        click_widget(&h, &named_widget(&shown_doc(&page), "project-diff"));
        pump(800);
        h.app.run_action("highlight-block");
        assert!(wait_until(&|| said("editor tab, not in a diff"), 3));
    });
}

#[test]
fn colours_never_block_typing_in_dense_code() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("colours-dense");
        // Code squeezed into lines below the limit for minified code.
        let text = format!("{}\n", "f([1],{a:(2)});".repeat(33)).repeat(90);
        let (_repo, page) = colours_project(&h, "dense", &[("app.js", &text)]);
        open_from_explorer(&h, &page, "app.js");
        let view = shown_editor(&page).unwrap();
        pump(3000);
        let context = glib::MainContext::default();
        let mut longest = Duration::ZERO;
        view.buffer().insert(&mut view.buffer().start_iter(), "a;\n");
        let until = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < until {
            let start = Instant::now();
            if context.iteration(false) {
                longest = longest.max(start.elapsed());
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        eprintln!("LONGEST {longest:?}");
        assert!(longest < Duration::from_millis(500), "{longest:?}");
    });
}

#[test]
fn focus_by_right_click() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("focus-click");
        let (_repo, page) = colours_project(&h, "click", &[("load.py", COLOURS_PY)]);
        open_from_explorer(&h, &page, "load.py");
        let view = shown_editor(&page).unwrap();
        pump(400);
        let dim = code_colours(&h).2;
        let grey = |text: &str| colour_of(&view, text, 0) == dim;
        let menu = || widgets(&view).iter().any(|w| w.is::<gtk4::PopoverMenu>() && w.is_mapped());
        let click = |key: Option<&str>| {
            let (line, col) = place_of(&view, "2 + 3", 0);
            point_at_text(&h, &view, line, col);
            if let Some(key) = key {
                xdo(&["keydown", key]);
            }
            xdo(&["click", "3"]);
            if let Some(key) = key {
                xdo(&["keyup", key]);
            }
            pump(250);
        };
        click(Some("alt"));
        assert!(grey("import") && !grey("(2 +") && !menu());
        assert_eq!(view.buffer().iter_at_mark(&view.buffer().get_insert()).line(), 4);
        click(Some("alt"));
        assert!(!grey("[1"), "again: the block around it");
        click(Some("ctrl"));
        assert!(!grey("import") && !menu(), "a box instead");
        click(None);
        assert!(menu(), "a plain right click opens the menu");
    });
}

#[test]
fn focus_keys_reach_the_terminal_program() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("focus-terminal");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        let text = || term.text_format(vte4::Format::Text).unwrap_or_default().to_string();
        assert!(wait_until(&|| !text().trim().is_empty(), 8));
        h.point(&term);
        xdo(&["click", "1"]);
        xdo(&["type", "cat -v\n"]);
        pump(500);
        xdo(&["key", "F8"]);
        assert!(wait_until(&|| text().contains("^[[19~"), 5), "{}", text());
        xdo(&["key", "ctrl+c"]);
        pump(200);
    });
}

/// The suggestion popup of `view`, if it is on screen.
fn suggest_popup(view: &gtk4::TextView) -> Option<gtk4::Widget> {
    let mut child = view.first_child();
    while let Some(w) = child {
        if w.type_().name() == "GtkSourceCompletionList" {
            return Some(w).filter(|w| w.is_mapped());
        }
        child = w.next_sibling();
    }
    None
}

/// The names on screen, and the selected one.
fn suggested(view: &gtk4::TextView) -> (Vec<String>, String) {
    let Some(popup) = suggest_popup(view) else {
        return Default::default();
    };
    let mut names = Vec::new();
    let mut selected = String::new();
    for cell in widgets(&popup)
        .into_iter()
        .filter(|w| w.type_().name() == "GtkSourceCompletionCell" && w.has_css_class("typed-text") && w.is_mapped())
    {
        let name = label_texts(&cell).concat();
        if cell.parent().is_some_and(|row| {
            std::iter::successors(Some(row), |w| w.parent())
                .take(3)
                .any(|w| w.state_flags().contains(gtk4::StateFlags::SELECTED))
        }) {
            selected = name.clone();
        }
        names.push(name);
    }
    (names, selected)
}

/// The popup is as high as its rows ask for.
fn suggest_fits(view: &gtk4::TextView) -> bool {
    suggest_popup(view).is_some_and(|p| {
        let surface = p.native().unwrap().surface().unwrap();
        surface.height() == p.measure(gtk4::Orientation::Vertical, -1).1
    })
}

fn whole_text(view: &gtk4::TextView) -> String {
    let (start, end) = view.buffer().bounds();
    view.buffer().text(&start, &end, true).to_string()
}

const SUGGEST_LIB: &str = "def helper():\n    pass\n\ndef helper_two():\n    pass\n\ndef helium():\n    pass\n";

/// A project with the fake Python server; None without node.
fn suggest_project(h: &Harness, name: &str, files: &[(&str, &str)]) -> (PathBuf, gtk4::Widget) {
    let mut all = vec![("lib.py", SUGGEST_LIB)];
    all.extend(files);
    colours_project(h, name, &all)
}

fn suggest_ready() -> bool {
    if !have_input() {
        return false;
    }
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIPPED: the fake language server needs node");
        return false;
    }
    install_fake_pyright();
    true
}

/// Put the cursor at the end of the text and type there.
fn type_at_end(view: &gtk4::TextView, text: &str) {
    view.buffer().place_cursor(&view.buffer().end_iter());
    view.grab_focus();
    pump(100);
    for (i, line) in text.split('\n').enumerate() {
        // `type` sends a line feed, which a text view ignores.
        if i > 0 {
            xdo(&["key", "Return"]);
        }
        if !line.is_empty() {
            xdo(&["type", "--delay", "30", line]);
        }
    }
    pump(300);
}

#[test]
fn suggest_while_typing() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-typing");
        let (_repo, page) = suggest_project(&h, "typing", &[("main.py", "x = 1\n")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "hel");
        assert!(
            wait_until(&|| suggested(&view).0 == ["helium", "helper", "helper_two"], 8),
            "{:?}",
            suggested(&view)
        );
        assert_eq!(suggested(&view).1, "helium");
        screenshot(&h.app.window, "suggest-list");
        xdo(&["key", "Down"]);
        assert!(wait_until(&|| suggested(&view).1 == "helper", 3), "{:?}", suggested(&view));
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| whole_text(&view) == "x = 1\nhelper", 3), "{:?}", whole_text(&view));
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
        xdo(&["key", "ctrl+z"]);
        assert!(wait_until(&|| whole_text(&view) == "x = 1\nhel", 3), "{:?}", whole_text(&view));

        // Narrowed letter by letter, and wider again after a backspace.
        type_at_end(&view, "p");
        assert!(wait_until(&|| suggested(&view).0 == ["helper", "helper_two"], 5));
        xdo(&["key", "BackSpace"]);
        assert!(wait_until(&|| suggested(&view).0.len() == 3, 5), "{:?}", suggested(&view));
        xdo(&["key", "Tab"]);
        assert!(wait_until(&|| whole_text(&view) == "x = 1\nhelium", 3), "{:?}", whole_text(&view));

        // Opened anew, it is as high as it needs to be.
        type_at_end(&view, "\nh");
        assert!(wait_until(&|| suggested(&view).0.len() == 3 && suggest_fits(&view), 5), "cut off");
        // A click, after the pointer rested there.
        type_at_end(&view, "el");
        assert!(wait_until(&|| suggested(&view).0.len() == 3, 5));
        let popup = suggest_popup(&view).unwrap();
        let row = widgets(&popup)
            .into_iter()
            .find(|w| w.downcast_ref::<gtk4::Label>().is_some_and(|l| l.label() == "helper_two"))
            .unwrap();
        let at = window_point(&h, &row);
        xdo(&["mousemove", "--window", &h.window, &at.0.to_string(), &at.1.to_string()]);
        pump(150);
        xdo(&["click", "1"]);
        assert!(
            wait_until(&|| whole_text(&view).ends_with("\nhelper_two"), 3),
            "{:?}",
            whole_text(&view)
        );

        // Esc closes the list and nothing else.
        type_at_end(&view, "\nhel");
        assert!(wait_until(&|| suggest_popup(&view).is_some(), 5));
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
        assert!(whole_text(&view).ends_with("\nhel") && view.has_focus());
        // Ctrl+Space brings it back; moving away closes it.
        xdo(&["key", "ctrl+space"]);
        assert!(wait_until(&|| suggest_popup(&view).is_some(), 5), "Ctrl+Space");
        xdo(&["key", "Home"]);
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
    });
}

#[test]
fn suggest_after_a_dot_and_details() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-dot");
        let (_repo, page) = suggest_project(&h, "dot", &[("main.py", "/* 😀é */ obj")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, ".");
        assert!(wait_until(&|| suggested(&view).0 == ["alpha", "beta"], 8), "{:?}", suggested(&view));
        let docs = |text: &str| suggest_popup(&view).is_some_and(|p| label_texts(&p).iter().any(|l| l == text));
        pump(300);
        assert!(!docs("About alpha."), "only when asked");
        xdo(&["key", "ctrl+space"]);
        assert!(wait_until(&|| docs("About alpha.") && docs("function alpha()"), 5));
        screenshot(&h.app.window, "suggest-details");
        xdo(&["key", "Down"]);
        assert!(wait_until(&|| docs("About beta."), 5));
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| whole_text(&view) == "/* 😀é */ obj.beta", 3),
            "{:?}",
            whole_text(&view)
        );
        type_at_end(&view, ".");
        assert!(wait_until(&|| docs("About alpha."), 5), "stays as left");
        xdo(&["key", "ctrl+space"]);
        assert!(wait_until(&|| !docs("About alpha."), 3));
        assert_eq!(suggested(&view).0, ["alpha", "beta"], "the list is still there");
    });
}

#[test]
fn suggest_keeps_enter_and_tab() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-keys");
        let term = h.app.inner.borrow().panes.values().next().unwrap().term.clone();
        let screen = || term.text_format(vte4::Format::Text).unwrap_or_default().to_string();
        assert!(wait_until(&|| !screen().trim().is_empty(), 8));
        h.point(&term);
        xdo(&["click", "1"]);
        xdo(&["type", "cat -v\n"]);
        pump(500);
        xdo(&["key", "ctrl+space"]);
        assert!(wait_until(&|| screen().contains("^@"), 5), "{}", screen());
        xdo(&["key", "ctrl+c"]);

        let (_repo, page) = suggest_project(&h, "keys", &[("main.py", "")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "helium");
        pump(1500);
        assert!(suggest_popup(&view).is_none(), "{:?}", suggested(&view));
        xdo(&["key", "Return"]);
        xdo(&["key", "Tab"]);
        assert!(wait_until(&|| whole_text(&view) == "helium\n\t", 3), "{:?}", whole_text(&view));
    });
}

#[test]
fn suggest_not_everywhere() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-where");
        let (repo, page) = suggest_project(
            &h,
            "where",
            &[
                ("main.py", "x = 1\n"),
                ("notes.md", "helper helium\n"),
                ("plain.txt", "helper helium\n"),
            ],
        );
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "hel");
        assert!(wait_until(&|| suggest_popup(&view).is_some(), 8));
        let typed = |text: &str| {
            view.buffer().set_text("x = 1\n");
            pump(50);
            type_at_end(&view, text);
            pump(500);
            suggested(&view).0
        };
        for none in ["# hel", "x # hel", "\"hel", "\"\"\"\nhel", "12", "12."] {
            assert_eq!(typed(none), Vec::<String>::new(), "{none:?}");
        }
        for some in ["f\"{hel", "\"a\" + hel", "# a\nhel", "(hel"] {
            assert_eq!(typed(some).len(), 3, "{some:?}");
        }
        // Pasted text is not typing.
        view.buffer().set_text("hel");
        pump(400);
        assert!(suggest_popup(&view).is_none());
        // Read-only, as a library file is.
        view.buffer().set_text("x = 1\nhel");
        view.set_editable(false);
        type_at_end(&view, "");
        xdo(&["key", "ctrl+space"]);
        pump(500);
        assert!(suggest_popup(&view).is_none());
        view.set_editable(true);
        h.app.inner.borrow_mut().config.editor.suggestions = false;
        h.app.apply_config();
        assert_eq!(typed("hel"), Vec::<String>::new(), "switched off");
        h.app.inner.borrow_mut().config.editor.suggestions = true;
        h.app.apply_config();
        assert_eq!(typed("hel").len(), 3);
        xdo(&["key", "Escape"]);

        for name in ["notes.md", "plain.txt"] {
            open_from_explorer(&h, &page, name);
            let view = shown_editor(&page).unwrap();
            type_at_end(&view, "hel");
            pump(400);
            assert!(suggest_popup(&view).is_none(), "{name}");
        }
        std::fs::write(repo.join("lib.py"), format!("{SUGGEST_LIB}\nx = 1\n")).unwrap();
        h.app.open_changes(&repo.join("lib.py"), false).unwrap();
        pump(800);
        let view = named_widget(&shown_doc(&page), "diff-right").downcast::<gtk4::TextView>().unwrap();
        type_at_end(&view, "hel");
        pump(500);
        assert!(whole_text(&view).ends_with("hel") && suggest_popup(&view).is_none(), "a diff tab");
    });
}

#[test]
fn suggest_words_in_other_languages() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-words");
        let text = "fn main() {\n    let settings = read_settings();\n    /* é😀 */ ";
        let (_repo, page) = suggest_project(&h, "words", &[("main.rs", text)]);
        open_from_explorer(&h, &page, "main.rs");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "se");
        assert!(
            wait_until(&|| suggested(&view).0 == ["settings", "read_settings"], 5),
            "{:?}",
            suggested(&view)
        );
        screenshot(&h.app.window, "suggest-words");
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| whole_text(&view) == format!("{text}settings"), 3),
            "{:?}",
            whole_text(&view)
        );
        // In the middle of a name: what follows is not doubled.
        let buffer = view.buffer();
        buffer.set_text(&format!("{text}ings"));
        put_cursor(&view, "ings", 2);
        type_keys(&h, "sett");
        assert!(wait_until(&|| suggest_popup(&view).is_some(), 5));
        xdo(&["key", "Tab"]);
        assert!(
            wait_until(&|| whole_text(&view) == format!("{text}settings"), 3),
            "{:?}",
            whole_text(&view)
        );
        let cursor = || buffer.iter_at_mark(&buffer.get_insert()).offset();
        assert!(wait_until(&|| cursor() == buffer.char_count(), 3), "after the name: {}", cursor());
        assert_eq!(whole_text(&view), format!("{text}settings"));
        // Nothing after a dot alone.
        type_keys(&h, ".");
        pump(400);
        assert!(suggest_popup(&view).is_none());
    });
}

#[test]
fn suggest_survives_slow_answers() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        std::env::set_var("FAKE_LSP_DELAY", "1000");
        let h = Harness::new("suggest-slow");
        let (_repo, page) = suggest_project(&h, "slow", &[("main.py", "x = 1\n")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "helper");
        assert_eq!(whole_text(&view), "x = 1\nhelper");
        assert!(
            wait_until(&|| suggested(&view).0 == ["helper", "helper_two"], 8),
            "{:?}",
            suggested(&view)
        );
        pump(1500);
        assert_eq!(whole_text(&view), "x = 1\nhelper");
        // A new line while an answer is on its way: it must not land there.
        type_at_end(&view, "\nhel");
        type_at_end(&view, " = 2\n");
        pump(3500);
        assert!(suggest_popup(&view).is_none(), "{:?}", suggested(&view));
        assert_eq!(whole_text(&view), "x = 1\nhelper\nhel = 2\n");
        type_at_end(&view, "hel");
        h.app.run_action("close-pane");
        pump(2500);
        std::env::remove_var("FAKE_LSP_DELAY");
    });
}

#[test]
fn suggest_with_autosave_and_agents() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-disk");
        let (repo, page) = suggest_project(&h, "disk", &[("main.py", "x = 1\n")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "hel");
        assert!(wait_until(&|| suggested(&view).0.len() == 3, 8));
        let file = repo.join("main.py");
        assert!(
            wait_until(&|| std::fs::read_to_string(&file).unwrap() == "x = 1\nhel", 6),
            "autosave"
        );
        pump(300);
        assert_eq!(suggested(&view).0.len(), 3, "the list stays open");
        std::fs::write(&file, "# an agent's\nnew = 2\n").unwrap();
        assert!(wait_until(&|| whole_text(&view) == "# an agent's\nnew = 2\n", 6));
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
        xdo(&["key", "Return"]);
        pump(300);
        assert!(!whole_text(&view).contains("helium"), "{:?}", whole_text(&view));
    });
}

#[test]
fn suggest_long_list_scrolls() {
    if !have_input() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-long");
        let names: String = (10..60).map(|i| format!("let name_{i} = {i};\n")).collect();
        let (_repo, page) = suggest_project(&h, "long", &[("main.rs", &names)]);
        open_from_explorer(&h, &page, "main.rs");
        let view = shown_editor(&page).unwrap();
        type_at_end(&view, "na");
        assert!(
            wait_until(&|| suggested(&view).0.len() == 9 && suggest_fits(&view), 5),
            "{:?}",
            suggested(&view)
        );
        assert_eq!(suggested(&view).0[0], "name_10");
        let at = window_point(&h, &suggest_popup(&view).unwrap());
        xdo(&["mousemove", "--window", &h.window, &at.0.to_string(), &at.1.to_string()]);
        pump(300);
        xdo(&["click", "5"]);
        assert!(
            wait_until(&|| suggested(&view).0.first().is_some_and(|n| n != "name_10"), 3),
            "{:?}",
            suggested(&view)
        );
        xdo(&["key", "Next"]);
        let moved = || !["", "name_10"].contains(&suggested(&view).1.as_str());
        assert!(wait_until(&moved, 3), "Page Down");
        let chosen = suggested(&view).1;
        xdo(&["key", "Return"]);
        assert!(wait_until(&|| whole_text(&view).ends_with(&format!(";\n{chosen}")), 3), "{chosen}");
    });
}

/// No language server is installed, and `npm` is this script.
fn suggest_without_server(h: &Harness, npm: &str) {
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap());
    assert!(data.starts_with(std::env::temp_dir()), "never the real one");
    let _ = std::fs::remove_dir_all(data.join("oxishell/language-servers"));
    let bin = h.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(bin.join("npm"), npm).unwrap();
    std::fs::set_permissions(bin.join("npm"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(bin.join("fake-lsp.js"), include_str!("fixtures/fake-lsp.js")).unwrap();
    // Found before the real one, which must never run here.
    let path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));
}

const NPM_WORKS: &str =
    "#!/bin/sh\nsleep 1\nmkdir -p node_modules/pyright\ncp \"${0%/*}/fake-lsp.js\" node_modules/pyright/langserver.index.js\n";

fn setup_bar(page: &gtk4::Widget) -> Option<gtk4::Widget> {
    widgets(page)
        .into_iter()
        .find(|w| w.widget_name() == "suggest-setup" && w.is_mapped())
}

/// The texts of the bar's buttons on screen.
fn setup_buttons(page: &gtk4::Widget) -> Vec<String> {
    let Some(bar) = setup_bar(page) else { return Vec::new() };
    let buttons = widgets(&bar).into_iter().filter(|w| w.is_mapped());
    buttons
        .filter_map(|w| w.downcast::<gtk4::Button>().ok())
        .filter_map(|b| b.label().map(|l| l.to_string()))
        .collect()
}

fn press_setup(h: &Harness, page: &gtk4::Widget, label: &str) {
    let bar = setup_bar(page).expect("the bar");
    let button = widgets(&bar)
        .into_iter()
        .find(|w| {
            w.downcast_ref::<gtk4::Button>()
                .is_some_and(|b| b.label().as_deref() == Some(label))
        })
        .unwrap();
    click_widget(h, &button);
}

#[test]
fn suggest_setup_downloads() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-get");
        let text = "helper_local = 1\n";
        let (_repo, page) = suggest_project(&h, "get", &[("main.py", text), ("other.py", "x = 1\n")]);
        suggest_without_server(&h, NPM_WORKS);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        pump(500);
        assert!(setup_bar(&page).is_none(), "not before typing");
        type_at_end(&view, "hel");
        assert!(wait_until(&|| setup_bar(&page).is_some(), 5));
        assert!(wait_until(&|| suggested(&view).0 == ["helper_local"], 5), "{:?}", suggested(&view));
        assert_eq!(setup_buttons(&page), ["Download", "Not now"]);
        let texts = label_texts(&setup_bar(&page).unwrap()).concat();
        assert!(
            texts.contains("Suggestions for Python need Pyright") && texts.contains("npm"),
            "{texts}"
        );
        assert!(view.has_focus());
        screenshot(&h.app.window, "suggest-setup");
        press_setup(&h, &page, "Download");
        assert!(wait_until(
            &|| setup_bar(&page).is_some_and(|b| label_texts(&b).concat().contains("Downloading")),
            3
        ));
        assert_eq!(setup_buttons(&page), Vec::<String>::new());
        assert!(wait_until(&|| setup_bar(&page).is_none(), 8), "gone when done");
        type_at_end(&view, "\nhel");
        assert!(
            wait_until(&|| suggested(&view).0.contains(&"helium".into()), 8),
            "{:?}",
            suggested(&view)
        );
        assert!(setup_bar(&page).is_none());
    });
}

#[test]
fn suggest_setup_not_now_and_failures() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-later");
        let files = [("main.py", "x = 1\n"), ("other.py", "y = 1\n"), ("app.js", "let z = 1;\n")];
        let (_repo, page) = suggest_project(&h, "later", &files);
        suggest_without_server(&h, "#!/bin/sh\necho 'npm error network ENOTFOUND' >&2\nexit 1\n");
        open_from_explorer(&h, &page, "main.py");
        type_at_end(&shown_editor(&page).unwrap(), "a");
        assert!(wait_until(&|| setup_bar(&page).is_some(), 5));
        press_setup(&h, &page, "Download");
        // Offline: said so, and it can be tried again.
        let toast = || label_texts(&h.app.window).iter().any(|l| l.contains("reach the npm registry"));
        assert!(wait_until(&toast, 6));
        assert!(wait_until(&|| setup_buttons(&page) == ["Download", "Not now"], 3));
        press_setup(&h, &page, "Not now");
        assert!(wait_until(&|| setup_bar(&page).is_none(), 3));
        type_at_end(&shown_editor(&page).unwrap(), "b");
        open_from_explorer(&h, &page, "other.py");
        type_at_end(&shown_editor(&page).unwrap(), "a");
        pump(700);
        assert!(setup_bar(&page).is_none(), "in no Python tab");
        open_from_explorer(&h, &page, "app.js");
        type_at_end(&shown_editor(&page).unwrap(), "a");
        assert!(wait_until(&|| setup_bar(&page).is_some(), 5), "JavaScript still asks");
        assert!(label_texts(&setup_bar(&page).unwrap()).concat().contains("TypeScript"));
    });
}

/// The fake server in the place of TypeScript's.
fn install_fake_typescript() {
    use std::os::unix::fs::PermissionsExt;
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap());
    let lock = include_str!("../src/lsp/locks/typescript/package.json");
    let version = lock.split("\"typescript\": \"").nth(1).unwrap().split('"').next().unwrap();
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let dir = data.join(format!(
        "oxishell/language-servers/typescript-{version}/node_modules/@typescript/typescript-linux-{arch}/lib"
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!("#!/usr/bin/env node\n{}", include_str!("fixtures/fake-lsp.js"));
    std::fs::write(dir.join("tsc"), script).unwrap();
    std::fs::set_permissions(dir.join("tsc"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn suggest_leaves_finished_names_alone() {
    if !suggest_ready() {
        return;
    }
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-finished");
        let (_repo, page) = suggest_project(&h, "finished", &[("main.py", "if x:\n    y = 1\n")]);
        open_from_explorer(&h, &page, "main.py");
        let view = shown_editor(&page).unwrap();
        let start = whole_text(&view);
        type_at_end(&view, "helper");
        assert!(
            wait_until(&|| suggested(&view).0 == ["helper", "helper_two"], 8),
            "{:?}",
            suggested(&view)
        );
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| whole_text(&view) == format!("{start}helper\n"), 3),
            "{:?}",
            whole_text(&view)
        );
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
        // Another row is still inserted.
        type_at_end(&view, "helper");
        assert!(wait_until(&|| suggested(&view).0.len() == 2, 5));
        xdo(&["key", "Down"]);
        assert!(wait_until(&|| suggested(&view).1 == "helper_two", 3));
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| whole_text(&view) == format!("{start}helper\nhelper_two"), 3),
            "{:?}",
            whole_text(&view)
        );

        // Esc closes the list, and only the next one ends Dim outside block.
        view.buffer().set_text("import os\nif x:\n    hel\n");
        pump(300);
        let buffer = view.buffer();
        buffer.place_cursor(&buffer.iter_at_line_offset(2, 7).unwrap());
        view.grab_focus();
        pump(100);
        let dim = code_colours(&h).2;
        let dimmed = || colour_of(&view, "import", 0) == dim;
        xdo(&["key", "shift+F8"]);
        assert!(wait_until(&dimmed, 3), "all but the block");
        xdo(&["key", "ctrl+space"]);
        assert!(wait_until(&|| suggest_popup(&view).is_some(), 5));
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| suggest_popup(&view).is_none(), 3));
        pump(200);
        assert!(dimmed(), "still dimmed");
        xdo(&["key", "Escape"]);
        assert!(wait_until(&|| !dimmed(), 3));
    });
}

#[test]
fn suggest_dollar_names_and_vowel_signs() {
    if !suggest_ready() {
        return;
    }
    install_fake_typescript();
    gtk4::test_synced(|| {
        let h = Harness::new("suggest-dollar");
        let js = "function $form() {}\nfunction form() {}\nfunction console() {}\nfunction a$bar() {}\n";
        let files = [("app.js", js), ("page.html", "<p>किताब</p>\n<p>")];
        let (_repo, page) = suggest_project(&h, "dollar", &files);
        open_from_explorer(&h, &page, "app.js");
        let view = shown_editor(&page).unwrap();
        for (typed, name) in [("$fo", "$form"), ("a$b", "a$bar"), ("con", "console")] {
            view.buffer().set_text(js);
            pump(50);
            type_at_end(&view, typed);
            assert!(wait_until(&|| suggested(&view).0 == [name], 8), "{typed}: {:?}", suggested(&view));
            xdo(&["key", "Return"]);
            assert!(
                wait_until(&|| whole_text(&view) == format!("{js}{name}"), 3),
                "{:?}",
                whole_text(&view)
            );
        }
        open_from_explorer(&h, &page, "page.html");
        let view = shown_editor(&page).unwrap();
        let start = whole_text(&view);
        let buffer = view.buffer();
        buffer.place_cursor(&buffer.end_iter());
        view.grab_focus();
        buffer.insert_interactive_at_cursor("कित", true);
        pump(400);
        if suggest_popup(&view).is_none() {
            xdo(&["key", "ctrl+space"]);
        }
        assert!(wait_until(&|| suggested(&view).0 == ["किताब"], 5), "{:?}", suggested(&view));
        xdo(&["key", "Return"]);
        assert!(
            wait_until(&|| whole_text(&view) == format!("{start}किताब"), 3),
            "{:?}",
            whole_text(&view)
        );
    });
}
