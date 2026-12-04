use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::CoverSlot)]
    pub struct CoverSlot {
        /// The square's side; 0 takes what the page gives it.
        #[property(get, set = Self::set_size, minimum = 0)]
        size: Cell<i32>,
        /// Width over height of the place its child gets in the square's middle.
        #[property(get, set = Self::set_ratio, minimum = 0.1, maximum = 10.0, default = 1.0)]
        ratio: Cell<f32>,
        /// A child wider than tall widens the square to its shape, at the square's height:
        /// a video keeps the cover's height.
        #[property(get, set = Self::set_wide)]
        wide: Cell<bool>,
    }

    impl Default for CoverSlot {
        fn default() -> Self {
            Self {
                size: Cell::new(0),
                ratio: Cell::new(1.0),
                wide: Cell::new(false),
            }
        }
    }

    impl CoverSlot {
        fn set_size(&self, size: i32) {
            if self.size.replace(size) != size {
                self.obj().queue_resize();
            }
        }

        fn set_ratio(&self, ratio: f32) {
            // The square keeps its size, so only its child moves; a widened one resizes.
            if self.ratio.replace(ratio) != ratio {
                if self.wide.get() {
                    self.obj().queue_resize();
                } else {
                    self.obj().queue_allocate();
                }
            }
        }

        fn set_wide(&self, wide: bool) {
            if self.wide.replace(wide) != wide {
                self.obj().queue_resize();
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CoverSlot {
        const NAME: &'static str = "RufinCoverSlot";
        type Type = super::CoverSlot;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Generic);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for CoverSlot {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for CoverSlot {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let child = self.obj().first_child().map_or((0, 0), |child| {
                let (minimum, natural, _, _) = child.measure(orientation, -1);
                (minimum, natural)
            });
            let widened = orientation == gtk::Orientation::Horizontal
                && self.wide.get()
                && self.ratio.get() > 1.0;
            match self.size.get() {
                0 => (child.0, child.1, -1, -1),
                size if widened => {
                    let width = (size as f32 * self.ratio.get()).round() as i32;
                    (width, width, -1, -1)
                }
                size => (size, size, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let ratio = self.ratio.get();
            let (child_width, child_height) = if width as f32 > height as f32 * ratio {
                ((height as f32 * ratio).round() as i32, height)
            } else {
                (width, (width as f32 / ratio).round() as i32)
            };
            let (child_width, child_height) = (child_width.max(1), child_height.max(1));
            child.size_allocate(
                &gtk::Allocation::new(
                    (width - child_width) / 2,
                    (height - child_height) / 2,
                    child_width,
                    child_height,
                ),
                -1,
            );
        }
    }
}

glib::wrapper! {
    /// The square a cover has in its page. What it holds, the cover's frame or what a page
    /// wraps that in, takes the cover's shape in the square's middle.
    pub struct CoverSlot(ObjectSubclass<imp::CoverSlot>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl CoverSlot {
    /// A square `size` wide, or one that fills what the page gives it.
    pub fn new(size: Option<i32>) -> Self {
        let slot: Self = glib::Object::builder()
            .property("size", size.unwrap_or(0))
            .build();
        let fills = size.is_none();
        slot.set_hexpand(fills);
        slot.set_vexpand(fills);
        let align = if fills {
            gtk::Align::Fill
        } else {
            gtk::Align::Start
        };
        slot.set_halign(align);
        slot.set_valign(align);
        slot
    }

    /// The shorter side of the child's place in a square `side` wide.
    pub fn frame_side(&self, side: i32) -> i32 {
        let ratio = self.ratio();
        (side as f32 * ratio.min(1.0 / ratio)) as i32
    }

    pub fn set_child(&self, child: &impl IsA<gtk::Widget>) {
        child.set_parent(self);
    }

    /// Puts what `around` builds from the cover's frame (its button, its controls) in the
    /// square, so that takes the cover's shape with it.
    pub fn wrap(&self, around: impl FnOnce(&gtk::Widget) -> gtk::Widget) {
        let Some(frame) = self.first_child() else {
            return;
        };
        frame.unparent();
        around(&frame).set_parent(self);
    }
}
