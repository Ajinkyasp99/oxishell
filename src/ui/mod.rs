//! GTK4/libadwaita front end. The model in `crate::model` is the source of
//! truth; widgets are (re)built from it.

mod activity;
mod agent_status;
mod blocks;
mod chips;
mod code_colours;
mod code_nav;
mod code_suggest;
mod code_view;
pub mod compose_ui;
mod corner_resize;
mod desktop_notify;
mod dialogs;
mod diff_view;
mod edge_reveal;
mod editor;
mod file_icons;
mod file_tree;
mod file_view;
mod fonts;
mod history_panel;
mod icons;
mod ipc_handler;
mod island;
mod launcher;
mod links;
mod meta_worker;
mod motion;
mod pane;
mod project_files;
mod scm_panel;
mod scroll;
mod settings;
mod sidebar;
mod slide;
mod suggest;
mod system_status;
mod tab_strip;
mod tabs;
mod themes;
pub mod tokens;
mod updates;
mod usage_footer;
#[cfg(target_os = "linux")]
pub mod vte_fix;
mod zoom;

use crate::agents::{AgentState, HookEvent};
use crate::config::Config;
use crate::model::{AppState, Direction, Node, Orient, PaneClosed, PaneId, TabId, WorkspaceId};
use crate::notify::{Kind, NotificationCenter};
use crate::session::{PaneSnapshot, Snapshot};
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, Orientation};
use libadwaita as adw;
use pane::Pane;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use vte4::prelude::*;

pub struct Inner {
    pub state: AppState,
    pub config: Config,
    pub notes: NotificationCenter,
    pub panes: HashMap<PaneId, Pane>,
    pub pages: HashMap<WorkspaceId, gtk4::Box>,
    pub keymap: HashMap<(u32, gdk::ModifierType), String>,
    pub font_scale: f64,
    /// The resolved theme (see `crate::theme`).
    pub theme: crate::theme::Theme,
    /// Shell history for suggestions (newest first) plus commands typed this session.
    pub history: crate::history::History,
}

pub struct App {
    pub app: adw::Application,
    pub window: adw::ApplicationWindow,
    pub stack: gtk4::Stack,
    pub sidebar_list: gtk4::ListBox,
    /// The sidebar's "Workspaces" heading (fold, unread count, new workspace).
    sidebar_section: sidebar::Section,
    sidebar_rows: RefCell<HashMap<WorkspaceId, sidebar::Row>>,
    /// Tab bar of each workspace, rebuilt with its layout.
    tab_bars: RefCell<HashMap<WorkspaceId, tabs::TabBar>>,
    file_panels: RefCell<HashMap<WorkspaceId, Rc<project_files::Panel>>>,
    pub usage_footer: usage_footer::Footer,
    /// CPU / memory strip in the status bar; paused while the window is hidden.
    system_status: system_status::SystemStatus,
    /// The main window is minimized or suspended (see `window_hidden`).
    hidden: Cell<bool>,
    pub split: gtk4::Paned,
    /// "Ln 12, Col 4 · Rust" while an editor tab is on screen.
    pub editor_position: gtk4::Label,
    pub toasts: adw::ToastOverlay,
    /// Owns the notifications popover; it is the island's button.
    pub notif_button: gtk4::MenuButton,
    /// Header capsule: workspace name, agent state, flashes, unread count.
    pub island: island::Island,
    /// Workspace name drawn faintly in the middle of the terminal area.
    pub watermark: gtk4::Label,
    /// Header buttons that auto-hide until the pointer reaches the header.
    pub edge: Rc<edge_reveal::EdgeReveal>,
    /// Desktop (OS) notifications with sound; see `desktop_notify`.
    pub desktop: Rc<desktop_notify::Desktop>,
    /// Generated CSS for the current theme (whole-window colours, gradients).
    pub theme_css: gtk4::CssProvider,
    /// Sizes of the editor and diff tabs and the side panels (`zoom::css`).
    zoom_css: gtk4::CssProvider,
    /// The sidebar width the user chose. A zoomed sidebar can need more; this is
    /// what it goes back to.
    sidebar_width: Cell<i32>,
    /// Go to definition: language servers and the way back.
    code_nav: code_nav::CodeNav,
    /// The "new version available" toast, once shown (see `updates`).
    pub update_notice: RefCell<Option<adw::Toast>>,
    /// Everything under the header: the app ("app") or Settings ("settings").
    pub body: gtk4::Stack,
    /// The Settings view while it is open.
    settings_view: RefCell<Option<Rc<settings::View>>>,
    pub inner: RefCell<Inner>,
    pub meta_tx: std::sync::mpsc::Sender<meta_worker::Job>,
    suppress_select: Cell<bool>,
    /// Pane whose drag handle is being dragged (see `pane::attach_swap_dnd`).
    pub dragging_pane: Cell<Option<PaneId>>,
    save_pending: Cell<bool>,
    /// Crash notification id -> (pane, service) for its Restart button.
    /// Desktop notification id -> (pane, stack id, service) its Restart button is for.
    compose_restarts: RefCell<HashMap<u64, (PaneId, u64, String)>>,
    quitting: Cell<bool>,
}

pub type AppRc = Rc<App>;

/// Queue work once for the next idle, even if several signals request it.
fn once_per_idle(callback: impl Fn() + 'static) -> impl Fn() + Clone {
    let pending = Rc::new(Cell::new(false));
    let callback = Rc::new(callback);
    move || {
        if pending.replace(true) {
            return;
        }
        let pending = pending.clone();
        let callback = callback.clone();
        glib::idle_add_local_once(move || {
            pending.set(false);
            callback();
        });
    }
}

/// The primary shortcut modifier: Command on macOS, Ctrl elsewhere.
pub fn primary_mask() -> gdk::ModifierType {
    if cfg!(target_os = "macos") {
        gdk::ModifierType::META_MASK
    } else {
        gdk::ModifierType::CONTROL_MASK
    }
}

/// The window is suspended (GTK >= 4.12) or its toplevel surface is minimized.
fn window_hidden(w: &gtk4::Window) -> bool {
    w.is_suspended()
        || w.surface()
            .and_then(|s| s.downcast::<gdk::Toplevel>().ok())
            .is_some_and(|t| t.state().contains(gdk::ToplevelState::MINIMIZED))
}

/// Length of the `.focus-flash` animation in style.css.
const FOCUS_FLASH_MS: u64 = 1500;

/// Below this window width the sidebar is hidden automatically.
const NARROW_WIDTH: i32 = 640;

/// Entry point used by `main`: activate builds the window once.
pub fn run() -> glib::ExitCode {
    // Before any terminal draws: VTE 0.76 would otherwise crash ~30 s after a
    // zoom, font change or pane close (see vte_fix). The patch is ELF-only;
    // macOS builds need VTE >= 0.78, which has the upstream fix.
    #[cfg(target_os = "linux")]
    vte_fix::install();
    // Register before GTK creates its first Pango font map. Build surfaces errors.
    let _ = fonts::register();
    let mut flags = gio::ApplicationFlags::empty();
    if std::env::var_os("OXISHELL_NON_UNIQUE").is_some() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(crate::APP_ID).flags(flags).build();
    let holder: Rc<RefCell<Option<AppRc>>> = Rc::new(RefCell::new(None));
    app.connect_activate(move |gapp| {
        if let Some(existing) = holder.borrow().as_ref() {
            existing.window.present();
            return;
        }
        let a = App::build(gapp);
        *holder.borrow_mut() = Some(a);
    });
    app.run_with_args::<&str>(&[])
}

/// Kept for the Phase 1 entry point signature.
pub fn build_window(app: &adw::Application) {
    App::build(app);
}

impl App {
    pub fn build(gapp: &adw::Application) -> AppRc {
        let font_err = fonts::register().err();
        let (config, config_err) = Config::load_from(&Config::path());

        // A missing bundled icon falls back to a theme icon; not worth a toast.
        if let Err(e) = icons::register(&gdk::Display::default().expect("display")) {
            eprintln!("oxishell: bundled icons unavailable: {e}");
        }

        motion::follow_os();
        let css = gtk4::CssProvider::new();
        css.load_from_string(&tokens::stylesheet());
        gtk4::style_context_add_provider_for_display(
            &gdk::Display::default().expect("display"),
            &css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        // Generated per-theme CSS sits above the static stylesheet.
        let theme_css = gtk4::CssProvider::new();
        gtk4::style_context_add_provider_for_display(
            &gdk::Display::default().expect("display"),
            &theme_css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
        let zoom_css = gtk4::CssProvider::new();
        zoom_css.load_from_string(&zoom::css(1.0));
        gtk4::style_context_add_provider_for_display(
            &gdk::Display::default().expect("display"),
            &zoom_css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );

        // Header bar
        let header = adw::HeaderBar::new();
        header.add_css_class("oxi-header");
        let island = island::Island::new();
        header.set_title_widget(Some(&island.button));
        // Window controls always sit on the right, whatever the desktop's
        // layout; on macOS on the left, as in every Mac app.
        header.set_decoration_layout(Some(if cfg!(target_os = "macos") {
            "close,minimize,maximize:"
        } else {
            ":minimize,maximize,close"
        }));
        let sidebar_btn = gtk4::Button::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text(crate::config::with_shortcut("Toggle sidebar", "toggle-sidebar"))
            .build();
        sidebar_btn.set_action_name(Some("app.toggle-sidebar"));
        let new_ws = gtk4::Button::builder()
            .icon_name("tab-new-symbolic")
            .tooltip_text(crate::config::with_shortcut("New workspace", "new-workspace"))
            .action_name("app.new-workspace")
            .build();
        let split_r = gtk4::Button::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text(crate::config::with_shortcut("Split right", "split-right"))
            .action_name("app.split-right")
            .build();
        let split_d = gtk4::Button::builder()
            .icon_name("view-paged-symbolic")
            .tooltip_text(crate::config::with_shortcut("Split down", "split-down"))
            .action_name("app.split-down")
            .build();
        let explorer = gtk4::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text(crate::config::with_shortcut("Explore Project", "explore-project"))
            .action_name("app.explore-project")
            .build();

        let menu = gio::Menu::new();
        menu.append(Some("Open Folder…"), Some("app.open-folder"));
        menu.append(Some("Command Palette"), Some("app.command-palette"));
        menu.append(Some("Explore Project"), Some("app.explore-project"));
        menu.append(Some("Search Scrollback"), Some("app.search"));
        menu.append(Some("Settings"), Some("app.settings"));
        menu.append(Some("Keyboard Shortcuts"), Some("app.show-shortcuts"));
        menu.append(Some("About oxishell"), Some("app.about"));
        let menu_btn = gtk4::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&menu)
            .tooltip_text("Main menu")
            .build();

        // Notifications open from the island; there is no separate bell.
        let notif_button = island.button.clone();

        // Everything but the window controls can slide away (auto-hide setting).
        let edge = edge_reveal::EdgeReveal::new(
            &header,
            &[sidebar_btn.upcast_ref(), new_ws.upcast_ref()],
            &[
                split_r.upcast_ref(),
                split_d.upcast_ref(),
                explorer.upcast_ref(),
                menu_btn.upcast_ref(),
            ],
            vec![menu_btn.clone()],
        );

        // Sidebar
        let sidebar_box = gtk4::Box::new(Orientation::Vertical, 0);
        sidebar_box.add_css_class("sidebar-pane");
        let sidebar_list = gtk4::ListBox::new();
        sidebar_list.add_css_class("ws-list");
        sidebar_list.set_selection_mode(gtk4::SelectionMode::Single);
        let sidebar_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&sidebar_list)
            .build();
        let (sidebar_section, sidebar_fold) = sidebar::Section::new(&sidebar_scroll);
        sidebar_box.append(&sidebar_section.search);
        sidebar_box.append(&sidebar_section.root);
        sidebar_box.append(&sidebar_fold);
        let (usage_footer, usage_rx) = usage_footer::Footer::new();

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        // Workspaces switch at once. A crossfade was measured at about 7 MB more
        // memory with 5 workspaces (GTK keeps rendered copies of each page's
        // terminals), over the memory budget for this polish.
        stack.set_transition_type(gtk4::StackTransitionType::None);
        // Size to the visible workspace only, not the largest hidden one.
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);

        // Faint workspace name centred behind the terminals; never takes input.
        let watermark = gtk4::Label::builder()
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .justify(gtk4::Justification::Center)
            .can_target(false)
            .can_focus(false)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        watermark.add_css_class("ws-watermark");
        let split = gtk4::Paned::new(Orientation::Horizontal);
        // The sidebar fades in and out; once faded out it leaves the split.
        let sidebar_reveal = gtk4::Revealer::builder()
            .child(&sidebar_box)
            .visible(config.appearance.sidebar_visible)
            .reveal_child(config.appearance.sidebar_visible)
            .build();
        motion::reveal(&sidebar_reveal, gtk4::RevealerTransitionType::Crossfade);
        sidebar_reveal.connect_child_revealed_notify(|r| {
            if !r.reveals_child() && !r.is_child_revealed() {
                r.set_visible(false);
            }
        });
        split.set_start_child(Some(&sidebar_reveal));
        split.set_end_child(Some(&stack));
        split.set_shrink_start_child(false);
        split.set_resize_start_child(false);
        let sidebar_width = config.appearance.sidebar_width;
        split.set_position(sidebar_width);
        split.set_vexpand(true);

        let system_status = system_status::new();
        let status_bar = gtk4::Box::new(Orientation::Horizontal, 12);
        status_bar.add_css_class("statusbar");
        // Agent usage first, as in the reference: "Used ✳ 32% ◎ 41%".
        status_bar.append(&usage_footer.button);
        let editor_position = gtk4::Label::new(None);
        editor_position.add_css_class("dim-label");
        editor_position.add_css_class("status-position");
        editor_position.set_widget_name("status-position");
        editor_position.set_visible(false);
        let right_status = gtk4::Box::new(Orientation::Horizontal, 12);
        right_status.set_hexpand(true);
        right_status.set_halign(gtk4::Align::End);
        right_status.append(&editor_position);
        right_status.append(&system_status.root);
        status_bar.append(&right_status);

        // Settings takes the place of the sidebar, terminals and status bar.
        let app_body = gtk4::Box::new(Orientation::Vertical, 0);
        app_body.append(&split);
        app_body.append(&status_bar);
        let body = gtk4::Stack::new();
        body.set_transition_type(gtk4::StackTransitionType::Crossfade);
        body.set_transition_duration(motion::NORMAL_MS);
        body.set_vexpand(true);
        body.add_named(&app_body, Some("app"));
        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("oxishell-root");
        root.append(&header);
        root.append(&body);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&root));

        let window = adw::ApplicationWindow::builder()
            .application(gapp)
            .title("oxishell")
            .default_width(1200)
            .default_height(760)
            .width_request(480)
            .height_request(320)
            .content(&toasts)
            .build();
        // Target for a see-through background (Settings → Background opacity).
        window.add_css_class("oxishell-window");

        // Optional initial size, e.g. OXISHELL_GEOMETRY=900x600.
        if let Some((w, h)) = std::env::var("OXISHELL_GEOMETRY").ok().and_then(|g| {
            let (w, h) = g.split_once('x')?;
            Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?))
        }) {
            window.set_default_size(w.max(480), h.max(320));
        }

        let (meta_tx, meta_rx) = meta_worker::spawn();

        let app = Rc::new(App {
            app: gapp.clone(),
            window,
            stack,
            sidebar_list,
            sidebar_section,
            sidebar_rows: RefCell::new(HashMap::new()),
            tab_bars: RefCell::new(HashMap::new()),
            file_panels: RefCell::new(HashMap::new()),
            usage_footer,
            system_status,
            hidden: Cell::new(false),
            split,
            editor_position,
            toasts,
            notif_button,
            island,
            watermark,
            edge,
            desktop: desktop_notify::Desktop::new(gapp),
            theme_css,
            zoom_css,
            sidebar_width: Cell::new(sidebar_width),
            code_nav: code_nav::CodeNav::default(),
            update_notice: RefCell::new(None),
            body,
            settings_view: RefCell::new(None),
            inner: RefCell::new(Inner {
                state: AppState::default(),
                config,
                notes: NotificationCenter::default(),
                panes: HashMap::new(),
                pages: HashMap::new(),
                keymap: HashMap::new(),
                font_scale: 1.0,
                theme: crate::theme::default_theme(true),
                history: crate::history::History::load(&crate::paths::home()),
            }),
            meta_tx,
            suppress_select: Cell::new(false),
            dragging_pane: Cell::new(None),
            save_pending: Cell::new(false),
            quitting: Cell::new(false),
            compose_restarts: RefCell::default(),
        });

        zoom::attach_scroll(&app, &sidebar_box);
        {
            let w = Rc::downgrade(&app);
            app.split.connect_position_notify(move |split| {
                let (Some(a), Some(sidebar)) = (w.upgrade(), split.start_child()) else {
                    return;
                };
                let now = split.position();
                // At its minimum it may have been pushed wider, not dragged.
                let pushed = now <= sidebar.measure(Orientation::Horizontal, -1).0;
                a.sidebar_width.set(if pushed { now.min(a.sidebar_width.get()) } else { now });
            });
        }

        // Keep the island and watermark in sync with the visible workspace.
        {
            let w = Rc::downgrade(&app);
            app.stack.connect_visible_child_name_notify(move |_| {
                if let Some(a) = w.upgrade() {
                    a.sync_island();
                }
            });
        }

        {
            // Hide the sidebar automatically in very narrow windows (not persisted).
            let w = Rc::downgrade(&app);
            app.window.connect_default_width_notify(move |_| {
                if let Some(a) = w.upgrade() {
                    a.fit_sidebar_to_width();
                }
            });
            app.fit_sidebar_to_width();
        }
        {
            let w = Rc::downgrade(&app);
            let wa = app.weak();
            app.desktop.set_on_action(move |id, action| {
                if let Some(a) = wa.upgrade() {
                    a.compose_notification_action(id, &action);
                }
            });
            app.desktop.set_on_activate(move |id, token| {
                if let Some(a) = w.upgrade() {
                    if let Some(t) = token {
                        // Lets the window manager raise us for this click.
                        a.window.set_startup_id(&t);
                    }
                    a.open_notification(id);
                }
            });
        }
        app.install_actions();
        app.install_key_handler();
        code_nav::install(&app);
        sidebar::connect(&app);
        dialogs::connect_notifications_popover(&app);
        meta_worker::attach(&app, meta_rx);
        usage_footer::attach(&app, usage_rx);
        app.apply_config();
        updates::attach(&app);

        // Restore or start fresh.
        let restore = app.inner.borrow().config.session.restore;
        let mut restored = false;
        if restore {
            match Snapshot::load(&crate::session::session_path()) {
                Ok(Some(snap)) if !snap.state.workspaces.is_empty() => {
                    app.restore(snap);
                    restored = true;
                }
                Ok(_) => {}
                Err(e) => app.toast(&e),
            }
        }
        if !restored {
            let cwd = std::env::current_dir()
                .ok()
                .filter(|d| d != std::path::Path::new("/"))
                .unwrap_or_else(crate::paths::home);
            let _ = app.new_workspace(None, Some(cwd));
        }
        if let Some(e) = config_err {
            app.toast(&format!("Config error, using defaults: {e}"));
        }
        if let Some(e) = font_err {
            app.toast(&format!("Bundled Hack font unavailable: {e}"));
        }
        let conflicts = app.inner.borrow().config.shortcut_conflicts();
        for (k, actions) in conflicts {
            app.toast(&format!("Shortcut {k} is bound to several actions: {}", actions.join(", ")));
        }

        ipc_handler::start(&app);

        {
            let w = Rc::downgrade(&app);
            app.window.connect_close_request(move |_| {
                if let Some(a) = w.upgrade() {
                    let pending = a
                        .file_panels
                        .borrow()
                        .iter()
                        .find_map(|(wid, panel)| panel.pending_edits().map(|message| (*wid, panel.clone(), message)));
                    if let Some((wid, panel, message)) = pending {
                        let app = a.weak();
                        if !panel.after_autosave(move |_| {
                            if let Some(app) = app.upgrade() {
                                app.window.close();
                            }
                        }) {
                            a.select_workspace(wid);
                            a.toast(message);
                        }
                        return glib::Propagation::Stop;
                    }
                    a.quitting.set(true);
                    a.code_nav.stop();
                    a.desktop.close_all();
                    a.save_session(true);
                    a.shutdown_panes();
                }
                glib::Propagation::Proceed
            });
        }
        {
            // Hidden-window mode: minimized (toplevel state) or suspended (GTK >= 4.12).
            // macOS: whether GDK's macOS backend reports either signal for a window
            // minimized to the Dock is unverified; if neither fires, this is inert there.
            let w = Rc::downgrade(&app);
            app.window.connect_suspended_notify(move |win| {
                if let Some(a) = w.upgrade() {
                    a.set_hidden(window_hidden(win.upcast_ref()));
                }
            });
            let w = Rc::downgrade(&app);
            app.window.connect_realize(move |win| {
                let Some(toplevel) = win.surface().and_then(|s| s.downcast::<gdk::Toplevel>().ok()) else {
                    return;
                };
                let (w, win) = (w.clone(), win.downgrade());
                toplevel.connect_state_notify(move |_| {
                    if let (Some(a), Some(win)) = (w.upgrade(), win.upgrade()) {
                        a.set_hidden(window_hidden(win.upcast_ref()));
                    }
                });
            });
        }
        {
            let w = Rc::downgrade(&app);
            app.window.connect_is_active_notify(move |win| {
                // Pause looping animations (the island pulse) while behind other windows.
                set_class(win, "window-inactive", !win.is_active());
                if let Some(a) = w.upgrade() {
                    if win.is_active() {
                        // The OS motion setting may have changed while away (macOS only).
                        motion::follow_os();
                        // Files may have changed outside oxishell meanwhile.
                        let workspace = a.inner.borrow().state.active;
                        if let Some(panel) = workspace.and_then(|wid| a.file_panels.borrow().get(&wid).cloned()) {
                            panel.refresh_git_if_shown();
                        }
                        // Coming back to the window counts as seeing the focused pane.
                        if let Some(p) = a.focused_pane() {
                            a.mark_read(p);
                        }
                    } else {
                        let workspace = a.inner.borrow().state.active;
                        if let Some(panel) = workspace.and_then(|wid| a.file_panels.borrow().get(&wid).cloned()) {
                            panel.flush_autosave();
                        }
                    }
                }
            });
        }

        // SIGTERM/SIGINT/SIGHUP (logout, `kill`, Ctrl+C in a launching terminal):
        // close gracefully so the session and scrollback are saved.
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let w = Rc::downgrade(&app);
            glib::unix_signal_add_local(sig, move || {
                if let Some(a) = w.upgrade() {
                    a.window.close();
                }
                glib::ControlFlow::Continue
            });
        }

        app.window.present();
        app.refresh();

        if let Some(ms) = std::env::var("OXISHELL_QUIT_AFTER_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            let w = Rc::downgrade(&app);
            glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || {
                if let Some(a) = w.upgrade() {
                    a.window.close();
                }
            });
        }
        app
    }

    pub fn weak(self: &Rc<Self>) -> Weak<App> {
        Rc::downgrade(self)
    }

    pub fn toast(&self, msg: &str) {
        eprintln!("oxishell: {msg}");
        self.toasts.add_toast(
            adw::Toast::builder()
                .title(glib::markup_escape_text(msg).as_str())
                .timeout(6)
                .build(),
        );
    }

    // ---- workspaces ---------------------------------------------------------

    pub fn new_workspace(self: &Rc<Self>, name: Option<&str>, cwd: Option<PathBuf>) -> Result<(WorkspaceId, PaneId), String> {
        let cwd = cwd.filter(|d| d.is_dir()).unwrap_or_else(crate::paths::home);
        let (wid, pid) = self.inner.borrow_mut().state.create_workspace(name).map_err(|e| e.to_string())?;
        self.inner
            .borrow_mut()
            .state
            .workspace_mut(wid)
            .map_err(|e| e.to_string())?
            .project_dir = Some(cwd.clone());
        self.add_page(wid);
        self.create_pane(wid, pid, Some(cwd), None);
        self.rebuild_workspace(wid);
        self.select_workspace(wid);
        self.schedule_save();
        Ok((wid, pid))
    }

    fn add_page(self: &Rc<Self>, wid: WorkspaceId) {
        let page = gtk4::Box::new(Orientation::Vertical, 0);
        page.set_hexpand(true);
        page.set_vexpand(true);
        corner_resize::attach(self, &page, wid);
        let files = project_files::Panel::new(self, wid, &page);
        self.file_panels.borrow_mut().insert(wid, files.clone());
        self.stack.add_named(&files.split, Some(&wid.to_string()));
        self.inner.borrow_mut().pages.insert(wid, page);
    }

    fn remove_page(&self, wid: WorkspaceId) {
        self.inner.borrow_mut().pages.remove(&wid);
        let files = self.file_panels.borrow_mut().remove(&wid);
        if let Some(files) = files {
            self.stack.remove(&files.split);
        }
        self.tab_bars.borrow_mut().remove(&wid);
        self.inner.borrow_mut().notes.forget_workspace(wid);
    }

    pub fn select_workspace(self: &Rc<Self>, wid: WorkspaceId) {
        let focused = {
            let mut i = self.inner.borrow_mut();
            if i.state.select(wid).is_err() {
                return;
            }
            i.state.workspace(wid).map(|w| w.focused())
        };
        self.stack.set_visible_child_name(&wid.to_string());
        if let Some(p) = focused {
            self.refocus(wid, p);
        } else {
            self.refresh();
        }
        // Forced ports: the sidebar is fresh when the user looks at it.
        self.request_meta(true, true);
    }

    /// Open `dir` as a new workspace named after the folder ("shop", then
    /// "shop 2"…). It joins the sidebar group of its git repository.
    /// Open the changes of `path` in a diff tab of the active workspace:
    /// its staged changes (`staged`) or the ones not staged yet. Blocks on
    /// one `git status`.
    pub fn open_changes(self: &Rc<Self>, path: &std::path::Path, staged: bool) -> Result<(), String> {
        let wid = self.inner.borrow().state.active.ok_or("No workspace is open.")?;
        let repo = crate::scm::status(path.parent().unwrap_or(path)).map_err(|e| e.message)?;
        let entry = editor::pick_entry(&repo, path, staged).ok_or("This file has no changes.")?;
        editor::open_diff(self, wid, &entry, &repo.top, editor::Open::Preview, true);
        Ok(())
    }

    pub fn open_folder(self: &Rc<Self>, dir: &std::path::Path) -> Result<WorkspaceId, String> {
        if !dir.is_dir() {
            return Err(format!("Not a folder: {}", dir.display()));
        }
        let base = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::meta::display_path(dir));
        let name = {
            let i = self.inner.borrow();
            crate::model::unique_name(&base, i.state.workspaces.iter().map(|w| w.name.as_str()))
        };
        self.new_workspace(Some(&name), Some(dir.to_path_buf())).map(|(wid, _)| wid)
    }

    /// Open a folder in a new terminal tab of an existing workspace.
    pub fn open_folder_in_tab(self: &Rc<Self>, wid: WorkspaceId, dir: &std::path::Path) -> Result<(TabId, PaneId), String> {
        if !dir.is_dir() {
            return Err(format!("Not a folder: {}", dir.display()));
        }
        self.new_tab(Some(wid), Some(dir.to_path_buf()))
    }

    pub fn rename_workspace(self: &Rc<Self>, wid: WorkspaceId, name: &str) -> Result<(), String> {
        self.inner.borrow_mut().state.rename(wid, name).map_err(|e| e.to_string())?;
        self.refresh();
        self.schedule_save();
        Ok(())
    }

    /// Change a workspace's sidebar colour and/or icon. `None` leaves that one
    /// unchanged; `Some(None)` clears it. Nothing changes if either is invalid.
    pub fn set_workspace_look(
        self: &Rc<Self>,
        wid: WorkspaceId,
        color: Option<Option<&str>>,
        icon: Option<Option<&str>>,
    ) -> Result<(), String> {
        {
            let mut i = self.inner.borrow_mut();
            let mut next = i.state.clone();
            next.workspace_mut(wid).map_err(|e| e.to_string())?;
            if let Some(c) = color {
                next.set_color(wid, c).map_err(|e| e.to_string())?;
            }
            if let Some(ic) = icon {
                next.set_icon(wid, ic).map_err(|e| e.to_string())?;
            }
            i.state = next;
        }
        self.refresh();
        self.schedule_save();
        Ok(())
    }

    /// Ask for a newer release if that is turned on and a day has passed.
    pub fn check_for_updates(self: &Rc<Self>) {
        updates::check(self);
    }

    pub fn move_workspace(self: &Rc<Self>, wid: WorkspaceId, to: usize) -> Result<(), String> {
        self.inner.borrow_mut().state.move_workspace(wid, to).map_err(|e| e.to_string())?;
        self.refresh();
        self.schedule_save();
        Ok(())
    }

    pub fn workspace_running(&self, wid: WorkspaceId) -> Vec<PaneId> {
        let i = self.inner.borrow();
        let Some(ws) = i.state.workspace(wid) else { return vec![] };
        ws.panes()
            .into_iter()
            .filter(|p| i.panes.get(p).is_some_and(|p| p.has_running_child()))
            .collect()
    }

    /// Close a workspace. With `interactive`, asks first when programs are running.
    pub fn close_workspace(self: &Rc<Self>, wid: WorkspaceId, force: bool, interactive: bool) -> Result<(), String> {
        if self.inner.borrow().state.workspace(wid).is_none() {
            return Err(format!("no such workspace: {wid}"));
        }
        if self.defer_close_for_file(wid, interactive, move |app| {
            let result = app.close_workspace(wid, force, interactive);
            app.report(result);
        })? {
            return Ok(());
        }
        let running = self.workspace_running(wid).len();
        if !force && interactive {
            // Closing from the window (button, menu, shortcut) always asks first.
            let (name, panes) = {
                let i = self.inner.borrow();
                let ws = i.state.workspace(wid).unwrap();
                (ws.name.clone(), ws.panes().len())
            };
            let mut body = if panes == 1 {
                "This closes its terminal and ends the shell.".to_string()
            } else {
                format!("This closes its {panes} terminals and ends their shells.")
            };
            if running > 0 {
                body.push_str(&format!(
                    "\n\n{running} pane{} still running a program, which will be terminated.",
                    if running == 1 { " is" } else { "s are" }
                ));
            }
            let w = self.weak();
            dialogs::confirm(
                self,
                &format!("Close workspace \u{201c}{name}\u{201d}?"),
                &body,
                "Close Workspace",
                move || {
                    if let Some(a) = w.upgrade() {
                        let _ = a.close_workspace(wid, true, false);
                    }
                },
            );
            return Ok(());
        }
        let confirm = self.inner.borrow().config.terminal.confirm_close_running;
        if !force && confirm && running > 0 {
            return Err("workspace has running programs; pass force to close it".into());
        }
        self.remove_workspaces(&[wid]);
        Ok(())
    }

    /// Close a confirmed group only after checking every editor in it.
    fn close_confirmed_workspaces(self: &Rc<Self>, workspaces: &[WorkspaceId]) -> Result<(), String> {
        let pending = {
            let panels = self.file_panels.borrow();
            workspaces.iter().find_map(|wid| {
                panels
                    .get(wid)
                    .and_then(|panel| panel.pending_edits())
                    .map(|message| (*wid, message))
            })
        };
        if let Some((wid, message)) = pending {
            self.select_workspace(wid);
            return Err(message.into());
        }
        self.remove_workspaces(workspaces);
        Ok(())
    }

    fn remove_workspaces(self: &Rc<Self>, workspaces: &[WorkspaceId]) {
        let closed: Vec<_> = {
            let mut i = self.inner.borrow_mut();
            workspaces
                .iter()
                .filter_map(|&wid| i.state.close_workspace(wid).ok().map(|panes| (wid, panes)))
                .collect()
        };
        if closed.is_empty() {
            return;
        }
        for (wid, panes) in closed {
            for pane in panes {
                self.destroy_pane(pane, true);
            }
            self.remove_page(wid);
        }
        self.after_structure_change();
    }

    fn defer_close_for_file(
        self: &Rc<Self>,
        wid: WorkspaceId,
        interactive: bool,
        close: impl FnOnce(&AppRc) + 'static,
    ) -> Result<bool, String> {
        let panel = self.file_panels.borrow().get(&wid).cloned();
        let Some((panel, message)) = panel.and_then(|panel| panel.pending_edits().map(|message| (panel, message))) else {
            return Ok(false);
        };
        if interactive {
            let app = self.weak();
            if panel.after_autosave(move |_| {
                if let Some(app) = app.upgrade() {
                    close(&app);
                }
            }) {
                return Ok(true);
            }
            self.toast(message);
        }
        Err(message.into())
    }

    fn after_structure_change(self: &Rc<Self>) {
        let next = self.inner.borrow().state.active;
        match next {
            Some(w) => self.select_workspace(w),
            None => {
                // Last workspace closed: close the window like any terminal app.
                self.refresh();
                if !self.quitting.get() {
                    self.window.close();
                }
            }
        }
        self.schedule_save();
    }

    // ---- panes --------------------------------------------------------------

    pub fn focused_pane(&self) -> Option<PaneId> {
        self.inner.borrow().state.active_workspace().map(|w| w.focused())
    }

    pub fn split(self: &Rc<Self>, pane: Option<PaneId>, orient: Orient, cwd: Option<PathBuf>) -> Result<PaneId, String> {
        let pane = pane.or_else(|| self.focused_pane()).ok_or("no pane to split")?;
        self.check_split_room(pane, orient)?;
        let cwd = cwd.or_else(|| self.inner.borrow().panes.get(&pane).and_then(|p| p.cwd.clone()));
        let new = self.inner.borrow_mut().state.split(pane, orient).map_err(|e| e.to_string())?;
        let wid = self.inner.borrow().state.workspace_of(new).unwrap();
        self.create_pane(wid, new, cwd, None);
        self.rebuild_workspace(wid);
        self.select_workspace(wid);
        self.schedule_save();
        Ok(new)
    }

    /// Open a tab in `wid` (default: the active workspace) after its shown
    /// tab. It starts in `cwd`, or the folder of the workspace's focused pane,
    /// and gets focus. Returns (tab, pane).
    pub fn new_tab(self: &Rc<Self>, wid: Option<WorkspaceId>, cwd: Option<PathBuf>) -> Result<(TabId, PaneId), String> {
        let wid = wid.or(self.inner.borrow().state.active).ok_or("no workspace to add a tab to")?;
        let cwd = cwd.or_else(|| {
            let i = self.inner.borrow();
            let focused = i.state.workspace(wid)?.focused();
            i.panes.get(&focused).and_then(|p| p.cwd.clone())
        });
        let (tab, pane) = self.inner.borrow_mut().state.new_tab(wid).map_err(|e| e.to_string())?;
        self.create_pane(wid, pane, cwd, None);
        self.rebuild_workspace(wid);
        self.select_workspace(wid);
        self.schedule_save();
        Ok((tab, pane))
    }

    /// Show tab `tab` (switching workspace if needed) and focus its pane.
    pub fn select_tab(self: &Rc<Self>, tab: TabId) -> Result<(), String> {
        let pane = self.inner.borrow_mut().state.select_tab(tab).map_err(|e| e.to_string())?;
        self.focus_pane(pane);
        Ok(())
    }

    /// Name tab `tab`; `None` or a blank name goes back to the automatic label.
    pub fn rename_tab(self: &Rc<Self>, tab: TabId, name: Option<&str>) -> Result<(), String> {
        self.inner.borrow_mut().state.rename_tab(tab, name).map_err(|e| e.to_string())?;
        self.refresh();
        self.schedule_save();
        Ok(())
    }

    /// Show the tab `delta` places from the shown one (wrapping).
    /// Terminal tabs come first, then file tabs, as in the tab bar.
    pub fn cycle_tab(self: &Rc<Self>, delta: isize) {
        let Some(wid) = self.inner.borrow().state.active else { return };
        let docs = self.file_panels.borrow().get(&wid).map(|p| p.docs.clone());
        let files: Vec<editor::DocId> = docs.as_ref().map(|d| d.all().iter().map(|d| d.id).collect()).unwrap_or_default();
        let shown = docs.as_ref().and_then(|d| d.shown()).map(|d| d.id);
        let order: Vec<tabs::Entry> = {
            let i = self.inner.borrow();
            let Some(ws) = i.state.workspace(wid) else { return };
            ws.tabs
                .iter()
                .map(|t| tabs::Entry::Term(t.id))
                .chain(files.into_iter().map(tabs::Entry::File))
                .collect()
        };
        let current = match shown {
            Some(id) => tabs::Entry::File(id),
            None => match self.inner.borrow().state.workspace(wid) {
                Some(ws) => tabs::Entry::Term(ws.tab().id),
                None => return,
            },
        };
        let Some(at) = order.iter().position(|e| *e == current) else {
            return;
        };
        let n = order.len() as isize;
        match order[(at as isize + delta).rem_euclid(n) as usize] {
            tabs::Entry::Term(tab) => self.report(self.select_tab(tab)),
            tabs::Entry::File(id) => editor::show(self, wid, id, true),
        }
    }

    /// Move tab `tab` to position `index` of its workspace's tab bar.
    pub fn move_tab(self: &Rc<Self>, tab: TabId, index: usize) -> Result<(), String> {
        let wid = self.inner.borrow_mut().state.move_tab(tab, index).map_err(|e| e.to_string())?;
        self.rebuild_workspace(wid);
        self.refresh();
        self.schedule_save();
        Ok(())
    }

    /// Close every pane of tab `tab`. With `interactive`, asks first when a
    /// program is running; otherwise refuses unless `force`.
    pub fn close_tab(self: &Rc<Self>, tab: TabId, force: bool, interactive: bool) -> Result<(), String> {
        let panes = self.inner.borrow().state.tab_panes(tab).map_err(|e| e.to_string())?;
        let closing_workspace = {
            let i = self.inner.borrow();
            panes
                .first()
                .and_then(|pane| i.state.workspace_of(*pane))
                .filter(|wid| i.state.workspace(*wid).is_some_and(|w| w.tabs.len() == 1))
        };
        if let Some(wid) = closing_workspace {
            if self.defer_close_for_file(wid, interactive, move |app| {
                let result = app.close_tab(tab, force, interactive);
                app.report(result);
            })? {
                return Ok(());
            }
        }
        let (running, confirm) = {
            let i = self.inner.borrow();
            let running = panes
                .iter()
                .filter(|p| i.panes.get(p).is_some_and(|p| p.has_running_child()))
                .count();
            (running, i.config.terminal.confirm_close_running)
        };
        if running > 0 && !force && confirm {
            if interactive {
                let w = self.weak();
                let body = format!(
                    "{running} program{} still running in this tab. Closing it will terminate {}.",
                    if running == 1 { " is" } else { "s are" },
                    if running == 1 { "it" } else { "them" }
                );
                dialogs::confirm(self, "Close tab?", &body, "Close", move || {
                    if let Some(a) = w.upgrade() {
                        let _ = a.close_tab(tab, true, false);
                    }
                });
                return Ok(());
            }
            return Err("tab has a running program; pass force to close it".into());
        }
        for p in panes {
            self.remove_pane(p, true);
        }
        Ok(())
    }

    /// Swap the positions of two panes in the same workspace (drag handle).
    /// Shells keep running; focus stays on `pane`, now in `target`'s place.
    pub fn swap_panes(self: &Rc<Self>, pane: PaneId, target: PaneId) -> Result<(), String> {
        if pane == target {
            return Ok(());
        }
        let wid = self.inner.borrow_mut().state.swap_panes(pane, target).map_err(|e| e.to_string())?;
        self.rebuild_workspace(wid);
        // Both panes settle into their new places (CSS "pane-landed").
        let frames: Vec<gtk4::Box> = {
            let i = self.inner.borrow();
            [pane, target]
                .iter()
                .filter_map(|p| i.panes.get(p).map(|x| x.frame.clone()))
                .collect()
        };
        for f in &frames {
            f.remove_css_class("pane-landed");
            f.add_css_class("pane-landed");
        }
        glib::timeout_add_local_once(std::time::Duration::from_millis(450), move || {
            for f in &frames {
                f.remove_css_class("pane-landed");
            }
        });
        self.focus_pane(pane);
        self.schedule_save();
        Ok(())
    }

    /// Refuse a split that would leave any resized pane too small to use
    /// (under `MIN_PANE_COLS` x `MIN_PANE_ROWS` cells plus pane chrome).
    /// Skipped while the workspace has no size yet (hidden or not mapped).
    fn check_split_room(&self, pane: PaneId, orient: Orient) -> Result<(), String> {
        const MIN_PANE_COLS: i64 = 20;
        const MIN_PANE_ROWS: i64 = 4;
        let i = self.inner.borrow();
        let Some(wid) = i.state.workspace_of(pane) else { return Ok(()) };
        let (Some(ws), Some(page), Some(p)) = (i.state.workspace(wid), i.pages.get(&wid), i.panes.get(&pane)) else {
            return Ok(());
        };
        let (w, h) = (page.width() as f64, page.height() as f64);
        if w <= 0.0 || h <= 0.0 {
            return Ok(());
        }
        // Pane chrome: borders, margins and the context-chip row. Never below what
        // the pane widget itself needs, or GTK pushes the last panes off-screen.
        let (frame_min_w, _, _, _) = p.frame.measure(Orientation::Horizontal, -1);
        let (frame_min_h, _, _, _) = p.frame.measure(Orientation::Vertical, -1);
        let pad = 2.0 * f64::from(pane::term_pad());
        let min_w = ((p.term.char_width() * MIN_PANE_COLS) as f64 + 24.0 + pad).max(frame_min_w as f64);
        let min_h = ((p.term.char_height() * MIN_PANE_ROWS) as f64 + 44.0 + pad).max(frame_min_h as f64);
        let Some(tab) = ws.tab_index_of(pane).map(|t| &ws.tabs[t]) else {
            return Ok(());
        };
        let before: HashMap<PaneId, crate::model::Rect> = tab.layout.rects().into_iter().collect();
        let mut after = tab.layout.clone();
        after.split_balanced(pane, PaneId::MAX, orient);
        let cramped = after.rects().into_iter().any(|(id, r)| {
            let changed = before.get(&id).is_none_or(|b| *b != r);
            changed && (r.w * w < min_w || r.h * h < min_h)
        });
        if cramped {
            return Err("No room for another pane here — close a pane or make the window bigger".into());
        }
        Ok(())
    }

    pub fn close_pane(self: &Rc<Self>, pane: PaneId, force: bool, interactive: bool) -> Result<(), String> {
        if let Some(wid) = self.workspace_of_last_pane(pane) {
            if self.defer_close_for_file(wid, interactive, move |app| {
                let result = app.close_pane(pane, force, interactive);
                app.report(result);
            })? {
                return Ok(());
            }
        }
        let (running, confirm, program) = {
            let i = self.inner.borrow();
            let p = i.panes.get(&pane).ok_or(format!("no such pane: {pane}"))?;
            let running = p.has_running_child();
            let program = running
                .then(|| crate::meta::foreground_pgrp(p.pty_fd()))
                .flatten()
                .filter(|pg| *pg > 0)
                .and_then(crate::meta::comm);
            (running, i.config.terminal.confirm_close_running, program)
        };
        if running && !force && confirm {
            if interactive {
                let w = self.weak();
                let body = match program {
                    Some(name) => format!("“{name}” is still running in this pane. Closing it will terminate it."),
                    None => "A program is still running in this pane. Closing it will terminate it.".to_string(),
                };
                dialogs::confirm(self, "Close pane?", &body, "Close", move || {
                    if let Some(a) = w.upgrade() {
                        let _ = a.close_pane(pane, true, false);
                    }
                });
                return Ok(());
            }
            return Err("pane has a running program; pass force to close it".into());
        }
        self.remove_pane(pane, true);
        Ok(())
    }

    /// Remove a pane from the model and UI. `kill` terminates its processes.
    fn remove_pane(self: &Rc<Self>, pane: PaneId, kill: bool) {
        let res = self.inner.borrow_mut().state.close_pane(pane);
        self.destroy_pane(pane, kill);
        match res {
            Ok(PaneClosed::Refocus(p)) => {
                let wid = self.inner.borrow().state.workspace_of(p);
                if let Some(wid) = wid {
                    self.rebuild_workspace(wid);
                    if self.inner.borrow().state.active == Some(wid) {
                        self.refocus(wid, p);
                    }
                }
                self.refresh();
                self.schedule_save();
            }
            Ok(PaneClosed::WorkspaceRemoved(wid)) => {
                self.remove_page(wid);
                self.after_structure_change();
            }
            Err(_) => {}
        }
    }

    fn destroy_pane(&self, pane: PaneId, kill: bool) {
        let p = self.inner.borrow_mut().panes.remove(&pane);
        self.inner.borrow_mut().notes.forget_pane(pane);
        let _ = std::fs::remove_file(crate::shellint::env_file(pane));
        let _ = std::fs::remove_file(crate::shellint::hist_file(pane));
        if let Some(p) = p {
            pane::detach(&p.frame);
            if kill {
                p.terminate();
            }
        }
        crate::session::prune_scrollback(
            &self
                .inner
                .borrow()
                .state
                .all_panes()
                .into_iter()
                .map(|(_, p)| p)
                .collect::<Vec<_>>(),
        );
    }

    /// Called when a pane's shell exits on its own.
    pub fn on_child_exited(self: &Rc<Self>, pane: PaneId) {
        if self.quitting.get() || !self.inner.borrow().panes.contains_key(&pane) {
            return;
        }
        // Keep the workspace available when its last terminal exits before
        // the file editor has finished with the current draft.
        if let Some(wid) = self.workspace_of_last_pane(pane) {
            let deferred = self.defer_close_for_file(wid, true, move |app| app.on_child_exited(pane));
            if !matches!(deferred, Ok(false)) {
                return;
            }
        }
        self.remove_pane(pane, false);
    }

    fn workspace_of_last_pane(&self, pane: PaneId) -> Option<WorkspaceId> {
        let i = self.inner.borrow();
        let wid = i.state.workspace_of(pane)?;
        (i.state.workspace(wid)?.panes().len() == 1).then_some(wid)
    }

    pub fn focus_pane(self: &Rc<Self>, pane: PaneId) {
        let (wid, tab, term) = {
            let mut i = self.inner.borrow_mut();
            let Ok(wid) = i.state.focus(pane) else { return };
            let tab = i.state.workspace(wid).unwrap().tab().id;
            (wid, tab, i.panes.get(&pane).map(|p| p.term.clone()))
        };
        if self.stack.visible_child_name().as_deref() != Some(&wid.to_string()) {
            self.stack.set_visible_child_name(&wid.to_string());
        }
        // A terminal takes the place of a shown file tab.
        if let Some(panel) = self.file_panels.borrow().get(&wid) {
            panel.docs.hide();
        }
        // Show the pane's tab before focusing its terminal.
        if let Some(bar) = self.tab_bars.borrow().get(&wid) {
            bar.show_tab(tab);
        }
        if let Some(t) = term {
            if t.is_mapped() {
                if !t.has_focus() {
                    t.grab_focus();
                }
            } else {
                // A new pane is not mapped yet and cannot take focus; do it on map.
                let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::new(Cell::new(None));
                let h = handler.clone();
                let id = t.connect_map(move |t| {
                    if let Some(id) = h.take() {
                        t.disconnect(id);
                    }
                    t.grab_focus();
                });
                handler.set(Some(id));
            }
        }
        self.inner.borrow_mut().notes.mark_pane_read(pane);
        self.refresh();
    }

    /// Show workspace `wid` as it was left: its file tab if one is shown,
    /// else its terminal `pane` with focus.
    fn refocus(self: &Rc<Self>, wid: WorkspaceId, pane: PaneId) {
        let doc = self.file_panels.borrow().get(&wid).and_then(|p| p.docs.shown());
        let Some(doc) = doc else {
            self.focus_pane(pane);
            return;
        };
        let _ = self.inner.borrow_mut().state.focus(pane);
        if let Some(bar) = self.tab_bars.borrow().get(&wid) {
            bar.show(tabs::Entry::File(doc.id));
        }
        doc.focus();
        self.refresh();
    }

    /// Called from a terminal's focus-enter handler (deferred to idle).
    pub fn on_pane_focused(self: &Rc<Self>, pane: PaneId) {
        // GTK can deliver focus to a terminal on a page that was just hidden (e.g. while
        // a new workspace is being shown). Only panes of the visible workspace count.
        let wid = self.inner.borrow().state.workspace_of(pane);
        if wid.is_none() || self.stack.visible_child_name().as_deref() != wid.map(|w| w.to_string()).as_deref() {
            return;
        }
        // Likewise for a terminal in a hidden tab (e.g. a new tab's focus-on-map
        // after switching back): taking it as a user focus would switch tabs, and
        // the two tabs' terminals would keep taking focus from each other.
        let shown = {
            let i = self.inner.borrow();
            i.state
                .workspace(wid.unwrap())
                .is_some_and(|ws| ws.tab_index_of(pane) == Some(ws.active_tab))
        };
        if !shown {
            return;
        }
        let changed = {
            let mut i = self.inner.borrow_mut();
            let before = i.state.active_workspace().map(|w| w.focused());
            let _ = i.state.focus(pane);
            before != Some(pane)
        };
        let read = self.inner.borrow_mut().notes.mark_pane_read(pane);
        if changed || read {
            self.refresh();
        }
        if changed {
            self.request_meta(true, false);
        }
    }

    pub fn focus_direction(self: &Rc<Self>, dir: Direction) {
        let next = self.inner.borrow_mut().state.focus_direction(dir);
        if let Some(p) = next {
            self.focus_pane(p);
        }
    }

    /// Rebuild the widget tree of a workspace: its tab bar and, in a stack,
    /// each tab's split layout. Pane frames are re-parented, never recreated.
    pub fn rebuild_workspace(self: &Rc<Self>, wid: WorkspaceId) {
        let (tabs, page, frames) = {
            let i = self.inner.borrow();
            let Some(ws) = i.state.workspace(wid) else { return };
            let frames: HashMap<PaneId, gtk4::Box> = ws
                .panes()
                .iter()
                .filter_map(|p| i.panes.get(p).map(|x| (*p, x.frame.clone())))
                .collect();
            (ws.tabs.clone(), i.pages.get(&wid).cloned(), frames)
        };
        let Some(page) = page else { return };
        for f in frames.values() {
            pane::detach(f);
        }
        let before = self.tab_bars.borrow_mut().remove(&wid).and_then(|b| b.snapshot());
        while let Some(c) = page.first_child() {
            page.remove(&c);
        }
        let ids: Vec<TabId> = tabs.iter().map(|t| t.id).collect();
        let docs = self.file_panels.borrow().get(&wid).map(|p| p.docs.all()).unwrap_or_default();
        let (bar, tab_bar) = tabs::build_bar(self, wid, &ids, &docs);
        for t in &tabs {
            let root = self.build_node(wid, t.id, &t.layout, &frames, &mut Vec::new());
            tab_bar.stack().add_named(&root, Some(&tabs::Entry::Term(t.id).page()));
        }
        // Editors move to the new bar's stack, keeping their text and undo.
        for doc in &docs {
            if let Some(old) = doc.root.parent().and_downcast::<gtk4::Stack>() {
                old.remove(&doc.root);
            }
            tab_bar.stack().add_named(&doc.root, Some(&tabs::Entry::File(doc.id).page()));
        }
        page.append(&bar);
        page.append(tab_bar.stack());
        tab_bar.carry_over(before);
        self.tab_bars.borrow_mut().insert(wid, tab_bar);
        tabs::sync(self);
    }

    fn build_node(
        self: &Rc<Self>,
        wid: WorkspaceId,
        tab: TabId,
        node: &Node,
        frames: &HashMap<PaneId, gtk4::Box>,
        path: &mut Vec<bool>,
    ) -> gtk4::Widget {
        match node {
            Node::Leaf { pane } => frames
                .get(pane)
                .map(|f| f.clone().upcast())
                .unwrap_or_else(|| gtk4::Label::new(Some("missing pane")).upcast()),
            Node::Split { orient, ratio, a, b } => {
                let o = match orient {
                    Orient::Horizontal => Orientation::Horizontal,
                    Orient::Vertical => Orientation::Vertical,
                };
                let paned = gtk4::Paned::new(o);
                // Lets a junction drag find this split's ratio (corner_resize).
                paned.set_widget_name(&corner_resize::split_name(path));
                paned.set_wide_handle(true);
                paned.set_hexpand(true);
                paned.set_vexpand(true);
                // Let panes shrink below their natural size so the window can get small.
                paned.set_shrink_start_child(true);
                paned.set_shrink_end_child(true);
                path.push(false);
                let wa = self.build_node(wid, tab, a, frames, path);
                path.pop();
                path.push(true);
                let wb = self.build_node(wid, tab, b, frames, path);
                path.pop();
                paned.set_start_child(Some(&wa));
                paned.set_end_child(Some(&wb));

                let ready = Rc::new(Cell::new(false));
                let ratio = *ratio;
                {
                    // Nested dividers get their final size only after their parents
                    // have been positioned, so keep applying the ratio until the size
                    // has settled for a few frames (bounded; no lasting frame clock).
                    let ready = ready.clone();
                    let last = Cell::new(-1);
                    let frames = Cell::new(0u32);
                    let stable = Cell::new(0u32);
                    paned.add_tick_callback(move |p, _| {
                        frames.set(frames.get() + 1);
                        let size = if p.orientation() == Orientation::Horizontal {
                            p.width()
                        } else {
                            p.height()
                        };
                        if size > 0 && size != last.get() {
                            p.set_position((ratio * size as f64).round() as i32);
                            last.set(size);
                            stable.set(0);
                            ready.set(true);
                        } else if size > 0 {
                            stable.set(stable.get() + 1);
                        }
                        if stable.get() >= 3 || frames.get() > 240 {
                            ready.set(true);
                            return glib::ControlFlow::Break;
                        }
                        glib::ControlFlow::Continue
                    });
                }
                // Only a divider drag by the user changes the saved ratio. GTK also
                // moves the position on its own (clamping when panes are cramped,
                // reallocating on resize); saving those would corrupt the layout.
                let dragging = Rc::new(Cell::new(false));
                let save: Rc<dyn Fn(&gtk4::Paned)> = {
                    let my_path = path.clone();
                    let w = self.weak();
                    Rc::new(move |p: &gtk4::Paned| {
                        let size = if p.orientation() == Orientation::Horizontal {
                            p.width()
                        } else {
                            p.height()
                        };
                        if size <= 0 {
                            return;
                        }
                        if let Some(a) = w.upgrade() {
                            let r = p.position() as f64 / size as f64;
                            if let Ok(ws) = a.inner.borrow_mut().state.workspace_mut(wid) {
                                // This split's own tab, which need not be the shown one.
                                if let Some(t) = ws.tabs.iter_mut().find(|t| t.id == tab) {
                                    t.layout.set_ratio_at(&my_path, r);
                                }
                            }
                            a.schedule_save();
                        }
                    })
                };
                {
                    // Capture phase: runs before the paned's own drag gesture claims the press.
                    let press = gtk4::GestureClick::new();
                    press.set_button(gdk::BUTTON_PRIMARY);
                    press.set_propagation_phase(gtk4::PropagationPhase::Capture);
                    let dragging = dragging.clone();
                    press.connect_pressed(move |g, _, x, y| {
                        let Some(p) = g.widget().and_downcast::<gtk4::Paned>() else {
                            return;
                        };
                        let on_handle = p
                            .pick(x, y, gtk4::PickFlags::DEFAULT)
                            .is_some_and(|h| h.css_name() == "separator" && h.parent().as_ref() == Some(p.upcast_ref()));
                        dragging.set(on_handle);
                    });
                    paned.add_controller(press);
                }
                {
                    // The press gesture is cancelled once the paned claims the drag,
                    // so watch the raw release to know when the drag is over.
                    let release = gtk4::EventControllerLegacy::new();
                    release.set_propagation_phase(gtk4::PropagationPhase::Capture);
                    let dragging = dragging.clone();
                    let save = save.clone();
                    release.connect_event(move |c, ev| {
                        if ev.event_type() == gdk::EventType::ButtonRelease && dragging.replace(false) {
                            if let Some(p) = c.widget().and_downcast::<gtk4::Paned>() {
                                save(&p);
                            }
                        }
                        glib::Propagation::Proceed
                    });
                    paned.add_controller(release);
                }
                paned.connect_position_notify(move |p| {
                    if ready.get() && dragging.get() {
                        save(p);
                    }
                });
                paned.upcast()
            }
        }
    }

    // ---- notifications ------------------------------------------------------

    /// The user is looking at `pane` right now.
    fn pane_seen(&self, pane: Option<PaneId>) -> bool {
        pane.is_some() && pane == self.focused_pane() && self.window.is_active()
    }

    /// Record a notification. Visible, focused panes in an active window are
    /// marked read immediately; otherwise the pane gets an attention ring and
    /// a desktop notification is sent.
    pub fn notify(self: &Rc<Self>, pane: Option<PaneId>, title: &str, body: &str, source: &str) -> u64 {
        self.notify_kind(pane, title, body, source, Kind::from_source(source))
    }

    /// A button of desktop notification `id` was clicked.
    pub fn compose_notification_action(self: &Rc<Self>, id: u64, action: &str) {
        let target = self.compose_restarts.borrow().get(&id).cloned();
        let Some((pane, stack, service)) = target.filter(|_| action == "restart") else {
            return;
        };
        // The pane may run another stack by now (or none): never restart that one.
        let current = self
            .inner
            .borrow()
            .panes
            .get(&pane)
            .and_then(|p| p.compose.stack.as_ref().map(|s| s.id));
        if current != Some(stack) {
            self.compose_restarts.borrow_mut().remove(&id);
            self.toast(&format!(
                "Not restarted: the stack where {service} crashed is no longer running in that pane"
            ));
            return;
        }
        compose_ui::run_background(self, pane, crate::compose::Action::RestartService(service));
    }

    /// Report a crashed Compose service, with a button that restarts it.
    pub fn notify_compose_crash(self: &Rc<Self>, pane: PaneId, stack: u64, file: &str, crash: &crate::compose::Crash) {
        let label = format!("Restart {}", crash.service);
        let id = self.notify_with(
            Some(pane),
            &crash.title(),
            file,
            "compose",
            Kind::CommandFailed,
            None,
            Some(("restart", &label)),
        );
        let mut r = self.compose_restarts.borrow_mut();
        if r.len() > 64 {
            r.clear();
        }
        r.insert(id, (pane, stack, crash.service.clone()));
    }

    pub fn notify_kind(self: &Rc<Self>, pane: Option<PaneId>, title: &str, body: &str, source: &str, kind: Kind) -> u64 {
        self.notify_with(pane, title, body, source, kind, None, None)
    }

    /// `notify_kind`, plus `extra` text (e.g. how long an agent worked) for
    /// the island flash only.
    /// `action` adds a button to the desktop notification: (key, label).
    #[allow(clippy::too_many_arguments)]
    fn notify_with(
        self: &Rc<Self>,
        pane: Option<PaneId>,
        title: &str,
        body: &str,
        source: &str,
        kind: Kind,
        extra: Option<String>,
        action: Option<(&str, &str)>,
    ) -> u64 {
        let wid = pane.and_then(|p| self.inner.borrow().state.workspace_of(p));
        let seen = self.pane_seen(pane);
        let (id, title, body, desktop, sound) = {
            let mut i = self.inner.borrow_mut();
            let (desktop, sound) = (i.config.notifications.desktop, i.config.notifications.sound);
            let n = i.notes.push(pane, wid, title, body, source);
            let r = (n.id, n.title.clone(), n.body.clone());
            if seen {
                if let Some(p) = pane {
                    i.notes.mark_pane_read(p);
                }
            }
            (r.0, r.1, r.2, desktop, sound)
        };
        let flash = {
            // Name the workspace when the event happened somewhere else.
            let i = self.inner.borrow();
            let other_ws = wid
                .filter(|w| Some(*w) != i.state.active_workspace().map(|a| a.id))
                .and_then(|w| i.state.workspace(w).map(|w| w.name.clone()));
            let extra = [extra, other_ws].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            island::flash_text(kind, &title, &body, Some(&extra))
        };
        if !seen && desktop {
            let ws_name = wid.and_then(|w| self.inner.borrow().state.workspace(w).map(|w| w.name.clone()));
            let body = match ws_name {
                Some(ws) if body.is_empty() => ws,
                Some(ws) => format!("{ws}: {body}"),
                None => body,
            };
            self.desktop.show(&desktop_notify::Request {
                id,
                pane,
                kind,
                title: &title,
                body: &body,
                sound,
                action,
            });
        }
        self.island.flash(kind, &flash);
        self.refresh();
        id
    }

    pub fn mark_read(self: &Rc<Self>, pane: PaneId) {
        let changed = self.inner.borrow_mut().notes.mark_pane_read(pane);
        if changed {
            self.refresh();
        }
    }

    pub fn jump_to_unread(self: &Rc<Self>) -> Option<PaneId> {
        let target = self.inner.borrow().notes.latest_unread().and_then(|n| n.pane);
        if let Some(p) = target {
            self.window.present();
            self.focus_pane(p);
        }
        target
    }

    pub fn open_notification(self: &Rc<Self>, id: u64) {
        let pane = self.inner.borrow().notes.all().iter().find(|n| n.id == id).and_then(|n| n.pane);
        self.window.present();
        if let Some(p) = pane {
            self.focus_pane(p);
        }
    }

    pub fn agent_event(self: &Rc<Self>, pane: PaneId, agent: &str, state: AgentState, info: crate::agents::HookInfo) -> Result<(), String> {
        use pane::PendingAgentInput;
        let crate::agents::HookInfo {
            session,
            message,
            prompt,
            model,
            step,
            event,
            turn,
            tool_use,
            background,
        } = info;
        let state = event.map_or(state, HookEvent::state);
        let (worked, announce, pending) = {
            let mut i = self.inner.borrow_mut();
            let strip_enabled = i.config.agents.status_strip;
            let p = i.panes.get_mut(&pane).ok_or(format!("no such pane: {pane}"))?;
            let mut retired;
            // Existing oxi versions send the session id without the event name.
            let terminal_hook = crate::agents::uses_lifecycle_hooks(agent) && (event.is_some() || session.is_some());
            if terminal_hook {
                let Some(group) = p.foreground_job() else { return Ok(()) };
                let owner = crate::meta::agent_at_pid(group);
                if owner != Some(agent) {
                    return Ok(());
                }
                (_, retired) = p.reconcile_agent();
                if p.terminal_agent.is_some()
                    && session
                        .as_ref()
                        .zip(p.agent_session.as_ref())
                        .is_some_and(|(s, (_, active))| s != active)
                {
                    let legacy_restart =
                        event.is_none() && state == AgentState::Running && matches!(p.agent, Some((_, AgentState::Ended, _)));
                    if background || (event != Some(HookEvent::Start) && !legacy_restart) {
                        return Ok(());
                    }
                    p.agent = None;
                    p.agent_since = None;
                    p.terminal_agent = None;
                    p.clear_agent_info();
                    retired = p.agent_input_notice.take().or(retired);
                }
                let was_quiet = event == Some(HookEvent::ToolResult) && p.agent_stalled();
                let mut origin = p.terminal_agent.take().unwrap_or_else(|| pane::TerminalAgent {
                    group,
                    ..Default::default()
                });
                // Grok's tool hooks do not name their turn: it is the current one.
                let turn = turn.or_else(|| {
                    let tool = matches!(event, Some(HookEvent::ToolStart | HookEvent::ToolResult));
                    origin.turn.clone().filter(|_| agent == "grok" && tool)
                });
                let previous = p.agent.as_ref().map(|(_, state, _)| *state);
                if event == Some(HookEvent::ToolResult)
                    && turn.as_deref() == origin.turn.as_deref()
                    && origin.running_tools.remove(&tool_use)
                {
                    // A result is activity even when the tool never drew to the PTY.
                    p.last_output.set(std::time::Instant::now());
                }
                let accepted = event.is_none_or(|event| origin.accepts(event, previous, turn.as_deref(), tool_use.as_deref()));
                if accepted {
                    origin.ready = event == Some(HookEvent::Ready);
                    match event {
                        Some(HookEvent::Start) => origin.turn = None,
                        Some(HookEvent::Prompt) => origin.turn = turn,
                        _ if turn.is_some() => origin.turn = turn,
                        _ => {}
                    }
                }
                p.terminal_agent = Some(origin);
                if !accepted {
                    let resumed = was_quiet && !p.agent_stalled();
                    if let Some(id) = retired {
                        i.notes.mark_read(id);
                    }
                    if resumed || retired.is_some() {
                        drop(i);
                        self.refresh();
                    }
                    return Ok(());
                }
            } else {
                if event == Some(HookEvent::ToolStart) {
                    return Ok(());
                }
                (_, retired) = p.reconcile_agent();
                if state != AgentState::Ended && p.hook_group.is_none() {
                    // Gemini, Qoder and OpenCode report coarse state. Bind their
                    // display to the actual PTY job so it clears on exit, too.
                    p.hook_group = p.foreground_job().filter(|group| crate::meta::agent_at_pid(*group) == Some(agent));
                }
            }
            if event == Some(HookEvent::ToolStart) {
                let was_stalled = p.agent_stalled();
                if let Some(origin) = &mut p.terminal_agent {
                    origin.running_tools.insert(tool_use);
                }
                let changed = p.agent_step != step || model.as_ref().is_some_and(|model| p.agent_model.as_ref() != Some(model));
                p.agent_step = step;
                if model.is_some() {
                    p.agent_model = model;
                }
                let now = std::time::Instant::now();
                p.agent_activity = Some(now);
                p.last_output.set(now);
                if changed && !was_stalled {
                    p.agent_strip.sync(p, strip_enabled);
                }
                if let Some(id) = retired {
                    i.notes.mark_read(id);
                }
                drop(i);
                if retired.is_some() || was_stalled {
                    self.refresh();
                } else if changed {
                    sidebar::rebuild(self);
                }
                return Ok(());
            }
            let previous = p.agent.as_ref().filter(|(a, _, _)| a == agent);
            let previous_state = previous.map(|(_, state, _)| *state);
            let repeated_input = previous.is_some_and(|(_, state, old_message)| {
                if *state != AgentState::Waiting {
                    return false;
                }
                let old_tool = p.terminal_agent.as_ref().and_then(|a| a.input_tool.as_ref());
                match (old_tool, tool_use.as_ref()) {
                    (Some(old), Some(new)) => old == new,
                    (Some(_), None) => true, // e.g. Claude's delayed permission reminder
                    _ => old_message == &message,
                }
            });
            let confirms_input = event == Some(HookEvent::Input) && p.pending_agent_input.is_some();
            if repeated_input && state == AgentState::Waiting && !confirms_input {
                return Ok(());
            }
            let announce = event.map_or_else(|| state.notifies(), HookEvent::notifies)
                && !(state == AgentState::Idle && previous_state == Some(AgentState::Idle));
            let retired = p.agent_input_notice.take().or(retired);
            if let Some(origin) = p.terminal_agent.as_mut() {
                if !repeated_input || !confirms_input {
                    origin.input_tool = (state == AgentState::Waiting).then_some(tool_use).flatten();
                }
            }
            if p.agent_id().is_none() && state != AgentState::Ended {
                p.agent_started();
                activity::agent_started(agent);
            }
            // Keep the existing notification duration, including for older hooks.
            let now = std::time::Instant::now();
            if event == Some(HookEvent::Prompt) {
                if p.agent_stalled() {
                    p.agent_since = None; // the last turn ended without a hook
                }
                // The spinner can show up a moment after the prompt's hook.
                p.title_idle_since = p.title_idle_since.map(|_| now);
            }
            let worked = match state {
                AgentState::Running => {
                    if p.agent_since.is_none() {
                        p.agent_since = Some(now);
                    }
                    None
                }
                AgentState::Waiting => None,
                AgentState::Idle | AgentState::Ended => p.agent_since.take().map(|t| t.elapsed()),
            };
            let starts_turn = event == Some(HookEvent::Prompt) || (state == AgentState::Running && p.turn_started.is_none());
            match (event, state) {
                (Some(HookEvent::Start), _) => p.clear_agent_turn(),
                _ if starts_turn => {
                    p.clear_agent_turn();
                    p.turn_started = Some(now);
                }
                (_, AgentState::Running) => p.turn_waiting = None,
                (_, AgentState::Waiting) => {
                    p.turn_waiting.get_or_insert(now);
                }
                (Some(HookEvent::Ready), _) | (_, AgentState::Idle) => {
                    if let Some(origin) = &mut p.terminal_agent {
                        origin.running_tools.clear();
                    }
                    if let Some(started) = p.turn_started.take() {
                        p.turn_took = Some(now.duration_since(started));
                    }
                    p.turn_waiting = None;
                    p.turn_complete = event != Some(HookEvent::Ready);
                    p.turn_interrupted = event == Some(HookEvent::Ready);
                }
                (_, AgentState::Ended) => {}
            }
            p.agent = Some((agent.to_string(), state, message.clone()));
            p.agent_activity = Some(now);
            if state == AgentState::Running || event == Some(HookEvent::AutoReview) {
                p.last_output.set(now);
            }
            let pending = match event {
                Some(HookEvent::ProvisionalInput) => p.agent_activity.map(PendingAgentInput::GracePeriod),
                Some(HookEvent::AutoReview) => Some(PendingAgentInput::AutoReview),
                _ => None,
            };
            p.pending_agent_input = pending;
            if let Some(line) = prompt.as_deref().and_then(crate::agent_info::prompt_line) {
                if p.agent_prompt.as_ref() != Some(&line) {
                    p.agent_prompt = Some(line);
                    p.agent_title = None;
                }
            }
            if model.is_some() {
                p.agent_model = model;
            }
            if state == AgentState::Ended && event != Some(HookEvent::Ready) {
                p.clear_agent_info();
                // An interrupted turn leaves the agent in the foreground.
                p.turn_interrupted = event == Some(HookEvent::Interrupt);
            }
            if let Some(s) = session {
                p.agent_session = Some((agent.to_string(), s));
            }
            if let Some(id) = retired {
                i.notes.mark_read(id);
            }
            (worked, announce, pending)
        };
        if let Some(took) = worked {
            activity::worked(took);
        }
        // A finished turn usually changed files: update the explorer's git letters.
        if matches!(state, AgentState::Idle | AgentState::Ended) {
            if let Some(panel) = self.file_panel_of_pane(pane) {
                panel.refresh_git_if_shown();
            }
        }
        if let Some(pending) = pending {
            if let PendingAgentInput::GracePeriod(_) = pending {
                let weak = self.weak();
                glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
                    if let Some(app) = weak.upgrade() {
                        app.confirm_agent_input(pane, pending);
                    }
                });
            }
            self.refresh();
        } else if announce && state == AgentState::Waiting {
            self.announce_agent_input(pane, agent, message.as_deref());
        } else if announce {
            self.notify_with(
                Some(pane),
                &format!("{} finished", crate::agents::display_name(agent)),
                message.as_deref().unwrap_or(""),
                &format!("agent:{agent}"),
                Kind::AgentDone,
                worked.filter(|d| d.as_secs() >= 1).map(blocks::fmt_duration),
                None,
            );
        } else {
            self.refresh();
        }
        self.schedule_save();
        Ok(())
    }

    fn confirm_agent_input(self: &Rc<Self>, pane: PaneId, pending: pane::PendingAgentInput) -> bool {
        let (agent, message) = {
            let mut inner = self.inner.borrow_mut();
            let Some(p) = inner.panes.get_mut(&pane) else { return false };
            if p.pending_agent_input != Some(pending)
                || !p
                    .terminal_agent
                    .as_ref()
                    .is_some_and(|origin| p.foreground_job() == Some(origin.group))
            {
                return false;
            }
            let Some((agent, AgentState::Waiting, message)) = &p.agent else {
                return false;
            };
            p.pending_agent_input = None;
            (agent.clone(), message.clone())
        };
        self.announce_agent_input(pane, &agent, message.as_deref());
        true
    }

    fn announce_agent_input(self: &Rc<Self>, pane: PaneId, agent: &str, message: Option<&str>) {
        let id = self.notify_kind(
            Some(pane),
            &format!("{} needs input", crate::agents::display_name(agent)),
            message.unwrap_or(""),
            &format!("agent:{agent}"),
            Kind::AgentInput,
        );
        if let Some(p) = self.inner.borrow_mut().panes.get_mut(&pane) {
            p.agent_input_notice = Some(id);
        }
    }

    fn reconcile_terminal_agents(&self) -> bool {
        let mut i = self.inner.borrow_mut();
        let Inner { panes, notes, .. } = &mut *i;
        let mut changed = false;
        for pane in panes.values_mut() {
            let (updated, retired) = pane.reconcile_agent();
            changed |= updated;
            if let Some(id) = retired {
                notes.mark_read(id);
            }
        }
        changed
    }

    // ---- chrome -------------------------------------------------------------

    /// Refresh sidebar, status bar, badges and pane classes from the model.
    pub fn refresh(self: &Rc<Self>) {
        sidebar::rebuild(self);
        tabs::sync(self);
        usage_footer::refresh(self);
        let i = self.inner.borrow();
        let focused = i.state.active_workspace().map(|w| w.focused());
        // Flash the rim of a pane that takes focus from another pane of the
        // same tab (not at startup, not when switching workspace or tab).
        let flash = i.state.active_workspace().and_then(|ws| {
            let now = focused?;
            let before = i.panes.iter().find(|(_, p)| p.frame.has_css_class("focused")).map(|(id, _)| *id)?;
            (before != now && ws.tab_index_of(before).is_some() && ws.tab_index_of(before) == ws.tab_index_of(now)).then_some(now)
        });
        for (id, p) in &i.panes {
            set_class(&p.frame, "focused", Some(*id) == focused);
            if flash == Some(*id) {
                motion::once(&p.frame, "focus-flash", FOCUS_FLASH_MS);
            }
            set_class(&p.frame, "attention", i.notes.unread_for_pane(*id) > 0);
            p.chips
                .update(p.python_env.as_deref(), p.cwd.as_deref(), p.git.as_ref(), i.config.appearance.chips);
            compose_ui::sync(p, &i.config);
            p.agent_strip.sync(p, i.config.agents.status_strip);
        }
        // Desktop notifications go away once their entry has been seen.
        self.desktop.sync(|id| i.notes.is_unread(id));
        self.island.set_unread(i.notes.unread_total());
        let title = i.state.active_workspace().map(|w| w.name.clone()).unwrap_or_default();
        drop(i);
        self.sync_island();
        self.window.set_title(Some(&if title.is_empty() {
            "oxishell".to_string()
        } else {
            format!("{title} — oxishell")
        }));
    }

    /// Island name/dot and the background watermark follow the active workspace.
    fn sync_island(&self) {
        let i = self.inner.borrow();
        let Some(ws) = i.state.active_workspace() else {
            self.island.set_workspace("", island::Activity::None);
            self.watermark.set_label("");
            return;
        };
        let mut activity = island::Activity::None;
        for p in ws.panes().iter().filter_map(|id| i.panes.get(id)) {
            let a = match p.agent_state() {
                Some(AgentState::Waiting) => island::Activity::Waiting,
                Some(AgentState::Running) => island::Activity::Working,
                Some(AgentState::Idle) => island::Activity::Present,
                _ if p.fg_agent.is_some() => island::Activity::Present,
                _ => island::Activity::None,
            };
            activity = strongest(activity, a);
        }
        let show_mark = i.config.appearance.watermark;
        self.island.set_workspace(&ws.name, activity);
        if let Some(files) = self.file_panels.borrow().get(&ws.id) {
            let previous = self.watermark.parent().and_downcast::<gtk4::Overlay>();
            if previous.as_ref() != Some(&files.terminal_area) {
                if let Some(previous) = previous {
                    previous.remove_overlay(&self.watermark);
                }
                files.terminal_area.add_overlay(&self.watermark);
                files.terminal_area.set_clip_overlay(&self.watermark, true);
            }
        }
        let mark = if show_mark { ws.name.as_str() } else { "" };
        if self.watermark.label() != mark {
            self.watermark.set_label(mark);
        }
        self.watermark.set_visible(show_mark);
    }

    fn fit_sidebar_to_width(&self) {
        let want = self.inner.borrow().config.appearance.sidebar_visible && self.window.default_width() >= NARROW_WIDTH;
        if self.sidebar_shown() != want {
            self.show_sidebar(want);
        }
    }

    /// The file panel of the workspace holding `pane`.
    fn file_panel_of_pane(&self, pane: PaneId) -> Option<Rc<project_files::Panel>> {
        let workspace = self.inner.borrow().state.workspace_of(pane)?;
        self.file_panels.borrow().get(&workspace).cloned()
    }

    /// The sidebar's fade revealer, the split's start child.
    fn sidebar_reveal(&self) -> Option<gtk4::Revealer> {
        self.split.start_child().and_downcast()
    }

    /// Whether the sidebar is shown or fading in (not whether it is mapped).
    fn sidebar_shown(&self) -> bool {
        self.sidebar_reveal().is_some_and(|r| r.reveals_child())
    }

    fn show_sidebar(&self, show: bool) {
        if let Some(r) = self.sidebar_reveal() {
            if show {
                r.set_visible(true);
            }
            r.set_reveal_child(show);
        }
    }

    pub fn set_sidebar_visible(self: &Rc<Self>, v: bool) {
        self.show_sidebar(v);
        let changed = {
            let mut i = self.inner.borrow_mut();
            let c = i.config.appearance.sidebar_visible != v;
            i.config.appearance.sidebar_visible = v;
            c
        };
        if changed {
            self.save_config();
        }
    }

    pub fn save_config(&self) {
        let cfg = self.inner.borrow().config.clone();
        if let Err(e) = cfg.save_to(&Config::path()) {
            self.toast(&format!("Could not save settings: {e}"));
        }
    }

    /// Apply appearance, fonts, colors and shortcuts from the current config.
    pub fn apply_config(self: &Rc<Self>) {
        let (mode, name, autohide) = {
            let c = &self.inner.borrow().config.appearance;
            (c.mode.clone(), c.theme.clone(), c.autohide_buttons)
        };
        self.edge.set_autohide(autohide);
        let sm = adw::StyleManager::default();
        let (theme, found) = crate::theme::resolve(&name, sm.is_dark());
        if !found {
            self.toast(&format!("Theme {name:?} not found; using the default theme"));
        }
        let theme = if theme.native {
            // The default theme follows the Style setting / the system.
            sm.set_color_scheme(match mode.as_str() {
                "light" => adw::ColorScheme::ForceLight,
                "dark" => adw::ColorScheme::ForceDark,
                _ => adw::ColorScheme::Default,
            });
            crate::theme::default_theme(sm.is_dark())
        } else {
            // Other themes decide light/dark themselves, like Warp.
            sm.set_color_scheme(if theme.is_dark() {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            });
            theme
        };
        let (opacity, padding) = {
            let i = self.inner.borrow();
            (i.config.appearance.opacity, pane::padding_css(&i.config))
        };
        self.theme_css
            .load_from_string(&(theme.css() + &theme.opacity_css(opacity) + &padding));
        self.inner.borrow_mut().theme = theme;
        editor::apply_diff_settings(self);
        code_colours::restyle(self);
        {
            let w = self.weak();
            // The default theme re-colours terminals when the system switches light/dark.
            thread_local!(static HOOKED: Cell<bool> = const { Cell::new(false) });
            if !HOOKED.with(|h| h.replace(true)) {
                sm.connect_dark_notify(move |sm| {
                    if let Some(a) = w.upgrade() {
                        let native = a.inner.borrow().theme.native;
                        if native {
                            a.inner.borrow_mut().theme = crate::theme::default_theme(sm.is_dark());
                            a.apply_terminal_style();
                            code_colours::restyle(&a);
                        }
                    }
                });
            }
        }
        self.apply_terminal_style();
        self.rebuild_keymap();
        let autosave_delay = self.inner.borrow().config.editor.autosave_delay();
        for panel in self.file_panels.borrow().values() {
            panel.set_autosave(autosave_delay);
        }
        // Pane widgets that follow settings (e.g. the Compose launcher) update at once.
        self.refresh();
    }

    /// Switch theme by id, persist it and apply it to the whole window.
    pub fn set_theme(self: &Rc<Self>, id: &str) {
        self.inner.borrow_mut().config.appearance.theme = id.to_string();
        self.save_config();
        self.apply_config();
    }

    pub fn apply_terminal_style(&self) {
        let i = self.inner.borrow();
        for p in i.panes.values() {
            pane::style_terminal(&p.term, &i.config, i.font_scale, &i.theme);
            p.blocks.apply_style(&i.config, &i.theme);
        }
    }

    /// A command line was submitted in `pane`: start a command block for it
    /// and watch for its end (to notify when a long one finishes). `breaks`:
    /// line breaks inside the command.
    pub fn command_submitted(self: &Rc<Self>, pane: PaneId, cmd: Option<&str>, breaks: usize) {
        let Ok(i) = self.inner.try_borrow() else { return };
        let Some(p) = i.panes.get(&pane) else { return };
        if p.has_running_child() {
            return; // Enter inside a program (an agent, a REPL…), not a shell command
        }
        let w = self.weak();
        let cmd = cmd.unwrap_or("").trim().to_string();
        p.blocks.on_submit(
            breaks,
            p.cwd.as_deref(),
            p.git.as_ref().map(|g| g.branch.as_str()),
            crate::shellint::env_file(pane),
            Box::new(move |status, took| {
                if let Some(a) = w.upgrade() {
                    a.command_finished(pane, &cmd, status, took);
                }
            }),
        );
        drop(i);
        compose_ui::command_ran(self, pane);
    }

    /// A shell command ended. Long ones raise a notification unless the user
    /// is watching that pane (then the block header already says it).
    fn command_finished(self: &Rc<Self>, pane: PaneId, cmd: &str, status: i32, took: std::time::Duration) {
        let (enabled, min) = {
            let Ok(i) = self.inner.try_borrow() else { return };
            if !i.panes.contains_key(&pane) {
                return;
            }
            let n = &i.config.notifications;
            (n.command_finished, n.command_min_seconds)
        };
        // Git status (and ports) right away, not on the next tick.
        self.request_pane_meta(pane);
        if !enabled
            || cmd.is_empty()
            || took < std::time::Duration::from_secs(min)
            || crate::notify::is_agent_command(cmd)
            || self.pane_seen(Some(pane))
        {
            return;
        }
        let (title, body) = crate::notify::command_text(cmd, status, &blocks::fmt_duration(took));
        let kind = if status == 0 { Kind::CommandDone } else { Kind::CommandFailed };
        self.notify_kind(Some(pane), &title, &body, "command", kind);
    }

    fn rebuild_keymap(&self) {
        let shortcuts = self.inner.borrow().config.effective_shortcuts();
        let mut map = HashMap::new();
        for (action, accel) in shortcuts {
            if let Some((key, mods)) = gtk4::accelerator_parse(&accel) {
                map.insert((key.to_lower().into_glib(), mods), action);
            } else if !accel.is_empty() {
                self.toast(&format!("Invalid shortcut {accel:?} for {action}"));
            }
        }
        zoom::add_key_aliases(&mut map, &self.inner.borrow().config);
        self.inner.borrow_mut().keymap = map;
    }

    fn install_key_handler(self: &Rc<Self>) {
        let ctl = gtk4::EventControllerKey::new();
        ctl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let w = self.weak();
        ctl.connect_key_pressed(move |_, key, _, state| {
            let Some(a) = w.upgrade() else { return glib::Propagation::Proceed };
            let mods = state & gtk4::accelerator_get_default_mod_mask();
            // Settings has the window: its own keys, then only the Settings
            // shortcut (which closes it); everything else goes to its widgets.
            if settings::is_open(&a) {
                if settings::handle_key(&a, key, mods) {
                    return glib::Propagation::Stop;
                }
                let key = if key == gdk::Key::ISO_Left_Tab { gdk::Key::Tab } else { key };
                let action = a.inner.borrow().keymap.get(&(key.to_lower().into_glib(), mods)).cloned();
                if action.as_deref() == Some("settings") {
                    settings::close(&a);
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            if mods == primary_mask()
                && matches!(key.to_lower(), gdk::Key::f | gdk::Key::h)
                && editor::find_in_file(&a, key.to_lower() == gdk::Key::h)
            {
                return glib::Propagation::Stop;
            }
            if mods == primary_mask() && key.to_lower() == gdk::Key::s && editor::save_focused(&a) {
                return glib::Propagation::Stop;
            }
            // Shift+Tab arrives as ISO_Left_Tab; shortcuts name it Tab.
            let key = if key == gdk::Key::ISO_Left_Tab { gdk::Key::Tab } else { key };
            let action = a.inner.borrow().keymap.get(&(key.to_lower().into_glib(), mods)).cloned();
            if let Some(action) = action {
                if action == "next-change" || action == "prev-change" {
                    // Only while a diff tab is shown; otherwise F7 reaches the
                    // terminal program.
                    let dir = if action == "next-change" { 1 } else { -1 };
                    return if diff_view::step_shown(&a, dir) {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    };
                }
                if matches!(
                    action.as_str(),
                    "go-to-definition" | "go-back" | "highlight-block" | "dim-outside-block" | "suggest"
                ) {
                    // Only in an editor tab; a terminal program gets the key.
                    if !editor::has_focus(&a) {
                        return glib::Propagation::Proceed;
                    }
                }
                if action == "newline" || action == "newline-alt" {
                    // Only in a focused terminal; elsewhere (dialogs, entries)
                    // Shift/Ctrl+Enter keep their own meaning.
                    return if a.insert_newline(true) {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    };
                }
                a.run_action(&action);
                return glib::Propagation::Stop;
            }
            // Alt+1..9 (Cmd+1..9 on macOS, where Option+digit types a symbol)
            // selects workspace N.
            let workspace_mod = if cfg!(target_os = "macos") {
                gdk::ModifierType::META_MASK
            } else {
                gdk::ModifierType::ALT_MASK
            };
            if mods == workspace_mod {
                if let Some(d) = key.to_unicode().and_then(|c| c.to_digit(10)).filter(|d| (1..=9).contains(d)) {
                    let id = a.inner.borrow().state.workspaces.get(d as usize - 1).map(|w| w.id);
                    if let Some(id) = id {
                        a.select_workspace(id);
                        return glib::Propagation::Stop;
                    }
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(ctl);
    }

    fn install_actions(self: &Rc<Self>) {
        for (name, _, _) in crate::config::DEFAULT_SHORTCUTS {
            let act = gio::SimpleAction::new(name, None);
            let w = self.weak();
            let n = name.to_string();
            act.connect_activate(move |_, _| {
                if let Some(a) = w.upgrade() {
                    a.run_action(&n);
                }
            });
            self.app.add_action(&act);
        }
        for name in ["show-shortcuts", "about"] {
            let act = gio::SimpleAction::new(name, None);
            let w = self.weak();
            let n = name.to_string();
            act.connect_activate(move |_, _| {
                if let Some(a) = w.upgrade() {
                    a.run_action(&n);
                }
            });
            self.app.add_action(&act);
        }
        // Workspace colour / icon: "<id>:<value>", empty value = none.
        for name in ["ws-color", "ws-icon"] {
            let act = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let w = self.weak();
            let color = name == "ws-color";
            act.connect_activate(move |_, v| {
                let (Some(a), Some(arg)) = (w.upgrade(), v.and_then(|v| v.get::<String>())) else {
                    return;
                };
                let Some((id, value)) = arg.split_once(':').and_then(|(i, v)| Some((i.parse().ok()?, v))) else {
                    return;
                };
                let value = (!value.is_empty()).then_some(value);
                let r = if color {
                    a.set_workspace_look(id, Some(value), None)
                } else {
                    a.set_workspace_look(id, None, Some(value))
                };
                a.report(r);
            });
            self.app.add_action(&act);
        }
        // Parameterised actions (pane / workspace / notification ids).
        let ty = Some(glib::VariantTy::UINT64);
        for name in [
            "open-notification",
            "ws-rename",
            "ws-close",
            "tab-rename",
            "tab-close",
            "ws-move-up",
            "ws-move-down",
            "pane-split-right",
            "pane-split-down",
            "pane-close",
            "pane-copy",
            "pane-paste",
            "pane-search",
            "pane-resume-agent",
        ] {
            let act = gio::SimpleAction::new(name, ty);
            let w = self.weak();
            let n = name.to_string();
            act.connect_activate(move |_, v| {
                let (Some(a), Some(id)) = (w.upgrade(), v.and_then(|v| v.get::<u64>())) else {
                    return;
                };
                a.run_id_action(&n, id);
            });
            self.app.add_action(&act);
        }
    }

    pub fn run_id_action(self: &Rc<Self>, name: &str, id: u64) {
        match name {
            "open-notification" => self.open_notification(id),
            "ws-rename" => dialogs::rename_workspace(self, id),
            "tab-rename" => dialogs::rename_tab(self, id),
            "tab-close" => self.report(self.close_tab(id, false, true)),
            "ws-close" => {
                let _ = self.close_workspace(id, false, true);
            }
            "ws-move-up" | "ws-move-down" => {
                let idx = self.inner.borrow().state.workspaces.iter().position(|w| w.id == id);
                if let Some(idx) = idx {
                    let to = if name == "ws-move-up" { idx.saturating_sub(1) } else { idx + 1 };
                    let _ = self.move_workspace(id, to);
                }
            }
            "pane-split-right" => self.report(self.split(Some(id), Orient::Horizontal, None).map(|_| ())),
            "pane-split-down" => self.report(self.split(Some(id), Orient::Vertical, None).map(|_| ())),
            "pane-close" => self.report(self.close_pane(id, false, true)),
            "pane-copy" | "pane-paste" | "pane-search" => {
                let t = self.inner.borrow().panes.get(&id).map(|p| (p.term.clone(), p.search.clone()));
                if let Some((t, s)) = t {
                    match name {
                        "pane-copy" => t.copy_clipboard_format(vte4::Format::Text),
                        "pane-paste" => t.paste_clipboard(),
                        _ => s.set_search_mode(true),
                    }
                }
            }
            "pane-resume-agent" => self.resume_agent(id),
            _ => {}
        }
    }

    fn report(&self, r: Result<(), String>) {
        if let Err(e) = r {
            self.toast(&e);
        }
    }

    /// Type the agent's resume command into the pane. Only reachable from an
    /// explicit user choice (context menu / palette); the user still presses Enter.
    pub fn resume_agent(self: &Rc<Self>, pane: PaneId) {
        let cmd = self
            .inner
            .borrow()
            .panes
            .get(&pane)
            .and_then(|p| p.agent_session.clone())
            .and_then(|(agent, sess)| crate::agents::resume_command(&agent, &sess));
        match cmd {
            Some(cmd) => {
                if let Some(p) = self.inner.borrow().panes.get(&pane) {
                    p.send_input(cmd.as_bytes());
                }
                activity::resumed();
                self.focus_pane(pane);
            }
            None => self.toast("No resumable agent session recorded for this pane"),
        }
    }

    /// Start a new line in the focused pane's input without submitting it
    /// (see `shellint::newline_input`). False when the program in front has
    /// no such notion, so the key should reach it unchanged.
    pub fn insert_newline(&self, require_focus: bool) -> bool {
        let Some(pane) = self.focused_pane() else { return false };
        let i = self.inner.borrow();
        let Some(p) = i.panes.get(&pane) else { return false };
        if require_focus && !p.term.has_focus() {
            return false;
        }
        let fg = if p.has_running_child() {
            // Checked now: the sidebar's agent detection runs every few seconds.
            let agent = crate::meta::foreground_pgrp(p.pty_fd())
                .filter(|pg| *pg > 0)
                .and_then(|pg| crate::meta::comm(pg).and_then(|c| crate::meta::agent_for_process(&c, &crate::meta::cmdline(pg))))
                .or(p.fg_agent);
            agent.map_or(crate::shellint::Foreground::Program, crate::shellint::Foreground::Agent)
        } else {
            crate::shellint::Foreground::Shell(&p.shell)
        };
        match crate::shellint::newline_input(fg) {
            Some(bytes) => {
                p.send_input(bytes);
                true
            }
            None => false,
        }
    }

    pub fn run_action(self: &Rc<Self>, action: &str) {
        let focused = self.focused_pane();
        let term = focused.and_then(|p| self.inner.borrow().panes.get(&p).map(|p| (p.term.clone(), p.search.clone())));
        match action {
            "new-workspace" => {
                let cwd = focused.and_then(|p| self.inner.borrow().panes.get(&p).and_then(|p| p.cwd.clone()));
                self.report(self.new_workspace(None, cwd).map(|_| ()));
            }
            "open-folder" => sidebar::choose_folder(self),
            "close-workspace" => {
                if let Some(w) = self.inner.borrow().state.active {
                    let _ = self.close_workspace(w, false, true);
                }
            }
            "rename-workspace" => {
                let w = self.inner.borrow().state.active;
                if let Some(w) = w {
                    dialogs::rename_workspace(self, w);
                }
            }
            "next-workspace" | "prev-workspace" => {
                let id = self
                    .inner
                    .borrow_mut()
                    .state
                    .select_relative(if action == "next-workspace" { 1 } else { -1 });
                if let Some(id) = id {
                    self.select_workspace(id);
                }
            }
            "split-right" => self.report(self.split(None, Orient::Horizontal, None).map(|_| ())),
            "split-down" => self.report(self.split(None, Orient::Vertical, None).map(|_| ())),
            "new-tab" => self.report(self.new_tab(None, None).map(|_| ())),
            "next-tab" => self.cycle_tab(1),
            "prev-tab" => self.cycle_tab(-1),
            "close-pane" if editor::shown(self).is_some() => {
                if let Some((wid, doc)) = editor::shown(self) {
                    editor::close(self, wid, doc.id);
                }
            }
            "close-pane" => {
                if let Some(p) = focused {
                    self.report(self.close_pane(p, false, true));
                }
            }
            "focus-left" => self.focus_direction(Direction::Left),
            "focus-right" => self.focus_direction(Direction::Right),
            "focus-up" => self.focus_direction(Direction::Up),
            "focus-down" => self.focus_direction(Direction::Down),
            "copy" => {
                if !editor::copy_text(self) {
                    if let Some((t, _)) = term {
                        t.copy_clipboard_format(vte4::Format::Text);
                    }
                }
            }
            "paste" => {
                // In an editor tab, paste there; in the explorer, nowhere.
                if editor::paste_text(self) || editor::has_focus(self) || project_files::has_focus(self) {
                } else {
                    if let Some((t, _)) = term {
                        t.paste_clipboard();
                    }
                }
            }
            "search" => {
                if let Some((_, s)) = term {
                    s.set_search_mode(!s.is_search_mode());
                }
            }
            "command-palette" => dialogs::command_palette(self),
            "explore-project" => project_files::explore(self),
            "source-control" => project_files::show_source_control(self),
            "scm-commit" => project_files::scm_command(self, "commit"),
            "scm-stage-all" => project_files::scm_command(self, "stage-all"),
            "scm-pull" => project_files::scm_command(self, "pull"),
            "scm-push" => project_files::scm_command(self, "push"),
            "next-change" => {
                diff_view::step_shown(self, 1);
            }
            "prev-change" => {
                diff_view::step_shown(self, -1);
            }
            "go-to-definition" => code_nav::go_at_cursor(self),
            "go-back" => code_nav::go_back(self),
            "highlight-block" => code_colours::focus_block(self, code_colours::Focus::Highlight),
            "dim-outside-block" => code_colours::focus_block(self, code_colours::Focus::Dim),
            "suggest" => code_suggest::show_or_details(self),
            "compose-files" => {
                if let Some(p) = focused {
                    compose_ui::open_picker(self, p);
                }
            }
            "toggle-sidebar" => {
                // Toggle what is on screen (it may be auto-hidden in a narrow window).
                let shown = self.sidebar_shown();
                self.set_sidebar_visible(!shown);
            }
            "newline" | "newline-alt" => {
                self.insert_newline(false);
            }
            "jump-unread" => {
                if self.jump_to_unread().is_none() {
                    self.toast("No unread notifications");
                }
            }
            "notifications" => self.notif_button.popup(),
            "zoom-in" | "zoom-out" | "zoom-reset" if editor::zoom_shown(self, action) => {}
            "zoom-in" | "zoom-out" | "zoom-reset" => {
                let scale = {
                    let mut i = self.inner.borrow_mut();
                    i.font_scale = match action {
                        "zoom-in" => (i.font_scale + 0.1).min(3.0),
                        "zoom-out" => (i.font_scale - 0.1).max(0.5),
                        _ => 1.0,
                    };
                    i.font_scale
                };
                self.apply_terminal_style();
                // Editor and diff tabs, the workspaces sidebar, the explorer and Source
                // Control zoom along; tabs, header and status bar keep their size.
                self.zoom_css.load_from_string(&zoom::css(scale));
                self.split.set_position(self.sidebar_width.get());
                editor::text_size_changed(self);
            }
            "settings" if settings::is_open(self) => settings::close(self),
            "settings" => settings::show(self, None),
            "command-history" => dialogs::command_history(self),
            "show-shortcuts" => dialogs::shortcuts_help(self),
            "about" => dialogs::about(self),
            other => self.toast(&format!("Unknown action {other}")),
        }
    }

    // ---- metadata -----------------------------------------------------------

    /// Ask the worker for fresh metadata. `active_only` limits it to the visible
    /// workspace; `force_ports` checks their ports now instead of when due.
    pub fn request_meta(&self, active_only: bool, force_ports: bool) {
        let jobs: Vec<(PaneId, bool)> = {
            let i = self.inner.borrow();
            let active = i.state.active;
            i.state
                .all_panes()
                .into_iter()
                .filter(|(wid, _)| !active_only || Some(*wid) == active)
                // Ports: every pass for the visible workspace; background ones on the slower full pass.
                .map(|(wid, pid)| (pid, Some(wid) == active || !active_only))
                .collect()
        };
        for (pid, ports) in jobs {
            if let Some(mut job) = self.meta_job(pid, ports) {
                job.force_ports = force_ports;
                let _ = self.meta_tx.send(job);
            }
        }
    }

    /// The main window is minimized or suspended.
    pub fn is_hidden(&self) -> bool {
        self.hidden.get()
    }

    /// Enter or leave hidden-window mode: the status strip pauses, the agent ring
    /// stops turning (`window-hidden` class), and the 3 s tick only refreshes
    /// running Compose stacks (see `request_hidden_meta`).
    /// Becoming visible refreshes the visible workspace at once, ports included.
    pub fn set_hidden(self: &Rc<Self>, hidden: bool) {
        if self.hidden.replace(hidden) == hidden {
            return;
        }
        self.system_status.set_hidden(hidden);
        // Stops the agent ring's endless rotation while nobody can see it.
        set_class(&self.window, "window-hidden", hidden);
        if !hidden {
            self.request_meta(true, true);
        }
    }

    /// The 3 s tick while hidden: only panes of the visible workspace that run a
    /// Compose stack, for its state and crash notifications (no ports, no git).
    pub fn request_hidden_meta(&self) {
        let pids = {
            let i = self.inner.borrow();
            let with_stack: HashSet<PaneId> = i
                .panes
                .iter()
                .filter(|(_, p)| p.compose.stack.is_some())
                .map(|(&id, _)| id)
                .collect();
            meta_worker::hidden_jobs(&i.state, &with_stack)
        };
        for pid in pids {
            if let Some(mut job) = self.meta_job(pid, false) {
                job.compose_only = true;
                let _ = self.meta_tx.send(job);
            }
        }
    }

    /// Ask the worker for fresh metadata of one pane (ports when it is in the
    /// visible workspace, as on the 3 s pass).
    pub fn request_pane_meta(&self, pane: PaneId) {
        let ports = {
            let i = self.inner.borrow();
            i.state.active.is_some() && i.state.workspace_of(pane) == i.state.active
        };
        if let Some(job) = self.meta_job(pane, ports) {
            let _ = self.meta_tx.send(job);
        }
    }

    /// The meta worker job for pane `pid` (None when its shell has not started).
    /// Takes the pane's pending Compose rescan request.
    pub fn meta_job(&self, pid: PaneId, ports: bool) -> Option<meta_worker::Job> {
        let mut i = self.inner.borrow_mut();
        let compose = i.config.compose.clone();
        let p = i.panes.get_mut(&pid)?;
        let child = p.pid.get()?;
        let rescan = std::mem::take(&mut p.compose.rescan);
        Some(meta_worker::Job {
            pane: pid,
            shell_pid: child,
            pty_fd: p.pty_fd(),
            ports,
            force_ports: false,
            compose_only: false,
            env_file: crate::shellint::env_file(pid),
            compose_cmd: compose.enabled.then(|| compose.command.clone()),
            rescan,
            ps_of: p
                .compose
                .stack
                .as_ref()
                .filter(|s| compose.enabled && !s.capturing)
                .map(|s| (s.cmd.clone(), s.file.clone(), s.context.clone())),
        })
    }

    // ---- sessions -----------------------------------------------------------

    pub fn schedule_save(self: &Rc<Self>) {
        if self.save_pending.replace(true) {
            return;
        }
        let w = self.weak();
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            if let Some(a) = w.upgrade() {
                a.save_pending.set(false);
                if !a.quitting.get() {
                    a.save_session(false);
                }
            }
        });
    }

    pub fn snapshot(&self) -> Snapshot {
        let i = self.inner.borrow();
        let panes = i
            .panes
            .iter()
            .map(|(id, p)| {
                let (agent, sess) = p.agent_session.clone().map(|(a, s)| (Some(a), Some(s))).unwrap_or((None, None));
                (
                    *id,
                    PaneSnapshot {
                        cwd: p.cwd.as_ref().map(|c| c.display().to_string()),
                        agent,
                        agent_session: sess,
                    },
                )
            })
            .collect();
        Snapshot {
            version: crate::session::VERSION,
            state: i.state.clone(),
            panes,
        }
    }

    pub fn save_session(&self, with_scrollback: bool) {
        let (restore, lines) = {
            let c = &self.inner.borrow().config;
            (c.session.restore, c.session.replay_lines)
        };
        if !restore {
            return;
        }
        if let Err(e) = self.snapshot().save(&crate::session::session_path()) {
            eprintln!("oxishell: saving session failed: {e}");
        }
        if lines == 0 {
            // Replay off: keep no terminal output on disk.
            crate::session::prune_scrollback(&[]);
        } else if with_scrollback {
            let i = self.inner.borrow();
            for (id, p) in &i.panes {
                if let Err(e) = crate::session::save_scrollback(*id, &p.scrollback_text(lines), lines) {
                    eprintln!("oxishell: saving scrollback failed: {e}");
                }
            }
        }
    }

    fn restore(self: &Rc<Self>, mut snap: Snapshot) {
        // Older sessions have no project anchor; their saved first-pane cwd is
        // the best available approximation of the original project.
        for ws in &mut snap.state.workspaces {
            if ws.project_dir.is_none() {
                ws.project_dir = ws
                    .tabs
                    .first()
                    .and_then(|t| t.layout.panes().into_iter().next())
                    .and_then(|p| snap.panes.get(&p))
                    .and_then(|p| p.cwd.as_ref())
                    .map(PathBuf::from)
                    .or_else(|| Some(crate::paths::home()));
            }
        }
        let lines = self.inner.borrow().config.session.replay_lines;
        let active = snap.state.active;
        let workspaces: Vec<_> = snap.state.workspaces.iter().map(|w| (w.id, w.panes())).collect();
        self.inner.borrow_mut().state = snap.state;
        for (wid, panes) in workspaces {
            self.add_page(wid);
            for p in panes {
                let ps = snap.panes.get(&p).cloned().unwrap_or_default();
                let cwd = ps.cwd.map(PathBuf::from).filter(|d| d.is_dir());
                let text = if lines == 0 {
                    None
                } else {
                    crate::session::load_scrollback(p, lines)
                };
                self.create_pane(wid, p, cwd, text);
                if let (Some(a), Some(s)) = (ps.agent, ps.agent_session) {
                    if let Some(pane) = self.inner.borrow_mut().panes.get_mut(&p) {
                        pane.agent_session = Some((a, s));
                    }
                }
            }
            self.rebuild_workspace(wid);
        }
        if let Some(a) = active.or_else(|| self.inner.borrow().state.workspaces.first().map(|w| w.id)) {
            self.select_workspace(a);
        }
        let resumable = self.inner.borrow().panes.values().filter(|p| p.agent_session.is_some()).count();
        if resumable > 0 {
            self.toast(&format!(
                "{resumable} agent session(s) can be resumed from the pane menu or command palette"
            ));
        }
    }

    fn shutdown_panes(&self) {
        let panes: Vec<_> = self.inner.borrow_mut().panes.drain().collect();
        for (_, p) in panes {
            p.hangup();
        }
    }
}

/// The more urgent of two activities (Waiting > Working > Present > None).
fn strongest(a: island::Activity, b: island::Activity) -> island::Activity {
    use island::Activity::*;
    let rank = |x| match x {
        Waiting => 3,
        Working => 2,
        Present => 1,
        None => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

fn set_class(w: &impl IsA<gtk4::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}
