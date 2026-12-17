//! The GStreamer engine every client plays through, Android included: `start_backend` gives a
//! `playback::PlaybackBackend` that turns backend commands into pipelines and reports their
//! state as backend events. It owns how a stream is decoded, processed and sent to an output;
//! what plays next, and why, is decided in `rufin-core`.

use audio_processing::ResolvedStream;
use audio_processing::{
    ContentFailure, configure_sources, content_failure, ensure_gstreamer_initialized,
};
use gst::glib;
use gst::prelude::*;
use gstreamer as gst;
use parking_lot::Mutex;
use playback::*;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, instrument, warn};

// Android's USB driver speaks Linux's usbfs, so Linux tests take it too.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod android;
mod audio;
mod direct;
mod engine;
mod file_audio;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod pipeline;
#[cfg(unix)]
mod process;
mod session;
mod stream;
mod visualizer;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "android")]
pub use android::set_usb_media_level;
pub use audio::{audio_output_device_id, available_audio_outputs};
pub use engine::GStreamerPlaybackBackend;

/// Where a host shows the picture of what plays.
pub trait PictureHost: Send + Sync {
    /// A sink for one player's picture.
    fn sink(&self) -> Result<gst::Element, String>;
    /// The sink whose picture shows now; None while what plays has none.
    fn show(&self, sink: Option<&gst::Element>);
}

/// Starts the GStreamer backend that every Rufin host plays through. A host with nowhere to
/// show a picture gives none, and a video plays as its audio.
pub fn start_backend(
    processing: tokio::sync::watch::Receiver<ProcessingRequest>,
    picture: Option<Arc<dyn PictureHost>>,
) -> Result<Box<dyn PlaybackBackend>, String> {
    // A browser page that is the output shows the picture too, whatever the host shows.
    let browser = processing
        .borrow()
        .output
        .strip_prefix("local:")
        .filter(|output| output.starts_with(&format!("{STREAM_OUTPUT_PREFIX}browser:")))
        .map(str::to_string);
    let picture = match browser {
        Some(stream) => Some(stream::stream_pictures(&stream) as Arc<dyn PictureHost>),
        None => picture,
    };
    GStreamerPlaybackBackend::new(processing, picture)
        .map(|backend| Box::new(backend) as Box<dyn PlaybackBackend>)
        .map_err(|error| error.to_string())
}
#[cfg(unix)]
pub use process::force_http1;

fn gstreamer_playback_error(
    message: &gst::Message,
    stage: &str,
    audio_sink: Option<&str>,
) -> Option<BackendFailure> {
    let gst::MessageView::Error(error) = message.view() else {
        return None;
    };
    let source = message
        .src()
        .map(|source| source.path_string().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let details = error
        .debug()
        .map(|debug| debug.to_string())
        .unwrap_or_else(|| "unavailable".to_string());
    let audio_sink = audio_sink.unwrap_or("unconfigured");
    let cause = error.error();
    let kind = failure_kind(
        &cause,
        message
            .src()
            .and_then(|source| source.downcast_ref::<gst::Element>()),
        error
            .details()
            .and_then(|details| details.get::<u32>("http-status-code").ok()),
    );
    error!(stage, element = %source, audio_sink, error = %cause, ?kind, debug = %details, "GStreamer playback failed");
    Some(BackendFailure::with_kind(kind, kind.summary()))
}

/// `http_status` is the status an HTTP source got in reply, when it got one.
fn failure_kind(
    error: &glib::Error,
    element: Option<&gst::Element>,
    http_status: Option<u32>,
) -> FailureKind {
    // The element's own class: Rufin's held outputs are elements no factory made.
    let class = element
        .and_then(|element| {
            element
                .element_class()
                .metadata(gst::ELEMENT_METADATA_KLASS)
        })
        .unwrap_or_default();
    let has_class = |name| class.split('/').any(|part| part == name);
    if has_class("Sink") {
        return FailureKind::Output;
    }
    if let Some(error) = error.kind::<gst::ResourceError>() {
        return match error {
            gst::ResourceError::NotFound => FailureKind::UnavailableMedia,
            gst::ResourceError::NotAuthorized => FailureKind::DeniedAccess,
            // A server that answers with an error fails this track, unless it is a gateway
            // without its server or is overloaded.
            _ if matches!(http_status, Some(100..=501 | 505..)) => FailureKind::UnavailableMedia,
            _ if has_class("Network") => FailureKind::Connection,
            gst::ResourceError::OpenRead | gst::ResourceError::Read => {
                FailureKind::UnavailableMedia
            }
            _ => FailureKind::Unclassified,
        };
    }
    match content_failure(error, element) {
        Some(ContentFailure::Unsupported) => FailureKind::UnsupportedFormat,
        Some(ContentFailure::Corrupt) => FailureKind::Decode,
        // A network source stops its stream when the connection fails.
        None if has_class("Network") => FailureKind::Connection,
        None => FailureKind::Unclassified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_errors_choose_skip_or_stop() {
        ensure_gstreamer_initialized().unwrap();
        let element = |factory| gst::ElementFactory::make(factory).build().unwrap();
        let file = element("filesrc");
        let sink = element("fakesink");
        let http = element("souphttpsrc");
        let cases = [
            (
                glib::Error::new(gst::ResourceError::NotFound, "missing"),
                Some(&file),
                None,
                FailureKind::UnavailableMedia,
            ),
            (
                glib::Error::new(gst::ResourceError::NotAuthorized, "denied"),
                Some(&file),
                None,
                FailureKind::DeniedAccess,
            ),
            (
                glib::Error::new(gst::ResourceError::Write, "device lost"),
                Some(&sink),
                None,
                FailureKind::Output,
            ),
            (
                glib::Error::new(gst::StreamError::CodecNotFound, "no decoder"),
                None,
                None,
                FailureKind::UnsupportedFormat,
            ),
            (
                glib::Error::new(gst::StreamError::Decode, "corrupt"),
                None,
                None,
                FailureKind::Decode,
            ),
            (
                glib::Error::new(gst::StreamError::Failed, "connection refused"),
                Some(&http),
                None,
                FailureKind::Connection,
            ),
            (
                glib::Error::new(gst::CoreError::StateChange, "state"),
                None,
                None,
                FailureKind::Unclassified,
            ),
            (
                glib::Error::new(gst::ResourceError::OpenRead, "Internal Server Error"),
                Some(&http),
                Some(500),
                FailureKind::UnavailableMedia,
            ),
            (
                glib::Error::new(gst::ResourceError::OpenRead, "Service Unavailable"),
                Some(&http),
                Some(503),
                FailureKind::Connection,
            ),
            (
                glib::Error::new(gst::ResourceError::OpenRead, "no connection"),
                Some(&http),
                None,
                FailureKind::Connection,
            ),
        ];
        for (error, element, http_status, kind) in cases {
            assert_eq!(failure_kind(&error, element, http_status), kind, "{error}");
        }
    }
}
