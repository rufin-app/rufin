//! Reads served from the resident Catalog: orders, filters, letter sections, collection totals
//! and the values computed on read. Opening a page orders keys in memory; only the rows a
//! client shows are read from the Store, by key.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sqlx::SqliteConnection;

use super::snapshot::*;
use super::strings::StrId;
use crate::read::{AlbumSpan, Listen, Members, Order, OrderInner};
use crate::tags::TagKind;
use crate::{
    AlbumReleaseClass, Catalog, Collection, Fidelity, Filters, Item, LibraryField, LibraryResult,
    ListKind, ListRead, MemberRead, PlaylistFolderKey, PlaylistKey, PlaylistScope, Read,
    ReadCancellation, SmartPlaylistDefinition, SmartPlaylistKey, SourceKey,
};

/// Bytes of cached orders, read by the order cache's eviction.
#[cfg(target_os = "android")]
const ORDER_BUDGET: usize = 8 << 20;
#[cfg(not(target_os = "android"))]
const ORDER_BUDGET: usize = 32 << 20;

/// What a reader needs besides the Snapshot: which sources count Rufin's listens, and which
/// play on this device whole: Local sources and those with a folder mapping.
pub(crate) struct Context<'a> {
    pub(crate) snapshot: &'a Snapshot,
    listened: Vec<bool>,
    local: Vec<bool>,
}

/// A track's displayed plays: the server's counts on server sources, Rufin's listens elsewhere.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Played {
    pub(crate) plays: u32,
    pub(crate) skips: u32,
    pub(crate) last: Option<u32>,
}

pub(crate) fn known(value: u32) -> Option<u32> {
    (value != NONE).then_some(value)
}

/// An audio property a track record holds, which is zero when it is not known.
fn measured(value: u32) -> Option<u32> {
    (value != 0).then_some(value)
}

/// The favorite a row shows: the user's own, else the one its source reports.
pub(crate) fn favorite(flags: u16) -> bool {
    if flags & FAVORITE_KNOWN != 0 {
        flags & FAVORITE != 0
    } else {
        flags & NATIVE_FAVORITE_KNOWN != 0 && flags & NATIVE_FAVORITE != 0
    }
}

/// When the favorite a row shows was made, from the user's and the source's dates: none when
/// it is not a favorite or the date is not known.
pub(crate) fn favorited(flags: u16, [user, native]: [u32; 2]) -> Option<u32> {
    if !favorite(flags) {
        return None;
    }
    known(if flags & FAVORITE_KNOWN != 0 {
        user
    } else {
        native
    })
}

/// The rating a row shows, 1..100: the user's own, else the one its source reports. A zero
/// is unrated, and the user's zero hides the source's rating.
pub(crate) fn rating(user: u8, native: u8) -> Option<u8> {
    [user, native]
        .into_iter()
        .find(|rating| *rating != UNRATED)
        .filter(|rating| *rating > 0)
}

/// A read's filters with its genre names resolved to tag slots, in slot order.
struct Kept<'f> {
    filters: &'f Filters,
    genres: Vec<u32>,
}

impl Kept<'_> {
    fn genre(&self, slot: u32) -> bool {
        self.genres.binary_search(&slot).is_ok()
    }

    fn rated(&self, user: u8, native: u8) -> bool {
        self.filters.rating.is_none_or(|(fewest, most)| {
            rating(user, native).is_some_and(|rating| (fewest..=most).contains(&(rating / 10)))
        })
    }

    /// The year, rating and date added a track or an album is kept by.
    fn facts(&self, year: i16, user: u8, native: u8, added: u32) -> bool {
        let filters = self.filters;
        let year = year_of(year);
        filters
            .year_from
            .is_none_or(|from| year.is_some_and(|year| year >= from))
            && filters
                .year_to
                .is_none_or(|to| year.is_some_and(|year| year <= to))
            && self.rated(user, native)
            && filters
                .added_since
                .is_none_or(|since| known(added).is_some_and(|added| added >= since))
    }
}

/// Whether a source's format name is one that stores audio without loss; a track that
/// reports its sample size is lossless whatever its container.
fn lossless_format(format: &str) -> bool {
    [
        "flac", "alac", "wav", "wave", "aiff", "aif", "ape", "wv", "wavpack", "tta", "dsf", "dff",
        "dsd",
    ]
    .iter()
    .any(|name| format.eq_ignore_ascii_case(name))
}

pub(crate) fn year_of(year: i16) -> Option<i16> {
    (year != i16::MIN).then_some(year)
}

fn release_of(release: u32) -> Option<u32> {
    (release != 0).then_some(release)
}

impl<'a> Context<'a> {
    pub(crate) fn new(snapshot: &'a Snapshot) -> Self {
        let kinds = || {
            snapshot.source_slots.iter().map(|key| {
                snapshot
                    .source(*key)
                    .map(|source| source.kind.as_deref().map(crate::SourceKind::parse))
            })
        };
        let listened = kinds()
            .map(|kind| {
                // File libraries, peers and music services count Rufin's listens; servers
                // report their own.
                kind.flatten().is_none_or(|kind| {
                    kind.is_some_and(|kind| {
                        kind.file_library()
                            || matches!(kind, crate::SourceKind::Peer | crate::SourceKind::Service)
                    })
                })
            })
            .collect();
        let local = snapshot
            .source_slots
            .iter()
            .zip(kinds())
            .map(|(key, kind)| {
                kind.flatten().flatten() == Some(crate::SourceKind::Local)
                    || snapshot
                        .source(*key)
                        .is_some_and(|source| snapshot.mapped.contains(&source.object))
            })
            .collect();
        Self {
            snapshot,
            listened,
            local,
        }
    }

    /// Whether a track plays on this device without a server: downloaded, of a source that
    /// plays here whole or of none. A copy in the stream cache does not count.
    pub(crate) fn plays_here(&self, record: &TrackRec) -> bool {
        record.flags & DOWNLOADED != 0
            || record.source == NO_SOURCE
            || self.whole_here(record.source)
    }

    /// Whether every track of the source in `slot` plays on this device: a Local source, or
    /// one with a folder mapping. Its collections show whole while pages show only what plays
    /// here.
    pub(crate) fn whole_here(&self, slot: u16) -> bool {
        self.local.get(usize::from(slot)).copied().unwrap_or(false)
    }

    /// Whether a read of `source`'s collections with `here` keeps them by their downloads.
    pub(crate) fn narrows_here(&self, source: Option<SourceKey>, here: bool) -> bool {
        here && !(source.and_then(|source| self.source_slot(source)))
            .is_some_and(|slot| self.whole_here(slot))
    }

    /// Whether a track's plays are Rufin's listens; a server's tracks show the server's.
    pub(crate) fn counts_listens(&self, record: &TrackRec) -> bool {
        record.source == NO_SOURCE
            || self
                .listened
                .get(usize::from(record.source))
                .copied()
                .unwrap_or(true)
    }

    pub(crate) fn played(&self, slot: u32, record: &TrackRec) -> Played {
        let stats = self.snapshot.stats.get(&slot).copied().unwrap_or_default();
        if self.counts_listens(record) {
            Played {
                plays: stats.plays,
                skips: stats.skips,
                last: known(stats.last_played),
            }
        } else {
            Played {
                plays: known(stats.native_plays).unwrap_or(0),
                skips: 0,
                last: known(stats.native_last_played),
            }
        }
    }

    /// Plays and skips from Rufin's listens, whatever the source.
    pub(crate) fn listened(&self, slot: u32) -> Played {
        let stats = self.snapshot.stats.get(&slot).copied().unwrap_or_default();
        Played {
            plays: stats.plays,
            skips: stats.skips,
            last: known(stats.last_played),
        }
    }

    pub(crate) fn source_slot(&self, source: SourceKey) -> Option<u16> {
        self.snapshot.source_slot(source)
    }

    /// A live track that is listed.
    pub(crate) fn visible(&self, slot: u32) -> Option<&'a TrackRec> {
        self.snapshot
            .tracks
            .live(slot)
            .filter(|record| record.indexed())
    }

    /// The album a track belongs to while that album is resident.
    pub(crate) fn album_of(&self, record: &TrackRec) -> Option<u32> {
        self.snapshot
            .albums
            .live(record.album)
            .map(|_| record.album)
    }

    /// The album-artist slots of a track: its album's artists, else its own album artists.
    pub(crate) fn album_artists(&self, record: &TrackRec) -> &'a [u32] {
        match self.snapshot.albums.live(record.album) {
            Some(album) => self.snapshot.album_runs(album)[0],
            None => self.snapshot.track_runs(record)[1],
        }
    }

    /// The tags a track counts toward: its own, and when it has no genre, the genres its source
    /// gave its album. An album whose genres Rufin gathered from its tracks lends none.
    pub(crate) fn track_tags(&self, record: &TrackRec) -> impl Iterator<Item = u32> + use<'a> {
        let own = self.snapshot.track_runs(record)[2];
        let album = (!own
            .iter()
            .any(|slot| self.tag_kind(*slot) == Some(TagKind::Genre)))
        .then(|| self.snapshot.albums.live(record.album))
        .flatten()
        .filter(|album| album.flags & INPUT != 0)
        .map_or(&[][..], |album| self.snapshot.album_runs(album)[1]);
        own.iter().chain(album).copied()
    }

    /// [`Self::track_tags`], each once.
    pub(crate) fn tags_of(&self, record: &TrackRec, into: &mut Vec<u32>) {
        into.clear();
        into.extend(self.track_tags(record));
        into.sort_unstable();
        into.dedup();
    }

    fn tag_kind(&self, slot: u32) -> Option<TagKind> {
        self.snapshot.tags.live(slot).map(TagRec::kind)
    }

    pub(crate) fn artist_sort(&self, slot: u32) -> Option<Cow<'a, str>> {
        self.snapshot
            .artists
            .live(slot)
            .map(|artist| self.snapshot.artist_sort(artist))
    }

    /// The sort text of an album's first artist.
    pub(crate) fn album_artist_sort(&self, album: u32) -> Option<Cow<'a, str>> {
        let record = self.snapshot.albums.live(album)?;
        self.snapshot.album_runs(record)[0]
            .iter()
            .find_map(|slot| self.artist_sort(*slot))
    }

    /// The sort text of a track's first genre.
    fn genre_sort(&self, record: &TrackRec) -> Option<Cow<'a, str>> {
        self.track_tags(record).find_map(|slot| self.tag_sort(slot))
    }

    /// The sort text of the genre in tag slot `slot`; none for a mood.
    fn tag_sort(&self, slot: u32) -> Option<Cow<'a, str>> {
        self.snapshot
            .tags
            .live(slot)
            .filter(|tag| tag.kind() == TagKind::Genre)
            .map(|tag| self.snapshot.name_sort(tag.name, tag.sort))
    }
}

/// Visible-track totals of one collection. Albums, artists, tags and folders count their
/// downloads in [`Downloaded`] and their plays in [`Activity`]; playlists count their own
/// downloads.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Totals {
    pub(crate) tracks: u32,
    pub(crate) duration: u64,
    pub(crate) downloaded: u32,
    pub(crate) plays: u64,
    pub(crate) last_played: Option<u32>,
    pub(crate) albums: u32,
    /// Tracks that are a video or have one paired.
    pub(crate) videos: u32,
}

impl Totals {
    fn add(&mut self, record: &TrackRec) {
        self.tracks += 1;
        self.duration += u64::from(record.duration_ms);
        self.videos += u32::from(record.flags & (VIDEO | VIDEO_PAIR) != 0);
    }

    /// Adds a playlist's or smart playlist's track with its download.
    pub(crate) fn add_member(&mut self, record: &TrackRec) {
        self.add(record);
        self.downloaded += u32::from(record.flags & DOWNLOADED != 0);
    }

    fn add_played(&mut self, played: Played) {
        self.plays += u64::from(played.plays);
        self.last_played = self.last_played.max(played.last);
    }

    pub(crate) fn summary(&self) -> crate::CollectionSummary {
        crate::CollectionSummary {
            album_count: i64::from(self.albums),
            track_count: i64::from(self.tracks),
            duration_millis: self.duration as i64,
            downloaded_count: i64::from(self.downloaded),
            video_count: i64::from(self.videos),
        }
    }
}

/// The picture an artist borrows when it has none of its own.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Borrowed {
    #[default]
    None,
    Album(u32),
    Track(u32),
}

/// Totals without plays and borrowed pictures of every collection, from one pass over the
/// visible tracks. Built once per Catalog revision and music folder; listens don't touch it.
pub(crate) struct Derived {
    pub(crate) albums: Vec<Totals>,
    /// The first pictured visible track of each album.
    pub(crate) album_covers: Vec<u32>,
    /// Track artists and album artists.
    pub(crate) artists: [Vec<Totals>; 2],
    pub(crate) artist_covers: Vec<Borrowed>,
    pub(crate) tags: Vec<Totals>,
    pub(crate) folders: Vec<Totals>,
    /// The visible tracks by album and slot, kept for the whole library only.
    album_tracks: Box<[(u32, u32)]>,
}

impl Derived {
    /// The visible tracks of an album, by slot. `self` is the whole library's.
    fn album_members(&self, album: u32) -> impl Iterator<Item = u32> + '_ {
        let start = self
            .album_tracks
            .partition_point(|(owner, _)| *owner < album);
        self.album_tracks[start..]
            .iter()
            .take_while(move |(owner, _)| *owner == album)
            .map(|(_, slot)| *slot)
    }

    fn build(context: &Context<'_>, folder: Option<u32>) -> Self {
        let snapshot = context.snapshot;
        let mut derived = Self {
            albums: vec![Totals::default(); snapshot.albums.records.len()],
            album_covers: vec![NONE; snapshot.albums.records.len()],
            artists: [
                vec![Totals::default(); snapshot.artists.records.len()],
                vec![Totals::default(); snapshot.artists.records.len()],
            ],
            artist_covers: vec![Borrowed::None; snapshot.artists.records.len()],
            tags: vec![Totals::default(); snapshot.tags.records.len()],
            folders: vec![Totals::default(); snapshot.folders.records.len()],
            album_tracks: Box::default(),
        };
        let mut visible = snapshot
            .tracks
            .iter()
            .filter(|(_, record)| {
                record.indexed()
                    && folder.is_none_or(|folder| snapshot.track_runs(record)[3].contains(&folder))
            })
            .map(|(slot, record)| (context.album_of(record).unwrap_or(NONE), slot))
            .collect::<Vec<_>>();
        visible.sort_unstable();
        // Track covers ranked like an album's tracks; artist covers by album sort text.
        let mut artist_album = HashMap::<u32, (Cow<'_, str>, i64)>::new();
        let mut artist_track = HashMap::<u32, (Cow<'_, str>, i64)>::new();
        let mut tags = Vec::new();
        let mut owners: [Vec<u32>; 4] = Default::default();
        for group in visible.chunk_by(|left, right| left.0 == right.0) {
            let album = group[0].0;
            for owner in &mut owners {
                owner.clear();
            }
            for &(_, slot) in group {
                let record = &snapshot.tracks.records[slot as usize];
                let runs = snapshot.track_runs(record);
                if album != NONE {
                    derived.albums[album as usize].add(record);
                    let best = derived.album_covers[album as usize];
                    if record.flags & PICTURE != 0
                        && (best == NONE || {
                            let best = &snapshot.tracks.records[best as usize];
                            let sort = |record| snapshot.track_sort(record);
                            ((record.disc, record.number).cmp(&(best.disc, best.number)))
                                .then_with(|| sort(record).cmp(&sort(best)))
                                .then(record.key.cmp(&best.key))
                                .is_lt()
                        })
                    {
                        derived.album_covers[album as usize] = slot;
                    }
                } else if record.flags & PICTURE != 0 {
                    let rank = (snapshot.track_sort(record), i64::from(record.key));
                    for artist in dedup(runs[0]) {
                        if artist_track.get(&artist).is_none_or(|best| rank < *best) {
                            artist_track.insert(artist, rank.clone());
                        }
                    }
                }
                for artist in dedup(runs[0]) {
                    derived.artists[0][artist as usize].add(record);
                    owners[0].push(artist);
                }
                for artist in dedup(context.album_artists(record)) {
                    derived.artists[1][artist as usize].add(record);
                    owners[1].push(artist);
                }
                context.tags_of(record, &mut tags);
                for tag in &tags {
                    derived.tags[*tag as usize].add(record);
                    owners[2].push(*tag);
                }
                for folder in dedup(runs[3]) {
                    derived.folders[folder as usize].add(record);
                    owners[3].push(folder);
                }
            }
            if album == NONE {
                continue;
            }
            for owner in &mut owners {
                owner.sort_unstable();
                owner.dedup();
            }
            for artist in &owners[0] {
                derived.artists[0][*artist as usize].albums += 1;
            }
            for artist in &owners[1] {
                derived.artists[1][*artist as usize].albums += 1;
            }
            for tag in &owners[2] {
                derived.tags[*tag as usize].albums += 1;
            }
            for folder in &owners[3] {
                derived.folders[*folder as usize].albums += 1;
            }
            let record = &snapshot.albums.records[album as usize];
            if record.flags & PICTURE != 0 || derived.album_covers[album as usize] != NONE {
                let rank = (
                    Cow::Borrowed(snapshot.text(record.sort)),
                    i64::from(record.key),
                );
                let mut related = owners[0].clone();
                related.extend(snapshot.album_runs(record)[0]);
                related.sort_unstable();
                related.dedup();
                for artist in related {
                    if artist_album.get(&artist).is_none_or(|best| rank < *best) {
                        artist_album.insert(artist, rank.clone());
                    }
                }
            }
        }
        for (artist, (_, key)) in artist_track {
            if let Some(slot) = snapshot.tracks.slot(key) {
                derived.artist_covers[artist as usize] = Borrowed::Track(slot);
            }
        }
        for (artist, (_, key)) in artist_album {
            if let Some(slot) = snapshot.albums.slot(key) {
                derived.artist_covers[artist as usize] = Borrowed::Album(slot);
            }
        }
        if folder.is_none() {
            derived.album_tracks = visible.into();
        }
        derived
    }
}

/// Plays and last plays of every collection, from one pass over the visible tracks played: what
/// rows and orders that show activity add to [`Derived`]. A listen rebuilds only this.
pub(crate) struct Activity {
    albums: Vec<Totals>,
    /// Track artists and album artists.
    artists: [Vec<Totals>; 2],
    tags: Vec<Totals>,
}

impl Activity {
    fn build(context: &Context<'_>, folder: Option<u32>) -> Self {
        let snapshot = context.snapshot;
        let artists = snapshot.artists.records.len();
        let mut activity = Self {
            albums: vec![Totals::default(); snapshot.albums.records.len()],
            artists: [
                vec![Totals::default(); artists],
                vec![Totals::default(); artists],
            ],
            tags: vec![Totals::default(); snapshot.tags.records.len()],
        };
        let mut tags = Vec::new();
        // Only tracks with stats carry plays, from Rufin's listens or their source.
        for (&slot, record) in snapshot
            .stats
            .keys()
            .filter_map(|slot| Some((slot, snapshot.tracks.live(*slot)?)))
        {
            let runs = snapshot.track_runs(record);
            if !record.indexed() || folder.is_some_and(|folder| !runs[3].contains(&folder)) {
                continue;
            }
            let played = context.played(slot, record);
            if played.plays == 0 && played.last.is_none() {
                continue;
            }
            if let Some(album) = context.album_of(record) {
                activity.albums[album as usize].add_played(played);
            }
            for artist in dedup(runs[0]) {
                activity.artists[0][artist as usize].add_played(played);
            }
            for artist in dedup(context.album_artists(record)) {
                activity.artists[1][artist as usize].add_played(played);
            }
            context.tags_of(record, &mut tags);
            for tag in &tags {
                activity.tags[*tag as usize].add_played(played);
            }
        }
        activity
    }
}

/// The collection totals a read uses: [`Derived`]'s, with [`Activity`]'s plays when the read
/// shows or orders by them.
#[derive(Clone, Copy)]
pub(crate) struct Totaled<'a> {
    pub(crate) derived: &'a Derived,
    pub(crate) activity: Option<&'a Activity>,
}

impl Totaled<'_> {
    fn with(&self, mut totals: Totals, plays: impl Fn(&Activity) -> Totals) -> Totals {
        if let Some(activity) = self.activity {
            let played = plays(activity);
            totals.plays = played.plays;
            totals.last_played = played.last_played;
        }
        totals
    }

    pub(crate) fn album(&self, slot: u32) -> Totals {
        let slot = slot as usize;
        self.with(self.derived.albums[slot], |activity| activity.albums[slot])
    }

    /// An artist's totals: as track artist, or as album artist when `role` is 1.
    pub(crate) fn artist(&self, role: usize, slot: u32) -> Totals {
        let slot = slot as usize;
        self.with(self.derived.artists[role][slot], |activity| {
            activity.artists[role][slot]
        })
    }

    pub(crate) fn tag(&self, slot: u32) -> Totals {
        let slot = slot as usize;
        self.with(self.derived.tags[slot], |activity| activity.tags[slot])
    }
}

/// How many visible tracks of each collection are downloaded, in a music folder, from one pass
/// over the downloaded tracks: what [`Derived`] counts, in the same folder. A download changes
/// only the counts of its track.
#[derive(Clone)]
pub(crate) struct Downloaded {
    pub(crate) albums: Vec<u32>,
    /// Track artists and album artists.
    pub(crate) artists: [Vec<u32>; 2],
    pub(crate) tags: Vec<u32>,
    pub(crate) folders: Vec<u32>,
}

impl Downloaded {
    fn build(context: &Context<'_>, folder: Option<u32>) -> Self {
        let snapshot = context.snapshot;
        let artists = snapshot.artists.records.len();
        let mut downloaded = Self {
            albums: vec![0; snapshot.albums.records.len()],
            artists: [vec![0; artists], vec![0; artists]],
            tags: vec![0; snapshot.tags.records.len()],
            folders: vec![0; snapshot.folders.records.len()],
        };
        // Only the downloaded tracks, so a download costs what is downloaded, not the library.
        for key in &snapshot.download_keys {
            let record = snapshot.tracks.get(i64::from(*key));
            if let Some(record) = record.filter(|record| record.flags & DOWNLOADED != 0) {
                downloaded.count(context, record, folder, 1);
            }
        }
        downloaded
    }

    /// Counts a visible track of the folder in its collections: `step` 1 for a download, -1
    /// for one that went.
    fn count(&mut self, context: &Context<'_>, record: &TrackRec, folder: Option<u32>, step: i32) {
        if !record.indexed() || !context.in_folder(record, folder) {
            return;
        }
        let add = |count: &mut u32| *count = count.wrapping_add_signed(step);
        if let Some(album) = context.album_of(record) {
            add(&mut self.albums[album as usize]);
        }
        let runs = context.snapshot.track_runs(record);
        for artist in dedup(runs[0]) {
            add(&mut self.artists[0][artist as usize]);
        }
        for artist in dedup(context.album_artists(record)) {
            add(&mut self.artists[1][artist as usize]);
        }
        let mut tags = Vec::new();
        context.tags_of(record, &mut tags);
        for tag in tags {
            add(&mut self.tags[tag as usize]);
        }
        for folder in dedup(runs[3]) {
            add(&mut self.folders[folder as usize]);
        }
    }
}

fn dedup(slots: &[u32]) -> impl Iterator<Item = u32> + '_ {
    slots
        .iter()
        .enumerate()
        .filter(|(index, slot)| !slots[..*index].contains(slot))
        .map(|(_, slot)| *slot)
}

/// Where a row's picture binding comes from. The bindings are not resident; a reader fetches
/// the named rows by key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Art {
    None,
    Track(i64),
    Album(i64),
    /// An artist's own candidates and the picture it borrows.
    Artist(i64, Option<Picture>),
    /// An album's cover lookup, then the first artist's art as `Artist` holds it.
    Release(i64, Option<(i64, Option<Picture>)>),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Picture {
    Track(i64),
    Album(i64),
}

impl Art {
    fn artist(self) -> Option<(i64, Option<Picture>)> {
        match self {
            Self::Artist(key, borrowed) => Some((key, borrowed)),
            _ => None,
        }
    }
}

impl Context<'_> {
    /// Own picture when covers are distinct, the album has none or the track is a video, whose
    /// cover is a frame of it; else the album's, else the first artist's. An album's cover
    /// lookup falls back to that artist.
    pub(crate) fn track_art(&self, derived: &Derived, record: &TrackRec) -> Art {
        let album = self
            .album_of(record)
            .map_or(Art::None, |album| self.album_art(derived, album));
        if record.flags & PICTURE != 0
            && (self.snapshot.distinct_track_covers
                || record.flags & VIDEO != 0
                || matches!(album, Art::None | Art::Release(_, None)))
        {
            return Art::Track(i64::from(record.key));
        }
        let artist = || {
            self.snapshot.track_runs(record)[0]
                .iter()
                .map(|artist| self.artist_art(derived, *artist))
                .find(|art| *art != Art::None)
                .unwrap_or(Art::None)
        };
        match album {
            Art::None => artist(),
            Art::Release(album, None) => Art::Release(album, artist().artist()),
            album => album,
        }
    }

    /// Own picture, else its first pictured track's, else its cover lookup when lookup is on,
    /// else its first artist's.
    pub(crate) fn album_art(&self, derived: &Derived, slot: u32) -> Art {
        let Some(record) = self.snapshot.albums.live(slot) else {
            return Art::None;
        };
        if record.flags & PICTURE != 0 {
            return Art::Album(i64::from(record.key));
        }
        if let Some(track) = derived
            .album_covers
            .get(slot as usize)
            .and_then(|cover| self.snapshot.tracks.live(*cover))
        {
            return Art::Track(i64::from(track.key));
        }
        let artist = self.snapshot.album_runs(record)[0]
            .first()
            .map_or(Art::None, |artist| self.artist_art(derived, *artist));
        if self.snapshot.cover_lookup {
            return Art::Release(i64::from(record.key), artist.artist());
        }
        artist
    }

    pub(crate) fn artist_art(&self, derived: &Derived, slot: u32) -> Art {
        let Some(record) = self.snapshot.artists.live(slot) else {
            return Art::None;
        };
        let borrowed = match derived.artist_covers.get(slot as usize) {
            Some(Borrowed::Album(album)) => match self.album_art(derived, *album) {
                Art::Album(key) => Some(Picture::Album(key)),
                Art::Track(key) => Some(Picture::Track(key)),
                _ => None,
            },
            Some(Borrowed::Track(track)) => self
                .snapshot
                .tracks
                .live(*track)
                .map(|track| Picture::Track(i64::from(track.key))),
            _ => None,
        };
        if record.flags & PICTURE == 0 && borrowed.is_none() {
            return Art::None;
        }
        Art::Artist(i64::from(record.key), borrowed)
    }
}

/// A row of a member order while it is built: a track slot and, in a playlist, the key of the
/// entry that holds it and that entry's index in the playlist, else zeros.
type Member = (u32, u32, u32);

/// Facts a reader needs from the Store before it orders: they are not resident.
#[derive(Default)]
pub(crate) struct Inputs {
    /// Track keys of requested object ids, in request order.
    pub(crate) objects: Vec<i64>,
    /// Listens of each smart playlist window by track key: plays, skips and last play.
    pub(crate) periods: HashMap<Option<i64>, HashMap<i64, Played>>,
    /// A smart playlist's members as of the time its page opened, by track key.
    pub(crate) smart: Option<Arc<Vec<i64>>>,
    /// The listens a History order shows.
    pub(crate) history: Vec<Listen>,
    /// The time smart playlists are evaluated at, in unix seconds.
    pub(crate) now: i64,
    /// A playlist's order as its editor's draft holds it, entry keys first to last.
    pub(crate) draft: Option<Arc<[i64]>>,
}

/// Whether `parts` and `year`, joined by spaces and folded, hold the folded `text`; a `word`
/// text matches a whole word only. The joined text reuses one buffer per thread.
// The Android targets' thread_local expansion hides its const block from this lint.
#[allow(clippy::missing_const_for_thread_local)]
pub(crate) fn holds(parts: &[&str], year: Option<i16>, text: &str, word: bool) -> bool {
    use std::fmt::Write as _;
    thread_local!(static JOINED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });
    text.is_empty()
        || JOINED.with_borrow_mut(|joined| {
            joined.clear();
            for part in parts {
                for character in part.chars() {
                    names::fold(character, joined);
                }
                joined.push(' ');
            }
            if let Some(year) = year {
                let _ = write!(joined, "{year}");
            }
            if word {
                joined.split_whitespace().any(|word| word == text)
            } else {
                joined.contains(text)
            }
        })
}

/// A filter as clients type it: trimmed, folded and bounded.
pub(crate) fn filter_text(filter: &str) -> String {
    names::folded(filter.trim()).chars().take(256).collect()
}

impl<'a> Context<'a> {
    /// The texts a filter or Search term is looked for in a track: its title, artist, album
    /// and comment, its album artists' names and its tags', as its genres are.
    pub(crate) fn track_texts(&self, record: &TrackRec) -> Vec<&'a str> {
        let snapshot = self.snapshot;
        let mut texts = [
            record.title,
            record.artist,
            record.album_title,
            record.comment,
        ]
        .map(|part| snapshot.text(part))
        .to_vec();
        texts.extend(
            (self.album_artists(record).iter())
                .filter_map(|slot| snapshot.artists.live(*slot))
                .map(|artist| snapshot.text(artist.name)),
        );
        texts.extend(
            self.track_tags(record)
                .filter_map(|slot| snapshot.tags.live(slot))
                .map(|tag| snapshot.text(tag.name)),
        );
        texts
    }

    /// The texts a filter or Search term is looked for in an album: its title and artist, and
    /// its credited artists' and tags' names.
    pub(crate) fn album_texts(&self, record: &AlbumRec) -> Vec<&'a str> {
        let snapshot = self.snapshot;
        let runs = snapshot.album_runs(record);
        let mut texts = vec![snapshot.text(record.title), snapshot.text(record.artist)];
        texts.extend(
            (runs[0].iter())
                .filter_map(|slot| snapshot.artists.live(*slot))
                .map(|artist| snapshot.text(artist.name)),
        );
        texts.extend(
            (runs[1].iter())
                .filter_map(|slot| snapshot.tags.live(*slot))
                .map(|tag| snapshot.text(tag.name)),
        );
        texts
    }

    /// Whether one of a track's texts or its year holds a filter or Search term.
    pub(crate) fn track_holds(&self, record: &TrackRec, text: &str, word: bool) -> bool {
        (self.track_texts(record).iter()).any(|part| holds(&[part], None, text, word))
            || year_of(record.year).is_some_and(|year| holds(&[], Some(year), text, word))
    }

    /// Whether one of an album's texts holds a filter or Search term, or its year is it.
    pub(crate) fn album_holds(&self, record: &AlbumRec, text: &str, word: bool) -> bool {
        (self.album_texts(record).iter()).any(|part| holds(&[part], None, text, word))
            || year_of(record.year).is_some_and(|year| year.to_string() == text)
    }
}

/// Orders nulls last whatever the direction.
fn nulls_last<T: Ord>(left: Option<T>, right: Option<T>, descending: bool) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => directed(left.cmp(&right), descending),
    }
}

/// The Date favorited order of two rows' favorite and its date: dated favorites by date, then
/// favorites without a date, then the rest, in either direction.
fn by_favorited(
    (left, left_at): (bool, Option<u32>),
    (right, right_at): (bool, Option<u32>),
    descending: bool,
) -> Ordering {
    nulls_last(left_at, right_at, descending).then(right.cmp(&left))
}

fn directed(order: Ordering, descending: bool) -> Ordering {
    if descending { order.reverse() } else { order }
}

/// An album's sort facts, read only for sorts that look at the album.
struct AlbumSort<'a> {
    sort: Cow<'a, str>,
    year: Option<i16>,
    key: i64,
}

/// A track with the sort facts its sort needs.
struct Sorted<'a> {
    member: Member,
    position: usize,
    record: &'a TrackRec,
    artist: &'a str,
    sort: Cow<'a, str>,
    played: Played,
    album: Option<AlbumSort<'a>>,
    /// The first artist's, the album artist's or the genre's sort text, for those sorts.
    text: Option<Cow<'a, str>>,
    /// What a sort by a field analysis measures compares; none where the track has no value.
    measured: Option<u64>,
}

impl Context<'_> {
    fn sorted(&self, sort: LibraryField, position: usize, member: Member) -> Sorted<'_> {
        use LibraryField as S;
        let snapshot = self.snapshot;
        let record = &snapshot.tracks.records[member.0 as usize];
        let album = matches!(sort, S::Artist | S::AlbumArtist | S::Album | S::TrackNumber)
            .then(|| snapshot.albums.live(record.album))
            .flatten()
            .map(|album| AlbumSort {
                sort: snapshot.album_sort(album),
                year: year_of(album.year),
                key: i64::from(album.key),
            });
        Sorted {
            member,
            position,
            record,
            artist: snapshot.text(record.artist),
            sort: snapshot.track_sort(record),
            played: if sort.activity_sensitive() {
                self.played(member.0, record)
            } else {
                Played::default()
            },
            text: match sort {
                // A track a source lists without its album sorts by the album title it shows.
                S::Album => album.as_ref().map(|album| album.sort.clone()).or_else(|| {
                    Some(snapshot.text(record.album_title))
                        .filter(|title| !title.is_empty())
                        .map(super::snapshot::plain_sort)
                }),
                S::Artist => snapshot.track_runs(record)[0]
                    .iter()
                    .find_map(|slot| self.artist_sort(*slot)),
                S::AlbumArtist => snapshot
                    .albums
                    .live(record.album)
                    .and_then(|_| self.album_artist_sort(record.album)),
                S::Genre => self.genre_sort(record),
                S::Format => Some(snapshot.text(record.format))
                    .filter(|format| !format.is_empty())
                    .map(|format| Cow::Owned(format.to_lowercase())),
                S::Source => snapshot
                    .source_key(record.source)
                    .and_then(|key| snapshot.source(key))
                    .map(|source| Cow::Owned(source.name.to_lowercase())),
                _ => None,
            },
            measured: match sort {
                S::Bpm => snapshot.bpm(member.0, record).map(u64::from),
                S::LoudnessRange | S::Integrity | S::DecodedLength => {
                    let measured = snapshot.measured(member.0);
                    match sort {
                        // In thousandths of a LU.
                        S::LoudnessRange => {
                            (measured.loudness_range).map(|range| (range * 1000.0).round() as u64)
                        }
                        S::Integrity => measured.integrity.map(|outcome| outcome.stored() as u64),
                        _ => measured.decoded_micros,
                    }
                }
                _ => None,
            },
            album,
        }
    }

    /// Text of the letter index of a track order.
    /// The section of a row, from the text its sort compares.
    fn track_section(sort: LibraryField, row: &Sorted<'_>) -> Option<&'static str> {
        use LibraryField as S;
        Some(bucket(match sort {
            S::Title => &row.sort,
            S::Artist | S::AlbumArtist | S::Genre | S::Album => {
                row.text.as_deref().unwrap_or_default()
            }
            _ => return None,
        }))
    }
}

fn compare_tracks(
    sort: LibraryField,
    descending: bool,
    a: &Sorted<'_>,
    b: &Sorted<'_>,
) -> Ordering {
    use LibraryField as S;
    let (left, right) = (a.record, b.record);
    let key = left.key.cmp(&right.key);
    let text = a.sort.cmp(&b.sort);
    let first = |order: Ordering| directed(order, descending);
    let disc = left.disc.cmp(&right.disc);
    let number = left.number.cmp(&right.number);
    fn album_sort<'a>(row: &'a Sorted<'_>) -> Option<&'a str> {
        row.album.as_ref().map(|album| album.sort.as_ref())
    }
    fn album_key(row: &Sorted<'_>) -> Option<i64> {
        row.album.as_ref().map(|album| album.key)
    }
    let album_order = || {
        nulls_last(
            a.album.as_ref().and_then(|album| album.year),
            b.album.as_ref().and_then(|album| album.year),
            false,
        )
        .then_with(|| album_sort(a).cmp(&album_sort(b)))
        .then_with(|| nulls_last(album_key(a), album_key(b), false))
    };
    let album_tail = || album_order().then(disc).then(number);
    let order = match sort {
        S::RowIndex => return first(a.position.cmp(&b.position)),
        S::TrackNumber => album_order().then(first(disc)).then(first(number)),
        S::Artist => nulls_last(a.text.as_deref(), b.text.as_deref(), descending)
            .then_with(|| first(a.artist.cmp(b.artist)))
            .then_with(album_tail),
        S::AlbumArtist => {
            nulls_last(a.text.as_deref(), b.text.as_deref(), descending).then_with(album_tail)
        }
        S::Album => nulls_last(a.text.as_deref(), b.text.as_deref(), descending)
            .then_with(|| nulls_last(album_key(a), album_key(b), false))
            .then(disc)
            .then(number),
        S::Year => nulls_last(year_of(left.year), year_of(right.year), descending),
        S::ReleaseDate => nulls_last(
            release_of(left.release),
            release_of(right.release),
            descending,
        ),
        S::DateAdded => nulls_last(known(left.added), known(right.added), descending),
        S::DateModified => nulls_last(known(left.modified), known(right.modified), descending),
        S::LastPlayed => nulls_last(a.played.last, b.played.last, descending),
        S::PlayCount => first(a.played.plays.cmp(&b.played.plays)),
        S::UserRating => nulls_last(
            rating(left.rating, left.native_rating),
            rating(right.rating, right.native_rating),
            descending,
        ),
        S::Genre | S::Format | S::Source => {
            nulls_last(a.text.as_deref(), b.text.as_deref(), descending)
        }
        S::DiscNumber => first(disc).then_with(|| album_order()).then(number),
        S::Bitrate => nulls_last(
            measured(left.bitrate_kbps),
            measured(right.bitrate_kbps),
            descending,
        ),
        S::SampleRate => nulls_last(
            measured(left.sample_rate_hz),
            measured(right.sample_rate_hz),
            descending,
        ),
        S::BitDepth => nulls_last(
            measured(u32::from(left.bit_depth)),
            measured(u32::from(right.bit_depth)),
            descending,
        ),
        S::Channels => nulls_last(
            measured(u32::from(left.channels)),
            measured(u32::from(right.channels)),
            descending,
        ),
        S::Bpm | S::LoudnessRange | S::Integrity | S::DecodedLength => {
            nulls_last(a.measured, b.measured, descending)
        }
        S::Duration => first(left.duration_ms.cmp(&right.duration_ms)),
        S::Favorite => first(favorite(left.flags).cmp(&favorite(right.flags))),
        S::DateFavorited => by_favorited(
            (
                favorite(left.flags),
                favorited(left.flags, [left.favorited, left.native_favorited]),
            ),
            (
                favorite(right.flags),
                favorited(right.flags, [right.favorited, right.native_favorited]),
            ),
            descending,
        ),
        S::AlbumCount | S::SongCount => Ordering::Equal,
        _ => return first(text).then(key),
    };
    order.then(text).then(key)
}

impl Context<'_> {
    pub(crate) fn in_folder(&self, record: &TrackRec, folder: Option<u32>) -> bool {
        folder.is_none_or(|folder| self.snapshot.track_runs(record)[3].contains(&folder))
    }

    /// Whether a track of a collection of every source is in `folder`: a folder narrows only
    /// its own source's tracks.
    pub(crate) fn in_source_folder(&self, record: &TrackRec, folder: Option<u32>) -> bool {
        folder.is_none_or(|folder| {
            record.source != self.snapshot.folders.records[folder as usize].source
                || self.snapshot.track_runs(record)[3].contains(&folder)
        })
    }

    /// The music folder a read of `owner`'s tracks keeps, or None when the folder is gone. A
    /// folder narrows only a read of its own source; a smart playlist, of every source, keeps
    /// it for its tracks of that source.
    pub(crate) fn folder_slot(
        &self,
        folder: Option<crate::FolderKey>,
        owner: Option<u16>,
    ) -> Option<Option<u32>> {
        let Some(key) = folder else {
            return Some(None);
        };
        let folder = self.snapshot.folders.slot(key.raw())?;
        let source = self.snapshot.folders.records[folder as usize].source;
        Some(owner.is_none_or(|owner| owner == source).then_some(folder))
    }

    /// The music folder a row of `kind`, of source `owner` (None for every source), counts its
    /// totals and downloads in when the rows read in `folder`: the rows' own when the one rule
    /// ([`crate::CatalogKind::follows_folder`]) narrows that kind, else none. None when the
    /// folder is gone.
    pub(crate) fn row_folder(
        &self,
        folder: Option<crate::FolderKey>,
        kind: crate::CatalogKind,
        owner: Option<u16>,
    ) -> Option<Option<u32>> {
        self.folder_slot(folder.filter(|_| kind.follows_folder()), owner)
    }

    /// The music folder a list read keeps, or None when the folder is gone.
    pub(crate) fn list_folder(&self, read: &ListRead) -> Option<Option<u32>> {
        let owner = read.source.and_then(|source| self.source_slot(source));
        self.folder_slot(read.folder, owner)
    }

    /// The source a collection's tracks belong to; None for one of every source.
    fn collection_source(&self, collection: &Collection) -> Option<u16> {
        let snapshot = self.snapshot;
        match collection {
            Collection::Source(source)
            | Collection::Objects { source, .. }
            | Collection::Tracks { source, .. } => self.source_slot(*source),
            Collection::Album(key) => snapshot.albums.get(key.raw()).map(Packed::source),
            Collection::Artist { key, .. } => snapshot.artists.get(key.raw()).map(Packed::source),
            Collection::Genre(key) => snapshot.tags.get(key.raw()).map(Packed::source),
            Collection::Mood(key) => snapshot.tags.get(key.raw()).map(Packed::source),
            Collection::Playlist(key) => snapshot.playlists.get(key.raw()).map(Packed::source),
            Collection::Smart { .. } | Collection::History { .. } => None,
        }
    }

    /// Visible tracks of a source, in slot order.
    fn source_tracks(&self, source: SourceKey, folder: Option<u32>) -> Vec<u32> {
        let Some(owner) = self.source_slot(source) else {
            return Vec::new();
        };
        self.snapshot
            .tracks
            .iter()
            .filter(|(_, record)| {
                record.source == owner && record.indexed() && self.in_folder(record, folder)
            })
            .map(|(slot, _)| slot)
            .collect()
    }

    /// The members a collection holds before filters and sorting. Albums, artists, genres and
    /// moods are read by [`Context::scanned_members`].
    fn collection_members(
        &self,
        collection: &Collection,
        folder: Option<u32>,
        inputs: &Inputs,
    ) -> Vec<Member> {
        let snapshot = self.snapshot;
        let member = |track| (track, 0, 0);
        match collection {
            Collection::Source(source) => self
                .source_tracks(*source, folder)
                .into_iter()
                .map(member)
                .collect(),
            Collection::Objects { .. } => {
                let mut seen = HashSet::new();
                inputs
                    .objects
                    .iter()
                    .filter_map(|key| snapshot.tracks.slot(*key))
                    .filter(|slot| seen.insert(*slot))
                    .filter(|slot| {
                        self.visible(*slot)
                            .is_some_and(|record| self.in_folder(record, folder))
                    })
                    .map(member)
                    .collect()
            }
            Collection::Playlist(key) => {
                let Some(playlist) = snapshot.playlists.get(key.raw()) else {
                    return Vec::new();
                };
                let live = |entry: &crate::catalog::snapshot::Entry<u32>| {
                    snapshot.tracks.live(entry.track).is_some()
                };
                // While the playlist edits, its page shows the draft's order.
                if let Some(draft) = &inputs.draft {
                    let entries = playlist
                        .entries
                        .iter()
                        .map(|entry| (entry.key, entry))
                        .collect::<HashMap<_, _>>();
                    return draft
                        .iter()
                        .filter_map(|key| entries.get(key).copied())
                        .zip(0..)
                        .filter(|(entry, _)| live(entry))
                        .map(|(entry, position)| (entry.track, entry.key as u32, position))
                        .collect();
                }
                playlist
                    .entries
                    .iter()
                    .zip(0..)
                    .filter(|(entry, _)| live(entry))
                    .map(|(entry, position)| (entry.track, entry.key as u32, position))
                    .collect()
            }
            Collection::Smart { .. } => inputs
                .smart
                .as_deref()
                .map_or_else(Vec::new, |tracks| self.listed_tracks(tracks, folder))
                .into_iter()
                .map(member)
                .collect(),
            Collection::Tracks { keys, .. } => self
                .listed_tracks(
                    &keys.iter().map(|key| key.raw()).collect::<Vec<_>>(),
                    folder,
                )
                .into_iter()
                .map(member)
                .collect(),
            Collection::Album(_)
            | Collection::Artist { .. }
            | Collection::Genre(_)
            | Collection::Mood(_)
            | Collection::History { .. } => Vec::new(),
        }
    }

    /// The tracks of each album, artist, genre and mood among `wanted`, each in its music
    /// folder: albums from the whole library's `derived`, the others from one pass over the
    /// catalog; None for other collections.
    fn scanned_members(
        &self,
        derived: &Derived,
        wanted: &[Option<(&Collection, Option<u32>)>],
    ) -> Vec<Option<Vec<Member>>> {
        let snapshot = self.snapshot;
        // Positions in `wanted` by the slot that owns them: artists, album artists, genres and
        // moods.
        let mut owners: [HashMap<u32, Vec<usize>>; 4] = Default::default();
        let mut found = vec![None; wanted.len()];
        for (position, (collection, _)) in wanted
            .iter()
            .enumerate()
            .filter_map(|(position, wanted)| Some((position, (*wanted)?)))
        {
            let (kind, slot) = match collection {
                Collection::Album(key) => {
                    let folder = wanted[position].and_then(|(_, folder)| folder);
                    let tracks = snapshot
                        .albums
                        .slot(key.raw())
                        .into_iter()
                        .flat_map(|album| {
                            derived.album_members(album).filter(|slot| {
                                self.in_folder(&snapshot.tracks.records[*slot as usize], folder)
                            })
                        });
                    found[position] = Some(tracks.map(|slot| (slot, 0, 0)).collect());
                    continue;
                }
                Collection::Artist { key, album_artist } => {
                    (usize::from(*album_artist), snapshot.artists.slot(key.raw()))
                }
                Collection::Genre(key) => (2, snapshot.tags.slot(key.raw())),
                Collection::Mood(key) => (3, snapshot.tags.slot(key.raw())),
                _ => continue,
            };
            found[position] = Some(Vec::new());
            if let Some(slot) = slot {
                owners[kind].entry(slot).or_default().push(position);
            }
        }
        if owners.iter().all(HashMap::is_empty) {
            return found;
        }
        let [artists, album_artists, genres, moods] = &owners;
        let mut tags = Vec::new();
        for (slot, record) in snapshot.tracks.iter() {
            if !record.indexed() {
                continue;
            }
            let mut add = |positions: Option<&Vec<usize>>| {
                for position in positions.into_iter().flatten() {
                    let folder = wanted[*position].and_then(|(_, folder)| folder);
                    if let Some(members) = &mut found[*position]
                        && self.in_folder(record, folder)
                    {
                        members.push((slot, 0, 0));
                    }
                }
            };
            if !artists.is_empty() {
                for artist in dedup(snapshot.track_runs(record)[0]) {
                    add(artists.get(&artist));
                }
            }
            if !album_artists.is_empty() {
                for artist in dedup(self.album_artists(record)) {
                    add(album_artists.get(&artist));
                }
            }
            if !genres.is_empty() || !moods.is_empty() {
                self.tags_of(record, &mut tags);
                for tag in &tags {
                    add(genres.get(tag).or_else(|| moods.get(tag)));
                }
            }
        }
        found
    }

    /// Member reads' rows in order, before their filters. Albums, artists, genres and moods
    /// among them take their tracks from one pass over the catalog.
    fn member_bases(
        &self,
        derived: &Derived,
        reads: &[(&MemberRead, &Inputs)],
    ) -> Vec<Vec<Member>> {
        // Each read's collection in the music folder it keeps; None when that folder is gone.
        let wanted = reads
            .iter()
            .map(|(read, _)| {
                let owner = self.collection_source(&read.collection);
                let folder = self.folder_slot(read.folder, owner)?;
                Some((&read.collection, folder))
            })
            .collect::<Vec<_>>();
        let scanned = self.scanned_members(derived, &wanted);
        reads
            .iter()
            .zip(wanted)
            .zip(scanned)
            .map(|(((read, inputs), wanted), scanned)| {
                let members = match (scanned, wanted) {
                    (Some(members), _) => members,
                    (None, Some((collection, folder))) => {
                        self.collection_members(collection, folder, inputs)
                    }
                    (None, None) => Vec::new(),
                };
                self.sort_members(read, members)
            })
            .collect()
    }

    /// Members in a member read's order.
    fn sort_members(&self, read: &MemberRead, members: Vec<Member>) -> Vec<Member> {
        if matches!(read.collection, Collection::Smart { .. }) && read.sort.is_none() {
            return members;
        }
        let sort = read.effective_sort();
        let mut rows = members
            .into_iter()
            .enumerate()
            .map(|(position, member)| self.sorted(sort, position, member))
            .collect::<Vec<_>>();
        use crate::HomeBlockKind as Block;
        match read.filters.home {
            Some(Block::RecentlyPlayed) => rows.retain(|row| row.played.last.is_some()),
            Some(Block::MostPlayed) => rows.retain(|row| row.played.plays > 0),
            _ => {}
        }
        rows.sort_by(|a, b| {
            let key = || a.record.key.cmp(&b.record.key);
            match read.filters.home {
                Some(Block::RecentlyPlayed) => {
                    return b.played.last.cmp(&a.played.last).then_with(key);
                }
                Some(Block::MostPlayed) => {
                    return b
                        .played
                        .plays
                        .cmp(&a.played.plays)
                        .then_with(|| a.sort.cmp(&b.sort))
                        .then_with(key);
                }
                _ => {}
            }
            compare_tracks(sort, read.descending, a, b).then(a.position.cmp(&b.position))
        });
        rows.into_iter().map(|row| row.member).collect()
    }

    /// A read's filters as its rows are tested: the genres as the tags that have their names.
    fn kept<'f>(&self, filters: &'f Filters) -> Kept<'f> {
        let snapshot = self.snapshot;
        let genres = if filters.genres.is_empty() {
            Vec::new()
        } else {
            snapshot
                .tags
                .iter()
                .filter(|(_, record)| {
                    record.kind() == TagKind::Genre
                        && filters
                            .genres
                            .contains(&snapshot.text(record.name).to_lowercase())
                })
                .map(|(slot, _)| slot)
                .collect()
        };
        Kept { filters, genres }
    }

    /// Whether a track passes a member read's filters.
    fn member_keep(&self, kept: &Kept<'_>, filter: &str, record: &TrackRec) -> bool {
        let filters = kept.filters;
        self.track_holds(record, filter, false)
            && (!filters.favorites || favorite(record.flags))
            && (!filters.downloaded || record.flags & DOWNLOADED != 0)
            && (!filters.here || self.plays_here(record))
            && (!filters.videos || record.flags & (VIDEO | VIDEO_PAIR) != 0)
            && (!filters.no_album || self.album_of(record).is_none())
            && (filters.genres.is_empty() || self.track_tags(record).any(|slot| kept.genre(slot)))
            && kept.facts(
                record.year,
                record.rating,
                record.native_rating,
                record.added,
            )
            && filters.fidelity.is_none_or(|fidelity| {
                let lossless =
                    record.bit_depth > 0 || lossless_format(self.snapshot.text(record.format));
                match fidelity {
                    Fidelity::Lossless => lossless,
                    Fidelity::HiRes => {
                        lossless && (record.bit_depth > 16 || record.sample_rate_hz > 48_000)
                    }
                }
            })
    }

    /// Whether an album passes a list read's filters.
    fn album_keep(&self, kept: &Kept<'_>, record: &AlbumRec) -> bool {
        let filters = kept.filters;
        (!filters.favorites || favorite(record.flags))
            && (filters.genres.is_empty()
                || self.snapshot.album_runs(record)[1]
                    .iter()
                    .any(|slot| kept.genre(*slot)))
            && kept.facts(
                record.year,
                record.rating,
                record.native_rating,
                record.added,
            )
    }

    /// Letter sections of a member order.
    fn member_sections(&self, read: &MemberRead, keys: &[u32]) -> Vec<crate::ScrollSection> {
        let sort = read.effective_sort();
        if matches!(read.collection, Collection::Smart { .. }) && read.sort.is_none() {
            return Vec::new();
        }
        let tracks = &self.snapshot.tracks;
        sections(keys.iter().enumerate().map(
            |(position, key)| match tracks.slot(i64::from(*key)) {
                Some(slot) => Self::track_section(sort, &self.sorted(sort, position, (slot, 0, 0))),
                None => Some(bucket("")),
            },
        ))
    }

    /// Disc sections of an album order: where each disc starts, when there are several.
    fn disc_sections(&self, read: &MemberRead, keys: &[u32]) -> Vec<(u32, i64)> {
        if read.effective_sort() != LibraryField::TrackNumber {
            return Vec::new();
        }
        let tracks = &self.snapshot.tracks;
        let mut sections = Vec::<(u32, i64)>::new();
        for (position, key) in keys.iter().enumerate() {
            let disc = tracks
                .get(i64::from(*key))
                .map_or(0, |record| i64::from(record.disc));
            if sections.last().is_none_or(|(_, last)| *last != disc) {
                sections.push((position as u32, disc));
            }
        }
        if sections.iter().filter(|(_, disc)| *disc > 0).count() <= 1 {
            return Vec::new();
        }
        sections
    }
}

/// The letter-index bucket of a text: A-Z, kana rows, 漢 for ideographs, Hangul by its initial
/// consonant (a doubled one under its single), # for digits and other ASCII, and … for the rest.
pub(crate) fn bucket(text: &str) -> &'static str {
    const KANA: [&str; 10] = ["あ", "か", "さ", "た", "な", "は", "ま", "や", "ら", "わ"];
    // The 19 initial consonants in Unicode's order, each doubled one under its single.
    const INITIALS: [&str; 19] = [
        "ㄱ", "ㄱ", "ㄴ", "ㄷ", "ㄷ", "ㄹ", "ㅁ", "ㅂ", "ㅂ", "ㅅ", "ㅅ", "ㅇ", "ㅈ", "ㅈ", "ㅊ",
        "ㅋ", "ㅌ", "ㅍ", "ㅎ",
    ];
    let Some(first) = text.chars().next() else {
        return "#";
    };
    if first.is_ascii_alphabetic() {
        const LETTERS: [&str; 26] = [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q",
            "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
        ];
        return LETTERS[usize::from(first.to_ascii_lowercase() as u8 - b'a')];
    }
    let code = u32::from(first);
    match code {
        65382..=65437 if code != 65392 => match code {
            65382 | 65436.. => "わ",
            65383..=65387 | 65393..=65397 => "あ",
            65398..=65402 => "か",
            65403..=65407 => "さ",
            65391 | 65408..=65412 => "た",
            65413..=65417 => "な",
            65418..=65422 => "は",
            65423..=65427 => "ま",
            65388..=65390 | 65428..=65430 => "や",
            _ => "ら",
        },
        12353..=12438 | 12449..=12538 => {
            let code = if code >= 12449 { code - 96 } else { code };
            let row = match code {
                12436 => 0,
                12437 | 12438 => 1,
                ..=12362 => 0,
                ..=12372 => 1,
                ..=12382 => 2,
                ..=12393 => 3,
                ..=12398 => 4,
                ..=12413 => 5,
                ..=12418 => 6,
                ..=12424 => 7,
                ..=12429 => 8,
                _ => 9,
            };
            KANA[row]
        }
        13312..=19903 | 19968..=40959 | 63744..=64255 | 131072..=205743 => "漢",
        // Syllables, then leading jamo, then the compatibility consonants ㄱ-ㅎ.
        44032..=55203 => INITIALS[((code - 44032) / 588) as usize],
        4352..=4370 => INITIALS[(code - 4352) as usize],
        12593..=12622 => match first {
            'ㄱ' | 'ㄲ' | 'ㄳ' => "ㄱ",
            'ㄴ' | 'ㄵ' | 'ㄶ' => "ㄴ",
            'ㄷ' | 'ㄸ' => "ㄷ",
            'ㄹ'..='ㅀ' => "ㄹ",
            'ㅁ' => "ㅁ",
            'ㅂ' | 'ㅃ' | 'ㅄ' => "ㅂ",
            'ㅅ' | 'ㅆ' => "ㅅ",
            'ㅇ' => "ㅇ",
            'ㅈ' | 'ㅉ' => "ㅈ",
            'ㅊ' => "ㅊ",
            'ㅋ' => "ㅋ",
            'ㅌ' => "ㅌ",
            'ㅍ' => "ㅍ",
            _ => "ㅎ",
        },
        ..128 => "#",
        _ => "…",
    }
}

/// Sections of an order from the texts of its rows: each bucket where it first appears.
/// Where each section of these rows' buckets starts; none when a row has no bucket.
pub(crate) fn sections(
    buckets: impl Iterator<Item = Option<&'static str>>,
) -> Vec<crate::ScrollSection> {
    let mut seen = HashSet::new();
    let mut sections = Vec::new();
    for (index, title) in buckets.enumerate() {
        let Some(title) = title else {
            return Vec::new();
        };
        if seen.insert(title) {
            sections.push(crate::ScrollSection {
                title: title.to_owned(),
                index: index as u64,
            });
        }
    }
    sections
}

/// One row of a named list with the facts its sorts read.
struct ListRow<'a> {
    key: i64,
    sort: Cow<'a, str>,
    totals: Totals,
    rating: Option<u8>,
    favorite: bool,
    favorited: Option<u32>,
    /// Albums: year, release, added and the first artist's and genre's sort texts.
    year: Option<i16>,
    release: Option<u32>,
    added: Option<u32>,
    artist: Option<Cow<'a, str>>,
    genre: Option<Cow<'a, str>>,
    class: usize,
}

impl ListRow<'_> {
    fn new(key: i64, sort: Cow<'_, str>) -> ListRow<'_> {
        ListRow {
            key,
            sort,
            totals: Totals::default(),
            rating: None,
            favorite: false,
            favorited: None,
            year: None,
            release: None,
            added: None,
            artist: None,
            genre: None,
            class: 0,
        }
    }
}

fn compare_albums(
    sort: LibraryField,
    descending: bool,
    a: &ListRow<'_>,
    b: &ListRow<'_>,
) -> Ordering {
    use LibraryField as S;
    let sort = sort.sort();
    let text = a.sort.cmp(&b.sort);
    let key = a.key.cmp(&b.key);
    let order = match sort {
        S::Title => return directed(text, descending).then(key),
        S::Artist | S::AlbumArtist => {
            return nulls_last(a.artist.as_deref(), b.artist.as_deref(), descending)
                .then_with(|| nulls_last(a.year, b.year, false))
                .then(text)
                .then(key);
        }
        S::Year => nulls_last(a.year, b.year, descending),
        S::ReleaseDate => nulls_last(a.release, b.release, descending),
        S::DateAdded => nulls_last(a.added, b.added, descending),
        S::Genre => nulls_last(a.genre.as_deref(), b.genre.as_deref(), descending),
        S::LastPlayed => nulls_last(a.totals.last_played, b.totals.last_played, descending),
        S::PlayCount => directed(a.totals.plays.cmp(&b.totals.plays), descending),
        S::UserRating => nulls_last(a.rating, b.rating, descending),
        S::Favorite => directed(a.favorite.cmp(&b.favorite), descending),
        S::DateFavorited => by_favorited(
            (a.favorite, a.favorited),
            (b.favorite, b.favorited),
            descending,
        ),
        S::SongCount => directed(a.totals.tracks.cmp(&b.totals.tracks), descending),
        S::Duration => directed(a.totals.duration.cmp(&b.totals.duration), descending),
        _ => Ordering::Equal,
    };
    order.then(text).then(key)
}

fn compare_named(
    sort: LibraryField,
    descending: bool,
    a: &ListRow<'_>,
    b: &ListRow<'_>,
) -> Ordering {
    use LibraryField as S;
    let sort = sort.sort();
    let text = a.sort.cmp(&b.sort);
    let key = a.key.cmp(&b.key);
    let order = match sort {
        S::Title | S::Artist => return directed(text, descending).then(key),
        S::AlbumCount => directed(a.totals.albums.cmp(&b.totals.albums), descending),
        S::SongCount => directed(a.totals.tracks.cmp(&b.totals.tracks), descending),
        S::Duration => directed(a.totals.duration.cmp(&b.totals.duration), descending),
        S::PlayCount => directed(a.totals.plays.cmp(&b.totals.plays), descending),
        S::LastPlayed => nulls_last(a.totals.last_played, b.totals.last_played, descending),
        S::UserRating => nulls_last(a.rating, b.rating, descending),
        S::Favorite => directed(a.favorite.cmp(&b.favorite), descending),
        S::DateFavorited => by_favorited(
            (a.favorite, a.favorited),
            (b.favorite, b.favorited),
            descending,
        ),
        _ => Ordering::Equal,
    };
    order.then(text).then(key)
}

/// Rows of the playlist lists, which sort by creation, name or totals.
struct PlaylistItem<'a> {
    item: Item,
    name: &'a str,
    sort: String,
    position: i64,
    totals: Totals,
    /// The folders it is in; none for a folder.
    folders: &'a [i64],
}

/// A playlist list row's kind and key, which breaks ties.
fn item_rank(item: &Item) -> (u8, i64) {
    match item {
        Item::Playlist(key) => (0, key.raw()),
        Item::Smart(key) => (1, key.raw()),
        Item::PlaylistFolder(key) => (2, key.raw()),
        _ => (3, 0),
    }
}

fn compare_items(
    sort: LibraryField,
    descending: bool,
    a: &PlaylistItem<'_>,
    b: &PlaylistItem<'_>,
) -> Ordering {
    let order = match sort {
        LibraryField::RowIndex => a.position.cmp(&b.position),
        LibraryField::SongCount => a.totals.tracks.cmp(&b.totals.tracks),
        LibraryField::Duration => a.totals.duration.cmp(&b.totals.duration),
        _ => a.sort.cmp(&b.sort),
    };
    directed(order, descending)
        .then_with(|| a.sort.cmp(&b.sort))
        .then(item_rank(&a.item).cmp(&item_rank(&b.item)))
}

impl Context<'_> {
    /// Totals of a playlist's entries, hidden tracks included, in every music folder.
    pub(crate) fn playlist_totals(&self, record: &PlaylistRec) -> Totals {
        let mut totals = Totals::default();
        for entry in &record.entries {
            if let Some(track) = self.snapshot.tracks.live(entry.track) {
                totals.add_member(track);
            }
        }
        totals
    }

    /// Whether a playlist holds a track that plays on this device.
    pub(crate) fn holds_here(&self, record: &PlaylistRec) -> bool {
        record.entries.iter().any(|entry| {
            (self.snapshot.tracks.live(entry.track))
                .is_some_and(|track| track.indexed() && self.plays_here(track))
        })
    }

    /// A smart playlist's totals: of the members its open page holds, or evaluated now.
    /// Without a limit the members' order does not change them, so they are not sorted.
    /// In a music folder it counts only the members in it.
    pub(crate) fn smart_totals(
        &self,
        definition: &SmartPlaylistDefinition,
        inputs: &Inputs,
        opened: Option<&[i64]>,
        folder: Option<u32>,
    ) -> Totals {
        let mut totals = Totals::default();
        let records = &self.snapshot.tracks.records;
        match opened {
            Some(tracks) => self
                .listed_tracks(tracks, folder)
                .into_iter()
                .for_each(|slot| totals.add_member(&records[slot as usize])),
            None if definition.limit.is_some() => self
                .evaluate(definition, inputs, folder)
                .into_iter()
                .for_each(|slot| totals.add_member(&records[slot as usize])),
            None => self
                .matching(definition, inputs, folder)
                .for_each(|(_, record)| totals.add_member(record)),
        }
        totals
    }

    /// Slots of the tracks still held in `folder`, in the given order: a track deleted or
    /// hidden by a sync leaves an open page's members as it reads again.
    fn listed_tracks(&self, keys: &[i64], folder: Option<u32>) -> Vec<u32> {
        let tracks = &self.snapshot.tracks;
        keys.iter()
            .filter_map(|key| tracks.slot(*key))
            .filter(|slot| {
                (tracks.live(*slot))
                    .is_some_and(|record| record.indexed() && self.in_source_folder(record, folder))
            })
            .collect()
    }

    /// The smart playlists `keep` keeps, counted in music folder `folder`.
    fn smart_items(
        &self,
        inputs: &Inputs,
        folder: Option<u32>,
        keep: impl Fn(&[i64]) -> bool,
    ) -> Vec<PlaylistItem<'_>> {
        self.snapshot
            .smart_playlists
            .values()
            .filter(|playlist| keep(&playlist.folders))
            .map(|playlist| PlaylistItem {
                item: Item::Smart(SmartPlaylistKey::from_raw(playlist.key)),
                name: &playlist.name,
                sort: playlist.name.to_lowercase(),
                position: playlist.position,
                totals: self.smart_totals(&playlist.definition, inputs, None, folder),
                folders: &playlist.folders,
            })
            .collect()
    }

    /// The playlists of the read's source and Rufin's that `keep` keeps; with only what plays
    /// here, those with a track that does.
    fn regular_items(
        &self,
        read: &ListRead,
        keep: impl Fn(&[i64]) -> bool,
    ) -> Vec<PlaylistItem<'_>> {
        let snapshot = self.snapshot;
        let source = read.source.and_then(|source| self.source_slot(source));
        snapshot
            .playlists
            .iter()
            .filter(|(_, record)| {
                snapshot.listed_playlist(record)
                    && keep(&record.folders)
                    && (record.source == NO_SOURCE
                        || source.is_some_and(|source| record.source == source))
                    && (!read.filters.here || self.holds_here(record))
            })
            .map(|(_, record)| {
                let name = snapshot.text(record.name);
                PlaylistItem {
                    item: Item::Playlist(PlaylistKey::from_raw(record.key)),
                    name,
                    sort: name.to_lowercase(),
                    position: i64::from(record.created),
                    totals: self.playlist_totals(record),
                    folders: &record.folders,
                }
            })
            .collect()
    }

    /// Playlists, smart playlists and folders with the totals their rows show. A page lists
    /// its own kind outside folders; a folder holds both kinds, and its totals are its
    /// members'.
    fn playlist_order(&self, read: &ListRead, inputs: &Inputs) -> Vec<(Item, Totals)> {
        let Some(folder) = self.list_folder(read) else {
            return Vec::new();
        };
        let smart = matches!(read.kind, ListKind::SmartPlaylists { .. });
        let filter = filter_text(&read.filter);
        let grouped = !self.snapshot.playlist_folders.is_empty();
        let page = |keep: &dyn Fn(&[i64]) -> bool| {
            if smart {
                self.smart_items(inputs, folder, keep)
            } else {
                self.regular_items(read, keep)
            }
        };
        let mut items = match read.playlist_scope {
            PlaylistScope::All => page(&|_| true),
            PlaylistScope::Root if !grouped => page(&|_| true),
            PlaylistScope::Folder { key } => {
                let held = |folders: &[i64]| folders.contains(&key.raw());
                let mut items = self.regular_items(read, held);
                items.extend(self.smart_items(inputs, folder, held));
                items
            }
            PlaylistScope::Root | PlaylistScope::Folders => {
                // Members of the other kind count only toward their folders.
                let mut members = self.regular_items(read, |folders| !smart || !folders.is_empty());
                members.extend(
                    self.smart_items(inputs, folder, |folders| smart || !folders.is_empty()),
                );
                let mut items = Vec::new();
                for playlist_folder in self.snapshot.playlist_folders.values() {
                    let mut totals = Totals::default();
                    let mut held = false;
                    for member in members
                        .iter()
                        .filter(|member| member.folders.contains(&playlist_folder.key))
                    {
                        held = true;
                        totals.tracks += member.totals.tracks;
                        totals.duration += member.totals.duration;
                        totals.downloaded += member.totals.downloaded;
                    }
                    // With only what plays here, a folder shows while it holds such a playlist.
                    if read.filters.here && !held {
                        continue;
                    }
                    items.push(PlaylistItem {
                        item: Item::PlaylistFolder(PlaylistFolderKey::from_raw(
                            playlist_folder.key,
                        )),
                        name: &playlist_folder.name,
                        sort: playlist_folder.name.to_lowercase(),
                        position: playlist_folder.key,
                        totals,
                        folders: &[],
                    });
                }
                if read.playlist_scope == PlaylistScope::Root {
                    items.extend(members.into_iter().filter(|member| {
                        member.folders.is_empty() && matches!(member.item, Item::Smart(_)) == smart
                    }));
                }
                items
            }
        };
        items.retain(|item| item.name.to_lowercase().contains(&filter));
        if smart && matches!(read.playlist_scope, PlaylistScope::All) {
            // Smart playlists keep their own order between equal values.
            items.sort_by(|a, b| {
                let order = match read.sort {
                    LibraryField::RowIndex => a.position.cmp(&b.position),
                    LibraryField::SongCount => a.totals.tracks.cmp(&b.totals.tracks),
                    LibraryField::Duration => a.totals.duration.cmp(&b.totals.duration),
                    _ => a.sort.cmp(&b.sort),
                };
                directed(order, read.descending)
                    .then(a.position.cmp(&b.position))
                    .then(item_rank(&a.item).cmp(&item_rank(&b.item)))
            });
        } else {
            items.sort_by(|a, b| compare_items(read.sort, read.descending, a, b));
        }
        items
            .into_iter()
            .map(|item| (item.item, item.totals))
            .collect()
    }

    /// The albums an artist has visible tracks on, as an album artist or a track artist.
    fn artist_albums(&self, artist: u32, folder: Option<u32>) -> HashSet<u32> {
        let mut albums = HashSet::new();
        for (_, record) in self.snapshot.tracks.iter() {
            if !record.indexed() || !self.in_folder(record, folder) {
                continue;
            }
            let Some(album) = self.album_of(record) else {
                continue;
            };
            if self.album_artists(record).contains(&artist)
                || self.snapshot.track_runs(record)[0].contains(&artist)
            {
                albums.insert(album);
            }
        }
        albums
    }

    /// An album's group on an artist's page: its release class, or Appears On when the artist
    /// is not one of its album artists.
    fn release_group(&self, artist: u32, record: &AlbumRec) -> usize {
        if self.snapshot.album_runs(record)[0].contains(&artist) {
            usize::from(AlbumReleaseClass::of(record.flags).code())
        } else {
            AlbumReleaseClass::COUNT
        }
    }

    fn album_row(&self, totals: Totals, slot: u32, record: &AlbumRec) -> ListRow<'_> {
        let mut row = ListRow::new(i64::from(record.key), self.snapshot.album_sort(record));
        row.totals = totals;
        row.rating = rating(record.rating, record.native_rating);
        row.favorite = favorite(record.flags);
        row.favorited = favorited(record.flags, [record.favorited, record.native_favorited]);
        row.year = year_of(record.year);
        row.release = release_of(record.release);
        row.added = known(record.added);
        row.artist = self.album_artist_sort(slot);
        row.genre = self.snapshot.album_runs(record)[1]
            .iter()
            .find_map(|slot| self.tag_sort(*slot));
        row
    }

    /// Whether a listed row passes a list read's filters. `filter` is as `filter_text` gives it;
    /// `here` counts the downloads in the list's music folder when the read keeps only what
    /// plays on this device.
    fn list_keep(
        &self,
        read: &ListRead,
        kept: &Kept<'_>,
        filter: &str,
        here: Option<&Downloaded>,
        key: i64,
    ) -> bool {
        let snapshot = self.snapshot;
        let held = |counts: &[u32], slot: u32| counts[slot as usize] > 0;
        match &read.kind {
            ListKind::Albums => snapshot.albums.slot(key).is_some_and(|slot| {
                let record = &snapshot.albums.records[slot as usize];
                self.album_holds(record, filter, false)
                    && self.album_keep(kept, record)
                    && here.is_none_or(|here| held(&here.albums, slot))
            }),
            ListKind::ArtistAlbums {
                artist,
                release_class,
                filters,
                ..
            } => snapshot.albums.slot(key).is_some_and(|slot| {
                let record = &snapshot.albums.records[slot as usize];
                let class = AlbumReleaseClass::of(record.flags);
                let text = filters.as_ref().map_or(filter.to_owned(), |filters| {
                    let group = snapshot
                        .artists
                        .slot(artist.raw())
                        .map_or(usize::from(class.code()), |artist| {
                            self.release_group(artist, record)
                        });
                    filter_text(&filters[group])
                });
                let named = [snapshot.text(record.title), snapshot.text(record.artist)];
                let matched = holds(&named, None, &text, false)
                    || year_of(record.year).is_some_and(|year| year.to_string() == text);
                matched
                    && release_class.is_none_or(|wanted| wanted == class)
                    && self.album_keep(kept, record)
                    && here.is_none_or(|here| held(&here.albums, slot))
            }),
            ListKind::Artists { album_artist } => snapshot.artists.slot(key).is_some_and(|slot| {
                let record = &snapshot.artists.records[slot as usize];
                holds(&[snapshot.text(record.name)], None, filter, false)
                    && (!kept.filters.favorites || favorite(record.flags))
                    && kept.rated(record.rating, record.native_rating)
                    && here.is_none_or(|here| held(&here.artists[usize::from(*album_artist)], slot))
            }),
            ListKind::Genres | ListKind::Moods => snapshot.tags.slot(key).is_some_and(|slot| {
                holds(
                    &[snapshot.text(snapshot.tags.records[slot as usize].name)],
                    None,
                    filter,
                    false,
                ) && here.is_none_or(|here| held(&here.tags, slot))
            }),
            ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. } => true,
        }
    }

    /// The keys an unfiltered list read shows, in order; a filtered one keeps rows of this
    /// order. The list keeps rows by `listed`, totals in its music folder, and orders them by
    /// `shown`, the totals its rows show. Playlist lists are ordered by `playlist_order`.
    pub(crate) fn list_order(
        &self,
        read: &ListRead,
        listed: Totaled<'_>,
        shown: Totaled<'_>,
    ) -> Vec<i64> {
        let snapshot = self.snapshot;
        let Some(folder) = self.list_folder(read) else {
            return Vec::new();
        };
        let Some(source) = read.source.and_then(|source| self.source_slot(source)) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        match &read.kind {
            ListKind::Albums => {
                for (slot, record) in snapshot.albums.iter() {
                    if record.source == source && listed.album(slot).tracks > 0 {
                        rows.push(self.album_row(shown.album(slot), slot, record));
                    }
                }
                if read.filters.home == Some(crate::HomeBlockKind::RecentlyReleased) {
                    rows.retain(|row| {
                        row.release.is_some() || row.year.is_some_and(|year| year != 0)
                    });
                    rows.sort_by(|a, b| {
                        b.release
                            .cmp(&a.release)
                            .then(b.year.cmp(&a.year))
                            .then_with(|| a.sort.cmp(&b.sort))
                            .then(a.key.cmp(&b.key))
                    });
                } else {
                    rows.sort_by(|a, b| compare_albums(read.sort, read.descending, a, b));
                }
            }
            ListKind::ArtistAlbums { artist, .. } => {
                let Some(artist) = snapshot.artists.slot(artist.raw()) else {
                    return Vec::new();
                };
                for slot in self.artist_albums(artist, folder) {
                    let record = &snapshot.albums.records[slot as usize];
                    if record.source == source {
                        let mut row = self.album_row(shown.album(slot), slot, record);
                        row.class = self.release_group(artist, record);
                        rows.push(row);
                    }
                }
                rows.sort_by(|a, b| {
                    a.class
                        .cmp(&b.class)
                        .then_with(|| compare_albums(read.sort, read.descending, a, b))
                });
            }
            ListKind::Artists { album_artist } => {
                let role = usize::from(*album_artist);
                for (slot, record) in snapshot.artists.iter() {
                    let totals = shown.artist(role, slot);
                    if record.source == source && totals.tracks > 0 {
                        let mut row =
                            ListRow::new(i64::from(record.key), snapshot.artist_sort(record));
                        row.totals = totals;
                        row.rating = rating(record.rating, record.native_rating);
                        row.favorite = favorite(record.flags);
                        row.favorited =
                            favorited(record.flags, [record.favorited, record.native_favorited]);
                        rows.push(row);
                    }
                }
                rows.sort_by(|a, b| compare_named(read.sort, read.descending, a, b));
            }
            ListKind::Genres | ListKind::Moods => {
                let kind = if read.kind == ListKind::Genres {
                    TagKind::Genre
                } else {
                    TagKind::Mood
                };
                for (slot, record) in snapshot.tags.iter() {
                    let totals = shown.tag(slot);
                    let listed = totals.tracks > 0 || folder.is_none() && record.indexed();
                    if record.source == source && record.kind() == kind && listed {
                        let mut row = ListRow::new(
                            i64::from(record.key),
                            snapshot.name_sort(record.name, record.sort),
                        );
                        row.totals = totals;
                        rows.push(row);
                    }
                }
                rows.sort_by(|a, b| compare_named(read.sort, read.descending, a, b));
            }
            ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. } => unreachable!(),
        }
        rows.into_iter().map(|row| row.key).collect()
    }

    /// Letter sections of a list order.
    fn list_sections(
        &self,
        read: &ListRead,
        order: impl Iterator<Item = i64>,
    ) -> Vec<crate::ScrollSection> {
        let snapshot = self.snapshot;
        let sort = read.sort.sort();
        let texts = order.map(|key| -> Option<&'static str> {
            let key = &key;
            Some(bucket(&match &read.kind {
                ListKind::Albums | ListKind::ArtistAlbums { .. } => {
                    let slot = snapshot.albums.slot(*key)?;
                    match sort {
                        LibraryField::Title => {
                            snapshot.album_sort(&snapshot.albums.records[slot as usize])
                        }
                        LibraryField::Artist | LibraryField::AlbumArtist => {
                            self.album_artist_sort(slot).unwrap_or_default()
                        }
                        _ => return None,
                    }
                }
                ListKind::Artists { .. } => {
                    if !matches!(sort, LibraryField::Title | LibraryField::Artist) {
                        return None;
                    }
                    snapshot.artist_sort(snapshot.artists.get(*key)?)
                }
                ListKind::Genres | ListKind::Moods => {
                    if !matches!(sort, LibraryField::Title | LibraryField::Artist) {
                        return None;
                    }
                    let tag = snapshot.tags.get(*key)?;
                    snapshot.name_sort(tag.name, tag.sort)
                }
                ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. } => unreachable!(),
            }))
        });
        sections(texts)
    }

    /// Letter sections of a playlist list order: by name, or none for an ungrouped list in
    /// another sort.
    fn playlist_sections(
        &self,
        read: &ListRead,
        order: &[(Item, Totals)],
    ) -> Vec<crate::ScrollSection> {
        let snapshot = self.snapshot;
        let grouped = !matches!(read.playlist_scope, PlaylistScope::All);
        sections(order.iter().map(|(item, _)| -> Option<&'static str> {
            if !grouped && read.sort.sort() != LibraryField::Title {
                return None;
            }
            let name = match item {
                Item::PlaylistFolder(key) => {
                    snapshot.playlist_folders.get(&key.raw())?.name.as_str()
                }
                Item::Smart(key) => snapshot.smart_playlists.get(&key.raw())?.name.as_str(),
                Item::Playlist(key) => snapshot.text(snapshot.playlists.get(key.raw())?.name),
                _ => return None,
            };
            Some(bucket(&name.to_lowercase()))
        }))
    }
}

/// A smart playlist rule's view of one track.
enum Fact<'a> {
    Text(Option<Cow<'a, str>>),
    Number(Option<i64>),
    Date(Option<String>),
}

pub(crate) fn date_text(seconds: u32) -> Option<String> {
    time::OffsetDateTime::from_unix_timestamp(i64::from(seconds))
        .ok()?
        .format(time::macros::format_description!("[year]-[month]-[day]"))
        .ok()
}

impl Context<'_> {
    /// Plays a smart playlist field reads: all-time rules read the displayed counts, period
    /// rules the listens in the window.
    fn smart_played(
        &self,
        slot: u32,
        record: &TrackRec,
        field: crate::SmartPlaylistRuleField,
        period: Option<&HashMap<i64, Played>>,
    ) -> Played {
        use crate::SmartPlaylistRuleField as F;
        match period {
            Some(listens) => listens
                .get(&i64::from(record.key))
                .copied()
                .unwrap_or_default(),
            _ if field == F::SkipCount => self.listened(slot),
            _ => self.played(slot, record),
        }
    }

    fn smart_fact(
        &self,
        slot: u32,
        record: &TrackRec,
        field: crate::SmartPlaylistRuleField,
        period: Option<&HashMap<i64, Played>>,
    ) -> Fact<'_> {
        use crate::SmartPlaylistRuleField as F;
        let snapshot = self.snapshot;
        let text = |id: StrId| Fact::Text(Some(Cow::Borrowed(snapshot.text(id))));
        match field {
            F::Title => text(record.title),
            F::Album => text(record.album_title),
            F::Comment => Fact::Text(
                (record.comment != StrId::NONE)
                    .then(|| Cow::Borrowed(snapshot.text(record.comment))),
            ),
            F::Bpm => Fact::Number(snapshot.bpm(slot, record).map(i64::from)),
            F::Year => Fact::Number(year_of(record.year).map(i64::from)),
            F::DateAdded => Fact::Date(known(record.added).and_then(date_text)),
            F::Favorite => Fact::Number(Some(i64::from(favorite(record.flags)))),
            F::Rating => Fact::Number(
                rating(record.rating, record.native_rating).map(|rating| i64::from(rating / 10)),
            ),
            F::Played | F::PlayCount => Fact::Number(Some(i64::from(
                self.smart_played(slot, record, field, period).plays,
            ))),
            F::SkipCount => Fact::Number(Some(i64::from(
                self.smart_played(slot, record, field, period).skips,
            ))),
            F::LastPlayed => Fact::Date(
                self.smart_played(slot, record, field, period)
                    .last
                    .and_then(date_text),
            ),
            F::Compilation => Fact::Number(Some(i64::from(self.album_of(record).is_some_and(
                |album| self.snapshot.albums.records[album as usize].flags & COMPILATION != 0,
            )))),
            F::Artist | F::Genre | F::Mood | F::Playlist => {
                unreachable!("these rules read the track's links")
            }
        }
    }

    fn smart_rule(
        &self,
        slot: u32,
        record: &TrackRec,
        rule: &crate::SmartPlaylistRule,
        period: Option<&HashMap<i64, Played>>,
        now: i64,
        playlists: &HashMap<&str, HashSet<u32>>,
    ) -> bool {
        use crate::SmartPlaylistRuleField as F;
        use crate::SmartPlaylistRuleOperator as O;
        use crate::SmartPlaylistRuleValue as V;
        if !rule.field.operators().contains(&rule.operator) {
            return false;
        }
        if let (F::Playlist, Some(V::Playlist(object))) = (rule.field, &rule.value) {
            let held = playlists
                .get(object.as_str())
                .is_some_and(|tracks| tracks.contains(&slot));
            return held == (rule.operator == O::Is);
        }
        if let (O::InTheLast | O::NotInTheLast, Some(V::Number(days))) =
            (rule.operator, &rule.value)
        {
            let at = match rule.field {
                F::DateAdded => known(record.added),
                _ => self.smart_played(slot, record, rule.field, period).last,
            };
            let since = now - days * 86_400;
            let recent = at.is_some_and(|at| i64::from(at) >= since);
            return recent == (rule.operator == O::InTheLast);
        }
        // Artists and tags match each one the track links, as their pages list the track.
        if matches!(rule.field, F::Artist | F::Genre | F::Mood) {
            let snapshot = self.snapshot;
            let names = match rule.field {
                F::Artist => snapshot.track_runs(record)[0]
                    .iter()
                    .map(|slot| {
                        snapshot
                            .text(snapshot.artists.records[*slot as usize].name)
                            .to_lowercase()
                    })
                    .collect::<Vec<_>>(),
                _ => {
                    let kind = if rule.field == F::Genre {
                        TagKind::Genre
                    } else {
                        TagKind::Mood
                    };
                    self.track_tags(record)
                        .filter(|slot| self.tag_kind(*slot) == Some(kind))
                        .map(|slot| {
                            snapshot
                                .text(snapshot.tags.records[slot as usize].name)
                                .to_lowercase()
                        })
                        .collect::<Vec<_>>()
                }
            };
            return match (rule.operator, &rule.value) {
                (O::IsEmpty, _) => names.is_empty(),
                (O::IsNotEmpty, _) => !names.is_empty(),
                (operator, Some(V::Text(value))) => {
                    let value = value.trim().to_lowercase();
                    let matched = names.iter().any(|name| {
                        if matches!(operator, O::Contains | O::NotContains) {
                            name.contains(&value)
                        } else {
                            *name == value
                        }
                    });
                    if matches!(operator, O::NotContains | O::NotEquals) {
                        !names.is_empty() && !matched
                    } else {
                        matched
                    }
                }
                _ => false,
            };
        }
        let fact = self.smart_fact(slot, record, rule.field, period);
        if matches!(rule.field, F::Played | F::Compilation) {
            let (Some(V::Bool(value)), Fact::Number(Some(plays))) = (&rule.value, &fact) else {
                return false;
            };
            let played = *value != (rule.operator == O::IsNot);
            return (*plays > 0) == played;
        }
        if matches!(rule.operator, O::IsEmpty | O::IsNotEmpty) {
            let empty = match &fact {
                Fact::Text(text) => text.as_deref().is_none_or(|text| text.trim().is_empty()),
                Fact::Date(date) => date.as_deref().is_none_or(str::is_empty),
                Fact::Number(number) => number.is_none(),
            };
            return empty == (rule.operator == O::IsEmpty);
        }
        let compare = |order: Ordering| match rule.operator {
            O::Equals | O::Is => order == Ordering::Equal,
            O::NotEquals | O::IsNot => order != Ordering::Equal,
            O::Above | O::After => order == Ordering::Greater,
            O::Below | O::Before => order == Ordering::Less,
            _ => false,
        };
        match (&fact, &rule.value) {
            (Fact::Text(text), Some(V::Text(value))) => {
                let Some(text) = text else { return false };
                let (text, value) = (text.to_lowercase(), value.trim().to_lowercase());
                match rule.operator {
                    O::Contains => text.contains(&value),
                    O::NotContains => !text.contains(&value),
                    _ => compare(text.cmp(&value)),
                }
            }
            (Fact::Date(date), Some(V::Date(value))) => date
                .as_deref()
                .is_some_and(|date| compare(date.cmp(value.trim()))),
            (Fact::Date(date), Some(V::DateRange { start, end }))
                if rule.operator == O::Between =>
            {
                let (start, end) = (start.trim().min(end.trim()), start.trim().max(end.trim()));
                date.as_deref()
                    .is_some_and(|date| (start..=end).contains(&date))
            }
            (Fact::Number(number), Some(V::Number(value))) => {
                number.is_some_and(|number| compare(number.cmp(value)))
            }
            (Fact::Number(number), Some(V::Bool(value))) => {
                number.is_some_and(|number| compare(number.cmp(&i64::from(*value))))
            }
            (Fact::Number(number), Some(V::NumberRange { min, max }))
                if rule.operator == O::Between =>
            {
                number.is_some_and(|number| (*min.min(max)..=*min.max(max)).contains(&number))
            }
            _ => false,
        }
    }

    /// The value a smart playlist sorts its members by.
    fn smart_sort(
        &self,
        slot: u32,
        record: &TrackRec,
        definition: &SmartPlaylistDefinition,
        period: Option<&HashMap<i64, Played>>,
        now: i64,
    ) -> Option<SortValue> {
        use crate::SmartPlaylistRuleField as F;
        use crate::SmartPlaylistSort as S;
        let snapshot = self.snapshot;
        // No album or artist goes last, as in track lists.
        let text = |id: StrId| {
            let text = snapshot.text(id);
            (!text.is_empty()).then(|| SortValue::Text(text.to_owned()))
        };
        match definition.sort_field {
            S::Title => Some(SortValue::Text(snapshot.track_sort(record).into_owned())),
            S::Duration => Some(SortValue::Number(i64::from(record.duration_ms))),
            S::Artist => text(record.artist),
            S::Album => text(record.album_title),
            S::Year => year_of(record.year).map(|year| SortValue::Number(i64::from(year))),
            S::DateAdded => known(record.added).map(|added| SortValue::Number(i64::from(added))),
            S::Bpm => (snapshot.bpm(slot, record)).map(|bpm| SortValue::Number(i64::from(bpm))),
            S::Rating => rating(record.rating, record.native_rating)
                .map(|rating| SortValue::Number(i64::from(rating))),
            S::LastPlayed => self
                .smart_played(slot, record, F::LastPlayed, period)
                .last
                .map(|last| SortValue::Number(i64::from(last))),
            S::PlayCount => Some(SortValue::Number(i64::from(
                self.smart_played(slot, record, F::PlayCount, period).plays,
            ))),
            S::SkipCount => Some(SortValue::Number(i64::from(
                self.smart_played(slot, record, F::SkipCount, period).skips,
            ))),
            // A shuffle that holds for one evaluation time.
            S::Random => Some(SortValue::Number(shuffled(record.key, now))),
        }
    }

    /// The tracks a smart playlist's rules match in music folder `folder`, in slot order and
    /// before its limit.
    pub(crate) fn matching<'s>(
        &'s self,
        definition: &'s SmartPlaylistDefinition,
        inputs: &'s Inputs,
        folder: Option<u32>,
    ) -> impl Iterator<Item = (u32, &'s TrackRec)> + 's {
        let snapshot = self.snapshot;
        // A source the Catalog no longer holds matches nothing.
        let source = match &definition.source_id {
            Some(id) => snapshot
                .sources
                .values()
                .find(|source| source.object == id.as_str())
                .and_then(|source| snapshot.source_slot(source.key))
                .map(Some),
            None => Some(None),
        };
        let period = definition
            .activity_period
            .seconds()
            .and_then(|seconds| inputs.periods.get(&Some(seconds)));
        // The tracks of each playlist the rules name, by object id.
        let mut playlists = HashMap::<&str, HashSet<u32>>::new();
        for rule in definition.rules() {
            if let Some(crate::SmartPlaylistRuleValue::Playlist(object)) = &rule.value
                && rule.field == crate::SmartPlaylistRuleField::Playlist
                && !playlists.contains_key(object.as_str())
            {
                let tracks = snapshot
                    .playlists
                    .iter()
                    .find(|(_, playlist)| snapshot.text(playlist.object) == object)
                    .map(|(_, playlist)| playlist.entries.iter().map(|entry| entry.track).collect())
                    .unwrap_or_default();
                playlists.insert(object.as_str(), tracks);
            }
        }
        snapshot
            .tracks
            .iter()
            .filter(move |(_, record)| {
                source.is_some_and(|source| {
                    record.indexed()
                        && source.is_none_or(|source| record.source == source)
                        && self.in_source_folder(record, folder)
                })
            })
            .filter(move |(slot, record)| {
                definition.holds(|rule| {
                    self.smart_rule(*slot, record, rule, period, inputs.now, &playlists)
                })
            })
    }

    /// A smart playlist's members in music folder `folder` in its own order, cut to its limit
    /// there.
    pub(crate) fn evaluate(
        &self,
        definition: &SmartPlaylistDefinition,
        inputs: &Inputs,
        folder: Option<u32>,
    ) -> Vec<u32> {
        let snapshot = self.snapshot;
        let period = definition
            .activity_period
            .seconds()
            .and_then(|seconds| inputs.periods.get(&Some(seconds)));
        let mut members = self
            .matching(definition, inputs, folder)
            .map(|(slot, record)| {
                (
                    self.smart_sort(slot, record, definition, period, inputs.now),
                    snapshot.track_sort(record),
                    record.key,
                    slot,
                )
            })
            .collect::<Vec<_>>();
        let descending =
            definition.descending && definition.sort_field != crate::SmartPlaylistSort::Random;
        members.sort_by(|a, b| {
            nulls_last(a.0.as_ref(), b.0.as_ref(), descending)
                .then_with(|| a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        if let Some(limit) = definition.limit {
            members.truncate(limit);
        }
        members.into_iter().map(|member| member.3).collect()
    }
}

/// A track's place in the shuffle of time `now`: splitmix64 of both.
pub(crate) fn shuffled(key: u32, now: i64) -> i64 {
    let mut mixed = (u64::from(key) << 32 ^ now as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (mixed ^ (mixed >> 31)) as i64
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SortValue {
    Number(i64),
    Text(String),
}

/// A smart playlist's members by track key in music folder `folder`, evaluated now.
fn evaluated(
    snapshot: &Snapshot,
    definition: &SmartPlaylistDefinition,
    inputs: &Inputs,
    folder: Option<crate::FolderKey>,
) -> Arc<Vec<i64>> {
    let context = Context::new(snapshot);
    let folder = context.folder_slot(folder, None).flatten();
    Arc::new(
        context
            .evaluate(definition, inputs, folder)
            .into_iter()
            .filter_map(|slot| snapshot.tracks.key_of(slot))
            .collect(),
    )
}

/// The listen windows a smart playlist reads: None when its rules need none.
pub(crate) fn smart_period(definition: &SmartPlaylistDefinition) -> Option<i64> {
    let seconds = definition.activity_period.seconds()?;
    definition.reads_plays().then_some(seconds)
}

/// Orders, totals and other values built from the Catalog, kept while the stamps they depend on
/// hold and the order budget allows.
#[derive(Default)]
pub(crate) struct Views {
    /// By the facts and music folder each counts.
    derived: Vec<((u64, Option<u32>), Arc<Derived>)>,
    /// By the facts, plays and music folder each counts.
    activity: Vec<(([u64; 2], Option<u32>), Arc<Activity>)>,
    /// By the facts, downloads and music folder each counts.
    downloaded: Vec<(([u64; 2], Option<u32>), Arc<Downloaded>)>,
    /// Most recently used last.
    orders: Vec<Order>,
    /// Members of the smart playlists open pages hold.
    opened: Vec<OpenedSmart>,
    /// The tracks open Quick mix pages list, by entry.
    quick_mix_pages: Vec<(u32, std::sync::Weak<[crate::TrackKey]>)>,
}

impl Views {
    /// Lets go of the kept orders; the next read of each orders again.
    pub(crate) fn forget_orders(&mut self) {
        self.orders.clear();
    }

    /// The kept order of the read `is` names at `stamp`, now the most recently used.
    fn kept(&mut self, stamp: [u64; 5], is: impl Fn(&Read) -> bool) -> Option<Order> {
        let index = self
            .orders
            .iter()
            .position(|order| order.0.stamp == stamp && is(&order.0.read))?;
        let order = self.orders.remove(index);
        self.orders.push(order.clone());
        Some(order)
    }
}

/// A smart playlist's members as of the time a page opened it. The page keeps that time and
/// its order holds them, so plays and syncs while it stays open don't move its rows; they last
/// while an order holds them, and the next visit evaluates again.
struct OpenedSmart {
    key: i64,
    now: i64,
    folder: Option<crate::FolderKey>,
    definition: SmartPlaylistDefinition,
    tracks: std::sync::Weak<Vec<i64>>,
}

/// What an order depends on besides catalog records: favorites and ratings, plays, downloads,
/// and playlists.
pub(crate) type Depends = [bool; 4];

impl MemberRead {
    pub(crate) fn depends(&self) -> Depends {
        let sort = self.effective_sort();
        let own = match self.collection {
            Collection::Smart { .. } => [true; 4],
            _ => [
                self.filters.favorites
                    || self.filters.rating.is_some()
                    || matches!(
                        sort,
                        LibraryField::Favorite
                            | LibraryField::DateFavorited
                            | LibraryField::UserRating
                    ),
                sort.activity_sensitive() || matches!(self.collection, Collection::History { .. }),
                self.filters.downloaded || self.filters.here,
                matches!(self.collection, Collection::Playlist(_)),
            ],
        };
        let within = self.within.as_deref().map_or([false; 4], ListRead::depends);
        std::array::from_fn(|index| own[index] || within[index])
    }

    /// The read without its filters, whose order a filtered one is taken from.
    fn unfiltered(&self) -> Option<Self> {
        let base = Filters {
            home: self.filters.home,
            ..Default::default()
        };
        let filtered =
            !filter_text(&self.filter).is_empty() || *self.filters != base || self.within.is_some();
        (filtered && !matches!(self.collection, Collection::History { .. })).then(|| Self {
            filter: String::new(),
            filters: Arc::new(base),
            within: None,
            ..self.clone()
        })
    }
}

impl ListRead {
    pub(crate) fn depends(&self) -> Depends {
        let sort = self.sort.sort();
        match self.kind {
            // Smart playlists, and folders that hold them, read everything.
            ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. } => [true; 4],
            _ => [
                self.filters.favorites
                    || self.filters.rating.is_some()
                    || matches!(
                        sort,
                        LibraryField::Favorite
                            | LibraryField::DateFavorited
                            | LibraryField::UserRating
                    ),
                sort.activity_sensitive(),
                self.filters.here,
                false,
            ],
        }
    }

    /// The read without its filters, whose order a filtered one is taken from. Playlist lists
    /// are small and group by folder, so they are built whole.
    fn unfiltered(&self) -> Option<Self> {
        if matches!(
            self.kind,
            ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. }
        ) {
            return None;
        }
        let mut base = Self {
            filter: String::new(),
            filters: Arc::new(Filters {
                home: self.filters.home,
                ..Default::default()
            }),
            ..self.clone()
        };
        if let ListKind::ArtistAlbums {
            release_class,
            filters,
            ..
        } = &mut base.kind
        {
            *release_class = None;
            *filters = None;
        }
        (base != *self).then_some(base)
    }
}

impl Read {
    fn depends(&self) -> Depends {
        match self {
            Self::Members(read) => read.depends(),
            Self::List(read) | Self::AlbumTracks(read) => read.depends(),
            Self::Folders(read) => [false, false, read.here, false],
        }
    }

    /// Whether building it reads the Store: listens, live folder object ids or smart playlist
    /// windows.
    fn reads_store(&self) -> bool {
        match self {
            Self::Members(read) => matches!(
                read.collection,
                Collection::Objects { .. } | Collection::Smart { .. } | Collection::History { .. }
            ),
            Self::List(read) | Self::AlbumTracks(read) => read.kind.now().is_some(),
            Self::Folders(_) => false,
        }
    }
}

/// The stamps an order keeps: facts always, the others when it depends on them.
fn masked(stamps: [u64; 5], depends: Depends) -> [u64; 5] {
    let mut masked = [stamps[0], 0, 0, 0, 0];
    for (index, depends) in depends.into_iter().enumerate() {
        if depends {
            masked[index + 1] = stamps[index + 1];
        }
    }
    masked
}

impl Catalog {
    pub(crate) fn views(&self) -> parking_lot::MutexGuard<'_, Views> {
        self.views_lock().lock()
    }

    /// Totals without plays and borrowed pictures of the current facts, in music folder
    /// `folder`: what every read of collection totals takes.
    pub(crate) fn derived(&self, context: &Context<'_>, folder: Option<u32>) -> Arc<Derived> {
        let key = (context.snapshot.facts, folder);
        self.built(
            |views| &mut views.derived,
            key,
            |kept| kept.0 == key.0,
            || Derived::build(context, folder),
        )
    }

    /// Collection plays of the current facts and plays in music folder `folder`, for a read that
    /// shows or orders by them.
    pub(crate) fn activity(&self, context: &Context<'_>, folder: Option<u32>) -> Arc<Activity> {
        let key = ([context.snapshot.facts, context.snapshot.plays], folder);
        self.built(
            |views| &mut views.activity,
            key,
            |kept| kept.0 == key.0,
            || Activity::build(context, folder),
        )
    }

    /// The value kept at `key`, or one built now; keeps those `current` says still hold, at most
    /// four.
    fn built<K: Copy + PartialEq, T>(
        &self,
        kept: impl Fn(&mut Views) -> &mut Vec<(K, Arc<T>)>,
        key: K,
        current: impl Fn(&K) -> bool,
        build: impl FnOnce() -> T,
    ) -> Arc<T> {
        let find = || {
            kept(&mut self.views())
                .iter()
                .find(|built| built.0 == key)
                .map(|built| built.1.clone())
        };
        if let Some(found) = find() {
            return found;
        }
        let _building = self.deriving();
        if let Some(found) = find() {
            return found;
        }
        let value = Arc::new(build());
        let mut views = self.views();
        let kept = kept(&mut views);
        kept.retain(|built| current(&built.0));
        if kept.len() >= 4 {
            kept.remove(0);
        }
        kept.push((key, value.clone()));
        value
    }

    /// How many tracks of each collection are downloaded in music folder `folder`, kept while
    /// the facts and downloads hold.
    pub(crate) fn downloaded(&self, context: &Context<'_>, folder: Option<u32>) -> Arc<Downloaded> {
        let key = ([context.snapshot.facts, context.snapshot.downloads], folder);
        self.built(
            |views| &mut views.downloaded,
            key,
            |kept| kept.0 == key.0,
            || Downloaded::build(context, folder),
        )
    }

    /// Counts downloads a Write changed into the kept counts of the downloads stamp `before`,
    /// when its facts did not change, so a download does not count every download again.
    pub(crate) fn downloads_changed(
        &self,
        before: u64,
        changed: &[(crate::TrackKey, bool, String)],
    ) {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        for ((stamps, folder), kept) in &mut self.views().downloaded {
            if *stamps == [snapshot.facts, before] {
                let counts = Arc::make_mut(kept);
                for (key, downloaded, _) in changed {
                    if let Some(record) = snapshot.tracks.get(key.raw()) {
                        let step = if *downloaded { 1 } else { -1 };
                        counts.count(&context, record, *folder, step);
                    }
                }
                stamps[1] = snapshot.downloads;
            }
        }
    }

    /// The cached order of a read while what it depends on is unchanged.
    fn cached(&self, read: &Read, stamps: [u64; 5]) -> Option<Order> {
        self.views()
            .kept(masked(stamps, read.depends()), |kept| kept == read)
    }

    /// Keeps an order; drops those whose stamps moved on, then the oldest past the budget.
    fn cache(&self, order: &Order, stamps: [u64; 5]) {
        let mut views = self.views();
        views.orders.retain(|cached| {
            cached.0.read != order.0.read
                && cached.0.stamp == masked(stamps, cached.0.read.depends())
        });
        views.orders.push(order.clone());
        let mut total = views
            .orders
            .iter()
            .map(|order| order.0.bytes())
            .sum::<usize>();
        while total > ORDER_BUDGET && views.orders.len() > 1 {
            total -= views.orders.remove(0).0.bytes();
        }
    }

    /// Lets go of the kept orders while no page needs them, as when a client's screens are
    /// hidden.
    pub fn forget_orders(&self) {
        self.views().forget_orders();
    }

    /// The cached order while what it depends on is unchanged, else built. A connection is
    /// taken only for inputs the Store alone holds: History listens, periodic smart rules and
    /// live folder object ids.
    pub async fn order(
        &self,
        read: &Read,
        cancellation: &ReadCancellation,
    ) -> LibraryResult<Order> {
        tokio::select! {
            () = self.loaded() => {}
            () = cancellation.cancelled() => return Err(crate::LibraryError::ReadCancelled),
        }
        let stamps = self.snapshot().stamps();
        if let Some(order) = self.cached(read, stamps) {
            return Ok(order);
        }
        if read.reads_store() {
            let mut connection = self.acquire_cancellable(cancellation).await?;
            return self.order_on(&mut connection, read).await;
        }
        Ok(self.build(read, &self.resident_inputs(read), stamps))
    }

    /// The inputs a read takes from memory alone: a playlist editor's draft.
    fn resident_inputs(&self, read: &Read) -> Inputs {
        let mut inputs = Inputs::default();
        if let Read::Members(MemberRead {
            collection: Collection::Playlist(key),
            ..
        }) = read
        {
            inputs.draft = self.playlist_draft_keys(*key);
        }
        inputs
    }

    /// An order read on a caller's connection, so a Write's selection sees the rows it staged.
    pub(crate) async fn order_on(
        &self,
        connection: &mut SqliteConnection,
        read: &Read,
    ) -> LibraryResult<Order> {
        self.loaded().await;
        let stamps = self.snapshot().stamps();
        if let Some(order) = self.cached(read, stamps) {
            return Ok(order);
        }
        let inputs = self.inputs(connection, read).await?;
        Ok(self.build(read, &inputs, stamps))
    }

    /// Builds an order from inputs read at the stamps `read_at`.
    fn build(&self, read: &Read, inputs: &Inputs, read_at: [u64; 5]) -> Order {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        self.build_in(&context, read, inputs, read_at)
    }

    /// Builds an order under one hold of the Catalog. A filtered order is the cached
    /// unfiltered one less the rows its filters drop. An order whose inputs were read before
    /// a commit the Catalog has since applied is returned but not kept.
    fn build_in(
        &self,
        context: &Context<'_>,
        read: &Read,
        inputs: &Inputs,
        read_at: [u64; 5],
    ) -> Order {
        let snapshot = context.snapshot;
        let stamps = snapshot.stamps();
        if let Some(order) = self.cached(read, stamps) {
            return order;
        }
        let mut counts = None;
        let members = match read {
            Read::Members(member) => {
                if let Collection::History { .. } = member.collection {
                    // With only what plays here, the listens of a track that does.
                    let here = |listen: &&crate::read::Listen| {
                        !member.filters.here
                            || (listen.track)
                                .and_then(|track| snapshot.tracks.get(track.raw()))
                                .is_some_and(|record| context.plays_here(record))
                    };
                    Members::History(inputs.history.iter().filter(here).cloned().collect())
                } else if let Some(base) = member.unfiltered() {
                    let base = self.build_in(context, &Read::Members(base), inputs, read_at);
                    let filter = filter_text(&member.filter);
                    let albums = member.within.as_deref().map(|releases| {
                        self.list_keys(context, releases, inputs, read_at)
                            .into_iter()
                            .filter_map(|key| snapshot.albums.slot(key))
                            .collect::<HashSet<_>>()
                    });
                    let kept = context.kept(&member.filters);
                    let keep = |track: &u32| {
                        snapshot
                            .tracks
                            .get(i64::from(*track))
                            .is_some_and(|record| {
                                context.member_keep(&kept, &filter, record)
                                    && albums
                                        .as_ref()
                                        .is_none_or(|albums| albums.contains(&record.album))
                            })
                    };
                    match &base.0.members {
                        Members::Entries(entries) => Members::Entries(
                            entries
                                .iter()
                                .filter(|(track, ..)| keep(track))
                                .copied()
                                .collect(),
                        ),
                        Members::Tracks(tracks) => Members::Tracks(
                            tracks.iter().filter(|track| keep(track)).copied().collect(),
                        ),
                        _ => unreachable!("member orders hold tracks"),
                    }
                } else {
                    let rows = context
                        .member_bases(&self.derived(context, None), &[(member, inputs)])
                        .pop()
                        .unwrap_or_default();
                    let records = &snapshot.tracks.records;
                    if matches!(member.collection, Collection::Playlist(_)) {
                        Members::Entries(
                            rows.into_iter()
                                .map(|(slot, entry, position)| {
                                    (records[slot as usize].key, entry, position)
                                })
                                .collect(),
                        )
                    } else {
                        Members::Tracks(
                            rows.into_iter()
                                .map(|(slot, ..)| records[slot as usize].key)
                                .collect(),
                        )
                    }
                }
            }
            Read::List(list)
                if matches!(
                    list.kind,
                    ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. }
                ) =>
            {
                Members::Playlists(context.playlist_order(list, inputs).into())
            }
            Read::List(list) => {
                let keys = self.list_keys(context, list, inputs, read_at);
                if let ListKind::ArtistAlbums { artist, .. } = &list.kind
                    && let Some(artist) = snapshot.artists.slot(artist.raw())
                {
                    let mut groups = [0; crate::ARTIST_RELEASE_GROUPS];
                    for key in &keys {
                        if let Some(album) = snapshot.albums.get(*key) {
                            groups[context.release_group(artist, album)] += 1;
                        }
                    }
                    counts = Some(groups);
                }
                Members::Keys(keys.into_iter().map(|key| key as u32).collect())
            }
            Read::AlbumTracks(list) => {
                let albums = self.build_in(context, &Read::List(list.clone()), inputs, read_at);
                let keys = match &albums.0.members {
                    Members::Keys(keys) => keys.clone(),
                    _ => Box::default(),
                };
                let slots = keys
                    .iter()
                    .filter_map(|key| Some((*key, snapshot.albums.slot(i64::from(*key))?)))
                    .collect::<Vec<_>>();
                // The music folder picks the albums; each lists whole, as its page does.
                let derived = self.derived(context, None);
                let mut members = context.album_tracks(
                    &derived,
                    &slots.iter().map(|(_, slot)| *slot).collect::<Vec<_>>(),
                );
                let mut spans = Vec::with_capacity(slots.len());
                let mut tracks = Vec::new();
                let mut first = 0;
                for (key, slot) in slots {
                    let mut album = members.remove(&slot).unwrap_or_default();
                    if list.filters.here {
                        album.retain(|track| {
                            context.plays_here(&snapshot.tracks.records[*track as usize])
                        });
                    }
                    let count = album.len();
                    tracks.extend(
                        album
                            .into_iter()
                            .map(|slot| snapshot.tracks.records[slot as usize].key),
                    );
                    spans.push(AlbumSpan {
                        album: crate::AlbumKey::from_raw(i64::from(key)),
                        first,
                        count,
                        genres: !snapshot.album_runs(&snapshot.albums.records[slot as usize])[1]
                            .is_empty(),
                    });
                    first += 1 + count;
                }
                Members::AlbumTracks {
                    spans: spans.into(),
                    tracks: tracks.into(),
                }
            }
            Read::Folders(folders) if !folders.filter.trim().is_empty() => {
                // Typing filters the unfiltered children by name.
                let base = crate::FolderRead {
                    filter: String::new(),
                    ..folders.clone()
                };
                let base = self.build_in(context, &Read::Folders(base), inputs, read_at);
                let filter = filter_text(&folders.filter);
                let Members::Keys(keys) = &base.0.members else {
                    unreachable!("folder orders hold folder keys")
                };
                let named = |key: &&u32| {
                    (snapshot.folders.get(i64::from(**key))).is_some_and(|folder| {
                        holds(&[snapshot.text(folder.name)], None, &filter, false)
                    })
                };
                Members::Keys(keys.iter().filter(named).copied().collect())
            }
            Read::Folders(folders) => {
                let parent = folders
                    .parent
                    .map(|parent| snapshot.folders.slot(parent.raw()));
                Members::Keys(match parent {
                    Some(None) => Box::default(),
                    parent => {
                        let order = context.folder_order(
                            folders.source,
                            parent.flatten(),
                            folders.descending,
                        );
                        if context.narrows_here(Some(folders.source), folders.here) {
                            let downloaded = self.downloaded(context, None);
                            (order.into_iter())
                                .filter(|key| {
                                    (snapshot.folders.slot(i64::from(*key)))
                                        .is_some_and(|slot| downloaded.folders[slot as usize] > 0)
                                })
                                .collect()
                        } else {
                            order
                        }
                    }
                })
            }
        };
        let stamp = masked(stamps, read.depends());
        let order = Order(Arc::new(OrderInner {
            read: read.clone(),
            stamp,
            members,
            counts,
            opened: inputs.smart.clone(),
        }));
        if masked(read_at, read.depends()) == stamp {
            self.cache(&order, stamps);
        }
        order
    }

    /// The keys of a list read in order, a filtered one taken from its unfiltered order.
    fn list_keys(
        &self,
        context: &Context<'_>,
        list: &ListRead,
        inputs: &Inputs,
        read_at: [u64; 5],
    ) -> Vec<i64> {
        let Some(base) = list.unfiltered() else {
            let totaled = |folder| {
                (
                    self.derived(context, folder),
                    list.depends()[1].then(|| self.activity(context, folder)),
                )
            };
            let folder = context.list_folder(list).flatten();
            let listed = totaled(folder);
            // Rows order by the totals they show: in the folder only when the one rule narrows
            // their kind.
            let shown =
                (!list.kind.rows().follows_folder() && folder.is_some()).then(|| totaled(None));
            fn totals((derived, activity): &(Arc<Derived>, Option<Arc<Activity>>)) -> Totaled<'_> {
                Totaled {
                    derived,
                    activity: activity.as_deref(),
                }
            }
            return context.list_order(
                list,
                totals(&listed),
                totals(shown.as_ref().unwrap_or(&listed)),
            );
        };
        let base = self.build_in(context, &Read::List(base), inputs, read_at);
        let filter = filter_text(&list.filter);
        let kept = context.kept(&list.filters);
        let here = (context.narrows_here(list.source, list.filters.here))
            .then(|| self.downloaded(context, context.list_folder(list).flatten()));
        match &base.0.members {
            Members::Keys(keys) => keys
                .iter()
                .map(|key| i64::from(*key))
                .filter(|key| context.list_keep(list, &kept, &filter, here.as_deref(), *key))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Facts a read needs from the Store before it can order.
    async fn inputs(
        &self,
        connection: &mut SqliteConnection,
        read: &Read,
    ) -> LibraryResult<Inputs> {
        let mut inputs = self.resident_inputs(read);
        match read {
            Read::Members(read) => match &read.collection {
                Collection::Objects { source, ids } => {
                    inputs.objects = self
                        .track_keys_by_objects(connection, Some(*source), ids)
                        .await?;
                }
                Collection::History { source } => {
                    inputs.history =
                        Self::history(connection, source.as_ref(), &read.filter, read.descending)
                            .await?;
                }
                Collection::Smart { key, now } => {
                    let definition = self
                        .snapshot()
                        .smart_playlists
                        .get(&key.raw())
                        .map(|smart| smart.definition.clone());
                    if let Some(definition) = definition {
                        let folder = read.folder;
                        let tracks = match self.opened_smart(key.raw(), *now, folder, &definition) {
                            Some(tracks) => tracks,
                            None => {
                                self.read_periods(
                                    connection,
                                    &mut inputs,
                                    smart_period(&definition).into_iter().collect(),
                                    *now,
                                )
                                .await?;
                                let tracks =
                                    evaluated(&self.snapshot(), &definition, &inputs, folder);
                                let mut views = self.views();
                                views.opened.retain(|opened| {
                                    opened.tracks.strong_count() > 0
                                        && (opened.key, opened.now, opened.folder)
                                            != (key.raw(), *now, folder)
                                });
                                views.opened.push(OpenedSmart {
                                    key: key.raw(),
                                    now: *now,
                                    folder,
                                    definition,
                                    tracks: Arc::downgrade(&tracks),
                                });
                                tracks
                            }
                        };
                        inputs.smart = Some(tracks);
                    }
                }
                _ => {}
            },
            Read::List(read) | Read::AlbumTracks(read) => {
                if let Some(now) = read.kind.now() {
                    let definitions = self
                        .snapshot()
                        .smart_playlists
                        .values()
                        .map(|smart| smart.definition.clone())
                        .collect::<Vec<_>>();
                    let periods = definitions.iter().filter_map(smart_period).collect();
                    self.read_periods(connection, &mut inputs, periods, now)
                        .await?;
                }
            }
            Read::Folders(_) => {}
        }
        Ok(inputs)
    }

    /// Keeps the tracks the page of Quick mix entry `entry` lists while the page holds them.
    pub(crate) fn hold_quick_mix_page(&self, entry: u32, tracks: &Arc<[crate::TrackKey]>) {
        let pages = &mut self.views().quick_mix_pages;
        pages.retain(|(kept, held)| *kept != entry && held.strong_count() > 0);
        pages.push((entry, Arc::downgrade(tracks)));
    }

    /// The tracks the open page of Quick mix entry `entry` lists.
    pub(crate) fn quick_mix_page(&self, entry: u32) -> Option<Arc<[crate::TrackKey]>> {
        self.views()
            .quick_mix_pages
            .iter()
            .find(|(kept, _)| *kept == entry)
            .and_then(|(_, held)| held.upgrade())
    }

    /// The members a page that opened this smart playlist at `now` holds, while its rules
    /// are unchanged.
    pub(crate) fn opened_smart(
        &self,
        key: i64,
        now: i64,
        folder: Option<crate::FolderKey>,
        definition: &SmartPlaylistDefinition,
    ) -> Option<Arc<Vec<i64>>> {
        self.views()
            .opened
            .iter()
            .find(|opened| {
                (opened.key, opened.now, opened.folder) == (key, now, folder)
                    && opened.definition == *definition
            })
            .and_then(|opened| opened.tracks.upgrade())
    }

    /// Listens in the windows these smart playlists read, by track.
    pub(crate) async fn read_periods(
        &self,
        connection: &mut SqliteConnection,
        inputs: &mut Inputs,
        periods: Vec<i64>,
        now: i64,
    ) -> LibraryResult<()> {
        inputs.now = now;
        let mut periods = periods
            .into_iter()
            .filter(|seconds| !inputs.periods.contains_key(&Some(*seconds)))
            .collect::<Vec<_>>();
        periods.sort_unstable();
        periods.dedup();
        if periods.is_empty() {
            return Ok(());
        }
        let handle = super::rows::Handle::lock(connection).await?;
        for seconds in periods {
            let mut rows = handle.prepare(
                "SELECT track.track_key,sum(listen.skipped=0),sum(listen.skipped),max(listen.started_at) FROM listens listen JOIN tracks track USING(media_uri) WHERE listen.started_at<=?1 AND listen.started_at>=?2 GROUP BY track.track_key",
            )?;
            rows.bind(1, now)?.bind(2, now - seconds)?;
            let mut listened = HashMap::new();
            while rows.step()? {
                listened.insert(
                    rows.int(0),
                    Played {
                        plays: rows.int(1).clamp(0, i64::from(u32::MAX)) as u32,
                        skips: rows.int(2).clamp(0, i64::from(u32::MAX)) as u32,
                        last: u32::try_from(rows.int(3)).ok(),
                    },
                );
            }
            inputs.periods.insert(Some(seconds), listened);
        }
        Ok(())
    }

    /// Track keys of a source's object ids, in request order.
    pub(crate) async fn track_keys_by_objects(
        &self,
        connection: &mut SqliteConnection,
        source: Option<SourceKey>,
        ids: &[String],
    ) -> LibraryResult<Vec<i64>> {
        let ids = serde_json::to_string(ids)?;
        let handle = super::rows::Handle::lock(connection).await?;
        let mut rows = handle.prepare("SELECT track.track_key FROM json_each(?1) requested JOIN tracks track ON track.source_key IS ?2 AND track.object_id=requested.value ORDER BY CAST(requested.key AS INTEGER)")?;
        rows.bind_text(1, &ids)?;
        // An unbound source reads as NULL: tracks of no source.
        if let Some(source) = source {
            rows.bind(2, source.raw())?;
        }
        let mut keys = Vec::new();
        while rows.step()? {
            keys.push(rows.int(0));
        }
        Ok(keys)
    }

    /// Letter sections of an order, for lists by name.
    pub fn sections(&self, order: &Order) -> Vec<crate::ScrollSection> {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        match (&order.0.read, &order.0.members) {
            (Read::Members(read), Members::Tracks(keys)) => context.member_sections(read, keys),
            (Read::Members(read), Members::Entries(entries)) => context.member_sections(
                read,
                &entries.iter().map(|(track, ..)| *track).collect::<Vec<_>>(),
            ),
            (Read::List(read), Members::Keys(keys)) => {
                context.list_sections(read, keys.iter().map(|key| i64::from(*key)))
            }
            (Read::List(read), Members::Playlists(keys)) => context.playlist_sections(read, keys),
            (Read::Folders(_), Members::Keys(keys)) => sections(keys.iter().map(|key| {
                let folder = snapshot.folders.get(i64::from(*key));
                Some(bucket(&folder.map_or(Cow::Borrowed(""), |folder| {
                    snapshot.name_sort(folder.name, folder.sort)
                })))
            })),
            _ => Vec::new(),
        }
    }

    /// Where each disc of an album order starts, when it has several.
    pub fn disc_sections(&self, order: &Order) -> Vec<(u32, i64)> {
        let snapshot = self.snapshot();
        match (&order.0.read, &order.0.members) {
            (Read::Members(read), Members::Tracks(keys)) => {
                Context::new(&snapshot).disc_sections(read, keys)
            }
            _ => Vec::new(),
        }
    }
}

/// A row whose picture a reader asks for, by key.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Owner {
    Track(i64),
    Album(i64),
    Artist(i64),
}

impl Catalog {
    /// Where the pictures of these rows come from. A row the Catalog does not hold has none.
    pub(crate) fn arts(&self, owners: impl IntoIterator<Item = Option<Owner>>) -> Vec<Art> {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        let derived = self.derived(&context, None);
        owners
            .into_iter()
            .map(|owner| match owner {
                Some(Owner::Track(key)) => snapshot
                    .tracks
                    .get(key)
                    .map_or(Art::None, |record| context.track_art(&derived, record)),
                Some(Owner::Album(key)) => snapshot
                    .albums
                    .slot(key)
                    .map_or(Art::None, |slot| context.album_art(&derived, slot)),
                Some(Owner::Artist(key)) => snapshot
                    .artists
                    .slot(key)
                    .map_or(Art::None, |slot| context.artist_art(&derived, slot)),
                None => Art::None,
            })
            .collect()
    }

    /// The pictures of these tracks in the source's files, whichever cover the rows show
    /// here: each track's own, else its album's; and the one its album has of its own.
    pub(crate) fn file_arts(&self, tracks: impl IntoIterator<Item = i64>) -> Vec<(Art, Art)> {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        let derived = self.derived(&context, None);
        tracks
            .into_iter()
            .map(|key| {
                let Some(record) = snapshot.tracks.get(key) else {
                    return (Art::None, Art::None);
                };
                let album = context
                    .album_of(record)
                    .map(|album| context.album_art(&derived, album));
                let own = match album {
                    _ if record.flags & PICTURE != 0 => Art::Track(key),
                    Some(art @ (Art::Track(_) | Art::Album(_))) => art,
                    _ => Art::None,
                };
                let album = album
                    .filter(|art| matches!(art, Art::Album(_)))
                    .unwrap_or(Art::None);
                (own, album)
            })
            .collect()
    }

    /// Where the pictures the rows of these tracks show come from: each track's own, its
    /// album's and its artists', once each.
    pub(crate) fn track_arts(&self, tracks: impl IntoIterator<Item = i64>) -> Vec<Art> {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        let derived = self.derived(&context, None);
        let mut arts = Vec::new();
        let mut seen = HashSet::new();
        for record in tracks
            .into_iter()
            .filter_map(|key| snapshot.tracks.get(key))
        {
            let album = context
                .album_of(record)
                .map(|album| context.album_art(&derived, album));
            let artists = snapshot.track_runs(record)[0]
                .iter()
                .chain(context.album_artists(record))
                .map(|artist| context.artist_art(&derived, *artist));
            for art in std::iter::once(context.track_art(&derived, record))
                .chain(album)
                .chain(artists)
            {
                if art != Art::None && seen.insert(art) {
                    arts.push(art);
                }
            }
        }
        arts
    }

    /// The tracks of each of these genres and moods in Title order, as their pages list them,
    /// from one pass over the tracks.
    pub(crate) fn tag_members(&self, tags: &[i64]) -> HashMap<i64, Vec<crate::TrackKey>> {
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        let wanted: HashMap<u32, i64> = tags
            .iter()
            .filter_map(|key| Some((snapshot.tags.slot(*key)?, *key)))
            .collect();
        let mut members = HashMap::<i64, Vec<Member>>::new();
        let mut owned = Vec::new();
        for (slot, record) in snapshot.tracks.iter().take_while(|_| !wanted.is_empty()) {
            if !record.indexed() {
                continue;
            }
            context.tags_of(record, &mut owned);
            for tag in &owned {
                if let Some(key) = wanted.get(tag) {
                    members.entry(*key).or_default().push((slot, 0, 0));
                }
            }
        }
        members
            .into_iter()
            .map(|(key, members)| {
                let read = MemberRead {
                    sort: Some(crate::LibraryField::Title),
                    ..MemberRead::new(Collection::Genre(crate::GenreKey::from_raw(key)))
                };
                let keys = context
                    .sort_members(&read, members)
                    .into_iter()
                    .filter_map(|(slot, ..)| snapshot.tracks.key_of(slot))
                    .map(crate::TrackKey::from_raw)
                    .collect();
                (key, keys)
            })
            .collect()
    }

    /// A member read's tracks in order.
    pub(crate) async fn members(
        &self,
        connection: &mut SqliteConnection,
        read: MemberRead,
    ) -> LibraryResult<Vec<crate::TrackKey>> {
        let order = self.order_on(connection, &Read::Members(read)).await?;
        Ok(order
            .items(0..order.len())
            .into_iter()
            .filter_map(|item| match item {
                crate::Item::Track { key, .. } => Some(key),
                _ => None,
            })
            .collect())
    }
}

impl Context<'_> {
    /// Named child folders of a folder, or the top folders of a source, that hold a visible
    /// track.
    pub(crate) fn folder_children(&self, source: SourceKey, parent: Option<u32>) -> Vec<u32> {
        let Some(owner) = self.source_slot(source) else {
            return Vec::new();
        };
        let mut children = HashSet::new();
        for (_, record) in self.snapshot.tracks.iter() {
            if record.source != owner || !record.indexed() {
                continue;
            }
            let path = self.snapshot.track_runs(record)[3];
            let child = match parent {
                None => path.first(),
                Some(parent) => path
                    .iter()
                    .position(|folder| *folder == parent)
                    .and_then(|index| path.get(index + 1)),
            };
            if let Some(child) = child {
                children.insert(*child);
            }
        }
        children
            .into_iter()
            .filter(|slot| {
                self.snapshot
                    .folders
                    .live(*slot)
                    .is_some_and(|folder| folder.indexed() && folder.name != StrId::NONE)
            })
            .collect()
    }

    /// A folder list ordered by sort text.
    pub(crate) fn folder_order(
        &self,
        source: SourceKey,
        parent: Option<u32>,
        descending: bool,
    ) -> Box<[u32]> {
        let mut folders = self
            .folder_children(source, parent)
            .into_iter()
            .map(|slot| &self.snapshot.folders.records[slot as usize])
            .map(|folder| {
                (
                    self.snapshot.name_sort(folder.name, folder.sort),
                    folder.key,
                )
            })
            .collect::<Vec<_>>();
        folders.sort_by(|a, b| directed(a.0.cmp(&b.0), descending).then(a.1.cmp(&b.1)));
        folders.into_iter().map(|(_, key)| key).collect()
    }

    /// The visible tracks of these albums in disc order. `derived` is the whole library's.
    pub(crate) fn album_tracks(&self, derived: &Derived, albums: &[u32]) -> HashMap<u32, Vec<u32>> {
        let snapshot = self.snapshot;
        albums
            .iter()
            .map(|album| {
                let mut tracks = derived
                    .album_members(*album)
                    .map(|slot| {
                        let record = &snapshot.tracks.records[slot as usize];
                        let sort = snapshot.track_sort(record);
                        (record.disc, record.number, sort, record.key, slot)
                    })
                    .collect::<Vec<_>>();
                tracks.sort();
                (*album, tracks.into_iter().map(|track| track.4).collect())
            })
            .collect()
    }
}

impl Catalog {
    /// The tracks of whole member reads, read by read: a cached order as it is; whole albums,
    /// artists, genres, moods, playlists and smart playlists together, their tracks from one
    /// pass over the catalog and their orders not kept; any other read as its order. A whole
    /// smart playlist takes the members an open page froze, else is evaluated with the listen
    /// windows of all of them read together, and is not kept as an opened page.
    pub(crate) async fn member_tracks_on(
        &self,
        connection: &mut SqliteConnection,
        reads: &[MemberRead],
    ) -> LibraryResult<Vec<Vec<(crate::TrackKey, Option<crate::PlaylistEntryKey>)>>> {
        self.loaded().await;
        let stamps = self.snapshot().stamps();
        let cached = {
            let mut views = self.views();
            reads
                .iter()
                .map(|member| {
                    views.kept(
                        masked(stamps, member.depends()),
                        |kept| matches!(kept, Read::Members(kept) if kept == member),
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut tracks = vec![Vec::new(); reads.len()];
        let mut whole = Vec::new();
        // Whole smart playlists no open page holds: their place in `whole`, key and time.
        let mut unfrozen = Vec::new();
        for ((index, member), cached) in reads.iter().enumerate().zip(cached) {
            let order = match cached {
                Some(order) => order,
                None if member.unfiltered().is_none()
                    && matches!(
                        member.collection,
                        Collection::Album(_)
                            | Collection::Artist { .. }
                            | Collection::Genre(_)
                            | Collection::Mood(_)
                            | Collection::Playlist(_)
                            | Collection::Smart { .. }
                    ) =>
                {
                    let mut inputs = self.resident_inputs(&Read::Members(member.clone()));
                    if let Collection::Smart { key, now } = member.collection
                        && let Some(smart) = self.snapshot().smart_playlists.get(&key.raw())
                    {
                        inputs.smart =
                            self.opened_smart(key.raw(), now, member.folder, &smart.definition);
                        if inputs.smart.is_none() {
                            unfrozen.push((whole.len(), key, now, member.folder));
                        }
                    }
                    whole.push((index, inputs));
                    continue;
                }
                None => {
                    self.order_on(connection, &Read::Members(member.clone()))
                        .await?
                }
            };
            tracks[index] = crate::selection::order_tracks(&order, None);
        }
        let mut times = unfrozen
            .iter()
            .map(|(_, _, now, _)| *now)
            .collect::<Vec<_>>();
        times.sort_unstable();
        times.dedup();
        for time in times {
            let at = || unfrozen.iter().filter(|(_, _, now, _)| *now == time);
            let periods = self
                .smart_inputs(
                    connection,
                    at().map(|(_, key, ..)| crate::Item::Smart(*key)),
                    time,
                )
                .await?;
            let snapshot = self.snapshot();
            for (position, key, _, folder) in at() {
                if let Some(smart) = snapshot.smart_playlists.get(&key.raw()) {
                    whole[*position].1.smart =
                        Some(evaluated(&snapshot, &smart.definition, &periods, *folder));
                }
            }
        }
        let snapshot = self.snapshot();
        let context = Context::new(&snapshot);
        let bases = context.member_bases(
            &self.derived(&context, None),
            &whole
                .iter()
                .map(|(index, inputs)| (&reads[*index], inputs))
                .collect::<Vec<_>>(),
        );
        for ((index, _), base) in whole.iter().zip(bases) {
            tracks[*index] = base
                .into_iter()
                .map(|(slot, entry, _)| {
                    (
                        crate::TrackKey::from_raw(i64::from(
                            snapshot.tracks.records[slot as usize].key,
                        )),
                        (entry != 0).then(|| crate::PlaylistEntryKey::from_raw(i64::from(entry))),
                    )
                })
                .collect();
        }
        Ok(tracks)
    }
}
