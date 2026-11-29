//! Carries the sidebar's icons and saved covers between their places in the rail and in the
//! full list while the sidebar moves between the two, so it reads as one sidebar changing
//! shape.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

/// What travels: an entry's icon, or a saved cover as it was drawn.
pub(super) enum Carried {
    Icon(gtk::IconPaintable),
    Picture(gdk::Paintable),
}

/// One icon or cover with its place in the rail and its place in the full list.
pub(super) struct Traveller {
    pub(super) carried: Carried,
    pub(super) rail: gtk::Widget,
    pub(super) list: gtk::Widget,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SidebarMorph {
        pub(super) travellers: RefCell<Vec<Traveller>>,
        /// Where the travellers are: 0 in the rail, 1 in the full list.
        pub(super) at: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarMorph {
        const NAME: &'static str = "RufinSidebarMorph";
        type Type = super::SidebarMorph;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for SidebarMorph {}

    impl WidgetImpl for SidebarMorph {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let layer = self.obj();
            let at = self.at.get() as f32;
            for traveller in self.travellers.borrow().iter() {
                let (Some(rail), Some(list)) = (
                    traveller.rail.compute_bounds(&*layer),
                    traveller.list.compute_bounds(&*layer),
                ) else {
                    continue;
                };
                let between = |rail: f32, list: f32| rail + (list - rail) * at;
                let (width, height) = (
                    between(rail.width(), list.width()),
                    between(rail.height(), list.height()),
                );
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    between(rail.x(), list.x()),
                    between(rail.y(), list.y()),
                ));
                match &traveller.carried {
                    Carried::Icon(icon) => {
                        // Its colour goes from the one it has in the rail to the list's.
                        let (rail, list) = (traveller.rail.color(), traveller.list.color());
                        let color = gdk::RGBA::new(
                            between(rail.red(), list.red()),
                            between(rail.green(), list.green()),
                            between(rail.blue(), list.blue()),
                            between(rail.alpha(), list.alpha()),
                        );
                        icon.snapshot_symbolic(snapshot, width.into(), height.into(), &[color])
                    }
                    Carried::Picture(picture) => {
                        picture.snapshot(snapshot, width.into(), height.into())
                    }
                }
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct SidebarMorph(ObjectSubclass<imp::SidebarMorph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SidebarMorph {
    pub(super) fn new() -> Self {
        let layer: Self = glib::Object::new();
        layer.set_can_target(false);
        layer
    }

    pub(super) fn carrying(&self) -> bool {
        !self.imp().travellers.borrow().is_empty()
    }

    /// Takes `travellers` off their places: the layer draws them until they land.
    pub(super) fn carry(&self, travellers: Vec<Traveller>) {
        for traveller in &travellers {
            traveller.rail.set_opacity(0.0);
            traveller.list.set_opacity(0.0);
        }
        self.imp().travellers.replace(travellers);
    }

    /// Moves the travellers to `at`: 0 in the rail, 1 in the full list.
    pub(super) fn set_at(&self, at: f64) {
        self.imp().at.set(at);
        self.queue_draw();
    }

    /// Puts every traveller back in its places.
    pub(super) fn land(&self) {
        for traveller in self.imp().travellers.take() {
            traveller.rail.set_opacity(1.0);
            traveller.list.set_opacity(1.0);
        }
        self.queue_draw();
    }
}
