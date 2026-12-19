use super::*;
use askama::Template;
use library::{PlaylistListRow, Row};
use rufin_core::menu::Menu;

#[path = "../../../web/gettext.rs"]
mod web_gettext;

/// The web client's scripts and styles.
#[derive(rust_embed::Embed)]
#[folder = "../../web"]
#[include = "*.js"]
#[include = "*.css"]
struct WebFiles;

/// The action icons GTK uses, by their file names.
#[derive(rust_embed::Embed)]
#[folder = "../../resources/icons/hicolor/scalable/actions"]
struct Icons;

async fn translations() -> Response<Body> {
    static MESSAGES: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    let messages = MESSAGES.get_or_init(|| {
        WebFiles::iter()
            .filter(|path| path.ends_with(".js"))
            .filter_map(|path| WebFiles::get(&path))
            .flat_map(|file| web_gettext::messages(&String::from_utf8_lossy(&file.data)))
            .collect()
    });
    let translated: std::collections::BTreeMap<_, _> = messages
        .iter()
        .map(|message| (message, localization::tr(message)))
        .collect();
    Response::builder()
        .header("content-type", "text/javascript; charset=utf-8")
        .header("cache-control", "no-store")
        .body(Body::from(format!(
            "export const messages = {};",
            serde_json::to_string(&translated).expect("translated strings")
        )))
        .expect("translation headers")
}

#[derive(Template)]
#[template(path = "index.html")]
struct Index<'a> {
    pub version: String,
    pub avatars: &'static [rufin_core::room::RoomAvatarSet],
    pub page: &'a Page,
}

/// What a page's forms carry back: the browser session's form token and the page to return to.
pub(super) struct Form {
    csrf: String,
    return_to: String,
}

/// A field a list shows: a card's label or a track list's column, with its header's title,
/// class and icon.
struct Column {
    field: LibraryField,
    title: String,
    class: &'static str,
    icon: &'static str,
    /// The order a click on the header reads the list in; none when the column does not sort it.
    sort: Option<ColumnSort>,
}

struct ColumnSort {
    name: &'static str,
    descending: bool,
    /// Whether the list reads in this column's order now, and descending.
    current: Option<bool>,
}

impl ColumnSort {
    fn aria(&self) -> &'static str {
        match self.current {
            Some(true) => "descending",
            Some(false) => "ascending",
            None => "none",
        }
    }
}

impl Column {
    fn new(field: LibraryField) -> Self {
        let (class, icon) = match field {
            LibraryField::RowIndex => ("number", ""),
            LibraryField::Album => ("album", ""),
            LibraryField::Duration => ("duration", "rufin-preferences-system-time-symbolic"),
            LibraryField::Favorite => ("favorite", "rufin-heart-outline-symbolic"),
            LibraryField::Tools => ("actions", ""),
            _ => ("", ""),
        };
        Self {
            field,
            title: rufin_core::settings::presentation::library_column_title(field)
                .map(localization::tr)
                .unwrap_or_default(),
            class,
            icon,
            sort: None,
        }
    }

    /// Lets the header sort list `list`, which reads in `order`, as GTK's does.
    fn sorting(mut self, list: LibraryListKey, order: (LibraryField, bool)) -> Self {
        let mut settings = rufin_core::settings::LibraryListSettings::for_key(list);
        (settings.sort_key, settings.descending) = order;
        if settings.sort_by_column(list, self.field) {
            self.sort = Some(ColumnSort {
                name: sort_name(list, settings.sort_key),
                descending: settings.descending,
                current: (settings.sort_key == order.0).then_some(order.1),
            });
        }
        self
    }
}

/// A row as the page shows it.
struct Shown<'a> {
    row: Row,
    /// Its title: Home rows have their own.
    title: String,
    /// Its JSON for the script: the row, its menu and the page it opens.
    data: Value,
    fields: Vec<(LibraryField, String)>,
    menu: Menu,
    /// The link it opens; empty for tracks.
    href: String,
    /// What its Play buttons post: the list from it, or the page it opens.
    play: String,
    previews: Vec<String>,
    /// Its position in its list.
    index: usize,
    /// The heading above it: a disc's on an album page, a release group's among an artist's
    /// albums.
    heading: Option<String>,
    menu_id: String,
    form: &'a Form,
    /// A track's, album's or artist's rating, 0 to 10; other rows take none.
    rating: Option<i64>,
    /// Whether its stars take halves, as its source rates.
    half_stars: bool,
    /// A Search page's track's lyrics that a lyrics search matched, each part with whether it
    /// matched.
    lyrics: Vec<(String, bool)>,
}

/// A row's JSON for the page's script: what the API lists for it, with `art` its pictures'
/// previews, its menu, the page it opens and the page it plays, as core gives them for a row of
/// `view`'s page or for a row outside a page; each keeps the source and music folder of
/// `scope`. A track has no page it plays.
pub(super) fn row_data(
    products: &ProductHandles,
    row: &Row,
    art: bool,
    menu: &Menu,
    scope: &page::PageToken,
    view: Option<&rufin_core::view::View>,
) -> Value {
    use rufin_core::route::Route;
    use rufin_core::view::PlayTarget;
    let mut value = page::row_json(products, row, art, scope);
    value["menu"] = json!(menu);
    menu_parts(products, row, &mut value);
    let (route, target) = match view {
        Some(view) => (view.row_route(row), view.row_target(row)),
        None => (Route::of_row(row), PlayTarget::of_row(row)),
    };
    if let Some(route) = route {
        value["page"] = json!(scope.at(route));
    }
    if let Some(PlayTarget::Route(route)) = target {
        // The collection the card plays, which shows it playing while the page's playback
        // names it among its contexts.
        value["playing_context"] = json!(rufin_core::view::context_base(&route));
        value["play"] = json!(scope.at(route));
    }
    value
}

/// What a row's menu draws beside its actions: its header, and whether its rating takes half
/// stars.
pub(super) fn menu_parts(products: &ProductHandles, row: &Row, value: &mut Value) {
    if let Some(header) = rufin_core::menu::header(row) {
        value["header"] = json!(header);
    }
    let rated = match row {
        Row::Track(track) | Row::AlbumTrack { track, .. } => {
            Some((track.media_uri.as_str(), track.source_id.as_deref()))
        }
        Row::Album(album) | Row::AlbumHeading(album) => Some((album.media_uri.as_str(), None)),
        Row::Artist(artist) => Some((artist.media_uri.as_str(), None)),
        _ => None,
    };
    if let Some((uri, source)) = rated {
        value["half_stars"] = json!(
            products
                .source
                .list_sources()
                .half_stars_enabled(uri, source)
        );
    }
}

impl<'a> Shown<'a> {
    fn new(
        products: &ProductHandles,
        settings: &rufin_core::settings::app::Settings,
        list: &page::PageToken,
        view: Option<&rufin_core::view::View>,
        row: Row,
        art: bool,
        title: Option<String>,
        fields: &[LibraryField],
        index: usize,
        menu_id: String,
        form: &'a Form,
    ) -> Self {
        let menu = rufin_core::menu::menu(&products.source, settings, &row);
        let rating = match &row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => Some(track.state.rating),
            Row::Album(album) | Row::AlbumHeading(album) => Some(album.state.rating),
            Row::Artist(artist) => Some(artist.state.rating),
            _ => None,
        }
        .map(|rating| rating.unwrap_or(0));
        let mut data = row_data(products, &row, art, &menu, list, view);
        let half_stars = data["half_stars"].as_bool().unwrap_or(false);
        if let Some(title) = &title {
            data[if matches!(row, Row::Tag(_)) {
                "name"
            } else {
                "title"
            }] = json!(title);
        }
        data["index"] = json!(index);
        let href = match &data["page"] {
            Value::Null => String::new(),
            page => link(&HashMap::from([("page".to_owned(), page.to_string())])),
        };
        // A track names its place on its list, anchored on the track and entry it shows, and
        // core's row rule decides what that plays; another row plays the page core gives it.
        let play = match (&row, &data["play"]) {
            (Row::Track(track) | Row::AlbumTrack { track, .. }, _) => json!({
                "page": list,
                "index": index,
                "anchor_uri": track.media_uri,
                "anchor_entry": track.entry.as_ref().map(|entry| entry.key),
            }),
            (_, Value::Null) => json!({}),
            (_, page) => json!({ "page": page }),
        }
        .to_string();
        let previews = data["artwork_previews"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|preview| preview.as_str().unwrap_or_default().to_owned())
            .collect();
        Self {
            title: title.unwrap_or_else(|| {
                rufin_core::settings::presentation::row_field(&row, LibraryField::Title)
            }),
            fields: fields
                .iter()
                .map(|field| {
                    (
                        *field,
                        rufin_core::settings::presentation::row_field(&row, *field),
                    )
                })
                .collect(),
            menu,
            data,
            href,
            play,
            previews,
            index,
            heading: None,
            menu_id,
            form,
            row,
            rating,
            half_stars,
            lyrics: Vec::new(),
        }
    }

    /// Its rating, 0 to 10; 0 when unrated.
    fn rating_value(&self) -> i64 {
        self.rating.unwrap_or(0)
    }

    fn kind(&self) -> &'static str {
        match &self.row {
            Row::Track(_) | Row::AlbumTrack { .. } => "track",
            Row::Album(_) | Row::AlbumHeading(_) => "album",
            Row::Artist(_) => "artist",
            Row::Tag(tag) if tag.kind == library::TagKind::Genre => "genre",
            Row::Tag(_) => "mood",
            Row::Playlist(PlaylistListRow::Playlist(_)) => "playlist",
            Row::Playlist(PlaylistListRow::SmartPlaylist(_)) => "smart-playlist",
            Row::Playlist(PlaylistListRow::Folder(_)) => "playlist-folder",
            Row::Folder(_) => "folder",
        }
    }

    fn uri(&self) -> &str {
        match &self.row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => &track.media_uri,
            Row::Album(album) | Row::AlbumHeading(album) => &album.media_uri,
            Row::Artist(artist) => &artist.media_uri,
            Row::Tag(tag) => &tag.media_uri,
            _ => "",
        }
    }

    fn favorite(&self) -> bool {
        match &self.row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => track.state.favorite,
            Row::Album(album) | Row::AlbumHeading(album) => album.state.favorite,
            Row::Artist(artist) => artist.state.favorite,
            _ => false,
        }
    }

    /// What its heart posts: the opposite favorite.
    fn favorite_payload(&self) -> String {
        json!({"kind":self.kind(),"uri":self.uri(),"favorite":!self.favorite()}).to_string()
    }

    /// The track has a picture to play.
    fn video(&self) -> bool {
        matches!(&self.row, Row::Track(track) | Row::AlbumTrack { track, .. } if track.has_video)
    }

    fn artist(&self) -> &str {
        match &self.row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => &track.artist,
            Row::Album(album) | Row::AlbumHeading(album) => &album.artist,
            _ => "",
        }
    }

    fn track_number(&self) -> i64 {
        match &self.row {
            Row::Track(track) | Row::AlbumTrack { track, .. } => track.track_number,
            _ => 0,
        }
    }

    fn year(&self) -> i64 {
        match &self.row {
            Row::Album(album) | Row::AlbumHeading(album) => album.year.unwrap_or_default(),
            _ => 0,
        }
    }

    fn summary(&self) -> Option<library::CollectionShown<'_>> {
        self.row.collection()
    }

    fn track_count(&self) -> String {
        localization::track_count_text(
            self.summary()
                .map_or(0, |shown| shown.track_count.max(0) as u64),
        )
    }

    fn long_duration(&self) -> String {
        rufin_core::settings::presentation::format_duration_units(
            self.summary()
                .map_or(0, |shown| (shown.duration_millis.max(0) / 1000) as u32),
        )
    }

    /// The text the row shows for `field`.
    fn cell(&self, field: &LibraryField) -> &str {
        self.fields
            .iter()
            .find(|(shown, _)| shown == field)
            .map_or("", |(_, text)| text.as_str())
    }

    /// The fields with text, in its list's order, and its rating, which a change can fill.
    fn labels(&self) -> Vec<(LibraryField, &str)> {
        self.fields
            .iter()
            .filter(|(field, text)| !text.is_empty() || *field == LibraryField::UserRating)
            .map(|(field, text)| (*field, text.as_str()))
            .collect()
    }

    /// Whether its picture is a mosaic of its tracks' covers.
    fn mosaic(&self) -> bool {
        self.data_count() > 1
    }

    fn data_count(&self) -> usize {
        self.summary().map_or(0, |shown| shown.artwork.len())
    }

    fn preview_tiles(&self) -> Vec<&str> {
        let count = self.previews.len().max(1);
        (0..if self.mosaic() { 4 } else { 1 })
            .map(|part| self.previews.get(part % count).map_or("", String::as_str))
            .collect()
    }

    /// Its picture for pages without scripts.
    fn artwork(&self) -> String {
        let query = match &self.row {
            Row::Playlist(PlaylistListRow::Playlist(playlist)) => {
                ("playlist", playlist.playlist_key.raw().to_string())
            }
            Row::Playlist(PlaylistListRow::SmartPlaylist(smart)) => {
                ("smart_playlist", smart.smart_playlist_key.raw().to_string())
            }
            _ => ("uri", self.uri().to_owned()),
        };
        format!(
            "/api/artwork?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair(query.0, &query.1)
                .finish()
        )
    }
}

/// A showcase: Home's, or a detail page's header. A gradient band with the cover over its
/// edge, the title, the facts, the genres and the buttons.
struct Head<'a> {
    /// The row it shows, with its favorite, edit and menu; a Quick mix page shows an entry,
    /// which is no row, and offers its actions as buttons, and an artist's sub-page shows
    /// none.
    row: Option<Shown<'a>>,
    title: String,
    /// Its kind, as the script reads it.
    kind: &'static str,
    /// Its JSON for the script: its row's, or the entry's; with its menu and the page it plays.
    data: Value,
    /// What its Play posts.
    play: String,
    menu: Menu,
    /// Whether its picture is a mosaic, and the previews of its tiles.
    mosaic: bool,
    tiles: Vec<String>,
    /// Its picture for pages without scripts.
    artwork: String,
    form: &'a Form,
    home: bool,
    /// An album's artist, under its title.
    artist: Option<String>,
    /// The sub-page an artist's band heads, under the artist's name: the band alone, with no
    /// cover and no buttons.
    section: Option<String>,
    facts: Vec<(&'static str, String)>,
    /// An artist's counts, which open its albums and its tracks: each one's icon, text and
    /// page.
    counts: Vec<(&'static str, String, String)>,
    /// Each genre's name and the page it opens.
    genres: Vec<(String, String)>,
    /// The links in the band's corner; Home's header and an artist's sub-page have none.
    links: Vec<HeadLink>,
    /// The band's gradient stops, from the cover's preview.
    band: String,
}

/// A link in a detail header's corner: an external site, or a playlist's source.
struct HeadLink {
    title: String,
    /// Its picture's address.
    image: String,
    /// A playlist's source without a page of its own only shows its picture.
    url: Option<String>,
}

/// The address of the picture core names `icon`: a site's or a source's.
pub(super) fn link_image(icon: &str) -> Option<String> {
    match icon.strip_prefix("app.rufin.rufin.")?.split_once('.')? {
        ("external", site) => Some(format!("/site-icons/{site}")),
        ("source", "opensubsonic") => Some("/source-icons/subsonic".to_owned()),
        ("source", kind) => Some(format!("/source-icons/{kind}")),
        _ => None,
    }
}

/// The links `header`'s page shows, as GTK's: an album's and an artist's external sites, and a
/// playlist's source. A folder is no link a browser can open.
fn head_links(
    products: &ProductHandles,
    settings: &rufin_core::settings::app::Settings,
    header: &library::Header,
) -> Vec<HeadLink> {
    use rufin_core::detail_links::{self, DetailLink};
    let sites = &settings.application.external_site_links;
    let source = |uri: &str| {
        library::source_entity_parts(uri)
            .and_then(|(source_id, _, _)| products.source.configuration(&source_id))
    };
    let shown = |links: Vec<DetailLink>| {
        links
            .into_iter()
            .filter_map(|link| {
                Some(HeadLink {
                    image: link_image(link.icon_name)?,
                    title: localization::tr(link.title),
                    url: Some(link.url?),
                })
            })
            .collect()
    };
    match header {
        library::Header::Album(album) => shown(detail_links::album_external_links(
            sites,
            source(&album.row.media_uri).as_ref(),
            album,
        )),
        library::Header::Artist(artist) => shown(detail_links::artist_external_links(
            sites,
            source(&artist.row.media_uri).as_ref(),
            artist,
        )),
        library::Header::Playlist(playlist) => playlist
            .source_id
            .as_ref()
            .and_then(|id| {
                products
                    .source
                    .configuration(&sources::SourceId::new(id.clone()))
            })
            .and_then(|source| {
                let icon = rufin_core::runtime::source::source_kind_icon_name(&source.kind)?;
                Some(HeadLink {
                    image: link_image(icon)?,
                    url: source.detail_web_url("playlist", &playlist.object_id).ok(),
                    title: source.name,
                })
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

impl<'a> Head<'a> {
    fn new(
        products: &ProductHandles,
        settings: &rufin_core::settings::app::Settings,
        scope: &page::PageToken,
        row: Row,
        title: Option<String>,
        home: bool,
        links: Vec<HeadLink>,
        form: &'a Form,
    ) -> Self {
        use library::GenreKey;
        let row = Shown::new(
            products,
            settings,
            scope,
            None,
            row,
            true,
            title,
            &[],
            0,
            "media-menu-showcase".to_owned(),
            form,
        );
        let genre = |(name, key): (&str, GenreKey)| {
            let page = scope.at(rufin_core::route::Route::GenreDetail(key));
            (name.to_owned(), page.json())
        };
        let (facts, counts, genres): (Vec<_>, Vec<_>, Vec<_>) = match &row.row {
            Row::Album(album) | Row::AlbumHeading(album) => (
                [
                    (row.year() > 0)
                        .then(|| ("rufin-x-office-calendar-symbolic", row.year().to_string())),
                    Some(("rufin-tracks-symbolic", row.track_count())),
                    Some((
                        "rufin-preferences-system-time-symbolic",
                        row.long_duration(),
                    )),
                ]
                .into_iter()
                .flatten()
                .collect(),
                Vec::new(),
                album
                    .links
                    .genres
                    .iter()
                    .map(|link| genre((&link.name, link.genre_key)))
                    .collect(),
            ),
            Row::Artist(artist) => {
                use rufin_core::route::Route;
                let uri = artist.media_uri.clone();
                let (albums, tracks) = if artist.album_artist {
                    (
                        Route::AlbumArtistDiscography(uri.clone()),
                        Route::AlbumArtistTracks(uri),
                    )
                } else {
                    (
                        Route::ArtistDiscography(uri.clone()),
                        Route::ArtistTracks(uri),
                    )
                };
                (
                    Vec::new(),
                    vec![
                        (
                            "rufin-albums-symbolic",
                            localization::album_count_text(artist.summary.album_count.max(0) as u64),
                            scope.at(albums).json(),
                        ),
                        (
                            "rufin-tracks-symbolic",
                            row.track_count(),
                            scope.at(tracks).json(),
                        ),
                    ],
                    Vec::new(),
                )
            }
            other => (
                row.summary().map_or_else(
                    || collection_facts(0, 0),
                    |shown| collection_facts(shown.track_count, shown.duration_millis),
                ),
                Vec::new(),
                match other {
                    Row::Playlist(PlaylistListRow::Playlist(playlist)) => playlist
                        .genres
                        .iter()
                        .map(|link| genre((&link.name, link.genre_key)))
                        .collect(),
                    _ => Vec::new(),
                },
            ),
        };
        let band = band(
            products,
            settings,
            row.summary()
                .and_then(|shown| shown.artwork.first().copied()),
        );
        Self {
            title: row.title.clone(),
            kind: row.kind(),
            data: row.data.clone(),
            play: row.play.clone(),
            menu: row.menu.clone(),
            mosaic: row.mosaic(),
            tiles: row.preview_tiles().into_iter().map(str::to_owned).collect(),
            artwork: row.artwork(),
            form,
            artist: matches!(row.row, Row::Album(_) | Row::AlbumHeading(_))
                .then(|| row.artist().to_owned()),
            section: None,
            row: Some(row),
            home,
            facts,
            counts,
            genres,
            links,
            band,
        }
    }

    /// A Quick mix page's header, as a smart playlist's shows one: its name, its picture and
    /// its facts; its menu is core's Quick mix menu of what `page` lists, its Radio starting
    /// from `first`, the first track listed.
    fn quick_mix(
        products: &ProductHandles,
        settings: &rufin_core::settings::app::Settings,
        page: &page::PageToken,
        mix: &library::QuickMixRow,
        first: Option<&Row>,
        form: &'a Form,
    ) -> Self {
        let first = match first {
            Some(Row::Track(track) | Row::AlbumTrack { track, .. }) => {
                Some(track.media_uri.clone())
            }
            _ => None,
        };
        let shown = rufin_core::menu::quick_mix(settings, first.clone(), Some(mix.downloaded()));
        // Its header's buttons show every entry, as a row's header does.
        let menu = rufin_core::menu::quick_mix_swipes(first, Some(mix.downloaded()));
        let previews = artwork_previews(products, mix.artwork_binding.iter())
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect::<Vec<_>>();
        let picture = mix.artwork_binding.as_deref().map(media::picture);
        Self {
            row: None,
            title: mix.name.clone(),
            kind: "quick-mix",
            data: json!({"kind":"quick-mix","entry":mix.entry,"title":mix.name,"track_count":mix.track_count,
                "duration_ms":mix.duration_millis,"picture":picture,"artwork_count":previews.len(),
                "artwork_previews":previews,"menu":shown,"play":page}),
            play: json!({ "page": page }).to_string(),
            menu,
            mosaic: false,
            tiles: vec![previews.first().cloned().unwrap_or_default()],
            artwork: picture.map_or_else(String::new, |picture| {
                format!("/api/artwork?picture={picture}")
            }),
            form,
            home: false,
            artist: None,
            section: None,
            facts: collection_facts(mix.track_count, mix.duration_millis),
            counts: Vec::new(),
            genres: Vec::new(),
            links: Vec::new(),
            band: band(products, settings, mix.artwork_binding.as_deref()),
        }
    }

    /// Starts its Radio from `first`, the first track its page lists: a smart playlist's, as
    /// GTK's.
    fn radio_from(&mut self, first: Option<&Row>) {
        self.menu.radio = first.and_then(rufin_core::menu::radio_seed);
        self.data["menu"] = json!(self.menu);
    }

    /// Makes it the band of the artist's sub-page `section`, as GTK's: the artist's name over
    /// the sub-page's, with no cover, counts or buttons.
    fn sub_page(&mut self, section: &str) {
        self.section = Some(localization::tr(section));
        self.row = None;
        self.counts.clear();
    }
}

/// A collection's facts: how many tracks it has and how long they play.
fn collection_facts(tracks: i64, millis: i64) -> Vec<(&'static str, String)> {
    vec![
        (
            "rufin-tracks-symbolic",
            localization::track_count_text(tracks.max(0) as u64),
        ),
        (
            "rufin-preferences-system-time-symbolic",
            rufin_core::settings::presentation::format_duration_units(
                (millis.max(0) / 1000) as u32,
            ),
        ),
    ]
}

/// The header of the page `opened` opens, with its first rows.
fn page_head<'a>(
    products: &ProductHandles,
    settings: &rufin_core::settings::app::Settings,
    opened: &page::Opened,
    form: &'a Form,
) -> Option<Head<'a>> {
    use library::Header;
    let header = opened.header.as_ref().filter(|_| opened.offset == 0)?;
    let token = &opened.token;
    let row = match header {
        Header::QuickMix(mix) => {
            return Some(Head::quick_mix(
                products,
                settings,
                token,
                mix,
                opened.rows.first(),
                form,
            ));
        }
        Header::Album(album) => Row::Album(album.row.clone()),
        Header::Artist(artist) => Row::Artist(artist.row.clone()),
        Header::Tag(tag) => Row::Tag(tag.clone()),
        Header::Playlist(playlist) => {
            Row::Playlist(PlaylistListRow::Playlist((**playlist).clone()))
        }
        Header::Smart(smart) => Row::Playlist(PlaylistListRow::SmartPlaylist((**smart).clone())),
    };
    let section = page::artist_section(&token.route);
    let mut head = Head::new(
        products,
        settings,
        token,
        row,
        Some(page::name(header)),
        false,
        match section {
            Some(_) => Vec::new(),
            None => head_links(products, settings, header),
        },
        form,
    );
    if let Header::Smart(_) = header {
        head.radio_from(opened.rows.first());
    }
    // An artist with videos has their tracks with one a press away.
    if let Some(videos) = opened.view.artist_videos() {
        let mut page = token.at(videos.list.route);
        page.options.filters = videos.list.filters;
        head.counts.push((
            "rufin-video-x-generic-symbolic",
            localization::video_count_text(videos.count),
            page.json(),
        ));
    }
    if let Some(section) = section {
        head.sub_page(section);
    }
    Some(head)
}

#[derive(Template)]
#[template(path = "showcase.html")]
struct ShowcaseFragment<'a> {
    head: Option<Head<'a>>,
}

/// Home's showcase at `showcase`, as the step that landed there answers it.
pub(super) fn showcase(
    products: &ProductHandles,
    scope: &page::PageToken,
    showcase: Option<&library::HomeShowcase>,
    form: &Form,
) -> Result<String, Error> {
    let settings = products.settings.load();
    ShowcaseFragment {
        head: showcase.map(|showcase| {
            Head::new(
                products,
                &settings,
                scope,
                Row::Album(showcase.current.album.clone()),
                Some(showcase.current.title.clone()),
                true,
                Vec::new(),
                form,
            )
        }),
    }
    .render()
    .map_err(internal)
}

/// An artist page's track section, rows of the page that lists them: `kind` names it to the
/// script.
struct TrackSection<'a> {
    kind: &'static str,
    title: String,
    rows: Vec<Shown<'a>>,
    columns: Vec<Column>,
    /// Their page as the script reads it, and a link that opens it.
    page: String,
    href: String,
}

#[derive(Template)]
#[template(path = "library.html")]
struct Library<'a> {
    /// The page's header, with its first rows.
    head: Option<Head<'a>>,
    /// A Search page's stations, as the Radio page's cards, Compact cards as it chose; `add`
    /// is what the + of one Rufin lists says.
    stations: Vec<StationCard<'a>>,
    compact: bool,
    add: String,
    /// What the page says when it lists nothing.
    empty: String,
    /// A Search page's mode, section and tabs as JSON, as [`page::search_json`] gives them;
    /// empty on other pages.
    search: String,
    form: &'a Form,
    /// An artist page's track sections that have tracks, with its first rows.
    sections: Vec<TrackSection<'a>>,
    rows: Vec<Shown<'a>>,
    columns: Vec<Column>,
    cards: bool,
    album_tracks: bool,
    /// The page as the script reads it.
    page: String,
    /// Its list's Size, as `size_style` gives it.
    size: String,
    title: String,
    back: String,
    section: &'static str,
    sort: &'static str,
    descending: bool,
    sorts: String,
    total: String,
    name: String,
    play: bool,
    writable: bool,
    playlists: bool,
    /// The menu of selected tracks, as JSON.
    selection_menu: String,
    /// The filters the page offers, the ones it has on and their chips, as JSON.
    filters: String,
    /// What committed while the page read, as JSON; empty when nothing did.
    missed: String,
}

/// A track list's columns: its list's row fields. Track rows carry no artwork, so an Image
/// field shows no column. With `sorting`, the list and its order, the headers sort it.
fn columns(
    fields: &[LibraryField],
    sorting: Option<(LibraryListKey, (LibraryField, bool))>,
) -> Vec<Column> {
    fields
        .iter()
        .filter(|field| **field != LibraryField::Image)
        .map(|field| {
            let column = Column::new(*field);
            match sorting {
                Some((list, order)) => column.sorting(list, order),
                None => column,
            }
        })
        .collect()
}

/// An open list page as HTML.
pub(super) fn library(
    products: &ProductHandles,
    opened: &page::Opened,
    total: bool,
    form: &Form,
) -> Result<String, Error> {
    let settings = products.settings.load();
    let token = &opened.token;
    let fields = page::fields(products, token);
    let cards = token.cards();
    let header = opened.header.as_ref();
    let search = page::search_json(opened);
    let shown =
        |list: &page::PageToken, rows: &[Row], fields: &[LibraryField], offset, menu: &str| {
            let rows = rows.iter().enumerate().map(|(position, row)| {
                let index = offset + position;
                Shown::new(
                    products,
                    &settings,
                    list,
                    Some(&opened.view),
                    row.clone(),
                    true,
                    None,
                    fields,
                    index,
                    format!("media-menu-{menu}-{index}"),
                    form,
                )
            });
            rows.collect::<Vec<_>>()
        };
    let mut rows = shown(token, &opened.rows, &fields, opened.offset, "library");
    for (row, lyrics) in rows.iter_mut().zip(&opened.lyrics) {
        row.lyrics = lyrics.as_ref().map_or_else(Vec::new, |lyrics| {
            (lyrics.parts.iter())
                .map(|part| (part.text.clone(), part.highlighted))
                .collect()
        });
    }
    // An album's discs and an artist's release groups head the rows they start at.
    let disc_titles = match header {
        Some(library::Header::Album(album)) => album.metadata.disc_titles.as_slice(),
        _ => &[],
    };
    let mut headings: HashMap<usize, String> = (opened.view.disc_sections().iter())
        .map(|(start, disc)| {
            let heading = rufin_core::settings::presentation::disc_heading(*disc, disc_titles);
            (*start as usize, heading)
        })
        .chain(
            page::release_sections(&opened.view)
                .into_iter()
                .map(|(start, title, _)| (start, title)),
        )
        .collect();
    for row in &mut rows {
        row.heading = headings.remove(&row.index);
    }
    let sections = rufin_core::view::ArtistTrackSection::ALL
        .into_iter()
        .filter(|_| opened.offset == 0)
        .filter_map(|section| {
            let rows = &opened.sections[section as usize];
            let page = page::section_page(token, section).filter(|_| !rows.is_empty())?;
            let fields = page::fields(products, &page);
            let (kind, context) = match section {
                rufin_core::view::ArtistTrackSection::Favorites => ("favorites", "favorite"),
                rufin_core::view::ArtistTrackSection::Other => ("other", "other"),
            };
            Some(TrackSection {
                kind,
                title: localization::tr(
                    rufin_core::settings::presentation::artist_track_section_title(section),
                ),
                rows: shown(&page, rows, &fields, 0, context),
                columns: columns(&fields, None),
                href: link(&HashMap::from([("page".to_owned(), page.anew().json())])),
                page: page.json(),
            })
        })
        .collect();
    let (sort, descending) = opened.view.order();
    let list = token.list();
    // Search results keep their ranking: the page offers no order.
    let (sort_shown, sorts) = match search {
        Some(_) => ("definition", Vec::new()),
        None => (sort_name(list, sort), translated_sorts(list)),
    };
    Library {
        head: page_head(products, &settings, opened, form),
        sections,
        rows,
        // Search results keep their ranking.
        columns: if cards {
            Vec::new()
        } else {
            columns(
                &fields,
                (token.route != rufin_core::route::Route::Search)
                    .then_some((list, (sort, descending))),
            )
        },
        cards,
        album_tracks: matches!(token.route, rufin_core::route::Route::AlbumDetail(_)),
        page: token.json(),
        size: size_style(settings.library_list(list).display.size),
        title: page::title(products, token, header),
        back: page::parent(token).map_or_else(String::new, |parent| parent.json()),
        section: page::section(&token.route),
        sort: sort_shown,
        descending,
        sorts: json!(sorts).to_string(),
        // A Search page's count grows as its server finds more: it comes with every window.
        total: (total || search.is_some())
            .then(|| opened.total().to_string())
            .unwrap_or_default(),
        stations: (opened.stations.iter())
            .map(|station| StationCard::new(products, station))
            .collect(),
        compact: settings.application.radio.compact_cards,
        add: localization::tr("Add"),
        // As GTK's Search page: what to do before a query, and what an empty section says.
        empty: localization::tr(match search {
            Some(_) if token.options.filter.trim().is_empty() => "Type to search",
            Some(_) => "No matching tracks",
            None => "No results",
        }),
        search: search.map(|search| search.to_string()).unwrap_or_default(),
        form,
        name: match header {
            Some(library::Header::Playlist(playlist)) => playlist.name.clone(),
            _ => String::new(),
        },
        // A page whose header has buttons plays from its header.
        play: opened.view.members().is_some()
            && (header.is_none() || page::artist_section(&token.route).is_some()),
        writable: matches!(header, Some(library::Header::Playlist(playlist)) if playlist.writable),
        playlists: token.route == rufin_core::route::Route::Playlists,
        selection_menu: json!(rufin_core::menu::selection(&settings)).to_string(),
        filters: {
            let category = token.options.category;
            let set = token.options.filters.offered(&token.route, category);
            json!({
                "support": rufin_core::filters::filter_support(&token.route, category),
                "savable": rufin_core::saved::SavedList::of(token.source.as_ref(), &token.route, &token.options).is_some(),
                "chips": set.chips(),
                "name": set.name(),
                "comparisons": rufin_core::filters::rating_operator_titles(),
                "set": set,
            })
            .to_string()
        },
        missed: missed_text(opened),
    }
    .render()
    .map_err(internal)
}

struct Section<'a> {
    block: String,
    title: String,
    /// The showcase's header; other sections show rows.
    head: Option<Head<'a>>,
    /// Quick mix's entries; other sections show rows.
    tiles: Vec<QuickMixTile<'a>>,
    rows: Vec<Shown<'a>>,
    /// The rows each column stacks, and whether a column is one card.
    columns: rufin_core::view::HomeColumns,
}

/// A Quick mix entry's Home tile: its glyph and name. It opens the entry's page; its Play plays
/// the entry.
struct QuickMixTile<'a> {
    title: String,
    icon: String,
    /// What its Play posts.
    payload: String,
    /// Its name, its menu, core's Quick mix menu, and the page it opens as its menu acts on it,
    /// as the script reads them.
    data: String,
    /// The page it opens, as the script reads it, and as a link.
    page: String,
    href: String,
    form: &'a Form,
}

impl<'a> QuickMixTile<'a> {
    fn new(
        settings: &rufin_core::settings::app::Settings,
        scope: &page::PageToken,
        tile: &rufin_core::view::QuickMixTile,
        form: &'a Form,
    ) -> Self {
        let opens = scope.at(rufin_core::route::Route::QuickMix(tile.entry));
        let page = opens.json();
        let menu = rufin_core::menu::quick_mix(settings, None, None);
        Self {
            data: json!({"title": tile.title, "menu": menu, "play": opens}).to_string(),
            title: tile.title.clone(),
            icon: tile.icon.clone(),
            payload: json!({"source": scope.source, "entry": tile.entry}).to_string(),
            href: link(&HashMap::from([("page".to_owned(), page.clone())])),
            page,
            form,
        }
    }
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home<'a> {
    sections: Vec<Section<'a>>,
    /// Home's Size, as `size_style` gives it, and its Spacing, as the styles name it.
    size: String,
    spacing: &'static str,
    page: String,
    title: String,
    /// What committed while Home read, as JSON; empty when nothing did.
    missed: String,
}

/// The scales a page's styles size its covers, rows and text by at `size`.
fn size_style(size: rufin_core::settings::layout::DisplaySize) -> String {
    format!(
        "--display-scale: {}; --display-text: {}",
        rufin_core::settings::layout::display_scale(size),
        rufin_core::settings::layout::display_text_scale(size)
    )
}

/// What committed while `opened` read, as its page's `data-missed` carries it.
fn missed_text(opened: &page::Opened) -> String {
    opened
        .missed
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default()
}

/// Home's `sections` of `opened` as HTML.
pub(super) fn home(
    products: &ProductHandles,
    opened: &page::Opened,
    sections: &[rufin_core::view::HomeSection],
    form: &Form,
) -> Result<String, Error> {
    let token = &opened.token;
    let settings = products.settings.load();
    let home = opened.view.home_settings();
    Home {
        size: size_style(home.size),
        spacing: match home.spacing {
            rufin_core::settings::layout::DisplaySpacing::Small => "small",
            rufin_core::settings::layout::DisplaySpacing::Default => "default",
            rufin_core::settings::layout::DisplaySpacing::Wide => "wide",
        },
        sections: sections
            .iter()
            .enumerate()
            .map(|(number, section)| {
                let block = section
                    .block()
                    .and_then(|block| serde_json::to_value(block).ok())
                    .and_then(|block| block.as_str().map(str::to_owned))
                    .unwrap_or_default();
                let id = if block.is_empty() {
                    format!("provider-{number}")
                } else {
                    block.clone()
                };
                if let rufin_core::view::HomeSection::QuickMix(tiles) = section {
                    return Section {
                        title: section.title(),
                        head: None,
                        tiles: tiles
                            .iter()
                            .map(|tile| QuickMixTile::new(&settings, token, tile, form))
                            .collect(),
                        rows: Vec::new(),
                        columns: section.columns(home),
                        block,
                    };
                }
                if let rufin_core::view::HomeSection::Showcase(showcase) = section {
                    return Section {
                        title: section.title(),
                        head: Some(Head::new(
                            products,
                            &settings,
                            token,
                            Row::Album(showcase.current.album.clone()),
                            Some(showcase.current.title.clone()),
                            true,
                            Vec::new(),
                            form,
                        )),
                        tiles: Vec::new(),
                        rows: Vec::new(),
                        columns: section.columns(home),
                        block,
                    };
                }
                Section {
                    title: section.title(),
                    head: None,
                    tiles: Vec::new(),
                    rows: page::home_rows(section)
                        .into_iter()
                        .enumerate()
                        .map(|(index, (row, title, fields))| {
                            Shown::new(
                                products,
                                &settings,
                                token,
                                Some(&opened.view),
                                row,
                                true,
                                Some(title),
                                fields,
                                index,
                                format!("media-menu-home-{id}-{index}"),
                                form,
                            )
                        })
                        .collect(),
                    columns: section.columns(home),
                    block,
                }
            })
            .collect(),
        page: token.json(),
        title: page::title(products, token, None),
        missed: missed_text(opened),
    }
    .render()
    .map_err(internal)
}

/// A radio station as its card or the on-air header shows it.
struct StationCard<'a> {
    station: &'a rufin_core::stations::Station,
    /// Its JSON for the script, as the API lists it.
    data: String,
    /// What a click on it posts to play it.
    play: String,
    /// What the + of a suggested one posts to add it.
    add: String,
    /// What the pin of an added one says.
    pin: String,
    /// It is in Saved, or a channel of it is.
    saved: bool,
    preview: String,
    genres: String,
    /// Its channels: each one's name, what a click on it posts and whether it plays.
    channels: Vec<(&'a str, String, bool)>,
}

impl<'a> StationCard<'a> {
    fn new(products: &ProductHandles, station: &'a rufin_core::stations::Station) -> Self {
        let data = stations::station_json(products, station);
        // An added station plays by its key, a suggested one by its place in Rufin's list.
        let named = |channel: Option<&str>| {
            let mut play = json!({"key":station.key});
            if station.key.is_none() {
                play = json!({"listed":station.listed});
            }
            if let Some(channel) = channel {
                play["channel"] = json!(channel);
            }
            play.to_string()
        };
        Self {
            play: named(None),
            add: json!({"id":station.listed}).to_string(),
            // The pin of a station with channels opens their list, which removes one.
            pin: if station.pinned && station.channels.is_empty() {
                localization::tr("Remove from Saved")
            } else {
                localization::tr("Add to Saved")
            },
            saved: station.pinned || station.channels.iter().any(|channel| channel.pinned),
            preview: data["artwork_previews"][0]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            genres: station.genres.join(", "),
            channels: station
                .channels
                .iter()
                .map(|channel| {
                    (
                        channel.name.as_str(),
                        named(Some(&channel.name)),
                        channel.playing,
                    )
                })
                .collect(),
            data: data.to_string(),
            station,
        }
    }
}

/// The station that plays, as the Radio page's header shows it.
struct OnAir<'a> {
    station: StationCard<'a>,
    channel: Option<&'a str>,
    /// The song the stream announces and its artist; empty without one.
    title: &'a str,
    artist: &'a str,
    format: Option<&'a str>,
    playing: bool,
    /// The station is the queue's item; else the header's Play plays it.
    tuned: bool,
    /// The songs heard before the one that plays, newest first.
    heard: Vec<&'a rufin_core::stations::HeardSong>,
    /// The band's gradient stops, from the logo's preview.
    band: String,
}

#[derive(Template)]
#[template(path = "radio.html")]
struct Radio<'a> {
    on_air: Option<OnAir<'a>>,
    /// Stations, then Suggested: each one's heading and cards.
    sections: Vec<(String, Vec<StationCard<'a>>)>,
    /// What the + of a suggested station says.
    add: String,
    /// The server the stations are saved on; empty when Rufin keeps them.
    saved_on: &'a str,
    /// What Customize display chose, as JSON for its dialog; Compact cards is applied here.
    display: String,
    compact: bool,
    page: String,
    title: String,
    /// What committed while the page read, as JSON; empty when nothing did.
    missed: String,
    form: &'a Form,
}

/// The gradient stops of a showcase band for the picture `binding` names, from its preview.
fn band(
    products: &ProductHandles,
    settings: &rufin_core::settings::app::Settings,
    binding: Option<&[u8]>,
) -> String {
    let allow_external = settings.application.external_metadata_enabled;
    let [first, middle, last] = binding
        .and_then(|binding| {
            products.artwork.preview(
                rufin_core::artwork::ArtworkBinding::opaque(binding),
                allow_external,
            )
        })
        .map_or_else(
            || rufin_core::artwork::showcase_band(&[], 0, 0, 0),
            |preview| {
                let image = &preview.image;
                rufin_core::artwork::showcase_band(
                    image.rgba(),
                    image.width(),
                    image.height(),
                    image.row_stride(),
                )
            },
        )
        .map(|[r, g, b]| format!("rgb({r} {g} {b})"));
    format!("--band-start: {first}; --band-middle: {middle}; --band-end: {last}")
}

/// The Radio page as HTML.
pub(super) fn radio(
    products: &ProductHandles,
    token: &page::PageToken,
    opened: &stations::Opened,
    form: &Form,
) -> Result<String, Error> {
    let page = &opened.page;
    let settings = products.settings.load();
    fn cards<'a>(
        products: &ProductHandles,
        stations: &'a [rufin_core::stations::Station],
    ) -> Vec<StationCard<'a>> {
        stations
            .iter()
            .map(|station| StationCard::new(products, station))
            .collect()
    }
    let saved_on = page.saved_on.as_deref();
    Radio {
        on_air: page.on_air.as_ref().map(|air| OnAir {
            station: StationCard::new(products, &air.station),
            channel: air.channel.as_deref(),
            title: air.title.as_deref().unwrap_or_default(),
            artist: air.artist.as_deref().unwrap_or_default(),
            format: air.format.as_deref(),
            playing: air.playing,
            tuned: air.tuned,
            heard: {
                let now = air
                    .heard
                    .first()
                    .is_some_and(|song| air.title.as_deref() == Some(song.title.as_str()));
                air.heard.iter().skip(usize::from(now)).collect()
            },
            band: band(products, &settings, air.station.artwork_binding.as_deref()),
        }),
        sections: vec![
            (
                localization::tr("Stations"),
                cards(products, &page.stations),
            ),
            (
                localization::tr("Suggested"),
                cards(products, &page.suggested),
            ),
        ],
        add: match saved_on {
            Some(server) => localization::tr_with("Add to {saved_on}", &[("saved_on", server)]),
            None => localization::tr("Add"),
        },
        saved_on: saved_on.unwrap_or_default(),
        display: serde_json::to_string(&page.display).map_err(internal)?,
        compact: page.display.compact_cards,
        page: token.json(),
        title: page::title(products, token, None),
        missed: opened
            .missed
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_default(),
        form,
    }
    .render()
    .map_err(internal)
}

/// A library response: HTML for the web page, else JSON.
pub(super) fn page(
    headers: &hyper::HeaderMap,
    json: impl FnOnce() -> Value,
    html: impl FnOnce(&Form) -> Result<String, Error>,
) -> Result<Response<Body>, Error> {
    let mut response = if headers
        .get("HX-Request")
        .is_some_and(|value| value == "true")
    {
        let form = Form {
            csrf: headers
                .get("x-rufin-csrf")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
            return_to: "/".into(),
        };
        axum::response::Html(html(&form)?).into_response()
    } else {
        json_response(StatusCode::OK, json())
    };
    response
        .headers_mut()
        .insert(hyper::header::VARY, "HX-Request".parse().unwrap());
    response
        .headers_mut()
        .insert(hyper::header::CACHE_CONTROL, "no-store".parse().unwrap());
    Ok(response)
}

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/", get(index))
        .route("/session", post(access::login))
        .route("/session/logout", post(access::logout))
        .route("/session/first-visit", post(access::first_visit))
        .route("/session/quick-connect", get(access::quick_connect_status))
        .route("/translations.js", get(translations))
        .route("/manifest.webmanifest", get(manifest))
        .route(
            "/icons/rufin-512.png",
            get(|| async {
                asset(
                    "image/png",
                    include_bytes!(
                        "../../../resources/icons/hicolor/512x512/apps/app.rufin.rufin.png"
                    )
                    .as_slice(),
                )
            }),
        )
        .route("/icons/{name}", get(icon))
        .route("/source-icons/{kind}", get(source_icon))
        .route("/site-icons/{site}", get(site_icon))
        .route("/{file}", get(web_file))
        .route("/styles/{file}", get(web_file))
        .route(
            "/htmx.min.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("../../../vendor/htmx/htmx.min.js").as_slice(),
                )
            }),
        )
        .route(
            "/htmx.LICENSE",
            get(|| async {
                asset(
                    "text/plain; charset=utf-8",
                    include_bytes!("../../../vendor/htmx/htmx.LICENSE").as_slice(),
                )
            }),
        )
        .layer(axum::middleware::from_fn(unchanged_files))
}

/// The page's files are checked on each load, and come again only when a new build changed them.
async fn unchanged_files(request: Request<Body>, next: axum::middleware::Next) -> Response<Body> {
    let headers = request.headers().clone();
    let response = next.run(request).await;
    let tag = response.headers().get(hyper::header::ETAG).cloned();
    tag.and_then(|tag| super::not_modified(&headers, tag.to_str().ok()?, ASSET_CACHE))
        .unwrap_or(response)
}

/// What a phone or desktop installs when the page is added to its home screen: Rufin, opening
/// as an app of its own.
async fn manifest() -> Response<Body> {
    asset(
        "application/manifest+json",
        json!({
            "name": "Rufin",
            "short_name": "Rufin",
            "start_url": "/",
            "scope": "/",
            "display": "standalone",
            "icons": [
                {"src": "/icons/rufin.svg", "sizes": "any", "type": "image/svg+xml"},
                {"src": "/icons/rufin-512.png", "sizes": "512x512", "type": "image/png"},
            ],
        })
        .to_string(),
    )
}

async fn web_file(uri: hyper::Uri) -> Result<Response<Body>, Error> {
    let path = uri.path().trim_start_matches('/');
    let kind = if path.ends_with(".js") {
        "text/javascript; charset=utf-8"
    } else {
        "text/css; charset=utf-8"
    };
    let file = WebFiles::get(path).ok_or_else(|| error(StatusCode::NOT_FOUND, "File not found"))?;
    Ok(asset(kind, file.data))
}

async fn source_icon(
    axum::extract::Path(kind): axum::extract::Path<String>,
) -> Result<Response<Body>, Error> {
    macro_rules! png {
        ($name:literal) => {
            asset(
                "image/png",
                include_bytes!(concat!(
                    "../../../resources/icons/hicolor/64x64/apps/app.rufin.rufin.source.",
                    $name,
                    ".png"
                ))
                .as_slice(),
            )
        };
    }
    Ok(match kind.as_str() {
        "jellyfin" => png!("jellyfin"),
        "navidrome" => png!("navidrome"),
        "subsonic" => png!("opensubsonic"),
        "webdav" => png!("webdav"),
        "smb" => png!("smb"),
        "plex" => png!("plex"),
        "emby" => png!("emby"),
        "musid" => png!("musid"),
        _ => return Err(error(StatusCode::NOT_FOUND, "Source icon not found")),
    })
}

async fn site_icon(
    axum::extract::Path(site): axum::extract::Path<String>,
) -> Result<Response<Body>, Error> {
    macro_rules! png {
        ($name:literal) => {
            asset(
                "image/png",
                include_bytes!(concat!(
                    "../../../resources/icons/hicolor/64x64/apps/app.rufin.rufin.external.",
                    $name,
                    ".png"
                ))
                .as_slice(),
            )
        };
    }
    Ok(match site.as_str() {
        "lastfm" => png!("lastfm"),
        "musicbrainz" => png!("musicbrainz"),
        _ => return Err(error(StatusCode::NOT_FOUND, "Site icon not found")),
    })
}

const ASSET_CACHE: &str = "no-cache";

/// The layout the shell resolves, with how the fullscreen player was last arranged: in the page
/// a signed-in browser gets, and in the appearance a page that signs in later reads.
pub(super) fn page_layout(settings: &rufin_core::settings::app::Settings) -> Value {
    let mut layout = serde_json::to_value(&settings.layout).unwrap_or_default();
    layout["fullscreen_lyrics"] = json!(settings.player_display.fullscreen_lyrics_visible);
    layout["fullscreen_lyrics_under"] =
        json!(settings.player_display.fullscreen_lyrics_under_cover);
    layout["fullscreen_pane"] = json!(settings.fullscreen_pane);
    layout["show_video"] = json!(settings.playback.show_video);
    layout["video_in_sidebar"] = json!(settings.playback.video_in_sidebar);
    // Where the visualizer shows: the right panel's arrangement, and the fullscreen player.
    layout["visualizer_panel"] = json!(settings.visualizer_panel_visible);
    layout["right_panel"] = json!(settings.right_panel);
    layout["fullscreen_visualizer"] = json!(settings.player_display.fullscreen_visualizer_visible);
    layout["bar_video_widest"] = json!(rufin_core::settings::presentation::BAR_VIDEO_WIDEST);
    layout
}

fn asset(kind: &'static str, bytes: impl AsRef<[u8]> + Into<Body>) -> Response<Body> {
    Response::builder()
        .header("content-type", kind)
        .header("cache-control", ASSET_CACHE)
        .header("etag", super::entity_tag(&[bytes.as_ref()]))
        .header("x-content-type-options", "nosniff")
        .body(bytes.into())
        .expect("asset headers")
}

async fn icon(
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Response<Body>, Error> {
    if name == "rufin-symbolic.svg" {
        return Ok(asset(
            "image/svg+xml",
            include_bytes!(
                "../../../resources/icons/hicolor/symbolic/apps/app.rufin.rufin-symbolic.svg"
            )
            .as_slice(),
        ));
    }
    if name == "rufin.svg" || name == "favicon.svg" {
        let svg =
            include_str!("../../../resources/icons/hicolor/scalable/apps/app.rufin.rufin.svg");
        return Ok(asset("image/svg+xml", svg));
    }
    let file = name
        .strip_suffix(".svg")
        .and_then(|_| Icons::get(&name))
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Icon not found"))?;
    Ok(asset("image/svg+xml", file.data))
}

fn translated_sorts(key: LibraryListKey) -> Vec<(&'static str, String)> {
    sort_options(key)
        .into_iter()
        .map(|(name, title)| (name, localization::tr(title)))
        .collect()
}

struct QueueRow {
    pub position: u64,
    pub title: String,
    pub artist: String,
    pub video: bool,
}

/// The sidebar entries GTK shows, in its order, that the web has pages for.
fn navigation_routes(
    sidebar: &rufin_core::settings::SidebarSettings,
) -> Vec<(rufin_core::settings::SidebarRouteItem, bool)> {
    use rufin_core::settings::SidebarRouteItem::*;
    sidebar
        .route_items
        .iter()
        .map(|entry| (entry.item, entry.visible))
        .filter(|(item, _)| {
            matches!(
                item,
                Home | Favorites | Albums | Tracks | Artists | Playlists | SmartPlaylists | Radio
            )
        })
        .collect()
}

/// The whole page, for browsers without scripts and the first paint.
struct Page {
    pub connected: bool,
    /// The first browser of a headless Rufin given no token signs in with one click.
    pub first_visit: bool,
    /// The Quick Connect code a browser that is not signed in shows, and its seconds left.
    pub quick_connect: Option<(String, u64)>,
    pub appearance: Value,
    pub csrf: String,
    pub error: String,
    pub source: String,
    pub sources: Vec<(String, String)>,
    /// The page the content shows.
    pub token: Option<page::PageToken>,
    pub title: String,
    pub back: Option<String>,
    pub section: &'static str,
    pub sort: &'static str,
    pub descending: bool,
    /// The orders the page offers: their names, titles and whether the page reads in it.
    pub sorts: Vec<(&'static str, String, bool)>,
    pub play: bool,
    pub playlists: bool,
    pub content: String,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub playing: String,
    pub current_favorite: bool,
    pub artist: String,
    pub album: String,
    pub preview: String,
    pub controls: Value,
    pub position: u64,
    pub duration: u64,
    pub queue: Vec<QueueRow>,
    pub queue_total: usize,
    pub paused: bool,
    pub volume: f64,
    /// Percent one wheel notch moves the volume.
    pub volume_step: u8,
    pub folder: String,
    pub folders: Vec<(String, String)>,
    /// The address of this page.
    pub here: String,
    /// The layout settings GTK resolves its sidebars from, as JSON.
    pub layout: String,
    /// The queue's Size, as `size_style` gives it.
    pub queue_size: String,
    pub private_mode: bool,
    /// The sidebar entries GTK lists, in its order, and whether they show.
    pub routes: Vec<(rufin_core::settings::SidebarRouteItem, bool)>,
}

fn link(parameters: &HashMap<String, String>) -> String {
    format!(
        "/?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(parameters)
            .finish()
    )
}

impl Page {
    pub fn theme(&self) -> String {
        self.appearance["colors"]["color-scheme"]
            .as_str()
            .unwrap_or_else(|| self.appearance["theme"].as_str().unwrap_or("System"))
            .to_lowercase()
    }
    /// The classes that mark favorites' covers, show ratings, fit covers and calm motion, for the first paint.
    pub fn root_classes(&self) -> String {
        let grids = &self.appearance["grids"];
        [
            (
                grids["favorite_badges"].as_bool() != Some(false),
                "grid-favorite-badges",
            ),
            (
                grids["star_ratings"].as_bool() == Some(true),
                "grid-star-ratings",
            ),
            (grids["fit_covers"].as_bool() == Some(true), "fit-covers"),
            (
                self.appearance["reduce_motion"].as_bool() == Some(true),
                "reduce-motion",
            ),
        ]
        .into_iter()
        .filter_map(|(on, class)| on.then_some(class))
        .collect::<Vec<_>>()
        .join(" ")
    }
    pub fn color_style(&self) -> String {
        self.appearance["colors"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| value.as_str().map(|value| format!("{name}:{value};")))
            .collect()
    }
    pub fn needs_source(&self) -> bool {
        self.connected && self.token.is_none()
    }
    /// Whether the page lists nothing the toolbar orders: Home and Radio.
    pub fn unlisted(&self) -> bool {
        self.token.as_ref().is_none_or(|token| {
            matches!(
                token.route,
                rufin_core::route::Route::Home | rufin_core::route::Route::Radio
            )
        })
    }
    /// Whether a radio station plays.
    pub fn live(&self) -> bool {
        self.controls["current"]["live"] == true
    }
    pub fn page_json(&self) -> String {
        self.token
            .as_ref()
            .map(page::PageToken::json)
            .unwrap_or_default()
    }
    pub fn query(&self) -> &str {
        self.token
            .as_ref()
            .map_or("", |token| token.options.filter.as_str())
    }
    pub fn current_position(&self) -> String {
        self.controls["current"]["position"]
            .as_u64()
            .map(|position| position.to_string())
            .unwrap_or_default()
    }
    pub fn has_current(&self) -> bool {
        !self.controls["current"].is_null()
    }
    pub fn current_selection(&self) -> String {
        json!({"kind":"track", "uri":self.controls["current"]["track"]["uri"], "favorite":!self.current_favorite}).to_string()
    }
    /// The queue's count, as its Up next row names it.
    pub fn queue_count_text(&self) -> String {
        localization::track_count_text(self.queue_total as u64)
    }

    pub fn position_time(&self) -> String {
        rufin_core::settings::presentation::format_duration((self.position / 1000) as u32)
    }
    pub fn duration_time(&self) -> String {
        rufin_core::settings::presentation::format_duration((self.duration / 1000) as u32)
    }
    /// The navigation entries: their routes, titles, icons, links and whether this page is in
    /// them.
    pub fn navigation(&self) -> Vec<(&'static str, String, &'static str, String, bool, bool)> {
        self.routes
            .iter()
            .map(|(item, visible)| {
                let entry = rufin_core::route::sidebar_route_descriptor(*item);
                (
                    entry.stable_id,
                    localization::tr(entry.title),
                    entry.icon_name,
                    self.nav(entry.stable_id),
                    self.section == entry.stable_id,
                    *visible,
                )
            })
            .collect()
    }

    /// A link to the navigation entry `route`, in this page's source and music folder.
    fn nav(&self, route: &str) -> String {
        let route: rufin_core::route::Route =
            serde_json::from_value(json!(route)).expect("navigation route");
        // Without a page, the entry opens in the selected source and music folder.
        let token = self.token.as_ref().map_or_else(
            || page::PageToken::new(route.clone()),
            |token| token.at(route.clone()),
        );
        link(&HashMap::from([("page".to_owned(), token.json())]))
    }
    pub fn enabled(&self, name: &str) -> bool {
        self.controls[name].as_bool().unwrap_or(false)
    }
    pub fn sleep_minutes(&self) -> String {
        join_counts(&rufin_core::playback::SLEEP_TIMER_MINUTES)
    }
    pub fn sleep_tracks(&self) -> String {
        join_counts(&rufin_core::playback::SLEEP_TIMER_TRACKS)
    }
    pub fn sleep_most_minutes(&self) -> u32 {
        rufin_core::playback::SLEEP_TIMER_MOST_MINUTES
    }
    pub fn sleep_most_tracks(&self) -> u32 {
        rufin_core::playback::SLEEP_TIMER_MOST_TRACKS
    }
    pub fn repeat_title(&self) -> String {
        localization::tr(match self.controls["repeat"].as_str() {
            Some("all") => "Repeat all",
            Some("one") => "Repeat one",
            _ => "Repeat off",
        })
    }
}

fn join_counts(counts: &[u32]) -> String {
    counts
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

async fn index(
    State(products): State<ProductHandles>,
    Extension(auth): Extension<Arc<Authorization>>,
    Extension(peer): Extension<SocketAddr>,
    headers: hyper::HeaderMap,
    Query(mut parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let mut cookies = Vec::new();
    let mut quick_connect = None;
    let csrf = match auth.session(&headers) {
        Some(session) => Some(session.csrf),
        None => match auth.quick_connect(&headers, peer.ip(), &mut cookies)? {
            access::QuickConnect::SignedIn { csrf } => {
                auth.saved().await;
                Some(csrf)
            }
            access::QuickConnect::Waiting { code, remaining } => {
                let (first, last) = code.split_at(3);
                quick_connect = Some((format!("{first} {last}"), remaining.as_secs()));
                None
            }
        },
    };
    let mut page = Page {
        connected: csrf.is_some(),
        first_visit: csrf.is_none() && auth.first_visit_open(),
        quick_connect,
        appearance: if csrf.is_some() {
            catalog::appearance_data(&products)
        } else {
            json!({"theme":"System", "accent":"System", "colors": rufin_core::themes::system_colors(rufin_core::settings::AccentPreference::System, &Default::default())})
        },
        csrf: csrf.unwrap_or_default(),
        error: if parameters.get("login").is_some_and(|v| v == "failed") {
            localization::tr("The API token was not accepted. Please connect again.")
        } else {
            String::new()
        },
        source: String::new(),
        sources: vec![],
        token: None,
        title: localization::tr("Home"),
        back: None,
        section: "Home",
        sort: "title",
        descending: false,
        sorts: Vec::new(),
        play: false,
        playlists: false,
        content: String::new(),
        previous: None,
        next: None,
        playing: String::new(),
        current_favorite: false,
        artist: String::new(),
        album: String::new(),
        preview: String::new(),
        controls: Value::Null,
        position: 0,
        duration: 0,
        queue: vec![],
        queue_total: 0,
        paused: true,
        volume: 1.0,
        volume_step: rufin_core::settings::app::DEFAULT_VOLUME_STEP,
        folder: String::new(),
        folders: vec![],
        here: link(&parameters),
        layout: String::new(),
        queue_size: String::new(),
        private_mode: false,
        routes: Vec::new(),
    };
    if page.connected {
        let settings = products.settings.load();
        page.layout = page_layout(&settings).to_string();
        page.private_mode = settings.application.private_mode;
        page.queue_size = size_style(
            settings
                .library_list(rufin_core::settings::LibraryListKey::Queue)
                .display
                .size,
        );
        page.volume_step = settings.volume_step;
        page.routes = navigation_routes(&settings.sidebar);
        drop(settings);
        let configured = products.source.list_sources();
        page.sources = configured
            .sources
            .iter()
            .map(|s| (s.id.to_string(), s.name.clone()))
            .collect();
        let current = products.playback.updates.current();
        let playback = playback_json(&products, current.as_deref(), true);
        page.preview = playback["current"]["track"]["artwork_previews"][0]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        page.position = playback["position_ms"].as_u64().unwrap_or_default();
        page.duration = playback["duration_ms"].as_u64().unwrap_or_default();
        let queue = queue_json(&products, current.as_deref(), 5);
        page.queue_total = queue["total"].as_u64().unwrap_or_default() as usize;
        page.queue = queue["window"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| QueueRow {
                position: row["position"].as_u64().unwrap_or_default(),
                title: row["track"]["title"].as_str().unwrap_or_default().into(),
                artist: row["track"]["artist"].as_str().unwrap_or_default().into(),
                video: row["track"]["video"].as_bool().unwrap_or_default(),
            })
            .collect();
        page.artist = playback["current"]["track"]["artist"]
            .as_str()
            .unwrap_or_default()
            .into();
        page.album = playback["current"]["track"]["album"]
            .as_str()
            .unwrap_or_default()
            .into();
        page.paused = !matches!(
            playback["state"].as_str(),
            Some("playing" | "resolving" | "buffering")
        );
        page.current_favorite = playback["current"]["track"]["favorite"]
            .as_bool()
            .unwrap_or(false);
        page.controls = playback.clone();
        page.volume = playback["volume"].as_f64().unwrap_or(1.0);
        page.playing = playback["current"]["track"]["title"]
            .as_str()
            .unwrap_or_default()
            .into();
        // Without a page, Home of the selected source.
        if !parameters.contains_key("page") {
            parameters.insert(
                "page".into(),
                json!({"route":rufin_core::route::Route::Home}).to_string(),
            );
        }
        let token = page::token(&products, "page", &parameters)?;
        let selected = products.source.selected_library();
        page.source = token
            .source
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        page.folder = token.folder.clone().unwrap_or_default();
        if let Some(selected) = selected.filter(|s| s.source_id.as_str() == page.source) {
            page.folders = selected
                .music_folders
                .iter()
                .map(|f| (f.object_id.clone(), f.name.clone()))
                .collect();
        }
        page.section = page::section(&token.route);
        let offset = number(&parameters, "offset", 0)?;
        let form = Form {
            csrf: page.csrf.clone(),
            return_to: page.here.clone(),
        };
        if token.route == rufin_core::route::Route::Radio {
            match stations::open(&products, products.source.selected_library(), true).await {
                Ok(opened) => {
                    page.title = page::title(&products, &token, None);
                    page.content = radio(&products, &token, &opened, &form)?;
                    page.token = Some(token);
                }
                Err((_, message)) => {
                    page.error = message.0["error"].as_str().unwrap_or_default().into()
                }
            }
        } else if token.source.is_some()
            || !token
                .route
                .requires_selected_source(token.options.search_mode)
        {
            match page::open(&products, token, offset, 48).await {
                Ok(opened) => {
                    let list = opened.token.list();
                    let (sort, descending) = opened.view.order();
                    page.title = page::title(&products, &opened.token, opened.header.as_ref());
                    page.back = page::parent(&opened.token)
                        .map(|parent| link(&HashMap::from([("page".to_owned(), parent.json())])));
                    page.sort = sort_name(list, sort);
                    page.descending = descending;
                    // Search results keep their ranking: the page offers no order.
                    let searched = opened.token.route == rufin_core::route::Route::Search;
                    page.sorts = (translated_sorts(list).into_iter())
                        .filter(|_| !searched)
                        .map(|(name, title)| (name, title, name == page.sort))
                        .collect();
                    page.play = opened.view.members().is_some();
                    page.playlists = opened.token.route == rufin_core::route::Route::Playlists;
                    let mut target = HashMap::from([("page".to_owned(), opened.token.json())]);
                    if offset > 0 {
                        target.insert("offset".into(), offset.saturating_sub(48).to_string());
                        page.previous = Some(link(&target));
                    }
                    let read = opened.rows.len() + opened.stations.len();
                    if opened.offset + read < opened.total() {
                        target.insert("offset".into(), (offset + 48).to_string());
                        page.next = Some(link(&target));
                    }
                    page.content = if opened.token.route == rufin_core::route::Route::Home {
                        home(
                            &products,
                            &opened,
                            &page::home_sections(&opened.view, None),
                            &form,
                        )?
                    } else {
                        library(&products, &opened, true, &form)?
                    };
                    page.token = Some(opened.token);
                }
                Err((_, message)) => {
                    page.error = message.0["error"].as_str().unwrap_or_default().into()
                }
            }
        }
    }
    let html = Index {
        version: products.diagnostics.build().version_line(),
        avatars: rufin_core::room::avatar_sets(),
        page: &page,
    }
    .render()
    .map_err(internal)?;
    let mut response = Response::builder()
        .header("content-type", "text/html; charset=utf-8")
        .header("cache-control", "no-store")
        .header("referrer-policy", "same-origin")
        .body(Body::from(html))
        .expect("page headers");
    access::set_cookies(&mut response, &headers, &cookies);
    Ok(response)
}
