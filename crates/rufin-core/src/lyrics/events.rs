use std::path::PathBuf;
use std::sync::Arc;

use playback::CurrentMediaId;
use sources::SourceMetadataError;

use ::lyrics::{LyricsDocument, LyricsOrigin, LyricsQuery, LyricsSearchResult};

#[derive(Clone, Debug)]
pub enum CurrentLyricsContent {
    Instrumental,
    Document {
        document: Arc<LyricsDocument>,
        prepared: Arc<::lyrics::PreparedLyrics>,
        /// The video's subtitles to choose from; the document shows those with its label.
        subtitles: Vec<LyricsSubtitle>,
        /// The lyrics have lines of their own besides a video's subtitles.
        own_lines: bool,
        /// The lyrics editor's state while it is open.
        editing: Option<LyricsEditing>,
    },
}

/// Where the lyrics editor is in its work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LyricsEditing {
    pub can_undo: bool,
    pub can_redo: bool,
    /// The line timing goes to next.
    pub next_line: Option<u32>,
}

/// What shows on a video's picture, as its Subtitles menu offers it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum VideoSubtitle {
    Off,
    /// The lyrics' own lines.
    Lyrics,
    /// The video's subtitles with this label, shown as lyrics.
    Subtitles {
        label: String,
    },
    /// A subtitle track of the file, which the player draws.
    Track {
        id: String,
    },
}

/// One choice of a video's Subtitles menu.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct VideoSubtitleChoice {
    pub subtitle: VideoSubtitle,
    /// Its name, as the menu shows it.
    pub title: String,
    pub active: bool,
}

/// Subtitles of a video a person can pick: by their label, in their language.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LyricsSubtitle {
    /// The file or the track they came from; empty for a track without a name.
    pub label: String,
    pub language: Option<String>,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub enum CurrentLyrics {
    Cleared,
    Loading {
        media_id: CurrentMediaId,
    },
    Ready {
        media_id: CurrentMediaId,
        content: Option<CurrentLyricsContent>,
        origin: Option<LyricsOrigin>,
    },
}

impl Default for CurrentLyrics {
    fn default() -> Self {
        Self::Cleared
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub enum LyricsEvent {
    JapaneseDictionaryChanged(::lyrics::JapaneseDictionaryStatus),
    SearchFinished {
        media_id: CurrentMediaId,
        query: LyricsQuery,
        result: Result<Vec<LyricsSearchResult>, String>,
    },
    Saved {
        media_id: CurrentMediaId,
        path: PathBuf,
    },
    SourceSaveFailed {
        media_id: CurrentMediaId,
        error: SourceMetadataError,
    },
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl CurrentLyrics {
    pub fn media_id(&self) -> Option<CurrentMediaId> {
        match self {
            Self::Cleared => None,
            Self::Loading { media_id } | Self::Ready { media_id, .. } => Some(media_id.clone()),
        }
    }

    pub fn document_changed(&self, previous: Option<Arc<CurrentLyrics>>) -> bool {
        self.shows_other_lyrics(previous.as_deref().unwrap_or(&Self::Cleared))
    }

    pub fn text(&self, offset: i64) -> Option<String> {
        self.document()
            .1
            .map(|document| ::lyrics::lyrics_to_lrc_text(document, offset))
    }
}

impl CurrentLyrics {
    /// Whether these lyrics are another track's or another document than `previous`: a
    /// client's lyrics offset starts again at 0 then.
    pub fn shows_other_lyrics(&self, previous: &CurrentLyrics) -> bool {
        self.document() != previous.document()
    }

    fn document(&self) -> (Option<&str>, Option<&Arc<LyricsDocument>>) {
        match self {
            Self::Cleared => (None, None),
            Self::Loading { media_id } => (Some(&media_id.media_uri), None),
            Self::Ready {
                media_id, content, ..
            } => (
                Some(&media_id.media_uri),
                match content {
                    Some(CurrentLyricsContent::Document { document, .. }) => Some(document),
                    _ => None,
                },
            ),
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl LyricsEvent {
    pub fn media_id(&self) -> Option<CurrentMediaId> {
        match self {
            Self::SearchFinished { media_id, .. }
            | Self::Saved { media_id, .. }
            | Self::SourceSaveFailed { media_id, .. } => Some(media_id.clone()),
            Self::JapaneseDictionaryChanged(_) => None,
        }
    }
    pub fn query(&self) -> Option<LyricsQuery> {
        match self {
            Self::SearchFinished { query, .. } => Some(query.clone()),
            _ => None,
        }
    }
    pub fn results(&self) -> Vec<LyricsSearchResult> {
        match self {
            Self::SearchFinished {
                result: Ok(results),
                ..
            } => results.clone(),
            _ => Vec::new(),
        }
    }
    pub fn error(&self) -> Option<String> {
        match self {
            Self::SearchFinished {
                result: Err(error), ..
            } => Some(error.clone()),
            Self::SourceSaveFailed { error, .. } => Some(super::lyrics_save_failure_text(error)),
            _ => None,
        }
    }
    pub fn saved(&self) -> bool {
        matches!(self, Self::Saved { .. })
    }
    pub fn dictionary_status(&self) -> Option<::lyrics::JapaneseDictionaryStatus> {
        match self {
            Self::JapaneseDictionaryChanged(status) => Some(status.clone()),
            _ => None,
        }
    }
}
