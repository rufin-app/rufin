//! The track the Listening overview plays in the background: on a backend of its own, outside
//! the queue, so it records no listen, reports nothing and shows nowhere.

use std::sync::Arc;

use playback::{
    BackendCommand, BackendEvent, PlaybackBackend, PlaybackOutput, PreparedStream, RunId,
    StreamRequest, TransportStatus,
};

use super::PlaybackOwner;

const RUN: RunId = RunId::new(1);

#[derive(Default)]
pub(super) struct Preview {
    /// Raised by every start and stop, so what an older one resolved is dropped.
    generation: u64,
    task: Option<tokio::task::AbortHandle>,
    backend: Option<Box<dyn PlaybackBackend>>,
}

impl Preview {
    /// Ends the preview; the backend it hands back is shut down outside the lock.
    fn stop(&mut self) -> Option<Box<dyn PlaybackBackend>> {
        self.generation += 1;
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.backend.take()
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    /// Plays `track` in the background while nothing plays here and no output is held for
    /// bit-perfect playback. Anything that plays stops it.
    pub fn preview(&self, track: library::TrackKey, media_uri: String) {
        let playing = self
            .updates
            .current()
            .is_some_and(|current| current.transport.effective_state() == TransportStatus::Playing);
        if playing || self.holds_output.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let mut preview = self.preview.lock().unwrap_or_else(|p| p.into_inner());
        let previous = preview.stop();
        let generation = preview.generation;
        let stream = self.track_stream(track, None, false, StreamRequest::original(media_uri));
        let this = self.this.clone();
        let task = self.runtime.spawn(async move {
            let stream = match stream.await {
                Ok((stream, playable, ..)) => {
                    let content_type = playable.format.as_deref().and_then(super::audio_mime);
                    let mut stream =
                        PreparedStream::new(stream, Some(super::track_loudness(&playable)));
                    stream.stream.content_type = stream.stream.content_type.take().or(content_type);
                    stream
                }
                Err(error) => {
                    tracing::debug!(%error, "could not resolve the preview");
                    return;
                }
            };
            if let Some(owner) = this.upgrade() {
                owner.start_preview(generation, stream);
            }
        });
        preview.task = Some(task.abort_handle());
        drop(preview);
        shut_down(previous);
    }

    pub fn stop_preview(&self) {
        let backend = self
            .preview
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stop();
        shut_down(backend);
    }
}

impl PlaybackOwner {
    fn start_preview(&self, generation: u64, stream: PreparedStream) {
        let mut backend = match self.start_output_backend(&PlaybackOutput::Local) {
            Ok(backend) => backend,
            Err(error) => {
                tracing::debug!(%error, "could not start the preview");
                return;
            }
        };
        let this = self.this.clone();
        let runtime = self.runtime.clone();
        backend.set_event_waker(Arc::new(move || {
            let this = this.clone();
            runtime.spawn(async move {
                if let Some(owner) = this.upgrade() {
                    owner.preview_events(generation);
                }
            });
        }));
        let settings = self.settings.load().ui.playback.clone();
        // A preview plays shared: holding an output is playback's alone.
        let mut audio = playback::BackendAudioSettings::from(settings.clone());
        audio.bit_perfect = false;
        let started = [
            BackendCommand::ConfigureAudio(audio),
            BackendCommand::SetOutputVolume {
                volume: settings.volume,
                volume_scale: settings.volume_scale,
                muted: settings.muted,
            },
            BackendCommand::Start {
                run: RUN,
                current: stream,
                next: None,
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            },
        ]
        .into_iter()
        .try_for_each(|command| backend.send(command));
        let mut preview = self.preview.lock().unwrap_or_else(|p| p.into_inner());
        if started.is_err() || preview.generation != generation {
            drop(preview);
            shut_down(Some(backend));
            return;
        }
        preview.task = None;
        preview.backend = Some(backend);
        drop(preview);
        // The mailbox wakes only as it fills: what came before the backend was kept is read now.
        self.preview_events(generation);
    }

    /// The preview ends with its track or a failure.
    fn preview_events(&self, generation: u64) {
        let mut preview = self.preview.lock().unwrap_or_else(|p| p.into_inner());
        if preview.generation != generation {
            return;
        }
        let Some(backend) = preview.backend.as_mut() else {
            return;
        };
        let ended = backend.drain_events().into_iter().any(|event| {
            matches!(
                event,
                BackendEvent::Ended { .. } | BackendEvent::Error { .. }
            )
        });
        if ended {
            let backend = preview.stop();
            drop(preview);
            shut_down(backend);
        }
    }
}

fn shut_down(backend: Option<Box<dyn PlaybackBackend>>) {
    if let Some(mut backend) = backend {
        let _ = backend.shutdown();
    }
}
