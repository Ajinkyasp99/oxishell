//! Viewer pages of file tabs: images and read-only tables (CSV/TSV and
//! spreadsheets). Each viewer watches its file and reloads by itself when
//! another program rewrites it, keeping zoom, scroll and the open sheet.
//! Same on Linux and macOS; zoom keys are the app's zoom actions (Ctrl on
//! Linux, ⌘ on macOS) and Ctrl/⌘ + wheel.

use crate::viewers::{self, Kind, ReadError, Sheet};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, gio, glib, graphene, Orientation};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const ZOOM_STEPS: [f64; 7] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0];
/// How long "Reloaded from disk" and the changed-row tint stay.
const FLASH: Duration = Duration::from_secs(3);
/// A read that fails for less than this (a file being rewritten) keeps the
/// last good content on screen.
const ERROR_GRACE: Duration = Duration::from_millis(500);

/// The next zoom step above (`up`) or below `current`.
pub(super) fn next_zoom(current: f64, up: bool) -> f64 {
    const EPS: f64 = 1e-6;
    if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|s| *s > current + EPS)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|s| *s < current - EPS)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// The scale that fits an image into the view, never above 100%.
pub(super) fn fit_scale(img_w: i32, img_h: i32, view_w: i32, view_h: i32) -> f64 {
    if img_w <= 0 || img_h <= 0 || view_w <= 0 || view_h <= 0 {
        return 1.0;
    }
    (view_w as f64 / img_w as f64).min(view_h as f64 / img_h as f64).min(1.0)
}

/// "Fit · 56%" in Fit mode, else "150%".
fn zoom_text(zoom: Option<f64>, fit: f64) -> String {
    match zoom {
        Some(z) => format!("{}%", (z * 100.0).round()),
        None => format!("Fit · {}%", (fit * 100.0).round()),
    }
}

/// Column titles for a table whose widest row has `widest` cells.
fn column_titles(header: &[String], widest: usize) -> Vec<String> {
    (0..widest.max(header.len()))
        .map(|i| match header.get(i).map(|h| h.trim()) {
            Some(h) if !h.is_empty() => h.to_string(),
            _ => format!("Column {}", i + 1),
        })
        .collect()
}

/// 200000 → "200,000".
fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Keep the last good content and read again shortly.
    Keep,
    ShowError,
}

fn reload_outcome(shown_ok: bool, failing_for: Duration) -> Outcome {
    if shown_ok && failing_for < ERROR_GRACE {
        Outcome::Keep
    } else {
        Outcome::ShowError
    }
}

// ---- zoomable picture ------------------------------------------------------

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ZoomPicture {
        pub texture: RefCell<Option<gdk::Texture>>,
        /// None: fit into the allocation.
        pub zoom: Cell<Option<f64>>,
        pub fit: Cell<f64>,
        pub on_fit: RefCell<Option<Rc<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZoomPicture {
        const NAME: &'static str = "OxishellZoomPicture";
        type Type = super::ZoomPicture;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for ZoomPicture {}

    impl WidgetImpl for ZoomPicture {
        fn measure(&self, orientation: Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let Some(t) = self.texture.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            let dim = if orientation == Orientation::Horizontal {
                t.width()
            } else {
                t.height()
            };
            match self.zoom.get() {
                Some(z) => {
                    let size = (dim as f64 * z).round() as i32;
                    (size, size, -1, -1)
                }
                None => (0, dim, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(t) = self.texture.borrow().clone() else { return };
            let fit = fit_scale(t.width(), t.height(), width, height);
            if (fit - self.fit.get()).abs() > 1e-4 {
                self.fit.set(fit);
                // Not while allocating: the label it updates is elsewhere in the window.
                if let Some(f) = self.on_fit.borrow().clone() {
                    glib::idle_add_local_once(move || f());
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let Some(t) = self.texture.borrow().clone() else { return };
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let scale = self.zoom.get().unwrap_or(self.fit.get()) as f32;
            let (iw, ih) = (t.width() as f32 * scale, t.height() as f32 * scale);
            let rect = graphene::Rect::new(((w - iw) / 2.0).max(0.0).floor(), ((h - ih) / 2.0).max(0.0).floor(), iw, ih);
            // A checkerboard under the image shows transparent areas.
            let dark = libadwaita::StyleManager::default().is_dark();
            let (a, b) = if dark { (0.17, 0.21) } else { (0.86, 0.98) };
            let tile = graphene::Rect::new(0.0, 0.0, 16.0, 16.0);
            snapshot.push_repeat(&rect, Some(&tile));
            snapshot.append_color(&gdk::RGBA::new(a, a, a, 1.0), &tile);
            snapshot.append_color(&gdk::RGBA::new(b, b, b, 1.0), &graphene::Rect::new(0.0, 0.0, 8.0, 8.0));
            snapshot.append_color(&gdk::RGBA::new(b, b, b, 1.0), &graphene::Rect::new(8.0, 8.0, 8.0, 8.0));
            snapshot.pop();
            let filter = if scale < 1.0 {
                gtk4::gsk::ScalingFilter::Trilinear
            } else if scale > 1.0 {
                gtk4::gsk::ScalingFilter::Nearest
            } else {
                gtk4::gsk::ScalingFilter::Linear
            };
            snapshot.append_scaled_texture(&t, filter, &rect);
        }
    }
}

glib::wrapper! {
    /// A picture drawn at a zoom, or fitted into its allocation.
    pub struct ZoomPicture(ObjectSubclass<imp::ZoomPicture>) @extends gtk4::Widget, @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl ZoomPicture {
    fn new() -> Self {
        let p: Self = glib::Object::new();
        p.imp().fit.set(1.0);
        p
    }

    fn set_texture(&self, texture: Option<&gdk::Texture>) {
        self.imp().texture.replace(texture.cloned());
        self.queue_resize();
        self.queue_draw();
    }

    fn set_zoom(&self, zoom: Option<f64>) {
        self.imp().zoom.set(zoom);
        let align = if zoom.is_some() { gtk4::Align::Center } else { gtk4::Align::Fill };
        self.set_halign(align);
        self.set_valign(align);
        self.queue_resize();
        self.queue_draw();
    }
}

// ---- image viewer ------------------------------------------------------------

/// Read and decode an image (on a worker thread). WebP is decoded here, as
/// neither Linux nor macOS ships a gdk-pixbuf loader for it by default.
fn decode_image(path: &Path, bytes: Vec<u8>) -> Result<gdk::Texture, String> {
    let fail = |_| "Couldn't decode this image.".to_string();
    let webp = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webp"));
    if webp {
        let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::WebP)
            .map_err(|_| "Couldn't decode this image.".to_string())?
            .to_rgba8();
        let (w, h) = rgba.dimensions();
        let texture = gdk::MemoryTexture::new(
            w as i32,
            h as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(rgba.into_raw()),
            w as usize * 4,
        );
        return Ok(texture.upcast());
    }
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).map_err(fail)
}

pub(super) struct ImageView {
    pub root: gtk4::ScrolledWindow,
    pub controls: gtk4::Box,
    picture: ZoomPicture,
    label: gtk4::Label,
    fit: gtk4::Button,
    actual: gtk4::Button,
    on_zoom: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ImageView {
    fn new() -> Rc<Self> {
        let picture = ZoomPicture::new();
        picture.set_widget_name("image-view");
        picture.set_focusable(true);
        picture.update_property(&[gtk4::accessible::Property::Label("Image")]);
        let root = gtk4::ScrolledWindow::builder().child(&picture).hexpand(true).vexpand(true).build();
        root.add_css_class("image-viewer");
        let button = |icon: Option<&str>, label: Option<&str>, tooltip: &str, name: &str| {
            let b = gtk4::Button::builder()
                .tooltip_text(tooltip)
                .focus_on_click(false)
                .valign(gtk4::Align::Center)
                .build();
            if let Some(icon) = icon {
                b.set_icon_name(icon);
            }
            if let Some(label) = label {
                b.set_label(label);
            }
            b.add_css_class("flat");
            b.set_widget_name(name);
            b
        };
        let (zoom_in_key, zoom_out_key) = if cfg!(target_os = "macos") {
            ("⌘=", "⌘−")
        } else {
            ("Ctrl+=", "Ctrl+−")
        };
        let out = button(
            Some("zoom-out-symbolic"),
            None,
            &format!("Zoom Out ({zoom_out_key})"),
            "image-zoom-out",
        );
        let into = button(Some("zoom-in-symbolic"), None, &format!("Zoom In ({zoom_in_key})"), "image-zoom-in");
        let fit = button(None, Some("Fit"), "Fit to the tab", "image-fit");
        let actual = button(None, Some("100%"), "Actual size", "image-actual");
        let label = gtk4::Label::builder().width_chars(9).build();
        label.set_widget_name("image-zoom-label");
        label.add_css_class("viewer-zoom-label");
        let controls = gtk4::Box::new(Orientation::Horizontal, 2);
        for w in [
            out.upcast_ref::<gtk4::Widget>(),
            label.upcast_ref(),
            into.upcast_ref(),
            fit.upcast_ref(),
            actual.upcast_ref(),
        ] {
            controls.append(w);
        }
        let view = Rc::new(Self {
            root,
            controls,
            picture,
            label,
            fit,
            actual,
            on_zoom: RefCell::new(None),
        });
        for (b, action) in [
            (&out, "zoom-out"),
            (&into, "zoom-in"),
            (&view.fit, "zoom-reset"),
            (&view.actual, "zoom-actual"),
        ] {
            let weak = Rc::downgrade(&view);
            b.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.zoom(action);
                }
            });
        }
        {
            let weak = Rc::downgrade(&view);
            *view.picture.imp().on_fit.borrow_mut() = Some(Rc::new(move || {
                if let Some(v) = weak.upgrade() {
                    v.sync();
                }
            }));
        }
        // Ctrl (⌘ on macOS) + wheel zooms the image, as it zooms terminals.
        let scroll =
            gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE);
        scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(&view);
        scroll.connect_scroll(move |c, _, dy| {
            let mods = c.current_event_state() & gtk4::accelerator_get_default_mod_mask();
            match (super::zoom::scroll_action(mods, dy), weak.upgrade()) {
                (Some(action), Some(v)) => {
                    v.zoom(action);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        view.root.add_controller(scroll);
        let click = gtk4::GestureClick::new();
        let picture = view.picture.downgrade();
        click.connect_pressed(move |_, _, _, _| {
            if let Some(p) = picture.upgrade() {
                p.grab_focus();
            }
        });
        view.root.add_controller(click);
        view.picture.set_zoom(None);
        view.sync();
        view
    }

    fn set_texture(&self, texture: &gdk::Texture) {
        self.picture.set_texture(Some(texture));
        self.sync();
    }

    /// `zoom-in`, `zoom-out`, `zoom-reset` (Fit) or `zoom-actual` (100%).
    pub fn zoom(&self, action: &str) {
        let current = self.picture.imp().zoom.get().unwrap_or(self.picture.imp().fit.get());
        let zoom = match action {
            "zoom-in" => Some(next_zoom(current, true)),
            "zoom-out" => Some(next_zoom(current, false)),
            "zoom-actual" => Some(1.0),
            _ => None,
        };
        self.picture.set_zoom(zoom);
        self.sync();
    }

    fn zoom_label(&self) -> String {
        zoom_text(self.picture.imp().zoom.get(), self.picture.imp().fit.get())
    }

    fn sync(&self) {
        let zoom = self.picture.imp().zoom.get();
        self.label.set_label(&self.zoom_label());
        for (b, on) in [(&self.fit, zoom.is_none()), (&self.actual, zoom == Some(1.0))] {
            if on {
                b.add_css_class("toggle-on");
            } else {
                b.remove_css_class("toggle-on");
            }
        }
        let f = self.on_zoom.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }
}

// ---- table viewer ------------------------------------------------------------

/// One row of the table model.
struct RowItem {
    number: usize,
    sheet: Rc<Sheet>,
    changed: bool,
}

pub(super) struct TableView {
    pub root: gtk4::Box,
    view: gtk4::ColumnView,
    scroll: gtk4::ScrolledWindow,
    store: gio::ListStore,
    banner: gtk4::Label,
    tabs: gtk4::Box,
    tab_scroll: gtk4::ScrolledWindow,
    sheets: RefCell<Vec<Rc<Sheet>>>,
    current: Cell<usize>,
    titles: RefCell<Vec<String>>,
    sheet_generation: Cell<u64>,
}

impl TableView {
    fn new() -> Rc<Self> {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk4::ColumnView::new(Some(gtk4::NoSelection::new(Some(store.clone()))));
        view.set_widget_name("table-view");
        view.add_css_class("viewer-table");
        view.set_reorderable(false);
        view.set_show_column_separators(true);
        let scroll = gtk4::ScrolledWindow::builder().child(&view).hexpand(true).vexpand(true).build();
        let banner = gtk4::Label::builder().xalign(0.0).visible(false).build();
        banner.set_widget_name("table-banner");
        banner.add_css_class("viewer-banner");
        let tabs = gtk4::Box::new(Orientation::Horizontal, 0);
        tabs.set_widget_name("sheet-tabs");
        tabs.add_css_class("sheet-tabs");
        let tab_scroll = gtk4::ScrolledWindow::builder()
            .child(&tabs)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .visible(false)
            .build();
        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.append(&banner);
        root.append(&scroll);
        root.append(&tab_scroll);
        Rc::new(Self {
            root,
            view,
            scroll,
            store,
            banner,
            tabs,
            tab_scroll,
            sheets: RefCell::default(),
            current: Cell::new(0),
            titles: RefCell::default(),
            sheet_generation: Cell::new(0),
        })
    }

    pub fn sheet_count(&self) -> usize {
        self.sheets.borrow().len()
    }

    /// Show `sheets`, keeping the open sheet (by name) and the scroll
    /// position. `highlight` tints rows that are new or changed.
    fn set_sheets(self: &Rc<Self>, sheets: Vec<Sheet>, highlight: bool) {
        let (current, changed) = {
            let old = self.sheets.borrow();
            let name = old.get(self.current.get()).map(|s| s.name.clone());
            let current = name.and_then(|n| sheets.iter().position(|s| s.name == n)).unwrap_or(0);
            let changed = match (old.get(self.current.get()), sheets.get(current)) {
                (Some(o), Some(n)) if highlight => viewers::changed_rows(o, n),
                _ => Vec::new(),
            };
            (current, changed)
        };
        self.sheets.replace(sheets.into_iter().map(Rc::new).collect());
        self.current.set(current);
        self.build_tabs();
        self.show_sheet(&changed, true);
    }

    fn build_tabs(self: &Rc<Self>) {
        while let Some(c) = self.tabs.first_child() {
            self.tabs.remove(&c);
        }
        let sheets = self.sheets.borrow();
        self.tab_scroll.set_visible(sheets.len() > 1);
        for (i, sheet) in sheets.iter().enumerate() {
            let b = gtk4::Button::with_label(&sheet.name);
            b.set_widget_name(&format!("sheet-{i}"));
            b.add_css_class("flat");
            b.add_css_class("sheet-tab");
            if i == self.current.get() {
                b.add_css_class("current");
            }
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(t) = weak.upgrade() {
                    if t.current.replace(i) != i {
                        t.build_tabs();
                        t.show_sheet(&[], false);
                    }
                }
            });
            self.tabs.append(&b);
        }
    }

    fn show_sheet(self: &Rc<Self>, changed: &[usize], preserve_scroll: bool) {
        let generation = self.sheet_generation.get().wrapping_add(1);
        self.sheet_generation.set(generation);
        let x = self.scroll.hadjustment();
        let y = self.scroll.vadjustment();
        let position = if preserve_scroll { (x.value(), y.value()) } else { (0.0, 0.0) };
        let sheet = self.sheets.borrow().get(self.current.get()).cloned().unwrap_or_default();
        let widest = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
        let titles = column_titles(&sheet.header, widest);
        if *self.titles.borrow() != titles {
            self.set_columns(&titles);
            self.titles.replace(titles);
        }
        // changed_rows returns ascending indices, so walk both lists once.
        let mut changes = changed.iter().copied().peekable();
        let items: Vec<_> = (0..sheet.rows.len())
            .map(|i| {
                glib::BoxedAnyObject::new(RowItem {
                    number: i + 1,
                    sheet: sheet.clone(),
                    changed: changes.next_if_eq(&i).is_some(),
                })
            })
            .collect();
        self.store.splice(0, self.store.n_items(), &items);
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if weak.upgrade().is_some_and(|t| t.sheet_generation.get() == generation) {
                x.set_value(position.0);
                y.set_value(position.1);
            }
        });
        self.banner.set_visible(sheet.total_rows > sheet.rows.len());
        self.banner.set_label(&format!(
            "Showing the first {} of {} rows",
            group_thousands(sheet.rows.len()),
            group_thousands(sheet.total_rows)
        ));
        // Expire the tint without rebinding rows or disturbing the scroll position.
        if changed.is_empty() {
            self.view.remove_css_class("highlighting");
        } else {
            self.view.add_css_class("highlighting");
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(FLASH, move || {
                if let Some(t) = weak.upgrade().filter(|t| t.sheet_generation.get() == generation) {
                    t.view.remove_css_class("highlighting");
                }
            });
        }
    }

    fn set_columns(&self, titles: &[String]) {
        let columns = self.view.columns();
        while let Some(c) = columns.item(0).and_downcast::<gtk4::ColumnViewColumn>() {
            self.view.remove_column(&c);
        }
        let number = gtk4::ColumnViewColumn::new(Some("#"), Some(Self::factory(None)));
        number.set_fixed_width(56);
        self.view.append_column(&number);
        for (i, title) in titles.iter().enumerate() {
            let column = gtk4::ColumnViewColumn::new(Some(title), Some(Self::factory(Some(i))));
            column.set_resizable(true);
            self.view.append_column(&column);
        }
    }

    /// Cells of column `index`, or the row numbers for `None`.
    fn factory(index: Option<usize>) -> gtk4::SignalListItemFactory {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk4::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .max_width_chars(40)
                .single_line_mode(true)
                .build();
            label.add_css_class("table-cell");
            if let Some(item) = item.downcast_ref::<gtk4::ListItem>() {
                item.set_child(Some(&label));
            }
        });
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let (Some(label), Some(obj)) = (
                item.child().and_downcast::<gtk4::Label>(),
                item.item().and_downcast::<glib::BoxedAnyObject>(),
            ) else {
                return;
            };
            let row = obj.borrow::<RowItem>();
            let text = match index {
                None => row.number.to_string(),
                Some(i) => row.sheet.rows[row.number - 1].get(i).cloned().unwrap_or_default(),
            };
            let numeric = index.is_none() || viewers::is_numeric(&text);
            label.set_xalign(if numeric { 1.0 } else { 0.0 });
            label.set_label(&text);
            label.set_tooltip_text(Some(text.as_str()).filter(|t| index.is_some() && t.chars().count() > 40));
            for (class, on) in [
                ("row-number", index.is_none()),
                ("zebra", row.number.is_multiple_of(2)),
                ("changed", row.changed),
            ] {
                if on {
                    label.add_css_class(class);
                } else {
                    label.remove_css_class(class);
                }
            }
        });
        factory
    }
}

// ---- the viewer page of a file tab ------------------------------------------

enum Viewer {
    Image(Rc<ImageView>),
    Table(Rc<TableView>),
}

enum Content {
    Unchanged,
    Image(gdk::Texture),
    Table { sheets: Vec<Sheet>, can_edit: bool },
}

enum LoadError {
    Read(ReadError),
    Decode(String),
}

impl LoadError {
    fn message(&self) -> String {
        match self {
            Self::Read(e) => e.message(),
            Self::Decode(m) => m.clone(),
        }
    }
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Read and parse `path` (on a worker thread): the content, a hash of the
/// bytes and their size.
fn read_content(kind: Kind, path: &Path, previous: Option<u64>) -> Result<(Content, u64, u64), LoadError> {
    let max = if kind == Kind::Image {
        viewers::MAX_IMAGE_BYTES
    } else {
        viewers::MAX_TABLE_BYTES
    };
    let bytes = viewers::read_capped(path, max).map_err(LoadError::Read)?;
    let (digest, size) = (hash(&bytes), bytes.len() as u64);
    if previous == Some(digest) {
        return Ok((Content::Unchanged, digest, size));
    }
    let content = match kind {
        Kind::Image => Content::Image(decode_image(path, bytes).map_err(LoadError::Decode)?),
        Kind::Delimited => {
            let can_edit = size <= super::editor::MAX_PREVIEW_BYTES && !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok();
            let text = viewers::decode_text(&bytes);
            let sheet = viewers::parse_delimited(&text, viewers::delimiter_for(path, &text));
            Content::Table {
                sheets: vec![sheet],
                can_edit,
            }
        }
        Kind::Workbook => Content::Table {
            sheets: viewers::parse_workbook(bytes).map_err(LoadError::Decode)?,
            can_edit: false,
        },
        Kind::Text => return Err(LoadError::Decode("Not a viewer file.".into())),
    };
    Ok((content, digest, size))
}

pub(super) struct FileView {
    kind: Kind,
    path: PathBuf,
    /// "content" or "status".
    pub root: gtk4::Stack,
    /// Zoom buttons of an image, for the path bar.
    pub controls: gtk4::Box,
    /// "1600 × 1000 · 412 KB", "18 rows · 6 columns", "3 sheets · read-only".
    pub meta: gtk4::Label,
    /// "Reloaded from disk", for 3 s after a reload.
    pub chip: gtk4::Label,
    pub can_edit: Cell<bool>,
    pub can_open: Cell<bool>,
    card_button: gtk4::Button,
    status_title: gtk4::Label,
    status: gtk4::Label,
    viewer: Viewer,
    monitor: RefCell<Option<gio::FileMonitor>>,
    timer: RefCell<Option<glib::SourceId>>,
    chip_timer: RefCell<Option<glib::SourceId>>,
    request: Cell<u64>,
    digest: Cell<Option<u64>>,
    shown_ok: Cell<bool>,
    failing_since: Cell<Option<Instant>>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

impl FileView {
    pub fn new(kind: Kind, path: PathBuf, default_app: &gtk4::Button) -> Rc<Self> {
        let viewer = match kind {
            Kind::Image => Viewer::Image(ImageView::new()),
            _ => Viewer::Table(TableView::new()),
        };
        let content: gtk4::Widget = match &viewer {
            Viewer::Image(v) => v.root.clone().upcast(),
            Viewer::Table(t) => t.root.clone().upcast(),
        };
        let controls = match &viewer {
            Viewer::Image(v) => v.controls.clone(),
            Viewer::Table(_) => gtk4::Box::new(Orientation::Horizontal, 0),
        };
        let status_title = gtk4::Label::new(Some("Unable to show file"));
        status_title.add_css_class("editor-card-title");
        status_title.set_xalign(0.0);
        let status = gtk4::Label::builder().wrap(true).xalign(0.0).max_width_chars(48).build();
        status.add_css_class("dim-label");
        status.set_widget_name("viewer-status");
        let card = gtk4::Box::new(Orientation::Vertical, 6);
        card.add_css_class("editor-card");
        card.set_halign(gtk4::Align::Center);
        card.set_valign(gtk4::Align::Center);
        card.append(&status_title);
        card.append(&status);
        let card_button = super::editor::default_app_button(default_app);
        card.append(&card_button);
        let root = gtk4::Stack::new();
        root.set_widget_name("file-viewer");
        root.set_vexpand(true);
        root.add_named(&content, Some("content"));
        root.add_named(&card, Some("status"));
        let meta = gtk4::Label::new(None);
        meta.set_widget_name("viewer-meta");
        meta.add_css_class("viewer-meta");
        let chip = gtk4::Label::new(Some("Reloaded from disk"));
        chip.set_widget_name("viewer-chip");
        chip.add_css_class("viewer-chip");
        chip.set_visible(false);
        chip.set_valign(gtk4::Align::Center);
        let view = Rc::new(Self {
            kind,
            path,
            root,
            controls,
            meta,
            chip,
            can_edit: Cell::new(false),
            can_open: Cell::new(false),
            card_button,
            status_title,
            status,
            viewer,
            monitor: RefCell::default(),
            timer: RefCell::default(),
            chip_timer: RefCell::default(),
            request: Cell::new(0),
            digest: Cell::new(None),
            shown_ok: Cell::new(false),
            failing_since: Cell::new(None),
            on_change: RefCell::default(),
        });
        if let Viewer::Image(v) = &view.viewer {
            let weak = Rc::downgrade(&view);
            v.on_zoom.replace(Some(Rc::new(move || {
                if let Some(view) = weak.upgrade() {
                    view.changed();
                }
            })));
        }
        view
    }

    pub fn set_on_change(&self, f: Rc<dyn Fn()>) {
        self.on_change.replace(Some(f));
    }

    fn changed(&self) {
        let f = self.on_change.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// The widget that takes the keyboard focus.
    pub fn focus_widget(&self) -> gtk4::Widget {
        match &self.viewer {
            Viewer::Image(v) => v.picture.clone().upcast(),
            Viewer::Table(t) => t.view.clone().upcast(),
        }
    }

    /// Read the file now and watch it from here on.
    pub fn load(self: &Rc<Self>) {
        self.stop();
        self.failing_since.set(None);
        self.watch();
        self.read(false);
    }

    /// Stop watching and drop pending reads.
    pub fn stop(&self) {
        self.clear_chip();
        if let Some(m) = self.monitor.borrow_mut().take() {
            m.cancel();
        }
        if let Some(t) = self.timer.borrow_mut().take() {
            t.remove();
        }
        self.request.set(self.request.get().wrapping_add(1));
    }

    fn clear_chip(&self) {
        if let Some(t) = self.chip_timer.borrow_mut().take() {
            t.remove();
        }
        self.chip.set_visible(false);
    }

    fn watch(self: &Rc<Self>) {
        let Ok(monitor) = gio::File::for_path(&self.path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else {
            return;
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(view) = weak.upgrade() {
                view.request.set(view.request.get().wrapping_add(1));
                view.queue_read(super::editor::WATCH_DELAY);
            }
        });
        self.monitor.replace(Some(monitor));
    }

    fn queue_read(self: &Rc<Self>, delay: Duration) {
        if let Some(t) = self.timer.borrow_mut().take() {
            t.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            if let Some(view) = weak.upgrade() {
                view.timer.borrow_mut().take();
                view.read(view.monitor.borrow().is_some());
            }
        });
        self.timer.replace(Some(id));
    }

    /// Refresh the hidden table after a CSV save without starting a second file monitor.
    pub fn refresh_after_save(self: &Rc<Self>) {
        self.read(false);
    }

    fn read(self: &Rc<Self>, reload: bool) {
        let request = self.request.get().wrapping_add(1);
        self.request.set(request);
        let (kind, path, previous) = (self.kind, self.path.clone(), self.digest.get());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || read_content(kind, &path, previous))
                .await
                .unwrap_or_else(|_| Err(LoadError::Decode("File read interrupted".into())));
            if let Some(view) = weak.upgrade().filter(|v| v.request.get() == request) {
                view.apply(result, reload);
            }
        });
    }

    fn apply(self: &Rc<Self>, result: Result<(Content, u64, u64), LoadError>, reload: bool) {
        match result {
            Ok((Content::Unchanged, _, _)) => {
                self.failing_since.set(None);
                return;
            }
            Ok((content, digest, size)) => {
                self.can_open.set(true);
                self.failing_since.set(None);
                self.digest.set(Some(digest));
                let was_ok = self.shown_ok.replace(true);
                self.show(content, size, reload && was_ok);
                self.root.set_visible_child_name("content");
            }
            Err(error) => {
                let since = *self.failing_since.get().get_or_insert_with(Instant::now);
                self.failing_since.set(Some(since));
                match reload_outcome(self.shown_ok.get(), since.elapsed()) {
                    Outcome::Keep => {
                        self.queue_read(ERROR_GRACE.saturating_sub(since.elapsed()));
                        return;
                    }
                    Outcome::ShowError => {
                        self.clear_chip();
                        self.can_edit.set(false);
                        self.can_open
                            .set(!matches!(error, LoadError::Read(ReadError::Missing | ReadError::NotRegular)));
                        self.card_button.set_visible(self.can_open.get());
                        self.shown_ok.set(false);
                        self.digest.set(None);
                        let missing = matches!(error, LoadError::Read(ReadError::Missing));
                        self.status_title
                            .set_label(if missing { "File not found" } else { "Unable to show file" });
                        self.status.set_label(&error.message());
                        self.meta.set_label("");
                        self.root.set_visible_child_name("status");
                    }
                }
            }
        }
        self.changed();
    }

    fn show(self: &Rc<Self>, content: Content, size: u64, flash: bool) {
        match (&self.viewer, content) {
            (Viewer::Image(v), Content::Image(texture)) => {
                self.meta.set_label(&format!(
                    "{} × {} · {}",
                    texture.width(),
                    texture.height(),
                    viewers::format_size(size)
                ));
                v.set_texture(&texture);
            }
            (Viewer::Table(t), Content::Table { sheets, can_edit }) => {
                self.can_edit.set(can_edit);
                self.meta.set_label(&match self.kind {
                    Kind::Workbook if sheets.len() == 1 => "1 sheet · read-only".to_string(),
                    Kind::Workbook => format!("{} sheets · read-only", sheets.len()),
                    _ => {
                        let s = &sheets[0];
                        let columns = s.rows.iter().map(Vec::len).max().unwrap_or(0).max(s.header.len());
                        format!("{} rows · {columns} columns", group_thousands(s.total_rows))
                    }
                });
                t.set_sheets(sheets, flash);
            }
            _ => {}
        }
        if flash {
            self.clear_chip();
            self.chip.set_visible(true);
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local_once(FLASH, move || {
                if let Some(view) = weak.upgrade() {
                    view.chip_timer.borrow_mut().take();
                    view.chip.set_visible(false);
                }
            });
            self.chip_timer.replace(Some(id));
        }
    }

    /// Zoom an image viewer; false for tables.
    pub fn zoom(&self, action: &str) -> bool {
        match &self.viewer {
            Viewer::Image(v) => {
                v.zoom(action);
                true
            }
            Viewer::Table(_) => false,
        }
    }

    /// For the status bar: "PNG · Fit", "CSV · 18 rows", "Workbook · 3 sheets".
    pub fn status_text(&self) -> Option<String> {
        if !self.shown_ok.get() {
            return None;
        }
        let ext = self
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        Some(match &self.viewer {
            Viewer::Image(v) => match v.picture.imp().zoom.get() {
                None => format!("{ext} · Fit"),
                Some(_) => format!("{ext} · {}", v.zoom_label()),
            },
            Viewer::Table(t) if self.kind == Kind::Workbook => match t.sheet_count() {
                1 => "Workbook · 1 sheet".into(),
                n => format!("Workbook · {n} sheets"),
            },
            Viewer::Table(t) => {
                let rows = t.sheets.borrow().first().map_or(0, |s| s.total_rows);
                format!("{ext} · {} rows", group_thousands(rows))
            }
        })
    }
}

impl Drop for FileView {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_up_and_down_from_any_scale() {
        assert_eq!(next_zoom(0.56, true), 0.75);
        assert_eq!(next_zoom(0.56, false), 0.5);
        assert_eq!(next_zoom(1.0, true), 1.5);
        assert_eq!(next_zoom(1.0, false), 0.75);
        assert_eq!(next_zoom(4.0, true), 4.0);
        assert_eq!(next_zoom(0.25, false), 0.25);
        assert_eq!(next_zoom(0.1, false), 0.25);
    }

    #[test]
    fn fit_scales_down_only() {
        assert!((fit_scale(1600, 1000, 896, 560) - 0.56).abs() < 1e-9);
        assert_eq!(fit_scale(40, 20, 896, 560), 1.0);
        assert_eq!(fit_scale(1600, 1000, 0, 0), 1.0);
        assert_eq!(fit_scale(0, 0, 100, 100), 1.0);
    }

    #[test]
    fn zoom_label_text() {
        assert_eq!(zoom_text(None, 0.56), "Fit · 56%");
        assert_eq!(zoom_text(Some(1.5), 0.56), "150%");
    }

    #[test]
    fn titles_pad_for_long_rows_and_name_blank_headers() {
        let header = ["date".to_string(), String::new()];
        assert_eq!(column_titles(&header, 3), ["date", "Column 2", "Column 3"]);
        assert_eq!(column_titles(&[], 1), ["Column 1"]);
    }

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(group_thousands(10_000), "10,000");
        assert_eq!(group_thousands(200_000), "200,000");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
        assert_eq!(group_thousands(999), "999");
    }

    #[test]
    fn decodes_png_webp_and_svg_and_rejects_garbage() {
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(&[255u8; 3 * 2 * 4], 3, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let t = decode_image(Path::new("a.WEBP"), webp).unwrap();
        assert_eq!((t.width(), t.height()), (3, 2));
        let png = gdk::MemoryTexture::new(
            5,
            4,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(vec![0u8; 5 * 4 * 4]),
            20,
        )
        .save_to_png_bytes();
        let t = decode_image(Path::new("a.png"), png.to_vec()).unwrap();
        assert_eq!((t.width(), t.height()), (5, 4));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="10"><rect width="30" height="10" fill="red"/></svg>"#;
        let t = decode_image(Path::new("a.svg"), svg.to_vec()).unwrap();
        assert_eq!((t.width(), t.height()), (30, 10));
        assert_eq!(
            decode_image(Path::new("a.png"), b"not an image".to_vec()).unwrap_err(),
            "Couldn't decode this image."
        );
    }

    #[test]
    fn viewer_ignores_a_short_invalid_write() {
        assert_eq!(reload_outcome(true, Duration::from_millis(100)), Outcome::Keep);
        assert_eq!(reload_outcome(true, Duration::from_millis(500)), Outcome::ShowError);
        assert_eq!(reload_outcome(false, Duration::ZERO), Outcome::ShowError);
    }
}
