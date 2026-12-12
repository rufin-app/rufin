//! Lyrics as documents: parsing synced, TTML and subtitle formats, the lookup providers, the
//! settings that pick between them, line and karaoke timing against the playback position, and
//! romanization. Which lyrics a track shows and when they are fetched or saved is decided in
//! `rufin-core`.

#[cfg(feature = "bindings")]
uniffi::setup_scaffolding!();

use lindera::segmenter::Segmenter;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use wana_kana::ConvertJapanese;

mod prepared;
pub use prepared::{PreparedCueLine, PreparedLyrics, PreparedLyricsLine};

mod timing;
pub use timing::{
    KaraokeTiming, LYRICS_USER_SCROLL_PAUSE_MS, LyricsTiming, active_lyrics_line_index,
    effective_cue_end, intro_lyrics_line_index, lyric_line_has_text, lyrics_offset_for_line_at,
    playback_position_for_lyrics_position, should_highlight_all_lyrics_lines,
    sung_lyrics_line_index,
};

mod dictionary;
mod lyrics;
mod romanization;
mod subtitles;
mod ttml;
pub use subtitles::{
    SUBTITLE_SIDECAR_EXTENSIONS, SubtitleFormat, Subtitles, is_subtitle_sidecar, parse_subtitles,
    subtitle_sidecar, subtitle_sidecar_language, subtitles_srt_text,
};

pub use dictionary::{JapaneseDictionaryStatus, japanese_dictionary_path, prepare_dictionary};
pub use lyrics::{
    LYRICS_SIDECAR_EXTENSIONS, LocalLyricsInput, LyricsLookup, LyricsPlan, cached_lyrics_allowed,
    external_best_lyrics, is_lyrics_sidecar, local_file_lyrics, local_sidecar_candidates,
    lyrics_from_edited_text, lyrics_from_search_result, lyrics_sidecar_names, lyrics_time_text,
    lyrics_to_lrc_text, lyrics_with_displayable_content, parse_lyrics_time, save_current_lyrics,
    search_lyrics, shift_lrc_text_timestamps, untimed_lyrics_lines,
};

pub const LYRICS_PROVIDER_SETTINGS_VERSION: u8 = 1;

const fn msgid(message: &'static str) -> &'static str {
    message
}

#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum ExternalLyricsProvider {
    #[serde(rename = "lrclib")]
    Lrclib,
    #[serde(rename = "netease")]
    Netease,
    #[serde(rename = "genius")]
    Genius,
    #[serde(rename = "simpmusic")]
    SimpMusic,
}

impl ExternalLyricsProvider {
    pub const fn all() -> [Self; 4] {
        [Self::Lrclib, Self::Netease, Self::Genius, Self::SimpMusic]
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Lrclib => msgid("LRCLIB"),
            Self::Netease => msgid("NetEase"),
            Self::Genius => msgid("Genius"),
            Self::SimpMusic => msgid("SimpMusic"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Lrclib => "lrclib",
            Self::Netease => "netease",
            Self::Genius => "genius",
            Self::SimpMusic => "simpmusic",
        }
    }

    pub fn from_key(value: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|provider| provider.key() == value)
    }
}

/// The lyrics font size, in pixels, while none is chosen.
pub const DEFAULT_LYRICS_FONT_SIZE: u16 = 19;
/// The lyrics font sizes, in pixels, a person can choose.
pub const LYRICS_FONT_SIZES: std::ops::RangeInclusive<u16> = 12..=72;
/// How small the lines around the current one can be drawn, as a share of its size.
pub const INACTIVE_LYRICS_SCALES: std::ops::RangeInclusive<f64> = 0.5..=1.0;
/// The space between lyric lines a person can choose, in pixels.
pub const LYRICS_LINE_SPACINGS: std::ops::RangeInclusive<u16> = 0..=64;

/// Where a translation of the lyrics shows.
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricsTranslations {
    #[default]
    Off,
    /// The translation shows in place of the lyrics.
    Instead,
    /// Each line shows its translation under it.
    Below,
}

impl LyricsTranslations {
    pub const fn wanted(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Where the lyric lines sit across the pane, by the direction they are read in.
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricsAlignment {
    Start,
    #[default]
    Center,
    End,
}

pub fn default_external_lyrics_providers() -> Vec<ExternalLyricsProvider> {
    vec![
        ExternalLyricsProvider::Lrclib,
        ExternalLyricsProvider::Netease,
    ]
}

#[macro_export]
macro_rules! lyrics_preference_fields {
    ($callback:ident $(, $args:tt)*) => {
        $callback! { [$($args)*]
            external_lyrics_enabled: bool = true => set_external_lyrics_enabled;
            #[serde(default = "default_external_lyrics_providers")]
            external_lyrics_providers: Vec<ExternalLyricsProvider> = default_external_lyrics_providers() => set_external_lyrics_providers;
            #[serde(default = "default_true")]
            prefer_server_lyrics: bool = true => set_prefer_server_lyrics;
            #[serde(default, alias = "save_fetched_lyrics")]
            save_lyrics_automatically: bool = false => set_save_lyrics_automatically;
            #[serde(default = "default_true")]
            save_lyrics_as_sidecar: bool = true => set_save_lyrics_as_sidecar;
            #[serde(default)]
            translations: LyricsTranslations = LyricsTranslations::Off => set_translations;
            #[serde(default = "default_translation_language")]
            preferred_translation_language: String = default_translation_language() => set_preferred_translation_language;
            #[serde(default)]
            show_furigana: bool = false => set_show_furigana;
            #[serde(default)]
            show_romanization: bool = false => set_show_romanization;
            #[serde(default = "default_true")]
            karaoke_mode: bool = true => set_karaoke_mode;
            #[serde(default)]
            lyrics_font_family: Option<String> = None => set_lyrics_font_family;
            #[serde(default)]
            lyrics_font_size: Option<u16> = None => set_lyrics_font_size;
            #[serde(default)]
            fullscreen_lyrics_font_family: Option<String> = None => set_fullscreen_lyrics_font_family;
            #[serde(default)]
            fullscreen_lyrics_font_size: Option<u16> = None => set_fullscreen_lyrics_font_size;
            #[serde(default)]
            lyrics_highlight_color: Option<String> = None => set_lyrics_highlight_color;
            #[serde(default)]
            lyrics_alignment: LyricsAlignment = LyricsAlignment::Center => set_lyrics_alignment;
            #[serde(default = "default_inactive_lyrics_opacity")]
            inactive_lyrics_opacity: f64 = default_inactive_lyrics_opacity() => set_inactive_lyrics_opacity;
            #[serde(default = "default_inactive_lyrics_scale")]
            inactive_lyrics_scale: f64 = default_inactive_lyrics_scale() => set_inactive_lyrics_scale;
            #[serde(default = "default_lyrics_line_spacing")]
            lyrics_line_spacing: u16 = default_lyrics_line_spacing() => set_lyrics_line_spacing;
        }
    };
}

macro_rules! define_user_preferences {
    ([] $( $(#[$attribute:meta])* $field:ident: $ty:ty = $default:expr => $setter:ident; )*) => {
        #[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
        #[cfg_attr(feature = "bindings", derive(uniffi::Record))]
        pub struct UserPreferences { $( $(#[$attribute])* pub $field: $ty, )* }
        impl Default for UserPreferences {
            fn default() -> Self { Self { $( $field: $default, )* } }
        }
    };
}
lyrics_preference_fields!(define_user_preferences);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Settings {
    #[serde(flatten)]
    pub preferences: UserPreferences,
    #[serde(default)]
    pub lyrics_provider_settings_version: u8,
    #[serde(default)]
    pub suppressed_auto_lyrics_track_ids: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preferences: UserPreferences::default(),
            lyrics_provider_settings_version: LYRICS_PROVIDER_SETTINGS_VERSION,
            suppressed_auto_lyrics_track_ids: Vec::new(),
        }
    }
}

/// How far apart a line and its pronunciation or translation may start when the two have
/// different numbers of lines: a provider times its word-by-word lyrics apart from the rest.
const COMPANION_LINE_REACH_MILLIS: u64 = 3_000;

/// The line of `companion`, a pronunciation or translation of `document`, that goes with each
/// of `document`'s lines. Lines with words pair in order where both have as many; otherwise a
/// line pairs with the companion line starting nearest to it, when each is the other's nearest.
pub fn companion_lines<'a>(
    document: &LyricsDocument,
    companion: Option<&'a LyricsDocument>,
) -> Vec<Option<&'a LyricsLine>> {
    let mut paired = vec![None; document.lines.len()];
    let Some(companion) = companion else {
        return paired;
    };
    let worded = |line: &&LyricsLine| !line.text.trim().is_empty();
    let lines = document
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| worded(line))
        .collect::<Vec<_>>();
    let companions = companion.lines.iter().filter(worded).collect::<Vec<_>>();
    if lines.len() == companions.len() {
        for ((index, _), companion) in lines.into_iter().zip(companions) {
            paired[index] = Some(companion);
        }
        return paired;
    }
    let nearest = |start: u64, candidates: &mut dyn Iterator<Item = (usize, u64)>| {
        candidates
            .map(|(index, other)| (index, start.abs_diff(other)))
            .filter(|(_, distance)| *distance <= COMPANION_LINE_REACH_MILLIS)
            .min_by_key(|(_, distance)| *distance)
            .map(|(index, _)| index)
    };
    let timed = |lines: &[&LyricsLine]| {
        lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| Some((index, line.start_millis?)))
            .collect::<Vec<_>>()
    };
    let starts = timed(&lines.iter().map(|(_, line)| *line).collect::<Vec<_>>());
    let companion_starts = timed(&companions);
    for (position, start) in &starts {
        let Some(candidate) = nearest(*start, &mut companion_starts.iter().copied()) else {
            continue;
        };
        let candidate_start = companion_starts
            .iter()
            .find(|(index, _)| *index == candidate)
            .map(|(_, start)| *start)
            .expect("candidate is one of the companion starts");
        if nearest(candidate_start, &mut starts.iter().copied()) == Some(*position) {
            paired[lines[*position].0] = Some(companions[candidate]);
        }
    }
    paired
}

impl Settings {
    pub fn sanitize(&mut self) {
        self.preferences.sanitize();
        if self.lyrics_provider_settings_version < LYRICS_PROVIDER_SETTINGS_VERSION {
            self.suppressed_auto_lyrics_track_ids.clear();
            self.lyrics_provider_settings_version = LYRICS_PROVIDER_SETTINGS_VERSION;
        }
    }
}

impl UserPreferences {
    pub fn sanitize(&mut self) {
        let mut seen = Vec::new();
        self.external_lyrics_providers.retain(|provider| {
            if seen.contains(provider) {
                false
            } else {
                seen.push(*provider);
                true
            }
        });
        self.preferred_translation_language =
            normalize_language_tag(&self.preferred_translation_language)
                .unwrap_or_else(default_translation_language);
        for family in [
            &mut self.lyrics_font_family,
            &mut self.fullscreen_lyrics_font_family,
        ] {
            *family = family
                .take()
                .map(|family| family.trim().chars().take(128).collect::<String>())
                .filter(|family| !family.is_empty());
        }
        for size in [
            &mut self.lyrics_font_size,
            &mut self.fullscreen_lyrics_font_size,
        ] {
            *size =
                size.map(|size| size.clamp(*LYRICS_FONT_SIZES.start(), *LYRICS_FONT_SIZES.end()));
        }
        self.inactive_lyrics_opacity = finite_or(
            self.inactive_lyrics_opacity,
            default_inactive_lyrics_opacity(),
        )
        .clamp(0.0, 1.0);
        self.inactive_lyrics_scale =
            finite_or(self.inactive_lyrics_scale, default_inactive_lyrics_scale()).clamp(
                *INACTIVE_LYRICS_SCALES.start(),
                *INACTIVE_LYRICS_SCALES.end(),
            );
        self.lyrics_line_spacing = self
            .lyrics_line_spacing
            .clamp(*LYRICS_LINE_SPACINGS.start(), *LYRICS_LINE_SPACINGS.end());
        if self
            .lyrics_highlight_color
            .as_deref()
            .is_some_and(|color| !valid_lyrics_color(color))
        {
            self.lyrics_highlight_color = None;
        }
    }

    pub const fn external_lyrics_network_allowed(&self, private_mode: bool) -> bool {
        self.external_lyrics_enabled && !private_mode
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum LyricsOrigin {
    Local,
    Native,
    External(ExternalLyricsProvider),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LyricsRole {
    Original,
    Translation,
    Pronunciation,
}

impl LyricsRole {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Translation => "translation",
            Self::Pronunciation => "pronunciation",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LyricsLine {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cue_lines: Vec<LyricsCueLine>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LyricsCueLine {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<LyricsCue>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LyricsCue {
    pub text: String,
    pub start_millis: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_millis: Option<u64>,
    pub byte_start: usize,
    pub byte_end_exclusive: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LyricsAgentRole {
    Main,
    Voice,
    Background,
    Group,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LyricsAgent {
    pub id: String,
    pub role: LyricsAgentRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LyricsDocument {
    pub role: LyricsRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default)]
    pub offset_millis: i64,
    /// The length of the song the lines were timed to (`[length:]`): a recording of another
    /// length is a sped-up or slowed version, which the lines stretch onto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_millis: Option<u64>,
    /// What a person knows these lines by among a video's subtitles: the file they came
    /// from, or the name of the track in it, empty for a track without one. Only a video's
    /// subtitles have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The server's path of the subtitle file these lines came from: a save over them
    /// replaces that file. Only a server video's external subtitles have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_file: Option<String>,
    pub lines: Vec<LyricsLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<LyricsAgent>,
}

impl LyricsDocument {
    pub fn has_word_timing(&self) -> bool {
        self.lines
            .iter()
            .flat_map(|line| &line.cue_lines)
            .any(|line| !line.cues.is_empty())
    }

    pub fn is_japanese_for_readings(&self) -> bool {
        match self.language.as_deref().and_then(normalize_language_tag) {
            Some(language) => language == "ja",
            None => self.lines.iter().any(|line| {
                contains_japanese_kana(&line.text)
                    || line.cue_lines.iter().any(|cue_line| {
                        contains_japanese_kana(&cue_line.text)
                            || cue_line
                                .cues
                                .iter()
                                .any(|cue| contains_japanese_kana(&cue.text))
                    })
            }),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum LyricsContent {
    Instrumental,
    Documents(Vec<LyricsDocument>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LyricsBundle {
    pub origin: LyricsOrigin,
    pub content: LyricsContent,
}

const LYRICS_CACHE_PAYLOAD_VERSION: u32 = 4;

#[derive(Deserialize, Serialize)]
struct CachedBundle<T> {
    version: u32,
    bundle: T,
}

impl LyricsBundle {
    pub fn cache_payload(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&CachedBundle {
            version: LYRICS_CACHE_PAYLOAD_VERSION,
            bundle: self,
        })
    }

    pub fn from_cache_payload(payload: &str) -> Option<Self> {
        let cached = serde_json::from_str::<CachedBundle<Self>>(payload).ok()?;
        (cached.version == LYRICS_CACHE_PAYLOAD_VERSION).then_some(cached.bundle)
    }

    pub fn instrumental(origin: LyricsOrigin) -> Self {
        Self {
            origin,
            content: LyricsContent::Instrumental,
        }
    }

    pub fn from_documents(origin: LyricsOrigin, documents: Vec<LyricsDocument>) -> Self {
        Self {
            origin,
            content: LyricsContent::Documents(documents),
        }
    }

    pub const fn is_instrumental(&self) -> bool {
        matches!(self.content, LyricsContent::Instrumental)
    }

    pub fn documents(&self) -> &[LyricsDocument] {
        match &self.content {
            LyricsContent::Instrumental => &[],
            LyricsContent::Documents(documents) => documents,
        }
    }

    pub fn documents_mut(&mut self) -> &mut Vec<LyricsDocument> {
        match &mut self.content {
            LyricsContent::Instrumental => panic!("instrumental lyrics do not contain documents"),
            LyricsContent::Documents(documents) => documents,
        }
    }

    /// The document whose lines show: the preferred translation in place of the lyrics, or else
    /// the lyrics themselves.
    pub fn selected_document(&self, settings: &UserPreferences) -> Option<&LyricsDocument> {
        let documents = self.documents();
        if settings.translations == LyricsTranslations::Instead
            && let Some(document) = self.preferred_translation(settings)
        {
            return Some(document);
        }
        documents
            .iter()
            .find(|document| document.role == LyricsRole::Original)
            .or_else(|| documents.first())
    }

    /// The translation each shown line has under it: a video's subtitles in the preferred
    /// language are one for the subtitles in another.
    pub fn translation_for(
        &self,
        document: &LyricsDocument,
        settings: &UserPreferences,
    ) -> Option<&LyricsDocument> {
        if settings.translations != LyricsTranslations::Below
            || document.role == LyricsRole::Translation
        {
            return None;
        }
        self.preferred_translation(settings).or_else(|| {
            let target = normalize_language_tag(&settings.preferred_translation_language);
            document.label.as_ref()?;
            self.subtitles().find(|candidate| {
                candidate.label != document.label
                    && candidate.language.is_some()
                    && candidate.language != document.language
                    && language_matches(candidate.language.as_deref(), target.as_deref())
            })
        })
    }

    /// A video's subtitles, each a document.
    pub fn subtitles(&self) -> impl Iterator<Item = &LyricsDocument> {
        self.documents()
            .iter()
            .filter(|document| document.label.is_some())
    }

    /// The lyrics with the subtitles that show first: those labelled `label`, else those in
    /// `language`, the one a person prefers. Lyrics of their own keep their place before
    /// subtitles that no one picked.
    pub fn with_subtitle(&self, label: Option<&str>, language: &str) -> Option<Self> {
        let language = normalize_language_tag(language);
        let chosen = match label {
            Some(label) => self
                .subtitles()
                .position(|document| document.label.as_deref() == Some(label)),
            None if self.documents().iter().any(|document| {
                document.label.is_none() && document.role == LyricsRole::Original
            }) =>
            {
                None
            }
            None => language.as_ref().and_then(|language| {
                self.subtitles()
                    .position(|document| document.language.as_ref() == Some(language))
            }),
        }?;
        let chosen = self.subtitles().nth(chosen)?.clone();
        let mut documents = vec![chosen.clone()];
        documents.extend(
            self.documents()
                .iter()
                .filter(|document| **document != chosen)
                .cloned(),
        );
        Some(Self::from_documents(self.origin, documents))
    }

    /// The pronunciation of `document`'s own lines. One without a language is the lyrics'
    /// pronunciation, never a translation's.
    pub fn pronunciation_for(&self, document: &LyricsDocument) -> Option<&LyricsDocument> {
        let language = document
            .language
            .as_deref()
            .and_then(normalize_language_tag);
        self.documents().iter().find(|candidate| {
            candidate.role == LyricsRole::Pronunciation
                && match (
                    candidate
                        .language
                        .as_deref()
                        .and_then(normalize_language_tag),
                    &language,
                ) {
                    (Some(candidate), Some(language)) => &candidate == language,
                    _ => document.role != LyricsRole::Translation,
                }
        })
    }

    fn preferred_translation(&self, settings: &UserPreferences) -> Option<&LyricsDocument> {
        let target = normalize_language_tag(&settings.preferred_translation_language);
        self.documents().iter().find(|document| {
            document.role == LyricsRole::Translation
                && language_matches(document.language.as_deref(), target.as_deref())
        })
    }

    pub fn has_preferred_translation(&self, settings: &UserPreferences) -> bool {
        self.preferred_translation(settings).is_some()
    }

    pub fn has_original(&self) -> bool {
        self.documents()
            .iter()
            .any(|document| document.role == LyricsRole::Original)
    }

    pub fn satisfies_preferences(&self, settings: &UserPreferences) -> bool {
        self.is_instrumental()
            || match settings.translations {
                LyricsTranslations::Off => self.has_original(),
                LyricsTranslations::Instead => self.has_preferred_translation(settings),
                LyricsTranslations::Below => {
                    self.has_original() && self.has_preferred_translation(settings)
                }
            }
    }

    pub fn acquisition_complete(&self, settings: &UserPreferences) -> bool {
        self.is_instrumental()
            || self.satisfies_preferences(settings)
                && (!settings.karaoke_mode
                    || self
                        .selected_document(settings)
                        .is_some_and(LyricsDocument::has_word_timing))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LyricsSearchContent {
    Instrumental,
    Inline {
        synced_lyrics: Option<String>,
        plain_lyrics: Option<String>,
    },
    Deferred,
    Unavailable,
}

impl LyricsSearchContent {
    pub fn synced_lyrics(&self) -> Option<&str> {
        match self {
            Self::Inline { synced_lyrics, .. } => synced_lyrics.as_deref(),
            Self::Instrumental | Self::Deferred | Self::Unavailable => None,
        }
    }

    pub fn plain_lyrics(&self) -> Option<&str> {
        match self {
            Self::Inline { plain_lyrics, .. } => plain_lyrics.as_deref(),
            Self::Instrumental | Self::Deferred | Self::Unavailable => None,
        }
    }

    pub const fn can_preview(&self) -> bool {
        !matches!(self, Self::Unavailable)
    }

    pub const fn can_save(&self) -> bool {
        matches!(self, Self::Inline { .. } | Self::Deferred)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LyricsSearchResult {
    pub provider: ExternalLyricsProvider,
    pub id: String,
    pub track_name: String,
    pub artist_name: String,
    pub album_name: String,
    pub duration_seconds: u32,
    pub content: LyricsSearchContent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LyricsQuery {
    pub artist_name: String,
    pub track_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct JapaneseReadingSegment {
    pub surface: String,
    pub furigana: Option<String>,
}

/// How a line reads: the furigana over its Japanese words, and its romanization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LyricsReading {
    pub segments: Vec<JapaneseReadingSegment>,
    pub romanization: String,
    /// The words of `romanization`, in order, each with the bytes of the line it reads.
    pub romanization_spans: Vec<RomanizedWord>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RomanizedWord {
    pub range: std::ops::Range<usize>,
    pub text: String,
    /// Whether a space sets it apart from the word before it.
    pub spaced: bool,
}

enum JapaneseReaderState {
    Ready(Box<Segmenter>),
    Unavailable,
}

static JAPANESE_READER: Mutex<Option<JapaneseReaderState>> = Mutex::new(None);

/// A word lindera found: how it is written, how it is read, and how it is said where that
/// differs (the particle は reads ha and is said wa).
struct ReadingToken {
    surface: String,
    reading: String,
    spoken: Option<String>,
}

/// The reading of a Japanese line. Lindera finds its words, where they break and how they are
/// written in romaji; `supplied`, the line's romanization from the lyrics, says how each kanji
/// is read wherever it lines up with the line, since only the lyrics know a song's own readings.
fn japanese_reading(
    text: &str,
    language: Option<&str>,
    show_furigana: bool,
    show_romanization: bool,
    supplied: Option<&str>,
    tokenizer: Option<&Segmenter>,
) -> Option<LyricsReading> {
    if !japanese_reader_needed(text, language, show_furigana, show_romanization) {
        return None;
    }
    let Some(tokenizer) = tokenizer else {
        return supplied.map(|supplied| LyricsReading {
            segments: show_furigana
                .then(|| {
                    let segments =
                        japanese_reading_segments(text.to_string(), supplied_kana(supplied));
                    segments
                        .iter()
                        .all(|segment| {
                            !segment.surface.chars().any(is_kanji) || segment.furigana.is_some()
                        })
                        .then_some(segments)
                })
                .flatten()
                .unwrap_or_default(),
            romanization: show_romanization
                .then(|| supplied.to_string())
                .unwrap_or_default(),
            romanization_spans: show_romanization
                .then(|| {
                    vec![RomanizedWord {
                        range: 0..text.len(),
                        text: supplied.to_string(),
                        spaced: false,
                    }]
                })
                .unwrap_or_default(),
        });
    };
    let mut tokens = tokenizer
        .segment(Cow::Borrowed(text))
        .ok()?
        .iter_mut()
        .map(|token| {
            let surface = token.surface.to_string();
            let details = token.details();
            let field = |index: usize| {
                details
                    .get(index)
                    .copied()
                    .filter(|value| !matches!(*value, "" | "*"))
            };
            let reading = field(7).unwrap_or(surface.as_str()).to_hiragana();
            // Only a particle is said otherwise than its kana read.
            let spoken = (details.first() == Some(&"助詞"))
                .then(|| field(8))
                .flatten()
                .map(|spoken| spoken.to_hiragana())
                .filter(|spoken| *spoken != reading);
            ReadingToken {
                surface,
                reading,
                spoken,
            }
        })
        .collect::<Vec<_>>();
    if let Some(supplied) = supplied {
        read_as_supplied(&mut tokens, supplied);
    }
    let mut romanization_spans = Vec::new();
    let mut romanization = String::new();
    if show_romanization {
        // A word ending in っ doubles the sound that starts the next one, and runs into it.
        let held = |token: &ReadingToken| {
            contains_japanese_script(&token.surface) && token.reading.ends_with('っ')
        };
        let romanized = tokens
            .iter()
            .map(|token| {
                if !contains_japanese_script(&token.surface) {
                    token.surface.clone()
                } else if held(token) {
                    token.reading.trim_end_matches('っ').to_romaji()
                } else {
                    token.spoken.as_ref().unwrap_or(&token.reading).to_romaji()
                }
            })
            .collect::<Vec<_>>();
        let (mut previous_was_word, mut runs_on, mut cursor) = (false, false, 0);
        for (index, token) in tokens.iter().enumerate() {
            let is_word = token
                .surface
                .chars()
                .any(|character| character.is_alphanumeric());
            let spaced = previous_was_word && is_word && !runs_on;
            if spaced {
                romanization.push(' ');
            }
            let mut text = romanized[index].clone();
            runs_on = held(token);
            if runs_on
                && let Some(next) = romanized
                    .get(index + 1)
                    .and_then(|next| next.chars().next())
                    .filter(|next| next.is_ascii_alphabetic() && !is_vowel(*next))
            {
                // Hepburn doubles ch as tch.
                text.push(if next == 'c' { 't' } else { next });
            }
            romanization.push_str(&text);
            let end = cursor + token.surface.len();
            romanization_spans.push(RomanizedWord {
                range: cursor..end,
                text,
                spaced,
            });
            previous_was_word = is_word;
            cursor = end;
        }
    }
    let segments = show_furigana
        .then(|| {
            tokens
                .iter()
                .flat_map(|token| read_segments(token.surface.clone(), token.reading.clone()))
                .collect()
        })
        .unwrap_or_default();
    Some(LyricsReading {
        segments,
        romanization,
        romanization_spans,
    })
}

/// The kana a romanization from the lyrics spells.
fn supplied_kana(supplied: &str) -> String {
    supplied
        .to_hiragana()
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

/// A run of one word's surface, lined up against a romanization: a kanji run may read as
/// anything, any other run reads as its kana say.
struct ReadingUnit {
    token: usize,
    surface: String,
    /// The romaji this run reads as: the reading lindera gave a kanji run, or each way the
    /// other runs can be written.
    keys: Vec<Vec<char>>,
    kanji: bool,
}

/// Reads each kanji run of `tokens` as `supplied` does, where the whole of `supplied` lines up
/// with them. A romanization that does not leaves lindera's readings.
fn read_as_supplied(tokens: &mut Vec<ReadingToken>, supplied: &str) {
    let mut units = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let segments = read_segments(token.surface.clone(), token.reading.clone());
        let unread = segments
            .iter()
            .any(|segment| segment.surface.chars().any(is_kanji) && segment.furigana.is_none());
        if unread {
            units.push(ReadingUnit {
                token: index,
                surface: token.surface.clone(),
                keys: vec![romaji_key(&token.reading.to_romaji()).0],
                kanji: true,
            });
            continue;
        }
        for segment in segments {
            let kanji = segment.surface.chars().any(is_kanji);
            let keys = if kanji {
                vec![romaji_key(&segment.furigana.as_deref().unwrap_or_default().to_romaji()).0]
            } else if contains_japanese_script(&segment.surface) {
                std::iter::once(segment.surface.to_hiragana())
                    .chain(token.spoken.clone())
                    .map(|kana| romaji_key(&kana.to_romaji()).0)
                    .collect()
            } else {
                vec![romaji_key(&segment.surface).0]
            };
            units.push(ReadingUnit {
                token: index,
                surface: segment.surface,
                keys,
                kanji,
            });
        }
    }
    if !units.iter().any(|unit| unit.kanji) {
        return;
    }
    let (key, places) = romaji_key(supplied);
    let Some(readings) = align_supplied(&units, &key, &places, supplied, 0, 0, &mut HashMap::new())
    else {
        return;
    };
    let mut changed = vec![false; tokens.len()];
    let mut read = vec![String::new(); tokens.len()];
    for (unit, reading) in units.iter().zip(readings) {
        let reading = reading.unwrap_or_else(|| {
            if contains_japanese_script(&unit.surface) {
                unit.surface.to_hiragana()
            } else {
                unit.surface.clone()
            }
        });
        changed[unit.token] |= unit.kanji;
        read[unit.token].push_str(&reading);
    }
    let mut differs = vec![false; tokens.len()];
    for (((token, changed), reading), differs) in
        tokens.iter_mut().zip(changed).zip(read).zip(&mut differs)
    {
        if changed && token.reading != reading {
            token.reading = reading;
            *differs = true;
        }
    }
    // Kanji words lindera split that the lyrics read differently are read as one word, with
    // one furigana over all of it (一 and 杯 as いっぱい).
    let all_kanji = |token: &ReadingToken| token.surface.chars().all(is_kanji);
    let mut merged: Vec<(ReadingToken, bool)> = Vec::with_capacity(tokens.len());
    for (token, differs) in tokens.drain(..).zip(differs) {
        if let Some((previous, previous_differs)) = merged.last_mut()
            && (differs || *previous_differs)
            && all_kanji(previous)
            && all_kanji(&token)
        {
            previous.surface.push_str(&token.surface);
            previous.reading.push_str(&token.reading);
            previous.spoken = None;
            *previous_differs = true;
            continue;
        }
        merged.push((token, differs));
    }
    tokens.extend(merged.into_iter().map(|(token, _)| token));
}

/// The kana each kanji unit from `unit` on reads as, where the units line up with `key` from
/// `at` to its end; None for a unit read by its own kana.
fn align_supplied(
    units: &[ReadingUnit],
    key: &[char],
    places: &[std::ops::Range<usize>],
    supplied: &str,
    unit: usize,
    at: usize,
    failed: &mut HashMap<(usize, usize), ()>,
) -> Option<Vec<Option<String>>> {
    if unit == units.len() {
        return (at == key.len()).then(Vec::new);
    }
    if failed.contains_key(&(unit, at)) {
        return None;
    }
    let current = &units[unit];
    let result = if current.kanji {
        // Lindera's own reading first, so that a romanization that agrees keeps its words.
        let agreeing = romaji_match(key, at, &current.keys[0]);
        agreeing
            .into_iter()
            .chain(at + 1..=key.len())
            .filter(|end| *end > at)
            .find_map(|end| {
                let range = places[at].start..places[end - 1].end;
                let kana = supplied_kana(supplied.get(range)?);
                if kana.is_empty()
                    || !kana
                        .chars()
                        .all(|character| wana_kana::utils::is_char_hiragana(character))
                {
                    return None;
                }
                align_supplied(units, key, places, supplied, unit + 1, end, failed).map(
                    |mut rest| {
                        rest.insert(0, Some(kana));
                        rest
                    },
                )
            })
    } else {
        current.keys.iter().find_map(|expected| {
            let end = romaji_match(key, at, expected)?;
            align_supplied(units, key, places, supplied, unit + 1, end, failed).map(|mut rest| {
                rest.insert(0, None);
                rest
            })
        })
    };
    if result.is_none() {
        failed.insert((unit, at), ());
    }
    result
}

/// Where `expected` ends when it is read from `at` in `key`, letting either side write a long
/// vowel once or twice (tōkyō, toukyou, tokyo).
fn romaji_match(key: &[char], at: usize, expected: &[char]) -> Option<usize> {
    let lengthens = |previous: Option<&char>, vowel: char| {
        previous.is_some_and(|previous| {
            *previous == vowel || matches!((*previous, vowel), ('o', 'u') | ('e', 'i'))
        })
    };
    let (mut read, mut position) = (0, at);
    while read < expected.len() {
        if key.get(position) == Some(&expected[read]) {
            read += 1;
            position += 1;
        } else if is_vowel(expected[read])
            && lengthens(
                read.checked_sub(1).map(|read| &expected[read]).or(position
                    .checked_sub(1)
                    .and_then(|position| key.get(position))),
                expected[read],
            )
        {
            read += 1;
        } else if key.get(position).is_some_and(|vowel| {
            is_vowel(*vowel) && position > at && lengthens(key.get(position - 1), *vowel)
        }) {
            position += 1;
        } else {
            return None;
        }
    }
    Some(position)
}

const fn is_vowel(character: char) -> bool {
    matches!(character, 'a' | 'i' | 'u' | 'e' | 'o')
}

/// The letters of a romanization that say how it sounds, each with the bytes of `text` it
/// came from: lower case, long vowels spelled out, and no spaces, marks or apostrophes.
fn romaji_key(text: &str) -> (Vec<char>, Vec<std::ops::Range<usize>>) {
    let mut key = Vec::new();
    let mut places = Vec::new();
    for (start, character) in text.char_indices() {
        let place = start..start + character.len_utf8();
        let letters: &[char] = match character.to_lowercase().next().unwrap_or(character) {
            'ā' | 'â' => &['a', 'a'],
            'ī' | 'î' => &['i', 'i'],
            'ū' | 'û' => &['u', 'u'],
            'ē' | 'ê' => &['e', 'e'],
            'ō' | 'ô' => &['o', 'u'],
            letter if letter.is_ascii_alphanumeric() => {
                key.push(letter);
                places.push(place);
                continue;
            }
            _ => continue,
        };
        for letter in letters {
            key.push(*letter);
            places.push(place.clone());
        }
    }
    // Hepburn writes ん as m before b and p.
    for index in 0..key.len().saturating_sub(1) {
        if key[index] == 'm' && matches!(key[index + 1], 'b' | 'p') {
            key[index] = 'n';
        }
    }
    // A doubled consonant is っ, which a word can end on or a romanization can leave out: the
    // sound is kept once, over the letters of both.
    let mut index = 0;
    while index + 1 < key.len() {
        let (letter, next) = (key[index], key[index + 1]);
        if letter.is_ascii_alphabetic()
            && !is_vowel(letter)
            && !matches!(letter, 'n' | 'm')
            && (next == letter || letter == 't' && next == 'c')
        {
            let start = places[index].start;
            key.remove(index);
            places.remove(index);
            places[index].start = start;
        } else {
            index += 1;
        }
    }
    (key, places)
}

fn japanese_reader_needed(
    text: &str,
    language: Option<&str>,
    show_furigana: bool,
    show_romanization: bool,
) -> bool {
    if !show_furigana && !show_romanization {
        return false;
    }
    let japanese = contains_japanese_script(text)
        && (contains_japanese_kana(text)
            || language.and_then(normalize_language_tag).as_deref() == Some("ja"));
    japanese && (show_romanization || show_furigana && text.chars().any(is_kanji))
}

pub fn release_japanese_reader() {
    *JAPANESE_READER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn clear_japanese_dictionary(directory: &Path) -> std::io::Result<()> {
    let mut reader = JAPANESE_READER.lock().unwrap_or_else(|e| e.into_inner());
    *reader = None;
    // Keep readers closed until deletion finishes, including mapped files on Windows.
    match std::fs::remove_dir_all(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn contains_japanese_kana(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(
            character as u32,
            0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff66..=0xff9f
        )
    })
}

fn contains_japanese_script(text: &str) -> bool {
    contains_japanese_kana(text) || text.chars().any(is_kanji)
}

fn is_kanji(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x2fa1f
    )
}

fn japanese_reading_segments(surface: String, reading: String) -> Vec<JapaneseReadingSegment> {
    let mut runs = Vec::<(String, bool)>::new();
    for character in surface.chars() {
        let is_kanji = is_kanji(character);
        if let Some((text, run_is_kanji)) = runs.last_mut()
            && *run_is_kanji == is_kanji
        {
            text.push(character);
        } else {
            runs.push((character.to_string(), is_kanji));
        }
    }
    if !runs.iter().any(|(_, is_kanji)| *is_kanji) {
        return vec![JapaneseReadingSegment {
            surface,
            furigana: None,
        }];
    }

    let normalized_runs = runs
        .iter()
        .map(|(text, is_kanji)| (!is_kanji).then(|| text.to_hiragana().chars().collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let reading = reading.chars().collect::<Vec<_>>();
    let Some(ranges) = align_japanese_reading_runs(&normalized_runs, &reading, 0, 0) else {
        let reading = (runs.len() == 1).then(|| reading.into_iter().collect());
        return runs
            .into_iter()
            .map(|(surface, is_kanji)| JapaneseReadingSegment {
                surface,
                furigana: is_kanji.then(|| reading.clone()).flatten(),
            })
            .collect();
    };
    runs.into_iter()
        .zip(ranges)
        .map(|((surface, is_kanji), range)| JapaneseReadingSegment {
            surface,
            furigana: is_kanji.then(|| reading[range].iter().collect()),
        })
        .collect()
}

/// A word the dictionary has no reading for keeps its own text as its reading: its kanji have
/// no furigana then, rather than themselves.
fn read_segments(surface: String, reading: String) -> Vec<JapaneseReadingSegment> {
    japanese_reading_segments(surface, reading)
        .into_iter()
        .map(|segment| JapaneseReadingSegment {
            furigana: segment
                .furigana
                .filter(|furigana| !furigana.chars().any(is_kanji)),
            ..segment
        })
        .collect()
}

fn align_japanese_reading_runs(
    normalized_runs: &[Option<Vec<char>>],
    reading: &[char],
    run_index: usize,
    reading_index: usize,
) -> Option<Vec<std::ops::Range<usize>>> {
    align_japanese_reading_runs_cached(
        normalized_runs,
        reading,
        run_index,
        reading_index,
        &mut HashMap::new(),
    )
}

fn align_japanese_reading_runs_cached(
    normalized_runs: &[Option<Vec<char>>],
    reading: &[char],
    run_index: usize,
    reading_index: usize,
    cache: &mut HashMap<(usize, usize), Option<Vec<std::ops::Range<usize>>>>,
) -> Option<Vec<std::ops::Range<usize>>> {
    if let Some(cached) = cache.get(&(run_index, reading_index)) {
        return cached.clone();
    }
    if run_index == normalized_runs.len() {
        return (reading_index == reading.len()).then(Vec::new);
    }
    let result = if let Some(expected) = normalized_runs[run_index].as_deref() {
        let end = reading_index.checked_add(expected.len())?;
        if reading.get(reading_index..end)? != expected {
            None
        } else {
            align_japanese_reading_runs_cached(normalized_runs, reading, run_index + 1, end, cache)
                .map(|mut remaining| {
                    remaining.insert(0, reading_index..end);
                    remaining
                })
        }
    } else {
        let mut aligned = None;
        for end in reading_index + 1..=reading.len() {
            if let Some(mut remaining) = align_japanese_reading_runs_cached(
                normalized_runs,
                reading,
                run_index + 1,
                end,
                cache,
            ) {
                remaining.insert(0, reading_index..end);
                aligned = Some(remaining);
                break;
            }
        }
        aligned
    };
    cache.insert((run_index, reading_index), result.clone());
    result
}

const fn default_true() -> bool {
    true
}

fn default_translation_language() -> String {
    "en".to_string()
}

const fn default_inactive_lyrics_opacity() -> f64 {
    0.34
}

const fn default_inactive_lyrics_scale() -> f64 {
    0.92
}

const fn default_lyrics_line_spacing() -> u16 {
    20
}

fn finite_or(value: f64, default: f64) -> f64 {
    if value.is_finite() { value } else { default }
}

fn valid_lyrics_color(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 6 | 8)
            && digits
                .chars()
                .all(|character| character.is_ascii_hexdigit())
    })
}

pub fn normalize_language_tag(value: &str) -> Option<String> {
    let value = value.trim().replace('_', "-").to_ascii_lowercase();
    if value.is_empty() || matches!(value.as_str(), "und" | "xxx") {
        return None;
    }
    let primary = value.split('-').next().unwrap_or_default();
    let normalized = match primary {
        "eng" => "en",
        "jpn" => "ja",
        "zho" | "chi" => "zh",
        "kor" => "ko",
        "spa" => "es",
        "fra" | "fre" => "fr",
        "deu" | "ger" => "de",
        "ita" => "it",
        "por" => "pt",
        "rus" => "ru",
        other => other,
    };
    Some(normalized.to_string())
}

fn language_matches(candidate: Option<&str>, target: Option<&str>) -> bool {
    match (
        candidate.and_then(normalize_language_tag),
        target.and_then(normalize_language_tag),
    ) {
        (Some(candidate), Some(target)) => candidate == target,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_settings_preserve_flat_defaults_and_provider_order() {
        let mut settings = serde_json::from_str::<Settings>(
            r#"{"external_lyrics_enabled":false,"external_lyrics_providers":["genius","genius","lrclib"],"word_by_word_highlighting":true}"#,
        )
        .expect("settings");
        settings.sanitize();

        assert!(!settings.preferences.external_lyrics_enabled);
        assert!(settings.preferences.karaoke_mode);
        assert!(
            !serde_json::from_str::<Settings>(
                r#"{"external_lyrics_enabled":true,"karaoke_mode":false}"#
            )
            .unwrap()
            .preferences
            .karaoke_mode
        );
        assert!(settings.preferences.prefer_server_lyrics);
        assert!(settings.preferences.save_lyrics_as_sidecar);
        assert_eq!(
            settings.preferences.external_lyrics_providers,
            vec![
                ExternalLyricsProvider::Genius,
                ExternalLyricsProvider::Lrclib
            ]
        );
    }

    #[test]
    fn lyrics_appearance_settings_are_css_safe() {
        let mut settings = Settings {
            preferences: UserPreferences {
                lyrics_font_family: Some(format!("  {}  ", "x".repeat(200))),
                lyrics_highlight_color: Some("red; } * { color: red".to_string()),
                ..UserPreferences::default()
            },
            ..Settings::default()
        };

        settings.sanitize();

        assert_eq!(
            settings
                .preferences
                .lyrics_font_family
                .as_deref()
                .map(str::len),
            Some(128)
        );
        assert_eq!(settings.preferences.lyrics_highlight_color, None);
    }

    #[test]
    fn translation_selection_matches_language_aliases_then_unknown_then_original() {
        let original = document(LyricsRole::Original, Some("ja"), "original");
        let french = document(LyricsRole::Translation, Some("fra"), "français");
        let english = document(LyricsRole::Translation, Some("eng"), "English");
        let bundle = LyricsBundle::from_documents(
            LyricsOrigin::Native,
            vec![original.clone(), french, english],
        );
        let payload = bundle.cache_payload().expect("encode native bundle");
        assert_eq!(
            LyricsBundle::from_cache_payload(&payload),
            Some(bundle.clone())
        );
        let bundle = LyricsBundle::from_cache_payload(&payload).expect("decode native bundle");
        let settings = UserPreferences {
            translations: LyricsTranslations::Instead,
            preferred_translation_language: "en-US".to_string(),
            ..UserPreferences::default()
        };
        assert_eq!(
            bundle
                .selected_document(&settings)
                .map(|document| document.lines[0].text.as_str()),
            Some("English")
        );

        let unknown = document(LyricsRole::Translation, None, "unknown language");
        let bundle =
            LyricsBundle::from_documents(LyricsOrigin::Native, vec![original.clone(), unknown]);
        assert_eq!(
            bundle
                .selected_document(&settings)
                .map(|document| document.lines[0].text.as_str()),
            Some("original")
        );

        let bundle = LyricsBundle::from_documents(
            LyricsOrigin::Native,
            vec![
                original,
                document(LyricsRole::Translation, Some("fr"), "français"),
            ],
        );
        assert_eq!(
            bundle
                .selected_document(&settings)
                .map(|document| document.lines[0].text.as_str()),
            Some("original")
        );
    }

    #[test]
    fn a_translation_shows_neither_the_lyrics_romanization_nor_one_of_unknown_language() {
        let original = document(LyricsRole::Original, Some("ja"), "君の名は");
        let english = document(LyricsRole::Translation, Some("en"), "Your name");
        let romaji = document(LyricsRole::Pronunciation, None, "kimi no na wa");
        let bundle = LyricsBundle::from_documents(
            LyricsOrigin::Native,
            vec![original.clone(), english.clone(), romaji],
        );
        assert!(bundle.pronunciation_for(&original).is_some());
        assert!(bundle.pronunciation_for(&english).is_none());
        let below = UserPreferences {
            translations: LyricsTranslations::Below,
            ..UserPreferences::default()
        };
        assert_eq!(bundle.selected_document(&below), Some(&original));
        assert_eq!(bundle.translation_for(&original, &below), Some(&english));
    }

    #[test]
    fn companion_lines_pair_in_order_or_by_nearest_start() {
        let timed = |lines: &[(&str, u64)]| LyricsDocument {
            role: LyricsRole::Original,
            language: None,
            offset_millis: 0,
            length_millis: None,
            label: None,
            subtitle_file: None,
            lines: lines
                .iter()
                .map(|(text, start)| LyricsLine {
                    text: text.to_string(),
                    start_millis: Some(*start),
                    end_millis: None,
                    cue_lines: Vec::new(),
                })
                .collect(),
            agents: Vec::new(),
        };
        let texts = |paired: Vec<Option<&LyricsLine>>| {
            paired
                .into_iter()
                .map(|line| line.map(|line| line.text.clone()))
                .collect::<Vec<_>>()
        };
        // Word-by-word lyrics start their lines apart from the translation's.
        let words = timed(&[("一", 20_430), ("", 23_000), ("二", 26_410)]);
        let translation = timed(&[("one", 18_680), ("two", 24_640)]);
        assert_eq!(
            texts(companion_lines(&words, Some(&translation))),
            [Some("one".into()), None, Some("two".into())]
        );
        let fewer = timed(&[("two", 25_900)]);
        assert_eq!(
            texts(companion_lines(&words, Some(&fewer))),
            [None, None, Some("two".into())]
        );
    }

    #[test]
    fn a_kanji_without_a_reading_has_no_furigana() {
        assert_eq!(
            read_segments("蕩".to_string(), "蕩".to_string()),
            [JapaneseReadingSegment {
                surface: "蕩".to_string(),
                furigana: None,
            }]
        );
    }

    #[test]
    fn supplied_romanization_reads_kanji_without_the_dictionary() {
        let reading = japanese_reading(
            "あの娘たぶんいいひと",
            Some("ja"),
            true,
            true,
            Some("ano ko tabun ii hito"),
            None,
        )
        .expect("supplied reading");
        assert!(reading.segments.iter().any(|segment| {
            segment.surface == "娘" && segment.furigana.as_deref() == Some("こ")
        }));
        assert_eq!(reading.romanization, "ano ko tabun ii hito");
        let unrelated = japanese_reading(
            "あの娘たぶんいいひと",
            Some("ja"),
            true,
            true,
            Some("unrelated words"),
            None,
        )
        .expect("supplied reading");
        assert!(unrelated.segments.is_empty());
    }

    #[test]
    fn supplied_romanization_reads_kanji_where_it_lines_up_with_the_words() {
        let token = |surface: &str, reading: &str, spoken: Option<&str>| ReadingToken {
            surface: surface.to_string(),
            reading: reading.to_string(),
            spoken: spoken.map(str::to_string),
        };
        let read = |mut tokens: Vec<ReadingToken>, supplied: &str| {
            read_as_supplied(&mut tokens, supplied);
            tokens
                .into_iter()
                .map(|token| token.reading)
                .collect::<Vec<_>>()
        };
        // A song's own reading wins, and the words around it keep their kana.
        assert_eq!(
            read(
                vec![token("汚し", "よごし", None), token("て", "て", None)],
                "kega shi te"
            ),
            ["けがし", "て"]
        );
        assert_eq!(
            read(
                vec![
                    token("運命", "うんめい", None),
                    token("は", "は", Some("わ")),
                    token("？", "？", None)
                ],
                "Sadame wa?"
            ),
            ["さだめ", "は", "？"]
        );
        // Long vowels written once or with a macron still line up.
        assert_eq!(
            read(
                vec![
                    token("東京", "とうきょう", None),
                    token("へ", "へ", Some("え"))
                ],
                "Tōkyō e"
            ),
            ["とうきょう", "へ"]
        );
        assert_eq!(read(vec![token("思う", "おもう", None)], "omo"), ["おもう"]);
        // っ at the end of a word lines up with the doubled sound after it.
        assert_eq!(
            read(
                vec![token("結っ", "ゆっ", None), token("た", "た", None)],
                "yu tta"
            ),
            ["ゆっ", "た"]
        );
        assert_eq!(
            read(
                vec![token("結っ", "むすっ", None), token("た", "た", None)],
                "yutta"
            ),
            ["ゆっ", "た"]
        );
        // A kanji the dictionary cannot read takes its reading from the lyrics.
        assert_eq!(
            read(
                vec![token("揺", "ゆら", None), token("蕩", "蕩", None)],
                "tayutai"
            ),
            ["たゆたい"]
        );
        // Kanji lindera split and the lyrics read as one word become one word.
        assert_eq!(
            read(
                vec![
                    token("で", "で", None),
                    token("一", "いち", None),
                    token("杯", "はい", None)
                ],
                "de i ppa i"
            ),
            ["で", "いっぱい"]
        );
        // A romanization of something else leaves lindera's readings.
        assert_eq!(
            read(
                vec![
                    token("運命", "うんめい", None),
                    token("を", "を", Some("お"))
                ],
                "unrelated words"
            ),
            ["うんめい", "を"]
        );
    }

    #[test]
    fn japanese_readings_are_inferred_once_for_the_complete_document() {
        let mut inferred = document(LyricsRole::Original, None, "君の名は");
        inferred.lines.push(LyricsLine {
            text: "東京".to_string(),
            start_millis: None,
            end_millis: None,
            cue_lines: Vec::new(),
        });
        assert!(inferred.is_japanese_for_readings());

        let tagged = document(LyricsRole::Original, Some("jpn"), "東京");
        assert!(tagged.is_japanese_for_readings());

        let mut inferred_from_cue = document(LyricsRole::Original, None, "東京");
        inferred_from_cue.lines[0].cue_lines.push(LyricsCueLine {
            text: "きみ".to_string(),
            start_millis: None,
            end_millis: None,
            agent_id: None,
            cues: Vec::new(),
        });
        assert!(inferred_from_cue.is_japanese_for_readings());

        let unknown_han = document(LyricsRole::Original, None, "東京");
        assert!(!unknown_han.is_japanese_for_readings());

        let chinese = document(LyricsRole::Original, Some("zh"), "君の名は");
        assert!(!chinese.is_japanese_for_readings());
    }

    #[test]
    fn japanese_documents_do_not_romanize_plain_latin_lines() {
        assert!(
            japanese_reading(
                "Already written in Latin",
                Some("ja"),
                false,
                true,
                None,
                None,
            )
            .is_none()
        );
    }

    #[test]
    fn non_japanese_lyrics_do_not_load_the_japanese_reader() {
        release_japanese_reader();

        assert!(japanese_reading("한국어 가사", Some("ko"), true, true, None, None).is_none());
        assert!(japanese_reading("中文歌词", Some("zh"), true, true, None, None).is_none());
        assert!(japanese_reading("君の名は", Some("ja"), false, false, None, None).is_none());
        assert!(JAPANESE_READER.lock().unwrap().is_none());
    }

    fn document(role: LyricsRole, language: Option<&str>, text: &str) -> LyricsDocument {
        LyricsDocument {
            role,
            language: language.map(str::to_string),
            offset_millis: 0,
            length_millis: None,
            label: None,
            subtitle_file: None,
            lines: vec![LyricsLine {
                text: text.to_string(),
                start_millis: None,
                end_millis: None,
                cue_lines: Vec::new(),
            }],
            agents: Vec::new(),
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn external_lyrics_provider_title(provider: ExternalLyricsProvider) -> String {
    localization::tr(provider.title())
}
