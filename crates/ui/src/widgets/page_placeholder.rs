//! The shapes of a page that is still being read, where the page will show: a header and
//! cards for Home, rows with a cover for the rest.

use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PagePlaceholder {
        pub(super) cards: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PagePlaceholder {
        const NAME: &'static str = "RufinPagePlaceholder";
        type Type = super::PagePlaceholder;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("page-placeholder");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for PagePlaceholder {}

    impl WidgetImpl for PagePlaceholder {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let mut color = widget.color();
            color.set_alpha(color.alpha() * 0.08);
            let shape = |x: f32, y: f32, width: f32, height: f32, radius: f32| {
                let bounds = graphene::Rect::new(x, y, width, height);
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, radius));
                snapshot.append_color(&color, &bounds);
                snapshot.pop();
            };
            const EDGE: f32 = 16.0;
            if self.cards.get() {
                const CARD: f32 = 156.0;
                shape(EDGE, EDGE, width - EDGE * 2.0, 196.0, 12.0);
                let mut y = 196.0 + EDGE * 3.0;
                while y < height {
                    let mut x = EDGE;
                    while x + CARD <= width - EDGE {
                        shape(x, y, CARD, CARD, 8.0);
                        shape(x, y + CARD + 10.0, CARD * 0.8, 10.0, 5.0);
                        shape(x, y + CARD + 28.0, CARD * 0.5, 8.0, 4.0);
                        x += CARD + EDGE;
                    }
                    y += CARD + 64.0;
                }
            } else {
                const WIDTHS: [f32; 6] = [0.62, 0.46, 0.7, 0.4, 0.56, 0.5];
                let text = (width - 76.0 - EDGE).max(0.0);
                let mut y = EDGE;
                let mut row = 0;
                while y < height {
                    shape(EDGE, y, 48.0, 48.0, 8.0);
                    shape(76.0, y + 10.0, text * WIDTHS[row % 6] * 0.6, 10.0, 5.0);
                    shape(76.0, y + 30.0, text * WIDTHS[(row + 2) % 6] * 0.4, 8.0, 4.0);
                    y += 60.0;
                    row += 1;
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct PagePlaceholder(ObjectSubclass<imp::PagePlaceholder>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PagePlaceholder {
    /// Shows Home's header and cards, or a list's rows.
    pub fn set_cards(&self, cards: bool) {
        if self.imp().cards.replace(cards) != cards {
            self.queue_draw();
        }
    }
}
