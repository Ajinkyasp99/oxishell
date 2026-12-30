//! The text view of editor and diff tabs: a GtkSourceView that lets
//! `code_colours` draw lines and boxes under the text. The same on Linux and macOS.

use gtk4::glib;
use gtk4::subclass::prelude::*;
use sourceview5::subclass::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

type Draw = Rc<dyn Fn(&gtk4::Snapshot)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CodeView {
        pub under_text: RefCell<Option<Draw>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CodeView {
        const NAME: &'static str = "OxiCodeView";
        type Type = super::CodeView;
        type ParentType = sourceview5::View;
    }

    impl ObjectImpl for CodeView {}
    impl WidgetImpl for CodeView {}
    impl ViewImpl for CodeView {}

    impl TextViewImpl for CodeView {
        fn snapshot_layer(&self, layer: gtk4::TextViewLayer, snapshot: gtk4::Snapshot) {
            // The current line's background first, then ours.
            self.parent_snapshot_layer(layer, snapshot.clone());
            if layer == gtk4::TextViewLayer::BelowText {
                let draw = self.under_text.borrow().clone();
                if let Some(draw) = draw {
                    draw(&snapshot);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct CodeView(ObjectSubclass<imp::CodeView>)
        @extends sourceview5::View, gtk4::TextView, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget, gtk4::Scrollable;
}

impl CodeView {
    pub fn new(buffer: &sourceview5::Buffer) -> Self {
        glib::Object::builder().property("buffer", buffer).build()
    }

    /// Draw between the background and the text, in buffer coordinates.
    pub fn set_under_text(&self, draw: impl Fn(&gtk4::Snapshot) + 'static) {
        self.imp().under_text.replace(Some(Rc::new(draw)));
    }
}
