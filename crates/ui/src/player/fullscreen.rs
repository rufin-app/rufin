use super::equalizer::EqualizerSurface;
use crate::widgets::artwork::ArtworkTile;
use crate::widgets::swipe::{SWIPE_ACTION_DISTANCE, SwipeAxis, install_touch_swipe};
use adw::prelude::*;
use localization::tr;
use playback::PlaybackView;
use rufin_core::settings::app::{FullscreenPaneSettings, FullscreenView};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};
pub const FULLSCREEN_PLAYER_OPEN_TRANSITION_MS: u32 = 420;
pub const FULLSCREEN_PLAYER_CLOSE_TRANSITION_MS: u32 = 320;
/// How long the player fades in and out while its cover travels to and from the bar.
const FULLSCREEN_PLAYER_FADE_IN_MS: u32 = 240;
/// As long as the cover's travel back to the bar: what ends the player (hiding it, giving the
/// bars their own look back) then happens as the cover lands, not while it moves.
const FULLSCREEN_PLAYER_FADE_OUT_MS: u32 = 380;
/// How long a view takes to leave before the next one arrives.
const FULLSCREEN_PLAYER_VIEW_LEAVE_MS: u64 = 140;
/// How long the pointer rests before the header and the bar fade out.
pub const FULLSCREEN_PLAYER_DEFAULT_COVER_SIZE: i32 = 96;
/// How far the fullscreen player is dragged down before letting go closes it.
const FULLSCREEN_PLAYER_DRAG_CLOSE_DISTANCE: f64 = 120.0;
/// Below this height the lyrics and visualizer give way, and the cover sits beside the details.
const FULLSCREEN_PLAYER_EXPERIENCE_MIN_HEIGHT: i32 = 320;
/// Beside the cover, the album and then the facts row show once the pane has room for them.
const FULLSCREEN_PLAYER_ALBUM_MIN_HEIGHT: i32 = 112;
const FULLSCREEN_PLAYER_META_MIN_HEIGHT: i32 = 140;

/// Under this width the cover and a view take turns instead of sitting side by side.
const FULLSCREEN_PLAYER_COLLAPSED_WIDTH: i32 = 800;
/// How wide a view grows beside the cover, and alone.
const FULLSCREEN_PLAYER_VIEW_WIDTH: i32 = 680;
const FULLSCREEN_PLAYER_LONE_VIEW_WIDTH: i32 = 760;
/// The height the lyrics and visualizer keep under the cover.
const FULLSCREEN_PLAYER_UNDER_COVER_HEIGHT: i32 = 132;
/// The cover in the strip that names the track above a lone view.
const FULLSCREEN_PLAYER_STRIP_COVER_SIZE: i32 = 44;
const FULLSCREEN_PLAYER_WIDE_STRIP_COVER_SIZE: i32 = 64;

/// What the cover and the view show of each other.
#[derive(Clone, Copy, Eq, PartialEq)]
enum PaneLayout {
    Both,
    Cover,
    View,
}

impl PaneLayout {
    fn icon_name(self) -> &'static str {
        match self {
            Self::Both => "rufin-view-dual-symbolic",
            Self::Cover => "rufin-pane-left-focus-symbolic",
            Self::View => "rufin-pane-right-focus-symbolic",
        }
    }
}

pub struct FullscreenPlayerParts {
    pub root: gtk::Overlay,
    pub visible: Cell<bool>,
    pub animation_tick: RefCell<Option<gtk::TickCallbackId>>,
    pub slide_offset: Rc<Cell<i32>>,
    /// Closes the player from the bar's start, where its cover opened it.
    pub close_button: gtk::Button,
    search_button: gtk::Button,
    /// Search, Switch pane and Customize display; the header holds them while the player is
    /// open.
    pub topbar: gtk::Box,
    /// Holds the controller and output buttons while the window is too narrow for them.
    pub playback_targets_host: gtk::Box,
    /// The tall mini player shows only the cover, with what is playing in the window's title; the
    /// short one shows the cover beside the details.
    pub mini: Cell<super::MiniPlayer>,
    /// Too short for the lyrics and visualizer under the cover: the cover sits beside the details.
    single: Cell<bool>,
    left_pane: gtk::Box,
    right_pane: adw::Clamp,
    /// Names the track above a view that has the pane to itself in a narrow window.
    strip: gtk::Box,
    strip_cover: ArtworkTile,
    strip_title: gtk::Label,
    strip_subtitle: gtk::Label,
    /// Holds the lyrics and visualizer when they are set to sit under the cover.
    under_cover: adw::Bin,
    /// Holds the view toggles when the bar has no seat for them.
    pub tabs_host: gtk::Box,
    /// Lyrics, Queue, Related and Equalizer; the bar or the tabs row holds them.
    pub view_switcher: gtk::Box,
    tabs: [gtk::ToggleButton; 4],
    /// Shows a video's picture or its cover; only a track with a video has it.
    pub(super) video_tab: gtk::ToggleButton,
    /// The view beside the cover, and the one Switch pane brings back.
    view: Cell<Option<FullscreenView>>,
    last_view: Cell<FullscreenView>,
    /// The view has the pane to itself in a window wide enough for both.
    view_only: Cell<bool>,
    /// The lyrics and visualizer sit under the cover instead of beside it, and are shown there.
    lyrics_under: Cell<bool>,
    lyrics_under_shown: Cell<bool>,
    hero: gtk::Box,
    hero_content: gtk::Box,
    details: gtk::Box,
    details_scroll: gtk::ScrolledWindow,
    pub lyrics_enabled: Rc<Cell<bool>>,
    pub visualizer_enabled: Rc<Cell<bool>>,
    focus_button: gtk::ToggleButton,
    focus_labels: [gtk::Label; 2],
    background: crate::player::fullscreen_background::FullscreenBackground,
    /// Carries the cover between the bar, the stage and the strip.
    pub flight: super::cover_flight::CoverFlight,
    /// Where the stage starts from when it steps aside for a view or back to the middle.
    stage_shift: gtk::CssProvider,
    /// The views' box, as the settings shape it.
    pane_boxes: gtk::CssProvider,
    /// A view is leaving for the next one.
    drifting: Cell<bool>,
    idle: RefCell<Option<glib::SourceId>>,
    pointer: Cell<(f64, f64)>,
    experience: gtk::Overlay,
    cover_host: gtk::Box,
    collapsed: Cell<bool>,
    pub pane_button: gtk::Button,
    customize_button: gtk::Button,
    visualizer_panel: gtk::Box,
    pub cover: ArtworkTile,
    pub title: gtk::Label,
    pub artist: gtk::Label,
    pub album: gtk::Label,
    album_row: gtk::Widget,
    /// Whether the pane has room for the facts row.
    meta_fits: Cell<bool>,
    pub artist_links: RefCell<Option<crate::widgets::detail_links::DetailLinkBinding>>,
    pub album_links: RefCell<Option<crate::widgets::detail_links::DetailLinkBinding>>,
    pub meta: gtk::Box,
    pub stack: adw::ViewStack,
    pub lyrics_host: gtk::Box,
    pub queue_panel: gtk::Box,
    pub(crate) queue_header: crate::widgets::table_header::ColumnViewHeader,
    pub queue_loading: adw::Spinner,
    pub equalizer: OnceCell<EqualizerSurface>,
    equalizer_panel: gtk::ScrolledWindow,
    related_list: gtk::Box,
    related_status: gtk::Label,
    related_retry: gtk::Button,
    related_empty: gtk::Label,
    related_error: gtk::Label,
    related_loading: adw::Spinner,
    related_seed: RefCell<Option<String>>,
    related_display_changed: RefCell<Option<Rc<dyn Fn()>>>,
    pub(super) queue_width_fit: RefCell<Option<crate::widgets::table_sizing::ColumnViewWidthFit>>,
    related_task: RefCell<Option<(library::ReadCancellation, tokio::task::AbortHandle)>>,
}

impl Drop for FullscreenPlayerParts {
    fn drop(&mut self) {
        if let Some((cancellation, task)) = self.related_task.get_mut().take() {
            cancellation.cancel();
            task.abort();
        }
    }
}

impl FullscreenPlayerParts {
    pub fn set_slide_offset(&self, offset: i32) {
        if self.slide_offset.replace(offset) != offset
            && let Some(parent) = self.root.parent()
        {
            parent.queue_allocate();
        }
    }

    /// Whether the settings leave lyrics or a visualizer to show here.
    pub fn has_experience(&self) -> bool {
        self.mini.get() == super::MiniPlayer::Off
            && (self.lyrics_enabled.get() || self.visualizer_enabled.get())
            && !(self.lyrics_under.get() && self.single.get())
    }

    /// Whether the Lyrics toggle is on.
    fn experience_shown(&self) -> bool {
        self.has_experience()
            && if self.lyrics_under.get() {
                self.lyrics_under_shown.get()
            } else {
                self.view.get() == Some(FullscreenView::Lyrics)
            }
    }

    /// The view the pane shows; the mini players show the cover alone.
    fn shown_view(&self) -> Option<FullscreenView> {
        if self.mini.get() == super::MiniPlayer::Off {
            self.view.get()
        } else {
            None
        }
    }

    fn pane_layout(&self) -> PaneLayout {
        match self.shown_view() {
            None => PaneLayout::Cover,
            Some(_) if self.view_only.get() || self.collapsed.get() => PaneLayout::View,
            Some(_) => PaneLayout::Both,
        }
    }

    /// Shows `view` beside the cover, or the cover alone.
    fn set_view(&self, view: Option<FullscreenView>) {
        if let Some(view) = view {
            self.last_view.set(view);
            self.stack.set_visible_child_name(view.key());
        } else {
            self.view_only.set(false);
        }
        self.view.set(view);
        if view != Some(FullscreenView::Lyrics) && !self.lyrics_under.get() {
            self.focus_button.set_active(false);
        }
        self.sync_tabs();
    }

    /// A toggle shows its view, or hides the one it already shows.
    fn toggle_view(&self, view: FullscreenView) {
        if view == FullscreenView::Lyrics && self.lyrics_under.get() {
            let shown = !self.lyrics_under_shown.get();
            self.lyrics_under_shown.set(shown);
            if !shown {
                self.focus_button.set_active(false);
            }
            self.sync_tabs();
        } else if self.view.get() == Some(view) {
            self.set_view(None);
        } else {
            self.set_view(Some(view));
        }
    }

    /// Switch pane: both, the cover alone, the view alone. A narrow window has no room for both.
    fn switch_pane(&self) {
        match self.pane_layout() {
            PaneLayout::Both => self.set_view(None),
            PaneLayout::Cover => {
                self.set_view(Some(self.last_view.get()));
                self.view_only.set(true);
            }
            PaneLayout::View if self.collapsed.get() => self.set_view(None),
            PaneLayout::View => self.view_only.set(false),
        }
    }

    fn sync_tabs(&self) {
        let lyrics_toggle = self.has_experience();
        for (tab, view) in self.tabs.iter().zip(FullscreenView::ALL) {
            let active = if view == FullscreenView::Lyrics {
                self.experience_shown()
            } else {
                self.view.get() == Some(view)
            };
            if tab.is_active() != active {
                tab.set_active(active);
            }
            if view == FullscreenView::Lyrics {
                tab.set_visible(lyrics_toggle);
            }
        }
    }

    /// Where the lyrics and visualizer sit: under the cover, or as the first of the views.
    pub(crate) fn set_lyrics_under(&self, under: bool) {
        let placed_under = self.under_cover.child().is_some();
        let placed_beside = self.stack.child_by_name("lyrics").is_some();
        if under && !placed_under {
            if placed_beside {
                self.stack.remove(&self.experience);
            }
            self.under_cover.set_child(Some(&self.experience));
        } else if !under && !placed_beside {
            self.under_cover.set_child(None::<&gtk::Widget>);
            self.stack.add_named(&self.experience, Some("lyrics"));
        }
        if self.lyrics_under.replace(under) == under {
            return;
        }
        // The toggle keeps its state across the move.
        if under {
            let shown = self.view.get() == Some(FullscreenView::Lyrics);
            self.lyrics_under_shown.set(shown);
            if shown {
                self.set_view(None);
            }
        } else if self.lyrics_under_shown.replace(false) {
            self.set_view(Some(FullscreenView::Lyrics));
        }
    }

    /// Moves the view toggles to the bar's seat or to the tabs row.
    pub(crate) fn host_view_switcher(&self, host: &gtk::Box, spread: bool) {
        // Close comes first, where the bar's cover opened the player.
        for (widget, first) in [
            (self.close_button.upcast_ref::<gtk::Widget>(), true),
            (self.view_switcher.upcast_ref::<gtk::Widget>(), false),
        ] {
            if widget.parent().as_ref() != Some(host.upcast_ref()) {
                if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
                    parent.remove(widget);
                }
                if first {
                    host.prepend(widget);
                } else {
                    host.append(widget);
                }
            }
        }

        self.view_switcher.set_homogeneous(spread);
        self.view_switcher.set_hexpand(spread);
        for tab in self.tabs.iter().chain([&self.video_tab]) {
            tab.set_hexpand(spread);
        }
    }

    /// The facts row shows when there are facts and the pane has room for them.
    fn sync_meta_visible(&self) {
        self.meta
            .set_visible(self.meta_fits.get() && self.meta.first_child().is_some());
    }

    pub fn attach_lyrics_pane(&self, pane: &crate::player::lyrics::LyricsPane) {
        self.lyrics_host.append(pane.widget());
        pane.settings_controls.prepend(&self.focus_button);
    }

    /// The cover on screen: the stage's, or the strip's above a lone view.
    fn shown_cover(&self) -> Option<gtk::Widget> {
        if self.left_pane.is_visible() && self.hero.is_visible() {
            Some(self.cover.area.clone().upcast())
        } else if self.strip.is_visible() {
            Some(self.strip_cover.area.clone().upcast())
        } else {
            None
        }
    }

    /// Whether the lyrics and visualizer are on screen.
    pub fn experience_visible(&self) -> bool {
        self.experience_shown()
            && (self.focus_button.is_active()
                || !self.lyrics_under.get()
                || self.pane_layout() != PaneLayout::View)
    }

    fn apply_mode(&self) {
        let has_experience = self.has_experience();
        self.experience.set_visible(has_experience);
        self.lyrics_host.set_visible(has_experience);
        self.visualizer_panel
            .set_visible(self.visualizer_enabled.get());
        if !has_experience && self.view.get() == Some(FullscreenView::Lyrics) {
            self.set_view(None);
        }
        self.sync_tabs();
        self.update_hero_layout();
    }

    /// The cover sits over the details; a pane too short for that puts it beside them.
    pub fn update_hero_layout(&self) {
        // The cover sits beside the details where there is one pane, and alone in its middle.
        let beside = self.single.get() && self.details_scroll.is_visible();
        let (orientation, cover, text, x) = if beside {
            (
                gtk::Orientation::Horizontal,
                gtk::Align::Start,
                gtk::Align::Start,
                0.0,
            )
        } else {
            (
                gtk::Orientation::Vertical,
                gtk::Align::Center,
                gtk::Align::Center,
                0.5,
            )
        };
        self.hero_content.set_orientation(orientation);
        self.hero_content.set_halign(gtk::Align::Fill);
        self.hero_content.set_valign(if beside {
            gtk::Align::Fill
        } else {
            gtk::Align::Center
        });
        self.cover_host.set_halign(cover);
        self.cover_host.set_valign(gtk::Align::Center);
        self.details.set_halign(gtk::Align::Fill);
        self.details.set_valign(gtk::Align::Center);
        self.details_scroll.set_vexpand(beside);
        self.details_scroll.set_valign(if beside {
            gtk::Align::Fill
        } else {
            gtk::Align::Center
        });
        for label in [&self.title, &self.artist, &self.album] {
            label.set_halign(text);
            label.set_xalign(x);
            label.set_justify(if beside {
                gtk::Justification::Left
            } else {
                gtk::Justification::Center
            });
        }
        self.meta.set_halign(text);
    }
}

pub fn build_fullscreen_player(
    visualizer_area: &crate::player::visualizer::Visualizer,
    settings: &rufin_core::settings::Settings,
) -> FullscreenPlayerParts {
    let lyrics_under = settings.player_display.fullscreen_lyrics_under_cover;
    let pane = &settings.fullscreen_pane;
    // Under the cover, lyrics are not one of the views.
    let view = pane
        .view
        .filter(|view| !(lyrics_under && *view == FullscreenView::Lyrics));
    let resource = "player/fullscreen.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        root: gtk::Overlay,
        close_button: gtk::Button,
        search_button: gtk::Button,
        topbar: gtk::Box,
        playback_targets_host: gtk::Box,
        left_pane: gtk::Box,
        right_pane: adw::Clamp,
        strip: gtk::Box,
        strip_cover_host: gtk::Box,
        strip_title: gtk::Label,
        strip_subtitle: gtk::Label,
        under_cover: adw::Bin,
        tabs_host: gtk::Box,
        view_switcher: gtk::Box,
        focus_button: gtk::ToggleButton,
        focus_expand_label: gtk::Label,
        focus_restore_label: gtk::Label,
        body: gtk::Box,
        cover_host: gtk::Box,
        pane_button: gtk::Button,
        customize_button: gtk::Button,
        experience: gtk::Overlay,
        hero: gtk::Box,
        hero_content: gtk::Box,
        details: gtk::Box,
        details_scroll: gtk::ScrolledWindow,
        title_slide: gtk::ScrolledWindow, title_viewport: gtk::Viewport,
        artist_slide: gtk::ScrolledWindow, artist_viewport: gtk::Viewport,
        album_slide: gtk::ScrolledWindow, album_viewport: gtk::Viewport,
        title: gtk::Label,
        artist: gtk::Label,
        album: gtk::Label,
        album_fade: gtk::Widget,
        meta: gtk::Box,
        stack: adw::ViewStack,
        lyrics_tab: gtk::ToggleButton,
        queue_tab: gtk::ToggleButton,
        related_tab: gtk::ToggleButton,
        equalizer_tab: gtk::ToggleButton,
        video_tab: gtk::ToggleButton,
        queue_panel: gtk::Box,
        queue_loading: adw::Spinner,
        lyrics_host: gtk::Box,
        visualizer_panel: gtk::Box,
        equalizer_panel: gtk::ScrolledWindow,
        related_panel: gtk::Overlay,
        related_list: gtk::Box,
        related_status: gtk::Label,
        related_retry: gtk::Button,
        related_empty: gtk::Label,
        related_error: gtk::Label,
        related_loading: adw::Spinner,
    });
    let background = crate::player::fullscreen_background::FullscreenBackground::new();
    root.set_child(None::<&gtk::Widget>);
    root.set_child(Some(&background));
    root.add_overlay(&body);
    root.set_measure_overlay(&body, true);
    background.set_visible(false);
    let cover = ArtworkTile::new(FULLSCREEN_PLAYER_DEFAULT_COVER_SIZE);
    cover.area.add_css_class("fullscreen-player-cover");
    cover.widget().set_valign(gtk::Align::Start);
    cover_host.append(&cover.widget());
    let strip_cover = ArtworkTile::new(FULLSCREEN_PLAYER_STRIP_COVER_SIZE);
    strip_cover_host.append(&strip_cover.widget());
    let lyrics_enabled = Rc::new(Cell::new(true));
    let visualizer_enabled = Rc::new(Cell::new(false));
    hero.append(&hero_content);
    stack.add_titled(&queue_panel, Some("queue"), &tr("Queue"));
    stack.add_titled(&related_panel, Some("related"), &tr("Related"));
    stack.add_titled(&equalizer_panel, Some("equalizer"), &tr("Equalizer"));
    stack.set_visible_child_name("queue");
    visualizer_panel.append(visualizer_area);
    let experience_base = gtk::Box::new(gtk::Orientation::Vertical, 0);
    experience_base.set_hexpand(true);
    experience_base.set_vexpand(true);
    experience.set_child(Some(&experience_base));
    experience.add_overlay(&visualizer_panel);
    experience.set_measure_overlay(&visualizer_panel, false);
    experience.add_overlay(&lyrics_host);
    experience.set_measure_overlay(&lyrics_host, false);
    stack.add_named(&experience, Some("lyrics"));
    crate::widgets::text_slide::install(&title_slide, &title_viewport, &title);
    crate::widgets::text_slide::install(&artist_slide, &artist_viewport, &artist);
    crate::widgets::text_slide::install(&album_slide, &album_viewport, &album);
    let parts = FullscreenPlayerParts {
        root,
        visible: Cell::new(false),
        animation_tick: RefCell::new(None),
        slide_offset: Rc::new(Cell::new(0)),
        close_button,
        search_button,
        topbar,
        playback_targets_host,
        mini: Cell::new(super::MiniPlayer::Off),
        single: Cell::new(false),
        left_pane,
        right_pane,
        strip,
        strip_cover,
        strip_title,
        strip_subtitle,
        under_cover,
        tabs_host,
        view_switcher,
        tabs: [lyrics_tab, queue_tab, related_tab, equalizer_tab],
        video_tab,
        view: Cell::new(view),
        last_view: Cell::new(view.unwrap_or(FullscreenView::Queue)),
        view_only: Cell::new(view.is_some() && pane.view_only),
        lyrics_under: Cell::new(lyrics_under),
        lyrics_under_shown: Cell::new(pane.lyrics_under_shown),
        hero,
        hero_content,
        details,
        details_scroll,
        focus_button,
        background,
        flight: super::cover_flight::CoverFlight::new(),
        stage_shift: gtk::CssProvider::new(),
        pane_boxes: gtk::CssProvider::new(),
        drifting: Cell::new(false),
        idle: RefCell::new(None),
        pointer: Cell::new((0.0, 0.0)),
        focus_labels: [focus_expand_label, focus_restore_label],
        lyrics_enabled,
        visualizer_enabled,
        experience,
        cover_host,
        collapsed: Cell::new(false),
        pane_button,
        customize_button,
        visualizer_panel,
        cover,
        title,
        artist,
        album,
        album_row: album_fade,
        meta_fits: Cell::new(true),
        artist_links: RefCell::new(None),
        album_links: RefCell::new(None),
        meta,
        stack,
        lyrics_host,
        queue_panel,
        queue_header: crate::widgets::table_header::ColumnViewHeader::new(),
        queue_loading,
        equalizer: OnceCell::new(),
        equalizer_panel,
        related_list,
        related_status,
        related_retry,
        related_empty,
        related_error,
        related_loading,
        related_seed: RefCell::new(None),
        related_display_changed: RefCell::new(None),
        queue_width_fit: RefCell::new(None),
        related_task: RefCell::new(None),
    };
    parts.apply_mode();
    parts
}

use crate::player::{
    bottom::{BOTTOM_PLAYER_HEIGHT, BOTTOM_PLAYER_STRIP_HEIGHT},
    state::NowPlayingPresentation,
};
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

fn present_fullscreen_settings(shell: &Rc<crate::player::PlayerUi>) {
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
    });
    // The player's switches of Preferences, where the player is.
    type Field = fn(&mut rufin_core::settings::Settings) -> &mut bool;
    let switches: [(adw::SwitchRow, Field); 2] = [
        (show_lyrics, |settings| {
            &mut settings.player_display.fullscreen_lyrics_visible
        }),
        (show_visualizer, |settings| {
            &mut settings.player_display.fullscreen_visualizer_visible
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
    let weak = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .related_retry
        .connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell
                    .views
                    .fullscreen_player
                    .related_seed
                    .borrow_mut()
                    .take();
                shell.refresh_related_tracks();
            }
        });
    let close_shell = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .close_button
        .connect_clicked(move |_| {
            if let Some(shell) = close_shell.upgrade() {
                shell.close_fullscreen_player();
            }
        });
    let search_shell = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .search_button
        .connect_clicked(move |_| {
            if let Some(app) = search_shell.upgrade().and_then(|shell| shell.shell()) {
                app.chrome.topbar.open_command_center(false);
            }
        });

    // Dragging the top bar or the cover down follows the finger and closes the fullscreen player;
    // swiping the cover sideways skips like the bar does.
    for (target, skips) in [
        (
            shell
                .views
                .fullscreen_player
                .topbar
                .clone()
                .upcast::<gtk::Widget>(),
            false,
        ),
        (shell.views.fullscreen_player.hero.clone().upcast(), true),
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
    shell
        .views
        .fullscreen_player
        .customize_button
        .connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                present_fullscreen_settings(&shell);
            }
        });
    let weak = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .focus_button
        .connect_toggled(move |button| {
            button.set_icon_name(if button.is_active() {
                "rufin-view-restore-corners-symbolic"
            } else {
                "rufin-view-fullscreen-corners-symbolic"
            });
            let Some(shell) = weak.upgrade() else {
                return;
            };
            let label =
                shell.views.fullscreen_player.focus_labels[usize::from(button.is_active())].text();
            button.set_tooltip_text(Some(&label));
            button.update_property(&[gtk::accessible::Property::Label(&label)]);
            shell.apply_fullscreen_responsive_layout();
            shell.sync_fullscreen_surfaces();
        });
    let weak = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .cover
        .drag_paintable_source()
        .connect_paintable_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.refresh_fullscreen_background();
            }
        });
    shell.apply_fullscreen_display_settings();
    let weak = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .pane_button
        .connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.change_fullscreen_layout(|parts| parts.switch_pane());
            }
        });
    let weak = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .video_tab
        .connect_clicked(move |toggle| {
            if let Some(shell) = weak.upgrade() {
                shell.set_video(toggle.is_active());
            }
        });
    for (tab, view) in shell
        .views
        .fullscreen_player
        .tabs
        .iter()
        .zip(FullscreenView::ALL)
    {
        let weak = Rc::downgrade(shell);
        tab.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.choose_fullscreen_view(view);
            }
        });
    }
    {
        let window = app.chrome.window.clone();
        for provider in [
            &shell.views.fullscreen_player.stage_shift,
            &shell.views.fullscreen_player.pane_boxes,
        ] {
            gtk::style_context_add_provider_for_display(
                &gtk::prelude::WidgetExt::display(&window),
                provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let weak = Rc::downgrade(shell);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.apply_pane_boxes();
            }
        });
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

    let queue_tab_shell = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .stack
        .connect_visible_child_name_notify(move |_| {
            let Some(queue_tab_shell) = queue_tab_shell.upgrade() else {
                return;
            };
            if !queue_tab_shell.fullscreen_player_visible() {
                return;
            }
            queue_tab_shell.refresh_related_tracks();
        });

    let equalizer_shell = Rc::downgrade(shell);
    shell
        .views
        .fullscreen_player
        .equalizer_panel
        .connect_map(move |panel| {
            let Some(shell) = equalizer_shell.upgrade() else {
                return;
            };
            shell.views.fullscreen_player.equalizer.get_or_init(|| {
                let equalizer = EqualizerSurface::new(&app);
                panel.set_child(Some(&equalizer.root));
                equalizer
            });
        });
}

impl crate::player::PlayerUi {
    fn refresh_related_tracks(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let parts = &self.views.fullscreen_player;
        if !self.fullscreen_player_visible() {
            return;
        }
        let seed = self.selected_playback().and_then(|player| {
            player
                .transport
                .current
                .as_ref()
                .map(|track| track.row.track.media_uri.clone())
        });
        if *parts.related_seed.borrow() == seed {
            return;
        }
        if let Some((cancellation, task)) = parts.related_task.borrow_mut().take() {
            cancellation.cancel();
            task.abort();
        }
        *parts.related_seed.borrow_mut() = seed.clone();
        parts.related_display_changed.borrow_mut().take();
        while let Some(child) = parts.related_list.first_child() {
            parts.related_list.remove(&child);
        }
        parts.related_status.set_visible(seed.is_none());
        parts.related_loading.set_visible(seed.is_some());
        parts.related_retry.set_visible(false);
        let Some(seed) = seed else {
            parts.related_status.set_text(&parts.related_empty.text());
            return;
        };
        let cancellation = library::ReadCancellation::new();
        let candidates = shell.products.playback.candidates(
            library::RadioSeed::Track(seed.clone()),
            20,
            cancellation.clone(),
        );
        let catalog = shell.products.library.clone();
        let read_cancellation = cancellation.clone();
        let task = shell.products.runtime.spawn(async move {
            let items = candidates
                .await?
                .into_iter()
                .map(|key| library::Item::Track { key, entry: None })
                .collect::<Vec<_>>();
            catalog
                .rows_of(&items, true, &read_cancellation)
                .await
                .map(|rows| {
                    rows.into_iter()
                        .filter_map(|row| match row {
                            library::Row::Track(track) => Some(track),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .map_err(|error| error.to_string())
        });
        *parts.related_task.borrow_mut() = Some((cancellation, task.abort_handle()));
        let task_id = task.id();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task.await;
            let Some(shell) = weak.upgrade() else {
                return;
            };
            let parts = &shell.views.fullscreen_player;
            if parts
                .related_task
                .borrow()
                .as_ref()
                .map(|(_, task)| task.id())
                != Some(task_id)
            {
                return;
            }
            parts.related_task.borrow_mut().take();
            parts.related_loading.set_visible(false);
            match result {
                Ok(Ok(items)) => {
                    parts.related_status.set_text(&parts.related_empty.text());
                    parts.related_status.set_visible(items.is_empty());
                    if !items.is_empty() {
                        let (view, changed) = shell.related_tracks_view(items);
                        parts.related_display_changed.replace(Some(changed));
                        parts.related_list.append(&view);
                    }
                }
                _ => {
                    parts.related_status.set_text(&parts.related_error.text());
                    parts.related_status.set_visible(true);
                    parts.related_retry.set_visible(true);
                }
            }
        });
    }

    pub(crate) fn refresh_fullscreen_columns(self: &Rc<Self>) {
        self.apply_fullscreen_queue_display();
        if let Some(changed) = self
            .views
            .fullscreen_player
            .related_display_changed
            .borrow()
            .as_ref()
        {
            changed();
        }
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
        let lyrics_under = settings.player_display.fullscreen_lyrics_under_cover;
        drop(settings);
        parts.set_lyrics_under(lyrics_under);
        if let Some(view) = parts.view.get() {
            parts.stack.set_visible_child_name(view.key());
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
        self.set_fullscreen_bars(dynamic);
    }

    /// Lets the fullscreen player's background show behind the header and the bar.
    /// The header and the bar, which the player's background runs behind and which fade while
    /// the pointer rests. Their classes are set on them alone: a class on the window would
    /// restyle everything in it, which takes long enough to hold a frame.
    fn fullscreen_bars(&self) -> Vec<gtk::Widget> {
        let mut bars = vec![
            self.views
                .player_controls
                .root
                .clone()
                .upcast::<gtk::Widget>(),
            self.views.fullscreen_player.tabs_host.clone().upcast(),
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
        if let Some((cancellation, task)) = parts.related_task.borrow_mut().take() {
            cancellation.cancel();
            task.abort();
            parts.related_seed.borrow_mut().take();
        }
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

    /// A toggle was pressed. A view that replaces another leaves towards the side its toggle is
    /// on, and the next arrives from the other side.
    fn choose_fullscreen_view(self: &Rc<Self>, view: FullscreenView) {
        let parts = &self.views.fullscreen_player;
        let position =
            |view: FullscreenView| FullscreenView::ALL.iter().position(|other| *other == view);
        let replaced = parts
            .shown_view()
            .filter(|shown| *shown != view)
            .filter(|_| !(view == FullscreenView::Lyrics && parts.lyrics_under.get()));
        let Some(replaced) = replaced
            .filter(|_| !parts.drifting.get() && parts.root.settings().is_gtk_enable_animations())
        else {
            self.change_fullscreen_layout(|parts| parts.toggle_view(view));
            return;
        };
        let forward = position(view) > position(replaced);
        let (leave, enter) = if forward {
            ("leave-start", "enter-end")
        } else {
            ("leave-end", "enter-start")
        };
        for (tab, other) in parts.tabs.iter().zip(FullscreenView::ALL) {
            if other != view && !(other == FullscreenView::Lyrics && parts.lyrics_under.get()) {
                tab.set_active(false);
            }
        }
        parts.drifting.set(true);
        parts.stack.add_css_class(leave);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(FULLSCREEN_PLAYER_VIEW_LEAVE_MS),
            move || {
                let Some(shell) = weak.upgrade() else {
                    return;
                };
                let parts = &shell.views.fullscreen_player;
                parts.drifting.set(false);
                parts.stack.remove_css_class(leave);
                parts.toggle_view(view);
                shell.save_fullscreen_pane();
                shell.apply_fullscreen_responsive_layout();
                shell.sync_fullscreen_surfaces();
                arrive(&parts.stack, enter);
            },
        );
    }

    /// Applies `change` to what the player shows, and moves the cover to its new place: the
    /// stage steps aside or back, and in a narrow window the cover travels to or from the strip.
    fn change_fullscreen_layout(self: &Rc<Self>, change: impl FnOnce(&FullscreenPlayerParts)) {
        let parts = &self.views.fullscreen_player;
        let before = parts.pane_layout();
        let cover_before = parts
            .shown_cover()
            .and_then(|cover| parts.flight.place_of(&cover));
        change(parts);
        self.save_fullscreen_pane();
        self.apply_fullscreen_responsive_layout();
        self.sync_fullscreen_surfaces();
        let after = parts.pane_layout();
        if before == after || !parts.root.settings().is_gtk_enable_animations() {
            return;
        }
        if after != PaneLayout::Cover {
            arrive(&parts.stack, "enter-end");
        }
        if parts.collapsed.get() {
            if let Some(cover) = parts.shown_cover() {
                parts.flight.fly(
                    parts.cover.drag_paintable_source().paintable(),
                    cover_before,
                    &cover,
                    None,
                    None,
                    false,
                );
            }
            return;
        }
        // The stage's middle with the pane to itself, and beside a view.
        let width = parts.root.width();
        let alone = width / 2;
        let beside = 8 + (width - 36) / 4;
        let shift = match (before, after) {
            (PaneLayout::Cover, PaneLayout::Both) => alone - beside,
            (PaneLayout::Both, PaneLayout::Cover) => beside - alone,
            _ => {
                arrive(&parts.left_pane, "arriving");
                return;
            }
        };
        parts.stage_shift.load_from_string(&format!(
            ".fullscreen-player-stage.shifted {{ transform: translateX({shift}px); }}"
        ));
        arrive(&parts.left_pane, "shifted");
    }

    /// Remembers how the pane was left.
    fn save_fullscreen_pane(&self) {
        let Some(shell) = self.shell() else {
            return;
        };
        let parts = &self.views.fullscreen_player;
        let pane = FullscreenPaneSettings {
            view: parts.view.get(),
            view_only: parts.view_only.get(),
            lyrics_under_shown: parts.lyrics_under_shown.get(),
        };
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

    /// Shows the header and the bar again, and lets them fade once the pointer has rested.
    fn wake_fullscreen_player(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let parts = &self.views.fullscreen_player;
        if let Some(idle) = parts.idle.borrow_mut().take() {
            idle.remove();
        }
        self.set_fullscreen_bars_class("fullscreen-idle", false);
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
                    player.set_fullscreen_bars_class("fullscreen-idle", true);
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
        if self.fullscreen_player_visible() {
            self.close_fullscreen_player();
        } else {
            self.open_fullscreen_player();
        }
    }

    pub fn update_fullscreen_player_with(self: &Rc<Self>, presentation: &NowPlayingPresentation) {
        if !self.fullscreen_player_visible() {
            return;
        }
        self.refresh_related_tracks();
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
        self.apply_fullscreen_responsive_layout_for_size(width, height);
    }

    pub fn apply_fullscreen_responsive_layout_for_size(self: &Rc<Self>, width: i32, height: i32) {
        let parts = &self.views.fullscreen_player;
        let mini = parts.mini.get() != super::MiniPlayer::Off;
        let tall = parts.mini.get() == super::MiniPlayer::Tall;
        let collapsed = width < FULLSCREEN_PLAYER_COLLAPSED_WIDTH;
        let single = parts.mini.get() == super::MiniPlayer::Short
            || height - BOTTOM_PLAYER_HEIGHT < FULLSCREEN_PLAYER_EXPERIENCE_MIN_HEIGHT;
        let changed = (parts.collapsed.replace(collapsed) != collapsed)
            | (parts.single.replace(single) != single);
        parts.sync_tabs();
        let layout = parts.pane_layout();
        let under = parts.lyrics_under.get();
        // Expanding the lyrics and visualizer leaves them alone on screen.
        let focused = parts.focus_button.is_active() && parts.experience_shown();
        let (cover_pane, hero, view_pane) = match (focused, under) {
            (true, true) => (true, false, false),
            (true, false) => (false, false, true),
            (false, _) => (
                layout != PaneLayout::View,
                true,
                layout != PaneLayout::Cover,
            ),
        };
        let under_shown = under && cover_pane && parts.experience_shown();
        let lone_view = view_pane && !cover_pane;
        parts.topbar.set_visible(!mini && parts.visible.get());
        // The mini players name what plays in the window's title: the tall one shows the cover
        // alone, and the short one a video's picture.
        let video = parts.cover.video_ratio();
        let alone = tall || (mini && video.is_some());
        parts.details_scroll.set_visible(!alone);
        parts.cover_host.set_can_target(!mini);
        parts.pane_button.set_icon_name(layout.icon_name());
        parts.left_pane.set_visible(cover_pane);
        parts.right_pane.set_visible(view_pane);
        // Lyrics take the whole pane and sit in it as their alignment says; the other views
        // keep a width that reads well.
        parts
            .right_pane
            .set_maximum_size(if parts.shown_view() == Some(FullscreenView::Lyrics) {
                i32::MAX
            } else if lone_view {
                FULLSCREEN_PLAYER_LONE_VIEW_WIDTH
            } else {
                FULLSCREEN_PLAYER_VIEW_WIDTH
            });
        parts.hero.set_visible(hero);
        parts.under_cover.set_visible(under_shown);
        // A lone view keeps the track named: in a strip above it, or in the header when the
        // window is wide enough to have shown the cover.
        parts.strip.set_visible(lone_view && collapsed);
        parts.strip_cover.set_square_size(
            if width < crate::player::bottom::BOTTOM_PLAYER_NARROW_WIDTH {
                FULLSCREEN_PLAYER_STRIP_COVER_SIZE
            } else {
                FULLSCREEN_PLAYER_WIDE_STRIP_COVER_SIZE
            },
        );
        if let Some(shell) = self.shell() {
            shell
                .chrome
                .topbar
                .apply_player(!mini && parts.visible.get(), lone_view && !collapsed);
        }
        parts.update_hero_layout();
        let pane_width = if cover_pane && view_pane {
            width.saturating_sub(36) / 2
        } else {
            width.saturating_sub(16)
        };
        // The height the pane has above the bar.
        let pane_height = height.saturating_sub(if mini {
            BOTTOM_PLAYER_STRIP_HEIGHT
        } else {
            BOTTOM_PLAYER_HEIGHT + 48
        });
        parts
            .album_row
            .set_visible(!single || pane_height >= FULLSCREEN_PLAYER_ALBUM_MIN_HEIGHT);
        parts
            .meta_fits
            .set(!single || pane_height >= FULLSCREEN_PLAYER_META_MIN_HEIGHT);
        parts.sync_meta_visible();
        parts.hero.set_height_request(-1);
        if single {
            // The cover takes the pane's height, beside the details.
            parts.hero.set_vexpand(true);
            let max_w = pane_width.saturating_sub(48) * if alone { 100 } else { 40 } / 100;
            let max_h = pane_height.saturating_sub(if alone { 20 } else { 32 });
            // A video keeps its shape: one wider than tall is as tall as its width allows.
            let max_w = match video {
                Some(ratio) if ratio > 1.0 => (max_w as f32 / ratio) as i32,
                _ => max_w,
            };
            parts.cover.set_square_size(max_w.min(max_h).max(48));
        } else {
            parts.hero.set_vexpand(!under_shown);
            // Leave room for the details under the cover, which the mini player shows in the
            // title, and for the lyrics and visualizer when they sit there.
            let (details_height, height_share, smallest) =
                if tall { (32, 100, 48) } else { (228, 50, 96) };
            let under_height = if under_shown {
                FULLSCREEN_PLAYER_UNDER_COVER_HEIGHT
            } else {
                0
            };
            let from_height =
                height.saturating_sub(BOTTOM_PLAYER_HEIGHT + details_height + under_height);
            let from_width = pane_width.saturating_sub(48);
            // The cover keeps its share of the window, so it does not grow when the view leaves,
            // and grows with the window as far as its height lets it.
            let share = if mini {
                i32::MAX
            } else if collapsed {
                width.saturating_sub(136).clamp(216, 300)
            } else {
                (width * 35 / 100).max(216)
            };
            let cover_size = match parts.cover.video_ratio() {
                // A video has the pane's width, as tall as its shape makes it.
                Some(ratio) => from_height
                    .min((from_width as f32 / ratio.max(1.0)) as i32)
                    .max(smallest),
                None => from_height
                    .min(from_width)
                    .min((height * height_share) / 100)
                    .min(share)
                    .max(smallest),
            };
            parts.cover.set_square_size(cover_size);
        }
        if changed {
            self.sync_fullscreen_surfaces();
        }
    }

    fn sync_fullscreen_surfaces(self: &Rc<Self>) {
        self.sync_visible_lyrics_surfaces();
        self.refocus_fullscreen_lyrics_position();
        self.sync_visualizer_state();
        self.refresh_related_tracks();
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
                FULLSCREEN_PLAYER_WIDE_STRIP_COVER_SIZE,
            );
        } else {
            self.clear_fullscreen_player_cover();
        }
    }

    fn apply_fullscreen_now_playing_text(&self, presentation: &NowPlayingPresentation) {
        let details = &self.views.fullscreen_player.details;
        if self.views.fullscreen_player.title.text() != presentation.title
            && details.is_mapped()
            && details.settings().is_gtk_enable_animations()
        {
            arrive(details, "arriving");
        }
        self.views
            .fullscreen_player
            .title
            .set_text(&presentation.title);
        self.views
            .fullscreen_player
            .artist
            .set_text(&presentation.artist);
        self.views
            .fullscreen_player
            .album
            .set_text(&presentation.album);
        let controls = &self.views.player_controls;
        let fullscreen = &self.views.fullscreen_player;
        fullscreen.strip_title.set_text(&presentation.title);
        fullscreen.strip_subtitle.set_text(
            &[presentation.artist.as_str(), presentation.album.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" \u{b7} "),
        );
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
        self.views
            .fullscreen_player
            .title
            .set_sensitive(presentation.current);
        self.views
            .fullscreen_player
            .artist
            .set_sensitive(presentation.current && !presentation.artist.is_empty());
        self.views
            .fullscreen_player
            .album
            .set_sensitive(presentation.current && !presentation.album.is_empty());
        update_fullscreen_meta_row(&self.views.fullscreen_player.meta, &presentation.meta);
        self.views.fullscreen_player.sync_meta_visible();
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
            // The background fades in with the player, behind the header and the bar too.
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
                (self.shell().map_or(0, |shell| shell.chrome.window.height())
                    - BOTTOM_PLAYER_HEIGHT)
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
