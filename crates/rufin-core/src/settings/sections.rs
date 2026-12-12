//! The settings sections a Reset puts back to their defaults, on every client.

use serde::{Deserialize, Serialize};

use super::{
    Committed, LibraryListKey, LibraryListSettings, SettingsError, SettingsOwner, StoredSettings,
    app::Settings,
};

/// A group of settings shown together, with one Reset.
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    /// The fullscreen player's views and background.
    FullscreenLayout,
    /// How lyrics read and look: readings, karaoke, highlight colour and fonts.
    LyricsDisplay,
    /// The visualizer's analysis, look and motion; saved presets stay.
    VisualizerAppearance,
    /// The sidebar's routes, their order, and Saved.
    SidebarItems,
    /// Home's blocks, their order, and each block's items and rows.
    HomeBlocks,
    /// The entries of item menus.
    ItemMenus,
    CoverProviders,
    ArtistImageProviders,
    LyricsProviders,
    AutoDj,
    /// What the Listening overview shows; when it opens stays.
    ActivityOverviewDisplay,
    /// Which covers the library shows.
    Behavior,
    /// How the library reads sort tags and grouping; a changed grouping groups the file
    /// sources' tracks again.
    LibraryReading,
}

macro_rules! restore {
    ($target:ident, $defaults:ident, $($($path:ident).+),+ $(,)?) => {
        {
            $( $target.$($path).+ = $defaults.$($path).+.clone(); )+
        }
    };
}

impl Settings {
    pub fn reset_section(&mut self, section: SettingsSection) {
        let defaults = Settings::default();
        match section {
            SettingsSection::FullscreenLayout => restore!(
                self,
                defaults,
                player_display.fullscreen_dynamic_background,
                player_display.fullscreen_background_image,
                player_display.fullscreen_background_blur,
                player_display.fullscreen_pane_boxes,
                player_display.fullscreen_pane_box_opacity,
                player_display.fullscreen_auto_hide,
                player_display.fullscreen_auto_hide_seconds,
                player_display.fullscreen_lyrics_visible,
                player_display.fullscreen_current_lyrics_line_visible,
                player_display.fullscreen_visualizer_visible,
                player_display.fullscreen_lyrics_under_cover,
            ),
            SettingsSection::LyricsDisplay => restore!(
                self,
                defaults,
                lyrics.preferences.translations,
                lyrics.preferences.preferred_translation_language,
                lyrics.preferences.show_furigana,
                lyrics.preferences.show_romanization,
                lyrics.preferences.karaoke_mode,
                lyrics.preferences.lyrics_highlight_color,
                lyrics.preferences.lyrics_font_family,
                lyrics.preferences.lyrics_font_size,
                lyrics.preferences.fullscreen_lyrics_font_family,
                lyrics.preferences.fullscreen_lyrics_font_size,
                lyrics.preferences.lyrics_alignment,
                lyrics.preferences.inactive_lyrics_opacity,
                lyrics.preferences.inactive_lyrics_scale,
                lyrics.preferences.lyrics_line_spacing,
            ),
            SettingsSection::VisualizerAppearance => restore!(
                self,
                defaults,
                visualizer.appearance,
                visualizer.fps_limit,
                playback.visualizer_fft_size,
                playback.visualizer_ignore_volume,
            ),
            SettingsSection::SidebarItems => {
                restore!(self, defaults, sidebar.route_items, sidebar.pins_visible)
            }
            SettingsSection::HomeBlocks => restore!(
                self,
                defaults,
                application.home_blocks,
                application.home.blocks,
            ),
            SettingsSection::ItemMenus => restore!(self, defaults, application.context_menu),
            SettingsSection::CoverProviders => {
                restore!(self, defaults, application.cover_providers)
            }
            SettingsSection::ArtistImageProviders => {
                restore!(self, defaults, application.artist_image_providers)
            }
            SettingsSection::LyricsProviders => {
                restore!(self, defaults, lyrics.preferences.external_lyrics_providers)
            }
            SettingsSection::AutoDj => restore!(
                self,
                defaults,
                application.server_recommendation_share,
                application.auto_dj_similar_artists,
                application.auto_dj_same_artist,
                application.auto_dj_skip_low_rated,
                application.auto_dj_steady_tempo,
                application.auto_dj_refill_threshold,
                application.auto_dj_refill_count,
            ),
            SettingsSection::Behavior => restore!(
                self,
                defaults,
                application.fit_covers,
                application.prefer_distinct_track_covers,
            ),
            SettingsSection::LibraryReading => restore!(
                self,
                defaults,
                application.use_sort_tags,
                application.folder_albums,
                application.split_featured_artists,
            ),
            SettingsSection::ActivityOverviewDisplay => restore!(
                self,
                defaults,
                application.activity_overview.autoplay_first_track,
                application.activity_overview.dynamic_background,
                application.activity_overview.background_image,
                application.activity_overview.tracks,
                application.activity_overview.artists,
                application.activity_overview.albums,
                application.activity_overview.genres,
                application.activity_overview.result_count,
                application.activity_overview.show_comparison,
                application.activity_overview.show_rufin_in_headline,
            ),
        }
    }
}

impl StoredSettings {
    /// Whether a Reset of `section` would change nothing; its Reset shows only otherwise. The
    /// reset settles as a commit does, so a default that follows the sources compares equal.
    pub fn section_is_default(&self, section: SettingsSection) -> bool {
        let mut reset = self.clone();
        reset.ui.reset_section(section);
        reset.ui.sanitize();
        reset.settle_server_recommendations();
        reset.ui == self.ui
    }

    /// The server share a reset leaves, which follows the configured sources.
    pub fn default_server_recommendation_share(&self) -> u8 {
        let mut reset = self.clone();
        reset.ui.application.server_recommendation_share = None;
        reset.settle_server_recommendations();
        reset.ui.server_recommendation_share()
    }
}

impl Committed {
    pub fn section_is_default(&self, section: SettingsSection) -> bool {
        self.0.section_is_default(section)
    }

    pub fn default_server_recommendation_share(&self) -> u8 {
        self.0.default_server_recommendation_share()
    }
}

impl LibraryListSettings {
    /// Puts the list's layout, display and fields back; its sort is the toolbar's and stays.
    pub fn reset_display(&mut self, key: LibraryListKey) {
        *self = Self {
            sort_key: self.sort_key.clone(),
            descending: self.descending,
            ..Self::for_key(key)
        };
    }

    /// Whether `reset_display` would change nothing.
    pub fn display_is_default(&self, key: LibraryListKey) -> bool {
        let mut reset = self.clone();
        reset.reset_display(key);
        reset == *self
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn reset_settings_section(&self, section: SettingsSection) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.reset_section(section);
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn settings_section_is_default(&self, section: SettingsSection) -> bool {
        self.file.load().section_is_default(section)
    }

    pub fn default_server_recommendation_share(&self) -> u8 {
        self.file.load().default_server_recommendation_share()
    }
}
