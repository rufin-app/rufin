use crate::player::bottom::remove_from_parent;
use crate::player::queue_panel::{QueuePanel, host};
use crate::widgets::artwork::ArtworkTile;
use crate::widgets::swipe::{SWIPE_ACTION_DISTANCE, SwipeAxis, install_touch_swipe};
use adw::prelude::*;
use playback::PlaybackView;
use rufin_core::settings::app::FullscreenPaneSettings;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
pub const FULLSCREEN_PLAYER_OPEN_TRANSITION_MS: u32 = 420;
pub const FULLSCREEN_PLAYER_CLOSE_TRANSITION_MS: u32 = 320;
/// How long the idle-faded controls take to come back, as the stylesheet fades them in.
const FADE_IN: std::time::Duration = std::time::Duration::from_millis(200);
/// How long the player fades in and out while its cover travels to and from the bar.
const FULLSCREEN_PLAYER_FADE_IN_MS: u32 = 240;
/// As long as the cover's travel back to the bar: what ends the player (hiding it, giving the
/// bars their own look back) then happens as the cover lands, not while it moves.
const FULLSCREEN_PLAYER_FADE_OUT_MS: u32 = 380;
pub const FULLSCREEN_PLAYER_DEFAULT_COVER_SIZE: i32 = 96;
/// How far the fullscreen player is dragged down before letting go closes it.
const FULLSCREEN_PLAYER_DRAG_CLOSE_DISTANCE: f64 = 120.0;
/// The queue's pane at the stage's end: this wide, less where the window leaves the rest under
/// this much.
const FULLSCREEN_PLAYER_QUEUE_WIDTH: i32 = 400;
/// The queue's pane keeps this far from the window's edge and from the rest of the stage.
const FULLSCREEN_PLAYER_QUEUE_MARGIN: i32 = 8;
/// From this width of the rest the cover block stands beside the lyrics; under it the strip
/// stands above them.
const FULLSCREEN_PLAYER_BESIDE_WIDTH: i32 = 700;
/// The padding at each side of the cover block and the lyrics, and the gap between them.
const FULLSCREEN_PLAYER_PADDING: i32 = 48;
const FULLSCREEN_PLAYER_GAP: i32 = 40;
/// The lyrics block's widest.
const FULLSCREEN_PLAYER_LYRICS_WIDTH: i32 = 720;
/// The cover block's widest.
const FULLSCREEN_PLAYER_BLOCK_WIDTH: i32 = 440;
/// The room the cover block keeps above and below it.
const FULLSCREEN_PLAYER_BLOCK_MARGIN: i32 = 24;
/// How long the cover block takes to slide between its places, while a pane fades in.
const FULLSCREEN_PLAYER_SLIDE_MS: u32 = 250;
/// The strip's cover in the bar form and in the narrow form.
const FULLSCREEN_PLAYER_STRIP_COVER_SIZE: i32 = 64;
const FULLSCREEN_PLAYER_NARROW_STRIP_COVER_SIZE: i32 = 44;

/// The lyrics or the queue, as the toggles open them.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum Pane {
    Lyrics,
    Queue,
}

/// The player's form, which the window's bar decides.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum Shape {
    /// The window's bar in its desktop row: Close and Lyrics at its start, its Show sidebar
    /// button the Queue toggle; the queue at the stage's end.
    Bar,
    /// The bar's narrow layout under a row with Close, Lyrics and Queue; one pane at a time.
    Narrow,
    /// The mini players, which keep the bar: the tall one shows the cover alone, the short one
    /// the cover beside the names.
    MiniTall,
    MiniShort,
}

pub struct FullscreenPlayerParts {
    pub root: gtk::Overlay,
    /// Holds the player's parts and lays them out for the size it is given.
    body_owner: crate::widgets::layout::AllocationOwner,
    /// The size the player was last laid out for, by its allocation or by a change.
    laid_out: Cell<(i32, i32)>,
    pub visible: Cell<bool>,
    pub animation_tick: RefCell<Option<gtk::TickCallbackId>>,
    pub slide_offset: Rc<Cell<i32>>,
    /// Closes the player: at the bar's start, or at the start of a narrow window's toggles row.
    pub close_button: gtk::Button,
    search_button: gtk::Button,
    /// Search and Customize display; the header holds them while the player is open.
    pub topbar: gtk::Box,
    /// Holds the controller and output buttons while the window is too narrow for them.
    pub playback_targets_host: gtk::Box,
    /// The tall mini player shows only the cover, with what is playing in the window's title; the
    /// short one shows the cover beside the details.
    pub mini: Cell<super::MiniPlayer>,
    shape: Cell<Shape>,
    stage: gtk::Box,
    rest: gtk::Box,
    /// The small cover and the names above the lyrics or the queue, where the cover block has
    /// no room beside them.
    pub(crate) strip: gtk::Box,
    strip_cover: ArtworkTile,
    strip_title: gtk::Label,
    strip_subtitle: gtk::Label,
    main: gtk::Box,
    /// The cover block: the cover, the names and the chips.
    column: gtk::Box,
    /// Shows the cover block moved by its slide, which asks no room of the stage.
    column_owner: crate::widgets::layout::AllocationOwner,
    top: gtk::Box,
    pub(crate) cover_host: gtk::Box,
    under_host: adw::Bin,
    lyrics_pane: adw::Bin,
    queue_pane: gtk::Box,
    /// Holds the queue panel in its pane; a video's view borrows the panel.
    pub(crate) queue_host: adw::Bin,
    /// The queue panel, which the queue's pane shows, and a video's view in a wide window.
    pub(crate) queue: Rc<QueuePanel>,
    /// A narrow window's row: Close, then Lyrics and Queue.
    toggles: gtk::Box,
    views: gtk::Box,
    lyrics_toggle: gtk::ToggleButton,
    queue_toggle: gtk::ToggleButton,
    /// Which panes are open, as the toggles left them.
    lyrics_open: Cell<bool>,
    queue_open: Cell<bool>,
    /// The pane opened last, which a narrow window keeps when both were open.
    last: Cell<Pane>,
    /// The lyrics sit in the cover block under the names instead of beside it.
    lyrics_under: Cell<bool>,
    pub lyrics_enabled: Rc<Cell<bool>>,
    pub visualizer_enabled: Rc<Cell<bool>>,
    details: gtk::Box,
    background: crate::player::fullscreen_background::FullscreenBackground,
    /// The bar's accent, from the colour the background is toned from.
    accent: gtk::CssProvider,
    /// The accent is the cover's: the player shows over its toned background.
    accent_on: Rc<Cell<bool>>,
    /// The accent follows the background's colour fade, and fades in and out with the player.
    accent_tick: Rc<Cell<bool>>,
    /// How much of the cover's accent the bar shows, from 0 (the theme's) to 1.
    accent_mix: Rc<Cell<f64>>,
    /// Carries the cover between the bar and the stage.
    pub flight: super::cover_flight::CoverFlight,
    /// The views' box, as the settings shape it.
    pane_boxes: gtk::CssProvider,
    idle: RefCell<Option<glib::SourceId>>,
    /// Whether the header and the bar are faded.
    faded: Cell<bool>,
    /// Lets the controls take presses once they have faded back in.
    targetable: RefCell<Option<glib::SourceId>>,
    pointer: Cell<(f64, f64)>,
    customize_button: gtk::Button,
    visualizer_panel: gtk::Box,
    pub(crate) lyrics_host: gtk::Box,
    pub cover: ArtworkTile,
    pub title: gtk::Label,
    pub artist: gtk::Label,
    pub album: gtk::Label,
    artist_row: gtk::Widget,
    album_row: gtk::Widget,
    pub artist_links: RefCell<Option<crate::widgets::detail_links::DetailLinkBinding>>,
    pub album_links: RefCell<Option<crate::widgets::detail_links::DetailLinkBinding>>,
    pub meta: gtk::Box,
    /// The cover block's slide between its places.
    slide: std::cell::OnceCell<adw::TimedAnimation>,
    /// Where the slide starts and ends, as the cover block's start margin.
    slide_span: Rc<Cell<(i32, i32)>>,
    /// The panes that fade in as the cover block slides.
    fading: Rc<RefCell<Vec<gtk::Widget>>>,
    /// The open panes' last look and place, taken before a layout that may close them.
    closing: RefCell<Vec<(gtk::Widget, gtk::gdk::Paintable, gtk::graphene::Rect)>>,
    /// The closed panes' last look, fading out where they stood as the cover block slides.
    ghosts: Rc<RefCell<Vec<gtk::Picture>>>,
    /// Whether the lyrics' and the queue's panes showed at the last layout.
    beside: Cell<(bool, bool)>,
    /// A pane opened or closed: the next layout slides instead of jumping.
    pub(crate) slide_next: Cell<bool>,
}

impl FullscreenPlayerParts {
    pub fn set_slide_offset(&self, offset: i32) {
        if self.slide_offset.replace(offset) != offset
            && let Some(parent) = self.root.parent()
        {
            parent.queue_allocate();
        }
    }

    fn mini(&self) -> bool {
        self.mini.get() != super::MiniPlayer::Off
    }

    /// Whether `pane` shows.
    fn pane_shown(&self, pane: Pane) -> bool {
        !self.mini()
            && match pane {
                Pane::Lyrics => self.lyrics_open.get() && self.lyrics_enabled.get(),
                Pane::Queue => self.queue_open.get(),
            }
    }

    /// Whether the lyrics are on screen.
    pub fn lyrics_visible(&self) -> bool {
        self.visible.get() && self.pane_shown(Pane::Lyrics)
    }

    /// Whether the queue's pane is open, which the bar's Queue toggle shows.
    pub(crate) fn queue_shown(&self) -> bool {
        self.pane_shown(Pane::Queue)
    }

    /// Whether the visualizer fills the player: it is on, and no mini player shows.
    pub fn visualizer_shown(&self) -> bool {
        self.visible.get() && !self.mini() && self.visualizer_enabled.get()
    }

    /// Whether the lyrics and the queue each take the stage beside the cover block, or one at a
    /// time under the strip.
    fn one_pane(&self) -> bool {
        self.shape.get() == Shape::Narrow
    }

    /// A toggle opens its pane or closes it; a narrow window shows one at a time, so opening
    /// one there closes the other.
    fn toggle_pane(&self, pane: Pane) {
        let open = !self.pane_shown(pane);
        let (this, other) = match pane {
            Pane::Lyrics => (&self.lyrics_open, &self.queue_open),
            Pane::Queue => (&self.queue_open, &self.lyrics_open),
        };
        this.set(open);
        if open {
            self.last.set(pane);
            if self.one_pane() {
                other.set(false);
            }
        }
    }

    /// A narrow window keeps one of the panes: the one opened last, else the queue. Whether
    /// that closed one.
    fn keep_one_pane(&self) -> bool {
        if !self.one_pane() || !(self.pane_shown(Pane::Lyrics) && self.pane_shown(Pane::Queue)) {
            return false;
        }
        match self.last.get() {
            Pane::Lyrics => self.queue_open.set(false),
            Pane::Queue => self.lyrics_open.set(false),
        }
        true
    }

    pub(crate) fn pane_settings(&self) -> FullscreenPaneSettings {
        FullscreenPaneSettings {
            lyrics: self.lyrics_open.get(),
            queue: self.queue_open.get(),
        }
    }

    /// A track on no album or by no one shows no row for them.
    fn sync_credit_rows_visible(&self) {
        self.artist_row.set_visible(!self.artist.text().is_empty());
        self.album_row.set_visible(!self.album.text().is_empty());
    }

    fn sync_meta_visible(&self) {
        self.meta
            .set_visible(self.shape.get() != Shape::MiniTall && self.meta.first_child().is_some());
    }

    pub fn attach_lyrics_pane(&self, pane: &crate::player::lyrics::LyricsPane) {
        self.lyrics_host.append(pane.widget());
    }

    /// The cover on screen: the cover block's, or the strip's.
    fn shown_cover(&self) -> Option<gtk::Widget> {
        if self.column_owner.is_visible() && self.cover_host.is_visible() {
            Some(self.cover.area.clone().upcast())
        } else if self.strip.is_visible() {
            Some(self.strip_cover.area.clone().upcast())
        } else {
            None
        }
    }

    /// Moves Close and Lyrics to the bar's seat, or back to the toggles row.
    pub(crate) fn host_toggles(&self, seat: Option<&gtk::Box>) {
        let (close_host, views_host) = match seat {
            Some(seat) => (seat, seat),
            None => (&self.toggles, &self.views),
        };
        for (widget, host, first) in [
            (
                self.close_button.upcast_ref::<gtk::Widget>(),
                close_host,
                true,
            ),
            (self.lyrics_toggle.upcast_ref(), views_host, false),
        ] {
            if widget.parent().as_ref() == Some(host.upcast_ref()) {
                continue;
            }
            if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
                parent.remove(widget);
            }
            if first {
                host.prepend(widget);
            } else if seat.is_some() {
                host.append(widget);
            } else {
                host.prepend(widget);
            }
        }
    }

    /// Lays the stage out for `width` × `height` and what is open, and gives where the cover
    /// block starts.
    fn arrange(&self, width: i32, height: i32) -> i32 {
        let shape = self.shape.get();
        let mini = self.mini();
        let narrow = shape == Shape::Narrow;
        let lyrics = self.pane_shown(Pane::Lyrics);
        let queue = self.pane_shown(Pane::Queue);
        let under = lyrics && self.lyrics_under.get();
        let lyrics_beside = lyrics && !under;
        // The toggles row stands under the stage in a narrow window.
        self.toggles.set_visible(narrow && self.visible.get());
        self.queue_toggle.set_visible(narrow);
        self.lyrics_toggle
            .set_visible(self.lyrics_enabled.get() && !mini);
        for (toggle, shown) in [(&self.lyrics_toggle, lyrics), (&self.queue_toggle, queue)] {
            if toggle.is_active() != shown {
                toggle.set_active(shown);
            }
        }
        let toggles_height = if self.toggles.is_visible() {
            self.toggles.measure(gtk::Orientation::Vertical, width).1
        } else {
            0
        };
        let stage_height = (height - toggles_height).max(1);
        // The queue: at the stage's end in the bar form, under the strip in a narrow window.
        let queue_host: &gtk::Box = if narrow { &self.rest } else { &self.stage };
        if self.queue_pane.parent().as_ref() != Some(queue_host.upcast_ref()) {
            remove_from_parent(&self.queue_pane);
            queue_host.append(&self.queue_pane);
        }
        self.queue_pane.set_visible(queue);
        let queue_beside = queue && !narrow;
        let queue_width = (FULLSCREEN_PLAYER_QUEUE_WIDTH).min(width - 400).max(1);
        let margin = FULLSCREEN_PLAYER_QUEUE_MARGIN;
        self.queue_pane.set_hexpand(narrow);
        self.queue_pane
            .set_size_request(if queue_beside { queue_width } else { -1 }, -1);
        self.queue_pane.set_margin_start(margin);
        self.queue_pane.set_margin_end(margin);
        self.queue_pane
            .set_margin_top(if narrow { 12 } else { margin });
        let rest = if queue_beside {
            width - queue_width - 2 * margin
        } else {
            width
        };
        // The cover block alone, the cover block beside the lyrics, or the strip above the
        // lyrics or the queue.
        let pair = !narrow && lyrics_beside && rest >= FULLSCREEN_PLAYER_BESIDE_WIDTH;
        let strip = !mini && !pair && (lyrics_beside || narrow && queue);
        self.strip.set_visible(strip);
        self.column_owner.set_visible(!strip);
        self.main.set_visible(!(narrow && queue));
        let strip_cover = if narrow {
            FULLSCREEN_PLAYER_NARROW_STRIP_COVER_SIZE
        } else {
            FULLSCREEN_PLAYER_STRIP_COVER_SIZE
        };
        self.strip_cover.set_square_size(strip_cover);
        let (strip_side, strip_top) = if narrow { (8, 12) } else { (32, 16) };
        self.strip.set_margin_start(strip_side);
        self.strip.set_margin_end(strip_side);
        self.strip.set_margin_top(strip_top);
        // The lyrics: beside the cover block or under the strip, in a block of their own; or
        // in the cover block under the names.
        if under {
            host(&self.under_host, &self.lyrics_host);
        } else if lyrics {
            host(&self.lyrics_pane, &self.lyrics_host);
        }
        self.under_host.set_visible(under);
        self.lyrics_pane.set_visible(lyrics_beside);
        // A video wider than tall plays as tall as a cover would stand, so its block is wider.
        let video = self.cover.video_ratio().filter(|ratio| *ratio > 1.0);
        let lyrics_width = if pair {
            let block = block_width(rest, video, pair);
            (FULLSCREEN_PLAYER_LYRICS_WIDTH)
                .min(rest - 2 * FULLSCREEN_PLAYER_PADDING - FULLSCREEN_PLAYER_GAP - block)
        } else if narrow {
            width - 48
        } else {
            (FULLSCREEN_PLAYER_LYRICS_WIDTH).min(rest - 64)
        }
        .max(1);
        self.lyrics_pane.set_size_request(lyrics_width, -1);
        self.lyrics_pane.set_margin_top(if strip { 12 } else { 0 });
        // The cover block: beside the lyrics, or alone in the rest's middle; the short mini
        // player stands the names beside the cover.
        let landscape = shape == Shape::MiniShort;
        self.top.set_orientation(if landscape {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        });
        self.top.set_spacing(if landscape { 48 } else { 18 });
        self.details.set_visible(shape != Shape::MiniTall);
        self.details.set_halign(if landscape {
            gtk::Align::Start
        } else {
            gtk::Align::Fill
        });
        let x = if landscape { 0.0 } else { 0.5 };
        for label in [&self.title, &self.artist, &self.album] {
            label.set_xalign(x);
        }
        self.meta.set_halign(if landscape {
            gtk::Align::Start
        } else {
            gtk::Align::Center
        });
        self.cover_host.set_hexpand(landscape);
        // Beside the lyrics or alone, the block is as wide; the cover in it is then held to
        // the height it has.
        let block = if mini {
            (width - 16).max(48)
        } else {
            block_width(rest, video, pair)
        };
        self.column.set_size_request(block, -1);
        let start = if mini {
            8
        } else if pair {
            (rest - block - FULLSCREEN_PLAYER_GAP - lyrics_width) / 2
        } else {
            (rest - block) / 2
        };
        // The cover takes the height the rest of the block leaves, up to the block's width.
        let names = if self.details.is_visible() && !landscape {
            self.details.measure(gtk::Orientation::Vertical, block).1 + self.top.spacing()
        } else {
            0
        };
        let room = stage_height
            - if mini {
                16
            } else {
                2 * FULLSCREEN_PLAYER_BLOCK_MARGIN
            }
            - names;
        let cover = if landscape {
            room.min(width * 40 / 100)
        } else if under {
            // The lyrics under the names take half the room.
            (room / 2).min(block)
        } else {
            room.min(block)
        };
        // A video keeps its shape: one wider than tall is as tall as its width allows.
        let cover = match self.cover.video_ratio() {
            Some(ratio) if ratio > 1.0 => cover.min((block as f32 / ratio) as i32),
            _ => cover,
        };
        self.cover.set_square_size(cover.max(48));
        self.under_host.set_size_request(
            -1,
            if under {
                (room - cover - 16).max(1)
            } else {
                -1
            },
        );
        self.under_host.set_margin_top(if under { 16 } else { 0 });
        self.column_owner.set_valign(if mini {
            gtk::Align::Fill
        } else {
            gtk::Align::Center
        });
        self.lyrics_pane.set_margin_start(if pair {
            FULLSCREEN_PLAYER_GAP
        } else if strip {
            ((rest - lyrics_width) / 2).max(0)
        } else {
            0
        });
        self.sync_meta_visible();
        start.max(0)
    }

    /// Moves the cover block to `to`, its start margin: sliding there while a pane opens or
    /// closes, with the panes that open fading in, and at once otherwise.
    fn slide_column(&self, to: i32, animate: bool) {
        let animation = self.slide.get_or_init(|| {
            let (owner, span, fading, ghosts) = (
                self.column_owner.downgrade(),
                Rc::clone(&self.slide_span),
                Rc::clone(&self.fading),
                Rc::clone(&self.ghosts),
            );
            let target = adw::CallbackAnimationTarget::new(move |progress| {
                let (from, to) = span.get();
                if let Some(owner) = owner.upgrade() {
                    // The block stands at its place and is drawn back towards where it was.
                    let sign = if owner.direction() == gtk::TextDirection::Rtl {
                        -1.0
                    } else {
                        1.0
                    };
                    owner.set_offset_x(sign * (from - to) as f32 * (1.0 - progress as f32));
                }
                for pane in fading.borrow().iter() {
                    pane.set_opacity(progress);
                }
                for ghost in ghosts.borrow().iter() {
                    ghost.set_opacity(1.0 - progress);
                }
            });
            let animation = adw::TimedAnimation::builder()
                .widget(&self.column)
                .value_from(0.0)
                .value_to(1.0)
                .duration(FULLSCREEN_PLAYER_SLIDE_MS)
                .easing(adw::Easing::EaseOutCubic)
                .target(&target)
                .build();
            let (root, ghosts) = (self.root.downgrade(), Rc::clone(&self.ghosts));
            animation.connect_done(move |_| {
                if let Some(root) = root.upgrade() {
                    clear_ghosts(&root, &ghosts);
                }
            });
            animation
        });
        let beside = (self.lyrics_pane.is_visible(), self.queue_pane.is_visible());
        let closing = self.closing.take();
        // A layout again while the cover block slides there leaves the slide running.
        if !animate
            && self.beside.get() == beside
            && animation.state() == adw::AnimationState::Playing
            && self.slide_span.get().1 == to
        {
            return;
        }
        let before = self.beside.replace(beside);
        for pane in self.fading.borrow_mut().drain(..) {
            pane.set_opacity(1.0);
        }
        clear_ghosts(&self.root, &self.ghosts);
        // Where the block shows now, its slide included.
        let (was, shown_to) = self.slide_span.get();
        let progress = if animation.state() == adw::AnimationState::Playing {
            animation.value()
        } else {
            1.0
        };
        let from = shown_to + ((was - shown_to) as f64 * (1.0 - progress)).round() as i32;
        self.column.set_margin_start(to);
        if !animate {
            self.slide_span.set((to, to));
            animation.reset();
            self.column_owner.set_offset_x(0.0);
            return;
        }
        let lyrics_pane = self.lyrics_pane.clone().upcast::<gtk::Widget>();
        let queue_pane = self.queue_pane.clone().upcast::<gtk::Widget>();
        let opened = [
            (beside.0 && !before.0).then(|| lyrics_pane.clone()),
            (beside.1 && !before.1).then(|| queue_pane.clone()),
        ];
        for pane in opened.into_iter().flatten() {
            pane.set_opacity(0.0);
            self.fading.borrow_mut().push(pane);
        }
        // A closed pane leaves its last look where it stood, fading out as the block slides.
        for (pane, image, bounds) in closing {
            let closed = (pane == lyrics_pane && before.0 && !beside.0)
                || (pane == queue_pane && before.1 && !beside.1);
            if !closed {
                continue;
            }
            let ghost = gtk::Picture::for_paintable(&image);
            ghost.set_can_target(false);
            ghost.set_can_shrink(true);
            ghost.set_content_fit(gtk::ContentFit::Fill);
            ghost.set_halign(gtk::Align::Start);
            ghost.set_valign(gtk::Align::Start);
            ghost.set_margin_start(bounds.x().round() as i32);
            ghost.set_margin_top(bounds.y().round() as i32);
            ghost.set_size_request(
                bounds.width().round() as i32,
                bounds.height().round() as i32,
            );
            self.root.add_overlay(&ghost);
            self.root.set_measure_overlay(&ghost, false);
            // Under the stage, whose cover block slides across where the pane stood.
            ghost.insert_before(&self.root, Some(&self.body_owner));
            self.ghosts.borrow_mut().push(ghost);
        }
        self.slide_span.set((from, to));
        animation.reset();
        animation.play();
    }

    /// Keeps the open panes' look and place, for a layout that may close them.
    fn capture_panes(&self) {
        let panes = [
            self.lyrics_pane.clone().upcast::<gtk::Widget>(),
            self.queue_pane.clone().upcast(),
        ];
        *self.closing.borrow_mut() = panes
            .into_iter()
            .filter(|pane| pane.is_mapped())
            .filter_map(|pane| {
                let bounds = pane.compute_bounds(&self.root)?;
                let image = gtk::WidgetPaintable::new(Some(&pane)).current_image();
                Some((pane, image, bounds))
            })
            .collect();
    }

    /// The visualizer follows its setting and the mini players.
    fn apply_mode(&self) {
        self.visualizer_panel.set_visible(self.visualizer_shown());
    }
}

/// The cover block's width in a rest `rest` wide, beside the lyrics or alone.
/// The cover block's width. A wide `video` takes the cover's height and its own shape, up to
/// three fifths of the room beside the lyrics, or the whole of it alone.
fn block_width(rest: i32, video: Option<f32>, pair: bool) -> i32 {
    let room = rest - 2 * FULLSCREEN_PLAYER_PADDING - FULLSCREEN_PLAYER_GAP;
    let block = (room * 42 / 100).clamp(240, FULLSCREEN_PLAYER_BLOCK_WIDTH);
    let Some(ratio) = video else {
        return block;
    };
    let limit = if pair {
        room * 3 / 5
    } else {
        rest - 2 * FULLSCREEN_PLAYER_PADDING
    };
    ((block as f32 * ratio) as i32).min(limit).max(block)
}

fn clear_ghosts(root: &gtk::Overlay, ghosts: &RefCell<Vec<gtk::Picture>>) {
    for ghost in ghosts.borrow_mut().drain(..) {
        root.remove_overlay(&ghost);
    }
}

pub fn build_fullscreen_player(
    visualizer: &crate::player::visualizer::VisualizerParts,
    settings: &rufin_core::settings::Settings,
) -> FullscreenPlayerParts {
    let visualizer_area = &visualizer.fullscreen_area;
    let resource = "player/fullscreen.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        root: gtk::Overlay,
        body: gtk::Box,
        stage: gtk::Box,
        rest: gtk::Box,
        strip: gtk::Box,
        strip_cover_host: gtk::Box,
        strip_title: gtk::Label,
        strip_subtitle: gtk::Label,
        main: gtk::Box,
        column: gtk::Box,
        top: gtk::Box,
        cover_host: gtk::Box,
        details: gtk::Box,
        title_slide: gtk::ScrolledWindow, title_viewport: gtk::Viewport,
        artist_slide: gtk::ScrolledWindow, artist_viewport: gtk::Viewport,
        album_slide: gtk::ScrolledWindow, album_viewport: gtk::Viewport,
        title: gtk::Label,
        artist: gtk::Label,
        album: gtk::Label,
        artist_fade: gtk::Widget,
        album_fade: gtk::Widget,
        meta: gtk::Box,
        under_host: adw::Bin,
        lyrics_pane: adw::Bin,
        queue_pane: gtk::Box,
        queue_host: adw::Bin,
        toggles: gtk::Box,
        close_button: gtk::Button,
        views: gtk::Box,
        lyrics_toggle: gtk::ToggleButton,
        queue_toggle: gtk::ToggleButton,
        topbar: gtk::Box,
        search_button: gtk::Button,
        customize_button: gtk::Button,
        playback_targets_host: gtk::Box,
        lyrics_host: gtk::Box,
        visualizer_panel: gtk::Box,
    });
    let background = crate::player::fullscreen_background::FullscreenBackground::new();
    root.set_child(Some(&background));
    // The visualizer is the bottom layer, under everything the player shows. It runs from
    // under the header to the window's bottom, the bar drawing its part behind its controls.
    visualizer_panel.append(visualizer_area);
    let cover = ArtworkTile::new(FULLSCREEN_PLAYER_DEFAULT_COVER_SIZE);
    for area in [visualizer_area, &visualizer.bar_area] {
        area.set_frame(&visualizer_panel);
        area.set_ring_target(&cover.area);
    }
    root.add_overlay(&visualizer_panel);
    root.set_measure_overlay(&visualizer_panel, false);
    // The player lays itself out as it is allocated, so its form follows the window's size in
    // the same frame. Its parts' sizes come from that form and ask nothing of the window.
    let body_owner = crate::widgets::layout::allocation_owner(&body, |_, _| {});
    root.add_overlay(&body_owner);
    root.set_measure_overlay(&body_owner, false);
    // The stage is exactly the player's size. GtkOverlay would give it no less than the sizes
    // its last layout asked for, so a window that shrinks, as leaving fullscreen does, kept the
    // larger window's layout.
    let filled = body_owner.downgrade();
    root.connect_get_child_position(move |root, child| {
        let body = filled
            .upgrade()
            .filter(|body| body.upcast_ref::<gtk::Widget>() == child)?;
        // GTK measures a widget before it allocates it.
        body.preferred_size();
        Some(gtk::gdk::Rectangle::new(0, 0, root.width(), root.height()))
    });
    background.set_visible(false);
    cover.area.add_css_class("fullscreen-player-cover");
    cover_host.append(&cover.widget());
    main.remove(&column);
    let column_owner = crate::widgets::layout::allocation_owner(&column, |_, _| {});
    main.prepend(&column_owner);
    let strip_cover = ArtworkTile::new(FULLSCREEN_PLAYER_STRIP_COVER_SIZE);
    strip_cover_host.append(&strip_cover.widget());
    let queue = Rc::new(QueuePanel::new(false));
    queue.connect();
    queue_host.set_child(Some(&queue.root));
    crate::widgets::text_slide::install(&title_slide, &title_viewport, &title);
    crate::widgets::text_slide::install(&artist_slide, &artist_viewport, &artist);
    crate::widgets::text_slide::install(&album_slide, &album_viewport, &album);
    let pane = &settings.fullscreen_pane;
    let parts = FullscreenPlayerParts {
        root,
        body_owner,
        laid_out: Cell::new((0, 0)),
        visible: Cell::new(false),
        animation_tick: RefCell::new(None),
        slide_offset: Rc::new(Cell::new(0)),
        close_button,
        search_button,
        topbar,
        playback_targets_host,
        mini: Cell::new(super::MiniPlayer::Off),
        shape: Cell::new(Shape::Bar),
        stage,
        rest,
        strip,
        strip_cover,
        strip_title,
        strip_subtitle,
        main,
        column,
        column_owner,
        top,
        cover_host,
        under_host,
        lyrics_pane,
        queue_pane,
        queue_host,
        queue,
        toggles,
        views,
        lyrics_toggle,
        queue_toggle,
        lyrics_open: Cell::new(pane.lyrics),
        queue_open: Cell::new(pane.queue),
        last: Cell::new(Pane::Queue),
        lyrics_under: Cell::new(settings.player_display.fullscreen_lyrics_under_cover),
        lyrics_enabled: Rc::new(Cell::new(settings.player_display.fullscreen_lyrics_visible)),
        visualizer_enabled: Rc::new(Cell::new(
            settings.player_display.fullscreen_visualizer_visible,
        )),
        details,
        background,
        accent: gtk::CssProvider::new(),
        accent_on: Rc::new(Cell::new(false)),
        accent_tick: Rc::new(Cell::new(false)),
        accent_mix: Rc::new(Cell::new(0.0)),
        flight: super::cover_flight::CoverFlight::new(),
        pane_boxes: gtk::CssProvider::new(),
        idle: RefCell::new(None),
        faded: Cell::new(false),
        targetable: RefCell::new(None),
        pointer: Cell::new((0.0, 0.0)),
        customize_button,
        visualizer_panel,
        lyrics_host,
        cover,
        title,
        artist,
        album,
        artist_row: artist_fade,
        album_row: album_fade,
        artist_links: RefCell::new(None),
        album_links: RefCell::new(None),
        meta,
        slide: std::cell::OnceCell::new(),
        slide_span: Rc::new(Cell::new((0, 0))),
        fading: Rc::new(RefCell::new(Vec::new())),
        closing: RefCell::new(Vec::new()),
        ghosts: Rc::new(RefCell::new(Vec::new())),
        beside: Cell::new((false, false)),
        slide_next: Cell::new(false),
    };
    parts.apply_mode();
    parts
}

use crate::player::state::NowPlayingPresentation;
use gtk::glib;

/// The fullscreen player's background and auto-hide rows, as Preferences and the player's own
/// settings show them.
pub(crate) struct DisplayRows {
    pub dynamic: adw::SwitchRow,
    pub image: adw::SwitchRow,
    pub blur: (adw::ActionRow, gtk::Scale),
    pub boxes: adw::SwitchRow,
    pub box_opacity: (adw::ActionRow, gtk::Scale),
    pub auto_hide: adw::SwitchRow,
    pub auto_hide_delay: (adw::ActionRow, gtk::Scale),
}

/// Shows and saves the display rows. The cover's blur only applies while the background shows
/// the cover, the boxes' opacity while there are boxes, and the delay while controls hide.
pub(crate) fn bind_display_rows(
    settings: &Rc<crate::widgets::settings::SettingsState>,
    player: &Rc<crate::player::PlayerUi>,
    rows: DisplayRows,
) {
    use crate::widgets::scale::{
        install_scale_scroll_forwarding, install_sliding_value_bubble, install_value_reset,
    };
    let saved = {
        let player = Rc::downgrade(player);
        move |_: &rufin_core::settings::Settings| {
            if let Some(player) = player.upgrade() {
                player.apply_fullscreen_display_settings();
            }
        }
    };
    type Field = fn(&mut rufin_core::settings::Settings) -> &mut bool;
    let switches: [(&adw::SwitchRow, Field); 4] = [
        (&rows.dynamic, |settings| {
            &mut settings.player_display.fullscreen_dynamic_background
        }),
        (&rows.image, |settings| {
            &mut settings.player_display.fullscreen_background_image
        }),
        (&rows.boxes, |settings| {
            &mut settings.player_display.fullscreen_pane_boxes
        }),
        (&rows.auto_hide, |settings| {
            &mut settings.player_display.fullscreen_auto_hide
        }),
    ];
    for (row, field) in switches {
        settings.bind_switch(row, "fullscreen display", field, saved.clone());
    }
    type Number = fn(&mut rufin_core::settings::Settings) -> &mut f64;
    type Scale<'a> = (
        &'a (adw::ActionRow, gtk::Scale),
        (f64, f64),
        &'a [f64],
        f64,
        fn(f64) -> String,
        Number,
    );
    let scales: [Scale; 3] = [
        (
            &rows.blur,
            (0.0, 20.0),
            &[0.0, 10.0, 20.0],
            100.0,
            |value| format!("{value:.0}%"),
            |settings| &mut settings.player_display.fullscreen_background_blur,
        ),
        (
            &rows.box_opacity,
            (0.0, 100.0),
            &[0.0, 50.0, 100.0],
            100.0,
            |value| format!("{value:.0}%"),
            |settings| &mut settings.player_display.fullscreen_pane_box_opacity,
        ),
        (
            &rows.auto_hide_delay,
            (1.0, 30.0),
            &[1.0, 10.0, 20.0, 30.0],
            1.0,
            |value| format!("{value:.0} s"),
            |settings| &mut settings.player_display.fullscreen_auto_hide_seconds,
        ),
    ];
    for ((row, scale), (lower, upper), marks, factor, bubble, field) in scales {
        scale.set_range(lower, upper);
        scale.set_increments(1.0, 5.0);
        for &mark in marks {
            scale.add_mark(mark, gtk::PositionType::Bottom, None);
        }
        install_scale_scroll_forwarding(scale);
        install_sliding_value_bubble(scale, bubble);
        settings.bind_scale(scale, "fullscreen display", factor, field, saved.clone());
        install_value_reset(
            scale,
            &scale.adjustment(),
            *field(&mut rufin_core::settings::Settings::default()) * factor,
        );
        row.set_activatable_widget(Some(scale));
    }
    let sync = {
        let (dynamic, image, blur, boxes, box_opacity) = (
            rows.dynamic.downgrade(),
            rows.image.downgrade(),
            rows.blur.0.downgrade(),
            rows.boxes.downgrade(),
            rows.box_opacity.0.downgrade(),
        );
        move || {
            let (Some(dynamic), Some(image), Some(blur), Some(boxes), Some(box_opacity)) = (
                dynamic.upgrade(),
                image.upgrade(),
                blur.upgrade(),
                boxes.upgrade(),
                box_opacity.upgrade(),
            ) else {
                return;
            };
            image.set_sensitive(dynamic.is_active());
            blur.set_sensitive(dynamic.is_active() && image.is_active());
            box_opacity.set_sensitive(boxes.is_active());
        }
    };
    sync();
    for row in [&rows.dynamic, &rows.image, &rows.boxes] {
        let sync = sync.clone();
        row.connect_active_notify(move |_| sync());
    }
    rows.auto_hide
        .bind_property("active", &rows.auto_hide_delay.0, "sensitive")
        .sync_create()
        .build();
}

pub(super) fn present_fullscreen_settings(shell: &Rc<crate::player::PlayerUi>) {
    let Some(app) = shell.shell() else {
        return;
    };
    let window = app.chrome.window.clone();
    let key = rufin_core::settings::LibraryListKey::FullscreenTracks;
    let resource = "player/fullscreen_settings.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        dialog: adw::PreferencesDialog,
        page: adw::PreferencesPage,
        layout_group: adw::PreferencesGroup,
        layout_reset: gtk::Button,
        display_reset: gtk::Button,
        fields_group: adw::PreferencesGroup,
        lyrics_placement: adw::ToggleGroup,
        show_lyrics: adw::SwitchRow,
        hide_lyrics_controls: adw::SwitchRow,
        show_visualizer: adw::SwitchRow,
        dynamic_background: adw::SwitchRow,
        background_image: adw::SwitchRow,
        background_blur_row: adw::ActionRow,
        background_blur: gtk::Scale,
        pane_boxes: adw::SwitchRow,
        pane_box_opacity_row: adw::ActionRow,
        pane_box_opacity: gtk::Scale,
        auto_hide: adw::SwitchRow,
        auto_hide_delay_row: adw::ActionRow,
        auto_hide_delay: gtk::Scale,
        click_to_play: adw::SwitchRow,
    });
    // The player's switches of Preferences, where the player is.
    type Field = fn(&mut rufin_core::settings::Settings) -> &mut bool;
    let switches: [(adw::SwitchRow, Field); 4] = [
        (show_lyrics, |settings| {
            &mut settings.player_display.fullscreen_lyrics_visible
        }),
        (hide_lyrics_controls, |settings| {
            &mut settings.player_display.fullscreen_hide_lyrics_controls
        }),
        (show_visualizer, |settings| {
            &mut settings.player_display.fullscreen_visualizer_visible
        }),
        (click_to_play, |settings| {
            &mut settings.player_display.video_click_toggles_playback
        }),
    ];
    for (row, field) in switches {
        let weak = Rc::downgrade(shell);
        app.settings
            .bind_switch(&row, "fullscreen display", field, move |_| {
                if let Some(shell) = weak.upgrade() {
                    shell.apply_fullscreen_display_settings();
                }
            });
    }
    bind_display_rows(
        &app.settings,
        shell,
        DisplayRows {
            dynamic: dynamic_background,
            image: background_image,
            blur: (background_blur_row, background_blur),
            boxes: pane_boxes,
            box_opacity: (pane_box_opacity_row, pane_box_opacity),
            auto_hide,
            auto_hide_delay: (auto_hide_delay_row, auto_hide_delay),
        },
    );
    lyrics_placement.set_active(u32::from(
        app.settings
            .current
            .borrow()
            .player_display
            .fullscreen_lyrics_under_cover,
    ));
    let placement = lyrics_placement.downgrade();
    app.settings
        .refresh_while_mapped(&layout_group, move |settings| {
            if let Some(placement) = placement.upgrade() {
                placement.set_active(u32::from(
                    settings.player_display.fullscreen_lyrics_under_cover,
                ));
            }
        });
    let weak = Rc::downgrade(shell);
    app.settings.bind_section_reset(
        &layout_group,
        &layout_reset,
        rufin_core::settings::SettingsSection::FullscreenLayout,
        move || {
            if let Some(shell) = weak.upgrade() {
                shell.apply_fullscreen_display_settings();
                shell.save_fullscreen_pane();
            }
        },
    );
    let weak = Rc::downgrade(shell);
    lyrics_placement.connect_active_notify(move |group| {
        if let Some(shell) = weak.upgrade()
            && let Some(app) = shell.shell()
            && app
                .settings
                .set_app_setting("fullscreen display", group.active() == 1, |settings| {
                    &mut settings.player_display.fullscreen_lyrics_under_cover
                })
                .is_some()
        {
            shell.apply_fullscreen_display_settings();
            shell.save_fullscreen_pane();
        }
    });
    dialog.set_content_width(crate::widgets::layout::large_popup_content_width(560));
    dialog.set_content_height(crate::widgets::layout::large_popup_content_height(
        window.height(),
        640,
    ));
    let rows = Rc::new(RefCell::new(Vec::new()));
    let weak = Rc::downgrade(shell);
    let changed: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(shell) = weak.upgrade() {
            shell.refresh_fullscreen_columns();
        }
    });
    crate::widgets::library_field_editor::populate_library_field_rows(
        &app.settings,
        Rc::clone(&changed),
        key,
        &fields_group,
        &rows,
    );
    let weak = Rc::downgrade(shell);
    let display = crate::widgets::display::DisplayEditor::new(
        &app.settings.current.borrow().library_list(key).display,
        move |display| {
            if let Some(shell) = weak.upgrade()
                && let Some(app) = shell.shell()
            {
                app.settings.update_library_list_settings(key, |settings| {
                    settings.display = display.clone()
                });
                shell.apply_fullscreen_display_settings();
                shell.refresh_fullscreen_columns();
            }
        },
    );
    display.set_layout(Some(rufin_core::settings::LibraryLayout::Row));
    page.remove(&fields_group);
    page.add(&display.group);
    page.add(&fields_group);
    display.group.set_header_suffix(Some(&display_reset));
    let shown = display_reset.downgrade();
    app.settings.refresh_while_mapped(&page, move |settings| {
        let list = settings.library_list(key);
        display.sync(&list.display);
        if let Some(reset) = shown.upgrade() {
            reset.set_visible(!list.display_is_default(key));
        }
    });
    let weak = Rc::downgrade(shell);
    let fields_group = fields_group.downgrade();
    crate::widgets::settings::connect_confirmed_reset(&display_reset, None, move || {
        let (Some(shell), Some(fields_group)) = (weak.upgrade(), fields_group.upgrade()) else {
            return;
        };
        let Some(app) = shell.shell() else {
            return;
        };
        if !app
            .settings
            .update_library_list_settings(key, |settings| settings.reset_display(key))
        {
            return;
        }
        crate::widgets::library_field_editor::populate_library_field_rows(
            &app.settings,
            Rc::clone(&changed),
            key,
            &fields_group,
            &rows,
        );
        shell.apply_fullscreen_display_settings();
        changed();
    });
    crate::widgets::popup::present_light_dismiss_dialog(&dialog, &window);
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FullscreenPlaybackRefresh {
    None,
    Visualizer,
    Static,
}

pub fn fullscreen_playback_refresh(
    previous: Option<&PlaybackView>,
    next: &PlaybackView,
) -> FullscreenPlaybackRefresh {
    let Some(previous) = previous else {
        return FullscreenPlaybackRefresh::Static;
    };
    if previous.transport.current != next.transport.current {
        FullscreenPlaybackRefresh::Static
    } else if previous.transport.effective_state() != next.transport.effective_state() {
        FullscreenPlaybackRefresh::Visualizer
    } else {
        FullscreenPlaybackRefresh::None
    }
}

pub fn connect_fullscreen_player_controls(shell: &Rc<crate::player::PlayerUi>) {
    let Some(app) = shell.shell() else {
        return;
    };
    let parts = &shell.views.fullscreen_player;
    let close_shell = Rc::downgrade(shell);
    parts.close_button.connect_clicked(move |_| {
        if let Some(shell) = close_shell.upgrade() {
            shell.close_fullscreen_player();
        }
    });
    let search_shell = Rc::downgrade(shell);
    parts.search_button.connect_clicked(move |_| {
        if let Some(app) = search_shell.upgrade().and_then(|shell| shell.shell()) {
            app.chrome.topbar.open_command_center(false);
        }
    });

    // Dragging the header's buttons or the cover down follows the finger and closes the
    // fullscreen player; swiping the cover sideways skips like the bar does.
    for (target, skips) in [
        (parts.topbar.clone().upcast::<gtk::Widget>(), false),
        (parts.cover_host.clone().upcast(), true),
    ] {
        let claims_shell = Rc::downgrade(shell);
        let moved_shell = Rc::downgrade(shell);
        let released_shell = Rc::downgrade(shell);
        install_touch_swipe(
            &target,
            move |axis, _, dy| {
                let Some(shell) = claims_shell.upgrade() else {
                    return false;
                };
                match axis {
                    SwipeAxis::Horizontal => skips,
                    SwipeAxis::Vertical => {
                        dy > 0.0
                            && shell.mini.get() == super::MiniPlayer::Off
                            && shell
                                .views
                                .fullscreen_player
                                .animation_tick
                                .borrow()
                                .is_none()
                    }
                }
            },
            move |axis, _, dy| {
                if axis == SwipeAxis::Vertical
                    && let Some(shell) = moved_shell.upgrade()
                {
                    shell
                        .views
                        .fullscreen_player
                        .set_slide_offset(dy.max(0.0).round() as i32);
                }
            },
            move |axis, dx, dy| {
                let Some(shell) = released_shell.upgrade() else {
                    return;
                };
                match axis {
                    SwipeAxis::Horizontal if dx.abs() >= SWIPE_ACTION_DISTANCE => {
                        shell.swipe_track(dx);
                    }
                    SwipeAxis::Horizontal => {}
                    SwipeAxis::Vertical => {
                        let offset = Some(shell.views.fullscreen_player.slide_offset.get());
                        if dy >= FULLSCREEN_PLAYER_DRAG_CLOSE_DISTANCE {
                            shell.hide_fullscreen_player(offset, true);
                        } else {
                            shell.animate_fullscreen_player(true, offset, true);
                        }
                    }
                }
            },
        );
    }

    let weak = Rc::downgrade(shell);
    parts.customize_button.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            present_fullscreen_settings(&shell);
        }
    });
    let weak = Rc::downgrade(shell);
    parts
        .cover
        .drag_paintable_source()
        .connect_paintable_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.refresh_fullscreen_background();
            }
        });
    shell.apply_fullscreen_display_settings();
    for (toggle, pane) in [
        (&parts.lyrics_toggle, Pane::Lyrics),
        (&parts.queue_toggle, Pane::Queue),
    ] {
        let weak = Rc::downgrade(shell);
        toggle.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.change_fullscreen_panes(|parts| parts.toggle_pane(pane));
            }
        });
    }
    let weak = Rc::downgrade(shell);
    parts.body_owner.set_size_callback(move |width, height| {
        if let Some(shell) = weak.upgrade()
            && shell.views.fullscreen_player.laid_out.get() != (width, height)
        {
            shell.apply_fullscreen_responsive_layout_for_size(width, height);
        }
    });
    {
        let window = app.chrome.window.clone();
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&window),
            &parts.pane_boxes,
            crate::preferences::appearance::PRIORITY_APP_BASE,
        );
        let weak = Rc::downgrade(shell);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.apply_pane_boxes();
                shell.apply_bar_accent();
            }
        });
        // The bar's controls fade with the header while the player idles; its slice of the
        // background, under them, stays.
        let controls = &shell.views.player_controls;
        controls.bar.add_css_class("fullscreen-fades");
        // The bar's accent: Play's fill, the modes that are on and the seek bar's played part.
        for button in [
            controls.play_button.upcast_ref::<gtk::Widget>(),
            controls.play_ring.upcast_ref(),
            controls.dj_button.upcast_ref(),
            controls.shuffle_button.upcast_ref(),
            controls.repeat_button.upcast_ref(),
            controls.mix_button.upcast_ref(),
            controls.progress.upcast_ref(),
        ] {
            #[allow(deprecated)]
            button
                .style_context()
                .add_provider(&parts.accent, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        // Any pointer movement, press or scroll brings back the header and the bar an idle
        // player faded out, and keeps them while the user is using them.
        let press = gtk::GestureClick::builder()
            .button(0)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(shell);
        press.connect_pressed(move |_, _, _, _| {
            if let Some(shell) = weak.upgrade() {
                shell.wake_fullscreen_player();
            }
        });
        window.add_controller(press);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(shell);
        scroll.connect_scroll(move |_, _, _| {
            if let Some(shell) = weak.upgrade() {
                shell.wake_fullscreen_player();
            }
            glib::Propagation::Proceed
        });
        window.add_controller(scroll);
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(shell);
        motion.connect_motion(move |_, x, y| {
            if let Some(shell) = weak.upgrade()
                && shell.views.fullscreen_player.pointer.replace((x, y)) != (x, y)
            {
                shell.wake_fullscreen_player();
            }
        });
        window.add_controller(motion);
    }
    let key_shell = Rc::downgrade(shell);
    let key = gtk::EventControllerKey::new();
    key.connect_key_pressed(move |_, key, _, _| {
        let Some(key_shell) = key_shell.upgrade() else {
            return glib::Propagation::Proceed;
        };
        key_shell.wake_fullscreen_player();
        if key == gtk::gdk::Key::Escape && key_shell.fullscreen_player_visible() {
            key_shell.close_fullscreen_player();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    app.chrome.window.add_controller(key);
}

impl crate::player::PlayerUi {
    pub(crate) fn refresh_fullscreen_columns(self: &Rc<Self>) {
        self.apply_fullscreen_queue_display();
    }

    pub(crate) fn apply_fullscreen_display_settings(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let settings = shell.settings.current.borrow();
        let parts = &self.views.fullscreen_player;
        crate::widgets::display::apply(
            &parts.root,
            &settings
                .library_list(rufin_core::settings::LibraryListKey::FullscreenTracks)
                .display,
        );
        parts
            .lyrics_enabled
            .set(settings.player_display.fullscreen_lyrics_visible);
        parts
            .visualizer_enabled
            .set(settings.player_display.fullscreen_visualizer_visible);
        parts
            .lyrics_under
            .set(settings.player_display.fullscreen_lyrics_under_cover);
        let hide_lyrics_controls = settings.player_display.fullscreen_hide_lyrics_controls;
        drop(settings);
        if let Some(lyrics) = self.selected_lyrics() {
            lyrics
                .fullscreen_pane
                .set_hover_controls_hidden(hide_lyrics_controls);
        }
        parts.apply_mode();
        self.apply_fullscreen_responsive_layout();
        self.apply_pane_boxes();
        self.refresh_fullscreen_background();
        self.sync_fullscreen_surfaces();
    }

    fn refresh_fullscreen_background(&self) {
        let parts = &self.views.fullscreen_player;
        if self.fullscreen_player_visible() && parts.animation_tick.borrow().is_none() {
            self.apply_fullscreen_background();
        }
    }

    /// The views' box: a shade away from the text, darker under the dark style's light text and
    /// lighter under the light style's dark text. Its provider is the display's, so loading it
    /// restyles every widget: only a setting or the style changes it, never a cover.
    fn apply_pane_boxes(&self) {
        let Some(shell) = self.shell() else {
            return;
        };
        let display = &shell.settings.current.borrow().player_display;
        let css = if display.fullscreen_pane_boxes {
            let shade = if adw::StyleManager::default().is_dark() {
                "black"
            } else {
                "white"
            };
            let opacity = display.fullscreen_pane_box_opacity;
            format!(
                ".fullscreen-player-views {{ background: alpha({shade}, {opacity}); border-radius: 12px; }}"
            )
        } else {
            String::new()
        };
        self.views
            .fullscreen_player
            .pane_boxes
            .load_from_string(&css);
    }

    fn apply_fullscreen_background(&self) {
        let Some(shell) = self.shell() else {
            return;
        };
        let parts = &self.views.fullscreen_player;
        let settings = shell.settings.current.borrow();
        let display = &settings.player_display;
        let (dynamic, image, blur) = (
            display.fullscreen_dynamic_background,
            display.fullscreen_background_image,
            display.fullscreen_background_blur,
        );
        drop(settings);
        if dynamic {
            parts.root.add_css_class("artwork-background");
        } else {
            parts.root.remove_css_class("artwork-background");
        }
        // The bar's cover stands in until the player's own has loaded.
        let paintable = parts.cover.drag_paintable_source().paintable().or_else(|| {
            self.views
                .player_controls
                .cover
                .drag_paintable_source()
                .paintable()
        });
        // The header, the player and the bar each show their part of one background.
        for slice in [
            &parts.background,
            &shell.chrome.topbar.backdrop,
            &self.views.player_controls.backdrop,
        ] {
            slice.set_visible(dynamic);
            if dynamic {
                slice.update(paintable.clone(), image, blur);
            }
        }
        // Bars that follow take the cover's colour while it tones the player.
        for area in [
            &self.views.visualizer.fullscreen_area,
            &self.views.visualizer.bar_area,
        ] {
            area.set_base_color(dynamic.then(|| parts.background.color()));
        }
        self.set_fullscreen_bars(dynamic);
        self.apply_bar_accent();
    }

    /// The bar's accent while the player's background is toned from the cover: that colour,
    /// mixed toward the window's text (toward black on the light style) until it stands out
    /// from the background at 3:1, with Play's icon in black or white, whichever reads better.
    /// It follows the background's colour fade, and fades from and back to the theme's accent
    /// as the player fades in and out: closing starts it at once.
    pub(crate) fn apply_bar_accent(&self) {
        let parts = &self.views.fullscreen_player;
        let bar = &self.views.player_controls.root;
        let on =
            parts.visible.get() && !parts.mini() && bar.has_css_class("fullscreen-artwork-bars");
        parts.accent_on.set(on);
        paint_bar_accent(
            &parts.accent,
            &parts.background,
            bar.upcast_ref(),
            parts.accent_mix.get(),
        );
        let target = if on { 1.0 } else { 0.0 };
        let moving = parts.accent_mix.get() != target || (on && parts.background.fading());
        if moving && !parts.accent_tick.replace(true) {
            let (accent, background, ticking, shown, mix) = (
                parts.accent.clone(),
                parts.background.downgrade(),
                Rc::clone(&parts.accent_tick),
                Rc::clone(&parts.accent_on),
                Rc::clone(&parts.accent_mix),
            );
            let last = Cell::new(None::<i64>);
            bar.add_tick_callback(move |bar, clock| {
                let Some(background) = background.upgrade() else {
                    ticking.set(false);
                    return glib::ControlFlow::Break;
                };
                let now = clock.frame_time();
                let elapsed = last.replace(Some(now)).map_or(0, |last| now - last) as f64;
                let (target, millis) = if shown.get() {
                    (1.0, FULLSCREEN_PLAYER_FADE_IN_MS)
                } else {
                    (0.0, FULLSCREEN_PLAYER_FADE_OUT_MS)
                };
                let step = elapsed / (f64::from(millis) * 1_000.0);
                let value = mix.get();
                mix.set(if value < target {
                    (value + step).min(target)
                } else {
                    (value - step).max(target)
                });
                paint_bar_accent(&accent, &background, bar.upcast_ref(), mix.get());
                if mix.get() != target || (shown.get() && background.fading()) {
                    glib::ControlFlow::Continue
                } else {
                    ticking.set(false);
                    glib::ControlFlow::Break
                }
            });
        }
    }

    /// The header and the bar, which the player's background runs behind. Their classes are
    /// set on them alone: a class on the window would restyle everything in it, which takes
    /// long enough to hold a frame.
    fn fullscreen_bars(&self) -> Vec<gtk::Widget> {
        let mut bars = vec![
            self.views
                .player_controls
                .root
                .clone()
                .upcast::<gtk::Widget>(),
        ];
        bars.extend(
            self.shell()
                .map(|shell| shell.chrome.topbar.header.clone().upcast::<gtk::Widget>()),
        );
        bars
    }

    fn set_fullscreen_bars_class(&self, class: &str, on: bool) {
        for bar in self.fullscreen_bars() {
            if on {
                bar.add_css_class(class);
            } else {
                bar.remove_css_class(class);
            }
        }
    }

    fn set_fullscreen_bars(&self, on: bool) {
        self.set_fullscreen_bars_class("fullscreen-artwork-bars", on);
        self.apply_bar_accent();
        if !on {
            if let Some(shell) = self.shell() {
                shell.chrome.topbar.backdrop.set_visible(false);
            }
            self.views.player_controls.backdrop.set_visible(false);
        }
    }

    pub fn open_fullscreen_player(self: &Rc<Self>) {
        if self
            .selected_playback()
            .is_some_and(|player| player.transport.current.is_some())
        {
            self.show_fullscreen_player(true);
        }
    }

    pub(super) fn show_fullscreen_player(self: &Rc<Self>, animated: bool) {
        let parts = &self.views.fullscreen_player;
        // The bar's cover travels to the player; where it stands is read before the bar changes.
        let bar_cover = &self.views.player_controls.cover;
        let from_bar = (animated && self.mini.get() == super::MiniPlayer::Off)
            .then(|| parts.flight.place_of(&bar_cover.area))
            .flatten();
        // A video travels as it plays, not as its cover, and from where it plays: the bar's
        // cover or the sidebar.
        let sidebar = &self.right_panel.picture;
        let (from_bar, playing) = if sidebar.paintable().is_some() {
            let from = from_bar.and_then(|_| parts.flight.place_of(sidebar));
            (from, crate::video::picture())
        } else {
            let playing = crate::video::picture().filter(|_| bar_cover.video_ratio().is_some());
            (from_bar, playing)
        };
        self.views.fullscreen_player.visible.set(true);
        self.animate_fullscreen_player(true, None, animated);
        self.apply_fullscreen_display_settings();
        let player = self.selected_playback().as_deref().cloned();
        let presentation =
            NowPlayingPresentation::new(player.as_ref(), self.controls.restoring.get());
        self.apply_fullscreen_now_playing_text(&presentation);
        self.apply_fullscreen_mode();
        self.apply_fullscreen_now_playing_cover(&presentation);
        self.apply_bottom_player_layout();
        if let (Some(from), Some(cover)) = (from_bar, parts.shown_cover()) {
            let stage_cover = parts.cover.downgrade();
            let video = playing.is_some();
            parts.flight.fly(
                playing.or_else(|| bar_cover.drag_paintable_source().paintable()),
                Some(from),
                &cover,
                None,
                (!video).then(|| {
                    Box::new(move || stage_cover.upgrade()?.loaded_paintable())
                        as Box<dyn Fn() -> Option<gtk::gdk::Paintable>>
                }),
                video,
            );
        }
        if animated {
            let _focused = self.views.fullscreen_player.close_button.grab_focus();
        }
        self.wake_fullscreen_player();
    }

    pub fn close_fullscreen_player(self: &Rc<Self>) {
        // In the mini players the fullscreen player is the window's content.
        if self.mini.get() == super::MiniPlayer::Off {
            self.hide_fullscreen_player(None, true);
        }
    }

    /// Closes the fullscreen player, sliding it down from `from` when a drag already moved it.
    pub(super) fn hide_fullscreen_player(self: &Rc<Self>, from: Option<i32>, animated: bool) {
        if !self.views.fullscreen_player.visible.replace(false) {
            return;
        }
        let parts = &self.views.fullscreen_player;
        // The cover travels back to the bar unless a drag already slid the player away.
        let cover = (animated && from.is_none() && self.mini.get() == super::MiniPlayer::Off)
            .then(|| parts.shown_cover())
            .flatten();
        let from_player = cover
            .as_ref()
            .and_then(|cover| parts.flight.place_of(cover));
        let playing = crate::video::picture().filter(|_| parts.cover.video_ratio().is_some());
        parts.topbar.set_visible(false);
        if let Some(shell) = self.shell() {
            shell.chrome.topbar.apply_player(false, false);
        }
        // The bar's accent fades back to the theme's as the player leaves, not once it is gone.
        self.apply_bar_accent();
        self.animate_fullscreen_player(false, from, animated);
        self.sync_visualizer_state();
        self.sync_visible_lyrics_surfaces();
        self.apply_bottom_player_layout();
        self.wake_fullscreen_player();
        if from_player.is_some() {
            // A video travels back to where it plays next: the sidebar, or the bar's cover.
            let sidebar = playing.is_some()
                && self.right_sidebar_visible()
                && self
                    .shell()
                    .is_some_and(|shell| shell.settings.current.borrow().playback.video_in_sidebar);
            let to: &gtk::Widget = if sidebar {
                self.right_panel.picture.upcast_ref()
            } else {
                self.views.player_controls.cover.area.upcast_ref()
            };
            let video = playing.is_some();
            parts.flight.fly(
                playing.or_else(|| parts.cover.drag_paintable_source().paintable()),
                from_player,
                to,
                cover.as_ref(),
                None,
                video,
            );
        }
    }

    /// Applies what the fullscreen player shows after the mini player starts or ends.
    pub(super) fn refresh_fullscreen_mode(self: &Rc<Self>) {
        if self.fullscreen_player_visible() {
            self.apply_fullscreen_mode();
        }
    }

    /// Applies `change` to the open panes, remembers them, and lays the player out again.
    fn change_fullscreen_panes(self: &Rc<Self>, change: impl FnOnce(&FullscreenPlayerParts)) {
        let parts = &self.views.fullscreen_player;
        change(parts);
        parts.slide_next.set(true);
        self.save_fullscreen_pane();
        self.apply_fullscreen_responsive_layout();
        self.sync_fullscreen_surfaces();
        self.update_right_panel_button();
    }

    /// The bar's Queue toggle opens or closes the player's queue.
    pub(crate) fn toggle_fullscreen_queue(self: &Rc<Self>) {
        self.change_fullscreen_panes(|parts| parts.toggle_pane(Pane::Queue));
    }

    /// Remembers which panes were open.
    fn save_fullscreen_pane(&self) {
        let Some(shell) = self.shell() else {
            return;
        };
        let pane = self.views.fullscreen_player.pane_settings();
        shell
            .settings
            .update_app_settings("fullscreen pane", |settings| {
                if settings.fullscreen_pane == pane {
                    return false;
                }
                settings.fullscreen_pane = pane;
                true
            });
    }

    /// Fades the header and the bar (with a narrow window's toggles row), or brings them back.
    /// A faded control takes no press, nor one still fading in: a tap that cannot see it only
    /// wakes the player (touch has no hover to wake it first).
    fn set_fullscreen_faded(self: &Rc<Self>, faded: bool) {
        let parts = &self.views.fullscreen_player;
        if parts.faded.replace(faded) == faded {
            return;
        }
        let mut controls = vec![
            self.views
                .player_controls
                .bar
                .clone()
                .upcast::<gtk::Widget>(),
            parts.toggles.clone().upcast(),
        ];
        controls.extend(
            self.shell()
                .map(|shell| shell.chrome.topbar.header.clone().upcast::<gtk::Widget>()),
        );
        for control in &controls {
            if faded {
                control.add_css_class("fullscreen-idle");
            } else {
                control.remove_css_class("fullscreen-idle");
            }
        }
        if let Some(source) = parts.targetable.borrow_mut().take() {
            source.remove();
        }
        let shown = parts.visible.get() && self.mini.get() == super::MiniPlayer::Off;
        if faded || !shown {
            for control in &controls {
                control.set_can_target(!faded);
            }
            return;
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(FADE_IN, move || {
            if let Some(player) = weak.upgrade() {
                player
                    .views
                    .fullscreen_player
                    .targetable
                    .borrow_mut()
                    .take();
            }
            for control in &controls {
                control.set_can_target(true);
            }
        });
        parts.targetable.replace(Some(source));
    }

    /// Shows the header again, and lets it fade once the pointer has rested.
    fn wake_fullscreen_player(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let parts = &self.views.fullscreen_player;
        if let Some(idle) = parts.idle.borrow_mut().take() {
            idle.remove();
        }
        self.set_fullscreen_faded(false);
        let (auto_hide, seconds) = {
            let settings = shell.settings.current.borrow();
            let display = &settings.player_display;
            (
                display.fullscreen_auto_hide,
                display.fullscreen_auto_hide_seconds,
            )
        };
        if !auto_hide || !parts.visible.get() || self.mini.get() != super::MiniPlayer::Off {
            return;
        }
        let weak = Rc::downgrade(self);
        let idle = glib::timeout_add_local_once(
            std::time::Duration::from_secs_f64(seconds.max(1.0)),
            move || {
                let Some(player) = weak.upgrade() else {
                    return;
                };
                player.views.fullscreen_player.idle.borrow_mut().take();
                if player.views.fullscreen_player.visible.get() {
                    player.set_fullscreen_faded(true);
                }
            },
        );
        parts.idle.replace(Some(idle));
    }

    fn apply_fullscreen_mode(self: &Rc<Self>) {
        self.views.fullscreen_player.apply_mode();
        self.apply_fullscreen_responsive_layout();
        self.sync_fullscreen_surfaces();
    }

    pub fn toggle_fullscreen_player(self: &Rc<Self>) {
        if self.fullscreen_player_visible() || self.video_fullscreen_open() {
            self.close_fullscreen_player();
            self.close_video_fullscreen();
        } else {
            self.open_fullscreen_player();
        }
    }

    pub fn update_fullscreen_player_with(self: &Rc<Self>, presentation: &NowPlayingPresentation) {
        if !self.fullscreen_player_visible() {
            return;
        }
        self.apply_fullscreen_now_playing_text(presentation);
        self.apply_fullscreen_responsive_layout();
        self.apply_fullscreen_now_playing_cover(presentation);
    }

    pub(super) fn apply_fullscreen_responsive_layout(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let (width, height) = {
            let root = &self.views.fullscreen_player.root;
            if root.width() > 0 && root.height() > 0 {
                (root.width(), root.height())
            } else {
                (shell.chrome.window.width(), shell.chrome.window.height())
            }
        };
        // Before the window has a size there is nothing to fit; its first allocation lays the
        // player out.
        if width <= 0 || height <= 0 {
            return;
        }
        self.apply_fullscreen_responsive_layout_for_size(width, height);
    }

    pub fn apply_fullscreen_responsive_layout_for_size(self: &Rc<Self>, width: i32, height: i32) {
        let parts = &self.views.fullscreen_player;
        parts.laid_out.set((width, height));
        let before = (parts.shape.get(), parts.pane_settings());
        if parts.slide_next.get() && parts.visible.get() {
            parts.capture_panes();
        }
        // The form, as the window's bar takes its layout at this width.
        let mini = parts.mini.get();
        let shape = match mini {
            super::MiniPlayer::Tall => Shape::MiniTall,
            super::MiniPlayer::Short => Shape::MiniShort,
            super::MiniPlayer::Off => {
                match super::bottom::bottom_player_layout(width, true, mini) {
                    super::bottom::BottomPlayerLayout::Desktop => Shape::Bar,
                    _ => Shape::Narrow,
                }
            }
        };
        parts.shape.set(shape);
        // A window narrowed with both panes open keeps one, and remembers that.
        if parts.keep_one_pane() {
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(player) = weak.upgrade() {
                    player.save_fullscreen_pane();
                }
            });
        }
        let shown = !parts.mini() && parts.visible.get();
        parts.topbar.set_visible(shown);
        if let Some(shell) = self.shell() {
            shell.chrome.topbar.apply_player(shown, false);
        }
        let shown_before = parts.column_owner.is_visible();
        let start = parts.arrange(width, height);
        let slide = parts.slide_next.replace(false)
            && parts.visible.get()
            && before.0 == shape
            && shown_before
            && parts.column_owner.is_visible();
        parts.slide_column(start, slide);
        if before != (parts.shape.get(), parts.pane_settings()) {
            self.sync_fullscreen_surfaces();
            self.apply_bottom_player_layout();
        }
    }

    fn sync_fullscreen_surfaces(self: &Rc<Self>) {
        self.sync_visible_lyrics_surfaces();
        self.refocus_fullscreen_lyrics_position();
        self.sync_visualizer_state();
    }

    fn apply_fullscreen_now_playing_cover(self: &Rc<Self>, presentation: &NowPlayingPresentation) {
        let Some(shell) = self.shell() else {
            return;
        };
        let cover_size = self.fullscreen_player_cover_size();
        self.views
            .fullscreen_player
            .cover
            .set_square_size(cover_size);
        if presentation.current {
            shell.artwork.bind_playback_artwork_tile(
                &self.views.fullscreen_player.cover,
                presentation.artwork.clone(),
                cover_size,
            );
            shell.artwork.bind_playback_artwork_tile(
                &self.views.fullscreen_player.strip_cover,
                presentation.artwork.clone(),
                FULLSCREEN_PLAYER_STRIP_COVER_SIZE,
            );
        } else {
            self.clear_fullscreen_player_cover();
        }
    }

    fn apply_fullscreen_now_playing_text(&self, presentation: &NowPlayingPresentation) {
        let fullscreen = &self.views.fullscreen_player;
        let details = &fullscreen.details;
        if fullscreen.title.text() != presentation.title
            && details.is_mapped()
            && details.settings().is_gtk_enable_animations()
        {
            arrive(details, "arriving");
        }
        fullscreen.title.set_text(&presentation.title);
        fullscreen.artist.set_text(&presentation.artist);
        fullscreen.album.set_text(&presentation.album);
        fullscreen.strip_title.set_text(&presentation.title);
        // The strip names the artist and the album in one line.
        let subtitle = [presentation.artist.as_str(), presentation.album.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        fullscreen.strip_subtitle.set_text(&subtitle);
        let controls = &self.views.player_controls;
        for (source, target) in [
            (&controls.artist_links, &fullscreen.artist_links),
            (&controls.album_links, &fullscreen.album_links),
        ] {
            if let (Some(source), Some(target)) =
                (source.borrow().as_ref(), target.borrow().as_ref())
            {
                target.bind(source.links());
            }
        }
        fullscreen.title.set_sensitive(presentation.current);
        fullscreen
            .artist
            .set_sensitive(presentation.current && !presentation.artist.is_empty());
        fullscreen
            .album
            .set_sensitive(presentation.current && !presentation.album.is_empty());
        update_fullscreen_meta_row(&fullscreen.meta, &presentation.meta);
        fullscreen.sync_credit_rows_visible();
        fullscreen.sync_meta_visible();
    }

    fn fullscreen_player_cover_size(&self) -> i32 {
        self.views
            .fullscreen_player
            .cover
            .widget()
            .width_request()
            .max(1)
    }

    pub fn clear_fullscreen_player_cover(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        shell
            .artwork
            .clear_artwork_tile(&self.views.fullscreen_player.cover);
        shell
            .artwork
            .clear_artwork_tile(&self.views.fullscreen_player.strip_cover);
    }

    fn refocus_fullscreen_lyrics_position(&self) {
        if !self.fullscreen_lyrics_surface_visible() {
            return;
        }
        let lyrics = self.visible_lyrics();
        if let Some(selected_lyrics) = self.selected_lyrics() {
            selected_lyrics.fullscreen_pane.refocus_highlight(
                lyrics.as_deref(),
                self.lyrics_position_millis(self.current_position_millis()),
            );
        }
    }

    /// Opens or closes the player. A drag slides it from where the finger left it; otherwise
    /// it fades in place while its cover travels to or from the bar.
    fn animate_fullscreen_player(
        self: &Rc<Self>,
        opening: bool,
        from: Option<i32>,
        animated: bool,
    ) {
        if let Some(tick) = self
            .views
            .fullscreen_player
            .animation_tick
            .borrow_mut()
            .take()
        {
            tick.remove();
        }

        let root = self.views.fullscreen_player.root.clone();
        let slide = from.is_some();
        let height = self.fullscreen_player_hidden_offset();
        let (from_offset, to_offset) = match from {
            Some(from) if opening => (f64::from(from), 0.0),
            Some(from) => (f64::from(from), f64::from(height)),
            None => (0.0, 0.0),
        };
        let duration_us = i64::from(match (slide, opening) {
            (true, true) => FULLSCREEN_PLAYER_OPEN_TRANSITION_MS,
            (true, false) => FULLSCREEN_PLAYER_CLOSE_TRANSITION_MS,
            (false, true) => FULLSCREEN_PLAYER_FADE_IN_MS,
            (false, false) => FULLSCREEN_PLAYER_FADE_OUT_MS,
        }) * 1_000;
        let started_at = Rc::new(Cell::new(None));

        root.set_visible(true);
        root.set_opacity(if slide || !opening { 1.0 } else { 0.0 });
        root.set_can_target(opening);
        self.views
            .fullscreen_player
            .set_slide_offset(from_offset.round() as i32);
        if !slide && opening {
            // The background fades in with the player, behind the header too.
            self.apply_fullscreen_background();
            self.set_fullscreen_backdrop_opacity(0.0);
        }

        let tick_shell = Rc::clone(self);
        let tick_started_at = Rc::clone(&started_at);
        let tick = root.add_tick_callback(move |root, clock| {
            if tick_shell.shell().is_none() {
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let start = tick_started_at.get().unwrap_or_else(|| {
                tick_started_at.set(Some(now));
                now
            });
            let elapsed = now.saturating_sub(start);
            let progress = if animated && root.settings().is_gtk_enable_animations() {
                (elapsed as f64 / duration_us as f64).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let eased = 1.0 - (1.0 - progress).powi(3);
            if slide {
                let offset = from_offset + (to_offset - from_offset) * eased;
                tick_shell
                    .views
                    .fullscreen_player
                    .set_slide_offset(offset.round() as i32);
            } else {
                let shown = if opening { eased } else { 1.0 - eased };
                root.set_opacity(shown);
                tick_shell.set_fullscreen_backdrop_opacity(shown);
            }

            if progress >= 1.0 {
                root.set_can_target(opening);
                tick_shell.views.fullscreen_player.set_slide_offset(0);
                if opening {
                    root.set_opacity(1.0);
                } else {
                    root.set_opacity(0.0);
                    tick_shell.set_fullscreen_bars(false);
                }
                tick_shell.set_fullscreen_backdrop_opacity(1.0);
                root.set_visible(opening);
                tick_shell
                    .views
                    .fullscreen_player
                    .animation_tick
                    .borrow_mut()
                    .take();
                tick_shell.refresh_fullscreen_background();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *self.views.fullscreen_player.animation_tick.borrow_mut() = Some(tick);
    }

    /// How much of the background shows behind the header and the bar.
    fn set_fullscreen_backdrop_opacity(&self, opacity: f64) {
        if let Some(shell) = self.shell() {
            shell.chrome.topbar.backdrop.set_opacity(opacity);
        }
        self.views.player_controls.backdrop.set_opacity(opacity);
    }

    fn fullscreen_player_hidden_offset(&self) -> i32 {
        self.views
            .fullscreen_player
            .root
            .height()
            .max(
                self.content_stack
                    .upgrade()
                    .map_or(0, |stack| stack.height()),
            )
            .max(
                self.shell()
                    .map_or(0, |shell| shell.chrome.window.height())
                    .max(1),
            )
    }
}

/// Puts `widget` where `class` says it starts, then lets its own transition bring it home.
pub(crate) fn arrive(widget: &impl IsA<gtk::Widget>, class: &'static str) {
    let widget = widget.as_ref();
    widget.add_css_class(class);
    let frames = Cell::new(0);
    widget.add_tick_callback(move |widget, _| {
        frames.set(frames.get() + 1);
        // The start has to be drawn once before the transition can run from it.
        if frames.get() < 2 {
            return glib::ControlFlow::Continue;
        }
        widget.remove_css_class(class);
        glib::ControlFlow::Break
    });
}

/// Loads the bar's accent from the background's colour as it shows now, `mix` of the way from
/// the theme's (eased), or the theme's alone at 0.
fn paint_bar_accent(
    provider: &gtk::CssProvider,
    background: &crate::player::fullscreen_background::FullscreenBackground,
    bar: &gtk::Widget,
    mix: f64,
) {
    if mix <= 0.0 {
        provider.load_from_string("");
        return;
    }
    let share = (mix * mix * (3.0 - 2.0 * mix) * 100.0).round();
    let dark = adw::StyleManager::default().is_dark();
    let text = bar.color();
    let toward = if dark {
        [text.red(), text.green(), text.blue()]
    } else {
        [0.0; 3]
    };
    let (accent, icon) = bar_accent(background.shown_color(), dark, toward);
    let rgb = |c: [f32; 3]| {
        let [r, g, b] = c.map(|c| (c * 255.0).round() as u8);
        format!("rgb({r}, {g}, {b})")
    };
    // The theme's accent stays readable under names of its own (style.css), so mixing toward
    // it does not refer to the colour being set.
    let accent = format!(
        "color-mix(in srgb, {} {share}%, var(--theme-accent-bg-color))",
        rgb(accent)
    );
    let icon = format!(
        "color-mix(in srgb, {} {share}%, var(--theme-accent-fg-color))",
        rgb(icon)
    );
    provider.load_from_string(&format!(
        "* {{ --accent-bg-color: {accent}; --accent-color: {accent}; --accent-fg-color: {icon}; }}"
    ));
}

/// The bar's accent from the background's `color`, and Play's icon colour on it: the colour
/// mixed toward `toward` until it has 3:1 against the background toned from it.
fn bar_accent(color: [f32; 3], dark: bool, toward: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let background = color.map(|c| crate::player::fullscreen_background::tone(c, dark));
    let mix = |t: f32| std::array::from_fn(|i| color[i] + (toward[i] - color[i]) * t);
    let accent = (0..=20)
        .map(|step| mix(step as f32 / 20.0))
        .find(|accent| contrast(*accent, background) >= 3.0)
        .unwrap_or(toward);
    let (black, white) = ([0.0; 3], [1.0; 3]);
    let icon = if contrast(black, accent) > contrast(white, accent) {
        black
    } else {
        white
    };
    (accent, icon)
}

/// WCAG's contrast between two sRGB colours.
fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let luminance = |c: [f32; 3]| {
        let [r, g, b] = c.map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Each fact is a bubble of its own.
fn update_fullscreen_meta_row(row: &gtk::Box, parts: &[String]) {
    while let Some(child) = row.first_child() {
        row.remove(&child);
    }

    for part in parts {
        let label = gtk::Label::new(Some(part));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("fullscreen-player-meta-bubble");
        row.append(&label);
    }
}

#[cfg(test)]
mod playback_refresh_tests {
    use super::*;
    use playback::{
        ControlsView, CurrentMedia, CurrentMediaId, PlaybackOutput, QueueProvenance,
        QueueRepeatMode, QueueRow, QueueSummaryView, RunId, TrackReference, TransportStatus,
        TransportView,
    };
    use std::sync::Arc;

    #[test]
    fn fullscreen_refresh_ignores_position_ticks_but_replaces_current_media() {
        let source = library::SourceKey::from_raw(1);
        let previous = playback_view(source, Some(current_media("Current", source)), 1_000);

        let mut position_tick = previous.clone();
        position_tick.transport.position_millis = 1_500;
        assert_eq!(
            fullscreen_playback_refresh(Some(&previous), &position_tick),
            FullscreenPlaybackRefresh::None
        );

        let mut state_change = previous.clone();
        state_change.transport.state = TransportStatus::Paused;
        state_change.transport.desired_playing = false;
        assert_eq!(
            fullscreen_playback_refresh(Some(&previous), &state_change),
            FullscreenPlaybackRefresh::Visualizer
        );

        let mut current_change = previous.clone();
        current_change.transport.current = Some(current_media("Next", source));
        assert_eq!(
            fullscreen_playback_refresh(Some(&previous), &current_change),
            FullscreenPlaybackRefresh::Static
        );
        let presentation = NowPlayingPresentation::new(Some(&current_change), false);
        assert!(presentation.current);
        assert_eq!(presentation.title, "Next");
        assert_eq!(presentation.artist, "Artist");
        assert_eq!(presentation.album, "Album");
        assert_eq!(
            presentation.meta,
            ["2026", "FLAC · 24 bit · 96 kHz", "Local"]
        );
        let mut streaming = current_change.clone();
        let current = streaming.transport.current.as_mut().unwrap();
        current.stream = Some(playback::CurrentStream {
            delivery: playback::StreamDelivery::Streaming,
            format: Some("audio/mpeg".into()),
            bitrate_kbps: Some(128),
            transcoded: true,
            bitstream: false,
            verdict: None,
            held_format: None,
            fixed_volume: false,
            picture: None,
            paired_video: false,
            tracks: playback::MediaTracks::default(),
        });
        assert_eq!(
            NowPlayingPresentation::new(Some(&streaming), false).meta,
            ["2026", "MP3 · 128 kbps", "Streaming"]
        );
        assert_eq!(
            rufin_core::settings::presentation::now_playing_labels(
                streaming.transport.current.as_ref(),
                Some("Living room")
            ),
            ["2026", "MP3 · 128 kbps", "Living room · Streaming"]
        );
        assert_eq!(
            fullscreen_playback_refresh(Some(&current_change), &streaming),
            FullscreenPlaybackRefresh::Static
        );
        let current = streaming.transport.current.as_mut().unwrap();
        current.stream = Some(playback::CurrentStream {
            delivery: playback::StreamDelivery::Local,
            format: Some("audio/ogg; codecs=opus".into()),
            bitrate_kbps: None,
            transcoded: false,
            bitstream: false,
            verdict: None,
            held_format: None,
            fixed_volume: false,
            picture: None,
            paired_video: false,
            tracks: playback::MediaTracks::default(),
        });
        assert_eq!(
            NowPlayingPresentation::new(Some(&streaming), false).meta,
            ["2026", "OPUS", "Local"]
        );
        let current = streaming.transport.current.as_mut().unwrap();
        Arc::make_mut(&mut current.row).track.metadata.source_format = Some("ogg".into());
        assert_eq!(
            NowPlayingPresentation::new(Some(&streaming), false).meta,
            ["2026", "OPUS", "Local"]
        );
        let current = streaming.transport.current.as_mut().unwrap();
        let metadata = &mut Arc::make_mut(&mut current.row).track.metadata;
        metadata.source_format = Some("opus".into());
        metadata.audio_properties.bit_depth = None;
        metadata.audio_properties.sample_rate_hz = Some(48_000);
        current.stream.as_mut().unwrap().format = Some("audio/ogg".into());
        assert_eq!(
            NowPlayingPresentation::new(Some(&streaming), false).meta,
            ["2026", "OPUS · 48 kHz", "Local"]
        );
    }

    fn current_media(title: &str, _source: library::SourceKey) -> CurrentMedia {
        let media_uri =
            library::source_entity_uri(&library::SourceId::new("source"), "track", title);
        CurrentMedia {
            live: None,
            stream: Some(playback::CurrentStream {
                delivery: playback::StreamDelivery::Local,
                format: Some("audio/flac".into()),
                bitrate_kbps: None,
                transcoded: false,
                bitstream: false,
                verdict: None,
                held_format: None,
                fixed_volume: false,
                picture: None,
                paired_video: false,
                tracks: playback::MediaTracks::default(),
            }),
            id: CurrentMediaId {
                run: Some(RunId::new(1)),
                media_uri: media_uri.into(),
            },
            row: Arc::new(QueueRow {
                occurrence_id: None,
                position: 0,
                provenance: QueueProvenance::Manual,
                track: {
                    let reference = TrackReference {
                        media_uri: library::source_entity_uri(
                            &library::SourceId::new("source"),
                            "track",
                            title,
                        ),
                        artwork_binding: None,
                        metadata: library::TrackMetadata {
                            audio_properties: library::AudioProperties {
                                bit_depth: Some(24),
                                sample_rate_hz: Some(96_000),
                                ..Default::default()
                            },
                            title: title.to_string(),
                            artist: "Artist".to_string(),
                            album: "Album".to_string(),
                            album_display_artist: None,
                            duration_millis: 180_000,
                            disc_number: 0,
                            track_number: 0,
                            year: Some(2026),
                            release_date: None,
                            source_format: Some("audio/flac".to_string()),
                            musicbrainz_recording_id: None,
                            musicbrainz_release_track_id: None,
                            musicbrainz_album_id: None,
                            musicbrainz_release_group_id: None,
                            primary_artist_musicbrainz_id: None,
                            ..Default::default()
                        },
                    };
                    library::TrackView {
                        track_key: library::TrackKey::from_raw(1),
                        source_key: None,
                        source_id: None,
                        object_id: None,
                        media_uri: reference.media_uri,
                        metadata: reference.metadata,
                        artwork_binding: reference.artwork_binding,
                        state: Default::default(),
                        access: Default::default(),
                        links: Default::default(),
                    }
                },
            }),
        }
    }

    fn playback_view(
        _source: library::SourceKey,
        current: Option<CurrentMedia>,
        position_millis: u64,
    ) -> PlaybackView {
        PlaybackView {
            queue_loading: false,
            queue_window: Vec::new(),
            queue: QueueSummaryView {
                revision: 1,
                total: usize::from(current.is_some()),
                current_index: current.as_ref().map(|_| 0),
                next_index: None,
                can_next: false,
            },
            transport: TransportView {
                current,
                state: TransportStatus::Playing,
                desired_playing: true,
                position_millis,
                position_observed_at_millis: 0,
                playback_rate: 1.0,
                duration_millis: 180_000,
                can_seek: true,
                buffering_percent: None,
                error: None,
            },
            controls: ControlsView {
                repeat_mode: QueueRepeatMode::Off,
                shuffle_enabled: false,
                auto_dj_enabled: false,
                volume: 1.0,
                muted: false,
                audio_output: None,
                playback_output: PlaybackOutput::Local,
                sleep_timer: None,
                output_setup: None,
            },
        }
    }
}
