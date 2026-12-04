//! The cover's travel between two places on screen: the bar and the fullscreen player, or the
//! player's stage and the strip above a lone view.

use gtk::{gdk, glib, graphene, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// How long the cover travels.
const COVER_FLIGHT_US: i64 = 380_000;
/// How many frames a flight waits for its ends to be laid out before giving up.
const COVER_FLIGHT_PATIENCE: u32 = 30;

pub struct CoverFlight {
    layer: gtk::Overlay,
    picture: gtk::Picture,
    place: Rc<Cell<Option<graphene::Rect>>>,
    host: RefCell<Option<glib::WeakRef<gtk::Overlay>>>,
    tick: Rc<RefCell<Option<gtk::TickCallbackId>>>,
    ends: Rc<RefCell<Vec<gtk::Widget>>>,
}

impl CoverFlight {
    pub fn new() -> Self {
        let layer = gtk::Overlay::new();
        layer.set_can_target(false);
        layer.set_visible(false);
        layer.set_accessible_role(gtk::AccessibleRole::Presentation);
        let filler = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filler.set_hexpand(true);
        filler.set_vexpand(true);
        layer.set_child(Some(&filler));
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Cover);
        picture.set_can_shrink(true);
        picture.add_css_class("cover-flight");
        picture.set_overflow(gtk::Overflow::Hidden);
        layer.add_overlay(&picture);
        let place = Rc::new(Cell::new(None::<graphene::Rect>));
        let placed = Rc::clone(&place);
        let flying = picture.downgrade();
        layer.connect_get_child_position(move |_, child| {
            if flying.upgrade().is_none_or(|picture| child != &picture) {
                return None;
            }
            placed.get().map(|rect| {
                gdk::Rectangle::new(
                    rect.x().round() as i32,
                    rect.y().round() as i32,
                    (rect.width().round() as i32).max(1),
                    (rect.height().round() as i32).max(1),
                )
            })
        });
        Self {
            layer,
            picture,
            place,
            host: RefCell::new(None),
            tick: Rc::new(RefCell::new(None)),
            ends: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Lays the flight over `host`, which spans every place a cover travels between.
    pub fn attach(&self, host: &gtk::Overlay) {
        host.add_overlay(&self.layer);
        host.set_measure_overlay(&self.layer, false);
        self.host.replace(Some(host.downgrade()));
    }

    fn host(&self) -> Option<gtk::Overlay> {
        self.host.borrow().as_ref().and_then(|host| host.upgrade())
    }

    /// Where `widget` is, when it is on screen.
    pub fn place_of(&self, widget: &impl IsA<gtk::Widget>) -> Option<graphene::Rect> {
        let widget = widget.as_ref();
        if !widget.is_mapped() {
            return None;
        }
        widget
            .compute_bounds(&self.host()?)
            .filter(|bounds| bounds.width() >= 1.0 && bounds.height() >= 1.0)
    }

    /// Ends a flight in progress where it stands.
    pub fn land(&self) {
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
        self.layer.set_visible(false);
        for end in self.ends.borrow_mut().drain(..) {
            end.remove_css_class("cover-in-flight");
        }
    }

    /// Carries `paintable` from `from` to where `to` is laid out. Neither `to` nor `hide` shows
    /// its own cover meanwhile. `sharper` offers a larger picture of the same cover once one has
    /// loaded. A `video` travels whole, as the places it plays in show it.
    pub fn fly(
        &self,
        paintable: Option<gdk::Paintable>,
        from: Option<graphene::Rect>,
        to: &impl IsA<gtk::Widget>,
        hide: Option<&gtk::Widget>,
        sharper: Option<Box<dyn Fn() -> Option<gdk::Paintable>>>,
        video: bool,
    ) {
        self.land();
        let (Some(paintable), Some(from), Some(host)) = (paintable, from, self.host()) else {
            return;
        };
        if !host.settings().is_gtk_enable_animations() {
            return;
        }
        let to = to.as_ref().clone();
        self.picture.set_content_fit(if video {
            gtk::ContentFit::Contain
        } else {
            crate::widgets::artwork::cover_fit()
        });
        self.picture.set_paintable(Some(&paintable));
        self.place.set(Some(from));
        self.layer.set_visible(true);
        self.layer.queue_allocate();
        let mut ends = vec![to.clone()];
        ends.extend(hide.cloned());
        for end in &ends {
            end.add_css_class("cover-in-flight");
        }
        self.ends.replace(ends);
        let layer = self.layer.clone();
        let picture = self.picture.clone();
        let place = Rc::clone(&self.place);
        let own_tick = Rc::clone(&self.tick);
        let own_ends = Rc::clone(&self.ends);
        let started = Cell::new(None::<i64>);
        let waited = Cell::new(0);
        let target = host.downgrade();
        let tick = host.add_tick_callback(move |_, clock| {
            let landed = || {
                layer.set_visible(false);
                for end in own_ends.borrow_mut().drain(..) {
                    end.remove_css_class("cover-in-flight");
                }
                own_tick.borrow_mut().take();
                glib::ControlFlow::Break
            };
            let destination = target.upgrade().and_then(|host| {
                to.is_mapped()
                    .then(|| to.compute_bounds(&host))
                    .flatten()
                    .filter(|bounds| bounds.width() >= 1.0 && bounds.height() >= 1.0)
            });
            let Some(destination) = destination else {
                waited.set(waited.get() + 1);
                return if waited.get() > COVER_FLIGHT_PATIENCE {
                    landed()
                } else {
                    glib::ControlFlow::Continue
                };
            };
            if let Some(sharp) = sharper.as_ref().and_then(|sharper| sharper())
                && picture.paintable().as_ref() != Some(&sharp)
            {
                picture.set_paintable(Some(&sharp));
            }
            let now = clock.frame_time();
            let start = started.get().unwrap_or_else(|| {
                started.set(Some(now));
                now
            });
            let progress = ((now - start) as f32 / COVER_FLIGHT_US as f32).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - progress).powi(3);
            let lerp = |a: f32, b: f32| a + (b - a) * eased;
            place.set(Some(graphene::Rect::new(
                lerp(from.x(), destination.x()),
                lerp(from.y(), destination.y()),
                lerp(from.width(), destination.width()),
                lerp(from.height(), destination.height()),
            )));
            layer.queue_allocate();
            if progress >= 1.0 {
                landed()
            } else {
                glib::ControlFlow::Continue
            }
        });
        self.tick.replace(Some(tick));
    }
}
