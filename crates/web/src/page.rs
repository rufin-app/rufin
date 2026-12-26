//! Library pages. A page token names a route, the source and music folder it shows and how it
//! opens; every list endpoint maps its documented parameters to one, opens it through core's
//! View and serializes the typed rows it reads.

use super::*;
use library::{
    Header, Item, LyricsSnippet, PlaylistListRow, ReadCancellation, Row, SearchSection, TagKind,
};
use rufin_core::route::Route;
use rufin_core::settings::{LibraryLayout, presentation};
use rufin_core::view::{ArtistTrackSection, HomeSection, OpenOptions, View};
use serde::Serialize;

/// A web page: its route, the source and music folder it shows, and how it opens.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub(super) struct PageToken {
    pub route: Route,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<sources::SourceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub options: OpenOptions,
    /// The section a Search page shows; its first when the search shows no such section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<SearchSection>,
}

impl PageToken {
    /// Home of the selected source and music folder, which the pages the player opens keep.
    pub fn selected(products: &ProductHandles) -> Self {
        let selected = products.source.selected_library();
        Self {
            source: selected.as_ref().map(|selected| selected.source_id.clone()),
            folder: selected.and_then(|selected| selected.music_folder_object_id),
            ..Self::new(Route::Home)
        }
    }

    /// The page `route` shows of no source, opened plainly.
    pub fn new(route: Route) -> Self {
        Self {
            route,
            source: None,
            folder: None,
            options: OpenOptions::default(),
            section: None,
        }
    }

    /// The page `route` shows of this page's source and music folder, opened plainly.
    pub fn at(&self, route: Route) -> Self {
        Self {
            source: self.source.clone(),
            folder: self.folder.clone(),
            ..Self::new(route)
        }
    }

    /// This page without the read it names.
    pub fn anew(&self) -> Self {
        let mut page = self.clone();
        page.options.read = None;
        page
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("page token")
    }

    /// The list whose settings the page reads with: a Search page's, that of the section it
    /// shows.
    pub fn list(&self) -> LibraryListKey {
        match self.route {
            Route::Search => self
                .section
                .and_then(rufin_core::view::search_list_key)
                .unwrap_or(LibraryListKey::Tracks),
            _ => rufin_core::view::library_list_key(&self.route, self.options.category),
        }
    }

    /// Whether the page lists collections, as cards with their pictures: a Search page when its
    /// section's list does.
    pub fn cards(&self) -> bool {
        match self.route {
            Route::Search => !matches!(
                self.section,
                None | Some(
                    SearchSection::Tracks | SearchSection::Stations | SearchSection::Plugins
                )
            ),
            _ => cards(&self.route),
        }
    }
}

/// The page the documented parameters of `list` name; `list` is an endpoint under /api
/// (tracks, albums, albums/tracks, artists, artists/albums, artists/tracks, genres,
/// genres/tracks, moods, moods/tracks, history, playlists, playlists/entries, smart-playlists,
/// smart-playlists/tracks, quick-mix, home) or `page`, whose
/// `page` parameter is a token. q, sort, descending, favorites, opened, source and folder apply on
/// top; without a source, the request reads the selected library.
pub(super) fn token(
    products: &ProductHandles,
    list: &str,
    parameters: &HashMap<String, String>,
) -> Result<PageToken, Error> {
    let favorites = boolean(parameters, "favorites")?;
    let album_artists = boolean(parameters, "album_artists")?;
    let uri = |item| products.library.uri(item).unwrap_or_default();
    let route = match list {
        "page" => None,
        "home" => Some(Route::Home),
        "stations" => Some(Route::Radio),
        "tracks" if favorites => Some(Route::Favorites),
        "tracks" => Some(Route::Tracks),
        "albums" => Some(Route::Albums),
        "albums/tracks" => Some(Route::AlbumDetail(uri(Item::Album(key(parameters, "id")?)))),
        "artists" if album_artists => Some(Route::AlbumArtists),
        "artists" => Some(Route::Artists),
        "artists/albums" => {
            let artist = uri(Item::Artist {
                key: key(parameters, "id")?,
                album_artist: album_artists,
            });
            Some(if album_artists {
                Route::AlbumArtistDetail(artist)
            } else {
                Route::ArtistDetail(artist)
            })
        }
        "artists/tracks" => {
            let artist = uri(Item::Artist {
                key: key(parameters, "id")?,
                album_artist: album_artists,
            });
            Some(if album_artists {
                Route::AlbumArtistTracks(artist)
            } else {
                Route::ArtistTracks(artist)
            })
        }
        "genres" => Some(Route::Genres),
        "genres/tracks" => Some(Route::GenreDetail(key(parameters, "id")?)),
        "moods" => Some(Route::Moods),
        "moods/tracks" => Some(Route::MoodDetail(key(parameters, "id")?)),
        "history" => Some(Route::History),
        "playlists" | "smart-playlists" => Some(match parameters.get("playlist_folder") {
            Some(_) => Route::PlaylistFolder {
                key: key(parameters, "playlist_folder")?,
                smart: list == "smart-playlists",
            },
            None if list == "playlists" => Route::Playlists,
            None => Route::SmartPlaylists,
        }),
        "playlists/entries" => Some(Route::PlaylistDetail(key(parameters, "id")?)),
        "smart-playlists/tracks" => Some(Route::SmartPlaylistDetail(key(parameters, "id")?)),
        "quick-mix" => Some(Route::QuickMix(key(parameters, "entry")?)),
        _ => return Err(bad_request("Unknown library view")),
    };
    let mut token = match route {
        Some(route) => PageToken::new(route),
        None => serde_json::from_str(required(parameters, "page")?).map_err(bad_request)?,
    };
    // The web shows lists as cards: every token it opens passes here.
    token.options.layout = Some(LibraryLayout::Grid);
    // An artist page's rows are the artist's albums: it reads in their list's order and shows
    // that list's fields.
    if matches!(
        token.route,
        Route::ArtistDetail(_) | Route::AlbumArtistDetail(_)
    ) {
        token.options.category = rufin_core::route::CollectionCategory::Albums;
    }
    if let Some(source) = parameters.get("source") {
        token.source = (!source.is_empty()).then(|| sources::SourceId::new(source));
    }
    if let Some(folder) = parameters.get("folder") {
        token.folder = Some(folder.clone()).filter(|folder| !folder.is_empty());
    }
    (token.source, token.folder) = library(products, token.source.take(), token.folder.take());
    let list = token.list();
    let options = &mut token.options;
    if let Some(filter) = parameters.get("q") {
        options.filter.clone_from(filter);
    }
    if parameters.contains_key("sort") {
        options.sort = sort(parameters, list)?;
    }
    if parameters.contains_key("descending") {
        options.descending = Some(boolean(parameters, "descending")?);
    }
    options.filters.favorites |= favorites && token.route != Route::Favorites;
    if let Some(opened) = parameters.get("opened") {
        options.smart_opened = Some(
            opened
                .parse()
                .map_err(|_| bad_request("Invalid opened time"))?,
        );
    }
    Ok(token)
}

/// The source and music folder a request names; one that names no source reads the selected
/// library and its music folder.
pub(super) fn library(
    products: &ProductHandles,
    source: Option<sources::SourceId>,
    folder: Option<String>,
) -> (Option<sources::SourceId>, Option<String>) {
    if source.is_some() {
        return (source, folder);
    }
    let selected = PageToken::selected(products);
    (selected.source, folder.or(selected.folder))
}

/// The `source` and `folder` parameters, as [`library`] reads them.
pub(super) fn requested(
    products: &ProductHandles,
    parameters: &HashMap<String, String>,
) -> Result<(sources::SourceId, Option<String>), Error> {
    let named = |name| {
        parameters
            .get(name)
            .filter(|value: &&String| !value.is_empty())
    };
    match library(
        products,
        named("source").map(sources::SourceId::new),
        named("folder").cloned(),
    ) {
        (Some(source), folder) => Ok((source, folder)),
        (None, _) => Err(bad_request("No source selected")),
    }
}

/// The source and music folder a page or request shows, as a selection of its own.
pub(super) async fn scope(
    products: &ProductHandles,
    source: Option<&sources::SourceId>,
    folder: Option<&str>,
) -> Result<Option<rufin_core::runtime::SelectedLibrary>, Error> {
    let Some(source) = source else {
        return Ok(None);
    };
    let (source_key, music_folder_key) = catalog::scope(products, source.as_str(), folder).await?;
    Ok(Some(rufin_core::runtime::SelectedLibrary {
        source_id: source.clone(),
        source_key,
        music_folder_key,
        music_folder_object_id: folder.map(str::to_owned),
        music_folders: Arc::from([]),
        here_only: products.source.here_only(source),
    }))
}

/// The rows at `ranges` of `token`'s page, or all of them, in the order and filter it shows:
/// what playing, adding or favoriting a selection of it takes. None when it lists nothing.
pub(super) async fn selection(
    products: &ProductHandles,
    token: PageToken,
    ranges: Option<Vec<std::ops::Range<usize>>>,
) -> Result<Option<library::MemberSelection>, Error> {
    let Some(ranges) = ranges else {
        let selected = scope(products, token.source.as_ref(), token.folder.as_deref()).await?;
        return products
            .source
            .selection(
                &token.route,
                selected.as_ref(),
                &token.options,
                &ReadCancellation::new(),
            )
            .await
            .map_err(read_error);
    };
    // A Search page's selected tracks are the results at those places.
    if token.route == Route::Search {
        let page = open(products, token, 0, 0).await?;
        if page.token.section != Some(SearchSection::Tracks) {
            return Ok(None);
        }
        let cancel = ReadCancellation::new();
        let mut keys = Vec::new();
        for range in ranges {
            let rows = (page
                .view
                .search_rows(SearchSection::Tracks, range, &cancel)
                .await)
                .map_err(read_error)?;
            keys.extend(rows.into_iter().filter_map(|(row, _)| match row {
                Row::Track(track) => Some(track.track_key),
                _ => None,
            }));
        }
        return Ok(Some(library::MemberSelection::Keys {
            source: None,
            keys: keys.into(),
        }));
    }
    let view = open(products, token, 0, 0).await?.view;
    Ok(match view.members() {
        Some(read) => Some(library::MemberSelection::Members {
            read: read.clone(),
            ranges: Some(ranges),
        }),
        None => view.list().map(|read| {
            let scope = rufin_core::view::SelectionScope::Page;
            products.source.list_selection(read.clone(), ranges, scope)
        }),
    })
}

/// What playing `token`'s page whole queues at `placement`, without reading its rows.
pub(super) async fn play(
    products: &ProductHandles,
    token: &PageToken,
    placement: rufin_core::playback::QueuePlacement,
) -> Result<rufin_core::playback::PlayRequest, Error> {
    let selected = scope(products, token.source.as_ref(), token.folder.as_deref()).await?;
    products
        .source
        .play_route(
            &token.route,
            selected.as_ref(),
            &token.options,
            placement,
            false,
            &ReadCancellation::new(),
        )
        .await
        .map_err(read_error)
}

/// An open page and the rows it read at `offset`.
pub(super) struct Opened {
    pub token: PageToken,
    pub view: Arc<View>,
    pub header: Option<Header>,
    pub offset: usize,
    pub rows: Vec<Row>,
    /// An artist page's favorite tracks, from the first of them.
    /// An artist page's track sections, by [`ArtistTrackSection`].
    pub sections: [Vec<Row>; library::ARTIST_TRACK_SECTIONS],
    /// A Search page's tracks' lyrics that a lyrics search matched, by row.
    pub lyrics: Vec<Option<LyricsSnippet>>,
    /// A Search page's stations, when it shows them.
    pub stations: Vec<rufin_core::stations::Station>,
    /// What plugins found for a Search page, when it shows that.
    pub found: Vec<rufin_core::plugins::PluginFound>,
    /// What committed while it read, as an update frame shows it on this page; the client
    /// shows it once it shows the rows.
    pub missed: Option<Value>,
}

/// Opens `token` and reads `limit` rows from `offset`.
pub(super) async fn open(
    products: &ProductHandles,
    token: PageToken,
    offset: usize,
    limit: usize,
) -> Result<Opened, Error> {
    let selected = scope(products, token.source.as_ref(), token.folder.as_deref()).await?;
    let reading = products.source.opening();
    let cancel = ReadCancellation::new();
    let search = token.route == Route::Search;
    let opened = products
        .source
        .open(
            token.route.clone(),
            selected,
            token.options.clone(),
            library::RouteSeedWindow::rows(offset..offset.saturating_add(limit)),
            // Search's sections other than tracks show as cards.
            search || cards(&token.route),
            &cancel,
        )
        .await
        .map_err(read_error)?;
    // A smart playlist page keeps the time it opened at, and every page its read, so its
    // plays are of the read it shows.
    let mut options = opened.view.options().clone();
    options.read = Some(opened.view.read());
    let token = PageToken { options, ..token };
    let missed = reading.missed().map(|missed| {
        let mut value = json!({});
        let current = products.source.selected_library();
        let refresh = opened.view.refresh(current.as_ref(), &missed);
        show_changed(&mut value, Some(refresh), &missed);
        value
    });
    let mut page = Opened {
        token,
        view: opened.view,
        header: opened.header,
        offset: opened.first,
        rows: opened.rows,
        sections: opened.sections.unwrap_or_default(),
        lyrics: Vec::new(),
        stations: Vec::new(),
        found: Vec::new(),
        missed: missed.filter(|value| value.as_object().is_some_and(|value| !value.is_empty())),
    };
    if search {
        page.search(offset, limit).await?;
    }
    Ok(page)
}

impl Opened {
    /// A Search page of `view`, which a read of it opened, at `limit` results from `offset`.
    pub async fn searched(
        token: PageToken,
        view: Arc<View>,
        offset: usize,
        limit: usize,
    ) -> Result<Self, Error> {
        let mut page = Self {
            token,
            view,
            header: None,
            offset,
            rows: Vec::new(),
            sections: Default::default(),
            lyrics: Vec::new(),
            stations: Vec::new(),
            found: Vec::new(),
            missed: None,
        };
        page.search(offset, limit).await?;
        Ok(page)
    }

    /// Reads the results of the section the Search page shows at `limit` from `offset`: the
    /// token's section while the search shows it, else its first. A range past the results
    /// read so far asks the server for its next page.
    async fn search(&mut self, offset: usize, limit: usize) -> Result<(), Error> {
        let sections = self.view.search_sections();
        let section = (self.token.section)
            .filter(|section| sections.contains(section))
            .or(sections.first().copied());
        self.token.section = section;
        self.offset = offset;
        let range = offset..offset.saturating_add(limit);
        let cancel = ReadCancellation::new();
        match section {
            None => {}
            Some(SearchSection::Stations) => {
                self.stations =
                    (self.view.search_stations(range, &cancel).await).map_err(read_error)?;
            }
            Some(SearchSection::Plugins) => self.found = self.view.search_found(range),
            Some(section) => {
                let rows =
                    (self.view.search_rows(section, range, &cancel).await).map_err(read_error)?;
                (self.rows, self.lyrics) = rows.into_iter().unzip();
            }
        }
        Ok(())
    }

    /// How many rows the page lists. A Search page counts the results read so far, and one
    /// more while its server holds more, which a read of that row asks for.
    pub fn total(&self) -> usize {
        match (&self.token.route, self.token.section) {
            (Route::Search, Some(section)) => {
                let (len, more) = self.view.search_len(section);
                len + usize::from(more)
            }
            (Route::Search, None) => 0,
            _ => self.view.len(),
        }
    }
}

pub(super) fn read_error(error: library::LibraryError) -> Error {
    match error {
        library::LibraryError::InvalidRequest(message) => bad_request(message),
        error => internal(error),
    }
}

/// The routes that list collections, which show as cards with their pictures, as a page token
/// names them: the lists, and an artist's page and Discography. The page shapes its placeholders
/// from the same names before a read answers.
pub(super) const CARD_ROUTES: [&str; 12] = [
    "Albums",
    "Artists",
    "AlbumArtists",
    "Genres",
    "Moods",
    "Playlists",
    "SmartPlaylists",
    "PlaylistFolder",
    "ArtistDetail",
    "AlbumArtistDetail",
    "ArtistDiscography",
    "AlbumArtistDiscography",
];

/// Whether a route lists collections.
pub(super) fn cards(route: &Route) -> bool {
    let token = serde_json::to_value(route).expect("route");
    let name = match &token {
        serde_json::Value::Object(route) => route.keys().next().map(String::as_str),
        name => name.as_str(),
    };
    name.is_some_and(|name| CARD_ROUTES.contains(&name))
}

/// Whether a route lists an artist's albums by release group: the artist's page and its
/// Discography.
fn releases(route: &Route) -> bool {
    matches!(
        route,
        Route::ArtistDetail(_)
            | Route::AlbumArtistDetail(_)
            | Route::ArtistDiscography(_)
            | Route::AlbumArtistDiscography(_)
    )
}

/// The release groups an artist's albums list in, in core's order, without the empty ones:
/// where each starts among the rows, its title and how many albums it lists.
pub(super) fn release_sections(view: &View) -> Vec<(usize, String, usize)> {
    let (counts, _) = view.release_counts().unwrap_or_default();
    let mut start = 0;
    rufin_core::settings::presentation::ARTIST_RELEASE_TITLES
        .iter()
        .zip(counts)
        .filter_map(|(title, total)| {
            let section = (start, localization::tr(title), total);
            start += total;
            (total > 0).then_some(section)
        })
        .collect()
}

/// The page that lists an artist page's track `section`, in the artist page's search: they
/// are its rows, which it plays and selects.
pub(super) fn section_page(token: &PageToken, section: ArtistTrackSection) -> Option<PageToken> {
    let mut page = token.at(section.route(&token.route)?);
    page.options.filter.clone_from(&token.options.filter);
    page.options.read = token.options.read;
    Some(page)
}

/// The name of the sub-page of an artist a route opens, which its band shows under the
/// artist's.
pub(super) fn artist_section(route: &Route) -> Option<&'static str> {
    match route {
        Route::ArtistDiscography(_) | Route::AlbumArtistDiscography(_) => Some("Discography"),
        Route::ArtistTracks(_) | Route::AlbumArtistTracks(_) => Some("Tracks"),
        Route::ArtistFavoriteTracks(_) | Route::AlbumArtistFavoriteTracks(_) => Some(
            presentation::artist_track_section_title(ArtistTrackSection::Favorites),
        ),
        Route::ArtistOtherTracks(_) | Route::AlbumArtistOtherTracks(_) => Some(
            presentation::artist_track_section_title(ArtistTrackSection::Other),
        ),
        _ => None,
    }
}

/// The name a page's rows go under in its JSON; a Search page's, its section's list's.
fn rows_name(token: &PageToken) -> &'static str {
    match &token.route {
        Route::Search => match token.section {
            Some(SearchSection::Albums) => "albums",
            Some(SearchSection::Artists | SearchSection::AlbumArtists) => "artists",
            Some(SearchSection::Genres) => "genres",
            Some(SearchSection::Moods) => "moods",
            Some(SearchSection::Playlists) => "playlists",
            Some(SearchSection::SmartPlaylists) => "smart_playlists",
            Some(SearchSection::Stations | SearchSection::Plugins) => "rows",
            Some(SearchSection::Tracks) | None => "tracks",
        },
        Route::Albums => "albums",
        route if releases(route) => "albums",
        Route::Artists | Route::AlbumArtists => "artists",
        Route::Genres => "genres",
        Route::Moods => "moods",
        Route::Playlists | Route::PlaylistFolder { smart: false, .. } => "playlists",
        Route::SmartPlaylists | Route::PlaylistFolder { smart: true, .. } => "smart_playlists",
        Route::PlaylistDetail(_) => "entries",
        _ => "tracks",
    }
}

/// The fields a page's rows show: a card list's grid fields, else its list's columns.
pub(super) fn fields(products: &ProductHandles, token: &PageToken) -> Vec<LibraryField> {
    let list = products.settings.load().library_list(token.list());
    if token.cards() {
        list.grid_fields
    } else {
        list.row_fields
    }
}

/// A row as the API lists it, by kind; with `art`, rows read with their pictures carry
/// previews of them. The pages its links open keep the source and music folder of `scope`.
pub(super) fn row_json(
    products: &ProductHandles,
    row: &Row,
    art: bool,
    scope: &PageToken,
) -> Value {
    let previews = |bindings: &[Vec<u8>]| {
        if art {
            artwork_previews(products, bindings)
        } else {
            Vec::new()
        }
    };
    let source = |uri: &str| library::source_entity_parts(uri).map(|(source, _, _)| source);
    let mut value = match row {
        Row::Track(track) | Row::AlbumTrack { track, .. } => {
            let mut value = json!({"kind":"track","uri":track.media_uri,"object_id":track.object_id,"title":track.title,"artist":track.artist,"album":track.album,
                "duration_ms":track.duration_millis,"track_number":track.track_number,"disc_number":track.disc_number,
                "year":track.year,"favorite":track.state.favorite,"rating":track.state.rating,"source_id":track.source_id,"video":track.has_video});
            if let Some(entry) = &track.entry {
                value["id"] = json!(entry.key);
                value["position"] = json!(entry.position);
            }
            if let Some(binding) = &track.artwork_binding {
                value["artwork_previews"] = json!(previews(std::slice::from_ref(binding)));
            }
            value
        }
        Row::Album(album) | Row::AlbumHeading(album) => {
            json!({"kind":"album","id":album.album_key,"object_id":album.object_id,"uri":album.media_uri,"source":source(&album.media_uri),"title":album.title,"artist":album.artist,
                "year":album.year,"track_count":album.summary.track_count,"duration_ms":album.summary.duration_millis,"favorite":album.state.favorite,"rating":album.state.rating,
                "artwork_previews":previews(album.artwork_binding.as_slice())})
        }
        Row::Artist(artist) => {
            json!({"kind":"artist","id":artist.artist_key,"object_id":artist.object_id,"album_artists":artist.album_artist,"uri":artist.media_uri,"source":source(&artist.media_uri),"name":artist.name,
                "favorite":artist.state.favorite,"album_count":artist.summary.album_count,"track_count":artist.summary.track_count,"duration_ms":artist.summary.duration_millis,
                "artwork_previews":previews(artist.artwork_binding.as_slice())})
        }
        Row::Tag(tag) => {
            let artwork = tag
                .artwork_binding
                .as_ref()
                .map_or(tag.representative_artwork.as_slice(), std::slice::from_ref);
            json!({"kind":if tag.kind == TagKind::Genre {"genre"} else {"mood"},"id":tag.key,"object_id":tag.object_id,"source":tag.source_id,"name":tag.name,
                "track_count":tag.summary.track_count,"duration_ms":tag.summary.duration_millis,"artwork_count":artwork.len(),"artwork_previews":previews(artwork)})
        }
        Row::Playlist(PlaylistListRow::Playlist(playlist)) => {
            json!({"kind":"playlist","id":playlist.playlist_key,"object_id":playlist.object_id,"source":playlist.source_id,"name":playlist.name,"writable":playlist.writable,
                "metadata_writable":playlist.metadata_writable,
                "track_count":playlist.track_count,"duration_ms":playlist.duration_millis,"artwork_count":playlist.artwork_binding.as_slice().len(),"artwork_previews":previews(playlist.artwork_binding.as_slice())})
        }
        Row::Playlist(PlaylistListRow::SmartPlaylist(smart)) => {
            json!({"kind":"smart-playlist","id":smart.smart_playlist_key,"object_id":smart.object_id,"source":None::<String>,
                "name":rufin_core::playlists::smart_playlist_display_name(&smart.object_id, &smart.name),"track_count":smart.track_count,"duration_ms":smart.duration_millis,
                "artwork_count":smart.artwork_binding.as_slice().len(),"artwork_previews":previews(smart.artwork_binding.as_slice())})
        }
        Row::Playlist(PlaylistListRow::Folder(folder)) => {
            json!({"kind":"playlist-folder","id":folder.folder_key,"object_id":folder.object_id,"name":folder.name,"smart":folder.smart,
                "track_count":folder.track_count,"duration_ms":folder.duration_millis,"artwork_previews":previews(folder.artwork_binding.as_slice())})
        }
        Row::Folder(folder) => {
            json!({"kind":"folder","id":folder.object_id,"name":(!folder.name.is_empty()).then_some(&folder.name),"track_count":folder.summary.track_count})
        }
    };
    if let Some(pin) = row.pin() {
        value["pin"] = json!(pin);
    }
    links(products, scope, row, &mut value);
    value
}

/// What a row's linked texts and Go to menu open, in the source and music folder of `scope`:
/// `links`, the pages of each linked field's spans by field, as core links them, and `go_to`,
/// the destinations core's Go to lists that a browser opens.
pub(super) fn links(products: &ProductHandles, scope: &PageToken, row: &Row, value: &mut Value) {
    use rufin_core::{menu::GoTo, route::detail_links};
    let page = |route| scope.at(route);
    let fields = match row {
        Row::Track(track) | Row::AlbumTrack { track, .. } => [
            ("artist", LibraryField::Artist),
            ("album_artist", LibraryField::AlbumArtist),
            ("album", LibraryField::Album),
        ]
        .map(|(name, field)| {
            let text = rufin_core::settings::presentation::row_field(row, field);
            let links = &track.links;
            let album = links.album_media_uri.as_deref();
            let spans = detail_links::metadata_links(
                field,
                &text,
                album,
                &links.artists,
                &links.album_artists,
            );
            (name, spans)
        })
        .to_vec(),
        Row::Album(album) | Row::AlbumHeading(album) => {
            let artists = detail_links::album_row_artist_links(album);
            vec![("artist", artists.clone()), ("album_artist", artists)]
        }
        _ => Vec::new(),
    };
    let fields = fields.into_iter().map(|(name, links)| {
        let spans = links.spans().iter().map(|span| {
            json!({"name":links.display_text().get(span.range.clone()),"page":page(span.route.clone())})
        });
        (name.to_owned(), spans.collect())
    });
    value["links"] = Value::Object(fields.collect());
    let go_to = rufin_core::menu::go_to(&products.source, row)
        .into_iter()
        .filter_map(|target| match target {
            GoTo::Artist(name, route) => Some(json!({"name":name,"page":page(route)})),
            GoTo::Album(route) => Some(json!({"page":page(route)})),
            GoTo::Source(link) => {
                (link.url).map(|url| json!({"title":localization::tr(&link.title),"url":url}))
            }
        });
    value["go_to"] = json!(go_to.collect::<Vec<_>>());
}

/// The words of a track's lyrics a lyrics search matched, as `[{text, highlighted}]`.
pub(super) fn lyrics_json(lyrics: &LyricsSnippet) -> Value {
    (lyrics.parts.iter())
        .map(|part| json!({"text":part.text,"highlighted":part.highlighted}))
        .collect()
}

/// What a Search page searched by (`title` or `lyrics`), the section it shows and the tabs of
/// the sections the search shows, each `{section, title, icon}`; none for another page.
pub(super) fn search_json(opened: &Opened) -> Option<Value> {
    (opened.token.route == Route::Search).then(|| {
        let sections = opened.view.search_sections().into_iter().map(|section| {
            json!({
                "section": section,
                "title": localization::tr(presentation::search_section_title(section)),
                "icon": presentation::search_section_icon(section),
            })
        });
        json!({
            "mode": opened.token.options.search_mode,
            "section": opened.token.section,
            "sections": sections.collect::<Vec<_>>(),
        })
    })
}

/// What a row shows for `fields`, as `[{field, text}]`.
pub(super) fn field_texts(row: &Row, fields: &[LibraryField]) -> Value {
    fields
        .iter()
        .map(|field| {
            json!({"field":field,"text":rufin_core::settings::presentation::row_field(row, *field)})
        })
        .collect()
}

/// The name of the collection a header shows.
pub(super) fn name(header: &Header) -> String {
    match header {
        Header::Album(album) => album.row.title.clone(),
        Header::Artist(artist) => artist.row.name.clone(),
        Header::Tag(tag) => tag.name.clone(),
        Header::Playlist(playlist) => playlist.name.clone(),
        Header::Smart(smart) => {
            rufin_core::playlists::smart_playlist_display_name(&smart.object_id, &smart.name)
        }
        Header::QuickMix(mix) => mix.name.clone(),
    }
}

/// A page's title: its collection's name, with the sub-page's on an artist's sub-page, a
/// playlist folder's, or its list's.
pub(super) fn title(
    products: &ProductHandles,
    token: &PageToken,
    header: Option<&Header>,
) -> String {
    match (&token.route, header) {
        (route, Some(header)) => match artist_section(route) {
            Some(section) => format!("{} – {}", name(header), localization::tr(section)),
            None => name(header),
        },
        (Route::PlaylistFolder { key, .. }, None) => products
            .library
            .playlist_folder_choices("", &[])
            .into_iter()
            .find_map(|(folder, name)| (folder == *key).then_some(name))
            .unwrap_or_default(),
        (route, None) => rufin_core::settings::SidebarRouteItem::all()
            .into_iter()
            .map(rufin_core::route::sidebar_route_descriptor)
            .find(|descriptor| descriptor.root_route == *route)
            .map(|descriptor| localization::tr(descriptor.title))
            .unwrap_or_default(),
    }
}

/// The page a page's Back button opens.
pub(super) fn parent(token: &PageToken) -> Option<PageToken> {
    Some(token.at(match &token.route {
        Route::AlbumDetail(_) => Route::Albums,
        Route::ArtistDetail(_) => Route::Artists,
        Route::AlbumArtistDetail(_) => Route::AlbumArtists,
        Route::ArtistDiscography(uri)
        | Route::ArtistTracks(uri)
        | Route::ArtistFavoriteTracks(uri)
        | Route::ArtistOtherTracks(uri) => Route::ArtistDetail(uri.clone()),
        Route::AlbumArtistDiscography(uri)
        | Route::AlbumArtistTracks(uri)
        | Route::AlbumArtistFavoriteTracks(uri)
        | Route::AlbumArtistOtherTracks(uri) => Route::AlbumArtistDetail(uri.clone()),
        Route::NewlyAdded
        | Route::RecentlyReleased
        | Route::RecentlyPlayed
        | Route::MostPlayed
        | Route::GenreDetail(_)
        | Route::QuickMix(_) => Route::Home,
        Route::PlaylistDetail(_) | Route::PlaylistFolder { smart: false, .. } => Route::Playlists,
        Route::SmartPlaylistDetail(_) | Route::PlaylistFolder { smart: true, .. } => {
            Route::SmartPlaylists
        }
        _ => return None,
    }))
}

/// The navigation entry a page belongs to.
pub(super) fn section(route: &Route) -> &'static str {
    match route {
        Route::Home
        | Route::NewlyAdded
        | Route::RecentlyReleased
        | Route::RecentlyPlayed
        | Route::MostPlayed
        | Route::GenreDetail(_)
        | Route::QuickMix(_) => "Home",
        Route::Favorites => "Favorites",
        Route::Albums | Route::AlbumDetail(_) => "Albums",
        Route::Artists
        | Route::AlbumArtists
        | Route::ArtistDetail(_)
        | Route::AlbumArtistDetail(_)
        | Route::ArtistDiscography(_)
        | Route::AlbumArtistDiscography(_)
        | Route::ArtistTracks(_)
        | Route::AlbumArtistTracks(_)
        | Route::ArtistFavoriteTracks(_)
        | Route::AlbumArtistFavoriteTracks(_)
        | Route::ArtistOtherTracks(_)
        | Route::AlbumArtistOtherTracks(_) => "Artists",
        Route::Playlists
        | Route::PlaylistDetail(_)
        | Route::PlaylistFolder { smart: false, .. } => "Playlists",
        Route::SmartPlaylists
        | Route::SmartPlaylistDetail(_)
        | Route::PlaylistFolder { smart: true, .. } => "SmartPlaylists",
        Route::Radio => "Radio",
        _ => "Tracks",
    }
}

/// A page's JSON: its rows under its list's name, the order it read in, and with `total` its
/// length. Track pages carry their columns; album pages their disc sections; an artist's
/// albums their release sections, and the artist's page its favorite tracks with the page
/// that lists them; playlist pages their name.
pub(super) fn json(products: &ProductHandles, opened: &Opened, limit: usize, total: bool) -> Value {
    let (sort, descending) = opened.view.order();
    let listed = |rows: &[Row], fields: &[LibraryField]| {
        let rows = rows.iter().map(|row| {
            let mut value = row_json(products, row, true, &opened.token);
            value["fields"] = field_texts(row, fields);
            value
        });
        rows.collect::<Vec<_>>()
    };
    let fields = fields(products, &opened.token);
    let mut rows = listed(&opened.rows, &fields);
    for (row, lyrics) in rows.iter_mut().zip(&opened.lyrics) {
        if let Some(lyrics) = lyrics {
            row["lyrics"] = lyrics_json(lyrics);
        }
    }
    // A Search page's count grows as its server finds more: it comes with every window.
    let search = search_json(opened);
    let total = total || search.is_some();
    let mut value = json!({
        "sort":sort_name(opened.token.list(), sort),"descending":descending,
        "total":total.then(|| opened.total()),"offset":opened.offset,"limit":limit,"page":opened.token,
    });
    value[rows_name(&opened.token)] = rows.into();
    if let Some(search) = search {
        value["search"] = search;
        if opened.token.section == Some(SearchSection::Stations) {
            value["stations"] = (opened.stations.iter())
                .map(|station| stations::station_json(products, station))
                .collect();
        }
        if opened.token.section == Some(SearchSection::Plugins) {
            value["found"] = (opened.found.iter())
                .map(|found| crate::search::found_json(products, found))
                .collect();
        }
    }
    if let Some(missed) = &opened.missed {
        value["missed"] = missed.clone();
    }
    if !opened.token.cards() {
        value["columns"] = json!(fields);
    }
    match &opened.token.route {
        Route::AlbumDetail(_) => {
            value["album_tracks"] = true.into();
            value["disc_sections"] = json!(opened.view.disc_sections());
        }
        Route::PlaylistDetail(_) => {
            value["name"] = json!(match &opened.header {
                Some(Header::Playlist(playlist)) => Some(&playlist.name),
                _ => None,
            });
        }
        route if releases(route) => {
            value["release_sections"] = release_sections(&opened.view)
                .into_iter()
                .map(|(index, title, total)| json!({"index":index,"title":title,"total":total}))
                .collect();
            for (section, (rows_key, page_key)) in ArtistTrackSection::ALL.into_iter().zip([
                ("favorite_tracks", "favorites_page"),
                ("other_tracks", "other_page"),
            ]) {
                if let Some(page) = section_page(&opened.token, section) {
                    let rows = &opened.sections[section as usize];
                    value[rows_key] = listed(rows, &self::fields(products, &page)).into();
                    value[page_key] = json!(page);
                }
            }
        }
        _ => {}
    }
    value
}

/// A Quick mix tile as `{entry, title, icon}`.
fn quick_mix_json(mix: &rufin_core::view::QuickMixTile) -> Value {
    json!({"entry":mix.entry,"title":mix.title,"icon":mix.icon})
}

/// Home's sections in core's order and titles, or only `block`'s.
pub(super) fn home_sections(
    view: &View,
    block: Option<library::HomeBlockKind>,
) -> Vec<HomeSection> {
    view.home_sections()
        .unwrap_or_default()
        .into_iter()
        .filter(|section| block.is_none_or(|block| section.block() == Some(block)))
        .collect()
}

/// A Home section's rows, each with the title Home gives it.
pub(super) fn home_rows(section: &HomeSection) -> Vec<(Row, String, &'static [LibraryField])> {
    use rufin_core::settings::layout::{
        HOME_ALBUM_FIELDS, HOME_ARTIST_FIELDS, HOME_GENRE_FIELDS, HOME_TRACK_FIELDS,
    };
    use rufin_core::view::HomeItem;
    match section {
        // The album before the one shown, the one shown, and the one after.
        HomeSection::Showcase(showcase) => [&showcase.previous, &showcase.current, &showcase.next]
            .map(|album| {
                (
                    Row::Album(album.album.clone()),
                    album.title.clone(),
                    &HOME_ALBUM_FIELDS[..],
                )
            })
            .into(),
        HomeSection::Genres(genres) => genres
            .iter()
            .map(|genre| {
                (
                    Row::Tag(genre.clone()),
                    genre.name.clone(),
                    &HOME_GENRE_FIELDS[..],
                )
            })
            .collect(),
        _ => section
            .items()
            .into_iter()
            .map(|item| match item {
                HomeItem::Track(track) => {
                    (Row::Track(track.track), track.title, &HOME_TRACK_FIELDS[..])
                }
                HomeItem::Album(album) => {
                    (Row::Album(album.album), album.title, &HOME_ALBUM_FIELDS[..])
                }
                HomeItem::Artist(artist) => {
                    let name = artist.name.clone();
                    (Row::Artist(*artist), name, &HOME_ARTIST_FIELDS[..])
                }
            })
            .collect(),
    }
}

/// Home's JSON: `{sections: [{block, title, items}]}`, Quick mix's with its `tiles`.
pub(super) fn home_json(
    products: &ProductHandles,
    scope: &PageToken,
    sections: &[HomeSection],
) -> Value {
    let sections = sections
        .iter()
        .map(|section| {
            let items = home_rows(section)
                .into_iter()
                .map(|(row, title, fields)| {
                    let mut value = row_json(products, &row, !matches!(row, Row::Tag(_)), scope);
                    value[if matches!(row, Row::Tag(_)) {
                        "name"
                    } else {
                        "title"
                    }] = title.into();
                    value["fields"] = field_texts(&row, fields);
                    value
                })
                .collect::<Vec<_>>();
            let mut value = json!({"title":section.title(),"items":items});
            if let Some(block) = section.block() {
                value["block"] = json!(block);
            }
            if let HomeSection::QuickMix(tiles) = section {
                value["tiles"] = tiles.iter().map(quick_mix_json).collect();
            }
            value
        })
        .collect::<Vec<_>>();
    json!({"sections":sections})
}
