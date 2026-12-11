//! The fields a library list shows, sorts by and saves in its settings.

use serde::{Deserialize, Serialize};

/// A column, card text or sort of a library list. Saved settings name these variants, so their
/// serde names stay.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum LibraryField {
    RowIndex,
    Image,
    Title,
    TitleMerged,
    Artist,
    AlbumArtist,
    Album,
    Year,
    ReleaseDate,
    DateAdded,
    DateModified,
    DateFavorited,
    LastPlayed,
    PlayCount,
    UserRating,
    Genre,
    Grouping,
    Bpm,
    Bitrate,
    SampleRate,
    BitDepth,
    Channels,
    Format,
    FilePath,
    Source,
    TrackNumber,
    DiscNumber,
    SongCount,
    AlbumCount,
    Duration,
    Favorite,
    /// What analysis measured from the track's audio: its loudness range, whether all of it
    /// decodes, and how long the decoded audio is.
    LoudnessRange,
    Integrity,
    DecodedLength,
    Tools,
}

impl LibraryField {
    /// Whether plays move a list sorted by this field.
    pub fn activity_sensitive(self) -> bool {
        matches!(self, Self::PlayCount | Self::LastPlayed)
    }

    /// Whether the field shows what analysis measures from a track's audio, alone or where
    /// its tags say nothing.
    pub fn measured(self) -> bool {
        matches!(
            self,
            Self::Bpm | Self::LoudnessRange | Self::Integrity | Self::DecodedLength
        )
    }

    /// The sort this field orders by: a field no list sorts by orders by title.
    pub(crate) fn sort(self) -> Self {
        match self {
            Self::Image | Self::TitleMerged | Self::FilePath | Self::Grouping | Self::Tools => {
                Self::Title
            }
            field => field,
        }
    }
}
