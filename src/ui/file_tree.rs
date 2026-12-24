//! The tree of the project explorer: rows with git colours, folders pinned while
//! scrolling, names typed in place, and open folders that follow the disk.
//!
//! One [`FileTree`] shows the project, a second one the files a "Find files"
//! search matched. It only shows things and reports what the user asks for as an
//! [`Action`]; `project_files.rs` does it.
//!
//! The same on Linux and macOS: only GTK and GIO are used. `gio::FileMonitor` is
//! inotify on Linux and kqueue or FSEvents on macOS.

use super::slide::SlideFrame;
use crate::filetree::{self, Entry, Kind, Node};
use crate::gitfiles;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, Orientation};
use libadwaita as adw;
use libadwaita::prelude::AnimationExt;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Disk events of an open folder are gathered this long before it is read again.
const RELIST_DELAY: Duration = Duration::from_millis(120);
/// A folder slower than this to read says so.
const LOADING_DELAY: Duration = Duration::from_millis(300);
/// `min-height` of a row in style.css, until one is on screen.
const ROW_PX: f64 = 24.0;

/// What the user asked for in a tree.
pub(super) enum Action {
    /// Open a file: as a preview, or kept (`pin`).
    Open {
        path: PathBuf,
        pin: bool,
    },
    /// The double click that kept a file is over: the editor takes the focus.
    FocusEditor,
    /// The context menu of an entry, at this point of the list.
    Menu {
        path: PathBuf,
        folder: bool,
        x: f64,
        y: f64,
    },
    /// Type the path at the agent's prompt.
    Send {
        path: PathBuf,
        folder: bool,
    },
    Trash {
        path: PathBuf,
    },
    /// A name was typed for a new entry in `dir`.
    Create {
        dir: PathBuf,
        name: String,
        folder: bool,
    },
    /// A new name was typed.
    Rename {
        path: PathBuf,
        name: String,
    },
    /// F5: read everything again.
    Reload,
    /// Something changed in an open folder.
    DiskChanged,
    /// The project's own folder has been read: the list has rows to focus.
    Listed,
    /// Tell the user.
    Say(String),
}

enum Item {
    Entry {
        entry: Entry,
        /// Children known beforehand (search results), else read from disk.
        kids: Option<Vec<Item>>,
    },
    /// The row in which the name of a new entry is typed.
    New {
        folder: bool,
    },
    Message(String),
}

type Boxed = glib::BoxedAnyObject;

/// Git status of the project, for the rows of its trees and its editor tabs.
#[derive(Default)]
pub(super) struct GitMarks {
    status: RefCell<gitfiles::Status>,
    trees: RefCell<Vec<Weak<FileTree>>>,
}

impl GitMarks {
    /// The git mark of `path`, if it has changes.
    pub(super) fn mark(&self, path: &Path) -> Option<gitfiles::Mark> {
        self.status.borrow().file(path)
    }

    /// A new status repaints only the rows on screen.
    pub(super) fn set(&self, status: gitfiles::Status) {
        if *self.status.borrow() == status {
            return;
        }
        self.status.replace(status);
        for tree in self.trees.borrow().iter().filter_map(Weak::upgrade) {
            tree.repaint();
        }
    }
}

/// The widgets of one row, reused for different entries while scrolling.
struct Row {
    expander: gtk4::TreeExpander,
    line: gtk4::Box,
    icon: gtk4::Image,
    name: gtk4::Label,
    mark: gtk4::Label,
    actions: gtk4::Box,
    shown: RefCell<Option<Shown>>,
    entry: RefCell<Option<gtk4::Entry>>,
}

/// What a row shows now.
struct Shown {
    row: gtk4::TreeListRow,
    expanded: glib::SignalHandlerId,
    /// The entry; `None` for a message or a row that waits for a name.
    entry: Option<Entry>,
}

/// An open folder: its rows, and the monitors that keep them fresh.
struct Folder {
    dir: PathBuf,
    store: glib::WeakRef<gio::ListStore>,
    loaded: bool,
    monitors: Vec<gio::FileMonitor>,
    timer: Option<glib::SourceId>,
}

/// A name being typed.
struct Editing {
    at: Target,
    text: String,
    /// The disk is being changed: neither typing nor leaving does anything.
    busy: bool,
}

#[derive(Clone)]
enum Target {
    New {
        dir: PathBuf,
        folder: bool,
        store: gio::ListStore,
        item: Boxed,
    },
    Rename {
        path: PathBuf,
    },
}

type OnAction = Box<dyn Fn(Action)>;

pub(super) struct FileTree {
    this: Weak<FileTree>,
    /// The tree with the pinned folders above it.
    pub root: gtk4::Overlay,
    pub list: gtk4::ListView,
    scroll: gtk4::ScrolledWindow,
    frame: SlideFrame,
    model: gtk4::TreeListModel,
    selection: gtk4::SingleSelection,
    top: gio::ListStore,
    git: Rc<GitMarks>,
    rows: RefCell<HashMap<gtk4::TreeExpander, Rc<Row>>>,
    pinned_box: gtk4::Box,
    pinned: Vec<(gtk4::Box, Rc<Row>)>,
    pinned_at: RefCell<Vec<u32>>,
    folders: RefCell<HashMap<u64, Folder>>,
    next_folder: Cell<u64>,
    /// Marked in the names (a search).
    query: RefCell<String>,
    editing: RefCell<Option<Editing>>,
    /// Folders that changed on disk while a name was being typed.
    stale: RefCell<HashSet<u64>>,
    /// Select this entry as soon as its folder is listed.
    reveal: RefCell<Option<PathBuf>>,
    /// Ask for a new name in this folder as soon as it is listed.
    pending_new: RefCell<Option<(PathBuf, bool)>>,
    /// The list is being activated with Enter rather than a double click.
    key_activate: Cell<bool>,
    /// A double click kept a file: report it once the click is over (the row
    /// takes the focus back while handling the click).
    focus_after_click: Cell<bool>,
    scroll_motion: RefCell<Option<adw::TimedAnimation>>,
    on_action: RefCell<Option<OnAction>>,
}

fn boxed(item: Item) -> Boxed {
    Boxed::new(item)
}

fn is_dir(entry: &Entry) -> bool {
    entry.kind != Kind::File
}

/// The entry of a tree row, unless it is a message or a name being typed.
fn entry_of(row: &gtk4::TreeListRow) -> Option<Entry> {
    match &*row.item().and_downcast::<Boxed>()?.borrow::<Item>() {
        Item::Entry { entry, .. } => Some(entry.clone()),
        _ => None,
    }
}

fn path_is(object: &glib::Object, path: &Path) -> bool {
    object
        .downcast_ref::<Boxed>()
        .is_some_and(|b| matches!(&*b.borrow::<Item>(), Item::Entry { entry, .. } if entry.path == path))
}

fn set_class(w: &impl IsA<gtk4::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}

fn row_button(tooltip: &str, class: &str) -> gtk4::Button {
    let button = gtk4::Button::builder().tooltip_text(tooltip).build();
    button.add_css_class("flat");
    button.add_css_class(class);
    // The keys do the same for the selected row, without a stop at every row.
    button.set_focusable(false);
    button.set_valign(gtk4::Align::Center);
    button.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    button
}

/// `text` as markup with the first match of `query` marked.
pub(super) fn marked(text: &str, query: &str) -> String {
    match crate::project_search::match_range(text, query) {
        Some((a, b)) => format!(
            "{}<span background=\"#4c8dff\" bgalpha=\"30%\">{}</span>{}",
            glib::markup_escape_text(&text[..a]),
            glib::markup_escape_text(&text[a..b]),
            glib::markup_escape_text(&text[b..])
        ),
        None => glib::markup_escape_text(text).to_string(),
    }
}

impl FileTree {
    /// `autoexpand` opens every folder (search results).
    pub fn new(name: &str, label: &str, git: &Rc<GitMarks>, autoexpand: bool) -> Rc<Self> {
        let tree = Rc::new_cyclic(|this: &Weak<Self>| {
            let top = gio::ListStore::new::<Boxed>();
            let weak = this.clone();
            let model = gtk4::TreeListModel::new(top.clone(), false, autoexpand, move |item| Self::children(&weak, item));
            // Before the list view: it must still draw the old rows.
            let weak = this.clone();
            model.connect_items_changed(move |_, position, removed, added| {
                if let Some(tree) = weak.upgrade() {
                    tree.frame.rows_changed(position, removed, added, tree.row_height());
                    tree.rows_moved();
                }
            });
            let selection = gtk4::SingleSelection::new(Some(model.clone()));
            selection.set_autoselect(false);
            let list = gtk4::ListView::new(Some(selection.clone()), Some(Self::factory(this)));
            list.set_widget_name(name);
            list.add_css_class("file-tree");
            // A click selects (and previews); a double click or Enter activates.
            list.set_single_click_activate(false);
            list.update_property(&[gtk4::accessible::Property::Label(label)]);
            let scroll = gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vexpand(true)
                .child(&list)
                .build();
            let frame = SlideFrame::new(&scroll);
            let pinned_box = gtk4::Box::new(Orientation::Vertical, 0);
            pinned_box.add_css_class("tree-pinned");
            pinned_box.set_valign(gtk4::Align::Start);
            pinned_box.set_visible(false);
            let pinned = (0..filetree::MAX_PINNED)
                .map(|_| {
                    let row = Rc::new(Row::new());
                    let holder = gtk4::Box::new(Orientation::Vertical, 0);
                    holder.add_css_class("tree-pinned-row");
                    row.expander.set_vexpand(true);
                    holder.append(&row.expander);
                    pinned_box.append(&holder);
                    (holder, row)
                })
                .collect();
            let root = gtk4::Overlay::new();
            root.set_child(Some(&frame));
            root.add_overlay(&pinned_box);
            root.set_vexpand(true);
            Self {
                this: this.clone(),
                root,
                list,
                scroll,
                frame,
                model,
                selection,
                top,
                git: git.clone(),
                rows: RefCell::default(),
                pinned_box,
                pinned,
                pinned_at: RefCell::default(),
                folders: RefCell::default(),
                next_folder: Cell::new(0),
                query: RefCell::default(),
                editing: RefCell::default(),
                stale: RefCell::default(),
                reveal: RefCell::default(),
                pending_new: RefCell::default(),
                key_activate: Cell::new(false),
                focus_after_click: Cell::new(false),
                scroll_motion: RefCell::default(),
                on_action: RefCell::default(),
            }
        });
        git.trees.borrow_mut().push(Rc::downgrade(&tree));
        tree.connect();
        tree
    }

    pub fn set_on_action(&self, f: impl Fn(Action) + 'static) {
        self.on_action.replace(Some(Box::new(f)));
    }

    fn act(&self, action: Action) {
        if let Some(f) = self.on_action.borrow().as_ref() {
            f(action);
        }
    }

    // ---- input -----------------------------------------------------------------

    fn connect(self: &Rc<Self>) {
        // A single click or Enter opens a file as a preview tab and leaves the
        // focus in the tree, so the next one replaces it; a single click on a
        // folder opens or closes it. A double click keeps the tab and moves the
        // cursor into the editor.
        let weak = self.this.clone();
        self.list.connect_activate(move |_, position| {
            let Some(tree) = weak.upgrade() else { return };
            let pin = !tree.key_activate.replace(false);
            tree.open_row(position, pin);
            if pin {
                tree.focus_after_click.set(true);
            }
        });
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(tree) if tree.key(key, state & gtk4::accelerator_get_default_mod_mask()) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.list.add_controller(keys);
        // The rows claim their clicks, so this sees each click of a double
        // click as a single one; it acts on the row the click selected.
        let click = gtk4::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = self.this.clone();
        click.connect_released(move |g, _, x, y| {
            let hit = g.widget().and_then(|w| w.pick(x, y, gtk4::PickFlags::DEFAULT));
            // The arrow opens and closes its folder by itself, and the buttons
            // and the name being typed have their own clicks.
            let own = |w: &gtk4::Widget| w.css_name() == "expander" || w.has_css_class("row-actions") || w.is::<gtk4::Entry>();
            let mut at = hit;
            while let Some(w) = at {
                if own(&w) {
                    return;
                }
                at = w.parent().filter(|p| !p.is::<gtk4::ListView>());
            }
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                let Some(tree) = weak.upgrade() else { return };
                if tree.focus_after_click.replace(false) {
                    tree.act(Action::FocusEditor);
                    return;
                }
                let position = tree.selection.selected();
                if position != gtk4::INVALID_LIST_POSITION {
                    tree.reveal.take();
                    tree.open_row(position, false);
                }
            });
        });
        self.list.add_controller(click);
        let menu = gtk4::GestureClick::new();
        menu.set_button(gdk::BUTTON_SECONDARY);
        let weak = self.this.clone();
        menu.connect_pressed(move |_, _, x, y| {
            let Some(tree) = weak.upgrade() else { return };
            let Some(position) = tree.position_at(y) else { return };
            if let Some(entry) = tree.model.row(position).and_then(|r| entry_of(&r)) {
                tree.menu_of(&entry, x, y);
            }
        });
        self.list.add_controller(menu);

        // Pinned folders. The pointer goes through them to the list (so the
        // wheel scrolls it), except for clicks.
        self.pinned_box.set_can_target(false);
        let click = gtk4::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = self.this.clone();
        click.connect_pressed(move |g, _, x, y| {
            let Some(tree) = weak.upgrade() else { return };
            let row = tree.row_height();
            let slot = (y / row) as usize;
            let Some(position) = tree.pinned_at.borrow().get(slot).copied() else {
                return;
            };
            g.set_state(gtk4::EventSequenceState::Claimed);
            match g.current_button() {
                gdk::BUTTON_PRIMARY => tree.scroll_to_y((position as f64 - slot as f64) * row),
                gdk::BUTTON_SECONDARY => {
                    if let Some(entry) = tree.model.row(position).and_then(|r| entry_of(&r)) {
                        tree.menu_of(&entry, x, y);
                    }
                }
                _ => {}
            }
        });
        self.root.add_controller(click);
        let adjustment = self.scroll.vadjustment();
        let weak = self.this.clone();
        adjustment.connect_value_changed(move |_| {
            if let Some(tree) = weak.upgrade() {
                tree.pin();
            }
        });
        let weak = self.this.clone();
        self.selection.connect_selected_notify(move |_| {
            if let Some(tree) = weak.upgrade() {
                tree.paint_guides();
            }
        });
    }

    fn menu_of(&self, entry: &Entry, x: f64, y: f64) {
        self.act(Action::Menu {
            path: entry.path.clone(),
            folder: entry.kind == Kind::Directory,
            x,
            y,
        });
    }

    /// Keys of the tree. True if `key` was used.
    fn key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        use gdk::Key;
        self.key_activate.set(matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter));
        if self.editing.borrow().is_some() {
            return false;
        }
        let plain = mods.is_empty();
        if plain && key == Key::F5 {
            self.act(Action::Reload);
            return true;
        }
        let position = self.selection.selected();
        let Some(row) = self.model.row(position) else { return false };
        let Some(entry) = entry_of(&row) else { return false };
        // macOS keyboards have no Delete key of their own: ⌘⌫, as in Finder.
        let trash = plain && matches!(key, Key::Delete | Key::KP_Delete)
            || cfg!(target_os = "macos") && key == Key::BackSpace && mods == gdk::ModifierType::META_MASK;
        if trash {
            self.act(Action::Trash { path: entry.path });
        } else if plain && key == Key::F2 {
            self.begin_rename(&entry.path);
        } else if key == Key::Menu || key == Key::F10 && mods == gdk::ModifierType::SHIFT_MASK {
            let y = (position as f64 + 1.0) * self.row_height() - self.scroll.vadjustment().value();
            self.menu_of(&entry, 24.0, y);
        } else if key.to_unicode() == Some('@') {
            self.act(Action::Send {
                folder: is_dir(&entry),
                path: entry.path,
            });
        } else if plain && matches!(key, Key::Right | Key::KP_Right) {
            if !row.is_expandable() {
                return true;
            }
            if row.is_expanded() {
                // Not when the folder's only child is a message.
                if self.model.row(position + 1).is_some_and(|r| entry_of(&r).is_some()) {
                    self.go_to(position + 1);
                }
            } else {
                row.set_expanded(true);
            }
        } else if plain && matches!(key, Key::Left | Key::KP_Left) {
            if row.is_expanded() {
                row.set_expanded(false);
            } else if let Some(parent) = row.parent() {
                self.go_to(parent.position());
            }
        } else if plain && matches!(key, Key::Up | Key::KP_Up) {
            // GTK moves to the row above; then keep it clear of the pinned ones.
            let weak = self.this.clone();
            glib::idle_add_local_once(move || {
                if let Some(tree) = weak.upgrade() {
                    tree.uncover(tree.selection.selected());
                }
            });
            return false;
        } else {
            return false;
        }
        true
    }

    fn go_to(self: &Rc<Self>, position: u32) {
        self.list
            .scroll_to(position, gtk4::ListScrollFlags::FOCUS | gtk4::ListScrollFlags::SELECT, None);
        self.uncover(position);
    }

    /// Scroll up if the folders pinned for row `position` cover it.
    fn uncover(&self, position: u32) {
        let Some(row) = self.model.row(position) else { return };
        let above = (row.depth() as usize).min(filetree::MAX_PINNED) as f64;
        let y = (position as f64 - above) * self.row_height();
        let adjustment = self.scroll.vadjustment();
        if adjustment.value() > y {
            adjustment.set_value(y);
        }
    }

    /// Open the file of row `position`, or open or close the folder.
    fn open_row(&self, position: u32, pin: bool) {
        let Some(row) = self.model.row(position) else { return };
        let Some(entry) = entry_of(&row) else { return };
        match entry.kind {
            Kind::Directory => row.set_expanded(!row.is_expanded()),
            Kind::File => self.act(Action::Open { path: entry.path, pin }),
            Kind::LinkedDirectory => {}
        }
    }

    // ---- positions -------------------------------------------------------------

    fn row_height(&self) -> f64 {
        self.rows
            .borrow()
            .keys()
            .filter(|e| e.is_mapped())
            .find_map(|e| e.parent().map(|p| p.height()).filter(|h| *h > 0))
            .map_or(ROW_PX, f64::from)
    }

    fn position_at(&self, y: f64) -> Option<u32> {
        let position = ((y + self.scroll.vadjustment().value()) / self.row_height()) as u32;
        (position < self.model.n_items()).then_some(position)
    }

    fn position_of(&self, path: &Path) -> Option<u32> {
        (0..self.model.n_items()).find(|i| self.model.row(*i).and_then(|r| r.item()).is_some_and(|item| path_is(&item, path)))
    }

    fn scroll_to_y(&self, y: f64) {
        let adjustment = self.scroll.vadjustment();
        let y = y.clamp(
            adjustment.lower(),
            (adjustment.upper() - adjustment.page_size()).max(adjustment.lower()),
        );
        let target = adw::PropertyAnimationTarget::new(&adjustment, "value");
        let motion = adw::TimedAnimation::new(&self.list, adjustment.value(), y, super::motion::NORMAL_MS, target);
        motion.set_easing(adw::Easing::EaseOutCubic);
        motion.play();
        self.scroll_motion.replace(Some(motion));
    }

    /// Pin the open folders that hold the first visible row.
    fn pin(&self) {
        let height = self.row_height();
        let top = self.scroll.vadjustment().value();
        let at = filetree::pinned(top, height, self.model.n_items() as usize, |i| {
            let mut chain = Vec::new();
            let mut row = self.model.row(i as u32);
            while let Some(r) = row {
                chain.push(r.position() as usize);
                row = r.parent();
            }
            chain.reverse();
            chain
        });
        let at: Vec<u32> = at.into_iter().map(|i| i as u32).collect();
        for (slot, (holder, row)) in self.pinned.iter().enumerate() {
            let folder = at.get(slot).and_then(|p| self.model.row(*p));
            holder.set_visible(folder.is_some());
            let same = row.shown.borrow().as_ref().map(|s| &s.row) == folder.as_ref();
            if !same {
                self.unbind(row);
                if let Some(folder) = folder {
                    self.bind(row, &folder);
                }
            }
        }
        self.pinned_box.set_visible(!at.is_empty());
        self.frame.set_inset(at.len() as f64 * height);
        self.pinned_at.replace(at);
    }

    /// Rows came or went: once the list has settled, pin again and forget
    /// folders that were closed.
    fn rows_moved(&self) {
        let weak = self.this.clone();
        glib::idle_add_local_once(move || {
            let Some(tree) = weak.upgrade() else { return };
            tree.folders.borrow_mut().retain(|_, f| {
                let open = f.store.upgrade().is_some();
                if !open {
                    f.stop();
                }
                open
            });
            tree.pin();
            tree.paint_guides();
        });
    }

    // ---- rows ------------------------------------------------------------------

    fn factory(this: &Weak<Self>) -> gtk4::SignalListItemFactory {
        let factory = gtk4::SignalListItemFactory::new();
        let item_of = |item: &glib::Object| item.downcast_ref::<gtk4::ListItem>().unwrap().clone();
        let weak = this.clone();
        factory.connect_setup(move |_, item| {
            let Some(tree) = weak.upgrade() else { return };
            let row = Rc::new(Row::new());
            tree.connect_row(&row);
            item_of(item).set_child(Some(&row.expander));
            tree.rows.borrow_mut().insert(row.expander.clone(), row);
        });
        let weak = this.clone();
        let row_of = move |item: &gtk4::ListItem| {
            let tree = weak.upgrade()?;
            let expander = item.child().and_downcast::<gtk4::TreeExpander>()?;
            let row = tree.rows.borrow().get(&expander).cloned()?;
            Some((tree, row))
        };
        let find = row_of.clone();
        factory.connect_bind(move |_, item| {
            let item = item_of(item);
            let Some((tree, row)) = find(&item) else { return };
            let Some(list_row) = item.item().and_downcast::<gtk4::TreeListRow>() else {
                return;
            };
            tree.bind(&row, &list_row);
            let kind = row.shown.borrow().as_ref().and_then(|s| s.entry.as_ref().map(|e| e.kind));
            item.set_selectable(kind.is_some());
            item.set_activatable(kind.is_some_and(|k| k != Kind::LinkedDirectory));
        });
        let find = row_of.clone();
        factory.connect_unbind(move |_, item| {
            if let Some((tree, row)) = find(&item_of(item)) {
                tree.unbind(&row);
            }
        });
        factory.connect_teardown(move |_, item| {
            if let Some((tree, row)) = row_of(&item_of(item)) {
                tree.rows.borrow_mut().remove(&row.expander);
            }
        });
        factory
    }

    /// The `@` and `…` buttons, shown while the pointer is over the row.
    fn connect_row(&self, row: &Rc<Row>) {
        let send = row_button("Send Path to Agent (@)", "row-send");
        send.set_label("@");
        let more = row_button("More Actions", "row-more");
        more.set_icon_name("view-more-horizontal-symbolic");
        for (button, menu) in [(&send, false), (&more, true)] {
            row.actions.append(button);
            let tree = self.this.clone();
            let weak = Rc::downgrade(row);
            button.connect_clicked(move |button| {
                let (Some(tree), Some(row)) = (tree.upgrade(), weak.upgrade()) else {
                    return;
                };
                let Some(entry) = row.shown.borrow().as_ref().and_then(|s| s.entry.clone()) else {
                    return;
                };
                if menu {
                    let below = gtk4::graphene::Point::new(0.0, button.height() as f32);
                    if let Some(p) = button.compute_point(&tree.list, &below) {
                        tree.menu_of(&entry, p.x() as f64, p.y() as f64);
                    }
                } else {
                    tree.act(Action::Send {
                        folder: is_dir(&entry),
                        path: entry.path,
                    });
                }
            });
        }
        let hover = gtk4::EventControllerMotion::new();
        let weak = Rc::downgrade(row);
        hover.connect_enter(move |_, _, _| {
            if let Some(row) = weak.upgrade() {
                let named = row.shown.borrow().as_ref().is_some_and(|s| s.entry.is_some());
                row.actions.set_visible(named && row.entry.borrow().is_none());
            }
        });
        let actions = row.actions.downgrade();
        hover.connect_leave(move |_| {
            if let Some(actions) = actions.upgrade() {
                actions.set_visible(false);
            }
        });
        row.expander.add_controller(hover);
    }

    fn bind(&self, row: &Rc<Row>, list_row: &gtk4::TreeListRow) {
        self.unbind(row);
        row.expander.set_list_row(Some(list_row));
        let Some(item) = list_row.item().and_downcast::<Boxed>() else {
            return;
        };
        let mut naming = None;
        let entry = match &*item.borrow::<Item>() {
            Item::Entry { entry, .. } => {
                let query = self.query.borrow();
                if query.is_empty() || is_dir(entry) {
                    row.name.set_label(&entry.name);
                } else {
                    row.name.set_markup(&marked(&entry.name, &query));
                }
                let linked = if entry.kind == Kind::LinkedDirectory {
                    " (linked folder)"
                } else {
                    ""
                };
                row.name.set_tooltip_text(Some(&format!("{}{linked}", entry.path.display())));
                if let Some(Editing {
                    at: Target::Rename { path },
                    text,
                    ..
                }) = self.editing.borrow().as_ref()
                {
                    if *path == entry.path {
                        naming = Some(text.clone());
                    }
                }
                Some(entry.clone())
            }
            Item::New { folder } => {
                row.set_icon(Path::new(""), *folder, false);
                naming = Some(self.editing.borrow().as_ref().map(|e| e.text.clone()).unwrap_or_default());
                None
            }
            Item::Message(message) => {
                row.name.set_label(message);
                row.name.set_tooltip_text(Some(message));
                None
            }
        };
        row.icon.set_visible(entry.is_some() || naming.is_some());
        set_class(&row.name, "dim-label", entry.is_none());
        let weak = self.this.clone();
        let changed = Rc::downgrade(row);
        let expanded = list_row.connect_expanded_notify(move |_| {
            if let (Some(tree), Some(row)) = (weak.upgrade(), changed.upgrade()) {
                tree.paint(&row);
            }
        });
        row.shown.replace(Some(Shown {
            row: list_row.clone(),
            expanded,
            entry,
        }));
        self.paint(row);
        self.guide(row, self.selected_parent().as_ref());
        if let Some(text) = naming {
            self.show_entry(row, &text);
        }
    }

    fn unbind(&self, row: &Row) {
        self.hide_entry(row);
        row.actions.set_visible(false);
        if let Some(shown) = row.shown.take() {
            shown.row.disconnect(shown.expanded);
        }
        row.expander.set_list_row(None);
    }

    fn repaint(&self) {
        for row in self.rows.borrow().values().chain(self.pinned.iter().map(|(_, r)| r)) {
            self.paint(row);
        }
    }

    /// Icon, git letter or count, and the colour of the name.
    fn paint(&self, row: &Row) {
        let shown = row.shown.borrow();
        let Some(Shown { row: list_row, entry, .. }) = shown.as_ref() else {
            return;
        };
        for class in gitfiles::CSS_CLASSES.iter().chain(&["git-count", "git-ignored"]) {
            for w in [row.name.upcast_ref::<gtk4::Widget>(), row.mark.upcast_ref(), row.icon.upcast_ref()] {
                w.remove_css_class(class);
            }
        }
        let Some(entry) = entry else {
            row.mark.set_visible(false);
            return;
        };
        let open = list_row.is_expanded();
        row.set_icon(&entry.path, is_dir(entry), open);
        let status = self.git.status.borrow();
        if status.is_ignored(&entry.path) {
            row.name.add_css_class("git-ignored");
            row.icon.add_css_class("git-ignored");
        }
        let (text, class) = match status.file(&entry.path) {
            Some(mark) => {
                row.name.add_css_class(mark.css_class());
                (mark.letter().to_string(), mark.css_class())
            }
            // An open folder shows the changes itself.
            None if entry.kind == Kind::Directory && !open => match status.changed_under(&entry.path) {
                0 => (String::new(), "git-count"),
                n => (n.to_string(), "git-count"),
            },
            None => (String::new(), "git-count"),
        };
        row.mark.add_css_class(class);
        row.mark.set_label(&text);
        row.mark.set_visible(!text.is_empty() && row.entry.borrow().is_none());
    }

    /// The folder holding the selected row, and its depth.
    fn selected_parent(&self) -> Option<(u32, PathBuf)> {
        let parent = self.model.row(self.selection.selected())?.parent()?;
        Some((parent.depth(), entry_of(&parent)?.path))
    }

    fn paint_guides(&self) {
        let active = self.selected_parent();
        for row in self.rows.borrow().values() {
            self.guide(row, active.as_ref());
        }
    }

    /// A line under every folder around the row, brighter for the folder of the
    /// selected row.
    fn guide(&self, row: &Row, active: Option<&(u32, PathBuf)>) {
        let shown = row.shown.borrow();
        let Some(Shown { row: list_row, .. }) = shown.as_ref() else {
            return;
        };
        let depth = list_row.depth();
        let inside = active.is_some_and(|(at, path)| {
            let mut folder = list_row.parent();
            while let Some(f) = folder.as_ref().filter(|f| f.depth() > *at) {
                folder = f.parent();
            }
            folder.and_then(|f| f.item()).is_some_and(|item| path_is(&item, path))
        });
        // GTK makes one "indent" per level, and one more in place of the arrow.
        let mut level = 0;
        let mut child = row.expander.first_child();
        while let Some(c) = child {
            if c.css_name() == "indent" {
                set_class(&c, "guide", level < depth);
                set_class(&c, "guide-active", inside && active.is_some_and(|(at, _)| *at == level));
                set_class(&c, "no-arrow", level >= depth);
                level += 1;
            }
            child = c.next_sibling();
        }
    }

    // ---- folders ---------------------------------------------------------------

    /// The rows under `item`, if it is a folder. GTK also calls this to learn
    /// whether a row can be opened and drops the answer, so the folder is read
    /// only when the rows are still wanted a moment later.
    fn children(this: &Weak<Self>, item: &glib::Object) -> Option<gio::ListModel> {
        let item = item.downcast_ref::<Boxed>()?;
        let item = item.borrow::<Item>();
        let Item::Entry { entry, kids } = &*item else { return None };
        if entry.kind != Kind::Directory {
            return None;
        }
        let store = gio::ListStore::new::<Boxed>();
        if let Some(kids) = kids {
            store.extend_from_slice(&kids.iter().map(|k| boxed(k.copy())).collect::<Vec<_>>());
            return Some(store.upcast());
        }
        let (this, weak, dir) = (this.clone(), store.downgrade(), entry.path.clone());
        glib::idle_add_local_once(move || {
            if let (Some(tree), Some(store)) = (this.upgrade(), weak.upgrade()) {
                tree.open_folder(dir, &store);
            }
        });
        Some(store.upcast())
    }

    fn open_folder(&self, dir: PathBuf, store: &gio::ListStore) {
        let id = self.next_folder.get();
        self.next_folder.set(id + 1);
        self.folders.borrow_mut().insert(
            id,
            Folder {
                dir,
                store: store.downgrade(),
                loaded: false,
                monitors: Vec::new(),
                timer: None,
            },
        );
        self.load(id);
        let weak = self.this.clone();
        glib::timeout_add_local_once(LOADING_DELAY, move || {
            let Some(tree) = weak.upgrade() else { return };
            let store = tree.folders.borrow().get(&id).filter(|f| !f.loaded).and_then(|f| f.store.upgrade());
            if let Some(store) = store {
                store.append(&boxed(Item::Message("Loading folder…".into())));
            }
        });
    }

    /// Read folder `id` and show what changed.
    fn load(&self, id: u64) {
        let (dir, keep) = {
            let folders = self.folders.borrow();
            let Some(folder) = folders.get(&id) else { return };
            (folder.dir.clone(), folders.values().map(|f| f.dir.clone()).collect::<HashSet<_>>())
        };
        let weak = self.this.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                if !std::fs::symlink_metadata(&dir)?.is_dir() {
                    return Err(io::Error::other("This entry is no longer a folder"));
                }
                filetree::list_dir(&dir, &keep)
            })
            .await
            .unwrap_or_else(|_| Err(io::Error::other("Folder read interrupted")));
            if let Some(tree) = weak.upgrade() {
                tree.show_folder(id, result);
            }
        });
    }

    fn show_folder(self: &Rc<Self>, id: u64, result: io::Result<Vec<Entry>>) {
        // A name is being typed: its row must not move. Read again afterwards.
        if self.editing.borrow().is_some() {
            self.stale.borrow_mut().insert(id);
            return;
        }
        let Some((dir, store)) = self
            .folders
            .borrow()
            .get(&id)
            .and_then(|f| Some((f.dir.clone(), f.store.upgrade()?)))
        else {
            return;
        };
        let monitors = result.as_ref().map_or_else(|_| Vec::new(), |entries| self.watch(id, &dir, entries));
        let items = match result {
            Ok(entries) if entries.is_empty() => Err("Empty folder".to_string()),
            Ok(entries) => Ok(entries),
            Err(err) => Err(format!("Couldn't read folder: {err}")),
        };
        if let Some(folder) = self.folders.borrow_mut().get_mut(&id) {
            folder.loaded = true;
            folder.monitors = monitors;
        }
        match items {
            Ok(entries) => update(&store, entries),
            Err(message) => {
                let same = store.n_items() == 1
                    && store
                        .item(0)
                        .and_downcast::<Boxed>()
                        .is_some_and(|b| matches!(&*b.borrow::<Item>(), Item::Message(m) if *m == message));
                if !same {
                    store.splice(0, store.n_items(), &[boxed(Item::Message(message))]);
                }
            }
        }
        if store == self.top {
            self.act(Action::Listed);
        }
        self.step_reveal();
        let new = self.pending_new.borrow_mut().take_if(|(d, _)| *d == dir);
        if let Some((dir, folder)) = new {
            self.begin_new(&dir, folder);
        }
    }

    /// Watch `dir` and the folders joined into one row with their only child.
    fn watch(&self, id: u64, dir: &Path, entries: &[Entry]) -> Vec<gio::FileMonitor> {
        let joined = entries.iter().flat_map(|e| {
            let levels = if e.kind == Kind::Directory {
                e.name.matches('/').count()
            } else {
                0
            };
            e.path.ancestors().skip(1).take(levels).map(Path::to_path_buf).collect::<Vec<_>>()
        });
        std::iter::once(dir.to_path_buf())
            .chain(joined)
            .filter_map(|path| {
                let monitor = gio::File::for_path(path)
                    .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                    .ok()?;
                let weak = self.this.clone();
                monitor.connect_changed(move |_, file, _, event| {
                    use gio::FileMonitorEvent as E;
                    let Some(tree) = weak.upgrade() else { return };
                    if file.basename().is_some_and(|name| filetree::is_hidden(name.as_os_str())) {
                        return;
                    }
                    if matches!(event, E::Created | E::Deleted | E::Renamed | E::MovedIn | E::MovedOut) {
                        tree.relist(id);
                    }
                    if event != E::AttributeChanged {
                        tree.act(Action::DiskChanged);
                    }
                });
                Some(monitor)
            })
            .collect()
    }

    /// Read folder `id` again soon; events that come meanwhile share the read.
    fn relist(&self, id: u64) {
        let mut folders = self.folders.borrow_mut();
        let Some(folder) = folders.get_mut(&id).filter(|f| f.timer.is_none()) else {
            return;
        };
        let weak = self.this.clone();
        folder.timer = Some(glib::timeout_add_local_once(RELIST_DELAY, move || {
            let Some(tree) = weak.upgrade() else { return };
            if let Some(folder) = tree.folders.borrow_mut().get_mut(&id) {
                folder.timer = None;
            }
            tree.load(id);
        }));
    }

    /// Read every open folder again.
    pub fn reload(&self) {
        let ids: Vec<u64> = self.folders.borrow().keys().copied().collect();
        for id in ids {
            self.load(id);
        }
    }

    /// Show the project at `root`.
    pub fn set_root(&self, root: &Path) {
        self.cancel_edit();
        for (_, mut folder) in self.folders.borrow_mut().drain() {
            folder.stop();
        }
        self.reveal.take();
        self.pending_new.take();
        if self.top.n_items() > 0 {
            self.top.remove_all();
        }
        let top = self.top.clone();
        self.open_folder(root.to_path_buf(), &top);
    }

    /// Show only `message`.
    pub fn show_message(&self, message: &str) {
        for (_, mut folder) in self.folders.borrow_mut().drain() {
            folder.stop();
        }
        self.top.splice(0, self.top.n_items(), &[boxed(Item::Message(message.to_string()))]);
    }

    /// Show the files of a search for `query`, with their folders.
    pub fn show_matches(&self, root: &Path, nodes: &[Node], query: &str) {
        fn items(root: &Path, nodes: &[Node]) -> Vec<Item> {
            nodes
                .iter()
                .map(|n| Item::Entry {
                    entry: Entry {
                        path: root.join(&n.path),
                        kind: if n.folder { Kind::Directory } else { Kind::File },
                        name: n.name.clone(),
                    },
                    kids: n.folder.then(|| items(root, &n.children)),
                })
                .collect()
        }
        self.query.replace(query.to_string());
        let new: Vec<Boxed> = items(root, nodes).into_iter().map(boxed).collect();
        self.top.splice(0, self.top.n_items(), &new);
        self.scroll.vadjustment().set_value(0.0);
    }

    /// Close every open folder.
    pub fn collapse_all(&self) {
        for i in (0..self.model.n_items()).rev() {
            if let Some(row) = self.model.row(i).filter(|r| r.depth() == 0 && r.is_expanded()) {
                row.set_expanded(false);
            }
        }
    }

    /// Select the row of `path` if it is on show; nothing otherwise.
    pub fn select(&self, path: Option<&Path>) {
        let found = path.and_then(|p| self.position_of(p)).unwrap_or(gtk4::INVALID_LIST_POSITION);
        if self.selection.selected() != found {
            self.selection.set_selected(found);
        }
    }

    /// Open the folders around `path`, then select it. `path` may be so new that
    /// its folder has to be read again.
    pub fn reveal(self: &Rc<Self>, path: &Path) {
        self.reveal.replace(Some(path.to_path_buf()));
        if self.position_of(path).is_none() {
            let mut ids = Vec::new();
            for (id, folder) in self.folders.borrow_mut().iter_mut() {
                if path.starts_with(&folder.dir) {
                    folder.loaded = false;
                    ids.push(*id);
                }
            }
            for id in ids {
                self.load(id);
            }
        }
        self.step_reveal();
    }

    /// One step of `reveal`: called again when a folder has been read.
    fn step_reveal(self: &Rc<Self>) {
        let Some(path) = self.reveal.borrow().clone() else { return };
        if let Some(position) = self.position_of(&path) {
            self.reveal.take();
            self.selection.set_selected(position);
            self.list.scroll_to(position, gtk4::ListScrollFlags::NONE, None);
            self.uncover(position);
            return;
        }
        // The deepest folder on show that holds it.
        let folder = (0..self.model.n_items())
            .filter_map(|i| self.model.row(i))
            .filter_map(|r| {
                entry_of(&r)
                    .filter(|e| e.kind == Kind::Directory && path.starts_with(&e.path))
                    .map(|e| (r, e.path))
            })
            .max_by_key(|(r, _)| r.depth());
        let dir = match folder {
            Some((row, _)) if !row.is_expanded() => {
                row.set_expanded(true);
                return;
            }
            Some((_, dir)) => Some(dir),
            None => None,
        };
        // Opened and read, and not in there: give up.
        let read = self.folders.borrow().values().any(|f| {
            f.loaded
                && match &dir {
                    Some(dir) => f.dir == *dir,
                    None => f.store.upgrade().as_ref() == Some(&self.top),
                }
        });
        if read {
            self.reveal.take();
        }
    }

    /// Where the row of `path` is listed.
    fn locate(&self, path: &Path) -> Option<(gio::ListStore, u32)> {
        let stores: Vec<_> = self.folders.borrow().values().filter_map(|f| f.store.upgrade()).collect();
        stores.into_iter().find_map(|store| {
            let at = (0..store.n_items()).find(|i| store.item(*i).is_some_and(|o| path_is(&o, path)))?;
            Some((store, at))
        })
    }

    /// `path` is gone: take its row away without waiting for the disk event.
    pub fn removed(&self, path: &Path) {
        if let Some((store, at)) = self.locate(path) {
            store.remove(at);
        }
    }

    // ---- names typed in place ----------------------------------------------------

    /// The folder a new entry goes to: the selected folder, or the one holding
    /// the selected file, else `root`.
    pub fn target_dir(&self, root: &Path) -> PathBuf {
        let row = self.model.row(self.selection.selected());
        match row.as_ref().and_then(entry_of) {
            Some(entry) if entry.kind == Kind::Directory => entry.path,
            Some(entry) => entry.path.parent().unwrap_or(root).to_path_buf(),
            None => root.to_path_buf(),
        }
    }

    /// Add a row to `dir` in which the name of a new file or folder is typed.
    pub fn begin_new(self: &Rc<Self>, dir: &Path, folder: bool) {
        if self.saving_name() {
            return;
        }
        self.cancel_edit();
        let open = self
            .folders
            .borrow()
            .values()
            .find(|f| f.dir == dir && f.loaded)
            .and_then(|f| f.store.upgrade());
        let Some(store) = open else {
            self.pending_new.replace(Some((dir.to_path_buf(), folder)));
            if let Some(row) = self.position_of(dir).and_then(|p| self.model.row(p)) {
                row.set_expanded(true);
            }
            return;
        };
        let item = boxed(Item::New { folder });
        // At the head of its kind, where it is near the folder's own row.
        let kinds: Vec<Option<Kind>> = store
            .iter::<Boxed>()
            .flatten()
            .map(|b| match &*b.borrow::<Item>() {
                Item::Entry { entry, .. } => Some(entry.kind),
                _ => None,
            })
            .collect();
        let at = if folder {
            0
        } else {
            kinds.iter().take_while(|k| k.is_some_and(|k| k != Kind::File)).count()
        };
        self.editing.replace(Some(Editing {
            at: Target::New {
                dir: dir.to_path_buf(),
                folder,
                store: store.clone(),
                item: item.clone(),
            },
            text: String::new(),
            busy: false,
        }));
        // In place of "Empty folder".
        let message = u32::from(kinds == [None]);
        store.splice(at as u32 * (1 - message), message, std::slice::from_ref(&item));
        let position = (0..self.model.n_items()).find(|i| self.model.row(*i).and_then(|r| r.item()).as_ref() == Some(item.upcast_ref()));
        if let Some(position) = position {
            self.list.scroll_to(position, gtk4::ListScrollFlags::NONE, None);
            self.uncover(position);
        }
    }

    /// Type a new name for `path` in its row.
    pub fn begin_rename(self: &Rc<Self>, path: &Path) {
        if self.saving_name() {
            return;
        }
        self.cancel_edit();
        let Some(position) = self.position_of(path) else { return };
        let text = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.editing.replace(Some(Editing {
            at: Target::Rename { path: path.to_path_buf() },
            text: text.clone(),
            busy: false,
        }));
        self.selection.set_selected(position);
        self.list.scroll_to(position, gtk4::ListScrollFlags::NONE, None);
        self.uncover(position);
        // A row that has to scroll into view gets its entry when it is bound.
        let row = self
            .rows
            .borrow()
            .values()
            .find(|r| {
                r.shown
                    .borrow()
                    .as_ref()
                    .and_then(|s| s.entry.as_ref())
                    .is_some_and(|e| e.path == path)
            })
            .cloned();
        if let Some(row) = row {
            self.show_entry(&row, &text);
        }
    }

    /// The last name typed is still being written to disk; its result belongs to
    /// the row it was typed in.
    fn saving_name(&self) -> bool {
        self.editing.borrow().as_ref().is_some_and(|e| e.busy)
    }

    fn show_entry(&self, row: &Rc<Row>, text: &str) {
        self.hide_entry(row);
        let entry = gtk4::Entry::builder().text(text).hexpand(true).build();
        entry.add_css_class("tree-entry");
        entry.set_widget_name("project-name");
        entry.set_valign(gtk4::Align::Center);
        entry.set_width_chars(4);
        entry.update_property(&[gtk4::accessible::Property::Label("Name")]);
        row.name.set_visible(false);
        row.mark.set_visible(false);
        row.actions.set_visible(false);
        row.line.insert_child_after(&entry, Some(&row.name));
        row.entry.replace(Some(entry.clone()));
        let weak = self.this.clone();
        entry.connect_changed(move |entry| {
            if let Some(tree) = weak.upgrade() {
                tree.typed(entry);
            }
        });
        let weak = self.this.clone();
        entry.connect_activate(move |_| {
            if let Some(tree) = weak.upgrade() {
                tree.finish_edit(true);
            }
        });
        let keys = gtk4::EventControllerKey::new();
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(tree) = weak.upgrade() {
                tree.cancel_edit();
                tree.list.grab_focus();
            }
            glib::Propagation::Stop
        });
        entry.add_controller(keys);
        // Clicking elsewhere keeps the name, as Enter does.
        let focus = gtk4::EventControllerFocus::new();
        let weak = self.this.clone();
        let own = entry.downgrade();
        focus.connect_leave(move |_| {
            let (weak, own) = (weak.clone(), own.clone());
            glib::idle_add_local_once(move || {
                // Not when the entry is only being put in another row.
                if let (Some(tree), Some(_)) = (weak.upgrade(), own.upgrade().filter(|e| e.parent().is_some())) {
                    tree.finish_edit(false);
                }
            });
        });
        entry.add_controller(focus);
        glib::idle_add_local_once(move || {
            if entry.parent().is_some() {
                entry.grab_focus();
                // Without the extension, which mostly stays.
                let text = entry.text();
                let stem = text.rfind('.').filter(|i| *i > 0).unwrap_or(text.len());
                entry.select_region(0, text[..stem].chars().count() as i32);
            }
        });
    }

    fn hide_entry(&self, row: &Row) {
        if let Some(entry) = row.entry.take() {
            row.line.remove(&entry);
            row.name.set_visible(true);
        }
    }

    fn problem(at: &Target, name: &str) -> Result<(), String> {
        match at {
            Target::New { dir, .. } => filetree::check_new(dir, name),
            Target::Rename { path } => filetree::check_rename(path, name),
        }
    }

    /// The name changed: say at once if it cannot be used.
    fn typed(&self, entry: &gtk4::Entry) {
        let text = entry.text();
        let Some(problem) = self.editing.borrow_mut().as_mut().map(|e| {
            e.text = text.to_string();
            let name = text.trim();
            if name.is_empty() {
                None
            } else {
                Self::problem(&e.at, name).err()
            }
        }) else {
            return;
        };
        set_class(entry, "error", problem.is_some());
        entry.set_tooltip_text(problem.as_deref());
    }

    /// Use the typed name. One that cannot be used stays to be corrected after
    /// Enter (`stay`), and is dropped with a message when the user went elsewhere.
    fn finish_edit(self: &Rc<Self>, stay: bool) {
        let Some((at, name)) = self
            .editing
            .borrow()
            .as_ref()
            .filter(|e| !e.busy)
            .map(|e| (e.at.clone(), e.text.trim().to_string()))
        else {
            return;
        };
        let same = matches!(&at, Target::Rename { path } if path.file_name().is_some_and(|n| *n == *name));
        if name.is_empty() || same {
            self.cancel_edit();
        } else if let Err(problem) = Self::problem(&at, &name) {
            self.act(Action::Say(problem));
            if stay {
                return;
            }
            self.cancel_edit();
        } else {
            if let Some(e) = self.editing.borrow_mut().as_mut() {
                e.busy = true;
            }
            self.act(match at {
                Target::New { dir, folder, .. } => Action::Create { dir, name, folder },
                Target::Rename { path } => Action::Rename { path, name },
            });
        }
        if stay {
            self.list.grab_focus();
        }
    }

    /// The disk was changed as typed: `now` is the new entry.
    pub fn edit_done(self: &Rc<Self>, now: &Path) {
        let Some(editing) = self.editing.take() else { return };
        self.hide_entries();
        match editing.at {
            Target::New { dir, folder, store, item } => {
                let at = store.find(&item);
                if let Some(at) = at {
                    store.remove(at);
                }
                // `api/users.rs` made folders too: the disk shows them.
                if now.parent() == Some(dir.as_path()) && self.position_of(now).is_none() {
                    let kind = if folder { Kind::Directory } else { Kind::File };
                    let name = now.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    place(
                        &store,
                        Entry {
                            path: now.into(),
                            kind,
                            name,
                        },
                    );
                }
            }
            Target::Rename { path } => {
                let open = self
                    .position_of(&path)
                    .and_then(|p| self.model.row(p))
                    .is_some_and(|r| r.is_expanded());
                if let Some((store, at)) = self.locate(&path) {
                    let old = store.item(at).and_downcast::<Boxed>().and_then(|b| match &*b.borrow::<Item>() {
                        Item::Entry { entry, .. } => Some(entry.clone()),
                        _ => None,
                    });
                    store.remove(at);
                    if let Some(old) = old {
                        // A joined row keeps the folders before the renamed one.
                        let own = now.file_name().unwrap_or_default().to_string_lossy();
                        let name = match old.name.rsplit_once('/') {
                            Some((before, _)) => format!("{before}/{own}"),
                            None => own.into_owned(),
                        };
                        place(
                            &store,
                            Entry {
                                path: now.into(),
                                kind: old.kind,
                                name,
                            },
                        );
                    }
                    if let Some(row) = self.position_of(now).and_then(|p| self.model.row(p)).filter(|_| open) {
                        row.set_expanded(true);
                    }
                }
            }
        }
        self.reveal(now);
        self.read_stale();
    }

    /// Drop the name being typed.
    pub fn cancel_edit(&self) {
        let Some(editing) = self.editing.take() else { return };
        self.hide_entries();
        if let Target::New { dir, store, item, .. } = editing.at {
            if let Some(at) = store.find(&item) {
                store.remove(at);
            }
            // Brings "Empty folder" back.
            if store.n_items() == 0 {
                let ids: Vec<u64> = self
                    .folders
                    .borrow()
                    .iter()
                    .filter(|(_, f)| f.dir == dir)
                    .map(|(id, _)| *id)
                    .collect();
                self.stale.borrow_mut().extend(ids);
            }
        }
        self.read_stale();
    }

    fn hide_entries(&self) {
        let rows: Vec<_> = self.rows.borrow().values().cloned().collect();
        for row in rows.iter().filter(|r| r.entry.borrow().is_some()) {
            self.hide_entry(row);
            self.paint(row);
        }
    }

    fn read_stale(&self) {
        for id in self.stale.take() {
            self.load(id);
        }
    }
}

impl Item {
    fn copy(&self) -> Item {
        match self {
            Item::Entry { entry, kids } => Item::Entry {
                entry: entry.clone(),
                kids: kids.as_ref().map(|k| k.iter().map(Item::copy).collect()),
            },
            Item::New { folder } => Item::New { folder: *folder },
            Item::Message(m) => Item::Message(m.clone()),
        }
    }
}

impl Folder {
    fn stop(&mut self) {
        for monitor in self.monitors.drain(..) {
            monitor.cancel();
        }
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

impl Row {
    fn new() -> Self {
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        let icon = gtk4::Image::new();
        icon.add_css_class("file-icon");
        line.append(&icon);
        let name = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .build();
        name.add_css_class("tree-name");
        line.append(&name);
        let mark = gtk4::Label::new(None);
        mark.add_css_class("git-mark");
        mark.set_visible(false);
        line.append(&mark);
        let actions = gtk4::Box::new(Orientation::Horizontal, 1);
        actions.add_css_class("row-actions");
        actions.set_visible(false);
        line.append(&actions);
        let expander = gtk4::TreeExpander::new();
        expander.set_child(Some(&line));
        Self {
            expander,
            line,
            icon,
            name,
            mark,
            actions,
            shown: RefCell::default(),
            entry: RefCell::default(),
        }
    }

    fn set_icon(&self, path: &Path, folder: bool, open: bool) {
        let (name, class) = super::file_icons::for_path(path, folder);
        self.icon
            .set_icon_name(Some(if folder && open { "folder-open-symbolic" } else { name }));
        for c in super::file_icons::CLASSES {
            set_class(&self.icon, c, c == class);
        }
    }
}

/// Put `entry` at its place among the sorted rows of `store`.
fn place(store: &gio::ListStore, entry: Entry) {
    let at = store
        .iter::<Boxed>()
        .flatten()
        .take_while(|b| match &*b.borrow::<Item>() {
            Item::Entry { entry: e, .. } => filetree::order((e.kind, &e.name), (entry.kind, &entry.name)).is_lt(),
            _ => false,
        })
        .count();
    store.insert(at as u32, &boxed(Item::Entry { entry, kids: None }));
}

/// Make `store` list `entries`, touching only rows that differ: the others keep
/// their open folders and the selection. Both are in tree order.
fn update(store: &gio::ListStore, entries: Vec<Entry>) {
    let wanted: HashSet<(&Path, &str, bool)> = entries.iter().map(|e| (e.path.as_path(), e.name.as_str(), is_dir(e))).collect();
    let stays = |object: Option<glib::Object>| {
        object.and_downcast::<Boxed>().is_some_and(
            |b| matches!(&*b.borrow::<Item>(), Item::Entry { entry: e, .. } if wanted.contains(&(e.path.as_path(), e.name.as_str(), is_dir(e)))),
        )
    };
    let mut end = store.n_items();
    while end > 0 {
        if stays(store.item(end - 1)) {
            end -= 1;
            continue;
        }
        let mut start = end - 1;
        while start > 0 && !stays(store.item(start - 1)) {
            start -= 1;
        }
        store.splice(start, end - start, &[] as &[Boxed]);
        end = start;
    }
    let mut new: Vec<Boxed> = Vec::new();
    let mut at = 0;
    for entry in entries {
        if store.item(at).is_some_and(|o| path_is(&o, &entry.path)) {
            store.splice(at, 0, &new);
            at += new.len() as u32 + 1;
            new.clear();
        } else {
            new.push(boxed(Item::Entry { entry, kids: None }));
        }
    }
    store.splice(at, 0, &new);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        let (name, kind) = match name.strip_suffix('/') {
            Some(folder) => (folder, Kind::Directory),
            None => (name, Kind::File),
        };
        Entry {
            path: Path::new("/p").join(name),
            kind,
            name: name.into(),
        }
    }

    fn names(store: &gio::ListStore) -> Vec<String> {
        store
            .iter::<Boxed>()
            .flatten()
            .map(|b| match &*b.borrow::<Item>() {
                Item::Entry { entry, .. } => entry.name.clone(),
                Item::New { .. } => "new".into(),
                Item::Message(m) => m.clone(),
            })
            .collect()
    }

    #[test]
    fn a_fresh_listing_touches_only_rows_that_differ() {
        let store = gio::ListStore::new::<Boxed>();
        update(&store, ["api/", "a", "b", "c"].map(entry).to_vec());
        let api = store.item(0).unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let log = changes.clone();
        store.connect_items_changed(move |_, at, removed, added| {
            if removed + added > 0 {
                log.borrow_mut().push((at, removed, added));
            }
        });
        update(&store, ["api/", "a", "b", "c"].map(entry).to_vec());
        assert!(changes.borrow().is_empty());
        update(&store, ["api/", "a", "b", "b2", "c", "d"].map(entry).to_vec());
        assert_eq!(names(&store), ["api", "a", "b", "b2", "c", "d"]);
        assert_eq!(*changes.borrow(), [(3, 0, 1), (5, 0, 1)]);
        update(&store, ["api/", "c"].map(entry).to_vec());
        assert_eq!(names(&store), ["api", "c"]);
        assert_eq!(store.item(0).unwrap(), api, "an open folder keeps its row");
        // A file in place of the folder is another row.
        update(&store, ["api", "c"].map(entry).to_vec());
        assert_ne!(store.item(0).unwrap(), api);
    }

    #[test]
    fn a_new_name_goes_to_its_place() {
        let store = gio::ListStore::new::<Boxed>();
        update(&store, ["src/", "a2", "a10"].map(entry).to_vec());
        place(&store, entry("a9"));
        place(&store, entry("zoo/"));
        assert_eq!(names(&store), ["src", "zoo", "a2", "a9", "a10"]);
    }
}
