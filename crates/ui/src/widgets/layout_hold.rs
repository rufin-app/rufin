//! Holds its child at a width while what is around it moves, so the child is laid out once for
//! the move and not at every width on the way. Its place shows the child's part that fits it,
//! or the child with room beside it.

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct LayoutHold {
        /// The width the child is held at, and whether its end edge stays in place rather than
        /// its start edge.
        pub(super) held: Cell<Option<(i32, bool)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LayoutHold {
        const NAME: &'static str = "RufinLayoutHold";
        type Type = super::LayoutHold;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Generic);
        }
    }

    impl ObjectImpl for LayoutHold {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_overflow(gtk::Overflow::Hidden);
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for LayoutHold {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child() else {
                return (0, 0, -1, -1);
            };
            let (minimum, natural, _, _) = child.measure(orientation, for_size);
            // A held child keeps its width whatever its place is.
            match (orientation, self.held.get()) {
                (gtk::Orientation::Horizontal, Some(_)) => (1, natural, -1, -1),
                _ => (minimum, natural, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let (held, end) = self.held.get().unwrap_or((width, false));
            let x = if end { width - held } else { 0 };
            child.size_allocate(&gtk::Allocation::new(x, 0, held, height), baseline);
        }
    }
}

glib::wrapper! {
    pub struct LayoutHold(ObjectSubclass<imp::LayoutHold>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LayoutHold {
    /// Holds the child `width` wide, with its end edge in place when `end`, or lets it follow
    /// its place again.
    pub fn hold(&self, held: Option<(i32, bool)>) {
        if self.imp().held.replace(held) != held {
            self.queue_resize();
        }
    }

    pub fn is_held(&self) -> bool {
        self.imp().held.get().is_some()
    }

    /// The width the child is laid out with.
    pub fn child_width(&self) -> i32 {
        self.first_child().map_or(0, |child| child.width())
    }
}
