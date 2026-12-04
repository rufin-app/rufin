//! The small pictures a seek bar shows of the video that plays: made once per video when it
//! first plays, and kept in the cache.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::{debug, warn};

use crate::playback::prepare_stream;
use crate::waveform::WaveformMedia;

/// How wide a picture is.
const WIDTH: u32 = 240;
/// The fewest seconds between two pictures, and the most pictures a video gets.
const INTERVAL_SECONDS: u64 = 5;
const FRAMES: u64 = 240;
/// The file that says a video's pictures are whole: how far apart they are and how many.
const DONE: &str = "done";

/// The pictures of the video that plays: `count` JPEG files named by their index, the first
/// at the video's start and each `interval_millis` after the one before.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct VideoPreviews {
    pub media_uri: String,
    pub directory: String,
    pub interval_millis: u64,
    pub count: u64,
}

impl VideoPreviews {
    /// The picture that shows the video at `position_millis`.
    pub fn frame(&self, position_millis: u64) -> Option<PathBuf> {
        let index = (position_millis / self.interval_millis.max(1)).min(self.count.checked_sub(1)?);
        Some(Path::new(&self.directory).join(format!("{index}.jpg")))
    }
}

pub(crate) struct VideoPreviewOwner {
    runtime: tokio::runtime::Handle,
    root: PathBuf,
    /// The video that plays, by its media URI, with its pictures once they are whole.
    current: Mutex<Option<(String, u64, Option<VideoPreviews>)>>,
    next_request: AtomicU64,
}

/// Where the pictures of every video's places are kept, once playback has started.
static CACHE_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn cache_root() -> Option<&'static PathBuf> {
    CACHE_ROOT.get()
}

/// How many videos have their pictures kept, and how much room they take.
pub(crate) fn cache_usage() -> library::CacheUsage {
    let mut usage = library::CacheUsage {
        entries: 0,
        bytes: 0,
    };
    let videos = cache_root().and_then(|root| std::fs::read_dir(root).ok());
    for video in videos.into_iter().flatten().flatten() {
        usage.entries += 1;
        let pictures = std::fs::read_dir(video.path()).ok();
        for picture in pictures.into_iter().flatten().flatten() {
            usage.bytes += picture.metadata().map_or(0, |picture| picture.len());
        }
    }
    usage
}

/// Forgets every video's kept pictures. A video that plays makes its own again.
pub(crate) fn clear_cache() -> Result<(), String> {
    match cache_root().map(std::fs::remove_dir_all) {
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

impl VideoPreviewOwner {
    pub(crate) fn new(runtime: tokio::runtime::Handle, cache_root: &Path) -> Arc<Self> {
        let root = cache_root.join("video-previews");
        let _ = CACHE_ROOT.set(root.clone());
        Arc::new(Self {
            runtime,
            root,
            current: Mutex::new(None),
            next_request: AtomicU64::new(1),
        })
    }

    /// The pictures of the video that plays, once they are made.
    pub(crate) fn current(&self) -> Option<VideoPreviews> {
        let current = self.current.lock().unwrap_or_else(|lock| lock.into_inner());
        current
            .as_ref()
            .and_then(|(_, _, previews)| previews.clone())
    }

    /// What plays changed: a video that shows its picture gets its pictures, read from the
    /// cache or made now.
    pub(crate) fn current_changed(self: &Arc<Self>, input: Option<WaveformMedia>) {
        let video = input.as_ref().and_then(|input| {
            let (track, stream) = (&input.media.row.track, input.media.stream.as_ref()?);
            stream.picture?;
            let paired = stream.paired_video.then(|| track.access.video_uri.clone());
            paired.unwrap_or_else(|| track.metadata.video.then(|| track.media_uri.clone()))
        });
        let request = {
            let mut current = self.current.lock().unwrap_or_else(|lock| lock.into_inner());
            if current.as_ref().map(|(uri, _, _)| uri) == video.as_ref() {
                return;
            }
            let request = self.next_request.fetch_add(1, Ordering::Relaxed);
            *current = video.clone().map(|uri| (uri, request, None));
            request
        };
        let (Some(uri), Some(input)) = (video, input) else {
            return;
        };
        let owner = Arc::downgrade(self);
        let directory = self
            .root
            .join(blake3::hash(uri.as_bytes()).to_hex().as_str());
        self.runtime.spawn(async move {
            let made = {
                let (uri, directory) = (uri.clone(), directory.clone());
                let owner = owner.clone();
                let stale = move || {
                    owner
                        .upgrade()
                        .is_none_or(|owner| !owner.matches(&uri, request))
                };
                match stored(&directory) {
                    Some(stored) => Some(stored),
                    None => make(&input, &uri_of(&input, &directory), &directory, stale).await,
                }
            };
            let (Some(owner), Some((interval_millis, count))) = (owner.upgrade(), made) else {
                return;
            };
            let mut current = owner
                .current
                .lock()
                .unwrap_or_else(|lock| lock.into_inner());
            if let Some((_, _, previews)) = current
                .as_mut()
                .filter(|(current, turn, _)| *current == uri && *turn == request)
            {
                *previews = Some(VideoPreviews {
                    media_uri: uri,
                    directory: directory.to_string_lossy().into_owned(),
                    interval_millis,
                    count,
                });
            }
        });
    }

    fn matches(&self, uri: &str, request: u64) -> bool {
        let current = self.current.lock().unwrap_or_else(|lock| lock.into_inner());
        current
            .as_ref()
            .is_some_and(|(current, turn, _)| current == uri && *turn == request)
    }
}

/// The video's media URI: what its pictures are made of.
fn uri_of(input: &WaveformMedia, _directory: &Path) -> String {
    let track = &input.media.row.track;
    (input.media.stream.as_ref())
        .filter(|stream| stream.paired_video)
        .and_then(|_| track.access.video_uri.clone())
        .unwrap_or_else(|| track.media_uri.clone())
}

/// The pictures a directory holds whole: how far apart they are and how many.
fn stored(directory: &Path) -> Option<(u64, u64)> {
    let done = std::fs::read_to_string(directory.join(DONE)).ok()?;
    let (interval, count) = done.trim().split_once(' ')?;
    Some((interval.parse().ok()?, count.parse().ok()?))
}

/// Makes a video's pictures in `directory`. A video that stops playing meanwhile leaves
/// them unfinished, to be made again when it next plays.
async fn make(
    input: &WaveformMedia,
    uri: &str,
    directory: &Path,
    stale: impl Fn() -> bool + Send + 'static,
) -> Option<(u64, u64)> {
    let cancellation = library::ReadCancellation::default();
    let key = (input
        .catalog
        .track_keys(&[uri.to_owned()], &cancellation)
        .await)
        .ok()?
        .first()
        .copied()?;
    let playable = input.catalog.playable(key).await.ok()??;
    let duration = playable.duration_millis;
    let local = input.source.shared.settings.local_configuration();
    let downloads = input.source.downloads().clone();
    let source = Arc::clone(&input.source);
    let stream = prepare_stream(
        &playable,
        playback::StreamRequest::original(uri),
        local.as_ref(),
        Some(&downloads),
        move |source_id| async move {
            tokio::task::spawn_blocking(move || source.client(&source_id))
                .await
                .map_err(|error| error.to_string())?
        },
    )
    .await
    .inspect_err(|error| debug!(%error, "a video's pictures have no stream to read"))
    .ok()?;
    let interval = (duration / FRAMES / 1_000 + 1).max(INTERVAL_SECONDS) * 1_000;
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&directory).ok()?;
        let count = audio_processing::video_frames(
            &stream,
            Duration::from_millis(duration),
            Duration::from_millis(interval),
            WIDTH,
            stale,
            |index, picture| {
                std::fs::write(directory.join(format!("{index}.jpg")), picture)
                    .map_err(|error| error.to_string())
            },
        )
        .inspect_err(|error| warn!(%error, "could not make a video's pictures"))
        .ok()?;
        // Every place of the video has its picture: one cut short is made again.
        let whole = duration.div_ceil(interval) as usize;
        (count > 0 && count >= whole).then(|| {
            let _ = std::fs::write(directory.join(DONE), format!("{interval} {count}"));
            (interval, count as u64)
        })
    })
    .await
    .ok()?
}
