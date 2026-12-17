use super::{
    SettingsOwner,
    visualizer::{self, PreferenceIndex},
};
use playback::{
    AudioQuality, LoudnessNormalization, LoudnessNormalizationScope, PlaybackSettings,
    PlaybackTransitionMode, VolumeScale,
};

#[cfg_attr(feature = "bindings", derive(uniffi::Error))]
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("{reason}")]
    Message { reason: String },
}

impl From<String> for SettingsError {
    fn from(message: String) -> Self {
        Self::Message { reason: message }
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
#[derive(Clone, Debug)]
pub struct PlayerPreferences {
    pub application: super::ApplicationPreferences,
    pub playback: PlaybackSettings,
    pub lyrics: lyrics::UserPreferences,
    pub visualizer: visualizer::VisualizerSettings,
    pub visualizer_save_target: Option<PreferenceIndex>,
    pub display: super::PlayerDisplayPreferences,
    pub right_panel: super::right_panel::RightPanelSettings,
}

impl From<&super::app::Settings> for PlayerPreferences {
    fn from(ui: &super::app::Settings) -> Self {
        let mut visualizer = ui.visualizer.clone();
        visualizer.selected_preset = visualizer.selected_preset();
        Self {
            application: ui.application.clone(),
            playback: ui.playback.clone(),
            lyrics: ui.lyrics.preferences.clone(),
            visualizer,
            visualizer_save_target: ui.visualizer.save_target(),
            display: ui.player_display.clone(),
            right_panel: ui.right_panel.clone(),
        }
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PlayerPreferenceOptions {
    pub lyrics_scroll_pause_millis: u64,
    pub visualizer_stale_micros: u64,
    pub default_crossfade_seconds: u8,
    pub min_crossfade_seconds: u8,
    pub max_crossfade_seconds: u8,
    pub crossfade_marks: Vec<f64>,
    pub default_playback_rate: f64,
    pub min_playback_rate: f64,
    pub max_playback_rate: f64,
    pub playback_rate_marks: Vec<f64>,
    pub default_ebu_r128_target_lufs: f64,
    pub min_ebu_r128_target_lufs: f64,
    pub max_ebu_r128_target_lufs: f64,
    pub ebu_r128_target_marks: Vec<f64>,
    /// What each visualizer slider resets to.
    pub default_visualizer_appearance: visualizer::VisualizerAppearance,
    pub default_visualizer_fps_limit: u32,
    /// What the fullscreen background blur and box opacity sliders reset to.
    pub default_display: super::PlayerDisplayPreferences,
    /// The lyrics font size an unset size shows, and what its slider resets to.
    pub default_lyrics_font_size: u16,
    pub min_lyrics_font_size: u16,
    pub max_lyrics_font_size: u16,
    /// What each lyrics display slider resets to.
    pub default_lyrics: lyrics::UserPreferences,
    pub min_inactive_lyrics_scale: f64,
    pub max_inactive_lyrics_scale: f64,
    pub min_lyrics_line_spacing: u16,
    pub max_lyrics_line_spacing: u16,
    pub min_auto_dj_refill_threshold: u8,
    pub max_auto_dj_refill_threshold: u8,
    pub min_auto_dj_refill_count: u8,
    pub max_auto_dj_refill_count: u8,
    pub server_recommendation_share_marks: Vec<f64>,
    pub server_recommendation_share_step: f64,
}

/// Which playback preference rows show, on every client's playback page and player settings.
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlaybackRows {
    /// Crossfade duration and Skip same-album crossfade: while tracks crossfade.
    pub crossfade: bool,
    /// Skip silence between tracks: unless the overlap is fitted to each track's sound, which
    /// leaves the silence out itself.
    pub skip_silence: bool,
    /// Normalization scope: while loudness is normalized.
    pub normalization_scope: bool,
    /// Target loudness: while normalization is EBU R128.
    pub target_loudness: bool,
    /// Why speed, loudness normalization, the equalizer and effects, and the fade on play
    /// and pause are off, their settings kept; None while they apply. Crossfade is not among
    /// them: a bit-perfect output plays two tracks of one format over each other.
    pub processing_off: Option<String>,
}

/// Why the equalizer and the rest of the audio processing are off: the output takes every
/// sample unchanged.
pub(crate) const BIT_PERFECT_PROCESSING_OFF: &str =
    localization::msgid("Audio processing is off during bit-perfect playback");

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn playback_rows(playback: PlaybackSettings) -> PlaybackRows {
    PlaybackRows {
        crossfade: playback.transition_mode != PlaybackTransitionMode::Off,
        skip_silence: playback.transition_mode != PlaybackTransitionMode::Adaptive,
        normalization_scope: playback.loudness_normalization != LoudnessNormalization::Off,
        target_loudness: playback.loudness_normalization == LoudnessNormalization::EbuR128,
        processing_off: playback
            .bit_perfect()
            .then(|| localization::tr(BIT_PERFECT_PROCESSING_OFF)),
    }
}

/// The words of the crossfade settings.
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TransitionTexts {
    pub title: String,
    pub off: String,
    pub fixed: String,
    pub adaptive: String,
    /// The tip beside the choice: the name of its button, what each behavior does in the
    /// order of the choice, and what holds whichever one fades.
    pub tip_label: String,
    pub tip: Vec<TransitionTip>,
    pub tip_note: String,
    /// The seconds setting: how long tracks overlap, and the longest they do while the
    /// overlap is fitted to them.
    pub seconds_title: String,
    pub skip_silence_title: String,
    pub skip_silence_subtitle: String,
}

/// One crossfade behavior in the tip: its name as the choice shows it, and what it does.
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TransitionTip {
    pub name: String,
    pub text: String,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn transition_texts(mode: PlaybackTransitionMode) -> TransitionTexts {
    use localization::tr;
    let (off, fixed, adaptive) = (tr("Off"), tr("Fixed"), tr("Adaptive"));
    let tip = [
        (
            &off,
            tr("Each track plays to its end, then the next one starts."),
        ),
        (
            &fixed,
            tr("Each track fades into the next over the duration you set."),
        ),
        (
            &adaptive,
            tr(
                "Each fade follows the music. The next track comes in where the current one drops under its usual loudness, and the current one fades out under it. An ending that runs longer than the longest crossfade is cut short. A sudden ending is not faded, and tracks that run into each other stay joined. Tracks that are not analyzed yet use the fixed fade.",
            ),
        ),
    ]
    .map(|(name, text)| TransitionTip {
        name: name.clone(),
        text,
    })
    .into();
    TransitionTexts {
        title: tr("Crossfade behavior"),
        off,
        fixed,
        adaptive,
        tip_label: tr("About crossfade behavior"),
        tip,
        tip_note: tr(
            "While crossfade is on, skipping to another track fades too. On a bit-perfect output, only tracks of the same format fade into each other.",
        ),
        seconds_title: if mode == PlaybackTransitionMode::Adaptive {
            tr("Longest crossfade")
        } else {
            tr("Crossfade duration")
        },
        skip_silence_title: tr("Skip silence between tracks"),
        skip_silence_subtitle: tr(
            "Leave out the silence before and after each track's sound; albums keep their own pauses",
        ),
    }
}

/// The words of the audio analysis settings, and of the question a client asks when a setting
/// that uses a measurement turns on while analysis is off.
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AnalysisTexts {
    pub title: String,
    pub subtitle: String,
    pub off: String,
    pub as_you_play: String,
    pub as_you_play_subtitle: String,
    pub whole_library: String,
    pub whole_library_subtitle: String,
    /// Android: the switch under the whole-library form that waits for the charger.
    pub charging_title: String,
    pub charging_subtitle: String,
    pub heading: String,
    pub body: String,
    pub confirm: String,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn analysis_texts() -> AnalysisTexts {
    use localization::tr;
    AnalysisTexts {
        title: tr("Audio analysis"),
        subtitle: tr(
            "Loudness, tempo and the seekbar waveform are measured from each track's audio",
        ),
        off: tr("Off"),
        as_you_play: tr("As you play"),
        as_you_play_subtitle: tr("Measures the playing track and the next few"),
        whole_library: tr("Whole library"),
        whole_library_subtitle: tr(
            "Measures every track in the background. This can use significant CPU, battery, and network bandwidth for a long time",
        ),
        charging_title: tr("Analyze only while charging"),
        charging_subtitle: tr("The whole-library analysis waits while the device runs on battery"),
        heading: tr("Turn On Audio Analysis?"),
        body: tr(
            "This uses what Rufin measures from each track's audio: loudness, tempo, the seekbar waveform and whether the file decodes whole.",
        ),
        confirm: tr("Turn On"),
    }
}

/// What the Bit-perfect row beside the output choice shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BitPerfectChoice {
    /// The selected output can't be held, nor can any other: no row.
    Hidden,
    /// System default while a device could be held: bit-perfect playback needs it chosen.
    ChooseDevice,
    /// The selected output's switch, off, before its setup: turning it on opens the setup.
    NotSetUp,
    /// The selected output's switch, off.
    Off,
    /// The selected output's switch, on, also while Rufin can't hold it: it can be turned off.
    On,
}

pub fn bit_perfect_choice(
    playback: &PlaybackSettings,
    outputs: &[playback::AudioOutput],
) -> BitPerfectChoice {
    let mut holdable = outputs.iter().filter(|output| output.holdable);
    match &playback.audio_output {
        None if holdable.next().is_some() => BitPerfectChoice::ChooseDevice,
        Some(_) if playback.bit_perfect() => BitPerfectChoice::On,
        Some(selected) if holdable.any(|output| output.id == *selected) => {
            if playback.bit_perfect_set_up(selected) {
                BitPerfectChoice::Off
            } else {
                BitPerfectChoice::NotSetUp
            }
        }
        _ => BitPerfectChoice::Hidden,
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    /// The renderers added by address, as the user typed them, in their order.
    pub fn set_cast_renderers(&self, entries: Vec<String>) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            let mut kept = Vec::new();
            for entry in entries.into_iter().map(|entry| entry.trim().to_string()) {
                if !entry.is_empty() && !kept.contains(&entry) {
                    kept.push(entry);
                }
            }
            ui.cast_renderers = kept;
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn set_cast_network_interface(&self, value: Option<String>) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.cast_network_interface = value;
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn player_preference_options(&self) -> PlayerPreferenceOptions {
        PlayerPreferenceOptions {
            lyrics_scroll_pause_millis: lyrics::LYRICS_USER_SCROLL_PAUSE_MS,
            visualizer_stale_micros: visualizer::VISUALIZER_STALE_MICROS as u64,
            default_crossfade_seconds: playback::DEFAULT_CROSSFADE_SECONDS,
            min_crossfade_seconds: playback::MIN_CROSSFADE_SECONDS,
            max_crossfade_seconds: playback::MAX_CROSSFADE_SECONDS,
            crossfade_marks: playback::CROSSFADE_MARKS.to_vec(),
            default_playback_rate: playback::DEFAULT_PLAYBACK_RATE,
            min_playback_rate: playback::MIN_PLAYBACK_RATE,
            max_playback_rate: playback::MAX_PLAYBACK_RATE,
            playback_rate_marks: playback::PLAYBACK_RATE_MARKS.to_vec(),
            default_ebu_r128_target_lufs: playback::DEFAULT_EBU_R128_TARGET_LUFS,
            min_ebu_r128_target_lufs: playback::MIN_EBU_R128_TARGET_LUFS,
            max_ebu_r128_target_lufs: playback::MAX_EBU_R128_TARGET_LUFS,
            ebu_r128_target_marks: playback::EBU_R128_TARGET_MARKS.to_vec(),
            default_visualizer_appearance: visualizer::VisualizerAppearance::default(),
            default_visualizer_fps_limit: visualizer::VisualizerSettings::default().fps_limit,
            default_display: super::PlayerDisplayPreferences::default(),
            default_lyrics_font_size: lyrics::DEFAULT_LYRICS_FONT_SIZE,
            min_lyrics_font_size: *lyrics::LYRICS_FONT_SIZES.start(),
            max_lyrics_font_size: *lyrics::LYRICS_FONT_SIZES.end(),
            default_lyrics: lyrics::UserPreferences::default(),
            min_inactive_lyrics_scale: *lyrics::INACTIVE_LYRICS_SCALES.start(),
            max_inactive_lyrics_scale: *lyrics::INACTIVE_LYRICS_SCALES.end(),
            min_lyrics_line_spacing: *lyrics::LYRICS_LINE_SPACINGS.start(),
            max_lyrics_line_spacing: *lyrics::LYRICS_LINE_SPACINGS.end(),
            min_auto_dj_refill_threshold: playback::MIN_AUTO_DJ_REFILL_THRESHOLD,
            max_auto_dj_refill_threshold: playback::MAX_AUTO_DJ_REFILL_THRESHOLD,
            min_auto_dj_refill_count: playback::MIN_AUTO_DJ_REFILL_COUNT,
            max_auto_dj_refill_count: playback::MAX_AUTO_DJ_REFILL_COUNT,
            server_recommendation_share_marks: super::app::SERVER_RECOMMENDATION_SHARE_MARKS
                .map(f64::from)
                .to_vec(),
            server_recommendation_share_step: f64::from(
                super::app::SERVER_RECOMMENDATION_SHARE_STEP,
            ),
        }
    }

    pub fn set_volume_scale(&self, value: VolumeScale) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.playback.set_volume_scale_preserving_gain(value);
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn set_right_panel_combined(&self, value: bool) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.right_panel.combined = value;
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn set_visualizer_appearance(
        &self,
        mut value: visualizer::VisualizerAppearance,
    ) -> Result<(), SettingsError> {
        value.normalize_analysis();
        self.update_preferences(move |ui| {
            ui.visualizer.appearance = value;
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn set_visualizer_frame_limit(&self, value: u32) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.visualizer.fps_limit = value;
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn update_visualizer_preset(
        &self,
        slot: PreferenceIndex,
        save: bool,
    ) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            if save {
                ui.visualizer.save_preset(slot);
            } else {
                ui.visualizer.select_preset(slot);
            }
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn save_visualizer_preset(&self, name: String) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.visualizer.save_preset_as(name.trim().to_owned());
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn rename_visualizer_preset(
        &self,
        slot: PreferenceIndex,
        name: String,
    ) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.visualizer.rename_preset(slot, name.trim().to_owned());
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn delete_visualizer_preset(&self, slot: PreferenceIndex) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.visualizer.delete_preset(slot);
            Ok(())
        })
        .map_err(Into::into)
    }

    pub fn export_visualizer_preset(&self) -> String {
        self.load().visualizer.current_preset().to_json()
    }

    pub fn import_visualizer_preset(&self, text: String) -> Result<(), SettingsError> {
        let preset = visualizer::VisualizerPreset::from_json(&text)
            .ok_or_else(|| SettingsError::from(localization::tr("Not valid")))?;
        self.update_preferences(move |ui| {
            ui.visualizer.import_preset(preset);
            Ok(())
        })
        .map_err(Into::into)
    }
}

macro_rules! preference_target {
    ($ui:ident ($($path:ident).+)) => { $ui.$($path).+ };
}

macro_rules! native_preference_setters {
    ([$ui:ident $path:tt $after:block]
        $( $(#[$attribute:meta])* $field:ident: $ty:ty = $default:expr $(=> $setter:ident)?; )*) => {
        #[cfg_attr(feature = "bindings", uniffi::export)]
        impl SettingsOwner {
            $($(pub fn $setter(&self, value: $ty) -> Result<(), SettingsError> {
                self.update_preferences(move |$ui| {
                    (preference_target!($ui $path)).$field = value;
                    $after;
                    Ok(())
                }).map_err(Into::into)
            })?)*
        }
    };
    ([$($args:tt)*] direct { $($direct:tt)* } migrated { $($migrated:tt)* }) => {
        native_preference_setters! { [$($args)*] $($direct)* $($migrated)* }
    };
}

pub use lyrics::{ExternalLyricsProvider, LyricsAlignment, LyricsTranslations};
use visualizer::{
    VisualizerColors, VisualizerFrequencyScale, VisualizerStyle, VisualizerWeighting,
};
playback::playback_preference_fields!(native_preference_setters, ui, (playback), {});
lyrics::lyrics_preference_fields!(native_preference_setters, ui, (lyrics.preferences), {});
visualizer::visualizer_preference_fields!(
    native_preference_setters,
    ui,
    (visualizer.appearance),
    {
        ui.visualizer.appearance.normalize_analysis();
    }
);
