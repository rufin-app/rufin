use super::{HomeBlockKind, LibraryField, LibraryListKey};

pub fn audio_source_label(format: Option<&str>, path: Option<&str>) -> Option<String> {
    let extension = path
        .map(|path| {
            if path.contains(['?', '#'])
                && url::Url::parse(path)
                    .is_ok_and(|uri| uri.scheme().len() > 1 && !uri.cannot_be_a_base())
            {
                path.split(['?', '#']).next().unwrap_or(path)
            } else {
                path
            }
        })
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .and_then(|path| std::path::Path::new(path).extension())
        .and_then(|extension| extension.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let value = format
        .map(|format| {
            let mut parts = format.split(';');
            let media_type = parts.next().unwrap_or(format).trim();
            parts
                .find_map(|parameter| {
                    let (key, value) = parameter.trim().split_once('=')?;
                    (key.trim().eq_ignore_ascii_case("codecs"))
                        .then_some(value.trim().trim_matches('"'))
                })
                .unwrap_or(media_type)
        })
        .and_then(|value| value.rsplit('/').next())
        .map(|value| value.trim().trim_start_matches('.'))
        .filter(|value| !value.is_empty())
        .or(extension)?;
    let value = if value.contains(',') {
        extension
            .filter(|extension| {
                value
                    .split(',')
                    .any(|alias| alias.trim().eq_ignore_ascii_case(extension))
            })
            .unwrap_or_else(|| value.split(',').next().unwrap_or(value).trim())
    } else {
        value
    };
    if value.is_empty() {
        return None;
    }
    Some(match value.to_ascii_lowercase().as_str() {
        "mpeg" | "mpga" => "MP3".to_string(),
        other => other.to_ascii_uppercase(),
    })
}

/// Where the playing audio comes from, as the player and the track details show it.
pub fn delivery_label(delivery: playback::StreamDelivery) -> &'static str {
    match delivery {
        playback::StreamDelivery::Local => msgid("Local"),
        playback::StreamDelivery::Cached => msgid("Cached"),
        playback::StreamDelivery::Streaming => msgid("Streaming"),
    }
}

pub fn now_playing_labels(
    media: Option<&playback::CurrentMedia>,
    output_name: Option<&str>,
) -> Vec<String> {
    let Some(media) = media else {
        return Vec::new();
    };
    // A radio station has one label: how its stream is encoded.
    if let Some(live) = &media.live {
        return crate::stations::format(
            live,
            media
                .stream
                .as_ref()
                .and_then(|stream| stream.format.as_deref()),
        )
        .into_iter()
        .collect();
    }
    let mut labels = Vec::new();
    let original = audio_source_label(
        media.row.track.metadata.source_format.as_deref(),
        Some(&media.row.track.media_uri),
    );
    let same_format = media.stream.as_ref().is_none_or(|stream| {
        !stream.transcoded
            && stream.format.as_ref().is_none_or(|format| {
                original
                    .as_deref()
                    .and_then(crate::playback::audio_mime)
                    .is_some_and(|original| {
                        original == *format || original.split(';').next() == Some(format.as_str())
                    })
            })
    });
    let format = if same_format {
        original
    } else {
        media
            .stream
            .as_ref()
            .and_then(|stream| audio_source_label(stream.format.as_deref(), None))
    };
    labels.extend(
        media
            .row
            .track
            .metadata
            .year
            .filter(|year| *year > 0)
            .map(|year| year.to_string()),
    );
    // One label for the audio format and one for where it plays.
    let mut audio = Vec::from_iter(format);
    if same_format {
        let properties = &media.row.track.metadata.audio_properties;
        audio.extend(
            properties
                .bit_depth
                .filter(|bits| *bits > 0)
                .map(|bits| format!("{bits} bit")),
        );
        audio.extend(
            properties
                .sample_rate_hz
                .filter(|rate| *rate > 0)
                .map(|rate| format!("{} kHz", f64::from(rate) / 1000.0)),
        );
    } else {
        audio.extend(
            (media.stream.as_ref())
                .and_then(|stream| stream.bitrate_kbps)
                .filter(|rate| *rate > 0)
                .map(|rate| format!("{rate} kbps")),
        );
    }
    let mut place = Vec::from_iter(output_name.map(str::to_owned));
    if let Some(stream) = &media.stream {
        place.push(localization::tr(delivery_label(stream.delivery)));
        if stream.bitstream {
            place.push(localization::tr(msgid("Bitstream")));
        }
        // What a held output does with the samples.
        place.extend(
            stream
                .verdict
                .as_ref()
                .map(verdict_label)
                .map(localization::tr),
        );
    }
    labels.extend(
        [audio, place]
            .into_iter()
            .filter(|group| !group.is_empty())
            .map(|group| group.join(" · ")),
    );
    labels
}

fn verdict_label(verdict: &playback::OutputVerdict) -> &'static str {
    match verdict {
        playback::OutputVerdict::BitPerfect => msgid("Bit-perfect"),
        playback::OutputVerdict::Exclusive => msgid("Exclusive"),
        playback::OutputVerdict::Altered { .. } => msgid("Altered"),
    }
}

/// What the playing stream gets from the held output, as the check beside the Bit-perfect
/// switch shows it; None while nothing plays on a held output.
pub fn output_check(media: Option<&playback::CurrentMedia>) -> Option<String> {
    output_verdict(media).map(|line| line.text())
}

/// How a status line beside the Bit-perfect switch reads: its lead, which a client colors by
/// its tone, and what follows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerdictLine {
    pub label: String,
    pub tone: VerdictTone,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerdictTone {
    /// Every sample reaches the output unchanged.
    Unchanged,
    /// The samples change on their way.
    Altered,
    Plain,
}

impl VerdictLine {
    pub fn text(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{} · {detail}", self.label),
            None => self.label.clone(),
        }
    }
}

/// What reaches the held output of the playing stream: the verdict, then what changed of an
/// altered stream, or what an unchanged one plays as.
pub fn output_verdict(media: Option<&playback::CurrentMedia>) -> Option<VerdictLine> {
    let stream = media?.stream.as_ref()?;
    let verdict = stream.verdict.as_ref()?;
    let label = localization::tr(verdict_label(verdict));
    Some(match verdict {
        playback::OutputVerdict::Altered { changes } => VerdictLine {
            label,
            tone: VerdictTone::Altered,
            detail: Some(output_alterations_text(changes)),
        },
        _ => VerdictLine {
            label,
            tone: if matches!(verdict, playback::OutputVerdict::BitPerfect) {
                VerdictTone::Unchanged
            } else {
                VerdictTone::Plain
            },
            detail: stream.held_format.as_ref().map(held_format_text),
        },
    })
}

/// The tip beside the Bit-perfect switch: what holding an output does to everything else on it,
/// and that the switch is for listening sessions.
pub fn bit_perfect_tip() -> String {
    format!(
        "{} {}",
        output_holding_text(),
        localization::tr("This is not meant to be used as an always-on setting.")
    )
}

/// Where Rufin's documentation explains bit-perfect playback.
pub const BIT_PERFECT_DOCS_URL: &str = "https://rufin.app/docs/playback/bit-perfect/";

/// The status beside the Bit-perfect switch of the chosen output: the check under way or why
/// it failed, then while it plays what reaches the output; nothing otherwise.
pub fn bit_perfect_row_line(
    view: Option<&playback::BitPerfectOutputView>,
    media: Option<&playback::CurrentMedia>,
) -> Option<VerdictLine> {
    match view {
        Some(view) if view.checking || view.failed => Some(VerdictLine {
            label: view.status.clone(),
            tone: VerdictTone::Plain,
            detail: None,
        }),
        Some(view) if view.on => output_verdict(media),
        _ => None,
    }
}

/// The status beside the Bit-perfect switch as plain text.
pub fn bit_perfect_row_status(
    view: Option<&playback::BitPerfectOutputView>,
    media: Option<&playback::CurrentMedia>,
) -> Option<String> {
    bit_perfect_row_line(view, media).map(|line| line.text())
}

/// A verdict with what changed, as the check beside the Bit-perfect switch and the output's
/// setup show it.
pub fn verdict_text(verdict: &playback::OutputVerdict) -> String {
    let label = localization::tr(verdict_label(verdict));
    match verdict {
        playback::OutputVerdict::Altered { changes } => {
            format!("{label} · {}", output_alterations_text(changes))
        }
        _ => label,
    }
}

/// What a held output plays a stream as: "24 bit 96 kHz", "DSD64", or "DSD64 as DoP" where it
/// carries the DSD packed into PCM samples.
fn held_format_text(format: &playback::HeldFormat) -> String {
    match format {
        playback::HeldFormat::Pcm { tuple } => localization::tr("{bits} bit {rate} kHz")
            .replace("{bits}", &tuple.valid_bits.to_string())
            .replace("{rate}", &kilohertz(tuple.rate)),
        playback::HeldFormat::Dsd { tuple } => dsd_name(tuple.rate),
        playback::HeldFormat::Dop { tuple } => {
            localization::tr("{dsd} as DoP").replace("{dsd}", &dsd_name(tuple.rate * 16))
        }
    }
}

/// A DSD rate by its multiple of the CD's: "DSD64". The 48 kHz family's rates read the same.
fn dsd_name(rate: u32) -> String {
    let base = if rate % 44_100 == 0 { 44_100 } else { 48_000 };
    format!("DSD{}", rate / base)
}

/// What a held output plays unchanged: "16 and 24 bit at 44.1, 48 and 96 kHz", then the DSD it
/// takes as DSD itself: "DSD64 and DSD128".
pub fn output_offers(held: &playback::HeldOutput) -> String {
    let tuples = &held.tuples;
    let pcm = pcm_offers(tuples);
    let mut dsd = held
        .dsd
        .iter()
        .map(|tuple| tuple.rate)
        .filter(|rate| rate % 44_100 == 0)
        .collect::<Vec<_>>();
    dsd.sort_unstable();
    dsd.dedup();
    if dsd.is_empty() {
        pcm
    } else {
        format!("{pcm}, {}", spoken_list(dsd.into_iter().map(dsd_name)))
    }
}

fn pcm_offers(tuples: &[playback::OutputTuple]) -> String {
    let mut bits = tuples
        .iter()
        .map(|tuple| tuple.valid_bits)
        .collect::<Vec<_>>();
    bits.sort_unstable();
    bits.dedup();
    let mut rates = tuples.iter().map(|tuple| tuple.rate).collect::<Vec<_>>();
    rates.sort_unstable();
    rates.dedup();
    localization::tr("{bits} bit at {rates} kHz")
        .replace("{bits}", &spoken_list(bits.iter().map(u8::to_string)))
        .replace(
            "{rates}",
            &spoken_list(
                rates
                    .iter()
                    .map(|rate| (f64::from(*rate) / 1000.0).to_string()),
            ),
        )
}

/// The rates an output plays unchanged, short: "Bit-perfect at 44.1 and 48 kHz", or the span
/// of many: "Bit-perfect at 8–768 kHz".
fn bit_perfect_at(rates: &[u32]) -> String {
    let mut rates = rates.to_vec();
    rates.sort_unstable();
    rates.dedup();
    let rates = match rates.as_slice() {
        [first, .., last] if rates.len() > 3 => localization::tr("{low}–{high}")
            .replace("{low}", &kilohertz(*first))
            .replace("{high}", &kilohertz(*last)),
        _ => spoken_list(rates.iter().map(|rate| kilohertz(*rate))),
    };
    localization::tr("Bit-perfect at {rates} kHz").replace("{rates}", &rates)
}

/// A rate in kilohertz as core words it: "44.1".
fn kilohertz(rate: u32) -> String {
    (f64::from(rate) / 1000.0).to_string()
}

/// "a", "a and b", "a, b and c".
fn spoken_list(items: impl Iterator<Item = String>) -> String {
    let items = items.collect::<Vec<_>>();
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => localization::tr("{first} and {last}")
            .replace("{first}", &rest.join(", "))
            .replace("{last}", last),
        _ => items.join(""),
    }
}

/// What holding an output means on this system, and when Rufin lets go of it.
pub fn output_holding_text() -> String {
    let holding = if cfg!(target_os = "android") {
        msgid("While Rufin plays, calls, notifications and alarms aren't heard on this output.")
    } else if cfg!(target_os = "windows") {
        msgid(
            "While Rufin plays, it has this output in exclusive mode and other apps aren't heard on it.",
        )
    } else if cfg!(target_os = "linux") {
        msgid("While Rufin plays, other apps and this sound card's other outputs aren't heard.")
    } else {
        msgid("While Rufin plays, other apps aren't heard on this output.")
    };
    format!(
        "{} {}",
        localization::tr(holding),
        localization::tr("Rufin lets go of it after 10 seconds paused.")
    )
}

/// Why the output played to held can't be held now.
pub fn unheld_output_text() -> String {
    localization::tr(if cfg!(target_os = "linux") {
        msgid("Rufin has no access to this sound card.")
    } else if cfg!(target_os = "windows") {
        msgid("This output doesn't allow exclusive mode.")
    } else {
        msgid("Rufin can't have this output to itself now.")
    })
}

/// The note in place of the outputs Rufin can hold while there are none.
pub fn no_holdable_output_text() -> String {
    localization::tr(if cfg!(target_os = "android") {
        msgid("Connect a USB DAC or USB-C headphone adapter to play bit-perfect.")
    } else {
        msgid("No output here can play bit-perfect.")
    })
}

/// What a held output's level does: Rufin's volume sets it, or it stays fixed.
pub fn held_volume_text(own_volume: bool) -> String {
    localization::tr(if own_volume {
        msgid("Rufin's volume sets this device's own level.")
    } else {
        msgid("Its level is fixed: set the volume on your amplifier or headphones.")
    })
}

/// What an output's bit-perfect row says under its name: the check under way, why it failed,
/// what its last check found it plays unchanged, or that it wasn't checked yet.
pub fn bit_perfect_status(
    options: &playback::BitPerfectOptions,
    step: Option<&playback::OutputSetupStep>,
    checking: bool,
) -> String {
    match step {
        Some(playback::OutputSetupStep::Failed { reason }) => reason.clone(),
        _ if checking => localization::tr("Checking with a test tone..."),
        Some(playback::OutputSetupStep::Checked { facts }) => bit_perfect_at(&facts.rates),
        Some(playback::OutputSetupStep::Checking) | None => match &options.checked {
            Some(held) => {
                let rates = held
                    .tuples
                    .iter()
                    .map(|tuple| tuple.rate)
                    .collect::<Vec<_>>();
                bit_perfect_at(&rates)
            }
            None => localization::tr("Not checked yet"),
        },
    }
}

/// The one warning a stream the held output alters gets.
pub fn output_altered_notice(changes: &[playback::Alteration]) -> String {
    localization::tr("Not bit-perfect: {changes}")
        .replace("{changes}", &output_alterations_text(changes))
}

/// How a held output changed a stream's samples.
fn output_alterations_text(changes: &[playback::Alteration]) -> String {
    changes
        .iter()
        .map(|change| match *change {
            playback::Alteration::Resampled { from, to } => {
                localization::tr("Resampled from {from} to {to} kHz")
                    .replace("{from}", &(f64::from(from) / 1000.0).to_string())
                    .replace("{to}", &(f64::from(to) / 1000.0).to_string())
            }
            playback::Alteration::Channels { from, to } => {
                localization::tr("Mixed from {from} to {to} channels")
                    .replace("{from}", &from.to_string())
                    .replace("{to}", &to.to_string())
            }
            playback::Alteration::Truncated { from, to } => {
                localization::tr("Shortened from {from} to {to} bits")
                    .replace("{from}", &from.to_string())
                    .replace("{to}", &to.to_string())
            }
            playback::Alteration::CoreOnly => localization::tr("Core stream only"),
            playback::Alteration::Mixed => localization::tr("Mixed with another track"),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn home_provider_title(section_id: &str, title: Option<&str>) -> String {
    title.map(str::to_owned).unwrap_or_else(|| {
        section_id
            .split(['-', '_'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    })
}
use localization::msgid;

/// The tip under a server's Local Address field.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn local_address_tip() -> String {
    msgid("Optional, if you entered a public address and want faster connection on LAN.").to_owned()
}

/// Where the update check looks, under its interval in the first run's setup.
pub fn release_check_subtitle(channel: crate::release_update::ReleaseChannel) -> &'static str {
    use crate::release_update::ReleaseChannel;
    match channel {
        ReleaseChannel::GitHub => msgid("New Rufin releases from GitHub"),
        ReleaseChannel::FDroid => msgid("New Rufin releases on F-Droid"),
        ReleaseChannel::Flathub => msgid("New Rufin releases on Flathub"),
        ReleaseChannel::Nixpkgs => msgid("New Rufin releases in nixos-unstable"),
    }
}

pub fn home_block_title(value: HomeBlockKind) -> &'static str {
    match value {
        HomeBlockKind::Showcase => msgid("Showcase"),
        HomeBlockKind::QuickMix => msgid("Mixes"),
        HomeBlockKind::Explore => msgid("Explore"),
        HomeBlockKind::MostPlayed => msgid("Most played"),
        HomeBlockKind::NewlyAdded => msgid("Newly added"),
        HomeBlockKind::RecentlyPlayed => msgid("Recently played"),
        HomeBlockKind::RecentlyReleased => msgid("Recently released"),
        HomeBlockKind::Genres => msgid("Featured genres"),
    }
}

pub fn search_section_title(section: library::SearchSection) -> &'static str {
    use library::SearchSection;
    match section {
        SearchSection::Tracks => msgid("Tracks"),
        SearchSection::Albums => msgid("Albums"),
        SearchSection::Artists => msgid("Artists"),
        SearchSection::AlbumArtists => msgid("Album Artists"),
        SearchSection::Genres => msgid("Genres"),
        SearchSection::Moods => msgid("Moods"),
        SearchSection::Playlists => msgid("Playlists"),
        SearchSection::SmartPlaylists => msgid("Smart Playlists"),
        SearchSection::Stations => msgid("Stations"),
        SearchSection::Plugins => msgid("Plugins"),
    }
}

/// The icon of a Search section: the one its page has in the sidebar.
pub fn search_section_icon(section: library::SearchSection) -> &'static str {
    use crate::settings::SidebarRouteItem as Item;
    use library::SearchSection;
    let item = match section {
        SearchSection::Tracks => Item::Tracks,
        SearchSection::Albums => Item::Albums,
        SearchSection::Artists => Item::Artists,
        SearchSection::AlbumArtists => Item::AlbumArtists,
        SearchSection::Genres => Item::Genres,
        SearchSection::Moods => Item::Moods,
        SearchSection::Playlists => Item::Playlists,
        SearchSection::SmartPlaylists => Item::SmartPlaylists,
        SearchSection::Stations => Item::Radio,
        SearchSection::Plugins => return "rufin-insert-object-symbolic",
    };
    crate::route::sidebar_route_descriptor(item).icon_name
}

/// The name of where Search looks, and what it says of it.
pub fn search_scope_text(scope: crate::settings::app::SearchScope) -> (&'static str, &'static str) {
    use crate::settings::app::SearchScope;
    match scope {
        SearchScope::Live => (
            msgid("Live"),
            msgid("The current source's server, then Rufin's library"),
        ),
        SearchScope::Full => (msgid("Full"), msgid("Rufin's library of every source")),
    }
}

pub fn library_list_title(value: LibraryListKey) -> &'static str {
    match value {
        LibraryListKey::Queue => msgid("Queue"),
        LibraryListKey::FullscreenTracks => msgid("Fullscreen player"),
        LibraryListKey::Albums => msgid("Albums"),
        LibraryListKey::Artists => msgid("Artists"),
        LibraryListKey::AlbumArtists => msgid("Album artists"),
        LibraryListKey::Tracks => msgid("Tracks"),
        LibraryListKey::Folders => msgid("Folders"),
        LibraryListKey::FavoriteTracks => msgid("Favorites"),
        LibraryListKey::History => msgid("History"),
        LibraryListKey::Genres => msgid("Genres"),
        LibraryListKey::Moods => msgid("Moods"),
        LibraryListKey::Playlists => msgid("Playlists"),
        LibraryListKey::SmartPlaylists => msgid("Smart playlists"),
        LibraryListKey::AlbumDetailTracks => msgid("Album tracks"),
        LibraryListKey::ArtistAlbums => msgid("Artist albums"),
        LibraryListKey::ArtistTracks => msgid("Artist tracks"),
        LibraryListKey::GenreTracks => msgid("Genre tracks"),
        LibraryListKey::MoodTracks => msgid("Mood tracks"),
        LibraryListKey::PlaylistTracks => msgid("Playlist tracks"),
        LibraryListKey::SmartPlaylistTracks => msgid("Smart playlist tracks"),
    }
}

/// An album page's name for its release kind.
pub fn album_release_title(value: library::AlbumReleaseClass) -> &'static str {
    match value {
        library::AlbumReleaseClass::Album => msgid("Album"),
        library::AlbumReleaseClass::Ep => msgid("EP"),
        library::AlbumReleaseClass::Single => msgid("Single"),
        library::AlbumReleaseClass::Live => msgid("Live"),
        library::AlbumReleaseClass::Collection => msgid("Collection"),
        library::AlbumReleaseClass::Soundtrack => msgid("Soundtrack"),
        library::AlbumReleaseClass::Remix => msgid("Remix"),
        library::AlbumReleaseClass::Demo => msgid("Demo"),
        library::AlbumReleaseClass::Other => msgid("Release"),
    }
}

/// An artist page's release groups in their order: each release class, then Appears On.
pub const ARTIST_RELEASE_TITLES: [&str; library::ARTIST_RELEASE_GROUPS] = [
    msgid("Albums"),
    msgid("EPs"),
    msgid("Singles"),
    msgid("Live"),
    msgid("Collections"),
    msgid("Soundtracks"),
    msgid("Remixes"),
    msgid("Demos"),
    msgid("Other releases"),
    msgid("Appears On"),
];

/// The title of an artist page's track section, over it and on the page that lists it.
pub fn artist_track_section_title(section: crate::view::ArtistTrackSection) -> &'static str {
    match section {
        crate::view::ArtistTrackSection::Favorites => msgid("Favorite tracks"),
        crate::view::ArtistTrackSection::Other => msgid("Other tracks"),
    }
}

/// The title a list's sort choice shows for `field`.
pub fn library_sort_title(key: LibraryListKey, field: LibraryField) -> &'static str {
    if key == LibraryListKey::PlaylistTracks && field == LibraryField::RowIndex {
        msgid("Playlist order")
    } else {
        library_field_title(field)
    }
}

/// The title of the fields a layout shows.
pub fn library_fields_title(layout: super::LibraryLayout) -> &'static str {
    match layout {
        super::LibraryLayout::Row => msgid("Columns"),
        super::LibraryLayout::Grid => msgid("Grid labels"),
        super::LibraryLayout::Detail => msgid("Detail track columns"),
    }
}

/// A list column's header: the field's title, "Title" for the merged title, and none for
/// the tools column.
pub fn library_column_title(value: LibraryField) -> Option<&'static str> {
    match value {
        LibraryField::Tools => None,
        LibraryField::TitleMerged => Some(msgid("Title")),
        field => Some(library_field_title(field)),
    }
}

pub fn library_field_title(value: LibraryField) -> &'static str {
    match value {
        LibraryField::RowIndex => "#",
        LibraryField::Image => msgid("Image"),
        LibraryField::Title => msgid("Title"),
        LibraryField::TitleMerged => msgid("Title (merged)"),
        LibraryField::Artist => msgid("Artist"),
        LibraryField::AlbumArtist => msgid("Album artist"),
        LibraryField::Album => msgid("Album"),
        LibraryField::Year => msgid("Year"),
        LibraryField::ReleaseDate => msgid("Release date"),
        LibraryField::DateAdded => msgid("Date added"),
        LibraryField::DateModified => msgid("Date modified"),
        LibraryField::DateFavorited => msgid("Date favorited"),
        LibraryField::LastPlayed => msgid("Last played"),
        LibraryField::PlayCount => msgid("Plays"),
        LibraryField::UserRating => msgid("Rating"),
        LibraryField::Genre => msgid("Genre"),
        LibraryField::Grouping => msgid("Grouping"),
        LibraryField::Bpm => msgid("BPM"),
        LibraryField::Bitrate => msgid("Bitrate"),
        LibraryField::SampleRate => msgid("Sample rate"),
        LibraryField::BitDepth => msgid("Bit depth"),
        LibraryField::Channels => msgid("Channels"),
        LibraryField::Format => msgid("Format"),
        LibraryField::FilePath => msgid("File path"),
        LibraryField::Source => msgid("Source"),
        LibraryField::TrackNumber => msgid("Track"),
        LibraryField::DiscNumber => msgid("Disc"),
        LibraryField::SongCount => msgid("Number of songs"),
        LibraryField::AlbumCount => msgid("Albums"),
        LibraryField::Duration => msgid("Duration"),
        LibraryField::Favorite => msgid("Favorite"),
        LibraryField::LoudnessRange => msgid("Loudness range"),
        LibraryField::Integrity => msgid("Integrity"),
        LibraryField::DecodedLength => msgid("Decoded length"),
        LibraryField::Tools => msgid("Tools"),
    }
}

use library::{
    SmartPlaylistActivityPeriod, SmartPlaylistFieldSection, SmartPlaylistMatch,
    SmartPlaylistRuleField, SmartPlaylistRuleOperator, SmartPlaylistSort,
};

pub fn smart_rule_field_title(field: SmartPlaylistRuleField) -> &'static str {
    match field {
        SmartPlaylistRuleField::Title => msgid("Title"),
        SmartPlaylistRuleField::Artist => msgid("Artist"),
        SmartPlaylistRuleField::Album => msgid("Album"),
        SmartPlaylistRuleField::Comment => msgid("Comment"),
        SmartPlaylistRuleField::Genre => msgid("Genre"),
        SmartPlaylistRuleField::Mood => msgid("Mood"),
        SmartPlaylistRuleField::Bpm => msgid("BPM"),
        SmartPlaylistRuleField::Rating => msgid("Rating"),
        SmartPlaylistRuleField::Year => msgid("Year"),
        SmartPlaylistRuleField::Favorite => msgid("Favorite"),
        SmartPlaylistRuleField::Played => msgid("Ever played"),
        SmartPlaylistRuleField::PlayCount => msgid("Play count"),
        SmartPlaylistRuleField::SkipCount => msgid("Skip count"),
        SmartPlaylistRuleField::LastPlayed => msgid("Last played"),
        SmartPlaylistRuleField::DateAdded => msgid("Date added"),
        SmartPlaylistRuleField::Compilation => msgid("Compilation"),
        SmartPlaylistRuleField::Playlist => msgid("In playlist"),
    }
}

pub fn smart_field_section_title(section: SmartPlaylistFieldSection) -> &'static str {
    match section {
        SmartPlaylistFieldSection::Track => msgid("Track"),
        SmartPlaylistFieldSection::Library => msgid("Library"),
        SmartPlaylistFieldSection::Listening => msgid("Listening"),
    }
}

pub fn smart_match_title(matching: SmartPlaylistMatch) -> &'static str {
    match matching {
        SmartPlaylistMatch::All => msgid("all"),
        SmartPlaylistMatch::Any => msgid("any"),
    }
}

/// The hint a text value's entry shows.
pub fn smart_value_placeholder(field: SmartPlaylistRuleField) -> &'static str {
    match field {
        SmartPlaylistRuleField::Artist => msgid("Artist name"),
        SmartPlaylistRuleField::Album => msgid("Album title"),
        SmartPlaylistRuleField::Genre => msgid("Genre"),
        SmartPlaylistRuleField::Mood => msgid("Mood"),
        SmartPlaylistRuleField::Comment => msgid("Comment text"),
        _ => msgid("Text"),
    }
}

/// How many stored units one shown unit of a number rule is: ratings are kept in half stars and
/// shown in stars.
pub fn smart_number_scale(field: SmartPlaylistRuleField) -> i64 {
    if field == SmartPlaylistRuleField::Rating {
        2
    } else {
        1
    }
}

pub fn smart_sort_title(field: SmartPlaylistSort) -> &'static str {
    match field {
        SmartPlaylistSort::Title => msgid("Title"),
        SmartPlaylistSort::Artist => msgid("Artist"),
        SmartPlaylistSort::Album => msgid("Album"),
        SmartPlaylistSort::Year => msgid("Year"),
        SmartPlaylistSort::DateAdded => msgid("Date added"),
        SmartPlaylistSort::LastPlayed => msgid("Last played"),
        SmartPlaylistSort::PlayCount => msgid("Play count"),
        SmartPlaylistSort::SkipCount => msgid("Skip count"),
        SmartPlaylistSort::Bpm => msgid("BPM"),
        SmartPlaylistSort::Rating => msgid("Rating"),
        SmartPlaylistSort::Duration => msgid("Duration"),
        SmartPlaylistSort::Random => msgid("Random"),
    }
}

pub fn smart_operator_title(
    field: SmartPlaylistRuleField,
    operator: SmartPlaylistRuleOperator,
) -> &'static str {
    match (field, operator) {
        (
            SmartPlaylistRuleField::Genre | SmartPlaylistRuleField::Mood,
            SmartPlaylistRuleOperator::NotContains,
        ) => msgid("excludes"),
        (
            SmartPlaylistRuleField::Genre | SmartPlaylistRuleField::Mood,
            SmartPlaylistRuleOperator::NotEquals,
        ) => msgid("is not"),
        (_, SmartPlaylistRuleOperator::Contains) => msgid("contains"),
        (_, SmartPlaylistRuleOperator::NotContains) => msgid("does not contain"),
        (_, SmartPlaylistRuleOperator::Equals) => msgid("equals"),
        (_, SmartPlaylistRuleOperator::NotEquals) => msgid("does not equal"),
        (_, SmartPlaylistRuleOperator::Above) => msgid("above"),
        (_, SmartPlaylistRuleOperator::Below) => msgid("below"),
        (_, SmartPlaylistRuleOperator::Between) => msgid("range"),
        (_, SmartPlaylistRuleOperator::Is) => msgid("is"),
        (_, SmartPlaylistRuleOperator::IsNot) => msgid("is not"),
        (_, SmartPlaylistRuleOperator::Before) => msgid("before"),
        (_, SmartPlaylistRuleOperator::After) => msgid("after"),
        (_, SmartPlaylistRuleOperator::InTheLast) => msgid("in the last"),
        (_, SmartPlaylistRuleOperator::NotInTheLast) => msgid("not in the last"),
        (_, SmartPlaylistRuleOperator::IsEmpty) => msgid("is empty"),
        (_, SmartPlaylistRuleOperator::IsNotEmpty) => msgid("is not empty"),
    }
}

pub fn smart_period_title(period: SmartPlaylistActivityPeriod) -> &'static str {
    match period {
        SmartPlaylistActivityPeriod::Weekly => msgid("Last 7 days"),
        SmartPlaylistActivityPeriod::Monthly => msgid("Last 30 days"),
        SmartPlaylistActivityPeriod::Yearly => msgid("Last 365 days"),
        SmartPlaylistActivityPeriod::Lifetime => msgid("All time"),
    }
}

use library::{TrackArtistLink, TrackRow, TrackView};
use localization::{album_count_text, track_count_text};

pub fn format_duration(seconds: u32) -> String {
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    format!("{minutes}:{seconds:02}")
}

pub fn format_duration_units(seconds: u32) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        return format!("{hours}h {minutes}m {seconds}s");
    }
    if minutes > 0 {
        return format!("{minutes}m {seconds}s");
    }
    format!("{seconds}s")
}

/// A track's text for one field, as its list row shows it.
pub fn track_field(song: &TrackView, field: LibraryField) -> String {
    track_row_field(&library::TrackRow::from(song.clone()), field)
}

/// A list row's text for one field.
pub fn track_row_field(row: &TrackRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => row.title.clone(),
        LibraryField::Artist => row.artist.clone(),
        LibraryField::Album => row.album.clone(),
        LibraryField::AlbumArtist => joined_credits(&row.links.album_artists),
        LibraryField::Year => optional_year(row.year),
        LibraryField::ReleaseDate => row.release_date.clone().unwrap_or_default(),
        LibraryField::DateAdded | LibraryField::DateModified => if field == LibraryField::DateAdded
        {
            row.date_added
        } else {
            row.date_modified
        }
        .and_then(|seconds| glib::DateTime::from_unix_utc(seconds).ok())
        .and_then(|date| date.format("%Y-%m-%d").ok())
        .map(|date| date.to_string())
        .unwrap_or_default(),
        LibraryField::LastPlayed => display_unix_date(row.state.last_played),
        LibraryField::PlayCount => count(row.state.play_count),
        LibraryField::UserRating => stored_rating(row.state.rating),
        LibraryField::Bpm => row.bpm.map(|value| value.to_string()).unwrap_or_default(),
        LibraryField::Bitrate
        | LibraryField::SampleRate
        | LibraryField::BitDepth
        | LibraryField::Channels => audio_property_field(&row.audio, field),
        LibraryField::Format => row.source_format.clone().unwrap_or_default(),
        LibraryField::FilePath => row.source_path.clone().unwrap_or_default(),
        LibraryField::Grouping => row.groupings.join(", "),
        LibraryField::Source => row.source_name.clone(),
        LibraryField::DiscNumber => row.disc_number.to_string(),
        LibraryField::TrackNumber => {
            optional_track_number(Some(row.disc_number), Some(row.track_number))
        }
        LibraryField::Genre => row
            .links
            .genres
            .iter()
            .map(|genre| genre.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        LibraryField::Duration => format_duration((row.duration_millis.max(0) / 1_000) as u32),
        LibraryField::Favorite => favorite_text(row.state.favorite),
        LibraryField::DateFavorited => display_unix_date(row.state.favorited_at),
        LibraryField::LoudnessRange => (row.measured.loudness_range)
            .map(|range| format!("{range:.1} LU"))
            .unwrap_or_default(),
        LibraryField::Integrity => row
            .measured
            .integrity
            .map(integrity_text)
            .unwrap_or_default(),
        LibraryField::DecodedLength => (row.measured.decoded_micros)
            .map(format_exact_duration)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// How the decode of a track's audio ended, as its row says it.
pub fn integrity_text(outcome: library::DecodeOutcome) -> String {
    use library::DecodeOutcome as Outcome;
    match outcome {
        Outcome::Complete => localization::tr("OK"),
        Outcome::CutShort => localization::tr("Cut short"),
        Outcome::Damaged => localization::tr("Damaged"),
    }
}

/// A length to the millisecond: `3:25.040`.
pub fn format_exact_duration(micros: u64) -> String {
    let millis = micros / 1_000;
    format!(
        "{}:{:02}.{:03}",
        millis / 60_000,
        millis / 1_000 % 60,
        millis % 1_000
    )
}

/// A list row's text for one field: what its card label or column shows.
pub fn row_field(row: &library::Row, field: LibraryField) -> String {
    use library::{PlaylistListRow, Row};
    match row {
        Row::Track(track) | Row::AlbumTrack { track, .. } => track_row_field(track, field),
        Row::Album(album) | Row::AlbumHeading(album) => album_field(album, field),
        Row::Artist(artist) => artist_field(artist, field),
        Row::Tag(tag) => tag_field(tag, field),
        Row::Playlist(PlaylistListRow::Playlist(playlist)) => playlist_field(playlist, field),
        Row::Playlist(PlaylistListRow::SmartPlaylist(playlist)) => {
            smart_playlist_field(playlist, field)
        }
        Row::Playlist(PlaylistListRow::Folder(folder)) => playlist_folder_field(folder, field),
        Row::Folder(folder) => match field {
            LibraryField::Title | LibraryField::TitleMerged => folder.name.clone(),
            _ => String::new(),
        },
    }
}

pub fn album_field(album: &library::AlbumRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => album.title.clone(),
        LibraryField::AlbumArtist | LibraryField::Artist => album.artist.clone(),
        LibraryField::Year => album_year(album),
        LibraryField::ReleaseDate => album.release_date.clone().unwrap_or_default(),
        LibraryField::DateAdded => album.date_added.clone().unwrap_or_default(),
        LibraryField::LastPlayed => display_unix_date(album.state.last_played),
        LibraryField::PlayCount => count(album.state.play_count),
        LibraryField::UserRating => stored_rating(album.state.rating),
        LibraryField::Genre => album
            .links
            .genres
            .iter()
            .map(|genre| genre.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        LibraryField::Favorite => favorite_text(album.state.favorite),
        LibraryField::DateFavorited => display_unix_date(album.state.favorited_at),
        LibraryField::SongCount => track_count_text(album.summary.track_count.max(0) as u64),
        LibraryField::Duration => {
            format_duration((album.summary.duration_millis.max(0) / 1_000) as u32)
        }
        LibraryField::Source => album.source_name.clone(),
        _ => String::new(),
    }
}

pub fn artist_field(artist: &library::ArtistRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => artist.name.clone(),
        LibraryField::LastPlayed => display_unix_date(artist.state.last_played),
        LibraryField::PlayCount => count(artist.state.play_count),
        LibraryField::UserRating => stored_rating(artist.state.rating),
        LibraryField::Favorite => favorite_text(artist.state.favorite),
        LibraryField::DateFavorited => display_unix_date(artist.state.favorited_at),
        LibraryField::AlbumCount => album_count_text(artist.summary.album_count.max(0) as u64),
        LibraryField::SongCount => track_count_text(artist.summary.track_count.max(0) as u64),
        LibraryField::Source => artist.source_name.clone(),
        _ => String::new(),
    }
}

pub fn tag_field(tag: &library::TagRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => tag.name.clone(),
        LibraryField::AlbumCount if tag.kind == library::TagKind::Genre => {
            album_count_text(tag.summary.album_count.max(0) as u64)
        }
        LibraryField::SongCount => track_count_text(tag.summary.track_count.max(0) as u64),
        LibraryField::Duration => {
            format_duration_units((tag.summary.duration_millis.max(0) / 1_000) as u32)
        }
        _ => String::new(),
    }
}

pub fn playlist_field(playlist: &library::PlaylistRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => playlist.name.clone(),
        LibraryField::SongCount => track_count_text(playlist.track_count.max(0) as u64),
        LibraryField::Duration => {
            format_duration_units((playlist.duration_millis.max(0) / 1_000) as u32)
        }
        _ => String::new(),
    }
}

pub fn smart_playlist_field(playlist: &library::SmartPlaylistRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => {
            crate::playlists::smart_playlist_display_name(&playlist.object_id, &playlist.name)
        }
        LibraryField::SongCount if playlist.track_count > 0 => {
            track_count_text(playlist.track_count as u64)
        }
        LibraryField::Duration if playlist.duration_millis > 0 => {
            format_duration_units((playlist.duration_millis / 1_000) as u32)
        }
        _ => String::new(),
    }
}

pub fn playlist_folder_field(folder: &library::PlaylistFolderRow, field: LibraryField) -> String {
    match field {
        LibraryField::Title | LibraryField::TitleMerged => folder.name.clone(),
        LibraryField::SongCount => track_count_text(folder.track_count.max(0) as u64),
        LibraryField::Duration => {
            format_duration_units((folder.duration_millis.max(0) / 1_000) as u32)
        }
        _ => String::new(),
    }
}

pub fn audio_property_field(properties: &library::AudioProperties, field: LibraryField) -> String {
    match field {
        LibraryField::Bitrate => properties
            .bitrate_kbps
            .filter(|value| *value > 0)
            .map(|value| format!("{value} kbps")),
        LibraryField::SampleRate => properties
            .sample_rate_hz
            .filter(|value| *value > 0)
            .map(|value| format!("{} kHz", f64::from(value) / 1000.0)),
        LibraryField::BitDepth => properties
            .bit_depth
            .filter(|value| *value > 0)
            .map(|value| value.to_string()),
        LibraryField::Channels => properties
            .channels
            .filter(|value| *value > 0)
            .map(|value| value.to_string()),
        _ => None,
    }
    .unwrap_or_default()
}

pub fn optional_track_number(disc: Option<i64>, track: Option<i64>) -> String {
    match (disc, track) {
        (Some(disc), Some(track)) => format!("{disc}-{track:02}"),
        (_, Some(track)) => track.to_string(),
        _ => String::new(),
    }
}

pub fn count(value: i64) -> String {
    value.max(0).to_string()
}

pub fn stored_rating(value: Option<i64>) -> String {
    value
        .map(|value| format!("{:.1}", value as f64 / 2.0))
        .unwrap_or_default()
}

/// A disc separator's text: the disc's number with its title beside it.
pub fn disc_heading(disc: i64, titles: &[library::DiscTitle]) -> String {
    let number = if disc > 0 {
        localization::tr("Disc {number}").replace("{number}", &disc.to_string())
    } else {
        localization::tr("Unknown disc")
    };
    match titles.iter().find(|title| title.disc == disc) {
        Some(title) => format!("{number} · {}", title.title),
        None => number,
    }
}

/// An album's year, with the year a reissue came out and its version beside it, so mixes and
/// editions of one album tell apart.
pub fn album_year(album: &library::AlbumRow) -> String {
    let reissued = (album.reissued.as_deref())
        .and_then(|date| date.get(..4))
        .map(|year| localization::tr("Released {year}").replace("{year}", year));
    [
        Some(optional_year(album.year)).filter(|year| !year.is_empty()),
        reissued,
        album.version.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

pub fn optional_year(year: Option<i64>) -> String {
    year.filter(|year| *year != 0)
        .map(|year| year.to_string())
        .unwrap_or_default()
}

pub fn display_unix_date(value: Option<i64>) -> String {
    value
        .and_then(crate::local_time::at)
        .and_then(|value| value.format("%Y-%m-%d %H:%M").ok())
        .map(|value| value.to_string())
        .unwrap_or_default()
}
pub fn favorite_text(favorite: bool) -> String {
    if favorite { "♥" } else { "" }.to_string()
}
pub fn joined_credits(credits: &[TrackArtistLink]) -> String {
    credits
        .iter()
        .map(|credit| credit.name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn display_unix_date_shows_date_and_time() {
        let dt = glib::DateTime::from_local(2026, 9, 22, 14, 30, 0.0).unwrap();
        assert_eq!(
            super::display_unix_date(Some(dt.to_unix())),
            "2026-09-22 14:30"
        );
        assert_eq!(super::display_unix_date(None), "");
    }

    #[test]
    fn formats_track_duration() {
        assert_eq!(super::format_duration(0), "0:00");
        assert_eq!(super::format_duration(185), "3:05");
        assert_eq!(super::format_duration(3_661), "61:01");
    }

    #[test]
    fn formats_duration_units() {
        assert_eq!(super::format_duration_units(41), "41s");
        assert_eq!(super::format_duration_units(743), "12m 23s");
        assert_eq!(super::format_duration_units(4_421), "1h 13m 41s");
    }
}

/// An output's name in the output pickers. `own` is the stream of the page that asks, which
/// it calls itself by.
pub fn playback_output_title(output: &playback::PlaybackOutput, own: Option<&str>) -> String {
    match output {
        playback::PlaybackOutput::Local => localization::tr("This device"),
        playback::PlaybackOutput::Stream(stream) if Some(stream.id.as_str()) == own => {
            localization::tr("This browser")
        }
        playback::PlaybackOutput::Stream(stream) => stream.name.clone(),
        playback::PlaybackOutput::Remote(remote) => remote.name.clone(),
    }
}

/// What an output is, beside its name in the output pickers.
pub fn playback_output_kind(output: &playback::PlaybackOutput) -> Option<String> {
    Some(match output {
        playback::PlaybackOutput::Local => return None,
        playback::PlaybackOutput::Stream(stream) => match stream.kind {
            playback::StreamKind::Browser => localization::tr("Browser"),
            playback::StreamKind::Renderer => localization::tr("UPnP"),
        },
        playback::PlaybackOutput::Remote(remote) => match remote.protocol {
            playback::RemoteOutputProtocol::Upnp => localization::tr("UPnP"),
            playback::RemoteOutputProtocol::GoogleCast => localization::tr("Google Cast"),
            playback::RemoteOutputProtocol::PlexCompanion => "Plex Companion".into(),
            playback::RemoteOutputProtocol::RufinConnect => localization::tr("Rufin Connect"),
            playback::RemoteOutputProtocol::Plugin => localization::tr("Plugin"),
        },
    })
}

/// The switch under a UPnP renderer that plays the engine's own stream, as one live stream.
/// The widest shape a video gives the bottom bar's cover; a wider video fits inside it.
pub const BAR_VIDEO_WIDEST: f32 = 16.0 / 9.0;

pub fn live_route_title() -> String {
    localization::tr("Play through Rufin")
}

/// What the live route changes, under its switch.
pub fn live_route_subtitle() -> String {
    localization::tr(
        "Gapless, crossfades and the equalizer play as here; the renderer shows one title and starts again after a skip",
    )
}

/// The words of the renderers added by address: their group, their rows and their dialog.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AddedRendererTexts {
    pub group_title: String,
    pub group_description: String,
    pub add: String,
    pub add_by_address: String,
    pub add_title: String,
    pub edit_title: String,
    pub prompt: String,
    pub address: String,
    pub save: String,
    pub checking: String,
    pub unreachable: String,
    pub unreachable_from_host: String,
    pub local_name_warning: String,
}

pub fn added_renderer_texts() -> AddedRendererTexts {
    AddedRendererTexts {
        group_title: localization::tr("Renderers by address"),
        group_description: localization::tr(
            "UPnP renderers and Cast devices Rufin reaches directly, for ones on another network that discovery can't find. Shared with devices paired through Rufin Connect.",
        ),
        add: localization::tr("Add renderer"),
        add_by_address: localization::tr("Add renderer by address"),
        add_title: localization::tr("Add renderer"),
        edit_title: localization::tr("Edit renderer"),
        prompt: localization::tr("Enter the renderer’s IP address, hostname or description URL."),
        address: localization::tr("Address"),
        save: localization::tr("Save"),
        checking: localization::tr("Checking..."),
        unreachable: localization::tr("Not reachable from this device"),
        unreachable_from_host: localization::tr("Not reachable from the host"),
        local_name_warning: localization::tr(
            "Names ending in .local only resolve on the renderer’s own network, so paired devices elsewhere may not reach it.",
        ),
    }
}

/// "Looking for a renderer at {address}...", while the dialog asks it.
pub fn looking_for_renderer(address: &str) -> String {
    localization::tr_with(
        "Looking for a renderer at {address}...",
        &[("address", address)],
    )
}

/// Whether `entry` names a host by multicast DNS, which stops at the network's edge.
pub fn is_local_name(entry: &str) -> bool {
    let host = url::Url::parse(entry)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_else(|| entry.split(':').next().unwrap_or(entry).to_string());
    host.trim_end_matches('.')
        .to_ascii_lowercase()
        .ends_with(".local")
}

/// What the offline row says under its title, and its title where it has no second line, as
/// a menu item, for `cause` with the selected `server`'s name. `automatic` is whether pages
/// narrow by themselves while the server doesn't answer.
pub fn offline_texts(
    cause: crate::runtime::source::OfflineCause,
    server: &str,
    automatic: bool,
) -> (String, String) {
    use crate::runtime::source::OfflineCause;
    let server = [("server", server)];
    let offline = || localization::tr("Offline");
    match cause {
        OfflineCause::None if automatic => (
            localization::tr("Turns on by itself when the server doesn't answer"),
            offline(),
        ),
        OfflineCause::None | OfflineCause::Manual => (String::new(), offline()),
        OfflineCause::Checking => (
            localization::tr_with("Checking {server}...", &server),
            localization::tr_with("Offline (checking {server}...)", &server),
        ),
        OfflineCause::Unreachable => (
            localization::tr_with("{server} doesn't answer", &server),
            localization::tr_with("Offline until {server} answers", &server),
        ),
        OfflineCause::ShowingAll => (
            localization::tr_with("{server} doesn't answer", &server),
            offline(),
        ),
    }
}

/// What an empty page says while pages show only what plays here: nothing of the selected
/// `server`'s is on this device.
pub fn offline_empty(server: &str) -> String {
    localization::tr_with("Nothing from {server} is downloaded", &[("server", server)])
}

/// The line under a server's saved folder pairs: how many of the paths it reports they match.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn local_access_saved_text(status: crate::runtime::source::LocalAccessStatus) -> String {
    if status.total_track_count == 0 {
        return localization::tr("Saved");
    }
    let total = status.total_track_count.to_string();
    let matched = status.matched_track_count.to_string();
    localization::trn_with(
        "Saved mapping. {matched} of {total} server path matches",
        "Saved mapping. {matched} of {total} server paths match",
        status.total_track_count as u64,
        &[("matched", matched.as_str()), ("total", total.as_str())],
    )
}
