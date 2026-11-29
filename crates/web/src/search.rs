//! What the command center finds: the first results of each kind for what is typed.

use super::*;
use library::ReadCancellation;
use rufin_core::route::{CollectionCategory, Route};
use rufin_core::settings::app::{RecentSearchKind, RecentSearchResult};

/// How many results of each kind the command center lists, as on GTK.
const SHOWN: usize = 30;

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/search", get(find))
        .route(
            "/api/search/recent",
            get(recent).post(remember).delete(forget),
        )
        .route("/api/related", get(related))
}

/// How many tracks the fullscreen player's Related view lists, as on GTK.
const RELATED: usize = 20;

/// The tracks a radio of the track `uri` names would play: what the fullscreen player lists as
/// related to what is playing.
async fn related(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let uri = parameters.get("uri").cloned().unwrap_or_default();
    let cancel = ReadCancellation::new();
    let items = products
        .playback
        .candidates(library::RadioSeed::Track(uri), RELATED, cancel.clone())
        .await
        .map_err(internal)?
        .into_iter()
        .map(|key| library::Item::Track { key, entry: None })
        .collect::<Vec<_>>();
    let rows = products
        .library
        .rows_of(&items, true, &cancel)
        .await
        .map_err(internal)?;
    let settings = products.settings.load();
    let scope = page::PageToken::selected(&products);
    let tracks = rows
        .iter()
        .filter(|row| matches!(row, library::Row::Track(_)))
        .map(|row| {
            browser::row_data(
                &products,
                row,
                true,
                &rufin_core::menu::menu(&products.source, &settings, row),
                &scope,
                None,
            )
        })
        .collect::<Vec<_>>();
    Ok(json_response(StatusCode::OK, json!({"tracks":tracks})))
}

/// The results opened from a search, newest first, as every client lists them.
async fn recent(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let settings = products.settings.load();
    let results = settings.recent_search_results.iter().map(|result| {
        json!({"kind":result.kind,"uri":result.media_uri,"title":result.title,"subtitle":result.subtitle})
    });
    Ok(json_response(
        StatusCode::OK,
        json!({"results":results.collect::<Vec<_>>()}),
    ))
}

/// Remembers a result that was opened or played from the search, with its cover.
async fn remember(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        kind: RecentSearchKind,
        uri: String,
        title: String,
        #[serde(default)]
        subtitle: String,
    }
    let input: Input = body(request).await?;
    let artwork_binding = products
        .library
        .artwork_bindings(std::slice::from_ref(&input.uri), &ReadCancellation::new())
        .await
        .map_err(internal)?
        .pop()
        .flatten();
    let settings = products.settings.clone();
    let changed = tokio::task::spawn_blocking(move || {
        settings.remember_search_result(RecentSearchResult {
            kind: input.kind,
            media_uri: input.uri,
            title: input.title,
            subtitle: input.subtitle,
            artwork_binding,
        })
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

/// Forgets the result `kind` and `uri` name, or with neither all of them.
async fn forget(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let one = match (parameters.get("kind"), parameters.get("uri")) {
        (Some(kind), Some(uri)) => Some((
            serde_json::from_value::<RecentSearchKind>(json!(kind)).map_err(bad_request)?,
            uri.clone(),
        )),
        _ => None,
    };
    let settings = products.settings.clone();
    let changed = tokio::task::spawn_blocking(move || match one {
        Some((kind, uri)) => settings.remove_search_result(kind, &uri),
        None => settings.clear_search_results(),
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

/// The first tracks, albums and artists `q` finds in the selected library, by title or, with
/// `mode=lyrics`, by their lyrics; each row as a page lists it, a track with the lyrics that
/// matched. `page` is the Search page of the same query.
async fn find(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let mut token = page::PageToken::selected(&products);
    token.route = Route::Search;
    token.options.filter = parameters
        .get("q")
        .map(|query| query.trim().to_owned())
        .unwrap_or_default();
    if parameters.get("mode").map(String::as_str) == Some("lyrics") {
        token.options.search_mode = library::SearchMode::Lyrics;
    }
    let mut found = json!({"tracks":[],"albums":[],"artists":[]});
    if token.options.filter.is_empty() {
        return Ok(json_response(StatusCode::OK, found));
    }
    let opened = page::open(&products, token, 0, 0).await?;
    let settings = products.settings.load();
    let cancel = ReadCancellation::new();
    for (category, name) in [
        (CollectionCategory::Tracks, "tracks"),
        (CollectionCategory::Albums, "albums"),
        (CollectionCategory::Artists, "artists"),
    ] {
        let rows = opened
            .view
            .search_rows(category, 0..SHOWN, &cancel)
            .await
            .map_err(page::read_error)?;
        found[name] = rows
            .iter()
            .map(|(row, lyrics)| {
                let mut item = browser::row_data(
                    &products,
                    row,
                    true,
                    &rufin_core::menu::menu(&products.source, &settings, row),
                    &opened.token,
                    Some(&opened.view),
                );
                if let Some(lyrics) = lyrics {
                    item["lyrics"] = lyrics
                        .parts
                        .iter()
                        .map(|part| json!({"text":part.text,"highlighted":part.highlighted}))
                        .collect();
                }
                item
            })
            .collect();
    }
    found["page"] = json!(opened.token);
    Ok(json_response(StatusCode::OK, found))
}
