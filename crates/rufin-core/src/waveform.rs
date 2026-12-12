//! Current-track waveform selection and cancellation.
//!
//! Playback supplies the one current-media identity. This owner keeps at most
//! one selected waveform, takes the outline analysis stored for its audio, and rejects
//! work from a replaced Track or source session. The UI only receives matching peaks.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::runtime::WaveformProjection;
use async_channel::Sender;
use playback::{CurrentMedia, CurrentMediaId};
use tracing::warn;

#[derive(Clone, Debug, Eq, PartialEq)]
struct WaveformKey {
    media_uri: String,
    duration_millis: i64,
    source_format: Option<String>,
}

impl WaveformKey {
    fn for_media(media: &CurrentMedia) -> Self {
        Self {
            media_uri: media.row.track.media_uri.clone(),
            duration_millis: media.row.track.metadata.duration_millis,
            source_format: media.row.track.metadata.source_format.clone(),
        }
    }
}

struct CurrentWaveform {
    key: WaveformKey,
    media_id: CurrentMediaId,
    request: u64,
    running: bool,
    /// The running read analyses the audio itself, so it ends with the outline.
    analyzes: bool,
    peaks: Option<Arc<Vec<f64>>>,
    task: Option<tokio::task::AbortHandle>,
    /// Set when the track is replaced: a decode for it stops.
    cancelled: Arc<AtomicBool>,
}

impl Drop for CurrentWaveform {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub(crate) struct WaveformOwner {
    runtime: tokio::runtime::Handle,
    events: Sender<WaveformProjection>,
    committed: tokio::sync::watch::Receiver<Arc<crate::settings::StoredSettings>>,
    current: Mutex<Option<CurrentWaveform>>,
    next_request: AtomicU64,
    /// The lyrics editor shows the waveform, whatever the seekbar setting.
    held: AtomicBool,
    /// What plays, kept while no waveform is wanted, for when one is.
    playing: Mutex<Option<WaveformMedia>>,
    /// The waveform last published, for clients that read it when they need it.
    latest: tokio::sync::watch::Sender<Arc<WaveformProjection>>,
}

#[derive(Clone)]
pub(crate) struct WaveformMedia {
    pub(crate) media: Arc<CurrentMedia>,
    pub(crate) source: Arc<crate::source::SourceOwner>,
    pub(crate) catalog: Arc<library::Catalog>,
}

impl WaveformOwner {
    pub(crate) fn new(
        runtime: tokio::runtime::Handle,
        events: Sender<WaveformProjection>,
        cache_root: &Path,
        settings: &crate::settings::SettingsFile,
    ) -> Arc<Self> {
        // Waveforms were once JSON files here; the Store holds them now.
        let legacy = cache_root.join("waveforms");
        runtime.spawn_blocking(move || {
            if let Err(error) = std::fs::remove_dir_all(&legacy)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                warn!(%error, "could not remove the old waveform cache");
            }
        });
        Arc::new(Self {
            runtime,
            events,
            committed: settings.changes(),
            current: Mutex::new(None),
            next_request: AtomicU64::new(1),
            held: AtomicBool::new(false),
            playing: Mutex::new(None),
            latest: tokio::sync::watch::Sender::new(Arc::default()),
        })
    }

    fn enabled(&self) -> bool {
        self.held.load(Ordering::Acquire)
            || self
                .committed
                .borrow()
                .ui
                .player_display
                .seekbar_waveform_enabled
    }

    /// The lyrics editor opened or closed: the current track's waveform starts or goes, and an
    /// outline the seekbar found none stored of is analysed for the editor.
    pub(crate) fn hold(self: &Arc<Self>, held: bool) {
        if self.held.swap(held, Ordering::AcqRel) != held {
            let playing = self
                .playing
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let track = (playing.as_ref()).map(|input| input.media.row.track.track_key);
            self.settings_changed(playing);
            if let Some(track) = track.filter(|_| held) {
                self.read_again(track);
            }
        }
    }

    /// The seekbar waveform setting changed: the current track's waveform starts or goes.
    pub(crate) fn settings_changed(self: &Arc<Self>, current: Option<WaveformMedia>) {
        if self.enabled() {
            self.current_changed(current);
        } else {
            self.clear();
        }
    }

    pub(crate) fn current_changed(self: &Arc<Self>, input: Option<WaveformMedia>) {
        *self
            .playing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = input.clone();
        let Some(input) = input.filter(|_| self.enabled()) else {
            self.clear();
            return;
        };
        let media = &input.media;
        let key = WaveformKey::for_media(&media);
        let media_id = media.id.clone();
        let mut start = false;
        let request;
        let projection;
        {
            let mut current = self
                .current
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(selected) = current.as_mut().filter(|selected| selected.key == key) {
                let replaced_run = selected.media_id != media_id;
                if !replaced_run {
                    return;
                }
                selected.media_id = media_id.clone();
                if !selected.running && selected.peaks.is_none() {
                    selected.request = self.next_request.fetch_add(1, Ordering::AcqRel);
                    selected.running = true;
                    start = true;
                }
                request = selected.request;
                projection = projection_for(selected);
            } else {
                request = self.next_request.fetch_add(1, Ordering::AcqRel);
                let selected = CurrentWaveform {
                    key: key.clone(),
                    media_id: media_id.clone(),
                    request,
                    running: true,
                    analyzes: false,
                    peaks: None,
                    task: None,
                    cancelled: Arc::default(),
                };
                projection = projection_for(&selected);
                *current = Some(selected);
                start = true;
            }
        }
        self.publish(projection);
        if !start {
            return;
        }

        self.start_read(request, key, input);
    }

    /// Analysis stored something of a track, or the lyrics editor wants its outline: the
    /// playing one's is read again while none shows. A read of what is stored starts over,
    /// since it may have missed what was just stored.
    pub(crate) fn read_again(self: &Arc<Self>, track: library::TrackKey) {
        let playing = self
            .playing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(input) = playing.filter(|input| input.media.row.track.track_key == track) else {
            return;
        };
        let key = WaveformKey::for_media(&input.media);
        let request = {
            let mut current = self
                .current
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(selected) = current.as_mut().filter(|selected| {
                selected.key == key
                    && selected.peaks.is_none()
                    && !(selected.running && selected.analyzes)
            }) else {
                return;
            };
            selected.request = self.next_request.fetch_add(1, Ordering::AcqRel);
            selected.running = true;
            selected.request
        };
        self.start_read(request, key, input);
    }

    fn clear(&self) {
        self.next_request.fetch_add(1, Ordering::AcqRel);
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        self.publish(WaveformProjection::default());
    }

    fn start_read(self: &Arc<Self>, request: u64, key: WaveformKey, input: WaveformMedia) {
        let owner = Arc::downgrade(self);
        let task_key = key.clone();
        // The lyrics editor asked for this track's outline, so its audio is analysed whatever
        // the analysis setting says. The seekbar takes what analysis stored.
        let analyzes = self.held.load(Ordering::Acquire);
        let cancelled = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
            .map(|selected| {
                selected.analyzes = analyzes;
                Arc::clone(&selected.cancelled)
            })
            .unwrap_or_default();
        let ask = if analyzes {
            crate::analysis::Ask::Outline
        } else {
            crate::analysis::Ask::Stored
        };
        let task = self.runtime.spawn(async move {
            let track = input.media.row.track.track_key;
            let outline = input.source.analyze(track, ask, cancelled).await;
            let Some(owner) = owner.upgrade() else {
                return;
            };
            match outline {
                Ok(Some(stored)) if stored.waveform.is_some() => {
                    let peaks = (stored.waveform.iter().flatten())
                        .map(|peak| f64::from(*peak) / 255.0)
                        .collect();
                    owner.accept_peaks(request, &task_key, Arc::new(peaks));
                }
                Ok(_) => owner.finish_failed(request, &task_key),
                Err(error) => {
                    if owner.matches(request, &task_key) {
                        warn!(%error, media_uri = %task_key.media_uri, "failed to read the waveform");
                    }
                    owner.finish_failed(request, &task_key);
                }
            }
        });
        self.attach_task(request, &key, task.abort_handle());
    }

    fn attach_task(&self, request: u64, key: &WaveformKey, task: tokio::task::AbortHandle) {
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(selected) = current.as_mut().filter(|selected| {
            selected.running && selected.request == request && &selected.key == key
        }) {
            if let Some(previous) = selected.task.replace(task) {
                previous.abort();
            }
        } else {
            drop(current);
            task.abort();
        }
    }

    fn accept_peaks(&self, request: u64, key: &WaveformKey, peaks: Arc<Vec<f64>>) {
        let projection = {
            let mut current = self
                .current
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(selected) = current
                .as_mut()
                .filter(|selected| selected.request == request && &selected.key == key)
            else {
                return;
            };
            selected.running = false;
            selected.peaks = Some(peaks);
            selected.task = None;
            projection_for(selected)
        };
        self.publish(projection);
    }

    fn finish_failed(&self, request: u64, key: &WaveformKey) {
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(selected) = current
            .as_mut()
            .filter(|selected| selected.request == request && &selected.key == key)
        {
            selected.running = false;
            selected.task = None;
        }
    }

    fn matches(&self, request: u64, key: &WaveformKey) -> bool {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(|selected| selected.request == request && &selected.key == key)
    }

    /// The current waveform, as it is published.
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<Arc<WaveformProjection>> {
        self.latest.subscribe()
    }

    fn publish(&self, projection: WaveformProjection) {
        self.latest.send_replace(Arc::new(projection.clone()));
        let _ = self.events.try_send(projection);
    }
}

fn projection_for(current: &CurrentWaveform) -> WaveformProjection {
    WaveformProjection {
        media_id: Some(current.media_id.clone()),
        peaks: current.peaks.clone(),
    }
}
