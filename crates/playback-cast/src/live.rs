//! A UPnP renderer's live route: it plays the engine's own stream as one endless resource, so
//! gapless joins, crossfades and processing are the engine's. The renderer is told the stream's
//! address once; its play and pause follow Rufin's, and a seek or skip of the user's starts the
//! stream again, so the renderer drops what it buffered.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use library::AudioCodec;
use playback::{OutputStream, StreamChunk, StreamFormat, StreamHandle, StreamKind};
use tokio::sync::{broadcast::error::RecvError, oneshot};

use crate::relay::{network_binding_for, relay_listener};
use crate::upnp_transport::UpnpDevice;

const AV_TRANSPORT: &str = "AVTransport";
const CONNECTION_MANAGER: &str = "ConnectionManager";

/// A renderer playing the engine's stream, until it is dropped.
pub struct LiveRenderer {
    device: UpnpDevice,
    stream: StreamHandle,
    uri: String,
    metadata: String,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// What the renderer takes, best first: FLAC as the engine made it, else MP3.
fn renderer_format(device: &UpnpDevice) -> Result<(StreamFormat, &'static str), String> {
    let accepted = device
        .action(CONNECTION_MANAGER, "GetProtocolInfo", "")
        .ok()
        .and_then(|mut values| values.remove("Sink"))
        .map(|sink| {
            sink.split(',')
                .filter_map(|entry| {
                    let mut fields = entry.trim().splitn(4, ':');
                    let protocol = fields.next()?.trim().to_ascii_lowercase();
                    let _network = fields.next()?;
                    let content = fields.next()?.trim().to_ascii_lowercase();
                    matches!(protocol.as_str(), "http-get" | "*").then_some(content)
                })
                .collect::<Vec<_>>()
        });
    let takes = |types: &[&str]| {
        accepted.as_ref().is_none_or(|accepted| {
            accepted
                .iter()
                .any(|content| content == "*" || types.contains(&content.as_str()))
        })
    };
    let format = |codec| StreamFormat {
        codec,
        fragmented: false,
    };
    if takes(&["audio/flac", "audio/x-flac"]) {
        Ok((format(AudioCodec::Flac), "audio/flac"))
    } else if takes(&["audio/mpeg", "audio/mp3"]) {
        Ok((format(AudioCodec::Mp3), "audio/mpeg"))
    } else {
        Err("The renderer takes neither FLAC nor MP3".into())
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The stream as one resource: the header, then each chunk as the engine sends it, for as long
/// as the renderer reads.
async fn serve(
    State((token, stream)): State<(String, Arc<OutputStream>)>,
    Path(asked): Path<String>,
) -> Response {
    if asked.split('.').next() != Some(token.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (header, chunks) = stream.subscribe();
    let first =
        futures_util::stream::iter(header.map(|header| Ok::<_, std::io::Error>(header.to_vec())));
    let rest = futures_util::stream::unfold(chunks, |mut chunks| async move {
        match chunks.recv().await {
            Ok(StreamChunk::Header(bytes) | StreamChunk::Media(bytes)) => {
                Some((Ok(bytes.to_vec()), chunks))
            }
            Err(RecvError::Lagged(_) | RecvError::Closed) => None,
        }
    });
    let content_type = match stream.format().codec {
        AudioCodec::Flac => "audio/flac",
        _ => "audio/mpeg",
    };
    Response::builder()
        .header("content-type", content_type)
        .header("transferMode.dlna.org", "Streaming")
        .header("cache-control", "no-store")
        .body(Body::from_stream(first.chain(rest)))
        .expect("static response headers")
}

impl LiveRenderer {
    /// Opens the stream `key` for the renderer `device` and serves it where the renderer reaches
    /// this device; the engine plays into it once it is chosen.
    pub(crate) fn open(
        device: UpnpDevice,
        target: SocketAddr,
        key: &str,
        name: String,
        network_interface: Option<&str>,
    ) -> Result<Self, String> {
        let (format, content_type) = renderer_format(&device)?;
        let stream = playback::streams().open(StreamKind::Renderer, key, name, format);
        let shared = playback::streams()
            .get(&stream.output().id)
            .ok_or("The stream closed")?;
        let (local_ip, bound_interface) = network_binding_for(target, network_interface)?;
        let bind_ip = if local_ip.is_ipv4() {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        };
        let listener = relay_listener(bind_ip, 0, bound_interface)?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let mut token = [0_u8; 16];
        getrandom::fill(&mut token).map_err(|error| error.to_string())?;
        let token = token
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let extension = if format.codec == AudioCodec::Flac {
            "flac"
        } else {
            "mp3"
        };
        let host = match local_ip {
            IpAddr::V6(ip) => format!("[{ip}]"),
            IpAddr::V4(ip) => ip.to_string(),
        };
        let uri = format!("http://{host}:{}/{token}.{extension}", address.port());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(listener).map_err(|error| error.to_string())?
        };
        let app = Router::new()
            .route("/{asked}", axum::routing::get(serve))
            .with_state((token, shared));
        let (shutdown, stopped) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("rufin-live-renderer".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = axum::serve(listener, app) => {}
                        _ = stopped => {}
                    }
                });
                runtime.shutdown_background();
            })
            .map_err(|error| error.to_string())?;
        let metadata = format!(
            r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/"><item id="rufin" parentID="0" restricted="1"><dc:title>Rufin</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class><res protocolInfo="http-get:*:{content_type}:DLNA.ORG_FLAGS=01700000000000000000000000000000">{}</res></item></DIDL-Lite>"#,
            xml_escape(&uri)
        );
        Ok(Self {
            device,
            stream,
            uri,
            metadata,
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }

    /// The stream output the engine plays into.
    pub fn output(&self) -> &playback::StreamOutput {
        self.stream.output()
    }

    /// Starts the renderer on the stream from where the engine is now, dropping what it holds.
    pub fn restart(&self) -> Result<(), String> {
        let _ = self
            .device
            .action(AV_TRANSPORT, "Stop", "<InstanceID>0</InstanceID>");
        self.device.action(
            AV_TRANSPORT,
            "SetAVTransportURI",
            &format!(
                "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{}</CurrentURIMetaData>",
                xml_escape(&self.uri),
                xml_escape(&self.metadata),
            ),
        )?;
        self.play()
    }

    pub fn play(&self) -> Result<(), String> {
        self.device
            .action(
                AV_TRANSPORT,
                "Play",
                "<InstanceID>0</InstanceID><Speed>1</Speed>",
            )
            .map(|_| ())
    }

    pub fn pause(&self) -> Result<(), String> {
        self.device
            .action(AV_TRANSPORT, "Pause", "<InstanceID>0</InstanceID>")
            .map(|_| ())
    }
}

impl Drop for LiveRenderer {
    fn drop(&mut self) {
        let _ = self
            .device
            .action(AV_TRANSPORT, "Stop", "<InstanceID>0</InstanceID>");
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
