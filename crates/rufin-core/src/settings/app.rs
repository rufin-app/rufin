use std::path::PathBuf;
use std::sync::Arc;

use crate::downloads::{DownloadRules, SourceDownloadSettings};
use crate::presence::Settings as RichPresenceSettings;
use library::MixKind;
use localization::{default_language_preference, sanitize_language_preference};
use lyrics::Settings as LyricsSettings;
pub use metadata_lookup::{ArtistImageProvider, CoverProvider};
use playback::{
    DEFAULT_AUTO_DJ_REFILL_COUNT, DEFAULT_AUTO_DJ_REFILL_THRESHOLD, MAX_AUTO_DJ_REFILL_COUNT,
    MAX_AUTO_DJ_REFILL_THRESHOLD, MIN_AUTO_DJ_REFILL_COUNT, MIN_AUTO_DJ_REFILL_THRESHOLD,
    PlaybackSettings, QueueRepeatMode,
};
use serde::{Deserialize, Serialize};
use sources::SourceId;

use super::{
    AccentPreference, ContextMenuSettings, LayoutSettings, LibraryListKey, LibraryListSettings,
    LibraryListSettingsEntry, SecretStorageMode, SettingsError, SettingsOwner, SidebarRouteItem,
    SidebarSettings, ThemePreference, default_library_list_settings, sanitized_window_size,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ActivityOverviewSettings {
    pub autoplay_first_track: bool,
    pub dynamic_background: bool,
    pub background_image: bool,
    pub tracks: bool,
    pub artists: bool,
    pub albums: bool,
    pub genres: bool,
    pub result_count: super::visualizer::PreferenceIndex,
    pub show_comparison: bool,
    pub show_rufin_in_headline: bool,
    pub monthly_enabled: bool,
    pub yearly_enabled: bool,
    pub monthly_days_before_end: u32,
    pub monthly_days_after_end: u32,
    pub yearly_days_before_end: u32,
    pub yearly_days_after_end: u32,
    pub opened_month: Option<String>,
    pub opened_year: Option<i32>,
}

impl Default for ActivityOverviewSettings {
    fn default() -> Self {
        Self {
            autoplay_first_track: true,
            dynamic_background: true,
            background_image: true,
            tracks: true,
            artists: true,
            albums: true,
            genres: true,
            result_count: 3,
            show_comparison: true,
            show_rufin_in_headline: true,
            monthly_enabled: true,
            yearly_enabled: true,
            monthly_days_before_end: 0,
            monthly_days_after_end: 5,
            yearly_days_before_end: 6,
            yearly_days_after_end: 7,
            opened_month: None,
            opened_year: None,
        }
    }
}

/// What the Radio page shows.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RadioSettings {
    /// Rufin's stations that are not added, under the added ones.
    pub show_suggested: bool,
    /// The songs heard before the one that plays.
    pub show_heard: bool,
    /// Cards with the name and the channels, without the genres and the description.
    pub compact_cards: bool,
}

impl Default for RadioSettings {
    fn default() -> Self {
        Self {
            show_suggested: true,
            show_heard: true,
            compact_cards: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ExternalSiteLinkSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub lastfm: bool,
    #[serde(default = "default_true")]
    pub musicbrainz: bool,
    #[serde(default = "default_true")]
    pub server: bool,
}

impl Default for ExternalSiteLinkSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            lastfm: true,
            musicbrainz: true,
            server: true,
        }
    }
}

const DEFAULT_MIX_LIMIT: usize = 100;
const DEFAULT_MIX_ALBUM_LIMIT: usize = 10;
const MIN_MIX_LIMIT: usize = 1;
const MAX_MIX_LIMIT: usize = 500;
const MIN_MIX_YEAR: u16 = 1850;
const MAX_MIX_YEAR: u16 = 2050;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MixGenreSelection {
    pub source_id: SourceId,
    #[serde(default)]
    pub music_folder_id: Option<String>,
    pub genre_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MixSettings {
    /// Whole albums in place of tracks.
    pub albums: bool,
    pub limit: super::visualizer::PreferenceIndex,
    /// How many albums, when it plays albums.
    pub album_limit: super::visualizer::PreferenceIndex,
    pub min_year: Option<u16>,
    pub max_year: Option<u16>,
    pub genre: Option<MixGenreSelection>,
    /// Saved under the name it had when only plays and additions narrowed Mix.
    #[serde(rename = "played_filter")]
    pub kind: MixKind,
    /// Favorite tracks only, or favorite albums when it plays albums.
    pub favorites: bool,
}

impl Default for MixSettings {
    fn default() -> Self {
        Self {
            albums: false,
            limit: DEFAULT_MIX_LIMIT,
            album_limit: DEFAULT_MIX_ALBUM_LIMIT,
            min_year: None,
            max_year: None,
            genre: None,
            kind: MixKind::All,
            favorites: false,
        }
    }
}

impl MixSettings {
    pub fn selected_genre_id(
        &self,
        source_id: &SourceId,
        music_folder_id: Option<&str>,
    ) -> Option<&str> {
        self.genre.as_ref().and_then(|genre| {
            (&genre.source_id == source_id && genre.music_folder_id.as_deref() == music_folder_id)
                .then_some(genre.genre_id.as_str())
        })
    }

    fn sanitize(&mut self) {
        self.limit = self.limit.clamp(MIN_MIX_LIMIT, MAX_MIX_LIMIT);
        self.album_limit = self.album_limit.clamp(MIN_MIX_LIMIT, MAX_MIX_LIMIT);
        self.min_year = self
            .min_year
            .map(|year| year.clamp(MIN_MIX_YEAR, MAX_MIX_YEAR));
        self.max_year = self
            .max_year
            .map(|year| year.clamp(MIN_MIX_YEAR, MAX_MIX_YEAR));
    }
}

pub use library::{HomeBlockKind, HomeSectionKind};

/// Whether, and how much of the library, Rufin measures from its audio: loudness, tempo,
/// seekbar outlines and the rest of what one decode finds. A feature that uses a measurement
/// asks for a form when it turns on while this is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum AnalysisForm {
    /// Nothing is measured; what is stored stays in use.
    #[default]
    Off,
    /// The playing track and the next few of the queue.
    AsYouPlay,
    /// Every track of the selected library, in the background.
    WholeLibrary,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum RecentSearchKind {
    Track,
    Album,
    Artist,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RecentSearchResult {
    pub kind: RecentSearchKind,
    pub media_uri: String,
    pub title: String,
    pub subtitle: String,
    pub artwork_binding: Option<Vec<u8>>,
}

/// Whose queue Rufin offers or restores when it starts: this device's own, the newest another
/// device of the Connect profile left, one device's, or the queue a server keeps.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum StartQueue {
    Own,
    #[default]
    Newest,
    Device {
        device: String,
    },
    Server {
        source: String,
    },
}

/// Whether that queue is offered, restored paused by itself, or neither: Off only stops the
/// offers, and the queue history keeps every queue to bring back.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum StartRestore {
    Off,
    #[default]
    Ask,
    Automatic,
}

macro_rules! preference_group {
    ($(#[$record_attribute:meta])* $name:ident, $group:ident, { $( $(#[$attribute:meta])* $field:ident: $ty:ty = $default:expr $(=> $setter:ident)?; )* }) => {
        #[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
        $(#[$record_attribute])*
        pub struct $name { $( $(#[$attribute])* pub $field: $ty, )* }
        impl Default for $name {
            fn default() -> Self { Self { $( $field: $default, )* } }
        }
        #[cfg_attr(feature = "bindings", uniffi::export)]
        impl SettingsOwner {
            $( $(pub fn $setter(&self, value: $ty) -> Result<(), SettingsError> {
                self.update_preferences(move |ui| {
                    ui.$group.$field = value;
                    Ok(())
                }).map_err(Into::into)
            })? )*
        }
    };
}

preference_group!(#[cfg_attr(feature = "bindings", derive(uniffi::Record))] ApplicationPreferences, application, {
    #[serde(default = "default_starting_page")]
    starting_page: SidebarRouteItem = default_starting_page() => set_starting_page;
    private_mode: bool = false => set_private_mode;
    #[serde(default)]
    cast_proxy_enabled: bool = false => set_cast_proxy_enabled;
    #[serde(default = "default_true")]
    external_metadata_enabled: bool = true => set_external_metadata_enabled;
    /// The album cover providers asked, in order; those left out are off.
    #[serde(default = "default_cover_providers")]
    cover_providers: Vec<metadata_lookup::CoverProvider> = default_cover_providers() => set_cover_providers;
    /// The artist image providers asked, in order; those left out are off.
    #[serde(default = "default_artist_image_providers")]
    artist_image_providers: Vec<metadata_lookup::ArtistImageProvider> = default_artist_image_providers() => set_artist_image_providers;
    /// The user's own fanart.tv key, sent beside Rufin's.
    #[serde(default)]
    fanart_api_key: String = String::new() => set_fanart_api_key;
    #[serde(default)]
    prefer_distinct_track_covers: bool = false => set_prefer_distinct_track_covers;
    #[serde(default)]
    use_sort_tags: bool = false => set_use_sort_tags;
    /// Files without an album artist tag share an album by their folder, not by their first
    /// artist.
    #[serde(default)]
    folder_albums: bool = false => set_folder_albums;
    /// A file's lone artist value names its featured artists as artists of their own.
    #[serde(default = "default_true")]
    split_featured_artists: bool = true => set_split_featured_artists;
    #[serde(default)]
    download_artwork_automatically: bool = false => set_download_artwork_automatically;
    #[serde(default)]
    download_lyrics_automatically: bool = false => set_download_lyrics_automatically;
    /// Each download in a folder a person chose gets an LRC file of the lyrics Rufin stores
    /// for it, kept in step with them.
    #[serde(default)]
    copy_lyrics_to_downloads: bool = false => set_copy_lyrics_to_downloads;
    #[serde(default)]
    lyrics_cache_prompt_dismissed: bool = false => set_lyrics_cache_prompt_dismissed;
    notifications_enabled: bool = false => set_notifications_enabled;
    #[serde(default = "default_true")]
    control_notifications_enabled: bool = true => set_control_notifications_enabled;
    #[serde(default = "default_true")]
    release_notifications_enabled: bool = true => set_release_notifications_enabled;
    #[serde(default = "default_release_check_interval_hours")]
    release_check_interval_hours: u32 = default_release_check_interval_hours() => set_release_check_interval_hours;
    #[serde(default)]
    reduce_motion: bool = false => set_reduce_motion;
    /// Whose queue Rufin offers or restores when it starts.
    #[serde(default)]
    start_queue: StartQueue = StartQueue::default() => set_start_queue;
    #[serde(default)]
    start_restore: StartRestore = StartRestore::default() => set_start_restore;
    /// The servers this device's queue is saved to as it plays, by source id.
    #[serde(default)]
    server_queue_saves: Vec<String> = Vec::new() => set_server_queue_saves;
    /// Delete permanently on tracks and albums.
    #[serde(default)]
    allow_permanent_delete: bool = false => set_allow_permanent_delete;
    /// Sources that keep whole stars rate in half stars too, rounded up for the source. Set
    /// with `SourceOwner::set_half_stars`, which publishes the sources again.
    #[serde(default)]
    half_stars: bool = false;
    /// A rating or a measured loudness or tempo is written into its file's tags when it
    /// changes, on the sources that keep such values in files. Set with
    /// `SourceOwner::set_tag_writes`, which drops the ratings still waiting when it turns off.
    #[serde(default)]
    write_tags: bool = false;
    #[serde(default)]
    analysis_form: AnalysisForm = AnalysisForm::Off => set_analysis_form;
    /// Android: whether the whole-library analysis waits until the device charges.
    #[serde(default = "default_true")]
    analysis_while_charging: bool = true => set_analysis_while_charging;
    #[serde(default = "default_true")]
    show_downloaded_badges: bool = true => set_show_downloaded_badges;
    /// Grids: a red corner on the covers of favorites.
    #[serde(default = "default_true")]
    grid_favorite_badges: bool = true => set_grid_favorite_badges;
    /// Grids: the rating on a cover under the pointer.
    #[serde(default)]
    grid_star_ratings: bool = false => set_grid_star_ratings;
    /// Covers show whole inside their square frames instead of filling them.
    #[serde(default)]
    fit_covers: bool = false => set_fit_covers;
    /// Android: whether rule downloads run on mobile data too.
    #[serde(default)]
    download_on_mobile_data: bool = false => set_download_on_mobile_data;
    /// Android: the quality streams are asked for on mobile data, in place of every other.
    #[serde(default)]
    mobile_data_stream_quality: Option<library::AudioQuality> = None => set_mobile_data_stream_quality;
    /// Android: how many tracks ahead the stream cache fetches on mobile data.
    #[serde(default = "default_mobile_data_stream_cache_ahead")]
    mobile_data_stream_cache_ahead: u32 = default_mobile_data_stream_cache_ahead() => set_mobile_data_stream_cache_ahead;
    /// Android: whether Rufin stays running, with a notification, while none of its screens shows.
    #[serde(default)]
    keep_running_in_background: bool = false => set_keep_running_in_background;
    #[serde(default = "default_auto_dj_refill_threshold")]
    auto_dj_refill_threshold: u8 = DEFAULT_AUTO_DJ_REFILL_THRESHOLD => set_auto_dj_refill_threshold;
    /// How many tracks one Auto DJ refill adds.
    #[serde(default = "default_auto_dj_refill_count")]
    auto_dj_refill_count: u8 = DEFAULT_AUTO_DJ_REFILL_COUNT => set_auto_dj_refill_count;
    /// The percent of radio and Auto DJ picks that are the seed's server's own, spread among
    /// Rufin's; either side fills what the other leaves short, except that at 100 Rufin picks
    /// only where the server answers nothing. Unset until a server that recommends well is
    /// configured or the user chooses; unset reads as none.
    #[serde(default)]
    server_recommendation_share: Option<u8> = None => set_server_recommendation_share;
    /// Whether Rufin's picks ask ListenBrainz for artists similar to the seed's.
    #[serde(default = "default_true")]
    auto_dj_similar_artists: bool = true => set_auto_dj_similar_artists;
    #[serde(default)]
    auto_dj_same_artist: library::SameArtist = library::SameArtist::default() => set_auto_dj_same_artist;
    /// Leaves tracks rated two stars or lower out of radio and Auto DJ.
    #[serde(default)]
    auto_dj_skip_low_rated: bool = false => set_auto_dj_skip_low_rated;
    /// Whether Rufin's radio and Auto DJ picks prefer tracks near the tempo of the track they
    /// follow.
    #[serde(default = "default_true")]
    auto_dj_steady_tempo: bool = true => set_auto_dj_steady_tempo;
    #[serde(default)]
    external_site_links: ExternalSiteLinkSettings = ExternalSiteLinkSettings::default() => set_external_site_links;
    #[serde(default)]
    home_blocks: Vec<HomeBlockKind> = default_home_blocks();
    #[serde(default)]
    home: super::sidebar::HomeSettings = super::sidebar::HomeSettings::default();
    /// Home's Quick mix entries, in their order.
    #[serde(default = "super::quick_mix::default_quick_mix")]
    quick_mix: Vec<super::quick_mix::QuickMixEntry> = super::quick_mix::default_quick_mix();
    #[serde(default)]
    context_menu: ContextMenuSettings = ContextMenuSettings::default() => set_context_menu;
    #[serde(default)]
    activity_overview: ActivityOverviewSettings = ActivityOverviewSettings::default();
    #[serde(default)]
    radio: RadioSettings = RadioSettings::default() => set_radio;
    #[serde(default)]
    backup: crate::backup::BackupSettings = crate::backup::BackupSettings::default();
    #[serde(default)]
    secret_storage_mode: SecretStorageMode = SecretStorageMode::default();
});

preference_group!(#[cfg_attr(feature = "bindings", derive(uniffi::Record))] PlayerDisplayPreferences, player_display, {
    #[serde(default)]
    clear_queue_includes_current: bool = false => set_clear_queue_includes_current;
    #[serde(default = "default_true")]
    fullscreen_dynamic_background: bool = true => set_fullscreen_dynamic_background;
    #[serde(default = "default_lyrics_panel_visible")]
    fullscreen_background_image: bool = true => set_fullscreen_background_image;
    /// How far the cover behind the fullscreen player is blurred: the blur's standard deviation
    /// as a share of the cover's drawn size, so it looks the same on every window and screen.
    #[serde(default = "default_fullscreen_background_blur")]
    fullscreen_background_blur: f64 = default_fullscreen_background_blur() => set_fullscreen_background_blur;
    /// The fullscreen player's views sit in boxes over its background.
    #[serde(default)]
    fullscreen_pane_boxes: bool = false => set_fullscreen_pane_boxes;
    /// The boxes' opacity: a shade away from the text's colour, darker under light text.
    #[serde(default = "default_fullscreen_pane_box_opacity")]
    fullscreen_pane_box_opacity: f64 = default_fullscreen_pane_box_opacity() => set_fullscreen_pane_box_opacity;
    /// The fullscreen player fades its header and bar once the pointer and keys have rested for
    /// `fullscreen_auto_hide_seconds`.
    #[serde(default = "default_true")]
    fullscreen_auto_hide: bool = true;
    #[serde(default = "default_fullscreen_auto_hide_seconds")]
    fullscreen_auto_hide_seconds: f64 = default_fullscreen_auto_hide_seconds();
    #[serde(default = "default_lyrics_panel_visible")]
    fullscreen_lyrics_visible: bool = true => set_fullscreen_lyrics_visible;
    /// Hovering the fullscreen player's lyrics shows only their scrollbar, not their tools.
    #[serde(default)]
    fullscreen_hide_lyrics_controls: bool = false;
    #[serde(default = "default_lyrics_panel_visible")]
    fullscreen_current_lyrics_line_visible: bool = true => set_fullscreen_current_lyrics_line_visible;
    /// The visualizer fills the fullscreen player under everything else.
    #[serde(default)]
    fullscreen_visualizer_visible: bool = false => set_fullscreen_visualizer_visible;
    /// The fullscreen player shows lyrics and the visualizer under the cover, not beside it.
    #[serde(default)]
    fullscreen_lyrics_under_cover: bool = false => set_fullscreen_lyrics_under_cover;
    /// A click on a playing video plays or pauses it (a tap on a touch screen shows its
    /// controls).
    #[serde(default = "default_true")]
    video_click_toggles_playback: bool = true => set_video_click_toggles_playback;
    #[serde(default)]
    seekbar_waveform_enabled: bool = false => set_seekbar_waveform_enabled;
});

preference_group!(#[derive(Eq)] AppearancePreferences, appearance, {
    theme_preference: ThemePreference = ThemePreference::System => set_theme;
    #[serde(default)]
    accent_preference: AccentPreference = AccentPreference::System => set_accent;
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    theme_accents: std::collections::BTreeMap<String, String> = Default::default();
    /// Each theme's pane style, by theme ID; a theme not listed shows all panes.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    theme_panes: std::collections::BTreeMap<String, super::layout::PaneStyle> = Default::default();
    #[serde(default = "default_language_preference")]
    language: String = default_language_preference() => set_language;
});

/// Which of the fullscreen player's panes were open when it was left, so it opens the same way.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct FullscreenPaneSettings {
    pub lyrics: bool,
    pub queue: bool,
}

impl Default for FullscreenPaneSettings {
    fn default() -> Self {
        Self {
            lyrics: true,
            queue: true,
        }
    }
}

impl FullscreenPaneSettings {
    /// The pane state as it was saved before the player could show its panes together: one view
    /// (Lyrics, Queue, Related or Equalizer) beside the cover, and lyrics shown under it.
    pub(crate) fn from_legacy(legacy: &serde_json::Value) -> Self {
        let view = legacy.get("view").and_then(serde_json::Value::as_str);
        let under = legacy
            .get("lyrics_under_shown")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Self {
            lyrics: view == Some("lyrics") || under,
            queue: view == Some("queue"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Settings {
    #[serde(flatten)]
    pub appearance: AppearancePreferences,
    #[serde(flatten)]
    pub application: ApplicationPreferences,
    #[serde(flatten)]
    pub player_display: PlayerDisplayPreferences,
    /// The first run's setup is still open: nothing goes online until it ends.
    #[serde(skip)]
    pub setup_pending: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_search_results: Vec<RecentSearchResult>,
    #[serde(default)]
    pub web_controller: crate::settings::ControllerSettings,
    #[serde(default)]
    pub layout: LayoutSettings,
    #[serde(default)]
    pub sidebar: SidebarSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_network_interface: Option<String>,
    /// UPnP renderers added by address, as the user typed them: a description URL, an IP address
    /// or a host name. Discovery can't find them; Rufin reaches them directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cast_renderers: Vec<String>,
    /// The UPnP renderers that play the engine's own stream, by output id: "Play through Rufin".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cast_live_renderers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notification_seen_version: Option<String>,
    #[serde(default)]
    pub automatic_updates_enabled: bool,
    /// The log records every detail of Rufin's own work, from the start of each session.
    #[serde(default)]
    pub debug_logging: bool,
    #[serde(flatten)]
    pub lyrics: LyricsSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<SourceDownloadSettings>,
    #[serde(default)]
    pub show_bottom_bar_rating: bool,
    /// Percent of the volume range one wheel notch or volume shortcut moves.
    #[serde(default = "default_volume_step")]
    pub volume_step: u8,
    #[serde(default)]
    pub tray_enabled: bool,
    #[serde(default)]
    pub symbolic_tray_icon: bool,
    #[serde(default)]
    pub keep_running_after_close: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub type_to_search_enabled: bool,
    #[serde(default)]
    pub input: super::shortcuts::InputSettings,
    #[serde(flatten)]
    pub rich_presence: RichPresenceSettings,
    #[serde(default)]
    pub lastfm_api_key: String,
    #[serde(default = "default_true")]
    pub auto_dj_enabled: bool,
    #[serde(default)]
    pub shuffle_enabled: bool,
    #[serde(default)]
    pub repeat_mode: QueueRepeatMode,
    #[serde(default)]
    pub playback: PlaybackSettings,
    #[serde(default)]
    pub mix: MixSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_height: Option<i32>,
    #[serde(default = "default_lyrics_panel_visible")]
    pub lyrics_panel_visible: bool,
    #[serde(default)]
    pub visualizer_panel_visible: bool,
    #[serde(default)]
    pub visualizer: super::visualizer::VisualizerSettings,
    #[serde(default)]
    pub queue_lyrics_height: Option<i32>,
    #[serde(default)]
    pub right_panel: super::right_panel::RightPanelSettings,
    #[serde(default)]
    pub fullscreen_pane: FullscreenPaneSettings,
    #[serde(default)]
    pub library_lists: Vec<LibraryListSettingsEntry>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: AppearancePreferences::default(),
            application: ApplicationPreferences::default(),
            player_display: PlayerDisplayPreferences::default(),
            setup_pending: false,
            recent_search_results: Vec::new(),
            web_controller: crate::settings::ControllerSettings::default(),
            layout: LayoutSettings::default(),
            sidebar: SidebarSettings::default(),
            cast_network_interface: None,
            cast_live_renderers: Vec::new(),
            cast_renderers: Vec::new(),
            release_notification_seen_version: None,
            automatic_updates_enabled: false,
            debug_logging: false,
            lyrics: LyricsSettings::default(),
            downloads: Vec::new(),
            show_bottom_bar_rating: false,
            volume_step: DEFAULT_VOLUME_STEP,
            tray_enabled: false,
            symbolic_tray_icon: false,
            keep_running_after_close: false,
            start_minimized: false,
            type_to_search_enabled: true,
            input: super::shortcuts::InputSettings::default(),
            rich_presence: RichPresenceSettings::default(),
            lastfm_api_key: String::new(),
            auto_dj_enabled: true,
            shuffle_enabled: false,
            repeat_mode: QueueRepeatMode::Off,
            playback: PlaybackSettings::default(),
            mix: MixSettings::default(),
            window_width: None,
            window_height: None,
            lyrics_panel_visible: true,
            visualizer_panel_visible: false,
            visualizer: super::visualizer::VisualizerSettings::default(),
            queue_lyrics_height: None,
            right_panel: super::right_panel::RightPanelSettings::default(),
            fullscreen_pane: FullscreenPaneSettings::default(),
            library_lists: default_library_list_settings(),
        }
    }
}

impl Settings {
    /// Keep opened or played results in recency order, identified by their media URI.
    pub fn remember_search_result(&mut self, result: RecentSearchResult) -> bool {
        if self.recent_search_results.first() == Some(&result) {
            return false;
        }
        self.recent_search_results
            .retain(|recent| recent.media_uri != result.media_uri || recent.kind != result.kind);
        self.recent_search_results.insert(0, result);
        self.recent_search_results.truncate(20);
        true
    }

    /// What one volume step moves the volume by, as a fraction of its range.
    pub fn volume_step_fraction(&self) -> f64 {
        f64::from(self.volume_step) / 100.0
    }

    pub fn allows_notifications(&self) -> bool {
        self.application.notifications_enabled
    }

    /// The percent of radio and Auto DJ picks that are the seed's server's own.
    pub fn server_recommendation_share(&self) -> u8 {
        self.application
            .server_recommendation_share
            .unwrap_or_default()
    }

    /// Whether nothing may go online: private mode is on, or the first run's setup is open.
    pub fn private(&self) -> bool {
        self.application.private_mode || self.setup_pending
    }

    pub fn allows_external_metadata_lookup(&self) -> bool {
        self.application.external_metadata_enabled && !self.private()
    }

    /// What artwork reads may use beyond the source: cached and online covers as these
    /// settings allow.
    pub fn artwork_policy(&self) -> artwork::ExternalPolicy {
        artwork::ExternalPolicy::new(
            self.application.external_metadata_enabled,
            self.allows_external_metadata_lookup(),
            self.lookup_policy(),
        )
    }

    /// The cover and artist image providers, in order, with their keys.
    pub fn lookup_policy(&self) -> metadata_lookup::LookupPolicy {
        metadata_lookup::LookupPolicy {
            covers: self.application.cover_providers.clone(),
            artist_images: self.application.artist_image_providers.clone(),
            fanart_api_key: self.application.fanart_api_key.clone(),
        }
    }

    pub fn sanitize(&mut self) {
        self.recent_search_results.truncate(20);
        if ![0, 1, 6, 12, 24].contains(&self.application.release_check_interval_hours) {
            self.application.release_check_interval_hours = default_release_check_interval_hours();
        }
        self.rich_presence.sanitize();
        self.playback.sanitize();
        self.mix.sanitize();
        self.lyrics.sanitize();
        self.application.auto_dj_refill_threshold = self
            .application
            .auto_dj_refill_threshold
            .clamp(MIN_AUTO_DJ_REFILL_THRESHOLD, MAX_AUTO_DJ_REFILL_THRESHOLD);
        if let Some(share) = &mut self.application.server_recommendation_share {
            *share = (*share).min(100);
        }
        self.application.auto_dj_refill_count = self
            .application
            .auto_dj_refill_count
            .clamp(MIN_AUTO_DJ_REFILL_COUNT, MAX_AUTO_DJ_REFILL_COUNT);
        self.volume_step = self.volume_step.clamp(MIN_VOLUME_STEP, MAX_VOLUME_STEP);
        self.lastfm_api_key = self.lastfm_api_key.trim().to_string();
        self.application.fanart_api_key = self.application.fanart_api_key.trim().to_string();
        dedupe(&mut self.application.cover_providers);
        dedupe(&mut self.application.artist_image_providers);
        self.cast_network_interface = self
            .cast_network_interface
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        self.appearance.language = sanitize_language_preference(&self.appearance.language);
        self.release_notification_seen_version = self
            .release_notification_seen_version
            .as_deref()
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .map(str::to_string);
        self.layout.sanitize();
        self.sidebar.sanitize();
        self.right_panel.sanitize();
        self.application.context_menu.sanitize();
        if self.keep_running_after_close {
            self.tray_enabled = true;
        }
        if !self.tray_enabled {
            self.start_minimized = false;
        }
        if let Some((width, height)) = sanitized_window_size(self.window_width, self.window_height)
        {
            self.window_width = Some(width);
            self.window_height = Some(height);
        } else {
            self.window_width = None;
            self.window_height = None;
        }
        sanitize_home_blocks(&mut self.application.home_blocks);
        self.application.home.sanitize();
        sanitize_downloads(&mut self.downloads);
    }

    pub fn library_list(&self, key: LibraryListKey) -> LibraryListSettings {
        self.library_lists
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.settings.clone())
            .unwrap_or_else(|| LibraryListSettings::for_key(key))
    }

    /// The size Home and every list share; none when a page has its own.
    pub fn page_size(&self) -> Option<super::layout::DisplaySize> {
        let size = self.application.home.size;
        LibraryListKey::all()
            .into_iter()
            .all(|key| self.library_list(key).display.size == size)
            .then_some(size)
    }

    pub fn download_rules(&self, source_id: &SourceId) -> DownloadRules {
        self.download_settings(source_id).rules
    }

    pub fn download_directory(&self, source_id: &SourceId) -> Option<PathBuf> {
        self.download_settings(source_id)
            .directory
            .and_then(|directory| directory.native().map(PathBuf::from))
    }

    pub fn download_settings(&self, source_id: &SourceId) -> SourceDownloadSettings {
        self.downloads
            .iter()
            .find(|entry| &entry.source_id == source_id)
            .cloned()
            .unwrap_or_else(|| SourceDownloadSettings::for_source(source_id.clone()))
    }

    pub fn set_download_rules(&mut self, source_id: SourceId, rules: DownloadRules) -> bool {
        self.update_download_settings(source_id, |settings| settings.rules = rules)
    }

    pub fn set_download_quality(
        &mut self,
        source_id: SourceId,
        quality: sources::AudioQuality,
    ) -> bool {
        self.update_download_settings(source_id, |settings| settings.quality = quality)
    }

    /// The quality streams are asked for: the one for mobile data while the network is
    /// metered, else the one set in playback settings.
    pub fn stream_quality(&self, metered: bool) -> library::AudioQuality {
        self.application
            .mobile_data_stream_quality
            .filter(|_| metered)
            .unwrap_or(self.playback.stream_quality)
    }

    /// The most the stream cache may take, in bytes; 0 while it is off.
    pub fn stream_cache_limit(&self) -> u64 {
        let playback = &self.playback;
        if !playback.stream_cache_enabled {
            return 0;
        }
        u64::from(playback.stream_cache_gigabytes) << 30
    }

    /// How many tracks after the playing one the stream cache fetches: the count for mobile
    /// data while the network is metered, three on any other, and none while the cache is
    /// off. Three covers a slow server or a short drop; a trip is what downloads are for.
    pub fn stream_cache_ahead(&self, metered: bool) -> usize {
        if self.stream_cache_limit() == 0 {
            0
        } else if metered {
            self.application.mobile_data_stream_cache_ahead as usize
        } else {
            3
        }
    }

    pub fn set_download_directory(
        &mut self,
        source_id: SourceId,
        directory: Option<PathBuf>,
    ) -> bool {
        self.set_download_location(
            source_id,
            directory.map(crate::downloads::DownloadDirectory::Native),
        )
    }

    pub fn set_download_location(
        &mut self,
        source_id: SourceId,
        directory: Option<crate::downloads::DownloadDirectory>,
    ) -> bool {
        self.update_download_settings(source_id, |settings| settings.directory = directory)
    }

    fn update_download_settings(
        &mut self,
        source_id: SourceId,
        update: impl FnOnce(&mut SourceDownloadSettings),
    ) -> bool {
        let previous = self.download_settings(&source_id);
        let mut next = previous.clone();
        update(&mut next);
        if previous == next {
            return false;
        }
        self.downloads.retain(|entry| entry.source_id != source_id);
        if !next.is_default() {
            self.downloads.push(next);
            self.downloads
                .sort_by(|left, right| left.source_id.cmp(&right.source_id));
        }
        true
    }
}

pub type SettingsHandle = Arc<super::SettingsOwner>;

pub fn default_home_blocks() -> Vec<HomeBlockKind> {
    HomeBlockKind::all().to_vec()
}

fn default_starting_page() -> SidebarRouteItem {
    SidebarRouteItem::Home
}

fn default_release_check_interval_hours() -> u32 {
    6
}

fn default_mobile_data_stream_cache_ahead() -> u32 {
    1
}

fn default_cover_providers() -> Vec<metadata_lookup::CoverProvider> {
    metadata_lookup::CoverProvider::all().into()
}

fn default_artist_image_providers() -> Vec<metadata_lookup::ArtistImageProvider> {
    metadata_lookup::ArtistImageProvider::all().into()
}

/// Keeps the first of each provider.
fn dedupe<T: PartialEq + Copy>(providers: &mut Vec<T>) {
    let mut seen = Vec::with_capacity(providers.len());
    providers.retain(|provider| {
        let first = !seen.contains(provider);
        seen.push(*provider);
        first
    });
}

/// Where the server share's slider is marked, in percent; it moves in fives.
pub const SERVER_RECOMMENDATION_SHARE_MARKS: [u8; 5] = [0, 25, 50, 75, 100];
pub const SERVER_RECOMMENDATION_SHARE_STEP: u8 = 5;
pub const MIN_VOLUME_STEP: u8 = 1;
pub const MAX_VOLUME_STEP: u8 = 20;
pub const DEFAULT_VOLUME_STEP: u8 = 5;

fn default_volume_step() -> u8 {
    DEFAULT_VOLUME_STEP
}

fn default_true() -> bool {
    true
}

fn default_fullscreen_background_blur() -> f64 {
    0.08
}

fn default_fullscreen_pane_box_opacity() -> f64 {
    0.24
}

fn default_fullscreen_auto_hide_seconds() -> f64 {
    4.0
}

fn default_lyrics_panel_visible() -> bool {
    true
}

fn default_auto_dj_refill_threshold() -> u8 {
    DEFAULT_AUTO_DJ_REFILL_THRESHOLD
}

fn default_auto_dj_refill_count() -> u8 {
    DEFAULT_AUTO_DJ_REFILL_COUNT
}

fn sanitize_home_blocks(blocks: &mut Vec<HomeBlockKind>) {
    let mut seen = Vec::new();
    blocks.retain(|block| {
        if seen.contains(block) {
            false
        } else {
            seen.push(*block);
            true
        }
    });
    if blocks.is_empty() {
        *blocks = default_home_blocks();
    }
}

pub(super) fn migrate_library_lists(lists: &mut Vec<LibraryListSettingsEntry>) {
    if lists.is_empty() {
        *lists = default_library_list_settings();
    }
    for key in LibraryListKey::all() {
        if !lists.iter().any(|entry| entry.key == key) {
            lists.push(LibraryListSettingsEntry {
                key,
                settings: LibraryListSettings::for_key(key),
            });
        }
    }
    lists.retain(|entry| LibraryListKey::all().contains(&entry.key));
    lists.sort_by_key(|entry| {
        LibraryListKey::all()
            .iter()
            .position(|key| *key == entry.key)
            .unwrap_or(usize::MAX)
    });
    for entry in lists {
        entry.settings.sanitize(entry.key);
    }
}

fn sanitize_downloads(downloads: &mut Vec<SourceDownloadSettings>) {
    for entry in downloads.iter_mut() {
        if entry
            .directory
            .as_ref()
            .is_some_and(|directory| match directory {
                crate::downloads::DownloadDirectory::Native(path) => path.as_os_str().is_empty(),
                crate::downloads::DownloadDirectory::Document { uri } => uri.is_empty(),
            })
        {
            entry.directory = None;
        }
    }
    downloads.retain(|entry| !entry.is_default());
    downloads.sort_by(|left, right| left.source_id.cmp(&right.source_id));
    downloads.dedup_by(|left, right| left.source_id == right.source_id);
}

#[cfg(test)]
mod tests {
    use crate::settings::SidebarRouteItem;

    use super::{
        ApplicationPreferences, PlayerDisplayPreferences, RecentSearchKind, RecentSearchResult,
        Settings,
    };

    #[test]
    fn recent_search_results_keep_exact_items_in_recency_order_and_round_trip() {
        let mut settings = Settings::default();
        let artist = RecentSearchResult {
            kind: RecentSearchKind::Artist,
            media_uri: "provider://one/artist/1".into(),
            title: "Björk".into(),
            subtitle: String::new(),
            artwork_binding: None,
        };
        let album = RecentSearchResult {
            kind: RecentSearchKind::Album,
            media_uri: "provider://one/album/1".into(),
            ..artist.clone()
        };
        let other_source = RecentSearchResult {
            media_uri: "provider://two/artist/1".into(),
            ..artist.clone()
        };
        assert!(settings.remember_search_result(artist.clone()));
        assert!(!settings.remember_search_result(artist.clone()));
        settings.remember_search_result(album.clone());
        settings.remember_search_result(other_source.clone());
        settings.remember_search_result(artist.clone());
        assert_eq!(
            settings.recent_search_results,
            [artist.clone(), other_source, album]
        );
        for index in 0..25 {
            settings.remember_search_result(RecentSearchResult {
                kind: RecentSearchKind::Track,
                media_uri: format!("provider://one/track/{index}"),
                ..artist.clone()
            });
        }
        assert_eq!(settings.recent_search_results.len(), 20);
        assert_eq!(
            settings.recent_search_results.first().unwrap().media_uri,
            "provider://one/track/24"
        );
        assert_eq!(
            settings.recent_search_results.last().unwrap().media_uri,
            "provider://one/track/5"
        );
        let restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(
            restored.recent_search_results,
            settings.recent_search_results
        );
        let mut saved = serde_json::to_value(settings).unwrap();
        saved
            .as_object_mut()
            .unwrap()
            .remove("recent_search_results");
        saved
            .as_object_mut()
            .unwrap()
            .insert("recent_searches".into(), serde_json::json!(["old query"]));
        assert!(
            serde_json::from_value::<Settings>(saved)
                .unwrap()
                .recent_search_results
                .is_empty()
        );
    }

    #[test]
    fn fullscreen_display_defaults_and_choices_survive_settings_reload() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        for key in [
            "fullscreen_lyrics_visible",
            "fullscreen_visualizer_visible",
            "fullscreen_dynamic_background",
            "fullscreen_background_image",
        ] {
            old.as_object_mut().unwrap().remove(key);
        }
        let restored: Settings = serde_json::from_value(old).unwrap();
        assert!(restored.player_display.fullscreen_lyrics_visible);
        assert!(!restored.player_display.fullscreen_visualizer_visible);
        assert!(restored.player_display.fullscreen_dynamic_background);
        for choice in 0..16 {
            let settings = Settings {
                player_display: PlayerDisplayPreferences {
                    fullscreen_lyrics_visible: choice & 1 != 0,
                    fullscreen_visualizer_visible: choice & 2 != 0,
                    fullscreen_dynamic_background: choice & 4 != 0,
                    fullscreen_background_image: choice & 8 != 0,
                    ..Default::default()
                },
                ..Settings::default()
            };
            let restored: Settings =
                serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(
                (
                    restored.player_display.fullscreen_lyrics_visible,
                    restored.player_display.fullscreen_visualizer_visible,
                    restored.player_display.fullscreen_dynamic_background,
                    restored.player_display.fullscreen_background_image
                ),
                (
                    settings.player_display.fullscreen_lyrics_visible,
                    settings.player_display.fullscreen_visualizer_visible,
                    settings.player_display.fullscreen_dynamic_background,
                    settings.player_display.fullscreen_background_image
                )
            );
        }
    }

    #[test]
    fn general_preferences_default_for_existing_settings_and_round_trip_choices() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        saved
            .as_object_mut()
            .unwrap()
            .remove("release_check_interval_hours");
        saved.as_object_mut().unwrap().remove("starting_page");
        let previous: Settings = serde_json::from_value(saved).unwrap();
        assert_eq!(previous.application.release_check_interval_hours, 6);
        assert_eq!(previous.application.starting_page, SidebarRouteItem::Home);

        for page in SidebarRouteItem::all() {
            let mut settings = Settings::default();
            settings.application.starting_page = page;
            settings.sanitize();
            let saved = serde_json::to_vec(&settings).unwrap();
            let restored: Settings = serde_json::from_slice(&saved).unwrap();
            assert_eq!(restored.application.starting_page, page);
        }

        for hours in [0, 1, 6, 12, 24] {
            let mut settings = Settings {
                application: ApplicationPreferences {
                    release_check_interval_hours: hours,
                    ..Default::default()
                },
                ..Settings::default()
            };
            settings.sanitize();
            let saved = serde_json::to_vec(&settings).unwrap();
            let restored: Settings = serde_json::from_slice(&saved).unwrap();
            assert_eq!(restored.application.release_check_interval_hours, hours);
        }
    }
}
