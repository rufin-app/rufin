//! Outputs whose sound leaves this host as one encoded stream that runs on across tracks: a
//! browser page that plays it, or a UPnP renderer's live route. The engine plays into one as
//! into a device of its own (its id starts with `stream:`), so gapless joins, crossfades and
//! processing are the engine's; whoever serves the stream (the web controller, the cast relay)
//! reads it here. A stream is listed while its consumer is there to take it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use library::AudioCodec;
use parking_lot::Mutex;
use tokio::sync::broadcast;

use crate::{StreamKind, StreamOutput};

pub const STREAM_OUTPUT_PREFIX: &str = "stream:";

/// The chunks a reader may fall behind by before it is dropped and starts again: a few
/// seconds of fragments.
const BACKLOG: usize = 256;

/// How the engine encodes a stream for its consumer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamFormat {
    pub codec: AudioCodec,
    /// Fragmented MP4, for a browser's Media Source; else the codec's own stream.
    pub fragmented: bool,
}

#[derive(Clone, Debug)]
pub enum StreamChunk {
    /// What a reader needs before media: an MP4 init segment, a FLAC stream header. A new one
    /// means the stream started again in another format.
    Header(Arc<[u8]>),
    Media(Arc<[u8]>),
}

pub struct OutputStream {
    output: StreamOutput,
    format: Mutex<StreamFormat>,
    header: Mutex<Option<Arc<[u8]>>>,
    chunks: broadcast::Sender<StreamChunk>,
    /// The picture of what plays, a stream of its own: a page plays it beside the sound, as
    /// tracks with and without a picture follow each other.
    picture_header: Mutex<Option<Arc<[u8]>>>,
    pictures: broadcast::Sender<StreamChunk>,
    /// When the engine last sent sound, and where in the stream that sound starts: what the
    /// picture is stamped by.
    timeline: Mutex<Option<(Instant, Duration)>>,
    /// How far behind what the engine sent its consumer plays, in milliseconds.
    lag_millis: AtomicU64,
    /// The consumer has played: other clients may send sound to it.
    played: AtomicBool,
}

impl OutputStream {
    pub fn output(&self) -> &StreamOutput {
        &self.output
    }

    pub fn format(&self) -> StreamFormat {
        *self.format.lock()
    }

    /// The format the next stream starts in; the one that plays keeps its own.
    pub fn set_format(&self, format: StreamFormat) {
        *self.format.lock() = format;
    }

    /// The current header, if the stream has started, and every chunk after it.
    pub fn subscribe(&self) -> (Option<Arc<[u8]>>, broadcast::Receiver<StreamChunk>) {
        let header = self.header.lock();
        (header.clone(), self.chunks.subscribe())
    }

    pub fn publish(&self, chunk: StreamChunk) {
        let mut header = self.header.lock();
        if let StreamChunk::Header(bytes) = &chunk {
            *header = Some(Arc::clone(bytes));
        }
        let _ = self.chunks.send(chunk);
    }

    /// The current picture header, if a picture has come, and every picture chunk after it.
    pub fn subscribe_pictures(&self) -> (Option<Arc<[u8]>>, broadcast::Receiver<StreamChunk>) {
        let header = self.picture_header.lock();
        (header.clone(), self.pictures.subscribe())
    }

    pub fn publish_picture(&self, chunk: StreamChunk) {
        let mut header = self.picture_header.lock();
        if let StreamChunk::Header(bytes) = &chunk {
            *header = Some(Arc::clone(bytes));
        }
        let _ = self.pictures.send(chunk);
    }

    /// The sound sent `at` starts at `place` in the stream.
    pub fn sent_sound(&self, at: Instant, place: Duration) {
        *self.timeline.lock() = Some((at, place));
    }

    /// Where in the stream the sound sent at `at` is, once sound has gone out.
    pub fn place_at(&self, at: Instant) -> Option<Duration> {
        let (sent, place) = (*self.timeline.lock())?;
        Some(match at.checked_duration_since(sent) {
            Some(after) => place + after,
            None => place.saturating_sub(sent.duration_since(at)),
        })
    }

    pub fn set_lag_millis(&self, lag: u64) {
        self.lag_millis.store(lag, Ordering::Relaxed);
    }

    pub fn lag_millis(&self) -> u64 {
        self.lag_millis.load(Ordering::Relaxed)
    }

    pub fn set_played(&self) {
        if !self.played.swap(true, Ordering::AcqRel) {
            streams().changed();
        }
    }

    pub fn played(&self) -> bool {
        self.played.load(Ordering::Acquire)
    }
}

/// The stream outputs this host has now.
pub struct StreamOutputs {
    streams: Mutex<BTreeMap<String, Arc<OutputStream>>>,
    /// Called each time a stream comes, goes or becomes playable: the engines' output watch.
    watchers: Mutex<Vec<Box<dyn Fn() + Send>>>,
}

/// Keeps its stream listed until it is dropped.
pub struct StreamHandle(Arc<OutputStream>);

impl std::ops::Deref for StreamHandle {
    type Target = OutputStream;
    fn deref(&self) -> &OutputStream {
        &self.0
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        let streams = streams();
        let removed = {
            let mut listed = streams.streams.lock();
            let ours = listed
                .get(&self.0.output.id)
                .is_some_and(|listed| Arc::ptr_eq(listed, &self.0));
            ours && listed.remove(&self.0.output.id).is_some()
        };
        if removed {
            streams.changed();
        }
    }
}

pub fn streams() -> &'static StreamOutputs {
    static STREAMS: LazyLock<StreamOutputs> = LazyLock::new(|| StreamOutputs {
        streams: Mutex::new(BTreeMap::new()),
        watchers: Mutex::new(Vec::new()),
    });
    &STREAMS
}

impl StreamOutputs {
    /// Lists a stream output for `key`, its consumer's own name, while the handle lives. A
    /// consumer that comes back under the same key replaces the stream it had.
    pub fn open(
        &self,
        kind: StreamKind,
        key: &str,
        name: String,
        format: StreamFormat,
    ) -> StreamHandle {
        let kind_name = match kind {
            StreamKind::Browser => "browser",
            StreamKind::Renderer => "renderer",
        };
        let id = format!("{STREAM_OUTPUT_PREFIX}{kind_name}:{key}");
        let stream = Arc::new(OutputStream {
            output: StreamOutput {
                id: id.clone(),
                name,
                kind,
            },
            format: Mutex::new(format),
            header: Mutex::new(None),
            chunks: broadcast::channel(BACKLOG).0,
            picture_header: Mutex::new(None),
            pictures: broadcast::channel(BACKLOG).0,
            timeline: Mutex::new(None),
            lag_millis: AtomicU64::new(0),
            played: AtomicBool::new(false),
        });
        self.streams.lock().insert(id, Arc::clone(&stream));
        self.changed();
        StreamHandle(stream)
    }

    pub fn get(&self, id: &str) -> Option<Arc<OutputStream>> {
        self.streams.lock().get(id).cloned()
    }

    /// The streams other clients may play to: those whose consumer has played.
    pub fn list(&self) -> Vec<StreamOutput> {
        self.streams
            .lock()
            .values()
            .filter(|stream| stream.played())
            .map(|stream| stream.output.clone())
            .collect()
    }

    /// Whether a consumer takes the stream `id` now, played or not.
    pub fn is_open(&self, id: &str) -> bool {
        self.streams.lock().contains_key(id)
    }

    /// The ids of every stream open now, played or not.
    pub fn open_ids(&self) -> Vec<String> {
        self.streams.lock().keys().cloned().collect()
    }

    /// Calls `changed` each time a stream comes, goes or becomes playable, for good.
    pub fn watch(&self, changed: impl Fn() + Send + 'static) {
        self.watchers.lock().push(Box::new(changed));
    }

    fn changed(&self) {
        for changed in self.watchers.lock().iter() {
            changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flac() -> StreamFormat {
        StreamFormat {
            codec: AudioCodec::Flac,
            fragmented: true,
        }
    }

    #[test]
    fn a_reader_that_joins_late_gets_the_header_first() {
        let stream = streams().open(StreamKind::Browser, "late", "Phone".into(), flac());
        stream.publish(StreamChunk::Header(Arc::from(&b"init"[..])));
        stream.publish(StreamChunk::Media(Arc::from(&b"one"[..])));
        let (header, mut chunks) = stream.subscribe();
        stream.publish(StreamChunk::Media(Arc::from(&b"two"[..])));
        assert_eq!(header.as_deref(), Some(&b"init"[..]));
        assert!(matches!(chunks.try_recv(), Ok(StreamChunk::Media(bytes)) if &*bytes == b"two"));
    }

    #[test]
    fn a_stream_is_listed_elsewhere_once_it_played_and_until_its_consumer_leaves() {
        let stream = streams().open(StreamKind::Browser, "listed", "Phone".into(), flac());
        let id = stream.output().id.clone();
        let listed = || streams().list().iter().any(|output| output.id == id);
        assert!(!listed());
        stream.set_played();
        assert!(listed());
        drop(stream);
        assert!(!listed());
        assert!(streams().get(&id).is_none());
    }

    #[test]
    fn a_consumer_that_returns_keeps_its_stream_when_the_old_handle_goes() {
        let old = streams().open(StreamKind::Browser, "again", "Phone".into(), flac());
        let new = streams().open(StreamKind::Browser, "again", "Phone".into(), flac());
        let id = new.output().id.clone();
        drop(old);
        assert!(streams().get(&id).is_some());
        drop(new);
    }
}
