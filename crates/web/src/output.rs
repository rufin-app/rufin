//! Where the controlled Rufin plays: the outputs a page chooses from, and the page itself as
//! one. A page that plays takes the engine's stream here, as fragmented MP4 for its Media
//! Source, for as long as it holds the request open.

use super::*;
use access::Authorization;
use playback::{PlaybackOutput, RemoteOutput, RemoteOutputProtocol, StreamChunk, StreamKind};
use rufin_core::settings::presentation::{
    live_route_subtitle, live_route_title, playback_output_kind, playback_output_title,
};
use tokio::sync::broadcast::error::RecvError;

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/output/stream", get(stream))
        .route("/api/output/report", post(report))
        .route("/api/outputs", get(outputs).post(choose))
        .route("/api/outputs/live", post(live_route))
        .route("/api/outputs/renderers", get(renderers).post(set_renderers))
        .route("/api/outputs/renderers/check", post(check_renderer))
        .route("/api/outputs/networks", get(networks))
}

fn own_stream(session: &BrowserSession) -> String {
    format!("{}browser:{}", playback::STREAM_OUTPUT_PREFIX, session.id)
}

fn session_name(auth: &Authorization, session: &BrowserSession) -> String {
    auth.sessions()
        .borrow()
        .iter()
        .find(|record| record.id == session.id)
        .map(|record| record.name.clone())
        .unwrap_or_default()
}

fn session_of(session: Option<Extension<BrowserSession>>) -> Result<BrowserSession, Error> {
    session
        .map(|Extension(session)| session)
        .ok_or_else(|| bad_request("Only a signed-in browser plays the stream"))
}

#[derive(Deserialize)]
struct StreamQuery {
    codec: String,
}

/// The engine's stream for this page. The page is an output while it holds this open.
async fn stream(
    Extension(auth): Extension<Arc<Authorization>>,
    session: Option<Extension<BrowserSession>>,
    Query(query): Query<StreamQuery>,
) -> Result<Response<Body>, Error> {
    let session = session_of(session)?;
    let codec = match query.codec.as_str() {
        "flac" => library::AudioCodec::Flac,
        "opus" => library::AudioCodec::Opus,
        "aac" => library::AudioCodec::Aac,
        other => return Err(bad_request(format!("Unknown codec {other}"))),
    };
    let name = session_name(&auth, &session);
    let handle = playback::streams().open(
        StreamKind::Browser,
        &session.id,
        name,
        playback::StreamFormat {
            codec,
            fragmented: true,
        },
    );
    // The handle lives as long as the response: the page leaves, the output goes.
    Ok(media_response(handle, auth.ended(session.id)))
}

/// What plays, as one response for the page that is the output: its sound and its picture, each
/// fragmented MP4 of its own, in frames of a kind byte (0 the sound, 1 the picture, 2 the empty
/// frame that opens it; 16 more for a header, which a reader starts from) and a four-byte length. One request, as a browser keeps only a few open to
/// a host.
const HEADER: u8 = 16;

fn media_response(
    handle: playback::StreamHandle,
    ended: impl Future<Output = ()> + Send + 'static,
) -> Response<Body> {
    fn frame(kind: u8, bytes: &[u8]) -> Result<Frame<Bytes>, Infallible> {
        let mut framed = Vec::with_capacity(bytes.len() + 5);
        framed.push(kind);
        framed.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        framed.extend_from_slice(bytes);
        Ok(Frame::data(Bytes::from(framed)))
    }
    let (sound_header, sound) = handle.subscribe();
    let (picture_header, pictures) = handle.subscribe_pictures();
    // The response is only sent once its body has bytes, and the stream has none until the
    // engine plays into it: the empty frame lets the page know it is an output now.
    let first = std::iter::once(frame(2, &[]))
        .chain(sound_header.map(|header| frame(HEADER, &header)))
        .chain(picture_header.map(|header| frame(HEADER | 1, &header)));
    let rest = futures_util::stream::unfold(
        (handle, sound, pictures),
        |(handle, mut sound, mut pictures)| async move {
            let (kind, chunk) = tokio::select! {
                chunk = sound.recv() => (0, chunk),
                chunk = pictures.recv() => (1, chunk),
            };
            let (kind, bytes) = match chunk {
                Ok(StreamChunk::Header(bytes)) => (HEADER | kind, bytes),
                Ok(StreamChunk::Media(bytes)) => (kind, bytes),
                // A page that fell behind starts again from a header.
                Err(RecvError::Lagged(_) | RecvError::Closed) => return None,
            };
            Some((frame(kind, &bytes), (handle, sound, pictures)))
        },
    );
    let body = futures_util::stream::iter(first)
        .chain(rest)
        .take_until(ended);
    Response::builder()
        .header("content-type", "application/octet-stream")
        .header("cache-control", "no-store")
        .header("x-accel-buffering", "no")
        .body(Body::new(StreamBody::new(body)))
        .expect("static response headers")
}

#[derive(Deserialize)]
struct Report {
    /// How far behind the stream's newest audio the page plays.
    lag_ms: u64,
    playing: bool,
}

async fn report(
    session: Option<Extension<BrowserSession>>,
    axum::Json(report): axum::Json<Report>,
) -> Result<Response<Body>, Error> {
    let session = session_of(session)?;
    if let Some(stream) = playback::streams().get(&own_stream(&session)) {
        stream.set_lag_millis(report.lag_ms);
        if report.playing {
            stream.set_played();
        }
    }
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}

fn protocol_name(protocol: RemoteOutputProtocol) -> &'static str {
    match protocol {
        RemoteOutputProtocol::Upnp => "upnp",
        RemoteOutputProtocol::GoogleCast => "google_cast",
        RemoteOutputProtocol::PlexCompanion => "plex",
        RemoteOutputProtocol::RufinConnect => "rufin_connect",
    }
}

fn output_json(
    products: &ProductHandles,
    output: &PlaybackOutput,
    own: Option<&str>,
    selected: &PlaybackOutput,
) -> Value {
    let mut value = match output {
        PlaybackOutput::Local => json!({"kind": "local"}),
        PlaybackOutput::Stream(stream) => json!({"kind": "stream", "id": stream.id}),
        PlaybackOutput::Remote(remote) => json!({
            "kind": "remote", "id": remote.id, "name": remote.name,
            "protocol": protocol_name(remote.protocol),
        }),
    };
    value["title"] = json!(playback_output_title(output, own));
    value["detail"] = json!(playback_output_kind(output));
    value["selected"] = json!(selected.shows_as(output));
    // A UPnP renderer may play the engine's own stream: Play through Rufin, under it.
    if let PlaybackOutput::Remote(remote) = output
        && remote.protocol == RemoteOutputProtocol::Upnp
    {
        value["live"] = json!(products.playback.plays_live_route(remote.clone()));
        value["live_title"] = json!(live_route_title());
        value["live_subtitle"] = json!(live_route_subtitle());
    }
    value
}

#[derive(Deserialize)]
struct OutputsQuery {
    #[serde(default)]
    discover: bool,
}

/// What a page offers in its output picker: this device, the page itself once it streams,
/// the other pages that have played, and with `discover`, the casting devices found.
async fn outputs(
    State(products): State<ProductHandles>,
    Extension(auth): Extension<Arc<Authorization>>,
    session: Option<Extension<BrowserSession>>,
    Query(query): Query<OutputsQuery>,
) -> Result<Response<Body>, Error> {
    let session = session.map(|Extension(session)| session);
    let own = session.as_ref().map(own_stream);
    let selected = products.playback.playback_output();
    let mut outputs = vec![PlaybackOutput::Local];
    // A page always offers itself; choosing it starts its stream.
    if let (Some(session), Some(id)) = (&session, &own) {
        outputs.push(PlaybackOutput::Stream(playback::StreamOutput {
            id: id.clone(),
            name: session_name(&auth, session),
            kind: StreamKind::Browser,
        }));
    }
    outputs.extend(
        playback::streams()
            .list()
            .into_iter()
            .filter(|stream| Some(&stream.id) != own.as_ref())
            .map(PlaybackOutput::Stream),
    );
    if query.discover {
        let remote = products
            .playback
            .clone()
            .remote_outputs()
            .await
            .map_err(internal)?;
        outputs.extend(remote.into_iter().map(PlaybackOutput::Remote));
    }
    if !outputs.iter().any(|output| selected.shows_as(output)) {
        outputs.push(selected.clone());
    }
    let rows = outputs
        .iter()
        .map(|output| output_json(&products, output, own.as_deref(), &selected))
        .collect::<Vec<_>>();
    Ok(json_response(
        StatusCode::OK,
        json!({"outputs": rows, "own": own}),
    ))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Choice {
    Local,
    Stream {
        id: String,
    },
    Remote {
        id: String,
        name: String,
        protocol: String,
    },
}

async fn choose(
    State(products): State<ProductHandles>,
    axum::Json(choice): axum::Json<Choice>,
) -> Result<Response<Body>, Error> {
    let output = match choice {
        Choice::Local => PlaybackOutput::Local,
        Choice::Stream { id } => PlaybackOutput::Stream(
            playback::streams()
                .get(&id)
                .map(|stream| stream.output().clone())
                .ok_or_else(|| bad_request("That browser isn't connected"))?,
        ),
        Choice::Remote { id, name, protocol } => {
            let protocol = [
                RemoteOutputProtocol::Upnp,
                RemoteOutputProtocol::GoogleCast,
                RemoteOutputProtocol::PlexCompanion,
                RemoteOutputProtocol::RufinConnect,
            ]
            .into_iter()
            .find(|candidate| protocol_name(*candidate) == protocol)
            .ok_or_else(|| bad_request(format!("Unknown protocol {protocol}")))?;
            PlaybackOutput::Remote(RemoteOutput { id, name, protocol })
        }
    };
    products
        .playback
        .clone()
        .choose_output(output)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}

#[derive(Deserialize)]
struct LiveRoute {
    id: String,
    name: String,
    live: bool,
}

/// Play through Rufin, for a UPnP renderer: the one that plays now goes over to the route.
async fn live_route(
    State(products): State<ProductHandles>,
    axum::Json(route): axum::Json<LiveRoute>,
) -> Result<Response<Body>, Error> {
    let output = RemoteOutput {
        id: route.id,
        name: route.name,
        protocol: RemoteOutputProtocol::Upnp,
    };
    products
        .playback
        .clone()
        .choose_live_route(output, route.live)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}

fn added_json(added: &playback::AddedRenderer) -> Value {
    json!({
        "entry": added.entry,
        "name": added.output.as_ref().map(|output| &output.name),
        "id": added.output.as_ref().map(|output| &output.id),
        "detail": added.output.as_ref().and_then(|output| playback_output_kind(&PlaybackOutput::Remote(output.clone()))),
        "error": added.error,
    })
}

/// The renderers added by address, as the host last reached them, with the words their group,
/// rows and dialog use.
async fn renderers(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let entries = products.settings.load().cast_renderers.clone();
    let known = products.playback.added_renderers();
    let rows = entries
        .iter()
        .map(|entry| {
            known
                .iter()
                .find(|known| known.entry == *entry)
                .map_or_else(|| json!({"entry": entry}), added_json)
        })
        .collect::<Vec<_>>();
    let texts = rufin_core::settings::presentation::added_renderer_texts();
    Ok(json_response(
        StatusCode::OK,
        json!({"renderers": rows, "texts": {
            "group_title": texts.group_title, "group_description": texts.group_description,
            "add": texts.add, "add_by_address": texts.add_by_address, "add_title": texts.add_title,
            "edit_title": texts.edit_title, "prompt": texts.prompt, "address": texts.address,
            "save": texts.save, "checking": texts.checking, "unreachable": texts.unreachable_from_host,
            "local_name_warning": texts.local_name_warning,
        }}),
    ))
}

#[derive(Deserialize)]
struct Renderers {
    entries: Vec<String>,
}

async fn set_renderers(
    State(products): State<ProductHandles>,
    axum::Json(renderers): axum::Json<Renderers>,
) -> Result<Response<Body>, Error> {
    products
        .settings
        .set_cast_renderers(renderers.entries)
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}

#[derive(Deserialize)]
struct Check {
    entry: String,
}

/// Asks the renderer at an address from the host, as the Add renderer dialog does.
async fn check_renderer(
    State(products): State<ProductHandles>,
    axum::Json(check): axum::Json<Check>,
) -> Result<Response<Body>, Error> {
    let looking = rufin_core::settings::presentation::looking_for_renderer(&check.entry);
    let local = rufin_core::settings::presentation::is_local_name(&check.entry);
    let added = products.playback.clone().check_renderer(check.entry).await;
    let mut value = added_json(&added);
    value["looking"] = json!(looking);
    value["local_name"] = json!(local);
    Ok(json_response(StatusCode::OK, value))
}

/// The networks casting may go out on, as the Casting network row offers them.
async fn networks(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let networks = products
        .playback
        .available_cast_networks()
        .into_iter()
        .map(|network| json!({"id": network.id, "title": format!("{} ({})", network.name, network.address)}))
        .collect::<Vec<_>>();
    Ok(json_response(
        StatusCode::OK,
        json!({"networks": networks, "automatic": localization::tr("Automatic"),
            "selected": products.settings.load().cast_network_interface}),
    ))
}
