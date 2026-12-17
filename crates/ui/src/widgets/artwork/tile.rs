use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;

use super::CoverSlot;

const ARTWORK_RESIZE_STEP: i32 = 128;

thread_local! {
    // Every cover's picture follows this one's fit, so a change shows on every cover at once.
    static COVER_FIT: gtk::Picture = cover_picture(gtk::ContentFit::Cover);
    // The cover each frame is bound to, by the frame.
    static BOUND: RefCell<HashMap<usize, Weak<RefCell<Option<BoundRequest>>>>> =
        RefCell::default();
}

fn frame_id(frame: &impl IsA<gtk::Widget>) -> usize {
    frame.as_ref().as_ptr() as usize
}

/// The cover the frame `frame` is bound to. A cover travels only to a frame bound to the same
/// picture.
pub fn bound_cover(frame: &gtk::Widget) -> Option<rufin_core::artwork::ArtworkKey> {
    BOUND.with(|bound| {
        let bound = bound.borrow().get(&frame_id(frame))?.upgrade()?;
        let key = bound.borrow().as_ref()?.key.clone();
        Some(key)
    })
}

/// Covers show whole inside their frames, or fill them.
pub fn set_fit_covers(fit: bool) {
    COVER_FIT.with(|source| {
        source.set_content_fit(if fit {
            gtk::ContentFit::Contain
        } else {
            gtk::ContentFit::Cover
        })
    });
}

/// How covers sit in their frames.
pub fn cover_fit() -> gtk::ContentFit {
    COVER_FIT.with(|source| source.content_fit())
}

/// How long a cover takes to fade in over its preview.
const COVER_FADE_MS: u32 = 160;
/// How long the playing track's cover takes to give way to the next track's.
const TRACK_FADE_MS: u32 = 240;
/// The widest and the tallest a cover's frame gets; a cover past it shows whole inside that frame.
const SHAPE_LIMIT: f32 = 2.0;

struct CoverReveal {
    animation: adw::TimedAnimation,
    softened: gtk::Picture,
    /// The track before's cover is leaving.
    leaving: bool,
}

#[derive(Clone)]
struct BoundRequest {
    owner: Weak<super::ArtworkState>,
    request: rufin_core::artwork::ArtworkRequest,
    key: rufin_core::artwork::ArtworkKey,
    playback: bool,
    display_size: i32,
}

impl BoundRequest {
    fn immediate(&self) -> bool {
        self.playback || self.request.cache_only
    }
}

#[derive(Clone)]
pub struct ArtworkTile {
    /// The cover's frame. Covers shown whole give it the picture's own shape.
    pub area: gtk::Overlay,
    /// The square the cover has in its page, with the frame in its middle.
    slot: CoverSlot,
    /// Whether the frame follows the picture's shape; a mosaic's quarters stay square.
    hugs: Rc<Cell<bool>>,
    image: gtk::Picture,
    size: Rc<Cell<i32>>,
    request_complete: Rc<Cell<bool>>,
    image_is_preview: Rc<Cell<bool>>,
    artwork_request: Rc<RefCell<Option<glib::JoinHandle<()>>>>,
    generation: Rc<Cell<u64>>,
    bound_request: Rc<RefCell<Option<BoundRequest>>>,
    animation: Rc<RefCell<Option<super::animation::Lease>>>,
    transition_pending: Rc<Cell<bool>>,
    transition: Rc<RefCell<Option<CoverReveal>>>,
    animated: Rc<Cell<bool>>,
    /// Set while an animation frame is shown, so texture listeners keep the still cover.
    presenting_frame: Rc<Cell<bool>>,
    /// The video that plays over the cover, with what follows its size.
    video: Rc<RefCell<Option<(gtk::Picture, glib::SignalHandlerId, gtk::WidgetPaintable)>>>,
    /// What the tile showed before a video's picture came or went, kept over the cover until
    /// what follows is there, with the video shape it had and the cover it lay over; and
    /// whether a picture follows.
    held: Rc<RefCell<Option<(gtk::Picture, Option<f32>, u64)>>>,
    awaited: Rc<Cell<bool>>,
    /// The widest shape a video widens the frame to; a wider one fits inside it.
    widest: Rc<Cell<f32>>,
}

#[derive(Clone)]
pub struct ArtworkTileWeak {
    area: glib::WeakRef<gtk::Overlay>,
    slot: glib::WeakRef<CoverSlot>,
    hugs: Rc<Cell<bool>>,
    image: glib::WeakRef<gtk::Picture>,
    size: Rc<Cell<i32>>,
    request_complete: Rc<Cell<bool>>,
    image_is_preview: Rc<Cell<bool>>,
    artwork_request: Rc<RefCell<Option<glib::JoinHandle<()>>>>,
    generation: Rc<Cell<u64>>,
    bound_request: Rc<RefCell<Option<BoundRequest>>>,
    animation: Rc<RefCell<Option<super::animation::Lease>>>,
    transition_pending: Rc<Cell<bool>>,
    transition: Rc<RefCell<Option<CoverReveal>>>,
    animated: Rc<Cell<bool>>,
    /// Set while an animation frame is shown, so texture listeners keep the still cover.
    presenting_frame: Rc<Cell<bool>>,
    video: Rc<RefCell<Option<(gtk::Picture, glib::SignalHandlerId, gtk::WidgetPaintable)>>>,
    /// What the tile showed before a video's picture came or went, kept over the cover until
    /// what follows is there, with the video shape it had and the cover it lay over; and
    /// whether a picture follows.
    held: Rc<RefCell<Option<(gtk::Picture, Option<f32>, u64)>>>,
    awaited: Rc<Cell<bool>>,
    /// The widest shape a video widens the frame to; a wider one fits inside it.
    widest: Rc<Cell<f32>>,
}

impl ArtworkTile {
    pub fn new(size: i32) -> Self {
        Self::in_slot(CoverSlot::new(Some(size)), size)
    }

    pub fn new_elastic_square() -> Self {
        Self::in_slot(CoverSlot::new(None), 1)
    }

    fn in_slot(slot: CoverSlot, size: i32) -> Self {
        let area = gtk::Overlay::new();
        area.add_css_class("cover-tile");
        area.add_css_class("card");
        // The frame fills its place in the square, also inside what a page wraps it in.
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_overflow(gtk::Overflow::Hidden);
        slot.set_child(&area);

        let sizing = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sizing.set_can_target(false);
        sizing.set_accessible_role(gtk::AccessibleRole::Presentation);
        area.set_child(Some(&sizing));

        let image = cover_picture(gtk::ContentFit::Cover);
        image.set_visible(false);
        area.add_overlay(&image);
        area.set_measure_overlay(&image, false);
        area.set_clip_overlay(&image, true);
        area.set_opacity(0.0);

        Self::from_widgets(slot, area, image, size)
    }

    pub fn from_widgets(
        slot: CoverSlot,
        area: gtk::Overlay,
        image: gtk::Picture,
        size: i32,
    ) -> Self {
        COVER_FIT.with(|source| {
            source
                .bind_property("content-fit", &image, "content-fit")
                .sync_create()
                .build();
        });
        area.set_measure_overlay(&image, false);
        area.set_clip_overlay(&image, true);

        let size = Rc::new(Cell::new(size));
        let request_complete = Rc::new(Cell::new(false));
        let artwork_request = Rc::new(RefCell::new(None));
        let generation = Rc::new(Cell::new(0));

        let tile = Self {
            area,
            slot,
            hugs: Rc::new(Cell::new(true)),
            image,
            size,
            request_complete,
            image_is_preview: Rc::new(Cell::new(false)),
            artwork_request,
            generation,
            bound_request: Rc::new(RefCell::new(None)),
            animation: Rc::new(RefCell::new(None)),
            transition_pending: Rc::new(Cell::new(false)),
            transition: Rc::new(RefCell::new(None)),
            animated: Rc::new(Cell::new(false)),
            presenting_frame: Rc::new(Cell::new(false)),
            video: Rc::default(),
            held: Rc::default(),
            awaited: Rc::default(),
            widest: Rc::new(Cell::new(10.0)),
        };
        tile.install_lifecycle();
        tile
    }

    /// The cover in its square: what a page places.
    pub fn widget(&self) -> gtk::Widget {
        self.slot.clone().upcast()
    }

    /// The cover's square, to wrap the cover in a page's own widgets.
    pub fn slot(&self) -> CoverSlot {
        self.slot.clone()
    }

    /// Keeps the frame square whatever the picture's shape, as a mosaic's quarters are.
    pub fn keep_square(&self) {
        self.hugs.set(false);
        self.sync_shape();
    }

    /// Gives `frame`, the square of a group this cover is the single one of, the cover's shape.
    pub(super) fn share_shape(&self, frame: &CoverSlot) {
        self.slot
            .bind_property("ratio", frame, "ratio")
            .sync_create()
            .build();
    }

    /// Shown whole, a cover's frame takes the picture's shape inside its square, up to
    /// `SHAPE_LIMIT`; a cover that fills its frame and a missing one keep the square.
    /// Width over height of the video that plays over the cover. While one is about to play,
    /// the tile keeps the shape it had: it changes once, when the picture is there.
    pub fn video_ratio(&self) -> Option<f32> {
        if let Some((_, before, _)) = self.held.borrow().as_ref() {
            return *before;
        }
        (self.video.borrow().as_ref())
            .and_then(|(video, ..)| video.paintable())
            .map(|picture| picture.intrinsic_aspect_ratio() as f32)
            .filter(|ratio| *ratio > 0.0)
            .map(|ratio| ratio.clamp(0.1, 10.0))
    }

    fn sync_shape(&self) {
        if self.held.borrow().is_some() {
            return;
        }
        let video = self.video_ratio().map(|ratio| ratio.min(self.widest.get()));
        let ratio = video.unwrap_or_else(|| {
            self.image
                .paintable()
                .filter(|_| self.hugs.get() && self.image.content_fit() == gtk::ContentFit::Contain)
                .map(|picture| picture.intrinsic_aspect_ratio() as f32)
                .filter(|ratio| *ratio > 0.0)
                .map_or(1.0, |ratio| ratio.clamp(1.0 / SHAPE_LIMIT, SHAPE_LIMIT))
        });
        if self.slot.ratio() != ratio {
            self.slot.set_ratio(ratio);
        }
        self.slot.set_wide(video.is_some());
    }

    /// Whether a video plays over the cover.
    pub fn shows_video(&self) -> bool {
        self.video.borrow().is_some()
    }

    /// Plays `video` over the cover, the frame taking the video's own shape at the cover's
    /// height, or shows the cover again. A picture that is `awaited`, and one that leaves,
    /// keep the tile as it shows now until what follows is there: the awaited picture, or the
    /// cover of what plays next. The cover of a video about to play never shows between.
    /// Holds a video's frame to `widest` at most, as the bottom bar's cover is.
    pub fn set_widest(&self, widest: f32) {
        self.widest.set(widest);
        self.sync_shape();
    }

    pub fn set_video(&self, video: Option<&gtk::gdk::Paintable>, awaited: bool) {
        let shown = self
            .video
            .borrow()
            .as_ref()
            .and_then(|(picture, ..)| picture.paintable());
        let leaves = shown.is_some() && shown.as_ref() != video;
        self.awaited.set(awaited && video.is_none());
        if leaves || self.awaited.get() {
            self.hold();
        }
        if shown.as_ref() != video {
            self.show_video(shown, video);
        }
        // The cover of what plays next may be there already; one still loading fades in.
        let covered = (self.held.borrow().as_ref()).is_some_and(|(.., cover)| {
            *cover != self.generation.get() && self.request_complete.get()
        });
        if video.is_some() || !self.awaited.get() && covered {
            self.release_held();
        }
        self.sync_shape();
    }

    /// Shows the cover the tile has, once it has it: no picture follows.
    pub fn show_cover(&self) {
        self.awaited.set(false);
        if self.request_complete.get() {
            self.release_held();
        }
    }

    /// Keeps the tile as it was last drawn over what it shows next.
    fn hold(&self) {
        if self.held.borrow().is_some() {
            return;
        }
        let (still, before) = match self.video.borrow().as_ref() {
            // A video that ended has an empty picture: its last frame is what was drawn last.
            Some((_, _, drawn)) => (drawn.current_image(), Some(self.slot.ratio())),
            None => (
                gtk::WidgetPaintable::new(Some(&self.area)).current_image(),
                None,
            ),
        };
        if still.intrinsic_width() > 0 {
            let picture = cover_picture(gtk::ContentFit::Fill);
            picture.set_paintable(Some(&still));
            self.area.add_overlay(&picture);
            self.area.set_measure_overlay(&picture, false);
            self.area.set_clip_overlay(&picture, true);
            self.held
                .replace(Some((picture, before, self.generation.get())));
        }
    }

    /// Shows the tile as it is again.
    fn release_held(&self) {
        let held = self.held.borrow_mut().take();
        if let Some((picture, ..)) = held {
            self.area.remove_overlay(&picture);
            self.sync_shape();
        }
    }

    /// What is held lies over the cover as it loads and fades in under it.
    fn raise_held(&self) {
        if let Some((picture, ..)) = self.held.borrow().as_ref() {
            picture.insert_before(&self.area, gtk::Widget::NONE);
        }
    }

    fn show_video(&self, shown: Option<gtk::gdk::Paintable>, video: Option<&gtk::gdk::Paintable>) {
        if let Some((picture, sized, _)) = self.video.borrow_mut().take() {
            if let Some(shown) = shown {
                shown.disconnect(sized);
            }
            self.area.remove_overlay(&picture);
        }
        if let Some(video) = video {
            let picture = cover_picture(gtk::ContentFit::Contain);
            picture.add_css_class("cover-video");
            picture.set_paintable(Some(video));
            self.area.add_overlay(&picture);
            self.area.set_measure_overlay(&picture, false);
            self.area.set_clip_overlay(&picture, true);
            let tile = self.downgrade();
            let sized = video.connect_invalidate_size(move |video| {
                if let Some(tile) = tile.upgrade() {
                    if video.intrinsic_width() == 0 {
                        tile.hold();
                    }
                    tile.sync_shape();
                }
            });
            let drawn = gtk::WidgetPaintable::new(Some(&self.area));
            self.video.replace(Some((picture, sized, drawn)));
        }
    }

    pub fn drag_paintable_source(&self) -> gtk::Picture {
        self.image.clone()
    }

    /// The cover's picture once it has loaded in full, not its preview.
    pub fn loaded_paintable(&self) -> Option<gtk::gdk::Paintable> {
        (self.request_complete.get() && !self.image_is_preview.get())
            .then(|| self.image.paintable())
            .flatten()
    }

    pub fn downgrade(&self) -> ArtworkTileWeak {
        ArtworkTileWeak {
            area: self.area.downgrade(),
            slot: self.slot.downgrade(),
            hugs: Rc::clone(&self.hugs),
            image: self.image.downgrade(),
            size: Rc::clone(&self.size),
            request_complete: Rc::clone(&self.request_complete),
            image_is_preview: Rc::clone(&self.image_is_preview),
            artwork_request: Rc::clone(&self.artwork_request),
            generation: Rc::clone(&self.generation),
            bound_request: Rc::clone(&self.bound_request),
            animation: Rc::clone(&self.animation),
            transition_pending: Rc::clone(&self.transition_pending),
            transition: Rc::clone(&self.transition),
            animated: Rc::clone(&self.animated),
            presenting_frame: Rc::clone(&self.presenting_frame),
            video: Rc::clone(&self.video),
            held: Rc::clone(&self.held),
            awaited: Rc::clone(&self.awaited),
            widest: Rc::clone(&self.widest),
        }
    }

    fn install_lifecycle(&self) {
        BOUND.with(|bound| {
            bound
                .borrow_mut()
                .insert(frame_id(&self.area), Rc::downgrade(&self.bound_request))
        });
        let tile = self.downgrade();
        let reshape = move |_: &gtk::Picture| {
            if let Some(tile) = tile.upgrade() {
                tile.sync_shape();
            }
        };
        self.image.connect_paintable_notify(reshape.clone());
        self.image.connect_content_fit_notify(reshape);
        let scale_watch = Rc::new(RefCell::new(
            None::<(glib::WeakRef<gtk::gdk::Surface>, glib::SignalHandlerId)>,
        ));
        let mapped_scale_watch = Rc::clone(&scale_watch);
        let tile = self.downgrade();
        self.area.connect_map(move |area| {
            if let Some(surface) = area.native().and_then(|native| native.surface()) {
                let tile = tile.clone();
                let handler = surface.connect_scale_notify(move |_| {
                    if let Some(tile) = tile.upgrade() {
                        tile.refresh_bound_artwork_size();
                    }
                });
                mapped_scale_watch.replace(Some((surface.downgrade(), handler)));
            }
            if let Some(tile) = tile.upgrade() {
                tile.refresh_bound_artwork_size();
                tile.start_artwork_request();
                tile.refresh_animation();
            }
        });
        let unmapped_scale_watch = Rc::clone(&scale_watch);
        let tile = self.downgrade();
        self.area.connect_unmap(move |_| {
            if let Some((surface, handler)) = unmapped_scale_watch.borrow_mut().take()
                && let Some(surface) = surface.upgrade()
            {
                surface.disconnect(handler);
            }
            if let Some(tile) = tile.upgrade() {
                tile.release_unmapped_artwork();
                tile.refresh_animation();
            }
        });
        let animation = Rc::clone(&self.animation);
        let artwork_request = Rc::clone(&self.artwork_request);
        let transition = Rc::clone(&self.transition);
        let bound_request = Rc::clone(&self.bound_request);
        self.area.connect_destroy(move |area| {
            BOUND.with(|bound| bound.borrow_mut().remove(&frame_id(area)));
            if let Some((surface, handler)) = scale_watch.borrow_mut().take()
                && let Some(surface) = surface.upgrade()
            {
                surface.disconnect(handler);
            }
            bound_request.borrow_mut().take();
            let transition = transition.borrow_mut().take();
            if let Some(transition) = transition {
                transition.animation.pause();
                if transition.softened.parent().is_some() {
                    area.remove_overlay(&transition.softened);
                }
            }
            let lease = animation.borrow_mut().take();
            drop(lease);
            if let Some(request) = artwork_request.borrow_mut().take() {
                request.abort();
            }
        });
    }

    fn refresh_animation(&self) {
        let session = self
            .animation
            .borrow()
            .as_ref()
            .map(|lease| Rc::clone(&lease.session));
        if let Some(session) = session {
            session.refresh();
        }
    }

    fn start_artwork_request(&self) {
        if self.request_complete.get() || self.has_artwork_request() {
            return;
        }
        let request = self.bound_request.borrow().clone();
        let Some(request) = request else { return };
        if !self.area.is_mapped() && !request.immediate() {
            return;
        }
        if let Some(owner) = request.owner.upgrade() {
            owner.load_artwork_tile(
                self,
                self.generation.get(),
                request.playback,
                request.request,
            );
        }
    }

    fn release_unmapped_artwork(&self) {
        if !self
            .bound_request
            .borrow()
            .as_ref()
            .is_some_and(|request| !request.immediate())
        {
            return;
        }
        self.stop_artwork_request();
        self.finish_transition();
        self.transition_pending.set(false);
        if self.image.paintable().is_some() {
            self.image.set_paintable(None::<&gtk::gdk::Paintable>);
            self.request_complete.set(false);
        }
        if !self.request_complete.get() {
            self.advance_generation();
            self.image.set_visible(false);
            self.area.remove_css_class("cover-fallback");
            self.area.add_css_class("cover-pending");
        }
    }

    fn advance_generation(&self) {
        self.generation.set(self.generation.get().saturating_add(1));
    }

    pub(super) fn bind_artwork_request(
        &self,
        owner: Weak<super::ArtworkState>,
        key: rufin_core::artwork::ArtworkKey,
        request: rufin_core::artwork::ArtworkRequest,
        playback: bool,
        display_size: i32,
    ) {
        let same_artwork = self
            .bound_request
            .borrow()
            .as_ref()
            .is_some_and(|previous| previous.key.same_asset(&key));
        let same_request = self
            .bound_request
            .borrow()
            .as_ref()
            .is_some_and(|previous| {
                previous.key == key && previous.request.binding == request.binding
            });
        if same_request {
            self.start_artwork_request();
            if self.request_complete.get() && !self.awaited.get() {
                self.release_held();
            }
            return;
        }
        // A new request for the same cover, as the track's details fill in, lets its fade go on.
        if !same_artwork {
            self.image_is_preview.set(false);
            self.finish_transition();
            self.transition_pending.set(playback);
        }
        self.advance_generation();
        self.request_complete.set(false);
        self.cancel_artwork_request();
        self.bound_request.replace(Some(BoundRequest {
            owner,
            key,
            request,
            playback,
            display_size,
        }));
        if !same_artwork && !playback {
            self.image.set_paintable(Option::<&gtk::gdk::Texture>::None);
        }
        let has_texture = self.image.paintable().is_some();
        if has_texture || self.area.has_css_class("cover-fallback") {
            self.sync_presentation(has_texture, true);
        } else {
            self.image.set_visible(false);
            self.area.remove_css_class("cover-fallback");
            self.area.add_css_class("cover-pending");
            self.area.set_opacity(1.0);
        }
        self.area.queue_draw();
        self.start_artwork_request();
    }

    pub fn has_artwork_request(&self) -> bool {
        self.artwork_request.borrow().is_some()
    }

    pub fn generation_is_current(&self, generation: u64) -> bool {
        self.generation.get() == generation
    }

    pub fn replace_artwork_request(&self, request: glib::JoinHandle<()>) {
        self.stop_artwork_request();
        self.artwork_request.replace(Some(request));
    }

    pub(super) fn animation_target(&self, generation: u64, scale: f64) -> super::animation::Target {
        super::animation::Target {
            area: self.area.downgrade(),
            picture: self.image.downgrade(),
            generation: Rc::clone(&self.generation),
            expected_generation: generation,
            size: Rc::clone(&self.size),
            scale: Cell::new(scale),
            presenting_frame: Rc::clone(&self.presenting_frame),
        }
    }

    /// Lets the tile play an animated cover. It then asks for the original image, which is the
    /// one known to keep its animation on every source.
    pub fn set_animated(&self, animated: bool) {
        if self.animated.replace(animated) != animated {
            self.refresh_bound_artwork_size();
        }
    }

    pub(super) fn is_animated(&self) -> bool {
        self.animated.get()
    }

    pub(super) fn set_animation(&self, lease: super::animation::Lease) {
        let session = Rc::clone(&lease.session);
        self.animation.replace(Some(lease));
        session.refresh();
    }

    pub(super) fn set_animation_scale(&self, scale: f64) {
        let active = self
            .animation
            .borrow()
            .as_ref()
            .map(|lease| (Rc::clone(&lease.session), Rc::clone(&lease.target)));
        if let Some((session, target)) = active {
            target.scale.set(scale);
            session.refresh();
        }
    }

    pub fn cancel_artwork_request(&self) {
        self.bound_request.borrow_mut().take();
        let lease = self.animation.borrow_mut().take();
        drop(lease);
        self.stop_artwork_request();
    }

    fn stop_artwork_request(&self) {
        if let Some(request) = self.artwork_request.borrow_mut().take() {
            request.abort();
        }
    }

    pub fn set_square_size(&self, size: i32) {
        let size = size.max(1);
        if self.size.replace(size) == size {
            return;
        }
        // A cover that fills what its page gives it takes no size of its own.
        if self.slot.size() > 0 {
            self.slot.set_size(size);
        }
        // GTK scales the bound texture down, so only outgrowing it needs a new one. That one is a
        // step larger, so resizing the window decodes the artwork a few times, not every frame.
        let bound_size = self
            .bound_request
            .borrow()
            .as_ref()
            .map(|bound| bound.display_size);
        if bound_size.is_some_and(|bound_size| bound_size < size) {
            self.refresh_artwork_size(
                (size + ARTWORK_RESIZE_STEP - 1) / ARTWORK_RESIZE_STEP * ARTWORK_RESIZE_STEP,
            );
        }
        let session = self
            .animation
            .borrow()
            .as_ref()
            .map(|lease| Rc::clone(&lease.session));
        if let Some(session) = session {
            session.refresh();
        }
    }

    fn refresh_artwork_size(&self, size: i32) {
        let bound = self.bound_request.borrow().clone();
        if let Some(bound) = bound
            && let Some(owner) = bound.owner.upgrade()
        {
            owner.bind_artwork_tile_request(
                self,
                bound.request.binding,
                size,
                bound.playback,
                bound.request.cache_only,
            );
        }
    }

    fn refresh_bound_artwork_size(&self) {
        let size = self
            .bound_request
            .borrow()
            .as_ref()
            .map(|bound| bound.display_size);
        if let Some(size) = size {
            self.refresh_artwork_size(size);
        }
    }

    pub fn bind_missing(&self) -> u64 {
        if self.request_complete.get()
            && self.bound_request.borrow().is_none()
            && self.image.paintable().is_none()
        {
            return self.generation.get();
        }
        self.bind_image_state(None, true)
    }

    fn bind_image_state(&self, texture: Option<gtk::gdk::Texture>, request_complete: bool) -> u64 {
        self.finish_transition();
        self.transition_pending.set(false);
        let generation = self.generation.get().saturating_add(1);
        self.generation.set(generation);
        let has_texture = texture.is_some();
        self.image.set_paintable(texture.as_ref());
        self.request_complete.set(request_complete);
        self.bound_request.borrow_mut().take();
        self.sync_presentation(has_texture, true);
        if request_complete && !self.awaited.get() {
            self.release_held();
        }
        generation
    }

    /// Calls `shown` with each texture the tile shows: its preview, then the cover. An animated
    /// cover's frames are left out, so what follows the cover stays still while it plays.
    pub fn connect_texture(&self, shown: std::rc::Rc<dyn Fn(&gtk::gdk::Texture)>) {
        let presenting_frame = Rc::clone(&self.presenting_frame);
        self.image.connect_paintable_notify(move |picture| {
            if presenting_frame.get() {
                return;
            }
            if let Some(texture) = picture.paintable().and_downcast::<gtk::gdk::Texture>() {
                shown(&texture);
            }
        });
    }

    pub fn set_texture_if_current(&self, generation: u64, texture: gtk::gdk::Texture) -> bool {
        self.set_cover_texture(generation, texture, true)
    }

    fn set_cover_texture(
        &self,
        generation: u64,
        texture: gtk::gdk::Texture,
        complete: bool,
    ) -> bool {
        if self.generation.get() != generation {
            return false;
        }
        // The cover fades in over what it replaces: its own preview, or the track's before it.
        // Under a held picture it loads unseen, and shows whole when that leaves.
        let holding = self.held.borrow().is_some();
        let reveal = self.transition_pending.replace(false) && !holding;
        // The cover that replaces its preview while the track before's is still leaving goes
        // in under it, and the leaving runs to its end.
        let leaving = self.transition.borrow().as_ref().is_some_and(|transition| {
            transition.leaving && transition.animation.state() == adw::AnimationState::Playing
        });
        let before = (!holding && (reveal || complete && self.image_is_preview.get() && !leaving))
            .then(|| self.image.paintable())
            .flatten();
        self.image.set_paintable(Some(&texture));
        self.image_is_preview.set(!complete);
        self.request_complete.set(complete);
        self.sync_presentation(true, true);
        if complete {
            self.complete_reveal();
            if !self.awaited.get() {
                self.release_held();
            }
        }
        match before {
            Some(before) if reveal => self.fade_from(&before, TRACK_FADE_MS, true),
            Some(preview) => self.fade_from(&preview, COVER_FADE_MS, false),
            None if reveal => self.reveal(&texture),
            None => {}
        }
        true
    }

    /// Lays `preview` over the cover and fades it out.
    fn fade_from(&self, preview: &gtk::gdk::Paintable, duration: u32, leaving: bool) {
        self.finish_transition();
        if !self.area.is_mapped() || !self.area.settings().is_gtk_enable_animations() {
            return;
        }
        let over = cover_picture(self.image.content_fit());
        over.set_paintable(Some(preview));
        self.area.add_overlay(&over);
        self.area.set_measure_overlay(&over, false);
        self.area.set_clip_overlay(&over, true);
        self.raise_held();
        let picture = over.downgrade();
        let fade = adw::TimedAnimation::new(
            &self.area,
            1.0,
            0.0,
            duration,
            adw::CallbackAnimationTarget::new(move |opacity| {
                if let Some(picture) = picture.upgrade() {
                    picture.set_opacity(opacity);
                }
            }),
        );
        fade.set_easing(adw::Easing::EaseOutCubic);
        let picture = over.downgrade();
        fade.connect_done(move |_| {
            if let Some(picture) = picture.upgrade() {
                picture.set_visible(false);
                picture.set_paintable(None::<&gtk::gdk::Paintable>);
            }
        });
        self.transition.replace(Some(CoverReveal {
            animation: fade.clone(),
            softened: over,
            leaving,
        }));
        fade.play();
    }

    pub(super) fn set_preview_if_current(
        &self,
        generation: u64,
        texture: gtk::gdk::Texture,
    ) -> bool {
        if self.image.paintable().is_some()
            && !self.image_is_preview.get()
            && !self.transition_pending.get()
        {
            return false;
        }
        self.set_cover_texture(generation, texture, false)
    }

    pub(super) fn has_preview(&self, generation: u64) -> bool {
        self.generation_is_current(generation)
            && self.image_is_preview.get()
            && self.image.paintable().is_some()
    }

    /// The preview is the cover: the whole one is missing or failed. A picture held over the
    /// tile then leaves for it.
    pub(super) fn keep_preview(&self) {
        self.image_is_preview.set(false);
        self.request_complete.set(true);
        if !self.awaited.get() {
            self.release_held();
        }
    }

    fn complete_reveal(&self) {
        let animation = self.transition.borrow().as_ref().and_then(|reveal| {
            (reveal.softened.is_visible()
                && reveal.animation.state() == adw::AnimationState::Finished)
                .then(|| reveal.animation.clone())
        });
        if let Some(animation) = animation {
            animation.set_value_from(0.2);
            animation.set_duration(80);
            animation.play();
        }
    }

    fn reveal(&self, texture: &gtk::gdk::Texture) {
        self.finish_transition();
        let width = texture.width() as f32;
        let height = texture.height() as f32;
        let bounds = gtk::graphene::Rect::new(0.0, 0.0, width, height);
        let snapshot = gtk::Snapshot::new();
        snapshot.push_clip(&bounds);
        snapshot.push_blur(f64::from(width.min(height)) * 0.06);
        snapshot.append_texture(texture, &bounds);
        snapshot.pop();
        snapshot.pop();
        let softened = cover_picture(self.image.content_fit());
        softened.set_paintable(
            snapshot
                .to_paintable(Some(&gtk::graphene::Size::new(width, height)))
                .as_ref(),
        );
        self.area.add_overlay(&softened);
        self.area.set_measure_overlay(&softened, false);
        self.area.set_clip_overlay(&softened, true);
        self.raise_held();
        let picture = softened.downgrade();
        let complete = Rc::clone(&self.request_complete);
        let target = adw::CallbackAnimationTarget::new(move |opacity| {
            if let Some(picture) = picture.upgrade() {
                picture.set_opacity(if complete.get() {
                    opacity
                } else {
                    opacity.max(0.2)
                });
            }
        });
        let transition = adw::TimedAnimation::new(&self.area, 1.0, 0.0, 200, target);
        transition.set_easing(adw::Easing::EaseInOutCubic);
        let area = self.area.downgrade();
        let picture = softened.downgrade();
        let complete = Rc::clone(&self.request_complete);
        transition.connect_done(move |_| {
            if let (Some(area), Some(picture)) = (area.upgrade(), picture.upgrade()) {
                if complete.get()
                    || !area.is_mapped()
                    || !area.settings().is_gtk_enable_animations()
                {
                    picture.set_visible(false);
                    picture.set_paintable(None::<&gtk::gdk::Paintable>);
                }
            }
        });
        self.transition.replace(Some(CoverReveal {
            animation: transition.clone(),
            softened,
            leaving: false,
        }));
        transition.play();
    }

    fn finish_transition(&self) {
        let transition = self.transition.borrow_mut().take();
        if let Some(transition) = transition {
            transition.animation.pause();
            self.area.remove_overlay(&transition.softened);
        }
    }

    pub fn clear_image(&self) {
        self.finish_transition();
        self.transition_pending.set(false);
        self.advance_generation();
        self.image.set_paintable(Option::<&gtk::gdk::Texture>::None);
        self.request_complete.set(false);
        self.bound_request.borrow_mut().take();
        self.sync_presentation(false, false);
    }

    pub fn set_fallback_if_current(&self, generation: u64) -> bool {
        if self.generation.get() != generation {
            return false;
        }
        self.finish_transition();
        self.transition_pending.set(false);
        self.generation.set(self.generation.get().saturating_add(1));
        self.image.set_paintable(Option::<&gtk::gdk::Texture>::None);
        // Settled, as a missing cover is: a picture held over the tile leaves for the
        // fallback. The request goes, so binding the cover again tries it again.
        self.request_complete.set(true);
        self.bound_request.borrow_mut().take();
        self.sync_presentation(false, true);
        if !self.awaited.get() {
            self.release_held();
        }
        true
    }

    pub fn set_missing_if_current(&self, generation: u64) -> bool {
        if self.generation.get() != generation {
            return false;
        }
        self.finish_transition();
        self.transition_pending.set(false);
        self.generation.set(self.generation.get().saturating_add(1));
        self.image.set_paintable(Option::<&gtk::gdk::Texture>::None);
        self.request_complete.set(true);
        self.sync_presentation(false, true);
        if !self.awaited.get() {
            self.release_held();
        }
        true
    }

    fn sync_presentation(&self, has_texture: bool, bound: bool) {
        self.area.remove_css_class("cover-pending");
        self.image.set_visible(has_texture);
        if bound && !has_texture {
            self.area.add_css_class("cover-fallback");
        } else {
            self.area.remove_css_class("cover-fallback");
        }
        self.area.set_opacity(if bound { 1.0 } else { 0.0 });
    }
}

impl ArtworkTileWeak {
    pub fn upgrade(&self) -> Option<ArtworkTile> {
        Some(ArtworkTile {
            area: self.area.upgrade()?,
            slot: self.slot.upgrade()?,
            hugs: Rc::clone(&self.hugs),
            image: self.image.upgrade()?,
            size: Rc::clone(&self.size),
            request_complete: Rc::clone(&self.request_complete),
            image_is_preview: Rc::clone(&self.image_is_preview),
            artwork_request: Rc::clone(&self.artwork_request),
            generation: Rc::clone(&self.generation),
            bound_request: Rc::clone(&self.bound_request),
            animation: Rc::clone(&self.animation),
            transition_pending: Rc::clone(&self.transition_pending),
            transition: Rc::clone(&self.transition),
            animated: Rc::clone(&self.animated),
            presenting_frame: Rc::clone(&self.presenting_frame),
            video: Rc::clone(&self.video),
            held: Rc::clone(&self.held),
            awaited: Rc::clone(&self.awaited),
            widest: Rc::clone(&self.widest),
        })
    }
}

fn cover_picture(content_fit: gtk::ContentFit) -> gtk::Picture {
    let picture = gtk::Picture::new();
    picture.set_accessible_role(gtk::AccessibleRole::Presentation);
    picture.set_can_shrink(true);
    picture.set_content_fit(content_fit);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture.set_halign(gtk::Align::Fill);
    picture.set_valign(gtk::Align::Fill);
    picture.set_can_target(false);
    picture
}
