use lofty::tag::{ItemKey, Tag, TagType};

use super::super::lofty::{MetadataWriter, bpm_key, scan_keys};
use super::super::media::{compilation_flag, tag_number};
use super::super::tags::{self, Tags};
use crate::{
    MetadataEdit, MetadataField, MetadataFieldKind, SourceEntityKind, SourceMetadataError,
};

struct Field {
    key: &'static str,
    label: Option<&'static str>,
    item: ItemKey,
    kind: MetadataFieldKind,
    scopes: u8,
    /// The share of the item's values this field holds, for the release type tag: its one
    /// primary type, or its secondary types.
    part: Option<&'static [&'static str]>,
}

/// MusicBrainz's release types. A release type tag holds a primary one, then secondary ones.
const PRIMARY_RELEASE_TYPES: &[&str] = &["Album", "Single", "EP", "Broadcast", "Other"];
const SECONDARY_RELEASE_TYPES: &[&str] = &[
    "Compilation",
    "Soundtrack",
    "Spokenword",
    "Interview",
    "Audiobook",
    "Audio drama",
    "Live",
    "Remix",
    "DJ-mix",
    "Mixtape/Street",
    "Demo",
    "Field recording",
];

/// A flag is set, cleared or absent, and an absent one leaves the answer to other tags.
const FLAG: &[&str] = &["Yes", "No"];

/// The values of the release type tag `values` this field holds, as written.
fn part_values(values: &[String], field: &Field) -> Vec<String> {
    let primary = field.part == Some(PRIMARY_RELEASE_TYPES);
    values
        .iter()
        .flat_map(|value| value.split(';'))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter(|value| {
            PRIMARY_RELEASE_TYPES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(value))
                == primary
        })
        .map(str::to_owned)
        .collect()
}

/// What ends one value of a list field: a genre also ends at a comma, where a scan splits it.
fn separators(key: &str) -> &'static [&'static str] {
    if key == "genre" { &[";", ","] } else { &[";"] }
}

/// Whether two fields edit the same values of a tag.
fn same(a: &Field, b: &Field) -> bool {
    a.item == b.item && a.part == b.part
}

macro_rules! fields {
    ($($definition:tt),* $(,)?) => { const FIELDS: &[Field] = &[$(fields!(@field $definition)),*]; };
    (@field ($key:literal, $item:ident, $kind:ident, $scopes:literal)) => {
        Field { key: $key, label: None, item: ItemKey::$item,
            kind: MetadataFieldKind::$kind, scopes: $scopes, part: None }
    };
    (@field ($key:literal, $label:literal, $item:ident, $kind:ident, $scopes:literal)) => {
        Field { key: $key, label: Some($label), item: ItemKey::$item,
            kind: MetadataFieldKind::$kind, scopes: $scopes, part: None }
    };
    (@field ($key:literal, $label:literal, $item:ident, $kind:ident, $scopes:literal, $part:ident)) => {
        Field { key: $key, label: Some($label), item: ItemKey::$item,
            kind: MetadataFieldKind::$kind, scopes: $scopes, part: Some($part) }
    };
}

// Scope bits are track, album and artist. Artist identity remains in its role-aware editor.
fields![
    ("title", TrackTitle, Text, 1),
    ("title", AlbumTitle, Text, 2),
    ("sort_title", TrackTitleSortOrder, Text, 1),
    ("sort_title", AlbumTitleSortOrder, Text, 2),
    ("artist", TrackArtist, Text, 3),
    ("album", AlbumTitle, Text, 1),
    ("album_artist", AlbumArtist, Text, 3),
    ("track_number", TrackNumber, Number, 1),
    ("disc_number", DiscNumber, Number, 1),
    ("genre", Genre, List, 7),
    ("comment", Comment, Text, 7),
    ("bpm", IntegerBpm, Number, 1),
    ("musicbrainz_recording_id", MusicBrainzRecordingId, Text, 1),
    ("musicbrainz_release_track_id", MusicBrainzTrackId, Text, 1),
    ("musicbrainz_album_id", MusicBrainzReleaseId, Text, 3),
    (
        "musicbrainz_release_group_id",
        MusicBrainzReleaseGroupId,
        Text,
        3
    ),
    ("musicbrainz_artist_id", MusicBrainzArtistId, Text, 1),
    ("recording_date", "Date", RecordingDate, Date, 3),
    ("release_date", "Release date", ReleaseDate, Date, 3),
    (
        "original_release_date",
        "Original release date",
        OriginalReleaseDate,
        Date,
        3
    ),
    ("composer", "Composer", Composer, List, 3),
    ("composer_sort", "Composer sort", ComposerSortOrder, Text, 3),
    ("performer", "Performer", Performer, List, 3),
    ("artist_sort", "Artist sort", TrackArtistSortOrder, Text, 3),
    (
        "album_artist_sort",
        "Album artist sort",
        AlbumArtistSortOrder,
        Text,
        3
    ),
    ("album_sort", "Album sort", AlbumTitleSortOrder, Text, 1),
    ("disc_subtitle", "Disc subtitle", SetSubtitle, Text, 1),
    ("grouping", "Grouping", ContentGroup, Text, 3),
    ("track_total", "Total tracks", TrackTotal, Number, 3),
    ("disc_total", "Total discs", DiscTotal, Number, 3),
    ("label", "Record label", Label, List, 3),
    ("compilation", "Compilation", FlagCompilation, Boolean, 3),
    (
        "release_type",
        "Release type",
        MusicBrainzReleaseType,
        Text,
        3,
        PRIMARY_RELEASE_TYPES
    ),
    (
        "secondary_release_types",
        "Secondary release types",
        MusicBrainzReleaseType,
        List,
        3,
        SECONDARY_RELEASE_TYPES
    ),
    (
        "musicbrainz_album_artist_id",
        "MusicBrainz album artist ID",
        MusicBrainzReleaseArtistId,
        List,
        3
    ),
    ("mood", "Mood", Mood, List, 7),
    ("key", "Musical key", InitialKey, Text, 3),
    ("copyright", "Copyright", CopyrightMessage, Text, 7),
];

/// The item a field edits in `tag_type`: grouping's is the one the scan reads.
fn item(field: &Field, tag_type: TagType) -> ItemKey {
    if field.item == ItemKey::ContentGroup {
        super::super::lofty::grouping_key(tag_type)
    } else if field.key == "bpm" {
        bpm_key(tag_type).unwrap_or(field.item)
    } else {
        field.item
    }
}

/// The scan's tag that holds what `item` is written as in `tag_type`.
fn scanned(tag_type: TagType, item: ItemKey) -> Option<&'static str> {
    scan_keys(item.map_key(tag_type)?)
        .iter()
        .find_map(|key| tags::named(key))
}

/// The keys a scan reads `item`'s tag from other than the one it is written under. Left in
/// the file, the first of them a scan meets would be read in place of an edit.
pub(super) fn shadows(tag_type: TagType, item: ItemKey) -> Vec<String> {
    let (Some(written), Some(name)) = (item.map_key(tag_type), scanned(tag_type, item)) else {
        return Vec::new();
    };
    let written = scan_keys(written);
    tags::aliases(name)
        .iter()
        .filter(|alias| !written.iter().any(|key| key == *alias))
        .map(|alias| (*alias).to_owned())
        .collect()
}

/// A field's value in a file saved with a tag of `tag_type`: the one a scan reads from the
/// key the field is written under.
fn value(tags: &Tags, tag_type: TagType, field: &Field) -> String {
    let Some(name) = scanned(tag_type, item(field, tag_type)) else {
        return String::new();
    };
    let number = |value: Option<&str>| {
        tag_number(value)
            .filter(|number| *number > 0)
            .map(|number| number.to_string())
            .unwrap_or_default()
    };
    match field.key {
        "track_number" | "disc_number" => number(tags.first(name)),
        // A total follows its number after a slash, or else has a tag of its own.
        "track_total" | "disc_total" => {
            let numbered = name.strip_suffix("total").unwrap_or(name);
            number(
                tags.first(numbered)
                    .and_then(|value| value.split_once('/'))
                    .map(|(_, total)| total)
                    .or_else(|| tags.first(name).filter(|_| name != numbered)),
            )
        }
        "bpm" => tags.first(name).unwrap_or_default().to_owned(),
        "compilation" => compilation_flag(tags.first(name))
            .map(|set| FLAG[usize::from(!set)].to_owned())
            .unwrap_or_default(),
        // The credit list names the artists where the file has one.
        "artist" if !tags.all("artists").is_empty() => tags.all("artists").join("; "),
        _ if field.part.is_some() => part_values(tags.all(name), field).join("; "),
        _ => tags.all(name).join("; "),
    }
}

fn writable(writer: MetadataWriter, field: &Field) -> bool {
    let tag_type = writer.file_type().primary_tag_type();
    if field.key == "bpm" {
        bpm_key(tag_type).is_some()
    } else {
        let item = item(field, tag_type);
        writer.metadata_key_is_writable(item)
            && (field.label.is_none() || canonical(tag_type, item))
    }
}

fn canonical(tag_type: TagType, key: ItemKey) -> bool {
    matches!(
        key,
        ItemKey::TrackNumber | ItemKey::DiscNumber | ItemKey::TrackTotal | ItemKey::DiscTotal
    ) || key
        .map_key(tag_type)
        .and_then(|key| ItemKey::from_key(tag_type, key))
        .is_none_or(|canonical| canonical == key)
}

/// The fields of `scope` with the values a scan reads from the file's `tags`. `tag_type` is
/// the type of the tag a save writes them to.
pub(super) fn read(
    tags: &Tags,
    tag_type: Option<TagType>,
    writer: Option<MetadataWriter>,
    scope: u8,
) -> Vec<MetadataField> {
    FIELDS
        .iter()
        .filter(|field| field.scopes & scope != 0)
        .filter_map(|field| {
            if field.label.is_some()
                && tag_type.is_some_and(|tag_type| !canonical(tag_type, item(field, tag_type)))
            {
                return None;
            }
            let writable = writer.is_some_and(|writer| writable(writer, field));
            let value = tag_type
                .map(|tag_type| value(tags, tag_type, field))
                .unwrap_or_default();
            let flag = field.kind == MetadataFieldKind::Boolean;
            (field.label.is_none() || writable || !value.is_empty()).then(|| {
                let mut metadata =
                    MetadataField::new(field.key, value.trim().to_string(), writable);
                if let Some(label) = field.label {
                    metadata.label = label.into();
                }
                metadata.kind = field.kind;
                if field.kind == MetadataFieldKind::List {
                    metadata.separators = (separators(field.key).iter())
                        .map(|separator| (*separator).to_owned())
                        .collect();
                }
                metadata.with_options(if flag {
                    FLAG
                } else {
                    field.part.unwrap_or_default()
                })
            })
        })
        .collect()
}

/// Writes the edit's fields to `tag`, of a file whose tags a scan reads as `tags`. Answers the
/// file's keys that would be read in place of what it wrote.
pub(super) fn apply(
    tag: &mut Tag,
    writer: MetadataWriter,
    edit: &MetadataEdit,
    tags: &Tags,
) -> Result<Vec<String>, SourceMetadataError> {
    let tag_type = writer.file_type().primary_tag_type();
    let mut stale = Vec::new();
    let scope = match edit.kind {
        SourceEntityKind::Track => 1,
        SourceEntityKind::Album => 2,
        SourceEntityKind::Artist => 4,
    };
    for (key, value) in &edit.changes {
        if scope == 4
            && matches!(
                key.as_str(),
                "title" | "sort_title" | "musicbrainz_artist_id"
            )
        {
            continue;
        }
        // The rating is written beside the tag's items, in each format's own way.
        if key == crate::RATING_FIELD {
            continue;
        }
        let field = FIELDS
            .iter()
            .find(|field| field.key == key && field.scopes & scope != 0)
            .filter(|field| writable(writer, field))
            .ok_or(SourceMetadataError::Unavailable)?;
        let value = value.trim();
        let label = field
            .label
            .map(str::to_string)
            .unwrap_or_else(|| MetadataField::new(key, "", false).label);
        if key == "title" && value.is_empty() {
            return Err(SourceMetadataError::Write("Add a title".into()));
        }
        if field.kind == MetadataFieldKind::Number && !value.is_empty() {
            let number = value
                .parse::<u32>()
                .map_err(|_| SourceMetadataError::Write(format!("Invalid {}: {value}", label)))?;
            if matches!(key.as_str(), "track_number" | "disc_number" | "bpm")
                && (number == 0 || number > u32::from(u16::MAX))
            {
                return Err(SourceMetadataError::Write(format!(
                    "Invalid {label}: {value}"
                )));
            }
            if tag_type == TagType::Mp4Ilst && number > u32::from(u16::MAX) {
                return Err(SourceMetadataError::Write(format!(
                    "{} exceeds the MP4 limit: {value}",
                    label
                )));
            }
        }
        if key == "bpm" {
            tag.remove_key(ItemKey::Bpm);
            tag.remove_key(ItemKey::IntegerBpm);
        }
        let item = item(field, tag_type);
        stale.extend(shadows(tag_type, item));
        let list = |tag: &mut Tag, item| {
            for value in tags::split(value, separators(key)) {
                // ID3 credits use TIPL instead of ordinary key mappings.
                tag.push_unchecked(lofty::tag::TagItem::new(
                    item,
                    lofty::tag::ItemValue::Text(value.into()),
                ));
            }
        };
        // Artist reads prefer the credit list, so an edit rewrites it where the file has one.
        if key == "artist" && !tags.all("artists").is_empty() {
            tag.remove_key(ItemKey::TrackArtists);
            list(tag, ItemKey::TrackArtists);
            stale.extend(shadows(tag_type, ItemKey::TrackArtists));
        }
        if field.part.is_some() {
            // The tag keeps the other field's values: the primary type first, as Picard
            // writes them.
            let other = FIELDS
                .iter()
                .find(|other| other.item == item && other.part.is_some() && !same(other, field))
                .map(|other| {
                    part_values(
                        scanned(tag_type, item).map_or(&[], |name| tags.all(name)),
                        other,
                    )
                })
                .unwrap_or_default();
            let own = value
                .split(';')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let (primary, secondary) = if field.part == Some(PRIMARY_RELEASE_TYPES) {
                (own, other)
            } else {
                (other, own)
            };
            tag.remove_key(item);
            for value in primary.into_iter().chain(secondary) {
                tag.push_unchecked(lofty::tag::TagItem::new(
                    item,
                    lofty::tag::ItemValue::Text(value.to_lowercase()),
                ));
            }
            continue;
        }
        tag.remove_key(item);
        if !value.is_empty() {
            match field.kind {
                MetadataFieldKind::Boolean => {
                    let value = match value {
                        "Yes" => "1",
                        "No" => "0",
                        _ => {
                            return Err(SourceMetadataError::Write(format!(
                                "Invalid {}: {value}",
                                label
                            )));
                        }
                    };
                    tag.insert_text(item, value.into());
                }
                MetadataFieldKind::List => list(tag, item),
                _ => {
                    if field.label.is_none() {
                        tag.insert_unchecked(lofty::tag::TagItem::new(
                            item,
                            lofty::tag::ItemValue::Text(value.into()),
                        ));
                    } else {
                        tag.insert_text(item, value.into());
                    }
                }
            }
        }
    }
    Ok(stale)
}

pub(super) fn project(edit: &MetadataEdit) -> crate::MetadataChanges {
    let scope = match edit.kind {
        SourceEntityKind::Track => 1,
        SourceEntityKind::Album => 2,
        SourceEntityKind::Artist => 4,
    };
    edit.changes
        .iter()
        .filter_map(|(key, value)| {
            let field = FIELDS
                .iter()
                .find(|field| field.key == key && field.scopes & scope != 0)?;
            let track = FIELDS
                .iter()
                .find(|track| same(track, field) && track.scopes & 1 != 0)?;
            Some((track.key.to_string(), value.clone()))
        })
        .collect()
}

pub(super) fn scope_fields(
    kind: SourceEntityKind,
    track: &crate::MetadataDraft,
) -> Vec<MetadataField> {
    let scope = if kind == SourceEntityKind::Album {
        2
    } else {
        4
    };
    FIELDS
        .iter()
        .filter(|field| field.scopes & scope != 0)
        .filter_map(|field| {
            let canonical = FIELDS
                .iter()
                .find(|track| same(track, field) && track.scopes & 1 != 0)?;
            let original = track
                .fields
                .iter()
                .find(|track| track.key == canonical.key)?;
            let mut metadata =
                MetadataField::new(field.key, original.value.clone(), original.writable);
            metadata.kind = field.kind;
            metadata.options.clone_from(&original.options);
            if let Some(label) = field.label {
                metadata.label = label.into();
            }
            Some(metadata)
        })
        .collect()
}

pub(super) fn scope_values(
    kind: SourceEntityKind,
    values: &crate::MetadataChanges,
) -> crate::MetadataChanges {
    let scope = match kind {
        SourceEntityKind::Track => 1,
        SourceEntityKind::Album => 2,
        SourceEntityKind::Artist => 4,
    };
    FIELDS
        .iter()
        .filter(|field| field.scopes & scope != 0)
        .filter_map(|field| {
            let track = FIELDS
                .iter()
                .find(|track| same(track, field) && track.scopes & 1 != 0)?;
            Some((field.key.to_string(), values.get(track.key)?.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved field is read back only if the scan's table knows the key it was written under,
    /// and reads it as no other field's.
    #[test]
    fn every_editor_field_is_written_under_a_key_the_scan_reads() {
        let mut unread = Vec::new();
        for tag_type in [
            TagType::Id3v2,
            TagType::VorbisComments,
            TagType::Mp4Ilst,
            TagType::Ape,
            TagType::RiffInfo,
        ] {
            let mut read = std::collections::BTreeMap::new();
            for field in FIELDS.iter().filter(|field| field.scopes & 1 != 0) {
                let item = item(field, tag_type);
                let Some(key) = item.map_key(tag_type) else {
                    continue;
                };
                // A total shares its number's key; no other two fields share a tag.
                let shared = scanned(tag_type, item)
                    .filter(|_| field.part.is_none() && canonical(tag_type, item))
                    .and_then(|name| read.insert(name, key))
                    .is_some_and(|other| other != key);
                if scanned(tag_type, item).is_none() || shared {
                    unread.push(format!("{tag_type:?} {} -> {key}", field.key));
                }
            }
        }
        assert!(unread.is_empty(), "{unread:#?}");
    }
}
