//! Optional HTTP access to the same product owners used by native clients.

#[cfg(feature = "bindings")]
uniffi::setup_scaffolding!();

mod access;
mod activity;
mod browser;
mod catalog;
mod connect;
mod controller;
mod equalizer;
mod forwarded;
mod language;
mod local;
mod logs;
mod media;
mod metadata;
mod output;
mod page;
mod pins;
mod playlists;
mod preferences;
mod scrobbling;
mod search;
mod shortcuts;
mod smart_playlists;
mod source;
mod stations;
mod visualizer;
use access::{Authorization, BrowserSession};
pub use controller::{
    Controller, ControllerSession, ControllerStatus, QuickConnectDevice, controller_addresses,
};
pub use local::{Local, Open, OpenRequest};

use axum::{
    Extension, Router,
    body::Body,
    extract::{Query, State},
    middleware::{self, Next},
    response::IntoResponse,
    routing::{delete, get, post},
};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, StreamBody};
use hyper::{Request, Response, StatusCode, body::Frame};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use rufin_core::runtime::ProductHandles;
use rufin_core::settings::{LibraryField, LibraryListKey, available_sort_fields};

type Error = (StatusCode, axum::Json<Value>);

fn artwork_previews<'a>(
    products: &ProductHandles,
    bindings: impl IntoIterator<Item = &'a Vec<u8>>,
) -> Vec<Option<String>> {
    use base64::Engine;
    let allow_external = products
        .settings
        .load()
        .application
        .external_metadata_enabled;
    bindings
        .into_iter()
        .map(|binding| {
            products
                .artwork
                .preview(
                    rufin_core::artwork::ArtworkBinding::opaque(binding),
                    allow_external,
                )
                .and_then(|preview| {
                    Some(format!(
                        "data:{};base64,{}",
                        rufin_core::artwork::image_mime(&preview.bytes)?,
                        base64::engine::general_purpose::STANDARD.encode(preview.bytes.as_slice())
                    ))
                })
        })
        .collect()
}

/// The host binds the requested address and owns this future. Dropping it closes
/// the listener and its connections, including live event subscriptions.
/// With `first_visit`, the first browser signs in without the token, until one has.
pub async fn serve(
    listener: TcpListener,
    products: ProductHandles,
    token: String,
    first_visit: bool,
) -> std::io::Result<()> {
    if token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "An API token is required",
        ));
    }
    let authorization = Authorization::load(&token, products.settings.clone())
        .await
        .map_err(std::io::Error::other)?;
    if first_visit {
        authorization.allow_first_visit();
    }
    serve_with(listener, products, authorization).await
}

async fn serve_with(
    listener: TcpListener,
    products: ProductHandles,
    authorization: Arc<Authorization>,
) -> std::io::Result<()> {
    let router = routes()
        .merge(media::routes())
        .merge(output::routes())
        .merge(visualizer::routes())
        .merge(access::routes())
        .route_layer(middleware::from_fn_with_state(
            authorization.clone(),
            authorize,
        ))
        .merge(browser::routes())
        .layer(middleware::from_fn_with_state(
            products.clone(),
            language::request_language,
        ))
        .layer(middleware::from_fn_with_state(
            forwarded::TrustedProxies::from_env(),
            forwarded::client_address,
        ))
        .layer(Extension(authorization.clone()))
        .layer(Extension(Pages::default()))
        .layer(middleware::map_response(unframed))
        .with_state(products);
    let persist = authorization.persist();
    tokio::pin!(persist);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, peer) = accepted?;
                let service = TowerToHyperService::new(router.clone().layer(Extension(peer)));
                connections.spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service).await;
                });
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
            () = &mut persist => {}
        }
    }
}

/// No other site may show the controller in a frame.
async fn unframed(mut response: Response<Body>) -> Response<Body> {
    let headers = response.headers_mut();
    headers.insert("x-frame-options", "DENY".parse().unwrap());
    headers.insert(
        "content-security-policy",
        "frame-ancestors 'none'".parse().unwrap(),
    );
    response
}

fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api", get(help))
        .route("/api/playback", get(playback_state))
        .route("/api/playback/events", get(playback_events))
        .route("/api/events", get(events))
        .route("/api/page", list_route("page", (48, 128)))
        .route(
            "/api/home",
            list_route("home", (0, 0)).post(catalog::refresh_home),
        )
        .route("/api/home/showcase", post(catalog::step_showcase))
        .route("/api/home/quick-mix", post(catalog::play_quick_mix))
        .route("/api/tracks", list_route("tracks", (100, 256)))
        .route("/api/albums", list_route("albums", (100, 128)))
        .route(
            "/api/albums/tracks",
            list_route("albums/tracks", (100, 128)),
        )
        .route("/api/artists", list_route("artists", (48, 128)))
        .route(
            "/api/artists/tracks",
            list_route("artists/tracks", (48, 256)),
        )
        .route(
            "/api/artists/albums",
            list_route("artists/albums", (48, 128)),
        )
        .route("/api/genres", list_route("genres", (48, 128)))
        .route("/api/genres/tracks", list_route("genres/tracks", (48, 256)))
        .route("/api/moods", list_route("moods", (48, 128)))
        .route("/api/moods/tracks", list_route("moods/tracks", (48, 256)))
        .route("/api/history", list_route("history", (100, 256)))
        .route(
            "/api/playlists",
            list_route("playlists", (100, 128))
                .post(playlists::create)
                .patch(playlists::rename)
                .delete(playlists::delete),
        )
        .route(
            "/api/playlists/entries",
            list_route("playlists/entries", (100, 256))
                .post(playlists::add_entries)
                .delete(playlists::remove_entries)
                .patch(playlists::move_entry),
        )
        .route(
            "/api/smart-playlists",
            list_route("smart-playlists", (48, 64))
                .post(smart_playlists::save)
                .delete(smart_playlists::delete),
        )
        .route(
            "/api/smart-playlists/tracks",
            list_route("smart-playlists/tracks", (48, 256)),
        )
        .route("/api/quick-mix", list_route("quick-mix", (48, 256)))
        .route(
            "/api/queue",
            get(queue_state).post(queue_play).delete(queue_clear),
        )
        .route("/api/queue/album", post(queue_play))
        .route("/api/queue/playlist", post(queue_play))
        .route("/api/queue/artist", post(queue_play))
        .route("/api/queue/genre", post(queue_play))
        .route("/api/queue/mood", post(queue_play))
        .route("/api/queue/smart-playlist", post(queue_play))
        .route("/api/queue/source", post(queue_play))
        .route("/api/queue/search", get(queue_search))
        .route("/api/queue/activate", post(queue_activate))
        .route("/api/queue/item", delete(queue_remove).post(queue_remove))
        .route("/api/queue/clear", post(queue_clear))
        .route("/api/queue/history", get(queue_history))
        .route("/api/queue/history/servers", get(queue_history_servers))
        .route("/api/queue/history/restore", post(queue_history_restore))
        .route("/api/queue/history/save", post(queue_history_save))
        .route("/api/queue/history/start", get(queue_history_start))
        .route("/api/playback/{action}", post(playback_command))
        .merge(source::routes())
        .merge(playlists::routes())
        .merge(pins::routes())
        .merge(search::routes())
        .merge(catalog::routes())
        .merge(connect::routes())
        .merge(equalizer::routes())
        .merge(logs::routes())
        .merge(preferences::routes())
        .merge(shortcuts::routes())
        .merge(scrobbling::routes())
        .merge(activity::routes())
        .merge(metadata::routes())
        .merge(smart_playlists::routes())
        .merge(stations::routes())
}

async fn help() -> Result<Response<Body>, Error> {
    let mut help: Value =
        serde_json::from_str(include_str!("help.json")).expect("bundled API help");
    for (choice, key) in [
        ("track_sort", LibraryListKey::Tracks),
        ("album_sort", LibraryListKey::Albums),
        ("playlist_sort", LibraryListKey::Playlists),
        ("artist_sort", LibraryListKey::Artists),
    ] {
        help["choices"][choice] = sort_options(key)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
    }
    Ok(json_response(StatusCode::OK, help))
}

async fn playback_state(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    Ok(json_response(
        StatusCode::OK,
        playback_json(
            products,
            products.playback.updates.current().as_deref(),
            true,
        ),
    ))
}

async fn playback_events(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let subscription = products.playback.updates.subscribe();
    let stream = futures_util::stream::unfold(
        (subscription, None, products),
        |(mut subscription, previous, products)| async move {
            let publication = subscription.recv().await.ok()?;
            let current = publication
                .as_ref()
                .and_then(|p| p.view.transport.current.clone());
            let value = publication_json(&products, publication.as_ref(), current != previous);
            let frame = Frame::data(Bytes::from(format!("event: playback\ndata: {value}\n\n")));
            Some((
                Ok::<_, Infallible>(frame),
                (subscription, current, products),
            ))
        },
    );
    Ok(event_response(Body::new(StreamBody::new(stream))))
}

async fn queue_state(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let limit = number(&parameters, "limit", library::QUEUE_CONTEXT_LIMIT)?
        .min(library::QUEUE_CONTEXT_LIMIT);
    let state = products.playback.updates.current();
    Ok(json_response(
        StatusCode::OK,
        queue_json(products, state.as_deref(), limit),
    ))
}

/// The queue's rows that hold `q`, the whole queue searched as GTK's Search does, a page at a time
/// from `offset`.
async fn queue_search(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let offset = number(&parameters, "offset", 0)? as u64;
    let filter = parameters.get("q").cloned().unwrap_or_default();
    let page = products
        .playback
        .clone()
        .queue_page(offset, library::QUEUE_CONTEXT_LIMIT as u32, filter)
        .await
        .map_err(internal)?;
    let scope = page::PageToken::selected(&products);
    Ok(json_response(
        StatusCode::OK,
        json!({
            "total": page.total,
            "rows": page.rows.iter().map(|row| queue_row_json(&products, &scope, row)).collect::<Vec<_>>(),
        }),
    ))
}

/// A queue row as the queue panel draws it.
fn queue_row_json(
    products: &ProductHandles,
    scope: &page::PageToken,
    row: &Arc<playback::QueueRow>,
) -> Value {
    json!({"position": row.position, "track": track_json(products, scope, &row.track, false),
        "playlist_entry": rufin_core::playlists::queued_playlist_entry(&products.source, Arc::clone(row))})
}

fn queue_json(
    products: &ProductHandles,
    state: Option<&playback::PlaybackView>,
    limit: usize,
) -> Value {
    let scope = page::PageToken::selected(products);
    state.map(|state| {
        let current = state.queue_window.iter().position(|row| Some(row.position) == state.queue.current_index).unwrap_or(0);
        let start = current.saturating_sub(limit / 2).min(state.queue_window.len().saturating_sub(limit));
        let rows = state.queue_window.iter().skip(start).take(limit);
        let offset = rows.clone().next().map_or(0, |row| row.position);
        json!({
            "total": state.queue.total, "total_text": localization::track_count_text(state.queue.total as u64),
            "current_index": state.queue.current_index, "loading": state.queue_loading,
            "offset": offset, "window": rows.map(|row| queue_row_json(products, &scope, row)).collect::<Vec<_>>()
        })
    }).unwrap_or(json!({"total": 0, "current_index": null, "loading": false, "offset": 0, "window": []}))
}

/// A list endpoint: the page its parameters name, as HTML for the web page or as JSON.
fn list_route(
    list: &'static str,
    limits: (usize, usize),
) -> axum::routing::MethodRouter<ProductHandles> {
    get(
        move |State(products): State<ProductHandles>,
              Extension(pages): Extension<Pages>,
              headers: hyper::HeaderMap,
              Query(parameters): Query<HashMap<String, String>>| async move {
            list_page(&products, &pages, &headers, list, &parameters, limits).await
        },
    )
}

async fn list_page(
    products: &ProductHandles,
    pages: &Pages,
    headers: &hyper::HeaderMap,
    list: &str,
    parameters: &HashMap<String, String>,
    (default, cap): (usize, usize),
) -> Result<Response<Body>, Error> {
    let token = page::token(products, list, parameters)?;
    let limit = number(parameters, "limit", default)?.min(cap);
    let read = pages.read(headers, &token);
    // A stream that followed this page all along carries what committed meanwhile.
    let followed = read.is_some_and(|read| read.2);
    if token.route == rufin_core::route::Route::Radio {
        let selected = products.source.selected_library();
        // The stream follows the page before it reads, so it hears what plays from then on.
        if let Some(read) = read {
            pages.show(read, token.clone(), Reads::Radio(selected.clone()));
        }
        let mut opened = stations::open(products, selected, !followed).await?;
        opened.missed = opened.missed.filter(|_| !followed);
        return browser::page(
            headers,
            || stations::json(products, &token, &opened),
            |csrf| browser::radio(products, &token, &opened, csrf),
        );
    }
    let offset = number(parameters, "offset", 0)?;
    // A Search page's later windows and other tabs read the search the stream's page holds, so
    // they list what it found and its server's next pages go on from there.
    let held = read
        .filter(|_| token.route == rufin_core::route::Route::Search)
        .and_then(|read| pages.held(read.0, token.options.read?));
    let mut opened = match held {
        Some(view) => page::Opened::searched(token, view, offset, limit).await?,
        None => page::open(products, token, offset, limit).await?,
    };
    if let Some(read) = read {
        pages.show(
            read,
            opened.token.clone(),
            Reads::View(Arc::clone(&opened.view)),
        );
    }
    opened.missed = opened.missed.filter(|_| !followed);
    if opened.token.route == rufin_core::route::Route::Home {
        let block = parameters
            .get("block")
            .map(|block| serde_json::from_value(Value::String(block.clone())))
            .transpose()
            .map_err(bad_request)?;
        let sections = page::home_sections(&opened.view, block);
        return browser::page(
            headers,
            || page::home_json(products, &opened.token, &sections),
            |csrf| browser::home(products, &opened, &sections, csrf),
        );
    }
    let total = boolean(parameters, "total")?;
    browser::page(
        headers,
        || page::json(products, &opened, limit, total),
        |csrf| browser::library(products, &opened, total, csrf),
    )
}

async fn queue_play(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    // The collection routes name a page by the list parameters of its endpoint.
    let list = match request.uri().path().strip_prefix("/api/queue/") {
        Some("album") => Some("albums/tracks"),
        Some("artist") => Some("artists/tracks"),
        Some("genre") => Some("genres/tracks"),
        Some("mood") => Some("moods/tracks"),
        Some("playlist") => Some("playlists/entries"),
        Some("smart-playlist") => Some("smart-playlists/tracks"),
        Some("source") => Some("tracks"),
        _ => None,
    };
    #[derive(Deserialize)]
    struct Input {
        mode: String,
        /// Play Next and the others shuffled, as the menus' shuffled plays.
        #[serde(default)]
        shuffled: bool,
        before: Option<usize>,
        after: Option<usize>,
        uris: Option<Vec<String>>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
        index: Option<usize>,
        anchor_uri: Option<String>,
        anchor_entry: Option<library::PlaylistEntryKey>,
        #[serde(flatten)]
        parameters: HashMap<String, Value>,
    }
    let input: Input = body(request).await?;
    use rufin_core::playback::QueuePlacement;
    let insert = input.mode == "insert";
    let shuffled = input.shuffled;
    let placement = match input.mode.as_str() {
        "replace" => QueuePlacement::Replace { anchor_index: 0 },
        "append" | "insert" => QueuePlacement::End,
        "next" => QueuePlacement::AfterCurrent,
        _ => {
            return Err(bad_request(
                "Queue mode must be replace, append, next or insert",
            ));
        }
    };
    let mut request = if let Some(uris) = input
        .uris
        .filter(|_| list.is_none() && input.page.is_none())
    {
        rufin_core::playback::PlayRequest::uris(uris, placement)
    } else {
        let token = match (input.page, list) {
            (Some(token), _) => token,
            (None, Some(list)) => {
                let parameters = input
                    .parameters
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(key, value)| {
                        let text = value
                            .as_str()
                            .map_or_else(|| value.to_string(), str::to_owned);
                        (key.clone(), text)
                    })
                    .collect();
                page::token(products, list, &parameters)?
            }
            (None, None) => return Err(bad_request("uris or page is required")),
        };
        let gone = || bad_request("Nothing to play here");
        let anchor = match (&input.anchor_uri, input.anchor_entry, &token.route) {
            (None, None, _) if input.index.is_some() => {
                return Err(bad_request(
                    "A row play names its anchor_uri or anchor_entry",
                ));
            }
            (None, None, _) => None,
            (Some(uri), entry, _) => products
                .library
                .track_keys(std::slice::from_ref(uri), &library::ReadCancellation::new())
                .await
                .map_err(internal)?
                .first()
                .map(|key| (*key, entry)),
            (None, Some(entry), rufin_core::route::Route::PlaylistDetail(playlist)) => products
                .library
                .playlist_entry_track(*playlist, entry)
                .map(|key| (key, Some(entry))),
            (None, Some(_), _) => return Err(gone()),
        };
        match (anchor, input.ranges) {
            // Selected rows play in the page's order; an insert queues them or the page as GTK's
            // drop does.
            (_, ranges) if insert || ranges.is_some() => page::selection(products, token, ranges)
                .await?
                .map(|selection| rufin_core::playback::PlayRequest::tracks(selection, placement)),
            // A page without a track plays whole, as its header and the card that opens it do.
            (None, _) => Some(page::play(products, &token, placement).await?),
            (Some((key, entry)), _) => page::open(products, token, 0, 0).await?.view.play_track(
                key,
                entry,
                input.index.unwrap_or(0),
                placement,
                false,
            ),
        }
        .ok_or_else(gone)?
    };
    if shuffled {
        request = request.shuffled(true);
    }
    let queue = products.playback.clone();
    crate::language::blocking(move || {
        if insert {
            return queue.insert_load(request.input, queue_drop_target(input.before, input.after));
        }
        queue.play_selection(request)
    })
    .await
    .map_err(internal)?;
    Ok(accepted())
}

fn queue_drop_target(
    before: Option<usize>,
    after: Option<usize>,
) -> rufin_core::playback::QueueReorderTarget {
    match (before, after) {
        (Some(id), _) => rufin_core::playback::QueueReorderTarget::Before(id),
        (_, Some(id)) => rufin_core::playback::QueueReorderTarget::After(id),
        _ => rufin_core::playback::QueueReorderTarget::End,
    }
}

async fn queue_clear(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    let queue = products.playback.clone();
    let include_current = products
        .settings
        .load()
        .player_display
        .clear_queue_includes_current;
    crate::language::blocking(move || queue.clear(include_current))
        .await
        .map_err(internal)?;
    Ok(accepted())
}

/// The queue's history as core lists it. A row's track is the song its cover is read by.
async fn queue_history(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let history = rufin_core::queue_history::list(&products)
        .await
        .map_err(internal)?;
    let rows = |rows: &[rufin_core::queue_history::HistoryRow]| {
        rows.iter()
            .map(|row| {
                let track = row.track.as_ref().map(|track| {
                    json!({"uri":track.media_uri,
                        "artwork_previews":artwork_previews(&products, track.artwork_binding.iter())})
                });
                json!({"id":row.id,"title":row.title,"subtitle":row.subtitle,"when":row.when,"track":track})
            })
            .collect::<Vec<_>>()
    };
    Ok(json_response(
        StatusCode::OK,
        json!({"devices":rows(&history.devices),"servers":history_servers(history.servers),"queues":rows(&history.queues)}),
    ))
}

/// The history's server rows, each with the address of its icon's picture where it has one.
fn history_servers(rows: Vec<rufin_core::queue_history::ServerRow>) -> Value {
    rows.into_iter()
        .map(|row| {
            let image = browser::link_image(&row.icon);
            let mut row = json!(row);
            row["image"] = json!(image);
            row
        })
        .collect()
}

/// The history's servers once each said what it keeps.
async fn queue_history_start(
    State(products): State<ProductHandles>,
) -> axum::Json<rufin_core::queue_history::StartSettings> {
    axum::Json(rufin_core::queue_history::start_settings(&products))
}

async fn queue_history_servers(
    State(products): State<ProductHandles>,
) -> Result<Response<Body>, Error> {
    let history = rufin_core::queue_history::list(&products)
        .await
        .map_err(internal)?;
    let rows = rufin_core::queue_history::server_rows(&products, history.servers).await;
    Ok(json_response(StatusCode::OK, history_servers(rows)))
}

async fn queue_history_restore(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let id = body(request).await?;
    rufin_core::queue_history::restore(&products, id)
        .await
        .map_err(bad_request)?;
    Ok(accepted())
}

async fn queue_history_save(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: String,
    }
    let input: Input = body(request).await?;
    rufin_core::queue_history::save_to_server(&products, input.source)
        .await
        .map_err(bad_request)?;
    Ok(accepted())
}

async fn queue_activate(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let input: QueuePosition = body(request).await?;
    let queue = products.playback.clone();
    crate::language::blocking(move || queue.activate(input.position))
        .await
        .map_err(internal)?;
    Ok(accepted())
}

async fn queue_remove(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    /// One entry, as a row's menu removes it, or the queue's selection.
    #[derive(Deserialize)]
    struct Input {
        position: Option<usize>,
        #[serde(default)]
        positions: Vec<usize>,
    }
    let input = body::<Input>(request).await?;
    let queue = products.playback.clone();
    crate::language::blocking(move || match input.position {
        Some(position) => queue.remove(position),
        None => queue.remove_many(rufin_core::playback::QueueSelection::Positions(
            input.positions,
        )),
    })
    .await
    .map_err(internal)?;
    Ok(accepted())
}

async fn playback_command(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let path = request.uri().path().to_owned();
    let transport = products.playback.clone();
    let action = path.trim_start_matches("/api/playback/").to_owned();
    let wait = request.uri().query().is_some_and(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| key == "wait" && value != "false")
    });
    let value: Value = if matches!(
        action.as_str(),
        "play" | "pause" | "play-pause" | "stop" | "next" | "previous"
    ) {
        Value::Null
    } else {
        body(request).await?
    };
    // What the player reports from here on is this command's, for a caller that waits.
    let mut handled = wait.then(|| products.playback.updates.subscribe());
    crate::language::blocking(move || -> Result<(), Error> {
        let toggles = value.get("toggle").and_then(Value::as_bool) == Some(true);
        match action.as_str() {
            "play" => transport.play(),
            "pause" => transport.pause(),
            "play-pause" => transport.play_pause(),
            "stop" => transport.stop(),
            "next" => transport.next(),
            "previous" => transport.previous(),
            "auto-dj" => match value.get("enabled").and_then(Value::as_bool) {
                Some(enabled) => transport.set_auto_dj(enabled),
                None => transport.toggle_auto_dj(),
            },
            "sleep-timer" => transport.set_sleep_timer(sleep_timer_request(&value)?),
            "seek" => match (
                value.get("position_ms").and_then(Value::as_u64),
                value.get("offset_ms").and_then(Value::as_i64),
            ) {
                (Some(position), None) => transport.seek_millis(position),
                (None, Some(offset)) => transport.seek_by(offset),
                _ => {
                    return Err(bad_request(
                        "Send position_ms, a nonnegative integer, or offset_ms, an integer",
                    ));
                }
            },
            "volume" => match (
                value.get("volume").and_then(Value::as_f64),
                value.get("change").and_then(Value::as_f64),
            ) {
                (Some(volume), None) => {
                    if value
                        .get("persist")
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                    {
                        transport.persist_volume(volume);
                    } else {
                        transport.set_volume(volume);
                    }
                }
                (None, Some(change)) => transport.adjust_volume(change),
                _ => return Err(bad_request("Send volume or change, a number")),
            },
            "mute" if toggles => {
                transport.toggle_mute();
            }
            "mute" => transport.set_muted(
                value
                    .get("muted")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| bad_request("Send muted, true or false, or toggle: true"))?,
            ),
            "shuffle" if toggles => transport.toggle_shuffle(),
            "shuffle" => transport.set_shuffle(
                value
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| bad_request("Send enabled, true or false, or toggle: true"))?,
            ),
            "repeat" => match value.get("mode").and_then(Value::as_str) {
                Some("off") => transport.set_repeat(playback::QueueRepeatMode::Off),
                Some("one") => transport.set_repeat(playback::QueueRepeatMode::One),
                Some("all") => transport.set_repeat(playback::QueueRepeatMode::All),
                Some("cycle") => transport.cycle_repeat(),
                _ => return Err(bad_request("Repeat mode must be off, one, all or cycle")),
            },
            _ => return Err(error(StatusCode::NOT_FOUND, "Route not found")),
        }
        if wait {
            transport.settle();
        }
        Ok(())
    })
    .await
    .map_err(internal)??;
    let Some(handled) = handled.as_mut() else {
        return Ok(accepted());
    };
    // The player has published by now, so what it reported is already waiting.
    let failure = futures_util::FutureExt::now_or_never(handled.recv())
        .and_then(Result::ok)
        .flatten()
        .and_then(|publication| {
            publication
                .notices
                .into_iter()
                .find_map(|notice| match notice {
                    playback::PlaybackNotice::OperationFailed(error) => Some(error),
                    _ => None,
                })
        });
    match failure {
        Some(failure) => Err(error(StatusCode::CONFLICT, failure)),
        None => Ok(json_response(
            StatusCode::OK,
            playback_json(
                &products,
                products.playback.updates.current().as_deref(),
                true,
            ),
        )),
    }
}

#[derive(Deserialize)]
struct Identifier {
    id: String,
}

#[derive(Deserialize)]
struct QueuePosition {
    position: usize,
}

async fn body<T: serde::de::DeserializeOwned>(mut request: Request<Body>) -> Result<T, Error> {
    if let Some(SubmittedForm(fields)) = request.extensions_mut().remove::<SubmittedForm>() {
        return form_input(fields);
    }
    let bytes = request
        .into_body()
        .collect()
        .await
        .map_err(bad_request)?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(bad_request)
}

/// `body` for a route that takes a large payload on purpose (the musid LX script import and
/// cookies): the request body is read up to `limit` bytes and no further, whatever the client sends.
async fn body_up_to<T: serde::de::DeserializeOwned>(
    mut request: Request<Body>,
    limit: usize,
) -> Result<T, Error> {
    if let Some(SubmittedForm(fields)) = request.extensions_mut().remove::<SubmittedForm>() {
        return form_input(fields);
    }
    let bytes = axum::body::to_bytes(request.into_body(), limit)
        .await
        .map_err(bad_request)?;
    serde_json::from_slice(&bytes).map_err(bad_request)
}

/// The input of a form post: its `payload` field as JSON, overlaid with the other posted fields.
fn form_input<T: serde::de::DeserializeOwned>(fields: HashMap<String, String>) -> Result<T, Error> {
    let mut value = match fields.get("payload") {
        Some(payload) => match serde_json::from_str::<serde_json::Map<String, Value>>(payload) {
            Ok(value) => Value::Object(value),
            Err(error) => return Err(bad_request(error)),
        },
        None => json!({}),
    };
    for (name, text) in &fields {
        if matches!(name.as_str(), "csrf" | "return" | "payload") {
            continue;
        }
        value[name] = if matches!(
            name.as_str(),
            "volume" | "position_ms" | "position" | "before" | "after"
        ) {
            match serde_json::from_str(text) {
                Ok(value) => value,
                Err(error) => return Err(bad_request(error)),
            }
        } else if name == "library" && text.is_empty() {
            Value::Null
        } else {
            Value::String(text.clone())
        };
    }
    serde_json::from_value(value).map_err(bad_request)
}

fn required<'a>(parameters: &'a HashMap<String, String>, key: &str) -> Result<&'a str, Error> {
    parameters
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| bad_request(format!("{key} is required")))
}

fn number(parameters: &HashMap<String, String>, key: &str, default: usize) -> Result<usize, Error> {
    parameters
        .get(key)
        .map(|value| value.parse().map_err(bad_request))
        .unwrap_or(Ok(default))
}

fn boolean(parameters: &HashMap<String, String>, key: &str) -> Result<bool, Error> {
    parameters
        .get(key)
        .map(|value| value.parse().map_err(bad_request))
        .unwrap_or(Ok(false))
}

/// The `sort` names help.json documents, and the field each one names.
const SORTS: [(&str, LibraryField); 30] = [
    ("position", LibraryField::RowIndex),
    ("title", LibraryField::Title),
    ("track_number", LibraryField::TrackNumber),
    ("artist", LibraryField::Artist),
    ("album_artist", LibraryField::AlbumArtist),
    ("album", LibraryField::Album),
    ("year", LibraryField::Year),
    ("release_date", LibraryField::ReleaseDate),
    ("date_added", LibraryField::DateAdded),
    ("date_modified", LibraryField::DateModified),
    ("date_favorited", LibraryField::DateFavorited),
    ("last_played", LibraryField::LastPlayed),
    ("play_count", LibraryField::PlayCount),
    ("rating", LibraryField::UserRating),
    ("genre", LibraryField::Genre),
    ("bpm", LibraryField::Bpm),
    ("bitrate", LibraryField::Bitrate),
    ("sample_rate", LibraryField::SampleRate),
    ("bit_depth", LibraryField::BitDepth),
    ("channels", LibraryField::Channels),
    ("format", LibraryField::Format),
    ("source", LibraryField::Source),
    ("disc_number", LibraryField::DiscNumber),
    ("duration", LibraryField::Duration),
    ("favorite", LibraryField::Favorite),
    ("loudness_range", LibraryField::LoudnessRange),
    ("integrity", LibraryField::Integrity),
    ("decoded_length", LibraryField::DecodedLength),
    ("track_count", LibraryField::SongCount),
    ("album_count", LibraryField::AlbumCount),
];

/// The `sort` names a list takes and their titles, as GTK titles them.
fn sort_options(key: LibraryListKey) -> Vec<(&'static str, &'static str)> {
    available_sort_fields(key)
        .iter()
        .filter_map(|field| {
            let (name, _) = SORTS.iter().find(|(_, sorted)| sorted == field)?;
            Some((
                *name,
                rufin_core::settings::presentation::library_sort_title(key, *field),
            ))
        })
        .collect()
}

/// Reads `sort` as a documented name for a field `key` sorts by. `position` and `definition`
/// name a list's own order: a playlist's, or a smart playlist's saved one.
fn sort(
    parameters: &HashMap<String, String>,
    key: LibraryListKey,
) -> Result<Option<LibraryField>, Error> {
    let Some(name) = parameters.get("sort") else {
        return Ok(None);
    };
    if matches!(name.as_str(), "position" | "definition") {
        return Ok(Some(LibraryField::RowIndex));
    }
    SORTS
        .iter()
        .find(|(api, field)| api == name && available_sort_fields(key).contains(field))
        .map(|(_, field)| Some(*field))
        .ok_or_else(|| bad_request("Unknown sort"))
}

/// The documented name of the order a list reads in.
fn sort_name(key: LibraryListKey, sort: LibraryField) -> &'static str {
    if key == LibraryListKey::SmartPlaylistTracks && sort == LibraryField::RowIndex {
        return "definition";
    }
    SORTS
        .iter()
        .find(|(_, field)| *field == sort)
        .map_or("title", |(name, _)| name)
}

/// A queued or playing track, whose links open pages of the selected library `scope`.
fn track_json(
    products: &ProductHandles,
    scope: &page::PageToken,
    track: &library::TrackView,
    include_preview: bool,
) -> Value {
    let mut row = json!({"uri":track.media_uri,"source_id":track.source_id,"title":track.metadata.title,"artist":track.metadata.artist,"album":track.metadata.album,"duration_ms":track.metadata.duration_millis,"favorite":track.state.favorite,
        "station":library::station_stream(&track.media_uri).is_some(),"video":track.metadata.video||track.access.video_uri.is_some()});
    let shown = library::Row::Track(library::TrackRow::from(track.clone()));
    page::links(products, scope, &shown, &mut row);
    row["rating"] = json!(track.state.rating);
    let settings = products.settings.load();
    row["menu"] = json!(rufin_core::menu::menu(&products.source, &settings, &shown));
    browser::menu_parts(products, &shown, &mut row);
    if include_preview {
        row["artwork_previews"] = json!(artwork_previews(products, track.artwork_binding.iter()));
    }
    row
}
/// The cover a radio station plays under, the song's or its logo, which follows the song and
/// not the row's URI; None for a track, whose URI names its cover.
fn live_picture(current: &playback::CurrentMedia) -> Option<String> {
    current.live.as_ref()?;
    current
        .row
        .track
        .artwork_binding
        .as_deref()
        .map(media::picture)
}

fn playback_json(
    products: &ProductHandles,
    state: Option<&playback::PlaybackView>,
    include_preview: bool,
) -> Value {
    let Some(state) = state else {
        return Value::Null;
    };
    let status = match state.transport.effective_state() {
        playback::TransportStatus::Stopped => "stopped",
        playback::TransportStatus::Resolving => "resolving",
        playback::TransportStatus::Buffering => "buffering",
        playback::TransportStatus::Playing => "playing",
        playback::TransportStatus::Paused => "paused",
        playback::TransportStatus::Failed => "failed",
    };
    json!({
        "state":status,"position_ms":state.transport.position_millis,"playback_rate":state.transport.playback_rate,"duration_ms":state.transport.duration_millis,"can_seek":state.transport.can_seek,
        "current":state.transport.current.as_ref().map(|current| json!({"position":state.queue.current_index,"media_uri":current.id.media_uri,
            "contexts":match &current.row.provenance {
                playback::QueueProvenance::Context { context_id, .. } => rufin_core::collection_context::playing_contexts(context_id).collect::<Vec<_>>(),
                _ => Vec::new(),
            },"run":current.id.run.map(playback::RunId::get),"track":track_json(products, &page::PageToken::selected(products), &current.row.track, include_preview),"labels":rufin_core::settings::presentation::now_playing_labels(Some(current), None),"output_check":rufin_core::settings::presentation::output_check(Some(current)),"output_verdict":rufin_core::settings::presentation::output_verdict(Some(current)).map(verdict_json),
            "fixed_volume":current.stream.as_ref().is_some_and(|stream| stream.fixed_volume),
            "live":current.live.is_some(),"picture":live_picture(current),
            "video":rufin_core::playback::video_toggle(&products.settings.load(), Some(current)),
            "playlist_entry":rufin_core::playlists::queued_playlist_entry(&products.source, Arc::clone(&current.row))})),
        "volume":state.controls.volume,"muted":state.controls.muted,"shuffle":state.controls.shuffle_enabled,"auto_dj":state.controls.auto_dj_enabled,
        "repeat":match state.controls.repeat_mode {playback::QueueRepeatMode::Off=>"off",playback::QueueRepeatMode::One=>"one",playback::QueueRepeatMode::All=>"all"},
        "queue_total":state.queue.total,"queue_loading":state.queue_loading,"refilling":state.transport.refilling(),"error":state.transport.error,
        "queue_revision":state.queue.revision,
        "sleep_timer":state.controls.sleep_timer.map(sleep_timer_json),
        "output_setup":state.controls.output_setup.as_ref().map(output_setup_json),
        // Where it plays: the output button's label, and the stream a page plays as an output.
        "output_title":(state.controls.playback_output != playback::PlaybackOutput::Local)
            .then(|| rufin_core::settings::presentation::playback_output_title(&state.controls.playback_output, None)),
        "stream_output":state.controls.playback_output.stream_device()
    })
}

/// The output being set up or checked for bit-perfect playback, with what the check found.
fn output_setup_json(setup: &playback::OutputSetupView) -> Value {
    match &setup.step {
        playback::OutputSetupStep::Checking => json!({"output":setup.output,"step":"checking"}),
        playback::OutputSetupStep::Checked { facts } => json!({
            "output":setup.output,"step":"checked","facts":{
                "offers":facts.offers,"result":facts.result,"holding":facts.holding,"volume":facts.volume,
                "rates":facts.rates,"receiver_codecs":facts.receiver_codecs,"asks_receiver":facts.asks_receiver
            }
        }),
        playback::OutputSetupStep::Failed { reason } => {
            json!({"output":setup.output,"step":"failed","reason":reason})
        }
    }
}

/// The running timer with the texts GTK shows; the page counts `remaining_ms` down.
fn sleep_timer_json(timer: playback::SleepTimerView) -> Value {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64);
    let text = rufin_core::playback::sleep_timer_text(timer, now);
    let (kind, value) = match timer.choice {
        playback::SleepTimerChoice::Minutes { minutes } => ("minutes", minutes),
        playback::SleepTimerChoice::Tracks { tracks } => ("tracks", tracks),
    };
    json!({
        "kind":kind,"value":value,"finish_track":timer.finish_track,"tracks_left":timer.tracks_left,
        "remaining_ms":timer.ends_at_unix_millis.map(|end| (end - now).max(0)),
        "countdown":text.countdown,"caption":text.caption,"short":text.short,"extend":text.extend
    })
}

fn sleep_timer_request(value: &Value) -> Result<rufin_core::playback::SleepTimerRequest, Error> {
    use rufin_core::playback::SleepTimerRequest;
    Ok(match value.get("action").and_then(Value::as_str) {
        Some("start") => {
            let count = value
                .get("value")
                .and_then(Value::as_u64)
                .and_then(|count| u32::try_from(count).ok())
                .ok_or_else(|| bad_request("value must be a positive integer"))?;
            SleepTimerRequest::Start {
                choice: match value.get("kind").and_then(Value::as_str) {
                    Some("minutes") => playback::SleepTimerChoice::Minutes { minutes: count },
                    Some("tracks") => playback::SleepTimerChoice::Tracks { tracks: count },
                    _ => return Err(bad_request("kind must be minutes or tracks")),
                },
                finish_track: value
                    .get("finish_track")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }
        }
        Some("extend") => SleepTimerRequest::Extend,
        Some("finish_track") => SleepTimerRequest::FinishTrack {
            enabled: value
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| bad_request("enabled must be true or false"))?,
        },
        Some("off") => SleepTimerRequest::Off,
        _ => {
            return Err(bad_request(
                "action must be start, extend, finish_track or off",
            ));
        }
    })
}

fn accepted() -> Response<Body> {
    json_response(StatusCode::ACCEPTED, json!({"accepted":true}))
}
async fn completion<T>(receiver: async_channel::Receiver<Result<T, String>>) -> Result<T, Error> {
    receiver
        .recv()
        .await
        .map_err(internal)?
        .map_err(bad_request)
}
fn key<T: serde::de::DeserializeOwned>(
    parameters: &HashMap<String, String>,
    name: &str,
) -> Result<T, Error> {
    serde_json::from_str(required(parameters, name)?).map_err(bad_request)
}
fn event_response(body: Body) -> Response<Body> {
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-store")
        // nginx otherwise holds events back until its buffer fills.
        .header("x-accel-buffering", "no")
        .body(body)
        .expect("static response headers")
}
fn bad_request(error: impl std::fmt::Display) -> Error {
    self::error(StatusCode::BAD_REQUEST, error)
}
fn internal(error: impl std::fmt::Display) -> Error {
    self::error(StatusCode::INTERNAL_SERVER_ERROR, error)
}
/// An entity tag for `parts`, quoted as the header carries it.
fn entity_tag(parts: &[&[u8]]) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let hex = hasher.finalize().to_hex();
    format!("\"{}\"", hex.chars().take(32).collect::<String>())
}

/// Whether the browser already holds what `tag` names: then it gets "not modified" and no body.
fn not_modified(
    request: &hyper::HeaderMap,
    tag: &str,
    cache: &'static str,
) -> Option<Response<Body>> {
    let held = request.get(hyper::header::IF_NONE_MATCH)?.to_str().ok()?;
    held.split(',')
        .map(|entry| entry.trim().trim_start_matches("W/"))
        .any(|entry| entry == tag || entry == "*")
        .then(|| {
            Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(hyper::header::ETAG, tag)
                .header(hyper::header::CACHE_CONTROL, cache)
                .body(Body::empty())
                .expect("not modified headers")
        })
}

fn json_response(status: StatusCode, value: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .header("cache-control", "no-store")
        .body(Body::from(value.to_string()))
        .expect("static response headers")
}

fn error(status: StatusCode, message: impl std::fmt::Display) -> Error {
    (status, axum::Json(json!({"error":message.to_string()})))
}
#[derive(Clone)]
struct SubmittedForm(HashMap<String, String>);

async fn authorize(
    State(authorization): State<Arc<Authorization>>,
    Extension(peer): Extension<SocketAddr>,
    mut request: Request<Body>,
    next: Next,
) -> Response<Body> {
    let is_form = request
        .headers()
        .get(hyper::header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h.split(';').next() == Some("application/x-www-form-urlencoded"));
    let form = if is_form {
        let body = std::mem::replace(request.body_mut(), Body::empty());
        // Read before the session is checked, so a form is held to what a form posts.
        let fields = match axum::body::to_bytes(body, 64 * 1024).await {
            Ok(bytes) => url::form_urlencoded::parse(&bytes)
                .into_owned()
                .collect::<HashMap<String, String>>(),
            Err(error) => return bad_request(error).into_response(),
        };
        Some(SubmittedForm(fields))
    } else {
        None
    };
    let token = request
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    let session = token
        .is_none()
        .then(|| authorization.session(request.headers()))
        .flatten();
    if let Some(session) = &session {
        if !matches!(*request.method(), hyper::Method::GET | hyper::Method::HEAD) {
            let submitted = form
                .as_ref()
                .and_then(|form| form.0.get("csrf").map(String::as_str))
                .or_else(|| {
                    request
                        .headers()
                        .get("x-rufin-csrf")
                        .and_then(|v| v.to_str().ok())
                });
            if submitted != Some(session.csrf.as_str()) {
                return error(StatusCode::FORBIDDEN, "Invalid form token").into_response();
            }
        }
        authorization.seen(&session.id, peer.ip());
        request.extensions_mut().insert(session.clone());
    } else if let Err(response) = authorization.check(peer.ip(), token, Instant::now()) {
        return *response;
    }
    let target = form.as_ref().map(|form| {
        form.0
            .get("return")
            .filter(|v| v.starts_with("/?") && !v.contains(['\r', '\n']))
            .cloned()
            .unwrap_or_else(|| "/".into())
    });
    if let Some(form) = form {
        request.extensions_mut().insert(form);
    }
    let response = next.run(request).await;
    if response.status().is_success() {
        if let Some(target) = target {
            return axum::response::Redirect::to(&target).into_response();
        }
    }
    let streaming = response
        .headers()
        .get(hyper::header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    match session {
        // A removed browser stops receiving what it was following.
        Some(BrowserSession { id, .. }) if streaming => {
            let (parts, body) = response.into_parts();
            let ended = authorization.ended(id);
            Response::from_parts(
                parts,
                Body::from_stream(body.into_data_stream().take_until(ended)),
            )
        }
        _ => response,
    }
}

fn publication_json(
    products: &ProductHandles,
    publication: Option<&playback::PlaybackProjection>,
    include_preview: bool,
) -> Value {
    let mut value = playback_json(products, publication.map(|p| &p.view), include_preview);
    if let Some(publication) = publication {
        value["notices"] = publication.notices.iter().map(|notice| match notice {
                        playback::PlaybackNotice::RunStarted(run) => json!({"type":"run_started","run":run.get()}),
                        playback::PlaybackNotice::PositionDiscontinuity(position) => json!({"type":"position_discontinuity","run":position.run.get(),"position_ms":position.position_millis}),
                        playback::PlaybackNotice::OperationFailed(error) => json!({"type":"operation_failed","error":error}),
                        playback::PlaybackNotice::Message(text) => json!({"type":"message","text":text}),
                        }).collect::<Vec<_>>().into();
    }
    value
}

/// The page each live events stream shows, for the refresh verdicts its frames carry, after
/// the page reads it got. A page read sent with `X-Rufin-Events: <stream>` becomes that
/// stream's page unless the stream got a later read.
#[derive(Clone, Default)]
struct Pages(Arc<Mutex<HashMap<u64, (u64, Option<Shown>)>>>);

type Shown = (page::PageToken, Reads);

/// What answers a change for the page a stream shows: the View core opened for it, or for the
/// Radio page, which reads no View, the library selected when it read.
#[derive(Clone)]
enum Reads {
    View(Arc<rufin_core::view::View>),
    Radio(Option<rufin_core::runtime::SelectedLibrary>),
}

impl Reads {
    fn refresh(
        &self,
        products: &ProductHandles,
        changed: &rufin_core::source::feed::Changed,
    ) -> rufin_core::view::Refresh {
        let current = products.source.selected_library();
        match self {
            Self::View(view) => view.refresh(current.as_ref(), changed),
            Self::Radio(opened_with) => rufin_core::view::refresh_unread(
                &rufin_core::route::Route::Radio,
                opened_with.as_ref(),
                current.as_ref(),
                changed,
            ),
        }
    }
}

impl Pages {
    /// Counts a read of `token` for the stream the headers name: the stream, the read's place
    /// and whether the stream follows that page already.
    fn read(
        &self,
        headers: &hyper::HeaderMap,
        token: &page::PageToken,
    ) -> Option<(u64, u64, bool)> {
        let stream = headers.get("x-rufin-events")?.to_str().ok()?.parse().ok()?;
        let mut pages = self.0.lock();
        let (reads, shown) = pages.get_mut(&stream)?;
        *reads += 1;
        Some((
            stream,
            *reads,
            shown
                .as_ref()
                .is_some_and(|(page, _)| page.anew() == token.anew()),
        ))
    }

    fn show(&self, (stream, place, _): (u64, u64, bool), token: page::PageToken, page: Reads) {
        let mut pages = self.0.lock();
        if let Some((reads, shown)) = pages.get_mut(&stream)
            && *reads == place
        {
            *shown = Some((token, page));
        }
    }

    /// The View of the page `stream` shows, when it is the read `read`.
    fn held(&self, stream: u64, read: u64) -> Option<Arc<rufin_core::view::View>> {
        match self.page(stream)? {
            Reads::View(view) if view.read() == read => Some(view),
            _ => None,
        }
    }

    fn page(&self, stream: u64) -> Option<Reads> {
        let pages = self.0.lock();
        pages
            .get(&stream)
            .and_then(|(_, shown)| Some(shown.as_ref()?.1.clone()))
    }
}

/// An events stream's place in [`Pages`], which it leaves when the stream closes.
struct Stream {
    id: u64,
    pages: Pages,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.pages.0.lock().remove(&self.id);
    }
}

async fn events(
    State(products): State<ProductHandles>,
    Extension(pages): Extension<Pages>,
    Extension(authorization): Extension<Arc<Authorization>>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Response<Body> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Changes from before the page opens on, so none committed while it opens is lost.
    let catalog = products.source.changes();
    // The page the client shows when it connects; one that does not open has nothing to follow.
    let page = match page::token(&products, "page", &parameters) {
        Ok(token) if token.route == rufin_core::route::Route::Radio => {
            let selected = products.source.selected_library();
            Some((token, Reads::Radio(selected)))
        }
        Ok(token) => page::open(&products, token, 0, 0)
            .await
            .ok()
            .map(|opened| (opened.token, Reads::View(opened.view))),
        Err(_) => None,
    };
    pages.0.lock().insert(id, (0, page));
    let stream = Stream { id, pages };
    let receivers = (
        products.playback.updates.subscribe(),
        products.source.operation(),
        products.source.configuration_changes(),
        products.lyrics.current(),
        products.appearance.subscribe(),
        products.settings.changes(),
        catalog,
        products.clone(),
        true,
        None,
        rufin_core::settings::SidebarSettings::default(),
        stream,
        authorization.sessions(),
        Value::Null,
        products.waveform.clone(),
        products.lyrics.save_failures(),
        products.downloads.subscribe(),
        products.downloads.status().toast_revision,
        products.lyrics.dictionary_status(),
        search_settings(&products.settings.load()),
    );
    let stream = futures_util::stream::unfold(
        receivers,
        |(
            mut playback,
            mut source,
            mut sources,
            mut lyrics,
            mut appearance,
            mut sidebar,
            catalog,
            products,
            first,
            mut previous,
            mut pins,
            stream,
            mut signed_in,
            mut lyrics_display,
            mut waveform,
            mut save_failures,
            downloads,
            mut download_toast,
            mut dictionary,
            mut search,
        )| async move {
            let values = if first {
                let publication = playback.recv().await.ok()?;
                let mut value = playback_event_json(&products, publication, &mut previous, true);
                value["stream"] = json!(stream.id);
                value["source"] = source_json(&source.borrow_and_update());
                let current = lyrics.borrow_and_update().clone();
                value["lyrics"] = media::lyrics_json(
                    &products.lyrics,
                    &current,
                    &products.settings.load().lyrics,
                );
                value["appearance"] = json!(*appearance.borrow_and_update());
                value["waveform"] = media::waveform_json(&waveform.borrow_and_update());
                value["japanese_dictionary"] = media::dictionary_json(&dictionary.borrow_and_update());
                pins = sidebar.borrow_and_update().ui.sidebar.clone();
                lyrics_display = value["lyrics"]["display"].clone();
                value["pins_changed"] = json!(true);
                vec![value]
            } else {
                tokio::select! {
                    publication = playback.recv() => {
                        let publication = publication.ok()?;
                        let reread = matches!(stream.pages.page(stream.id), Some(Reads::Radio(_)))
                            && on_air(previous.as_ref()) != on_air(publication.as_ref().map(|publication| &publication.view));
                        let mut value = playback_event_json(&products, publication, &mut previous, false);
                        if reread {
                            value["page_refresh"] = json!("reread");
                        }
                        vec![value]
                    },
                    changed = source.changed() => { changed.ok()?; vec![json!({"source":source_json(&source.borrow_and_update())})] },
                    // The sources, with whether each one's server answers.
                    changed = sources.changed() => { changed.ok()?; vec![json!({"sources_changed":true})] },
                    changed = lyrics.changed() => {
                        changed.ok()?;
                        let current = lyrics.borrow_and_update().clone();
                        vec![json!({"lyrics":media::lyrics_json(&products.lyrics, &current, &products.settings.load().lyrics)})]
                    },
                    changed = appearance.changed() => { changed.ok()?; vec![json!({"appearance":*appearance.borrow_and_update()})] },
                    changed = waveform.changed() => { changed.ok()?; vec![json!({"waveform":media::waveform_json(&waveform.borrow_and_update())})] },
                    changed = dictionary.changed() => {
                        changed.ok()?;
                        vec![json!({"japanese_dictionary":media::dictionary_json(&dictionary.borrow_and_update())})]
                    },
                    // Lyrics that could not be written to the track's source.
                    failed = save_failures.recv() => match failed {
                        Ok((media_id, message)) => vec![json!({"lyrics_save_failed":{"media_uri":media_id.media_uri,"message":message}})],
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Vec::new(),
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    // The pins, and the page when it reads in the saved order or lists, or shows which
                    // of its stations are pinned.
                    changed = sidebar.changed() => {
                        changed.ok()?;
                        let now = Arc::clone(&sidebar.borrow_and_update());
                        let pinned = now.ui.sidebar != pins;
                        let reread = match stream.pages.page(stream.id) {
                            Some(Reads::View(view)) => view.settings_reread(&now.ui).is_some(),
                            Some(Reads::Radio(_)) => pinned,
                            None => false,
                        };
                        // A Search page searches again where Search now looks and with the
                        // sections it now shows, as a source change opens it again.
                        let searched = search_settings(&now.ui);
                        let research = searched != search
                            && matches!(stream.pages.page(stream.id), Some(Reads::View(view)) if *view.route() == rufin_core::route::Route::Search);
                        search = searched;
                        let mut values = match (research, reread) {
                            (true, _) => vec![json!({"page_refresh":"reopen"})],
                            (false, true) => vec![json!({"page_refresh":"reread"})],
                            (false, false) => Vec::new(),
                        };
                        if pinned { pins = now.ui.sidebar.clone(); values.push(json!({"pins_changed":true})) }
                        // How the lyrics show changes without new lyrics.
                        let display = media::lyrics_display_json(&now.ui.lyrics.preferences);
                        if display != lyrics_display {
                            lyrics_display = display;
                            let current = lyrics.borrow().clone();
                            values.push(json!({"lyrics":media::lyrics_json(&products.lyrics, &current, &now.ui.lyrics)}));
                        }
                        values
                    },
                    changed = catalog.next() => vec![changed_json(&products, stream.pages.page(stream.id).as_ref(), &changed?)],
                    // The signed-in devices Preferences lists.
                    changed = signed_in.changed() => { changed.ok()?; vec![json!({"controller_sessions_changed":true})] },
                    // What a download started, queued or failed says, once per toast.
                    status = downloads.next() => {
                        let status = status.ok()?;
                        if status.toast_revision == download_toast { Vec::new() } else {
                            download_toast = status.toast_revision;
                            status.toast.map(|toast| json!({"download_toast": match toast {
                                rufin_core::downloads::DownloadToast::Operation(feedback) => json!({"operation":feedback}),
                                rufin_core::downloads::DownloadToast::Message(message) => json!({"message":message}),
                            }})).into_iter().collect()
                        }
                    },
                }
            };
            Some((
                values,
                (
                    playback, source, sources, lyrics, appearance, sidebar, catalog, products,
                    false, previous, pins, stream, signed_in, lyrics_display, waveform,
                    save_failures, downloads, download_toast, dictionary, search,
                ),
            ))
        },
    )
    .flat_map(|values| {
        futures_util::stream::iter(values.into_iter().map(|value| {
            Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                "event: update\ndata: {value}\n\n"
            ))))
        }))
    });
    event_response(Body::new(StreamBody::new(stream)))
}

/// Where Search looks and the sections it shows, which a shown Search page searches with.
fn search_settings(
    settings: &rufin_core::settings::app::Settings,
) -> (
    rufin_core::settings::app::SearchScope,
    Vec<library::SearchSection>,
) {
    (
        settings.application.search_scope,
        settings.application.search_sections.clone(),
    )
}

/// A source operation with what it says, as GTK words it.
fn source_json(operation: &rufin_core::runtime::source::SourceOperation) -> Value {
    let mut value = json!(operation);
    value["text"] = json!(rufin_core::runtime::source::source_operation_text(
        operation
    ));
    value
}

/// What of playback the Radio page shows: the item that plays, with the song a station
/// announces, and whether it plays or is paused.
fn on_air(
    view: Option<&playback::PlaybackView>,
) -> Option<(Option<&playback::CurrentMedia>, bool)> {
    view.map(|view| {
        (
            view.transport.current.as_ref(),
            view.transport.desired_playing,
        )
    })
}

/// The update frame of one catalog change: its flags and what it shows on the stream's page
/// ([`show_changed`]).
fn changed_json(
    products: &ProductHandles,
    shown: Option<&Reads>,
    changed: &rufin_core::source::feed::Changed,
) -> Value {
    let mut value = json!({
        "catalog_acquired": changed.all || !changed.sources.is_empty(),
        "pins_changed": rufin_core::view::pins_refresh(&products.source, changed),
    });
    let refresh = shown.map(|page| page.refresh(products, changed));
    show_changed(&mut value, refresh, changed);
    value
}

/// What `changed` shows on the page a client shows, given the `refresh` it means for that
/// page: whether it reads the page again (`page_refresh`: reread, or reopen in the selected
/// source and music folder) and the favorites and ratings that changed, which the rows that
/// show them patch in.
fn show_changed(
    value: &mut Value,
    refresh: Option<rufin_core::view::Refresh>,
    changed: &rufin_core::source::feed::Changed,
) {
    use rufin_core::view::Refresh;
    match refresh {
        Some(Refresh::Reread) => value["page_refresh"] = json!("reread"),
        Some(Refresh::Reopen) => value["page_refresh"] = json!("reopen"),
        Some(Refresh::Nothing) | None => {}
    }
    if !changed.items.is_empty() {
        value["states"] = changed
            .items
            .iter()
            .map(|state| {
                let (library::FavoriteTarget::Track(uri)
                | library::FavoriteTarget::Album(uri)
                | library::FavoriteTarget::Artist(uri)) = &state.target;
                let mut shown = library::TrackState::default();
                state.show_in(&mut shown);
                let text = rufin_core::settings::presentation::stored_rating(shown.rating);
                json!({"uri":uri,"favorite":shown.favorite,"rating":shown.rating,"rating_text":text})
            })
            .collect();
    }
}

fn playback_event_json(
    products: &ProductHandles,
    publication: Option<playback::PlaybackProjection>,
    previous: &mut Option<playback::PlaybackView>,
    first: bool,
) -> Value {
    let current = publication.as_ref().map(|publication| &publication.view);
    let changed = match (previous.as_ref(), current) {
        (Some(previous), Some(current)) => {
            previous.queue != current.queue
                || previous.queue_loading != current.queue_loading
                || previous.queue_window != current.queue_window
        }
        (None, None) => false,
        _ => true,
    };
    let preview_changed = first
        || previous
            .as_ref()
            .and_then(|view| view.transport.current.as_ref())
            != current.and_then(|view| view.transport.current.as_ref());
    let mut value =
        json!({"playback": publication_json(products, publication.as_ref(), preview_changed)});
    if first || changed {
        value["queue"] = queue_json(products, current, library::QUEUE_CONTEXT_LIMIT);
    }
    *previous = publication.map(|publication| publication.view);
    value
}

/// A status line beside the Bit-perfect switch: its lead, colored by `tone` ("unchanged",
/// "altered" or "plain"), and what follows it.
fn verdict_json(line: rufin_core::settings::presentation::VerdictLine) -> serde_json::Value {
    use rufin_core::settings::presentation::VerdictTone;
    let tone = match line.tone {
        VerdictTone::Unchanged => "unchanged",
        VerdictTone::Altered => "altered",
        VerdictTone::Plain => "plain",
    };
    json!({"label": line.label, "tone": tone, "detail": line.detail})
}

#[cfg(test)]
mod body_tests {
    use super::*;

    #[tokio::test]
    async fn a_body_over_its_limit_is_refused_before_it_is_read() {
        let limit = 11 * 1024 * 1024;
        let request = Request::builder()
            .method("POST")
            .body(Body::from(vec![b'x'; limit + 1]))
            .expect("request");
        let error = body_up_to::<Value>(request, limit)
            .await
            .expect_err("over the limit");
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_body_within_its_limit_is_read_whole() {
        let limit = 11 * 1024 * 1024;
        let request = Request::builder()
            .method("POST")
            .body(Body::from(vec![b'x'; limit]))
            .expect("request");
        // Eleven mebibytes of JSON do not parse; the point is that all of them were read.
        let error = body_up_to::<Value>(request, limit)
            .await
            .expect_err("not JSON");
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_form_post_is_taken_from_its_fields_whatever_the_limit() {
        let mut request = Request::builder()
            .method("POST")
            .body(Body::empty())
            .expect("request");
        let mut fields = HashMap::new();
        fields.insert(
            "payload".to_owned(),
            r#"{"code":"const source = 1;"}"#.to_owned(),
        );
        fields.insert("csrf".to_owned(), "token".to_owned());
        request.extensions_mut().insert(SubmittedForm(fields));
        let input: Value = body_up_to(request, 1).await.expect("form input");
        assert_eq!(input, json!({"code": "const source = 1;"}));
    }
}
