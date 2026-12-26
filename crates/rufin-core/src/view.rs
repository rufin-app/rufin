//! An open route: the read behind it, its rows on demand, and what a change means for it.
//! GTK, Android and the web draw it their own way. A view holds its reads and counts; orders
//! live in the Catalog's cache, so every window reads the current one.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use library::{
    AlbumSpan, Catalog, Collection, Fetch, FolderRead, FolderRow, Header, HeaderKey, HomeAlbumRow,
    HomeBlockKind, HomePage, HomeProviderSection, HomeSectionRows, HomeTrackRow, Item,
    LibraryError, LibraryResult, ListKind, ListRead, MemberRead, MemberSelection, Read,
    ReadCancellation, RouteSeedWindow, Row, ScrollSection, SourceKey, TagRow,
};

use crate::filters::ListFilters;
use crate::playback::{PlayRequest, QueuePlacement, random_u64};
use crate::route::{CollectionCategory, Route};
use crate::runtime::SelectedLibrary;
use crate::settings::app::Settings;
use crate::settings::{
    HomeSettings, LibraryField, LibraryLayout, LibraryListKey, LibraryListSettings,
};
use crate::source::SourceOwner;
use crate::source::feed::Changed;
use crate::source::folders::FolderProjection;
use crate::source::search::Searched;

/// What a committed change means for an open page, weakest first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum Refresh {
    Nothing,
    /// Read the page again where it is; its rows may have moved, come or gone.
    Reread,
    /// The page's source or music folder changed; open the route again.
    Reopen,
}

/// What a page reads again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reread {
    /// The page, as [`View::reread`] reads it.
    Page,
    /// An artist page's releases, as [`View::reread_releases`] reads them.
    Releases,
}

/// How a route opens. Its serde form, with the route, names a web page.
#[derive(Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct OpenOptions {
    pub category: CollectionCategory,
    pub filter: String,
    pub search_mode: library::SearchMode,
    pub sort: Option<LibraryField>,
    pub descending: Option<bool>,
    pub filters: ListFilters,
    /// The one source History lists; every source when `None`.
    pub history_source: Option<sources::SourceId>,
    pub release_filters: Option<[String; library::ARTIST_RELEASE_GROUPS]>,
    /// When a Smart Playlist page first opened. Reopening the page with it keeps the members
    /// the page opened with; plays and syncs change them on the next visit.
    pub smart_opened: Option<i64>,
    /// The layout the page shows when not the saved one: the web shows lists as cards.
    pub layout: Option<LibraryLayout>,
    /// The read this open continues, which its plays carry: a web page's later windows and
    /// plays reopen it. A new read when `None`.
    pub read: Option<u64>,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            category: CollectionCategory::Tracks,
            filter: String::new(),
            search_mode: library::SearchMode::Title,
            sort: None,
            descending: None,
            filters: ListFilters::default(),
            history_source: None,
            release_filters: None,
            smart_opened: None,
            layout: None,
            read: None,
        }
    }
}

pub struct View {
    owner: SourceOwner,
    route: Route,
    selected: Option<SelectedLibrary>,
    options: OpenOptions,
    /// The settings the view read with.
    settings: crate::settings::Committed,
    art: bool,
    /// The header it shows; a reread that keeps the header keeps it.
    header: Option<HeaderKey>,
    /// The header a page with no Store row builds as it opens, a Quick mix page's, kept by its
    /// rereads.
    built: Option<Header>,
    body: Body,
    /// This read's identity, which its plays carry as `|result=`: a play from a newer read of
    /// the page queues again.
    read: u64,
}

/// An artist's tracks that have a video: the list their button opens, and how many there are.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ArtistVideos {
    pub list: crate::saved::SavedList,
    pub count: u64,
}

/// The tracks an artist page lists besides its releases: its favorite tracks above them, and
/// its tracks on no album, such as music videos, below them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum ArtistTrackSection {
    Favorites,
    Other,
}

impl ArtistTrackSection {
    pub const ALL: [Self; library::ARTIST_TRACK_SECTIONS] = [Self::Favorites, Self::Other];

    /// The page that lists them for the artist page `route`.
    pub fn route(self, route: &Route) -> Option<Route> {
        Some(match (self, route) {
            (Self::Favorites, Route::ArtistDetail(uri)) => Route::ArtistFavoriteTracks(uri.clone()),
            (Self::Favorites, Route::AlbumArtistDetail(uri)) => {
                Route::AlbumArtistFavoriteTracks(uri.clone())
            }
            (Self::Other, Route::ArtistDetail(uri)) => Route::ArtistOtherTracks(uri.clone()),
            (Self::Other, Route::AlbumArtistDetail(uri)) => {
                Route::AlbumArtistOtherTracks(uri.clone())
            }
            _ => return None,
        })
    }

    fn index(self) -> usize {
        self as usize
    }
}

enum Body {
    /// Lists, detail tracks, History, playlist entries and albums with their tracks, in the
    /// order they opened with: it keeps a Smart Playlist page's members. An album page holds
    /// where each disc starts.
    Rows {
        read: Read,
        order: library::Order,
        discs: Vec<(u32, i64)>,
    },
    /// An artist's releases, counted per release group as filtered and unfiltered, and the
    /// artist's track sections when the page shows them.
    Releases {
        read: ListRead,
        counts: [usize; library::ARTIST_RELEASE_GROUPS],
        source_counts: [usize; library::ARTIST_RELEASE_GROUPS],
        sections: Box<[Option<(MemberRead, usize)>; library::ARTIST_TRACK_SECTIONS]>,
        /// How many of the artist's tracks have a video.
        videos: usize,
    },
    /// Child folders, then the folder's tracks. Cached child folders have a read; live ones
    /// are the projection's.
    Folders {
        projection: FolderProjection,
        folders: Option<FolderRead>,
        folder_len: usize,
        tracks: MemberRead,
        track_len: usize,
    },
    Home(Box<HomePage>),
    Search(Box<Search>),
    /// The collection the route names is gone or empty, or the route lists nothing itself.
    Missing,
}

/// What a search found so far, each kind best first: the next pages of results its server
/// found join it as rows past them are read, one page at a time.
struct Search {
    results: parking_lot::Mutex<Searched>,
    asking: tokio::sync::Mutex<()>,
}

impl Search {
    fn results(&self) -> parking_lot::MutexGuard<'_, Searched> {
        self.results.lock()
    }
}

/// A view and the rows it read when it opened: its header, the seed window starting at
/// `first`, and an artist page's track sections by [`ArtistTrackSection`]. `header` and
/// `sections` are None when this read did not read them; a reread of detail tracks or of
/// releases keeps what the page shows.
pub struct Opened {
    pub view: Arc<View>,
    pub header: Option<Header>,
    pub first: usize,
    pub rows: Vec<Row>,
    pub sections: Option<[Vec<Row>; library::ARTIST_TRACK_SECTIONS]>,
}

/// What a view reads before its body is known.
enum Plan {
    Rows(Read),
    Releases {
        read: ListRead,
        sections: Option<Box<[MemberRead; library::ARTIST_TRACK_SECTIONS]>>,
        /// The track sections a reread of the releases keeps.
        kept: Box<[Option<(MemberRead, usize)>; library::ARTIST_TRACK_SECTIONS]>,
        /// How many of the artist's tracks have a video, which a reread of the releases keeps;
        /// otherwise the header's count.
        videos: Option<usize>,
    },
    Folders {
        projection: FolderProjection,
        tracks: MemberRead,
    },
    Home(Box<HomePage>),
    Search(Box<Searched>),
    Missing,
}

/// What a page reads: its header's key, its plan, and the header a page with no Store row
/// builds.
type Planned = (Option<HeaderKey>, Plan, Option<Header>);

/// What of the selected library a page reads, by the one music folder rule (decisions.md,
/// 2026-11-06): clients pass the selection and core applies it by route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Neither the source nor its music folder: album and playlist pages, which name their
    /// members, and the play history.
    Whole,
    /// The source: the playlist lists, which a music folder does not filter.
    Source,
    /// The source and its music folder, which narrows only that source's tracks.
    Folder,
}

impl Scope {
    /// A collection page reads in the scope [`library::CatalogKind::follows_folder`] gives its
    /// kind; every list, Home and Search read in the music folder.
    pub fn of(route: &Route) -> Self {
        use library::CatalogKind as Kind;
        let kind = match route {
            Route::History => return Self::Whole,
            Route::Playlists | Route::PlaylistFolder { smart: false, .. } => return Self::Source,
            Route::AlbumDetail(_) => Kind::Album,
            Route::PlaylistDetail(_) => Kind::Playlist,
            Route::SmartPlaylistDetail(_) | Route::QuickMix(_) => Kind::SmartPlaylist,
            Route::GenreDetail(_) => Kind::Genre,
            Route::MoodDetail(_) => Kind::Mood,
            Route::ArtistDetail(_)
            | Route::AlbumArtistDetail(_)
            | Route::ArtistDiscography(_)
            | Route::AlbumArtistDiscography(_)
            | Route::ArtistTracks(_)
            | Route::AlbumArtistTracks(_)
            | Route::ArtistFavoriteTracks(_)
            | Route::AlbumArtistFavoriteTracks(_)
            | Route::ArtistOtherTracks(_)
            | Route::AlbumArtistOtherTracks(_) => Kind::Artist,
            _ => return Self::Folder,
        };
        if kind.follows_folder() {
            Self::Folder
        } else {
            Self::Whole
        }
    }

    /// `selected` as a page in this scope reads it.
    pub fn apply(self, selected: Option<&SelectedLibrary>) -> Option<SelectedLibrary> {
        match self {
            Self::Whole => None,
            Self::Source => selected.map(|selected| SelectedLibrary {
                music_folder_key: None,
                music_folder_object_id: None,
                ..selected.clone()
            }),
            Self::Folder => selected.cloned(),
        }
    }

    /// The music folder a page in this scope reads in `selected`.
    pub fn folder(self, selected: Option<&SelectedLibrary>) -> Option<library::FolderKey> {
        selected
            .and_then(|selected| selected.music_folder_key)
            .filter(|_| self == Self::Folder)
    }

    /// Whether a page in this scope reads the same in library `a` as in `b`. Every page,
    /// album and playlist pages and History too, shows only what plays here while the
    /// selected library does.
    pub fn same(self, a: Option<&SelectedLibrary>, b: Option<&SelectedLibrary>) -> bool {
        here(a) == here(b)
            && (self == Self::Whole || SelectedLibrary::same(a, b, self == Self::Folder))
    }
}

/// Whether pages read in `selected` show only what plays on this device. A page of every
/// source, or of none, follows the selected library.
pub(crate) fn here(selected: Option<&SelectedLibrary>) -> bool {
    selected.is_some_and(|selected| selected.here_only)
}

/// What a route's tracks are taken for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionScope {
    /// Queueing it or adding it to a playlist: what its page lists, as Play queues it.
    Page,
    /// Downloading it or removing its downloads: whole collections, except a smart playlist's
    /// members and a folder's tracks, in the music folder they are read in (decided
    /// 2026-11-05).
    Downloads,
}

impl SelectionScope {
    /// Whether it takes the tracks of a page on `route` in the music folder the page reads.
    fn keeps_folder(self, route: &Route) -> bool {
        self == Self::Page
            || matches!(
                route,
                Route::Folders { .. }
                    | Route::SmartPlaylists
                    | Route::PlaylistFolder { smart: true, .. }
                    | Route::SmartPlaylistDetail(_)
            )
    }
}

/// What activating a row outside a page plays, by the one rule (decisions.md, "What a row
/// plays is one rule", 2026-11-06): a collection row plays its page whole, as that page's header
/// Play does; a track plays only itself. A track row on a page plays through [`View::play`].
#[derive(Clone, Debug, PartialEq)]
pub enum PlayTarget {
    Route(Route),
    Track(library::TrackKey),
}

impl PlayTarget {
    /// What `row` plays outside a page; None for a child folder, which plays what its page's
    /// [`View::row_target`] gives.
    pub fn of_row(row: &Row) -> Option<Self> {
        match row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => Some(Self::of_track(track)),
            Row::Album(album) | Row::AlbumHeading(album) => Some(Self::of_album(album)),
            Row::Artist(artist) => Some(Self::of_artist(artist)),
            Row::Tag(tag) => Some(Self::of_tag(tag)),
            Row::Playlist(playlist) => Some(Self::of_playlist(playlist)),
            Row::Folder(_) => None,
        }
    }

    /// Whether `row` offers Play: every row [`PlayTarget::of_row`] gives a target, and a child
    /// folder, which plays what its page's [`View::row_target`] gives.
    pub fn plays(row: &Row) -> bool {
        matches!(row, Row::Folder(_)) || Self::of_row(row).is_some()
    }

    /// What a track row plays outside a page: only itself.
    pub fn of_track(track: &library::TrackRow) -> Self {
        Self::Track(track.track_key)
    }

    /// What an album row plays: its page.
    pub fn of_album(album: &library::AlbumRow) -> Self {
        Self::Route(Route::of_album(album))
    }

    /// What an artist row plays: its page, in the role it was read with.
    pub fn of_artist(artist: &library::ArtistRow) -> Self {
        Self::Route(Route::of_artist(artist))
    }

    /// What a genre or mood row plays: its page.
    pub fn of_tag(tag: &library::TagRow) -> Self {
        Self::Route(Route::of_tag(tag))
    }

    /// What a playlist, smart playlist or playlist folder row plays: its page.
    pub fn of_playlist(row: &library::PlaylistListRow) -> Self {
        Self::Route(Route::of_playlist(row))
    }
}

impl SourceOwner {
    /// What playing `target` at `placement` queues, read in `selected`; playing it refuses a
    /// page that lists nothing.
    pub async fn play_target(
        &self,
        target: &PlayTarget,
        selected: Option<&SelectedLibrary>,
        placement: QueuePlacement,
        shuffled: bool,
        cancel: &ReadCancellation,
    ) -> LibraryResult<PlayRequest> {
        match target {
            PlayTarget::Track(key) => Ok(PlayRequest::track(*key, placement).shuffled(shuffled)),
            PlayTarget::Route(route) => {
                self.play_route(
                    route,
                    selected,
                    &OpenOptions::default(),
                    placement,
                    shuffled,
                    cancel,
                )
                .await
            }
        }
    }

    /// What playing the track, album or artist `uri` outside a page queues, read in `selected`:
    /// a remembered search result or a listening overview row. An album or artist plays its
    /// page whole; a track plays alone.
    pub async fn play_uri(
        &self,
        uri: &str,
        selected: Option<&SelectedLibrary>,
        placement: QueuePlacement,
        shuffled: bool,
        cancel: &ReadCancellation,
    ) -> LibraryResult<PlayRequest> {
        match Route::of_uri(uri) {
            Some(route) => {
                self.play_target(
                    &PlayTarget::Route(route),
                    selected,
                    placement,
                    shuffled,
                    cancel,
                )
                .await
            }
            None => Ok(PlayRequest::uris(vec![uri.to_owned()], placement).shuffled(shuffled)),
        }
    }

    /// The tracks `target` holds for `scope`, read in `selected`. None when it holds nothing.
    pub async fn target_selection(
        &self,
        target: &PlayTarget,
        selected: Option<&SelectedLibrary>,
        scope: SelectionScope,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Option<MemberSelection>> {
        match target {
            PlayTarget::Track(key) => Ok(Some(MemberSelection::Keys {
                source: None,
                keys: vec![*key].into(),
            })),
            PlayTarget::Route(route) => self.route_selection(route, selected, scope, cancel).await,
        }
    }

    pub async fn open(
        &self,
        route: Route,
        selected: Option<SelectedLibrary>,
        options: OpenOptions,
        seed: RouteSeedWindow,
        art: bool,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Opened> {
        let settings = self.shared.settings.committed();
        let (header, plan, built) = self
            .plan(&route, selected.as_ref(), &options, &settings, cancel)
            .await?;
        read(
            View {
                owner: self.clone(),
                route,
                selected,
                options,
                settings,
                art,
                header: None,
                built,
                body: Body::Missing,
                read: 0,
            },
            plan,
            header,
            seed,
            cancel,
        )
        .await
    }

    /// Everything `route` holds for `scope`, read in `selected`. None when the route lists
    /// nothing.
    pub async fn route_selection(
        &self,
        route: &Route,
        selected: Option<&SelectedLibrary>,
        scope: SelectionScope,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Option<MemberSelection>> {
        let mut selected = selected.cloned();
        if !scope.keeps_folder(route)
            && let Some(selected) = &mut selected
        {
            selected.music_folder_key = None;
        }
        self.selection(route, selected.as_ref(), &OpenOptions::default(), cancel)
            .await
    }

    /// The `ranges` of a list's rows for `scope`, each row as route_selection reads its page.
    pub fn list_selection(
        &self,
        read: ListRead,
        ranges: Vec<Range<usize>>,
        scope: SelectionScope,
    ) -> MemberSelection {
        rows_selection(read, Some(ranges), &self.shared.settings.committed(), scope)
    }

    /// Everything `route` lists, in the order and filter `options` ask, without reading its rows
    /// or header; a folder with its child folders whole. None when the route lists nothing or
    /// its collection is gone or empty.
    pub async fn selection(
        &self,
        route: &Route,
        selected: Option<&SelectedLibrary>,
        options: &OpenOptions,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Option<MemberSelection>> {
        let settings = self.shared.settings.committed();
        let (header, plan, _) = self
            .plan(route, selected, options, &settings, cancel)
            .await?;
        // An album, artist or tag page with no tracks reads as missing, as its header counts
        // them.
        let empty = |folder| {
            header.as_ref().is_some_and(|header| {
                !matches!(header, HeaderKey::Playlist(_) | HeaderKey::Smart { .. })
                    && self.shared.catalog.track_count(header, folder) == 0
            })
        };
        Ok(Some(match plan {
            Plan::Folders {
                projection: projection @ FolderProjection::Live { .. },
                tracks,
            } => {
                let selected = selected
                    .ok_or_else(|| LibraryError::InvalidRequest("No source selected".into()))?;
                let walk = FolderWalk {
                    owner: self,
                    route,
                    selected,
                    options: OpenOptions {
                        filter: String::new(),
                        ..options.clone()
                    },
                    settings: &settings,
                    requests: tokio::sync::Semaphore::new(8),
                    cancel,
                };
                walk.selection(projection, tracks).await?
            }
            Plan::Rows(Read::Members(read)) | Plan::Folders { tracks: read, .. } => {
                if empty(read.folder) {
                    return Ok(None);
                }
                read.selection()
            }
            Plan::Rows(Read::List(read) | Read::AlbumTracks(read)) => {
                rows_selection(read, None, &settings, SelectionScope::Page)
            }
            Plan::Releases { read, .. } => match artist_tracks(route, &read, &settings) {
                Some(_) if empty(read.folder) => return Ok(None),
                Some(tracks) => tracks.selection(),
                None => return Ok(None),
            },
            _ => return Ok(None),
        }))
    }

    /// What playing `route` whole queues, as its page's header Play does: everything it lists
    /// in its saved list sort, or the order and filter `options` ask, from a random track when
    /// shuffled. A collection row's card, pin and menu Play play the page the row opens. A
    /// route that lists nothing or whose collection is gone or empty queues no tracks, which
    /// playing refuses.
    pub async fn play_route(
        &self,
        route: &Route,
        selected: Option<&SelectedLibrary>,
        options: &OpenOptions,
        placement: QueuePlacement,
        shuffled: bool,
        cancel: &ReadCancellation,
    ) -> LibraryResult<PlayRequest> {
        let selection = (self.selection(route, selected, options, cancel).await?)
            .unwrap_or_else(|| MemberSelection::Uris(Arc::from([])));
        let (sort, descending, _) = read_order(route, options, &self.shared.settings.committed());
        Ok(play_whole(
            selection,
            context_id(route, selected, options, sort, descending).into(),
            placement,
            shuffled,
        ))
    }

    /// Fetches the album or artist `route` shows whole first when a live search admitted only
    /// part of it. Offline it shows that part.
    async fn complete_collection(&self, route: &Route) {
        let (Route::AlbumDetail(uri)
        | Route::ArtistDetail(uri)
        | Route::AlbumArtistDetail(uri)
        | Route::ArtistDiscography(uri)
        | Route::AlbumArtistDiscography(uri)
        | Route::ArtistTracks(uri)
        | Route::AlbumArtistTracks(uri)
        | Route::ArtistFavoriteTracks(uri)
        | Route::AlbumArtistFavoriteTracks(uri)
        | Route::ArtistOtherTracks(uri)
        | Route::AlbumArtistOtherTracks(uri)) = route
        else {
            return;
        };
        let Some(source) = library::source_entity_parts(uri)
            .and_then(|(source_id, _, _)| self.cached_client(&source_id))
        else {
            return;
        };
        if let Err(error) = source.complete_collection(&self.shared.catalog, uri).await {
            tracing::warn!(%error, "could not fetch the collection");
        }
    }

    /// What `route` reads and the header it shows, from the resident Catalog: no rows.
    async fn plan(
        &self,
        route: &Route,
        selected: Option<&SelectedLibrary>,
        options: &OpenOptions,
        settings: &Settings,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Planned> {
        let catalog = &self.shared.catalog;
        tokio::select! {
            () = catalog.loaded() => {}
            () = cancel.cancelled() => return Err(LibraryError::ReadCancelled),
        }
        tokio::select! {
            () = self.complete_collection(route) => {}
            () = cancel.cancelled() => return Err(LibraryError::ReadCancelled),
        }
        let (sort, descending, activity) = read_order(route, options, settings);
        let here = here(selected);
        let selected = Scope::of(route).apply(selected);
        let selected = selected.as_ref();
        let source = selected.map(|selected| selected.source_key);
        let require_source =
            || source.ok_or_else(|| LibraryError::InvalidRequest("No source selected".into()));
        let now = options.smart_opened.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs() as i64)
        });
        let folder = selected.and_then(|selected| selected.music_folder_key);
        let member = |collection| member_read(route, folder, here, options, settings, collection);
        let list = |kind| {
            let mut read = ListRead::new(kind, source, sort);
            read.folder = folder;
            read.filter.clone_from(&options.filter);
            read.descending = descending;
            read.filters = options.filters.read(route, options.category, here).into();
            read.activity = activity;
            read
        };
        let playlists = |kind| {
            let mut read = list(kind);
            read.playlist_scope = match route {
                Route::PlaylistFolder { key, .. } => library::PlaylistScope::Folder { key: *key },
                _ => library::PlaylistScope::Root,
            };
            Plan::Rows(Read::List(read))
        };
        // Favorites lists the category it shows.
        let shown = match (route, options.category) {
            (Route::Favorites, CollectionCategory::Tracks) => Route::Tracks,
            (Route::Favorites, CollectionCategory::Albums) => Route::Albums,
            (Route::Favorites, CollectionCategory::Artists) => Route::Artists,
            (route, _) => route.clone(),
        };
        let (header, plan) = match &shown {
            Route::AlbumDetail(uri) => match catalog.item(uri) {
                Some(Item::Album(key)) => (
                    Some(HeaderKey::Album { key, activity }),
                    Plan::Rows(Read::Members(member(Collection::Album(key)))),
                ),
                _ => (None, Plan::Missing),
            },
            Route::ArtistDetail(uri)
            | Route::AlbumArtistDetail(uri)
            | Route::ArtistDiscography(uri)
            | Route::AlbumArtistDiscography(uri)
            | Route::ArtistTracks(uri)
            | Route::AlbumArtistTracks(uri)
            | Route::ArtistFavoriteTracks(uri)
            | Route::AlbumArtistFavoriteTracks(uri)
            | Route::ArtistOtherTracks(uri)
            | Route::AlbumArtistOtherTracks(uri) => {
                let album_artist = matches!(
                    route,
                    Route::AlbumArtistDetail(_)
                        | Route::AlbumArtistDiscography(_)
                        | Route::AlbumArtistTracks(_)
                        | Route::AlbumArtistFavoriteTracks(_)
                        | Route::AlbumArtistOtherTracks(_)
                );
                let artist = catalog.item(uri).and_then(|item| match item {
                    Item::Artist { key, .. } => Some(key),
                    _ => None,
                });
                let artist_source = library::source_entity_parts(uri)
                    .and_then(|(source, _, _)| catalog.source_key(&source));
                match artist.zip(artist_source) {
                    None => (None, Plan::Missing),
                    Some((key, artist_source)) => {
                        let tracks = member(Collection::Artist { key, album_artist });
                        let plan = if matches!(
                            route,
                            Route::ArtistDetail(_)
                                | Route::AlbumArtistDetail(_)
                                | Route::ArtistDiscography(_)
                                | Route::AlbumArtistDiscography(_)
                        ) {
                            let mut read = list(ListKind::ArtistAlbums {
                                artist: key,
                                album_artist,
                                release_class: None,
                                filters: None,
                            });
                            read.source = Some(artist_source);
                            // The track sections keep the page's search; its order is the
                            // releases'.
                            let section_options = OpenOptions {
                                filter: options.filter.clone(),
                                ..OpenOptions::default()
                            };
                            let sections = matches!(
                                route,
                                Route::ArtistDetail(_) | Route::AlbumArtistDetail(_)
                            )
                            .then(|| {
                                Box::new(ArtistTrackSection::ALL.map(|section| {
                                    let page = section.route(route).expect("an artist page");
                                    member_read(
                                        &page,
                                        folder,
                                        here,
                                        &section_options,
                                        settings,
                                        tracks.collection.clone(),
                                    )
                                }))
                            });
                            Plan::Releases {
                                read: release_query(read, route, options, settings),
                                sections,
                                kept: Default::default(),
                                videos: None,
                            }
                        } else {
                            Plan::Rows(Read::Members(tracks))
                        };
                        (
                            Some(HeaderKey::Artist {
                                key,
                                album_artist,
                                activity,
                            }),
                            plan,
                        )
                    }
                }
            }
            Route::PlaylistDetail(key) => (
                Some(HeaderKey::Playlist(*key)),
                Plan::Rows(Read::Members(member(Collection::Playlist(*key)))),
            ),
            Route::SmartPlaylistDetail(key) => (
                Some(HeaderKey::Smart { key: *key, now }),
                Plan::Rows(Read::Members(member(Collection::Smart { key: *key, now }))),
            ),
            Route::QuickMix(index) => {
                let selected = selected
                    .ok_or_else(|| LibraryError::InvalidRequest("No source selected".into()))?;
                match settings.application.quick_mix.get(*index as usize) {
                    Some(entry) => {
                        let definition =
                            crate::quick_mix::scoped(std::slice::from_ref(entry), selected)
                                .remove(0);
                        let seed = self.quick_mix_seed(&definition);
                        let press = catalog
                            .quick_mix_press(folder, here, &definition, seed, now, cancel)
                            .await?;
                        let header = catalog.quick_mix_header(
                            *index,
                            entry.title(),
                            definition,
                            &press,
                            folder,
                        );
                        let read = member(Collection::Tracks {
                            source: selected.source_key,
                            keys: press.tracks,
                        });
                        return Ok((None, Plan::Rows(Read::Members(read)), Some(header)));
                    }
                    None => (None, Plan::Missing),
                }
            }
            Route::GenreDetail(key) => (
                Some(HeaderKey::Genre(*key)),
                Plan::Rows(Read::Members(member(Collection::Genre(*key)))),
            ),
            Route::MoodDetail(key) => (
                Some(HeaderKey::Mood(*key)),
                Plan::Rows(Read::Members(member(Collection::Mood(*key)))),
            ),
            Route::Tracks | Route::RecentlyPlayed | Route::MostPlayed => (
                None,
                Plan::Rows(Read::Members(member(Collection::Source(require_source()?)))),
            ),
            Route::History => (
                None,
                Plan::Rows(Read::Members(member(Collection::History {
                    source: options.history_source.clone(),
                }))),
            ),
            Route::Albums | Route::NewlyAdded | Route::RecentlyReleased => {
                require_source()?;
                let read = list(ListKind::Albums);
                let detail = options
                    .layout
                    .unwrap_or(settings.library_list(LibraryListKey::Albums).layout)
                    == LibraryLayout::Detail;
                (
                    None,
                    Plan::Rows(if detail {
                        Read::AlbumTracks(read)
                    } else {
                        Read::List(read)
                    }),
                )
            }
            Route::Artists | Route::AlbumArtists | Route::Favorites => {
                require_source()?;
                let album_artist = shown == Route::AlbumArtists;
                (
                    None,
                    Plan::Rows(Read::List(list(ListKind::Artists { album_artist }))),
                )
            }
            Route::Genres => {
                require_source()?;
                (None, Plan::Rows(Read::List(list(ListKind::Genres))))
            }
            Route::Moods => {
                require_source()?;
                (None, Plan::Rows(Read::List(list(ListKind::Moods))))
            }
            Route::Playlists | Route::PlaylistFolder { smart: false, .. } => {
                (None, playlists(ListKind::Playlists { now }))
            }
            Route::SmartPlaylists | Route::PlaylistFolder { smart: true, .. } => {
                (None, playlists(ListKind::SmartPlaylists { now }))
            }
            Route::Folders { path } => {
                let selected = selected
                    .ok_or_else(|| LibraryError::InvalidRequest("No source selected".into()))?;
                let projection = crate::source::folders::resolve_folder(
                    self,
                    catalog,
                    selected,
                    path.last().map(|item| item.id.as_str()),
                    cancel,
                )
                .await?;
                let tracks = folder_tracks(route, selected, &projection, options, settings);
                (None, Plan::Folders { projection, tracks })
            }
            Route::Home => {
                let (showcase, explore) = self.home_variations();
                let quick_mix = selected
                    .map(|selected| {
                        crate::quick_mix::scoped(&settings.application.quick_mix, selected)
                    })
                    .unwrap_or_default();
                let home = catalog
                    .home_page(
                        require_source()?,
                        selected.and_then(|selected| selected.music_folder_key),
                        here,
                        showcase,
                        explore,
                        &settings.application.home_blocks,
                        &quick_mix,
                        cancel,
                    )
                    .await?;
                (None, Plan::Home(Box::new(home)))
            }
            Route::Search => {
                let results = crate::source::search::search(
                    self,
                    selected,
                    options.search_mode,
                    &options.filter,
                    cancel,
                )
                .await?;
                (None, Plan::Search(Box::new(results)))
            }
            // The Radio page reads `stations::page`; it has no rows of the Catalog.
            Route::Radio => (None, Plan::Missing),
        };
        Ok((header, plan, None))
    }
}

/// Reads `plan` into `view`: its orders, then one statement for its header and seed window.
/// A gone or empty collection reads as missing.
async fn read(
    mut view: View,
    plan: Plan,
    header: Option<HeaderKey>,
    seed: RouteSeedWindow,
    cancel: &ReadCancellation,
) -> LibraryResult<Opened> {
    let catalog = Arc::clone(&view.owner.shared.catalog);
    // A random start keeps past processes' reads apart; 53 bits keep it a JavaScript number.
    static READS: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(random_u64() >> 11));
    view.read = (view.options.read).unwrap_or_else(|| READS.fetch_add(1, Ordering::Relaxed));
    let named = header.is_some();
    view.header = header.or(view.header);
    let (header, first, rows, sections) = match plan {
        Plan::Rows(read) => {
            let order = catalog.order(&read, cancel).await?;
            let range = seed.range(order.len());
            let fetched = catalog
                .fetch(
                    Fetch {
                        rows: Some((&order, range.clone())),
                        header,
                        art: view.art,
                        ..Fetch::default()
                    },
                    cancel,
                )
                .await?;
            let discs = match &read {
                Read::Members(MemberRead {
                    collection: Collection::Album(_),
                    ..
                }) => catalog.disc_sections(&order),
                _ => Vec::new(),
            };
            view.body = Body::Rows { order, discs, read };
            (fetched.header, range.start, fetched.rows, None)
        }
        Plan::Releases {
            read,
            sections,
            kept,
            videos,
        } => {
            let mut unfiltered = read.clone();
            unfiltered.filter.clear();
            if let ListKind::ArtistAlbums { filters, .. } = &mut unfiltered.kind {
                *filters = None;
            }
            let source_counts = catalog
                .order(&Read::List(unfiltered), cancel)
                .await?
                .release_counts()
                .unwrap_or_default();
            let filtered = match &read.kind {
                ListKind::ArtistAlbums {
                    filters: Some(filters),
                    ..
                } => filters.iter().any(|filter| !filter.trim().is_empty()),
                _ => !read.filter.trim().is_empty(),
            };
            let order = catalog.order(&Read::List(read.clone()), cancel).await?;
            let counts = if filtered {
                order.release_counts().unwrap_or_default()
            } else {
                source_counts
            };
            let range = seed.range(counts.iter().sum());
            let mut section_orders = None;
            if let Some(sections) = &sections {
                let mut orders = Vec::with_capacity(sections.len());
                for read in sections.iter() {
                    orders.push(catalog.order(&Read::Members(read.clone()), cancel).await?);
                }
                section_orders = Some(orders);
            }
            let fetched = catalog
                .fetch(
                    Fetch {
                        rows: Some((&order, range.clone())),
                        sections: std::array::from_fn(|index| {
                            let order = section_orders.as_ref()?.get(index)?;
                            Some((order, RouteSeedWindow::top().range(order.len())))
                        }),
                        header,
                        art: view.art,
                    },
                    cancel,
                )
                .await?;
            // The header counts the artist's videos with their tracks; they show where videos do.
            let videos = videos.unwrap_or(match &fetched.header {
                Some(library::Header::Artist(artist)) if view.settings.playback.show_video => {
                    artist.row.summary.video_count.max(0) as usize
                }
                _ => 0,
            });
            view.body = Body::Releases {
                read,
                counts,
                source_counts,
                sections: match (sections, &section_orders) {
                    (Some(sections), Some(orders)) => {
                        let mut orders = orders.iter().map(library::Order::len);
                        Box::new(
                            sections.map(|read| Some((read, orders.next().unwrap_or_default()))),
                        )
                    }
                    _ => kept,
                },
                videos,
            };
            (
                fetched.header,
                range.start,
                fetched.rows,
                section_orders.is_some().then_some(fetched.sections),
            )
        }
        Plan::Folders { projection, tracks } => {
            let folders = match &projection {
                FolderProjection::Live { .. } => None,
                FolderProjection::Cached(parent) => Some(FolderRead {
                    source: view
                        .selected
                        .as_ref()
                        .map(|selected| selected.source_key)
                        .ok_or_else(|| LibraryError::InvalidRequest("No source selected".into()))?,
                    parent: *parent,
                    filter: tracks.filter.clone(),
                    descending: tracks.descending,
                    here: tracks.filters.here,
                }),
            };
            let folder_len = match &folders {
                Some(folders) => catalog
                    .order(&Read::Folders(folders.clone()), cancel)
                    .await?
                    .len(),
                None => projection
                    .live_folders(&tracks.filter, tracks.descending)
                    .count(),
            };
            let track_len = catalog
                .order(&Read::Members(tracks.clone()), cancel)
                .await?
                .len();
            view.body = Body::Folders {
                projection,
                folders,
                folder_len,
                tracks,
                track_len,
            };
            let range = seed.range(folder_len + track_len);
            let rows = view.rows(range.clone(), cancel).await?;
            (None, range.start, rows, None)
        }
        Plan::Home(home) => {
            view.body = Body::Home(home);
            (None, 0, Vec::new(), None)
        }
        Plan::Search(results) => {
            view.body = Body::Search(Box::new(Search {
                results: parking_lot::Mutex::new(*results),
                asking: Default::default(),
            }));
            (None, 0, Vec::new(), None)
        }
        Plan::Missing => (None, 0, Vec::new(), None),
    };
    // A page with no Store row shows the header it built.
    let header = header.or_else(|| view.built.clone());
    let found = match &header {
        Some(Header::Tag(tag)) => tag.summary.track_count > 0,
        Some(Header::Album(album)) => album.row.summary.track_count > 0,
        Some(_) => true,
        None => !named,
    };
    if !found {
        view.body = Body::Missing;
        return Ok(Opened {
            view: Arc::new(view),
            header: None,
            first: 0,
            rows: Vec::new(),
            sections,
        });
    }
    // A smart playlist keeps the members it opened with when the page reads again; the Smart
    // Playlists list counts as of each read.
    if let Body::Rows {
        read:
            Read::Members(MemberRead {
                collection: Collection::Smart { now, .. },
                ..
            }),
        ..
    } = &view.body
    {
        // Opening a pinned one reads the pins again, whose totals time moves without a change.
        if view.options.smart_opened.replace(*now).is_none()
            && let Some(Header::Smart(summary)) = &header
            && (view.owner.shared.settings.load().ui.sidebar.pins).contains(&summary.pin())
        {
            view.owner.notice(crate::source::feed::Notice::Pins);
        }
    }
    Ok(Opened {
        view: Arc::new(view),
        header,
        first,
        rows,
        sections,
    })
}

impl View {
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// The source owner it reads from.
    pub fn owner(&self) -> &SourceOwner {
        &self.owner
    }

    pub fn selected(&self) -> Option<&SelectedLibrary> {
        self.selected.as_ref()
    }

    pub fn options(&self) -> &OpenOptions {
        &self.options
    }

    /// This read's identity, which [`OpenOptions::read`] continues.
    pub fn read(&self) -> u64 {
        self.read
    }

    /// Whether this view lists what `previous` listed: read again for a committed change,
    /// not for another search, filter, order or list setting.
    pub fn same_list(&self, previous: &View) -> bool {
        self.route == previous.route
            && self.options == previous.options
            && previous.settings_reread(&self.settings).is_none()
    }

    /// The context id a play of this page carries, in the order it reads, tied to this read.
    pub fn play_context(&self) -> String {
        self.with_read(self.context_id())
    }

    /// Where the track `key`, playing from `context` at its rank there, shows among the rows:
    /// at that rank when it plays from this page and is still there, at its entry for a play
    /// of the whole playlist, else at its first row. None where it is not listed.
    pub fn playing_position(
        &self,
        key: library::TrackKey,
        context: Option<(&str, usize)>,
    ) -> Option<usize> {
        let from_page = context
            .filter(|(context, _)| {
                context
                    .split_once("|result=")
                    .is_some_and(|(page, _)| page == self.context_id())
            })
            .map(|(_, rank)| self.folder_len().unwrap_or(0) + rank);
        let Body::Rows { order, .. } = &self.body else {
            return from_page;
        };
        if let Some(rank) = from_page.filter(|rank| order.track_at(*rank) == Some(key)) {
            return Some(rank);
        }
        let entry = context
            .filter(|(context, _)| {
                matches!(self.route, Route::PlaylistDetail(_))
                    && *context == context_base(&self.route)
            })
            .map(|(_, rank)| rank as u32);
        order.track_position(key, entry)
    }

    /// `context` tied to this read, as `|result=`.
    pub fn with_read(&self, context: String) -> String {
        format!("{context}|result={}", self.read)
    }

    /// The context id a play of an artist page's track `section` carries, in their order.
    pub fn section_context_id(&self, section: ArtistTrackSection) -> Option<String> {
        let read = self.section_read(section)?;
        let album_artist = matches!(self.route, Route::AlbumArtistDetail(_));
        let uri = match &self.route {
            Route::ArtistDetail(uri) | Route::AlbumArtistDetail(uri) => uri.clone(),
            _ => return None,
        };
        Some(format!(
            "{}|{}|query={}|sort={:?}|descending={}",
            crate::collection_context::CollectionTarget::Artist {
                id: uri,
                album_artist,
            }
            .context_id(),
            match section {
                ArtistTrackSection::Favorites => "favorites",
                ArtistTrackSection::Other => "other",
            },
            read.filter,
            read.sort,
            read.descending,
        ))
    }

    /// The context id a play of this page carries, in the order it reads.
    pub fn context_id(&self) -> String {
        let (sort, descending, _) = read_order(&self.route, &self.options, &self.settings);
        context_id(
            &self.route,
            self.selected.as_ref(),
            &self.options,
            sort,
            descending,
        )
    }

    /// The order it reads in: the field and whether it is descending.
    pub fn order(&self) -> (LibraryField, bool) {
        let (sort, descending, _) = read_order(&self.route, &self.options, &self.settings);
        (sort, descending)
    }

    /// Whether it reads the same in `selected` as in the library it opened in.
    pub fn reads_same_in(&self, selected: Option<&SelectedLibrary>) -> bool {
        Scope::of(&self.route).same(self.selected.as_ref(), selected)
    }

    /// What a committed change means for this page now that the client shows `current`, the
    /// selection it passes: the runtime's on GTK and Android, the page's own on the web. A page
    /// that reads another source or music folder in it opens again. Favorites, ratings and
    /// downloads read it again only where they order or filter its rows; the rows and header
    /// that show them show them through [`crate::shown::ShownChanges`].
    pub fn refresh(&self, current: Option<&SelectedLibrary>, changed: &Changed) -> Refresh {
        let refresh = changes(
            &self.owner,
            &self.route,
            self.selected.as_ref(),
            current,
            &self.options,
            changed,
        );
        // Plays change Home only where it shows Rufin's own play blocks.
        if changed.listened && matches!(&self.body, Body::Home(home) if home.reads_plays) {
            return refresh.max(Refresh::Reread);
        }
        // A missing page has nothing to read again; it opens again.
        if matches!(self.body, Body::Missing) && refresh == Refresh::Reread {
            return Refresh::Reopen;
        }
        if !changed.items.is_empty() && self.states_reorder() {
            return refresh.max(Refresh::Reread);
        }
        // A download changes what a page shows while it shows only what plays here.
        if !changed.downloads.is_empty()
            && (here(self.selected.as_ref())
                || self.members().is_some_and(|read| read.filters.downloaded))
        {
            return refresh.max(Refresh::Reread);
        }
        refresh
    }

    /// When and in which music folder its rows count their totals and downloads: smart
    /// playlists as of when the Smart Playlists list was read, or the Smart Playlist page
    /// opened; every row in the music folder the page reads.
    pub(crate) fn counted(&self) -> (Option<i64>, Option<library::FolderKey>) {
        let now = match &self.body {
            Body::Rows {
                read:
                    Read::List(ListRead {
                        kind: ListKind::SmartPlaylists { now },
                        ..
                    }),
                ..
            } => Some(*now),
            _ => self.options.smart_opened,
        };
        (now, self.music_folder())
    }

    /// What playing the page whole queues, as its header Play does: everything it lists in
    /// its order and filter, from a random track when shuffle is on; an artist page plays the
    /// artist's tracks. None when it lists no tracks of its own.
    pub fn play_all(&self, placement: QueuePlacement, shuffled: bool) -> Option<PlayRequest> {
        let selection = match &self.body {
            Body::Releases { read, .. } => {
                artist_tracks(&self.route, read, &self.settings)?.selection()
            }
            _ => self.selection()?,
        };
        Some(play_whole(
            selection,
            self.play_context().into(),
            placement,
            shuffled,
        ))
    }

    /// What playing the page from its track `key`, its row at `index`, queues; `entry` names a
    /// playlist entry, and a folder's child folders come before its tracks. Play Next and Play Later queue only that track, and so does a
    /// track on Home or Search, which list rows outside a page.
    pub fn play_track(
        &self,
        key: library::TrackKey,
        entry: Option<library::PlaylistEntryKey>,
        index: usize,
        placement: QueuePlacement,
        shuffled: bool,
    ) -> Option<PlayRequest> {
        let page = self
            .members()
            .filter(|_| matches!(placement, QueuePlacement::Replace { .. }));
        let Some(page) = page else {
            return Some(PlayRequest::track(key, placement).shuffled(shuffled));
        };
        let index = index.saturating_sub(self.folder_len().unwrap_or(0));
        Some(
            PlayRequest::captured(page.clone().selection(), index, placement, false)
                .with_context(self.play_context().into())
                .with_anchor(key, entry)
                .shuffled(shuffled),
        )
    }

    /// What playing track `key` at `index` in an artist page's track `section` queues, as
    /// [`View::play_track`] does for the page's tracks. None when the page shows no such
    /// section.
    pub fn play_section_track(
        &self,
        section: ArtistTrackSection,
        key: library::TrackKey,
        index: usize,
        placement: QueuePlacement,
        shuffled: bool,
    ) -> Option<PlayRequest> {
        let read = self.section_read(section)?;
        if !matches!(placement, QueuePlacement::Replace { .. }) {
            return Some(PlayRequest::track(key, placement));
        }
        self.section_context_id(section).map(|context| {
            PlayRequest::captured(read.clone().selection(), index, placement, false)
                .with_context(self.with_read(context).into())
                .with_anchor(key, None)
                .shuffled(shuffled)
        })
    }

    /// What activating `row`, shown at `index` on this page, queues, by the one rule
    /// (decisions.md, "What a row plays is one rule", 2026-11-06): a track plays the page from
    /// it ([`View::play_track`]), a track of the Albums list in Detail layout its album from it,
    /// and any other row what [`View::row_target`] gives. The row's track and playlist entry
    /// anchor the play, so a row that moved since it showed still plays. None when it plays
    /// nothing.
    pub async fn play(
        &self,
        row: &Row,
        index: usize,
        placement: QueuePlacement,
        shuffled: bool,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Option<PlayRequest>> {
        Ok(match row {
            Row::Track(track) => self.play_track(
                track.track_key,
                track.entry.as_ref().map(|entry| entry.key),
                index,
                placement,
                shuffled,
            ),
            Row::AlbumTrack { track, .. } => self.play_album_track(track, placement, shuffled),
            row => match self.row_target(row) {
                Some(target) => Some(
                    (self.owner)
                        .play_target(&target, self.selected.as_ref(), placement, shuffled, cancel)
                        .await?,
                ),
                None => None,
            },
        })
    }

    /// The page `row` of this page opens: a child folder the folder it names under this one,
    /// a Home entry what [`Route::of_home_row`] gives, any other row what [`Route::of_row`]
    /// gives.
    pub fn row_route(&self, row: &Row) -> Option<Route> {
        match (row, &self.route) {
            (Row::Folder(folder), Route::Folders { path }) => {
                let mut path = path.clone();
                path.push(crate::route::FolderPathItem {
                    id: folder.object_id.clone(),
                    name: folder.name.clone(),
                });
                Some(Route::Folders { path })
            }
            (row, Route::Home) => Route::of_home_row(row),
            _ => Route::of_row(row),
        }
    }

    /// What `row` of this page plays outside the page's order, as its menu, card and drag
    /// take it: a child folder plays the folder it opens (decisions.md, "Round nine
    /// follow-ups"), any other row what [`PlayTarget::of_row`] gives.
    pub fn row_target(&self, row: &Row) -> Option<PlayTarget> {
        match row {
            Row::Folder(_) => self.row_route(row).map(PlayTarget::Route),
            row => PlayTarget::of_row(row),
        }
    }

    /// What playing a track of the Albums list in Detail layout queues: its album from it.
    fn play_album_track(
        &self,
        track: &library::TrackRow,
        placement: QueuePlacement,
        shuffled: bool,
    ) -> Option<PlayRequest> {
        if !matches!(placement, QueuePlacement::Replace { .. }) {
            return Some(PlayRequest::track(track.track_key, placement));
        }
        let route = Route::AlbumDetail(track.links.album_media_uri.clone()?);
        let read = self.page_members(&route, Collection::Album(track.links.album_key?));
        let context = context_id(
            &route,
            self.selected.as_ref(),
            &OpenOptions::default(),
            read.sort?,
            read.descending,
        );
        Some(
            PlayRequest::captured(read.selection(), 0, placement, false)
                .with_context(self.with_read(context).into())
                .with_anchor(track.track_key, None)
                .shuffled(shuffled),
        )
    }

    /// What the page of `collection` on `route` lists unfiltered, in its saved order and this
    /// page's music folder: the read its card Play queues.
    fn page_members(&self, route: &Route, collection: Collection) -> MemberRead {
        member_read(
            route,
            self.music_folder(),
            here(self.selected.as_ref()),
            &OpenOptions::default(),
            &self.settings,
            collection,
        )
    }

    /// The music folder selected when it opened.
    fn music_folder(&self) -> Option<library::FolderKey> {
        self.selected
            .as_ref()
            .and_then(|selected| selected.music_folder_key)
    }

    /// Whether the page offers a letter index: it lists by a name its letter sections follow.
    pub fn has_letter_sections(&self) -> bool {
        letter_order(&self.route, self.order().0)
            && match &self.body {
                Body::Rows {
                    read: Read::AlbumTracks(_),
                    ..
                }
                | Body::Releases { .. }
                | Body::Home(_)
                | Body::Search(..)
                | Body::Missing => false,
                Body::Rows { .. } | Body::Folders { .. } => true,
            }
    }

    /// How many rows it lists; folders count their child folders and then their tracks.
    pub fn len(&self) -> usize {
        match &self.body {
            Body::Rows { order, .. } => order.len(),
            Body::Releases { counts, .. } => counts.iter().sum(),
            Body::Folders {
                folder_len,
                track_len,
                ..
            } => folder_len + track_len,
            Body::Home(_) | Body::Search(..) | Body::Missing => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the collection the route names is gone or empty.
    pub fn is_missing(&self) -> bool {
        matches!(self.body, Body::Missing)
    }

    /// How Home shows its blocks, as the page was read.
    pub fn home_settings(&self) -> &HomeSettings {
        &self.settings.application.home
    }

    /// Home's sections as clients show them, from the blocks and filter it opened with.
    pub fn home_sections(&self) -> Option<Vec<HomeSection>> {
        let Body::Home(home) = &self.body else {
            return None;
        };
        Some(home_sections(
            home,
            &self.settings.application.home_blocks,
            &self.settings.application.home,
            &self.settings.application.quick_mix,
            &self.options.filter,
        ))
    }

    /// The sections a Search page shows, in their order; none for another page.
    pub fn search_sections(&self) -> Vec<library::SearchSection> {
        match &self.body {
            Body::Search(search) => search.results().sections.clone(),
            _ => Vec::new(),
        }
    }

    /// How many results of `section` a search found so far, and whether its server may hold
    /// more: a read of rows past them asks for the next page.
    pub fn search_len(&self, section: library::SearchSection) -> (usize, bool) {
        let Body::Search(search) = &self.body else {
            return (0, false);
        };
        let results = search.results();
        let server = library::SearchSection::SERVER
            .iter()
            .position(|served| *served == section);
        (
            results.found.keys[section.index()].len(),
            results
                .next
                .zip(server)
                .is_some_and(|(next, kind)| next[kind].is_some()),
        )
    }

    /// The keys of search results `range` of `section`, after reading the server's next pages
    /// the range reaches into.
    async fn search_keys(
        &self,
        search: &Search,
        section: library::SearchSection,
        range: &Range<usize>,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Vec<i64>> {
        let index = section.index();
        let kind = library::SearchSection::SERVER
            .iter()
            .position(|served| *served == section);
        let selected = Scope::of(&self.route).apply(self.selected.as_ref());
        while let (Some(selected), Some(kind), (len, true)) =
            (&selected, kind, self.search_len(section))
            && range.end > len
        {
            let _asking = search.asking.lock().await;
            // Another read asked for this page meanwhile.
            let Some(offset) = search.results().next.and_then(|next| next[kind]) else {
                break;
            };
            if self.search_len(section).0 != len {
                continue;
            }
            let mut offsets = [None; 3];
            offsets[kind] = Some(offset);
            let page = crate::source::search::server_page(
                &self.owner,
                selected,
                &self.options.filter,
                offsets,
                cancel,
            )
            .await?;
            // The results end where the server gives no more, also when it does not answer.
            let page = match page {
                Some(Ok(page)) => page,
                Some(Err(error)) => {
                    tracing::warn!(%error, "the server did not give more search results");
                    Default::default()
                }
                None => Default::default(),
            };
            let mut results = search.results();
            let keys = &mut results.found.keys[index];
            let held = keys
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>();
            keys.extend((page.keys[kind].iter()).filter(|key| !held.contains(key)));
            // A page with nothing new is the last one.
            let more = page.more[kind] && keys.len() > held.len();
            if let Some(next) = &mut results.next {
                next[kind] = more.then_some(offset + library::SEARCH_PAGE);
            }
        }
        let results = search.results();
        let keys = &results.found.keys[index];
        let end = range.end.min(keys.len());
        Ok(keys[range.start.min(end)..end].to_vec())
    }

    /// Search results `range` of `section`, at most 256, best first, each track with the
    /// excerpt of its lyrics a lyrics search matched. The rows end where the results do: a
    /// range past the ones found so far asks the server for its next page. Stations have no
    /// library rows: [`View::search_stations`] reads them.
    pub async fn search_rows(
        &self,
        section: library::SearchSection,
        range: Range<usize>,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Vec<(Row, Option<library::LyricsSnippet>)>> {
        let Body::Search(search) = &self.body else {
            return Ok(Vec::new());
        };
        let keys = self.search_keys(search, section, &range, cancel).await?;
        let lyrics = (search.results().found.lyrics.clone())
            .filter(|_| section == library::SearchSection::Tracks);
        let catalog = self.catalog();
        let rows = catalog
            .search_rows(section, &keys, self.music_folder(), self.art, cancel)
            .await?;
        let mut excerpts = match &lyrics {
            Some(found) => keys
                .iter()
                .copied()
                .zip(catalog.lyrics_excerpts(found, &keys, cancel).await?)
                .collect::<std::collections::BTreeMap<_, _>>(),
            None => Default::default(),
        };
        Ok(rows
            .into_iter()
            .map(|row| {
                let excerpt = match &row {
                    Row::Track(track) => excerpts.remove(&track.track_key.raw()).flatten(),
                    _ => None,
                };
                (row, excerpt)
            })
            .collect())
    }

    /// The stations among search results `range`, best first, as the Radio page shows them.
    pub async fn search_stations(
        &self,
        range: Range<usize>,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Vec<crate::stations::Station>> {
        let Body::Search(search) = &self.body else {
            return Ok(Vec::new());
        };
        let keys =
            (self.search_keys(search, library::SearchSection::Stations, &range, cancel)).await?;
        crate::stations::found(&self.owner, &keys).await
    }

    /// What plugins found among search results `range`, in the order they are listed.
    pub fn search_found(&self, range: Range<usize>) -> Vec<crate::plugins::PluginFound> {
        let Body::Search(search) = &self.body else {
            return Vec::new();
        };
        let results = search.results();
        let end = range.end.min(results.plugins.len());
        results.plugins[range.start.min(end)..end].to_vec()
    }

    /// How many child folders come before a folder's tracks.
    pub fn folder_len(&self) -> Option<usize> {
        match &self.body {
            Body::Folders { folder_len, .. } => Some(*folder_len),
            _ => None,
        }
    }

    /// Rows `range`, at most 256, 128 of an artist's releases. Folders give child folder rows,
    /// then track rows.
    pub async fn rows(
        &self,
        range: Range<usize>,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Vec<Row>> {
        let catalog = self.catalog();
        match &self.body {
            Body::Rows { read, .. } => {
                let order = catalog.order(read, cancel).await?;
                catalog.rows(&order, range, self.art, cancel).await
            }
            Body::Releases { read, .. } => {
                let order = catalog.order(&Read::List(read.clone()), cancel).await?;
                catalog.rows(&order, range, self.art, cancel).await
            }
            Body::Folders {
                projection,
                folders,
                folder_len,
                tracks,
                ..
            } => {
                let mut rows = Vec::new();
                if range.start < *folder_len {
                    let end = range.end.min(*folder_len);
                    match folders {
                        Some(folders) => {
                            let order = catalog
                                .order(&Read::Folders(folders.clone()), cancel)
                                .await?;
                            rows = catalog
                                .rows(&order, range.start..end, self.art, cancel)
                                .await?;
                        }
                        None => rows.extend(
                            projection
                                .live_folders(&tracks.filter, tracks.descending)
                                .skip(range.start)
                                .take(end - range.start)
                                .map(|folder| {
                                    Row::Folder(FolderRow {
                                        folder_key: None,
                                        object_id: folder.object_id.clone(),
                                        name: folder.name.clone(),
                                        summary: Default::default(),
                                        artwork_binding: None,
                                    })
                                }),
                        ),
                    }
                }
                if range.end > *folder_len {
                    let order = catalog
                        .order(&Read::Members(tracks.clone()), cancel)
                        .await?;
                    let start = range.start.max(*folder_len) - folder_len;
                    rows.extend(
                        catalog
                            .rows(&order, start..range.end - folder_len, self.art, cancel)
                            .await?,
                    );
                }
                Ok(rows)
            }
            Body::Home(_) | Body::Search(..) | Body::Missing => Ok(Vec::new()),
        }
    }

    /// An artist page's track `section`, rows `range`.
    pub async fn section_rows(
        &self,
        section: ArtistTrackSection,
        range: Range<usize>,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Vec<Row>> {
        let Some(read) = self.section_read(section) else {
            return Ok(Vec::new());
        };
        let catalog = self.catalog();
        let order = catalog.order(&Read::Members(read.clone()), cancel).await?;
        catalog.rows(&order, range, self.art, cancel).await
    }

    /// The member read behind an artist page's track `section`, for selections and plays.
    pub fn section_read(&self, section: ArtistTrackSection) -> Option<&MemberRead> {
        match &self.body {
            Body::Releases { sections, .. } => {
                sections[section.index()].as_ref().map(|(read, _)| read)
            }
            _ => None,
        }
    }

    /// The list an artist page's videos button opens, the artist's tracks that have a video,
    /// and how many there are. None for an artist without one.
    pub fn artist_videos(&self) -> Option<ArtistVideos> {
        let Body::Releases {
            videos: count @ 1..,
            ..
        } = &self.body
        else {
            return None;
        };
        let route = match &self.route {
            Route::ArtistDetail(uri) => Route::ArtistTracks(uri.clone()),
            Route::AlbumArtistDetail(uri) => Route::AlbumArtistTracks(uri.clone()),
            _ => return None,
        };
        Some(ArtistVideos {
            list: crate::saved::SavedList {
                source_id: self.selected.as_ref()?.source_id.clone(),
                route,
                category: CollectionCategory::default(),
                filters: crate::filters::ListFilters {
                    videos: true,
                    ..Default::default()
                },
            },
            count: *count as u64,
        })
    }

    /// How many tracks an artist page's track `section` lists.
    pub fn section_len(&self, section: ArtistTrackSection) -> Option<usize> {
        match &self.body {
            Body::Releases { sections, .. } => {
                sections[section.index()].as_ref().map(|(_, len)| *len)
            }
            _ => None,
        }
    }

    /// Letter-index positions, for pages listed by name.
    pub async fn sections(&self, cancel: &ReadCancellation) -> LibraryResult<Vec<ScrollSection>> {
        let catalog = self.catalog();
        Ok(match &self.body {
            Body::Folders {
                projection,
                folders,
                folder_len,
                tracks,
                ..
            } => {
                let mut sections = match folders {
                    Some(folders) => catalog.sections(
                        &catalog
                            .order(&Read::Folders(folders.clone()), cancel)
                            .await?,
                    ),
                    None => {
                        catalog
                            .ordered_name_sections(
                                projection
                                    .live_folders(&tracks.filter, tracks.descending)
                                    .map(|folder| folder.name.as_str()),
                                cancel,
                            )
                            .await?
                    }
                };
                let order = catalog
                    .order(&Read::Members(tracks.clone()), cancel)
                    .await?;
                for mut section in catalog.sections(&order) {
                    section.index += *folder_len as u64;
                    if let Some(existing) = sections
                        .iter_mut()
                        .find(|existing| existing.title == section.title)
                    {
                        existing.index = existing.index.min(section.index);
                    } else {
                        sections.push(section);
                    }
                }
                sections.sort_by_key(|section| section.index);
                sections
            }
            _ if self.route == Route::History => Vec::new(),
            Body::Rows {
                read: Read::AlbumTracks(_),
                ..
            } => Vec::new(),
            Body::Rows { read, .. } => catalog.sections(&catalog.order(read, cancel).await?),
            _ => Vec::new(),
        })
    }

    /// Where each disc of an album page starts, when it has several.
    pub fn disc_sections(&self) -> &[(u32, i64)] {
        match &self.body {
            Body::Rows { discs, .. } => discs,
            _ => &[],
        }
    }

    /// An artist page's albums per release group: filtered, then unfiltered.
    pub fn release_counts(
        &self,
    ) -> Option<(
        [usize; library::ARTIST_RELEASE_GROUPS],
        [usize; library::ARTIST_RELEASE_GROUPS],
    )> {
        match &self.body {
            Body::Releases {
                counts,
                source_counts,
                ..
            } => Some((*counts, *source_counts)),
            _ => None,
        }
    }

    /// Where each album of the Albums list in Detail layout starts.
    pub fn album_spans(&self) -> Option<&Arc<[AlbumSpan]>> {
        match &self.body {
            Body::Rows { order, .. } => order.album_spans(),
            _ => None,
        }
    }

    /// The member read behind a track page, for selections and plays.
    pub fn members(&self) -> Option<&MemberRead> {
        match &self.body {
            Body::Rows {
                read: Read::Members(read),
                ..
            } => Some(read),
            Body::Folders { tracks, .. } => Some(tracks),
            _ => None,
        }
    }

    /// The list read behind a page of collections, for selections of its rows.
    pub fn list(&self) -> Option<&ListRead> {
        match &self.body {
            Body::Rows {
                read: Read::List(read) | Read::AlbumTracks(read),
                ..
            }
            | Body::Releases { read, .. } => Some(read),
            _ => None,
        }
    }

    /// Everything the page lists, in the order and filter it shows, for playing or queueing it
    /// whole.
    pub fn selection(&self) -> Option<MemberSelection> {
        if let Some(read) = self.members() {
            return Some(read.clone().selection());
        }
        self.list()
            .map(|read| rows_selection(read.clone(), None, &self.settings, SelectionScope::Page))
    }

    /// What `current` settings make the page read again: the settings its order, rows and
    /// home blocks were read with.
    pub fn settings_reread(&self, current: &Settings) -> Option<Reread> {
        let lists = |key| (self.settings.library_list(key), current.library_list(key));
        let order = |key| {
            let (read, current) = lists(key);
            read.sort_key != current.sort_key || read.descending != current.descending
        };
        let key = library_list_key(&self.route, self.options.category);
        let changed = match &self.body {
            Body::Rows { .. } | Body::Folders { .. } => {
                let (read, current) = lists(key);
                order(key)
                    || uses_activity(&self.route, &self.options, &read)
                        != uses_activity(&self.route, &self.options, &current)
                    || key == LibraryListKey::Albums
                        && (read.layout == LibraryLayout::Detail)
                            != (current.layout == LibraryLayout::Detail)
            }
            Body::Home(_) => {
                self.settings.application.home_blocks != current.application.home_blocks
                    || self.settings.application.home != current.application.home
                    || self.settings.application.quick_mix != current.application.quick_mix
            }
            // Search lists its results best first, whatever its lists sort by.
            Body::Search(..) => false,
            _ if matches!(
                self.route,
                Route::ArtistDetail(_) | Route::AlbumArtistDetail(_)
            ) =>
            {
                if order(LibraryListKey::ArtistTracks) {
                    return Some(Reread::Page);
                }
                return order(LibraryListKey::ArtistAlbums).then_some(Reread::Releases);
            }
            _ => order(key),
        };
        changed.then_some(Reread::Page)
    }

    /// Whether a favorite or rating change can move or drop rows: the page lists only favorites
    /// or sorts by favorites or ratings. Other pages patch the shown values into their rows.
    pub fn states_reorder(&self) -> bool {
        let orders = |field: LibraryField| {
            matches!(field, LibraryField::Favorite | LibraryField::UserRating)
        };
        match &self.body {
            Body::Rows {
                read: Read::Members(read),
                ..
            }
            | Body::Folders { tracks: read, .. } => {
                read.filters.favorites
                    || read.filters.rating.is_some()
                    || orders(read.effective_sort())
            }
            // Favorites and ratings change a smart playlist's members, and an artist page's
            // favorite tracks.
            Body::Rows {
                read: Read::List(read) | Read::AlbumTracks(read),
                ..
            } => {
                read.filters.favorites
                    || read.filters.rating.is_some()
                    || orders(read.sort)
                    || matches!(read.kind, ListKind::SmartPlaylists { .. })
            }
            Body::Releases { read, sections, .. } => {
                read.filters.favorites
                    || orders(read.sort)
                    || sections
                        .iter()
                        .flatten()
                        .any(|(read, _)| read.filters.favorites || orders(read.effective_sort()))
            }
            _ => false,
        }
    }

    /// Reads the page again with `options` and current settings. A server's folder keeps the
    /// folders it opened with, so new child folders show when the route opens again; a file
    /// source's folder lists them again. Album, artist track, genre
    /// and mood pages read their rows and header again, so a collection that is gone reads as
    /// missing; Discography keeps its header.
    pub async fn reread(
        &self,
        options: OpenOptions,
        seed: RouteSeedWindow,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Opened> {
        // A Smart Playlist page keeps the members it opened with.
        let options = OpenOptions {
            smart_opened: options.smart_opened.or(self.options.smart_opened),
            ..options
        };
        let settings = self.owner.shared.settings.committed();
        match (&self.body, &self.selected) {
            (Body::Folders { projection, .. }, Some(selected)) => {
                // A file source's folders are listed from the Store, where a folder added
                // to the library or found by a scan since shows; a server is asked once.
                let listed = self
                    .owner
                    .configuration(&selected.source_id)
                    .is_some_and(|source| source.is(library::SourceKind::file_library));
                let projection = match &self.route {
                    Route::Folders { path } if listed => {
                        crate::source::folders::resolve_folder(
                            &self.owner,
                            self.catalog(),
                            selected,
                            path.last().map(|item| item.id.as_str()),
                            cancel,
                        )
                        .await?
                    }
                    _ => projection.clone(),
                };
                let tracks = folder_tracks(&self.route, selected, &projection, &options, &settings);
                let plan = Plan::Folders { projection, tracks };
                read(self.again(options, settings), plan, None, seed, cancel).await
            }
            (
                Body::Rows {
                    read: Read::Members(members),
                    ..
                },
                _,
            ) if matches!(
                self.route,
                Route::AlbumDetail(_)
                    | Route::ArtistTracks(_)
                    | Route::AlbumArtistTracks(_)
                    | Route::ArtistFavoriteTracks(_)
                    | Route::AlbumArtistFavoriteTracks(_)
                    | Route::ArtistOtherTracks(_)
                    | Route::AlbumArtistOtherTracks(_)
                    | Route::GenreDetail(_)
                    | Route::MoodDetail(_)
                    // A Quick mix page keeps the tracks it opened with.
                    | Route::QuickMix(_)
            ) =>
            {
                let members = member_read(
                    &self.route,
                    self.music_folder(),
                    here(self.selected.as_ref()),
                    &options,
                    &settings,
                    members.collection.clone(),
                );
                let plan = Plan::Rows(Read::Members(members));
                read(
                    self.again(options, settings),
                    plan,
                    self.header,
                    seed,
                    cancel,
                )
                .await
            }
            // The results stay whose they are until the query changes: the ones its server
            // found keep the server's set and order, less what the Catalog no longer holds;
            // the Catalog matches its own again.
            (Body::Search(search), _) if options == self.options => {
                let results = search.results().clone();
                let results = crate::source::search::again(
                    &self.owner,
                    Scope::of(&self.route)
                        .apply(self.selected.as_ref())
                        .as_ref(),
                    options.search_mode,
                    &options.filter,
                    &results,
                    cancel,
                )
                .await?;
                let plan = Plan::Search(Box::new(results));
                read(self.again(options, settings), plan, None, seed, cancel).await
            }
            (Body::Releases { .. }, _)
                if matches!(
                    self.route,
                    Route::ArtistDiscography(_) | Route::AlbumArtistDiscography(_)
                ) =>
            {
                self.releases(options, settings, seed, cancel).await
            }
            _ => {
                self.owner
                    .open(
                        self.route.clone(),
                        self.selected.clone(),
                        options,
                        seed,
                        self.art,
                        cancel,
                    )
                    .await
            }
        }
    }

    /// Reads an artist page's releases again with `options` and current settings. The header
    /// and track sections are not read again; a page whose track order moved since it read
    /// reads again whole.
    pub async fn reread_releases(
        &self,
        options: OpenOptions,
        seed: RouteSeedWindow,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Opened> {
        let settings = self.owner.shared.settings.committed();
        if matches!(self.body, Body::Releases { .. })
            && self.settings_reread(&settings) != Some(Reread::Page)
        {
            return self.releases(options, settings, seed, cancel).await;
        }
        self.reread(options, seed, cancel).await
    }

    async fn releases(
        &self,
        options: OpenOptions,
        settings: crate::settings::Committed,
        seed: RouteSeedWindow,
        cancel: &ReadCancellation,
    ) -> LibraryResult<Opened> {
        let Body::Releases {
            read: releases,
            sections,
            videos,
            ..
        } = &self.body
        else {
            unreachable!("releases reread an artist page");
        };
        let releases = release_query(releases.clone(), &self.route, &options, &settings);
        read(
            self.again(options, settings),
            Plan::Releases {
                read: releases,
                sections: None,
                kept: sections.clone(),
                videos: Some(*videos),
            },
            None,
            seed,
            cancel,
        )
        .await
    }

    /// This view's route with new options and settings, before its body is read.
    fn again(&self, options: OpenOptions, settings: crate::settings::Committed) -> View {
        View {
            owner: self.owner.clone(),
            route: self.route.clone(),
            selected: self.selected.clone(),
            options,
            settings,
            art: self.art,
            header: self.header,
            built: self.built.clone(),
            body: Body::Missing,
            read: 0,
        }
    }

    fn catalog(&self) -> &Catalog {
        &self.owner.shared.catalog
    }
}

/// A Quick mix entry as Home shows it: its glyph and name.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickMixTile {
    /// Its place among the Quick mix entries, which a press plays and its page's route names.
    pub entry: u32,
    pub title: String,
    pub icon: String,
}

/// One Home section, as every client shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeSection {
    /// The showcase album, with the ones either side of it in its order.
    Showcase(Box<library::HomeShowcase>),
    /// The first Quick mix entries that match something; it has no header.
    QuickMix(Vec<QuickMixTile>),
    /// Explore, Most played, Newly added, Recently played or Recently released.
    Rows {
        block: HomeBlockKind,
        rows: HomeSectionRows,
    },
    /// A section the source's server lists.
    Provider(HomeProviderSection),
    Genres(Vec<TagRow>),
}

/// How a Home section's columns show.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HomeColumns {
    /// The rows each column stacks.
    pub rows: usize,
    /// Whether each column is one card rather than rows.
    pub cards: bool,
}

/// One row of a Home section.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeItem {
    Track(Box<HomeTrackRow>),
    Album(Box<HomeAlbumRow>),
    Artist(Box<library::ArtistRow>),
}

impl library::ShowsState for HomeItem {
    fn state(&self, change: &library::StateChange) -> Option<&library::TrackState> {
        match self {
            Self::Track(row) => row.track.state(change),
            Self::Album(row) => row.album.state(change),
            Self::Artist(row) => row.state(change),
        }
    }
    fn state_mut(&mut self, change: &library::StateChange) -> Option<&mut library::TrackState> {
        match self {
            Self::Track(row) => row.track.state_mut(change),
            Self::Album(row) => row.album.state_mut(change),
            Self::Artist(row) => row.state_mut(change),
        }
    }
    fn downloads(&self) -> Option<library::Downloads> {
        match self {
            Self::Track(row) => row.track.downloads(),
            Self::Album(row) => row.album.downloads(),
            Self::Artist(row) => row.downloads(),
        }
    }
    fn show_downloads(&mut self, read: library::Downloads) -> bool {
        match self {
            Self::Track(row) => row.track.show_downloads(read),
            Self::Album(row) => row.album.show_downloads(read),
            Self::Artist(row) => row.show_downloads(read),
        }
    }
}

impl HomeSection {
    /// The block it shows; None for the server's own sections.
    pub fn block(&self) -> Option<HomeBlockKind> {
        match self {
            Self::Showcase(_) => Some(HomeBlockKind::Showcase),
            Self::QuickMix(_) => Some(HomeBlockKind::QuickMix),
            Self::Genres(_) => Some(HomeBlockKind::Genres),
            Self::Rows { block, .. } => Some(*block),
            Self::Provider(_) => None,
        }
    }

    /// Its title as the page shows it.
    pub fn title(&self) -> String {
        use crate::settings::presentation::{home_block_title, home_provider_title};
        match self {
            Self::Showcase(_) => localization::tr(home_block_title(HomeBlockKind::Showcase)),
            Self::QuickMix(_) => localization::tr(home_block_title(HomeBlockKind::QuickMix)),
            Self::Genres(_) => localization::tr(home_block_title(HomeBlockKind::Genres)),
            Self::Rows { block, .. } => localization::tr(home_block_title(*block)),
            Self::Provider(provider) => {
                home_provider_title(&provider.section_id, provider.title.as_deref())
            }
        }
    }

    /// Its rows in the order the page shows them: tracks, albums, then artists.
    pub fn items(&self) -> Vec<HomeItem> {
        let rows = match self {
            Self::Rows { rows, .. } => rows,
            Self::Provider(provider) => &provider.rows,
            Self::Showcase(_) | Self::QuickMix(_) | Self::Genres(_) => return Vec::new(),
        };
        rows.tracks
            .iter()
            .map(|row| HomeItem::Track(Box::new(row.clone())))
            .chain(
                rows.albums
                    .iter()
                    .map(|row| HomeItem::Album(Box::new(row.clone()))),
            )
            .chain(
                rows.artists
                    .iter()
                    .map(|row| HomeItem::Artist(Box::new(row.clone()))),
            )
            .collect()
    }

    /// How its columns show under `home`: the rows each stacks, and whether they are cards
    /// rather than rows. Genres and sections that hold tracks, which lead their rows, stack two
    /// rows unless the block chooses; albums and artists are cards while a column holds one.
    pub fn columns(&self, home: &HomeSettings) -> HomeColumns {
        let lists = match self {
            Self::Rows { rows, .. } | Self::Provider(HomeProviderSection { rows, .. }) => {
                !rows.tracks.is_empty()
            }
            Self::Genres(_) => true,
            Self::Showcase(_) | Self::QuickMix(_) => false,
        };
        let rows = home
            .block(self.block())
            .rows
            .map_or(if lists { 2 } else { 1 }, usize::from);
        HomeColumns {
            rows,
            cards: !lists && rows == 1,
        }
    }
}

/// Home's sections in the order clients show them: the visible `blocks` in their order, except
/// that the showcase and Quick mix lead the server's own sections when there are any. Sections with nothing
/// to show are left out, and so are rows whose title, artist and album do not contain `filter`.
/// Each block lists as many tracks, albums and artists as `settings` gives it.
pub fn home_sections(
    home: &HomePage,
    blocks: &[HomeBlockKind],
    settings: &HomeSettings,
    quick_mix: &[crate::settings::quick_mix::QuickMixEntry],
    filter: &str,
) -> Vec<HomeSection> {
    let filter = names::folded(filter.trim());
    let shown = |text: String| names::folded(&text).contains(&filter);
    let album = |row: &HomeAlbumRow| {
        filter.is_empty() || shown(format!("{} {}", row.title, row.album.artist))
    };
    let rows = |items: usize,
                tracks: &[HomeTrackRow],
                albums: &[HomeAlbumRow],
                artists: &[library::ArtistRow]| HomeSectionRows {
        from_provider: false,
        tracks: tracks
            .iter()
            .take(items)
            .filter(|row| {
                filter.is_empty()
                    || shown(format!(
                        "{} {} · {}",
                        row.title, row.track.artist, row.track.album
                    ))
            })
            .cloned()
            .collect(),
        albums: albums
            .iter()
            .take(items)
            .filter(|row| album(row))
            .cloned()
            .collect(),
        artists: artists
            .iter()
            .take(items)
            .filter(|row| filter.is_empty() || shown(row.name.clone()))
            .cloned()
            .collect(),
    };
    let section_rows = |items: usize, section: &HomeSectionRows| HomeSectionRows {
        from_provider: section.from_provider,
        ..rows(items, &section.tracks, &section.albums, &section.artists)
    };
    let block = |block: HomeBlockKind| {
        let items = usize::from(settings.block(Some(block)).items);
        let section = match block {
            HomeBlockKind::Showcase => {
                return home
                    .showcase
                    .as_ref()
                    .filter(|showcase| album(&showcase.current))
                    .map(|showcase| HomeSection::Showcase(Box::new(showcase.clone())));
            }
            HomeBlockKind::QuickMix => {
                let tiles = home
                    .quick_mix
                    .iter()
                    .filter_map(|place| {
                        let entry = quick_mix.get(*place as usize)?;
                        let title = entry.title();
                        (filter.is_empty() || shown(title.clone())).then(|| QuickMixTile {
                            entry: *place,
                            title,
                            icon: entry.icon().to_owned(),
                        })
                    })
                    .collect::<Vec<_>>();
                return (!tiles.is_empty()).then_some(HomeSection::QuickMix(tiles));
            }
            HomeBlockKind::Genres => {
                let genres = home.genres.iter().take(items).cloned().collect::<Vec<_>>();
                return (!genres.is_empty()).then_some(HomeSection::Genres(genres));
            }
            HomeBlockKind::Explore => rows(items, &[], &home.explore, &[]),
            HomeBlockKind::MostPlayed => section_rows(items, &home.most_played),
            HomeBlockKind::NewlyAdded => section_rows(items, &home.newly_added),
            HomeBlockKind::RecentlyPlayed => section_rows(items, &home.recently_played),
            HomeBlockKind::RecentlyReleased => section_rows(items, &home.recently_released),
        };
        (!section.is_empty()).then_some(HomeSection::Rows {
            block,
            rows: section,
        })
    };
    let providers = home
        .provider_sections
        .iter()
        .map(|section| HomeProviderSection {
            section_id: section.section_id.clone(),
            title: section.title.clone(),
            rows: section_rows(usize::from(settings.block(None).items), &section.rows),
        })
        .filter(|section| !section.rows.is_empty())
        .map(HomeSection::Provider)
        .collect::<Vec<_>>();
    let mut sections = Vec::new();
    let mut blocks = blocks.iter().copied().collect::<Vec<_>>();
    if !providers.is_empty() {
        for leading in [HomeBlockKind::Showcase, HomeBlockKind::QuickMix] {
            if let Some(index) = blocks.iter().position(|block| *block == leading) {
                sections.extend(block(blocks.remove(index)));
            }
        }
        sections.extend(providers);
    }
    sections.extend(blocks.into_iter().filter_map(block));
    sections
}

/// What playing `selection` whole queues, with `context`, from a random track when shuffled.
fn play_whole(
    selection: MemberSelection,
    context: Arc<str>,
    placement: QueuePlacement,
    shuffled: bool,
) -> PlayRequest {
    PlayRequest::ordered(selection, 0, placement, true)
        .with_context(context)
        .shuffled(shuffled)
}

/// An artist page's own tracks on the releases it shows, in the Artist tracks list's saved
/// order: what the page plays and downloads whole, rather than whole albums of its releases,
/// which queue other artists of a compilation.
fn artist_tracks(route: &Route, releases: &ListRead, settings: &Settings) -> Option<MemberRead> {
    let ListKind::ArtistAlbums {
        artist,
        album_artist,
        release_class,
        filters,
    } = &releases.kind
    else {
        return None;
    };
    let page = match route {
        Route::ArtistDetail(uri)
        | Route::AlbumArtistDetail(uri)
        | Route::ArtistDiscography(uri)
        | Route::AlbumArtistDiscography(uri)
            if *album_artist =>
        {
            Route::AlbumArtistTracks(uri.clone())
        }
        Route::ArtistDetail(uri)
        | Route::AlbumArtistDetail(uri)
        | Route::ArtistDiscography(uri)
        | Route::AlbumArtistDiscography(uri) => Route::ArtistTracks(uri.clone()),
        _ => return None,
    };
    let mut read = member_read(
        &page,
        releases.folder,
        releases.filters.here,
        &OpenOptions::default(),
        settings,
        Collection::Artist {
            key: *artist,
            album_artist: *album_artist,
        },
    );
    let filtered = !releases.filter.trim().is_empty()
        || !releases.filters.is_empty()
        || release_class.is_some()
        || filters
            .as_deref()
            .is_some_and(|filters| filters.iter().any(|filter| !filter.trim().is_empty()));
    read.within = filtered.then(|| Box::new(releases.clone()));
    Some(read)
}

/// The `ranges` of a list's rows for `scope`, all of them when None, in the list's order:
/// each row's collection as route_selection reads its page, in that page's saved order and
/// the list's music folder as `scope` keeps it.
fn rows_selection(
    read: ListRead,
    ranges: Option<Vec<Range<usize>>>,
    settings: &Settings,
    scope: SelectionScope,
) -> MemberSelection {
    let smart_page = Route::SmartPlaylistDetail(library::SmartPlaylistKey::from_raw(0));
    let page = match read.kind {
        ListKind::Albums | ListKind::ArtistAlbums { .. } => Route::AlbumDetail(String::new()),
        ListKind::Artists { .. } => Route::ArtistTracks(String::new()),
        ListKind::Genres => Route::GenreDetail(library::GenreKey::from_raw(0)),
        ListKind::Moods => Route::MoodDetail(library::MoodKey::from_raw(0)),
        ListKind::Playlists { .. } | ListKind::SmartPlaylists { .. } => {
            Route::PlaylistDetail(library::PlaylistKey::from_raw(0))
        }
    };
    // Each row's page reads its collection, which takes the place of this one.
    let template = |page: &Route| {
        Box::new(member_read(
            page,
            read.folder.filter(|_| scope.keeps_folder(page)),
            read.filters.here,
            &OpenOptions::default(),
            settings,
            Collection::Album(library::AlbumKey::from_raw(0)),
        ))
    };
    // Playlist lists and their folders hold smart playlists too, which play as their page does.
    let smart = read.kind.now().map(|_| template(&smart_page));
    MemberSelection::Parents {
        members: template(&page),
        smart,
        read,
        ranges,
    }
}

/// The collection or route a page's context id starts with; a play of the collection from
/// elsewhere carries it bare.
pub fn context_base(route: &Route) -> String {
    crate::collection_context::CollectionTarget::for_route(route).map_or_else(
        || {
            format!(
                "route:{}",
                serde_json::to_string(route).expect("Route serialization")
            )
        },
        |target| target.context_id(),
    )
}

/// The context id a play of a page on `route` carries: its collection's id or its route, with
/// the filter, order, and the source and music folder its [`Scope`] reads, so a whole album
/// or playlist has one id in every folder.
pub fn context_id(
    route: &Route,
    selected: Option<&SelectedLibrary>,
    options: &OpenOptions,
    sort: LibraryField,
    descending: bool,
) -> String {
    // History lists every source's plays or one source's; each is its own context.
    let history = match (route, &options.history_source) {
        (Route::History, Some(source)) => format!("|history={}", source.as_str()),
        _ => String::new(),
    };
    let here = here(selected);
    let selected = Scope::of(route).apply(selected);
    format!(
        "{}|query={}|source={}|folder={:?}|sort={sort:?}|descending={descending}|filters={:?}{history}",
        context_base(route),
        options.filter,
        selected
            .as_ref()
            .map_or("", |selected| selected.source_id.as_str()),
        selected
            .as_ref()
            .and_then(|selected| selected.music_folder_key),
        options.filters.read(route, options.category, here),
    )
}

/// What a committed change means for a page on `route`, opened while `opened_with` was
/// selected, now that `current` is.
fn changes(
    owner: &SourceOwner,
    route: &Route,
    opened_with: Option<&SelectedLibrary>,
    current: Option<&SelectedLibrary>,
    options: &OpenOptions,
    changed: &Changed,
) -> Refresh {
    let selected = current.map(|selected| selected.source_key);
    let settings = owner.shared.settings.committed();
    // A search of every source reads every source's changes.
    let search = (route == &Route::Search).then_some(&settings.application);
    let every_source =
        search.is_some_and(|search| search.search_scope == crate::settings::app::SearchScope::Full);
    let affects =
        |source: Option<SourceKey>| source.is_none() || source == selected || every_source;
    let unaffected =
        |source| !affects(source) && route.requires_selected_source(options.search_mode);
    let same = Scope::of(route).same(opened_with, current);
    let mut refresh = Refresh::Nothing;
    // Favorites and ratings are patched into the rows that show them; a page whose rows they
    // order or filter reads again through `View::states_reorder`.
    let catalog = changed
        .all
        .then_some(None)
        .into_iter()
        .chain(changed.sources.iter().map(|source| Some(*source)));
    for source in catalog {
        refresh = refresh.max(if unaffected(source) {
            Refresh::Nothing
        } else if !same {
            Refresh::Reopen
        } else {
            Refresh::Reread
        });
    }
    // Plays change what a page shows where its order or its rows read them; an artist page
    // reads its tracks' order and its releases', Search the rows of the Tracks, Albums and
    // Artists lists.
    if changed.listened {
        let sensitive = match route {
            Route::Search => (settings.application.search_sections.iter())
                .filter_map(|section| search_list_key(*section))
                .any(|key| uses_activity(route, options, &settings.library_list(key))),
            Route::ArtistDetail(_) | Route::AlbumArtistDetail(_) => {
                [CollectionCategory::Tracks, CollectionCategory::Albums]
                    .into_iter()
                    .any(|category| {
                        let options = OpenOptions {
                            category,
                            ..options.clone()
                        };
                        read_order(route, &options, &settings).2
                    })
            }
            // Home answers for its own blocks in `View::refresh`.
            Route::Home => false,
            _ => read_order(route, options, &settings).2,
        };
        if sensitive {
            refresh = refresh.max(Refresh::Reread);
        }
    }
    if changed.lyrics
        && route == &Route::Search
        && options.search_mode == library::SearchMode::Lyrics
    {
        refresh = refresh.max(Refresh::Reread);
    }
    // Search finds the stations and playlists of the sections it shows.
    if let Some(search) = search.filter(|_| options.search_mode == library::SearchMode::Title) {
        let shows = |section| search.search_sections.contains(&section);
        let playlists = changed.playlist_lists || !changed.playlists.is_empty();
        if changed.stations && shows(library::SearchSection::Stations)
            || changed.found && shows(library::SearchSection::Plugins)
            || playlists
                && (shows(library::SearchSection::Playlists)
                    || shows(library::SearchSection::SmartPlaylists))
        {
            refresh = refresh.max(Refresh::Reread);
        }
    }
    if refresh_unread(route, opened_with, current, changed) == Refresh::Reopen {
        refresh = Refresh::Reopen;
    }
    if route == &Route::Home && changed.home.iter().any(|source| affects(Some(*source))) {
        refresh = refresh.max(Refresh::Reread);
    }
    // The playlist lists changing reads like every playlist changing.
    let playlist = |playlist: Option<library::PlaylistKey>| {
        matches!(
            route,
            Route::Playlists | Route::SmartPlaylists | Route::PlaylistFolder { .. }
        ) || (playlist.is_none() && matches!(route, Route::SmartPlaylistDetail(_)))
            || matches!(route, Route::PlaylistDetail(key) if playlist.is_none_or(|playlist| playlist == *key))
    };
    if changed
        .playlist_lists
        .then_some(None)
        .into_iter()
        .chain(changed.playlists.iter().map(|key| Some(*key)))
        .any(playlist)
    {
        refresh = refresh.max(Refresh::Reread);
    }
    refresh
}

/// What a committed change means for a page on `route` that reads nothing itself, opened while
/// `opened_with` was selected, now that `current` is: a page waiting for a source, or the Search
/// page, whose search reads the results. It opens again when the selection changed so that it
/// reads another source or music folder, as a page that reads does.
pub fn refresh_unread(
    route: &Route,
    opened_with: Option<&SelectedLibrary>,
    current: Option<&SelectedLibrary>,
    changed: &Changed,
) -> Refresh {
    if changed.scope && !Scope::of(route).same(opened_with, current) {
        Refresh::Reopen
    } else if *route == Route::Radio && (changed.stations || changed.all) {
        Refresh::Reread
    } else {
        Refresh::Nothing
    }
}

/// Whether a committed change can change the sidebar pins. Plays, favorites, ratings and the
/// music folder change only what smart playlist pins count, and stations only their own pins.
pub fn pins_refresh(owner: &SourceOwner, changed: &Changed) -> bool {
    if changed.all
        || changed.pins
        || changed.scope
        || changed.playlist_lists
        || !changed.sources.is_empty()
        || !changed.playlists.is_empty()
    {
        return true;
    }
    let stored = owner.shared.settings.load();
    let sidebar = &stored.ui.sidebar;
    (changed.listened || !changed.items.is_empty()) && sidebar.pins_use_activity()
        || changed.stations && sidebar.pins_show_stations()
}

/// The list whose fields and layout a Search section's rows show; none for stations, which
/// show as the Radio page shows them, and for what plugins found.
pub fn search_list_key(section: library::SearchSection) -> Option<LibraryListKey> {
    use library::SearchSection;
    Some(match section {
        SearchSection::Tracks => LibraryListKey::Tracks,
        SearchSection::Albums => LibraryListKey::Albums,
        SearchSection::Artists => LibraryListKey::Artists,
        SearchSection::AlbumArtists => LibraryListKey::AlbumArtists,
        SearchSection::Genres => LibraryListKey::Genres,
        SearchSection::Moods => LibraryListKey::Moods,
        SearchSection::Playlists => LibraryListKey::Playlists,
        SearchSection::SmartPlaylists => LibraryListKey::SmartPlaylists,
        SearchSection::Stations | SearchSection::Plugins => return None,
    })
}

/// Whether a list on `route` in `sort` order falls under the letters of a name: the order a
/// page's letter index follows, where what it reads lists rows ([`View::has_letter_sections`]).
pub fn letter_order(route: &Route, sort: LibraryField) -> bool {
    matches!(
        sort,
        LibraryField::Title
            | LibraryField::Artist
            | LibraryField::AlbumArtist
            | LibraryField::Album
            | LibraryField::Genre
    ) && *route != Route::History
}

pub fn library_list_key(route: &Route, category: CollectionCategory) -> LibraryListKey {
    match route {
        Route::Albums | Route::NewlyAdded | Route::RecentlyReleased => LibraryListKey::Albums,
        Route::Artists => LibraryListKey::Artists,
        Route::AlbumArtists => LibraryListKey::AlbumArtists,
        Route::Genres => LibraryListKey::Genres,
        Route::Moods => LibraryListKey::Moods,
        Route::Playlists | Route::PlaylistFolder { smart: false, .. } => LibraryListKey::Playlists,
        Route::SmartPlaylists | Route::PlaylistFolder { smart: true, .. } => {
            LibraryListKey::SmartPlaylists
        }
        Route::PlaylistDetail(_) => LibraryListKey::PlaylistTracks,
        Route::SmartPlaylistDetail(_) | Route::QuickMix(_) => LibraryListKey::SmartPlaylistTracks,
        Route::AlbumDetail(_) => LibraryListKey::AlbumDetailTracks,
        Route::ArtistDiscography(_) | Route::AlbumArtistDiscography(_) => {
            LibraryListKey::ArtistAlbums
        }
        Route::ArtistDetail(_) | Route::AlbumArtistDetail(_)
            if category == CollectionCategory::Albums =>
        {
            LibraryListKey::ArtistAlbums
        }
        Route::ArtistDetail(_)
        | Route::AlbumArtistDetail(_)
        | Route::ArtistTracks(_)
        | Route::AlbumArtistTracks(_)
        | Route::ArtistFavoriteTracks(_)
        | Route::AlbumArtistFavoriteTracks(_)
        | Route::ArtistOtherTracks(_)
        | Route::AlbumArtistOtherTracks(_) => LibraryListKey::ArtistTracks,
        Route::GenreDetail(_) => LibraryListKey::GenreTracks,
        Route::MoodDetail(_) => LibraryListKey::MoodTracks,
        Route::History => LibraryListKey::History,
        Route::Folders { .. } => LibraryListKey::Folders,
        Route::Favorites if category == CollectionCategory::Tracks => {
            LibraryListKey::FavoriteTracks
        }
        Route::Favorites => category.key(),
        _ => LibraryListKey::Tracks,
    }
}

/// Whether plays change what an open route shows. An open Smart Playlist or Quick mix keeps the
/// list it opened with; plays change its members on the next visit.
fn uses_activity(route: &Route, options: &OpenOptions, settings: &LibraryListSettings) -> bool {
    if matches!(route, Route::SmartPlaylistDetail(_) | Route::QuickMix(_)) {
        return false;
    }
    let layout = options.layout.unwrap_or(settings.layout);
    matches!(
        route,
        Route::SmartPlaylists | Route::PlaylistFolder { smart: true, .. } | Route::History
    ) || settings.sort_key.activity_sensitive()
        || match layout {
            LibraryLayout::Grid => &settings.grid_fields,
            _ => &settings.row_fields,
        }
        .iter()
        .chain(if layout == LibraryLayout::Detail {
            settings.detail_track_fields.as_slice()
        } else {
            &[]
        })
        .any(|field| field.activity_sensitive())
}

/// The order a route reads in, and whether it reads activity.
fn read_order(
    route: &Route,
    options: &OpenOptions,
    settings: &Settings,
) -> (LibraryField, bool, bool) {
    let display = settings.library_list(library_list_key(route, options.category));
    let (sort, descending) = match route {
        Route::NewlyAdded => (LibraryField::DateAdded, true),
        Route::RecentlyReleased => (LibraryField::ReleaseDate, true),
        Route::MostPlayed => (LibraryField::PlayCount, true),
        Route::RecentlyPlayed => (LibraryField::LastPlayed, true),
        _ => (
            options.sort.unwrap_or(display.sort_key),
            options.descending.unwrap_or(display.descending),
        ),
    };
    (
        sort,
        descending,
        uses_activity(route, options, &display) || sort.activity_sensitive(),
    )
}

/// How a page on `route` reads the members of `collection` with `options`, with `folder`
/// selected and, with `here`, only what plays on this device: the one track read of every
/// page, play and selection.
fn member_read(
    route: &Route,
    folder: Option<library::FolderKey>,
    here: bool,
    options: &OpenOptions,
    settings: &Settings,
    collection: Collection,
) -> MemberRead {
    let (sort, descending, activity) = read_order(route, options, settings);
    let mut read = MemberRead::new(collection);
    read.sort = Some(sort);
    read.descending = descending;
    read.folder = folder.filter(|_| Scope::of(route) == Scope::Folder);
    read.filter.clone_from(&options.filter);
    read.filters = options.filters.read(route, options.category, here).into();
    read.activity = activity;
    read
}

/// The tracks of a resolved folder: those the projection names, in the folder it names.
fn folder_tracks(
    route: &Route,
    selected: &SelectedLibrary,
    projection: &FolderProjection,
    options: &OpenOptions,
    settings: &Settings,
) -> MemberRead {
    member_read(
        route,
        projection.folder(),
        selected.here_only,
        options,
        settings,
        projection.collection(selected.source_key),
    )
}

/// A live folder played whole: each child folder whole in the order its
/// page lists them, then the folder's own tracks. A cached folder's tracks already hold its
/// child folders'. Only the played page's filter applies; its child folders play whole.
struct FolderWalk<'a> {
    owner: &'a SourceOwner,
    route: &'a Route,
    selected: &'a SelectedLibrary,
    options: OpenOptions,
    settings: &'a Settings,
    /// Bounds the folders browsed at once, as a remote source answers each with a request.
    requests: tokio::sync::Semaphore,
    cancel: &'a ReadCancellation,
}

impl FolderWalk<'_> {
    fn selection(
        &self,
        projection: FolderProjection,
        tracks: MemberRead,
    ) -> futures_util::future::BoxFuture<'_, LibraryResult<MemberSelection>> {
        Box::pin(async move {
            let children = projection
                .live_folders(&tracks.filter, tracks.descending)
                .map(|child| self.child(child.object_id.clone()));
            let mut parts = futures_util::future::try_join_all(children).await?;
            parts.push(tracks.selection());
            Ok(MemberSelection::Concat(parts))
        })
    }

    async fn child(&self, object_id: String) -> LibraryResult<MemberSelection> {
        let projection = {
            let _request = self.requests.acquire().await.expect("open semaphore");
            crate::source::folders::resolve_folder(
                self.owner,
                &self.owner.shared.catalog,
                self.selected,
                Some(&object_id),
                self.cancel,
            )
            .await?
        };
        let tracks = folder_tracks(
            self.route,
            self.selected,
            &projection,
            &self.options,
            self.settings,
        );
        match projection {
            FolderProjection::Live { .. } => self.selection(projection, tracks).await,
            FolderProjection::Cached(_) => Ok(tracks.selection()),
        }
    }
}

/// An artist's releases, searched, ordered and with the plays `options` and the release list
/// settings ask.
fn release_query(
    mut query: ListRead,
    route: &Route,
    options: &OpenOptions,
    settings: &Settings,
) -> ListRead {
    if let ListKind::ArtistAlbums { filters, .. } = &mut query.kind {
        *filters = options.release_filters.clone().map(Arc::new);
    }
    let releases = OpenOptions {
        category: CollectionCategory::Albums,
        ..options.clone()
    };
    (query.sort, query.descending, query.activity) = read_order(route, &releases, settings);
    query.filter.clone_from(&options.filter);
    query
}
