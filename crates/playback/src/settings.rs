pub use library::AudioQuality;
use serde::{Deserialize, Serialize};

pub const DEFAULT_EBU_R128_TARGET_LUFS: f64 = -23.0;
pub const MIN_EBU_R128_TARGET_LUFS: f64 = -48.0;
pub const MAX_EBU_R128_TARGET_LUFS: f64 = 0.0;
/// Labelled stops of each slider, shown under it by every client.
pub const EBU_R128_TARGET_MARKS: [f64; 7] = [-48.0, -36.0, -30.0, -23.0, -18.0, -12.0, 0.0];
pub const DEFAULT_CROSSFADE_SECONDS: u8 = 6;
pub const MIN_CROSSFADE_SECONDS: u8 = 1;
pub const MAX_CROSSFADE_SECONDS: u8 = 30;
pub const CROSSFADE_MARKS: [f64; 7] = [1.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0];
pub const MIN_PLAYBACK_RATE: f64 = 0.5;
pub const MAX_PLAYBACK_RATE: f64 = 2.0;
pub const DEFAULT_PLAYBACK_RATE: f64 = 1.0;
pub const PLAYBACK_RATE_MARKS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
pub const DEFAULT_AUTO_DJ_REFILL_THRESHOLD: u8 = 1;
pub const MIN_AUTO_DJ_REFILL_THRESHOLD: u8 = 1;
pub const MAX_AUTO_DJ_REFILL_THRESHOLD: u8 = 10;
pub const DEFAULT_AUTO_DJ_REFILL_COUNT: u8 = 5;
pub const MIN_AUTO_DJ_REFILL_COUNT: u8 = 1;
pub const MAX_AUTO_DJ_REFILL_COUNT: u8 = 20;
const PERCEPTUAL_DB_RANGE: f64 = 50.0;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum PlaybackTransitionMode {
    /// Tracks follow each other without an overlap.
    #[default]
    #[serde(alias = "Gapless", alias = "Default")]
    Off,
    /// Each track overlaps the next for the seconds set.
    #[serde(alias = "Crossfade")]
    Fixed,
    /// The overlap follows how one track ends and the next begins, up to the seconds set.
    Adaptive,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LoudnessNormalization {
    Off,
    #[default]
    ReplayGain,
    EbuR128,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LoudnessNormalizationScope {
    Track,
    #[default]
    Album,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum VolumeScale {
    #[default]
    Perceptual,
    Linear,
}

impl VolumeScale {
    pub fn gain(self, position: f64) -> f64 {
        let position = sanitize_volume(position);
        match self {
            Self::Perceptual if position == 0.0 => 0.0,
            Self::Perceptual => 10_f64.powf(PERCEPTUAL_DB_RANGE * (position - 1.0) / 20.0),
            Self::Linear => position,
        }
    }

    pub fn position_for_gain(self, gain: f64) -> f64 {
        let gain = sanitize_volume(gain);
        match self {
            Self::Perceptual if gain <= perceptual_gain_floor() => 0.0,
            Self::Perceptual => sanitize_volume(1.0 + 20.0 * gain.log10() / PERCEPTUAL_DB_RANGE),
            Self::Linear => gain,
        }
    }
}

fn perceptual_gain_floor() -> f64 {
    10_f64.powf(-PERCEPTUAL_DB_RANGE / 20.0)
}

#[macro_export]
macro_rules! playback_preference_fields {
    ($callback:ident $(, $args:tt)*) => {
        $callback! { [$($args)*]
            direct {
                #[serde(default)]
                transition_mode: PlaybackTransitionMode = PlaybackTransitionMode::Off => set_transition_mode;
                /// How long tracks overlap; the longest overlap while the mode is Adaptive.
                #[serde(default = "default_crossfade_seconds")]
                crossfade_seconds: u8 = DEFAULT_CROSSFADE_SECONDS => set_crossfade_seconds;
                #[serde(default)]
                skip_same_album_crossfade: bool = false => set_skip_same_album_crossfade;
                /// The silence a file holds before and after its sound is not played between
                /// tracks. Tracks of one album keep it.
                #[serde(default)]
                skip_silence_between_tracks: bool = false => set_skip_silence_between_tracks;
                #[serde(default = "default_true")]
                audio_fade_on_status_change: bool = true => set_audio_fade_on_status_change;
                #[serde(default = "default_true")]
                skip_unplayable_tracks: bool = true => set_skip_unplayable_tracks;
                #[serde(default)]
                stream_quality: AudioQuality = AudioQuality::Original => set_stream_quality;
                /// Whether tracks are fetched ahead and kept for the next time.
                #[serde(default = "default_true")]
                stream_cache_enabled: bool = true => set_stream_cache_enabled;
                /// How many gigabytes the stream cache may take.
                #[serde(default = "default_stream_cache_gigabytes")]
                stream_cache_gigabytes: u32 = default_stream_cache_gigabytes() => set_stream_cache_gigabytes;
                /// A source reached at its local address is left out of the stream cache.
                #[serde(default = "default_true")]
                stream_cache_skips_local: bool = true => set_stream_cache_skips_local;
                #[serde(default)]
                audio_output: Option<String> = None;
                /// The outputs Rufin holds for itself, each taking every stream unchanged.
                #[serde(default)]
                bit_perfect_outputs: Vec<String> = Vec::new();
                /// How each held output plays where it doesn't play as its device offers.
                #[serde(default)]
                bit_perfect_options: Vec<BitPerfectOptions> = Vec::new();
                /// This device's kernel keeps a USB output from switching to its full mode.
                #[serde(default)]
                full_mode_blocked: bool = false;
                #[serde(default = "default_playback_rate")]
                playback_rate: f64 = DEFAULT_PLAYBACK_RATE => set_playback_rate;
                #[serde(default = "default_true")]
                preserve_pitch: bool = true => set_preserve_pitch;
                #[serde(default)]
                muted: bool = false;
                #[serde(default = "default_true")]
                visualizer_ignore_volume: bool = true => set_visualizer_ignore_volume;
                #[serde(default = "default_visualizer_fft_size")]
                visualizer_fft_size: u32 = default_visualizer_fft_size() => set_visualizer_fft_size;
                /// Videos are offered: their marks, the Video toggle and pairing.
                #[serde(default = "default_true")]
                show_video: bool = true => set_show_video;
                /// The Video toggle: every track with a video plays it, a video with its
                /// picture and a track with a paired video as that video.
                #[serde(default = "default_true")]
                video_mode: bool = true => set_video_mode;
                /// The picture plays in the right sidebar, where the visualizer is.
                #[serde(default)]
                video_in_sidebar: bool = false => set_video_in_sidebar;
                /// A track's synced lyrics show as the line on its picture.
                #[serde(default = "default_true")]
                lyrics_on_video: bool = true => set_lyrics_on_video;
                /// A video plays its subtitle track in this language, as the file names
                /// languages; with none it plays no subtitle track by itself.
                #[serde(default)]
                subtitle_language: String = String::new() => set_subtitle_language;
            }
            migrated {
                loudness_normalization: LoudnessNormalization = LoudnessNormalization::ReplayGain => set_loudness_normalization;
                loudness_normalization_scope: LoudnessNormalizationScope = LoudnessNormalizationScope::Album => set_loudness_normalization_scope;
                ebu_r128_target_lufs: f64 = DEFAULT_EBU_R128_TARGET_LUFS => set_ebu_r128_target_lufs;
                volume: f64 = default_volume();
                volume_scale: VolumeScale = VolumeScale::Perceptual;
            }
        }
    };
}

macro_rules! define_playback_preferences {
    ([] direct { $( $(#[$attribute:meta])* $field:ident: $ty:ty = $default:expr $(=> $setter:ident)?; )* }
        migrated { $( $legacy:ident: $legacy_ty:ty = $legacy_default:expr $(=> $legacy_setter:ident)?; )* }) => {
        #[derive(Clone, Debug, PartialEq, Serialize)]
        #[cfg_attr(feature = "bindings", derive(uniffi::Record))]
        pub struct PlaybackSettings {
            $($(#[$attribute])* pub $field: $ty,)*
            $(pub $legacy: $legacy_ty,)*
        }

        #[derive(Deserialize)]
        struct SavedPlaybackSettings {
            $($(#[$attribute])* $field: $ty,)*
            #[serde(default)]
            loudness_normalization: Option<String>,
            #[serde(default)]
            loudness_normalization_scope: Option<LoudnessNormalizationScope>,
            #[serde(default)]
            ebu_r128_target_lufs: Option<f64>,
            #[serde(default, rename = "replay_gain")]
            legacy_replay_gain: Option<LoudnessNormalizationScope>,
            #[serde(default = "default_volume")]
            volume: f64,
            #[serde(default)]
            volume_scale: Option<VolumeScale>,
        }

        impl<'de> Deserialize<'de> for PlaybackSettings {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where D: serde::Deserializer<'de> {
                let saved = SavedPlaybackSettings::deserialize(deserializer)?;
                let (volume, volume_scale) = match saved.volume_scale {
                    Some(scale) => (saved.volume, scale),
                    None => (
                        VolumeScale::Perceptual.position_for_gain(sanitize_volume(saved.volume)),
                        VolumeScale::Perceptual,
                    ),
                };
                let (loudness_normalization, loudness_normalization_scope) = restore_loudness_settings(
                    saved.loudness_normalization.as_deref(),
                    saved.loudness_normalization_scope,
                    saved.legacy_replay_gain,
                );
                Ok(Self {
                    $($field: saved.$field,)*
                    loudness_normalization,
                    loudness_normalization_scope,
                    ebu_r128_target_lufs: saved.ebu_r128_target_lufs.unwrap_or(DEFAULT_EBU_R128_TARGET_LUFS),
                    volume,
                    volume_scale,
                })
            }
        }

        impl Default for PlaybackSettings {
            fn default() -> Self {
                Self { $($field: $default,)* $($legacy: $legacy_default,)* }
            }
        }
    };
}
playback_preference_fields!(define_playback_preferences);

/// How one held output plays.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct BitPerfectOptions {
    pub output: String,
    /// Rates it doesn't play: a track at one plays at the nearest higher whole multiple kept,
    /// else the highest kept. A rate it offers later plays.
    #[serde(default)]
    pub left_out_rates: Vec<u32>,
    /// Silence before audio once the output opens or changes rate, in milliseconds, past the
    /// time the device itself asks for: for receivers slow to lock.
    #[serde(default)]
    pub lock_delay_ms: u32,
    /// What the receiver behind an output that can't tell (S/PDIF) decodes, as its user says:
    /// those formats pass to it undecoded.
    #[serde(default)]
    pub receiver_codecs: Vec<crate::ReceiverCodec>,
    /// The converter behind it reads DSD packed into PCM samples (DoP), as its user says: no
    /// output can tell. DSD the output doesn't take as DSD itself then passes packed.
    #[serde(default)]
    pub dop: bool,
    /// A USB output that came up in its basic profile plays in its full mode, with more rates.
    #[serde(default)]
    pub full_mode: bool,
    /// What its last check learned of it, in the mode it was checked in.
    #[serde(default)]
    pub checked: Option<crate::HeldOutput>,
}

impl PlaybackSettings {
    /// How the selected output plays while it's held.
    pub fn held_output_options(&self) -> BitPerfectOptions {
        self.audio_output
            .as_ref()
            .and_then(|output| {
                self.bit_perfect_options
                    .iter()
                    .find(|options| &options.output == output)
            })
            .cloned()
            .unwrap_or_default()
    }

    /// The selected output is held for Rufin alone and takes every stream unchanged.
    pub fn bit_perfect(&self) -> bool {
        self.audio_output
            .as_ref()
            .is_some_and(|output| self.bit_perfect_outputs.contains(output))
    }

    /// Whether `output` was set up for bit-perfect playback: a check of it passed.
    pub fn bit_perfect_set_up(&self, output: &str) -> bool {
        self.bit_perfect_options
            .iter()
            .any(|options| options.output == output && options.checked.is_some())
    }

    /// How `output` plays held: what its setup saved, or the defaults.
    pub fn bit_perfect_options(&self, output: &str) -> BitPerfectOptions {
        self.bit_perfect_options
            .iter()
            .find(|options| options.output == output)
            .cloned()
            .unwrap_or_else(|| BitPerfectOptions {
                output: output.to_owned(),
                ..BitPerfectOptions::default()
            })
    }

    /// Saves how an output plays held.
    pub fn save_bit_perfect_options(&mut self, options: BitPerfectOptions) {
        self.bit_perfect_options
            .retain(|saved| saved.output != options.output);
        self.bit_perfect_options.push(options);
    }

    /// Turns bit-perfect playback on or off for `output`, as its switch does. Android holds only
    /// the output chosen, and it plays through Android's own routing while Rufin holds none: there
    /// turning one on chooses it in place of the one held before, and turning it off gives the
    /// output back to that routing.
    pub fn turn_bit_perfect(&mut self, output: &str, on: bool) {
        if cfg!(target_os = "android") {
            if let Some(held) = self.audio_output.take() {
                self.set_bit_perfect(&held, false);
            }
            if on {
                self.audio_output = Some(output.to_owned());
            }
        }
        self.set_bit_perfect(output, on);
    }

    /// Holds `output` for Rufin alone, or gives it back to the system.
    pub fn set_bit_perfect(&mut self, output: &str, enabled: bool) {
        self.bit_perfect_outputs.retain(|held| held != output);
        if enabled {
            self.bit_perfect_outputs.push(output.to_owned());
        }
    }

    /// The rate playback runs at: a bit-perfect output takes every sample at its own rate.
    pub fn effective_playback_rate(&self) -> f64 {
        if self.bit_perfect() {
            DEFAULT_PLAYBACK_RATE
        } else {
            self.playback_rate
        }
    }

    pub fn set_volume_scale_preserving_gain(&mut self, volume_scale: VolumeScale) {
        if self.volume_scale == volume_scale {
            return;
        }
        let gain = self.volume_scale.gain(self.volume);
        self.volume = volume_scale.position_for_gain(gain);
        self.volume_scale = volume_scale;
    }

    pub fn sanitize(&mut self) {
        self.crossfade_seconds = self
            .crossfade_seconds
            .clamp(MIN_CROSSFADE_SECONDS, MAX_CROSSFADE_SECONDS);
        self.playback_rate = sanitize_playback_rate(self.playback_rate);
        self.visualizer_fft_size = self
            .visualizer_fft_size
            .clamp(1_024, 32_768)
            .next_power_of_two();
        self.ebu_r128_target_lufs = sanitize_ebu_r128_target(self.ebu_r128_target_lufs);
        self.volume = sanitize_volume(self.volume);
        if self.audio_output.as_deref().is_some_and(|output| {
            output.trim().is_empty()
                || matches!(
                    output,
                    "autoaudiosink"
                        | "pipewiresink"
                        | "pulsesink"
                        | "alsasink"
                        | "jackaudiosink"
                        | "osxaudiosink"
                        | "wasapisink"
                        | "directsoundsink"
                        // wasapi2's device that follows the Windows default.
                        | "gst-device:{E6327CAD-DCEC-4949-AE8A-991E976A79D2}"
                )
        }) {
            self.audio_output = None;
        }
    }
}

fn restore_loudness_settings(
    saved: Option<&str>,
    scope: Option<LoudnessNormalizationScope>,
    legacy_replay_gain: Option<LoudnessNormalizationScope>,
) -> (LoudnessNormalization, LoudnessNormalizationScope) {
    match saved {
        Some("Off") => (
            LoudnessNormalization::Off,
            scope.or(legacy_replay_gain).unwrap_or_default(),
        ),
        Some("Track") => (
            LoudnessNormalization::EbuR128,
            LoudnessNormalizationScope::Track,
        ),
        Some("Album") => (
            LoudnessNormalization::EbuR128,
            LoudnessNormalizationScope::Album,
        ),
        Some("EbuR128") => (LoudnessNormalization::EbuR128, scope.unwrap_or_default()),
        Some("ReplayGain") => (
            LoudnessNormalization::ReplayGain,
            scope.or(legacy_replay_gain).unwrap_or_default(),
        ),
        _ if legacy_replay_gain.is_some() => (
            LoudnessNormalization::ReplayGain,
            legacy_replay_gain.unwrap_or_default(),
        ),
        _ => (LoudnessNormalization::ReplayGain, scope.unwrap_or_default()),
    }
}

fn sanitize_ebu_r128_target(target: f64) -> f64 {
    if target.is_finite() {
        target.clamp(MIN_EBU_R128_TARGET_LUFS, MAX_EBU_R128_TARGET_LUFS)
    } else {
        DEFAULT_EBU_R128_TARGET_LUFS
    }
}

fn default_visualizer_fft_size() -> u32 {
    4_096
}

fn default_true() -> bool {
    true
}

fn default_stream_cache_gigabytes() -> u32 {
    2
}

fn default_volume() -> f64 {
    1.0
}

fn default_playback_rate() -> f64 {
    DEFAULT_PLAYBACK_RATE
}

pub fn sanitize_playback_rate(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        DEFAULT_PLAYBACK_RATE
    }
}

fn sanitize_volume(volume: f64) -> f64 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        default_volume()
    }
}

fn default_crossfade_seconds() -> u8 {
    DEFAULT_CROSSFADE_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_transition_modes_read_under_their_new_names() {
        for (saved, mode, name) in [
            ("Default", PlaybackTransitionMode::Off, "Off"),
            ("Gapless", PlaybackTransitionMode::Off, "Off"),
            ("Crossfade", PlaybackTransitionMode::Fixed, "Fixed"),
            ("Adaptive", PlaybackTransitionMode::Adaptive, "Adaptive"),
        ] {
            let restored = serde_json::from_value::<PlaybackSettings>(
                serde_json::json!({ "transition_mode": saved }),
            )
            .expect("restore a saved transition mode");
            assert_eq!(restored.transition_mode, mode, "saved as {saved}");
            let saved_again = serde_json::to_value(restored).expect("serialize the mode");
            assert_eq!(saved_again["transition_mode"], name);
        }
        assert_eq!(
            PlaybackSettings::default().transition_mode,
            PlaybackTransitionMode::Off
        );
    }

    #[test]
    fn playback_settings_clamp_crossfade_range() {
        let mut settings = PlaybackSettings {
            crossfade_seconds: 0,
            ..PlaybackSettings::default()
        };
        settings.sanitize();
        assert_eq!(settings.crossfade_seconds, MIN_CROSSFADE_SECONDS);

        settings.crossfade_seconds = MAX_CROSSFADE_SECONDS + 1;
        settings.sanitize();
        assert_eq!(settings.crossfade_seconds, MAX_CROSSFADE_SECONDS);
    }

    #[test]
    fn playback_settings_sanitize_playback_rate() {
        let mut settings = PlaybackSettings {
            playback_rate: 0.25,
            ..PlaybackSettings::default()
        };
        settings.sanitize();
        assert_eq!(settings.playback_rate, MIN_PLAYBACK_RATE);

        settings.playback_rate = 4.0;
        settings.sanitize();
        assert_eq!(settings.playback_rate, MAX_PLAYBACK_RATE);

        settings.playback_rate = f64::NAN;
        settings.sanitize();
        assert_eq!(settings.playback_rate, DEFAULT_PLAYBACK_RATE);
    }

    #[test]
    fn playback_settings_migrate_backend_factories_to_system_default() {
        for output in [
            "autoaudiosink",
            "pipewiresink",
            "pulsesink",
            "alsasink",
            "jackaudiosink",
            "osxaudiosink",
            "wasapisink",
            "directsoundsink",
            "gst-device:{E6327CAD-DCEC-4949-AE8A-991E976A79D2}",
        ] {
            let mut settings = PlaybackSettings {
                audio_output: Some(output.to_string()),
                ..PlaybackSettings::default()
            };

            settings.sanitize();

            assert_eq!(settings.audio_output, None, "legacy output {output}");
        }
    }

    #[test]
    fn missing_playback_rate_restores_normal_speed() {
        let restored = serde_json::from_str::<PlaybackSettings>("{}")
            .expect("restore playback settings without a playback rate");

        assert_eq!(restored.playback_rate, DEFAULT_PLAYBACK_RATE);
    }

    #[test]
    fn pitch_preservation_and_visualizer_volume_defaults_round_trip() {
        let restored = serde_json::from_str::<PlaybackSettings>("{}")
            .expect("restore playback settings without pitch preservation");
        assert!(restored.preserve_pitch);
        assert!(restored.visualizer_ignore_volume);
        assert_eq!(restored.visualizer_fft_size, 4_096);

        let settings = PlaybackSettings {
            preserve_pitch: false,
            visualizer_ignore_volume: false,
            visualizer_fft_size: 16_384,
            ..PlaybackSettings::default()
        };
        let restored = serde_json::from_value::<PlaybackSettings>(
            serde_json::to_value(settings).expect("serialize pitch preservation"),
        )
        .expect("restore pitch preservation");
        assert!(!restored.preserve_pitch);
        assert!(!restored.visualizer_ignore_volume);
        assert_eq!(restored.visualizer_fft_size, 16_384);
    }

    #[test]
    fn replay_gain_is_the_default_without_enabling_analysis() {
        assert_eq!(
            LoudnessNormalization::default(),
            LoudnessNormalization::ReplayGain
        );
        assert_eq!(
            PlaybackSettings::default().loudness_normalization,
            LoudnessNormalization::ReplayGain
        );

        let restored = serde_json::from_str::<PlaybackSettings>("{}")
            .expect("restore playback settings without loudness normalization");
        assert_eq!(
            restored.loudness_normalization,
            LoudnessNormalization::ReplayGain
        );
        assert_eq!(
            restored.loudness_normalization_scope,
            LoudnessNormalizationScope::Album
        );
        assert_eq!(restored.ebu_r128_target_lufs, DEFAULT_EBU_R128_TARGET_LUFS);
    }

    #[test]
    fn legacy_replay_gain_restores_replay_gain_scope() {
        let restored = serde_json::from_str::<PlaybackSettings>(r#"{"replay_gain":"Track"}"#)
            .expect("restore legacy ReplayGain setting");
        assert_eq!(
            restored.loudness_normalization,
            LoudnessNormalization::ReplayGain
        );
        assert_eq!(
            restored.loudness_normalization_scope,
            LoudnessNormalizationScope::Track
        );

        let saved = serde_json::to_value(restored).expect("serialize loudness normalization");
        assert_eq!(saved["loudness_normalization"], "ReplayGain");
        assert!(saved.get("replay_gain").is_none());
    }

    #[test]
    fn legacy_ebu_loudness_scope_migrates_to_the_ebu_mode() {
        let restored =
            serde_json::from_str::<PlaybackSettings>(r#"{"loudness_normalization":"Album"}"#)
                .expect("restore loudness normalization setting");
        assert_eq!(
            restored.loudness_normalization,
            LoudnessNormalization::EbuR128
        );
        assert_eq!(
            restored.loudness_normalization_scope,
            LoudnessNormalizationScope::Album
        );
    }

    #[test]
    fn explicit_ebu_settings_round_trip() {
        let settings = PlaybackSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            ebu_r128_target_lufs: -21.0,
            ..PlaybackSettings::default()
        };
        let restored = serde_json::from_value::<PlaybackSettings>(
            serde_json::to_value(settings).expect("serialize EBU settings"),
        )
        .expect("restore EBU settings");
        assert_eq!(
            restored.loudness_normalization,
            LoudnessNormalization::EbuR128
        );
        assert_eq!(
            restored.loudness_normalization_scope,
            LoudnessNormalizationScope::Track
        );
        assert_eq!(restored.ebu_r128_target_lufs, -21.0);
    }

    #[test]
    fn perceptual_volume_uses_half_decibel_steps() {
        assert_eq!(VolumeScale::Perceptual.gain(0.0), 0.0);
        assert_eq!(VolumeScale::Perceptual.gain(1.0), 1.0);

        let mut previous_db = 20.0 * VolumeScale::Perceptual.gain(0.01).log10();
        assert!((previous_db + 49.5).abs() < 1e-12);
        for percent in 2..=100 {
            let gain = VolumeScale::Perceptual.gain(f64::from(percent) / 100.0);
            let db = 20.0 * gain.log10();
            assert!((db - previous_db - 0.5).abs() < 1e-12);
            previous_db = db;
        }

        for position in [0.01, 0.1, 0.5, 1.0] {
            let gain = VolumeScale::Perceptual.gain(position);
            assert!((VolumeScale::Perceptual.position_for_gain(gain) - position).abs() < 1e-12);
        }
        assert_eq!(VolumeScale::Perceptual.position_for_gain(0.0), 0.0);
    }

    #[test]
    fn legacy_linear_volume_migrates_to_perceptual_without_changing_gain() {
        let mut value =
            serde_json::to_value(PlaybackSettings::default()).expect("serialize settings");
        value
            .as_object_mut()
            .expect("playback settings object")
            .remove("volume_scale");
        value["volume"] = 0.5.into();

        let migrated =
            serde_json::from_value::<PlaybackSettings>(value).expect("migrate playback settings");

        assert_eq!(migrated.volume_scale, VolumeScale::Perceptual);
        assert!((migrated.volume_scale.gain(migrated.volume) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn explicit_perceptual_volume_round_trips_as_the_same_position() {
        let settings = PlaybackSettings {
            volume: 0.5,
            volume_scale: VolumeScale::Perceptual,
            ..PlaybackSettings::default()
        };
        let restored = serde_json::from_value::<PlaybackSettings>(
            serde_json::to_value(settings).expect("serialize perceptual volume"),
        )
        .expect("restore perceptual volume");

        assert_eq!(restored.volume_scale, VolumeScale::Perceptual);
        assert_eq!(restored.volume, 0.5);
        assert!(
            (restored.volume_scale.gain(restored.volume) - 0.056_234_132_519_034_91).abs() < 1e-12
        );
    }

    #[test]
    fn explicit_linear_volume_round_trips_without_migration() {
        let settings = PlaybackSettings {
            volume: 0.5,
            volume_scale: VolumeScale::Linear,
            ..PlaybackSettings::default()
        };
        let restored = serde_json::from_value::<PlaybackSettings>(
            serde_json::to_value(settings).expect("serialize linear volume"),
        )
        .expect("restore linear volume");

        assert_eq!(restored.volume_scale, VolumeScale::Linear);
        assert_eq!(restored.volume, 0.5);
        assert_eq!(restored.volume_scale.gain(restored.volume), 0.5);
    }

    #[test]
    fn changing_volume_scale_preserves_output_gain() {
        let mut settings = PlaybackSettings {
            volume: 0.5,
            volume_scale: VolumeScale::Linear,
            ..PlaybackSettings::default()
        };

        settings.set_volume_scale_preserving_gain(VolumeScale::Perceptual);
        assert!((settings.volume_scale.gain(settings.volume) - 0.5).abs() < 1e-12);

        settings.set_volume_scale_preserving_gain(VolumeScale::Linear);
        assert!((settings.volume - 0.5).abs() < 1e-12);
        assert!((settings.volume_scale.gain(settings.volume) - 0.5).abs() < 1e-12);
    }
}
