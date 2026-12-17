//! Playback controls, source jobs, and persistent playback facts.
pub(crate) mod actor;
mod commands;
pub mod equalizer;
pub use equalizer::{
    EqCastFormat, EqEdit, EqPresetFormat, EqPresetSummary, EqSubscription, EqView,
    EqualizerPreferences,
};
mod connect;
mod continuation;
mod joins;
mod output_check;
mod plex;
mod preview;
mod queue;
mod room;
mod sleep_timer;
pub(crate) mod state;
mod video_controls;
pub use commands::*;
pub use sleep_timer::{
    SLEEP_TIMER_MINUTES, SLEEP_TIMER_MOST_MINUTES, SLEEP_TIMER_MOST_TRACKS, SLEEP_TIMER_TRACKS,
    SleepTimerPresets, SleepTimerRequest, SleepTimerText, sleep_timer_presets, sleep_timer_text,
};
pub use video_controls::{VideoCaption, chapter_title, video_caption};
#[cfg(test)]
mod queue_tests;

/// The player's Video toggle, which shows while the playing track has a video, its own or
/// a paired one, and videos are offered: whether every such track plays its video.
pub fn video_toggle(
    settings: &crate::settings::app::Settings,
    current: Option<&::playback::CurrentMedia>,
) -> Option<bool> {
    let track = &current.filter(|_| settings.playback.show_video)?.row.track;
    (track.metadata.video || track.access.video_uri.is_some())
        .then_some(settings.playback.video_mode)
}

pub fn seek_preview_matches_position(target_millis: u64, position_millis: u64) -> bool {
    const TOLERANCE_MILLIS: u64 = 1_500;
    (target_millis.saturating_sub(TOLERANCE_MILLIS)
        ..=target_millis.saturating_add(TOLERANCE_MILLIS))
        .contains(&position_millis)
}

use crate::string_error;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::features::follow;
use crate::runtime::VisualizerPublication;
use crate::scrobbling::Scrobbler;
use actor::{Playback, WeakPlayback};
use library::QueueUpdate;
use library::{Catalog, Change, ListenWrite, ReadCancellation};
use playback::{
    PlaybackBackend, PlaybackProjection, PreparedStream, QueueRepeatMode, RunId, StreamRequest,
};
use queue::Sequence;
use state::{AutoDjRequest, ClockSample, Command};
use tracing::{debug, warn};

use crate::lyrics::LyricsService;
use crate::settings::SettingsFile;
use crate::source::SourceOwner;
use crate::video_previews::{VideoPreviewOwner, VideoPreviews};
use crate::waveform::{WaveformMedia, WaveformOwner};

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct PlaybackOwner {
    /// This owner, for the work it hands out that comes back to it.
    this: std::sync::Weak<PlaybackOwner>,
    catalog: Arc<Catalog>,
    settings: SettingsFile,
    runtime: tokio::runtime::Handle,
    pub updates: playback::PlaybackUpdates,
    /// The latest levels the engine measured, for every view that draws them.
    visualizer: tokio::sync::watch::Sender<Arc<VisualizerPublication>>,
    /// The views that draw the levels now: the engine measures while there are any.
    visualizer_observers: Mutex<usize>,
    waveform: Arc<WaveformOwner>,
    video_previews: Arc<VideoPreviewOwner>,
    pub(crate) lyrics: Arc<LyricsService>,
    audio_outputs: fn() -> Vec<playback::AudioOutput>,
    scrobbler: Arc<Scrobbler>,
    pub(crate) source: Arc<SourceOwner>,
    /// Takes commands from construction on; they wait until the restored queue is in place.
    active: Mutex<Option<Playback>>,
    pending_queue: Mutex<Option<QueueUpdate>>,
    equalizer: Mutex<equalizer::EqualizerState>,
    store_sender: async_channel::Sender<PlaybackStoreWork>,
    report_sender: async_channel::Sender<ServerWork>,
    monotonic_origin: Instant,
    start_backend: Box<
        dyn Fn(
                tokio::sync::watch::Receiver<playback::ProcessingRequest>,
            ) -> Result<Box<dyn PlaybackBackend>, String>
            + Send
            + Sync,
    >,
    cast: playback_cast::CastManager,
    /// The UPnP renderer that plays the engine's own stream, while it is the output.
    live_renderer: Mutex<Option<playback_cast::LiveRenderer>>,
    output: Mutex<playback::PlaybackOutput>,
    plex_targets: Mutex<std::collections::HashMap<String, playback_cast::plex::PlexPlayer>>,
    plex: Mutex<Option<Arc<plex::PlexPlayback>>>,
    rufin: Mutex<Option<Arc<connect::RufinPlayback>>>,
    /// The room this player follows.
    room: Mutex<Option<Arc<crate::room::Session>>>,
    /// The songs this library has, while a room asks for them.
    room_songs: Mutex<Option<Arc<library::OwnSongs>>>,
    /// The songs this device gave the room it follows, each by the track it gave.
    room_mine: Mutex<std::collections::HashMap<library::RoomSong, String>>,
    /// The songs the playing radio station announced.
    heard: Mutex<crate::stations::Heard>,
    /// The announced song whose cover was last looked for.
    sought_cover: Mutex<Option<(String, String)>>,
    /// The run whose station's song feed is followed, and the task that follows it.
    station_feed: Mutex<Option<(playback::RunId, tokio::task::AbortHandle)>>,
    /// The Listening overview's background track.
    preview: Mutex<preview::Preview>,
    /// The output checked for bit-perfect playback, on a backend of its own.
    output_check: Mutex<output_check::OutputCheck>,
    /// Playback holds an output for bit-perfect playback, where no preview plays.
    holds_output: std::sync::atomic::AtomicBool,
}

enum PlaybackStoreWork {
    /// A listen and the track it was of; a song a radio station announced has none.
    Activity(Option<library::TrackKey>, Box<ListenWrite>),
    Flush(std::sync::mpsc::SyncSender<()>),
    Output {
        volume: f64,
        muted: bool,
        audio_output: Option<String>,
    },
    Settings,
    /// Queue entries and their tracks, compared with the saved queue once saves land.
    Membership(Vec<(u64, library::TrackKey)>),
    Equalizer {
        snapshot: EqualizerPreferences,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
}

/// Follows the source owner: when the selected source changes the queue's rows read again and
/// analysis turns to it, a switch stops the analysis it runs, and streams resolve again when
/// the folder mappings change.
async fn follow_source(
    owner: std::sync::Weak<PlaybackOwner>,
    mut configured: tokio::sync::watch::Receiver<()>,
    mut operation: tokio::sync::watch::Receiver<crate::runtime::source::SourceOperation>,
) {
    let mappings = |owner: &PlaybackOwner| {
        owner
            .settings
            .load()
            .sources
            .configured
            .iter()
            .map(|configured| configured.local_access.clone())
            .collect::<Vec<_>>()
    };
    let Some((mut selected, mut mapped)) = owner
        .upgrade()
        .map(|owner| (owner.source.selected_library(), mappings(&owner)))
    else {
        return;
    };
    loop {
        tokio::select! {
            changed = configured.changed() => {
                let (Ok(()), Some(owner)) = (changed, owner.upgrade()) else {
                    return;
                };
                let now = owner.source.selected_library();
                if !crate::runtime::SelectedLibrary::same(now.as_ref(), selected.as_ref(), true) {
                    selected = now;
                    owner.library_changed(None);
                    owner.source.library_analysis_changed();
                }
                let now = mappings(&owner);
                if now != mapped {
                    mapped = now;
                    owner.stream_inputs_changed();
                }
            }
            changed = operation.changed() => {
                let switching = matches!(
                    *operation.borrow_and_update(),
                    crate::runtime::source::SourceOperation::Switching { .. }
                );
                let (Ok(()), Some(owner)) = (changed, owner.upgrade()) else {
                    return;
                };
                if switching {
                    owner.source.cancel_library_analysis();
                }
            }
        }
    }
}

fn enqueue_queue_save(
    pending: &Mutex<Option<QueueUpdate>>,
    sender: &async_channel::Sender<PlaybackStoreWork>,
    update: QueueUpdate,
) {
    let mut pending = pending.lock();
    if let Some(current) = pending.as_mut() {
        current.coalesce(update);
    } else {
        *pending = Some(update);
        let _ = sender.try_send(PlaybackStoreWork::Settings);
    }
}

async fn save_pending_queue(
    catalog: &Catalog,
    pending: &Mutex<Option<QueueUpdate>>,
    failed: &mut Option<QueueUpdate>,
) -> library::LibraryResult<()> {
    let pending = pending.lock().take();
    let update = match (failed.take(), pending) {
        (Some(mut older), Some(newer)) => {
            older.coalesce(newer);
            older
        }
        (Some(update), None) | (None, Some(update)) => update,
        (None, None) => return Ok(()),
    };
    if let Err(error) = catalog.apply_queue_update(&update).await {
        *failed = Some(update);
        return Err(error);
    }
    Ok(())
}

impl PlaybackOwner {
    pub fn insert_load(&self, input: library::QueueLoad, target: QueueReorderTarget) {
        self.send(Command::Insert { input, target });
    }

    /// What another device asks of this device's playback.
    pub(crate) fn control(&self, control: crate::connect::Control) {
        use crate::connect::Control;
        match control {
            Control::PlayPause => self.play_pause(),
            Control::Play => self.play(),
            Control::Pause => self.pause(),
            Control::Stop => self.stop(),
            Control::Next => self.next(),
            Control::Previous => self.previous(),
            Control::Seek { millis } => self.seek_millis(millis),
            Control::Volume { value } => self.set_volume(value),
            Control::PersistVolume { value } => self.persist_volume(value),
            Control::Mute { muted } => self.set_muted(muted),
            Control::Repeat { mode } => self.set_repeat(mode),
            Control::Shuffle { enabled } => self.set_shuffle(enabled),
            Control::AutoDj { enabled } => self.send_cast_auto_dj(enabled),
            Control::Activate { position } => self.activate(position),
            Control::Remove { positions } => self.remove_many(QueueSelection::Positions(positions)),
            Control::Reorder { positions, target } => {
                self.reorder(QueueSelection::Positions(positions), target)
            }
            Control::MoveNext { positions } => {
                self.move_selection_after_current(QueueSelection::Positions(positions))
            }
            Control::Clear { include_current } => self.clear(include_current),
        }
    }

    /// What a server's session asks of this device's playback, in terms of what it plays now.
    fn server_control(&self, source_id: &sources::SourceId, control: sources::ServerControl) {
        use crate::connect::Control;
        use sources::ServerControl as Server;
        let view = || self.current_projection().map(|projection| projection.view);
        self.control(match control {
            Server::PlayPause => Control::PlayPause,
            Server::Play => Control::Play,
            Server::Pause => Control::Pause,
            Server::Stop => Control::Stop,
            Server::Next => Control::Next,
            Server::Previous => Control::Previous,
            Server::Seek { millis } => Control::Seek { millis },
            Server::SeekBy { millis } => {
                let Some(transport) = view()
                    .map(|view| view.transport)
                    .filter(|transport| transport.current.is_some())
                else {
                    return;
                };
                let target = transport.position_millis.saturating_add_signed(millis);
                Control::Seek {
                    millis: if transport.duration_millis > 0 {
                        target.min(transport.duration_millis)
                    } else {
                        target
                    },
                }
            }
            Server::Volume { value } => Control::PersistVolume { value },
            Server::VolumeBy { value } => {
                let Some(view) = view() else {
                    return;
                };
                Control::PersistVolume {
                    value: (view.controls.volume + value).clamp(0.0, 1.0),
                }
            }
            Server::Mute { muted } => Control::Mute {
                muted: muted.unwrap_or_else(|| !view().is_some_and(|view| view.controls.muted)),
            },
            Server::Repeat { mode } => Control::Repeat { mode },
            Server::Shuffle { enabled } => Control::Shuffle { enabled },
            Server::Queue {
                track_object_ids,
                placement,
            } => {
                let uris = track_object_ids
                    .iter()
                    .map(|object_id| library::source_entity_uri(source_id, "track", object_id))
                    .collect();
                return self.play_selection(PlayRequest::uris(uris, placement));
            }
            Server::Message { text } => {
                if let Some(active) = self.active() {
                    active.command(Command::ServerMessage(text));
                }
                return;
            }
        })
    }

    pub(crate) fn new<StartBackend>(
        catalog: Arc<Catalog>,
        settings: SettingsFile,
        runtime: tokio::runtime::Handle,
        waveform: Arc<WaveformOwner>,
        video_previews: Arc<VideoPreviewOwner>,
        lyrics: Arc<LyricsService>,
        audio_outputs: fn() -> Vec<playback::AudioOutput>,
        scrobbler: Arc<Scrobbler>,
        source: Arc<SourceOwner>,
        start_backend: StartBackend,
    ) -> Arc<Self>
    where
        StartBackend: Fn(
                tokio::sync::watch::Receiver<playback::ProcessingRequest>,
            ) -> Result<Box<dyn PlaybackBackend>, String>
            + Send
            + Sync
            + 'static,
    {
        let stored = settings.load();
        let eq = equalizer::EqualizerState::new(
            stored.equalizer.clone(),
            stored.ui.playback.audio_output.as_deref(),
        );
        let ui = stored.ui.clone();
        let (store_sender, store_receiver) = async_channel::unbounded();
        let (report_sender, report_receiver) = async_channel::unbounded();
        let owner = Arc::new_cyclic(|this| Self {
            this: this.clone(),
            catalog,
            settings,
            runtime: runtime.clone(),
            updates: playback::PlaybackUpdates::default(),
            visualizer: tokio::sync::watch::channel(Arc::new(VisualizerPublication {
                run: RunId::new(0),
                levels: Vec::new(),
            }))
            .0,
            visualizer_observers: Mutex::new(0),
            waveform,
            video_previews,
            lyrics,
            audio_outputs,
            scrobbler,
            source,
            active: Mutex::new(None),
            pending_queue: Mutex::new(None),
            equalizer: Mutex::new(eq),
            store_sender,
            report_sender,
            monotonic_origin: Instant::now(),
            start_backend: Box::new(start_backend),
            live_renderer: Mutex::new(None),
            cast: playback_cast::CastManager::new(
                ui.application.cast_proxy_enabled,
                ui.cast_network_interface,
            ),
            output: Mutex::new(playback::PlaybackOutput::Local),
            plex_targets: Mutex::new(std::collections::HashMap::new()),
            plex: Mutex::new(None),
            rufin: Mutex::new(None),
            room: Mutex::new(None),
            room_songs: Mutex::new(None),
            room_mine: Mutex::default(),
            heard: Mutex::default(),
            sought_cover: Mutex::default(),
            station_feed: Mutex::default(),
            preview: Mutex::default(),
            output_check: Mutex::default(),
            holds_output: Default::default(),
        });
        let weak = Arc::downgrade(&owner);
        // The queue restores after the Catalog loaded, so the first full pass has nothing to
        // read again; later ones follow a lag.
        let mut restored = false;
        follow(
            &owner.runtime,
            &owner.catalog,
            weak.clone(),
            move |owner, changes| {
                if std::mem::replace(&mut restored, true) || changes.is_some() {
                    owner.library_changed(changes);
                }
                std::future::ready(())
            },
        );
        let (kept, heard) = (owner.source.downloads().stream_cache_copies(), weak.clone());
        owner.cast.set_added_renderers(&ui.cast_renderers);
        owner.runtime.spawn(async move {
            while let (Ok(news), Some(owner)) = (kept.recv().await, heard.upgrade()) {
                // A track of the near queue can be analysed from its copy now, or from its
                // server where no copy is coming.
                owner.source.analyze_near_again();
                if let (crate::downloads::CacheNews::Kept(media_uri), Some(active)) =
                    (news, owner.active())
                {
                    active.post(move |player, _| player.copy_kept(&media_uri));
                }
            }
        });
        let (measured, heard) = (owner.source.measured_tracks(), weak.clone());
        owner.runtime.spawn(async move {
            while let (Ok(track), Some(owner)) = (measured.recv().await, heard.upgrade()) {
                owner.waveform.read_again(track);
                if let Some(active) = owner.active() {
                    active.post(move |player, _| player.track_measured(track));
                }
            }
        });
        let (deleted, heard) = (owner.source.deleted_tracks(), weak.clone());
        owner.runtime.spawn(async move {
            while let (Ok(tracks), Some(owner)) = (deleted.recv().await, heard.upgrade()) {
                if let Some(active) = owner.active() {
                    active.post(move |player, sample| player.tracks_deleted(&tracks, sample));
                }
            }
        });
        owner.runtime.spawn(async move {
            // Runs, as track and start time, whose start report did not reach the server.
            let mut unreported = std::collections::VecDeque::new();
            while let Ok(work) = report_receiver.recv().await {
                let Some(owner) = weak.upgrade() else { break };
                match work {
                    ServerWork::Report(source_id, report) => {
                        if owner.settings.load().ui.private() {
                            continue;
                        }
                        let run = (report.media_uri.clone(), report.started_at_unix_seconds);
                        let started = report.phase == playback::SourceReportPhase::Started;
                        if let Err(error) = owner.report_playback(source_id, report).await {
                            debug!(%error, "could not report playback to source");
                            if started {
                                if unreported.len() == UNREPORTED_RUNS {
                                    unreported.pop_front();
                                }
                                unreported.push_back(run);
                            }
                        }
                    }
                    ServerWork::Played {
                        source_id,
                        media_uri,
                        started_at,
                        listen,
                    } => {
                        let unreported_start = unreported
                            .iter()
                            .position(|run| run.0 == media_uri && run.1 == started_at)
                            .and_then(|index| unreported.remove(index))
                            .is_some();
                        let queued = owner
                            .source
                            .configuration(&source_id)
                            .and_then(|configuration| configuration.source_kind())
                            .is_some_and(|kind| {
                                kind.subsonic() || (kind.counts_started_plays() && unreported_start)
                            });
                        if queued
                            && let Err(error) = owner
                                .catalog
                                .queue_server_play(
                                    listen,
                                    &source_id,
                                    unix_seconds(SystemTime::now()),
                                )
                                .await
                        {
                            warn!(%error, "could not queue a play for its server");
                        }
                    }
                }
            }
        });
        let (controls, controlled) = (owner.source.server_controls(), Arc::downgrade(&owner));
        owner.runtime.spawn(async move {
            while let (Ok((source_id, control)), Some(owner)) =
                (controls.recv().await, controlled.upgrade())
            {
                let _ =
                    tokio::task::spawn_blocking(move || owner.server_control(&source_id, control))
                        .await;
            }
        });
        crate::settings::follow(
            &owner.runtime,
            &owner.settings,
            Arc::downgrade(&owner),
            |owner, previous, current| {
                owner.settings_changed(&previous.ui, &current.ui);
                std::future::ready(())
            },
        );
        owner.runtime.spawn(follow_source(
            Arc::downgrade(&owner),
            owner.source.configuration_changes(),
            owner.source.operation(),
        ));
        let weak = Arc::downgrade(&owner);
        owner.runtime.spawn(async move {
            let mut failed_queue_save = None;
            while let Ok(work) = store_receiver.recv().await {
                let Some(owner) = weak.upgrade() else { break };
                owner.consume_store(work, &mut failed_queue_save).await;
            }
        });
        owner
    }

    /// Takes commands at once; they wait until the saved queue is restored after the Catalog
    /// loaded, so the first rows come first. The backend starts then, or for the first play.
    pub(crate) fn start(self: &Arc<Self>) {
        let (playback, receiver) = actor::channel();
        *self.active.lock() = Some(playback.clone());
        let owner = Arc::downgrade(self);
        let catalog = Arc::clone(&self.catalog);
        self.runtime.spawn(async move {
            catalog.loaded().await;
            let Some(strong) = owner.upgrade() else {
                return;
            };
            let stored = strong.settings.load();
            let sequence = match strong.catalog.restore_queue(false).await {
                Ok(mut restore) => {
                    if restore.entries.is_empty() {
                        restore.repeat_mode = stored.ui.repeat_mode;
                        restore.shuffled = stored.ui.shuffle_enabled;
                    }
                    Sequence::from_window(restore, 0, 0).map_err(string_error)
                }
                Err(error) => Err(string_error(error)),
            }
            .unwrap_or_else(|error| {
                warn!(%error, "could not restore optional Queue; starting with an empty playback window");
                Sequence::new()
            });
            let clock_owner = owner.clone();
            let output = strong.playback_output();
            drop(strong);
            if let Err(error) = playback.run(
                receiver,
                sequence,
                random_identity(),
                stored.ui.playback.clone(),
                stored.ui.auto_dj_enabled,
                usize::from(stored.ui.application.auto_dj_refill_threshold),
                output,
                None,
                Arc::new(move || {
                    clock_owner
                        .upgrade()
                        .map_or_else(empty_clock_sample, |owner| owner.clock_sample())
                }),
                owner,
            ) {
                warn!(%error, "could not start playback");
                return;
            }
            playback.post(|player, _| player.start_backend());
        });
    }

    fn take_active(&self) -> Option<Playback> {
        let active = self.active.lock().take();
        self.source.cancel_library_analysis();
        self.publish_current_media(None);
        self.updates.clear();
        active
    }

    fn publish(&self, mut projection: PlaybackProjection, current_media_changed: bool) {
        projection.view.controls.output_setup = self.output_setup();
        // Whatever starts playing here stops the preview first: a held output opens only once
        // nothing else plays to it.
        if matches!(
            projection.view.transport.effective_state(),
            playback::TransportStatus::Resolving
                | playback::TransportStatus::Buffering
                | playback::TransportStatus::Playing
        ) {
            self.stop_preview();
        }
        if current_media_changed {
            self.publish_current_media(projection.view.transport.current.clone().map(Arc::new));
        }
        self.updates.publish(projection);
    }

    fn publish_visualizer(&self, run: RunId, levels: Vec<f64>) {
        self.visualizer
            .send_replace(Arc::new(VisualizerPublication { run, levels }));
    }

    fn save_queue(&self, state: QueueUpdate) {
        enqueue_queue_save(&self.pending_queue, &self.store_sender, state);
    }

    fn persist_output(&self, volume: f64, muted: bool, audio_output: Option<String>) {
        let _ = self.store_sender.try_send(PlaybackStoreWork::Output {
            volume,
            muted,
            audio_output,
        });
    }

    async fn consume_store(
        &self,
        work: PlaybackStoreWork,
        failed_queue_save: &mut Option<QueueUpdate>,
    ) {
        match work {
            PlaybackStoreWork::Equalizer { snapshot, reply } => {
                let result = self.settings.update(|stored| {
                    stored.equalizer = snapshot;
                    Ok(())
                });
                self.equalizer_write_finished(&result);
                let _ = reply.send(result);
            }
            PlaybackStoreWork::Activity(key, activity) => self.store_activity(key, *activity).await,
            PlaybackStoreWork::Flush(reply) => {
                if let Err(error) =
                    save_pending_queue(&self.catalog, &self.pending_queue, failed_queue_save).await
                {
                    warn!(%error, "could not persist Queue");
                }
                let _ = reply.send(());
            }
            PlaybackStoreWork::Output {
                volume,
                muted,
                audio_output,
            } => {
                let _ = self.settings.update(|stored| {
                    stored.ui.playback.volume = volume;
                    stored.ui.playback.muted = muted;
                    stored.ui.playback.audio_output = audio_output;
                    Ok(())
                });
            }
            PlaybackStoreWork::Settings => {
                if let Err(error) =
                    save_pending_queue(&self.catalog, &self.pending_queue, failed_queue_save).await
                {
                    warn!(%error, "could not persist Queue");
                }
            }
            PlaybackStoreWork::Membership(entries) => {
                if save_pending_queue(&self.catalog, &self.pending_queue, failed_queue_save)
                    .await
                    .is_ok()
                    && let Ok(moves) = self.catalog.saved_queue_moves(&entries).await
                    && !moves.is_empty()
                    && let Some(active) = self.active()
                {
                    active.post(move |player, sample| player.saved_membership(&moves, sample));
                }
            }
        }
    }

    fn record_activity(&self, key: Option<library::TrackKey>, activity: Box<ListenWrite>) {
        let _ = self
            .store_sender
            .try_send(PlaybackStoreWork::Activity(key, activity));
    }

    /// Whether to say that the server of `source` did not connect: nobody said so since it
    /// last answered.
    fn tell_unreachable(&self, source: &sources::SourceId) -> bool {
        self.source
            .cached_client(source)
            .is_none_or(|client| client.tell_unreachable())
    }

    /// Playback opened a stream of `source`'s server, or found no server at its address,
    /// which is then chosen again.
    fn source_answered(&self, source: &sources::SourceId, answered: bool) {
        let Some(client) = self.source.cached_client(source) else {
            return;
        };
        client.answered(answered);
        if !answered {
            self.runtime
                .spawn(async move { client.select_address().await });
        }
    }

    fn report_source(&self, report: playback::SourceReportFact) {
        if external_source_reporting_enabled(self.settings.load().ui.private())
            && let Some((source_id, kind, _)) = library::source_entity_parts(&report.media_uri)
            && kind == "track"
        {
            let _ = self
                .report_sender
                .try_send(ServerWork::Report(source_id, report));
        }
    }

    async fn report_playback(
        &self,
        source_id: sources::SourceId,
        report: playback::SourceReportFact,
    ) -> Result<(), String> {
        let source = self.source.open_client(source_id).await?;
        source
            .report_playback(&report)
            .await
            .map_err(|error| error.to_string())
    }

    fn request_auto_dj(&self, playback: WeakPlayback, request: AutoDjRequest) {
        if self.request_plex_auto_dj(&request) {
            return;
        }
        let seed = library::RadioSeed::Track(request.anchor_media_uri.clone());
        let candidates = self.picks(
            seed,
            library::SteadyTempo::QueueEnd,
            request.requested_count,
            Default::default(),
        );
        let (room, this) = (self.room(), self.this.clone());
        self.runtime.spawn(async move {
            let mut candidates = candidates.await;
            // A room's host fills the room's queue, which its player follows: the songs go
            // to the room and reach this player from there.
            if let (Some(room), Ok(keys), Some(owner)) = (room, &mut candidates, this.upgrade()) {
                keys.truncate(request.requested_count);
                let songs = owner.room_gives(keys).await.unwrap_or_default();
                keys.clear();
                if !songs.is_empty() {
                    let (last, held) = room.read(|shared| {
                        let last = shared.entries.last().map(|entry| entry.id);
                        (last, shared.entries.len())
                    });
                    room.ask(crate::room::Ask::Add { songs, after: last });
                    owner.queue_holds(|now| now > held).await;
                }
            }
            playback.post(move |player, sample| match candidates {
                Ok(candidates) => {
                    if let Err(error) = player.complete_auto_dj_candidates(
                        request.seed_run,
                        &request.seed_media_uri,
                        candidates,
                        request.requested_count,
                        sample,
                    ) {
                        player.report_error(error.to_string());
                    }
                }
                Err(error) => {
                    player.auto_dj_unavailable(
                        request.seed_run,
                        &request.seed_media_uri,
                        Some(error),
                    );
                }
            });
        });
    }

    async fn store_activity(&self, current_track: Option<library::TrackKey>, listen: ListenWrite) {
        let deliveries = self.scrobbler.listen_delivery_targets(&listen);
        let key = match self
            .catalog
            .record_listen(&listen, current_track, &deliveries)
            .await
        {
            Ok(key) => key,
            Err(error) => {
                warn!(%error, "could not record Rufin Activity");
                return;
            }
        };
        // A play of a server's track: the report task knows whether the server counted it,
        // once it sent the run's earlier reports.
        if !listen.skipped
            && external_source_reporting_enabled(self.settings.load().ui.private())
            && let Some((source_id, kind, _)) = library::source_entity_parts(&listen.media_uri)
            && kind == "track"
        {
            let _ = self.report_sender.try_send(ServerWork::Played {
                source_id,
                media_uri: listen.media_uri,
                started_at: listen.started_at,
                listen: key,
            });
        }
    }

    /// A library track's stream as its source gives it for `request`, and what plays it.
    /// `video` is the media URI of the track's paired video when that plays in its place.
    /// A stream that plays with its picture is the file itself: a server's encoding of it
    /// is sound alone.
    fn track_stream(
        &self,
        track: library::TrackKey,
        video: Option<String>,
        picture: bool,
        mut request: StreamRequest,
    ) -> impl Future<
        Output = Result<
            (
                audio_processing::ResolvedStream,
                Arc<library::Playable>,
                bool,
            ),
            playback::BackendFailure,
        >,
    > + Send
    + 'static {
        let catalog = Arc::clone(&self.catalog);
        let source_owner = Arc::clone(&self.source);
        let local = self.settings.local_configuration();
        if !picture {
            request.quality = self.settings.stream_quality();
        }
        // With the stream cache on, a stream is kept whole while it plays.
        let buffer = crate::downloads::stream_buffer_directory()
            .filter(|_| self.settings.load().ui.stream_cache_limit() > 0);
        let paired = video.is_some();
        async move {
            let track = match video {
                Some(video) => catalog
                    .track_keys(&[video], &library::ReadCancellation::default())
                    .await
                    .ok()
                    .and_then(|keys| keys.first().copied())
                    .ok_or_else(|| {
                        let kind = playback::FailureKind::UnavailableMedia;
                        playback::BackendFailure::with_kind(kind, kind.summary())
                    })?,
                None => track,
            };
            let playable = match catalog.playable(track).await {
                Ok(Some(playable)) => Arc::new(playable),
                Ok(None) => {
                    let kind = playback::FailureKind::UnavailableMedia;
                    return Err(playback::BackendFailure::with_kind(kind, kind.summary()));
                }
                Err(error) => return Err(playback::BackendFailure::new(error.to_string())),
            };
            let downloads = source_owner.downloads().clone();
            let stream = prepare_stream(
                &playable,
                request,
                local.as_ref(),
                Some(&downloads),
                move |source_id| async move {
                    tokio::task::spawn_blocking(move || source_owner.client(&source_id))
                        .await
                        .map_err(string_error)?
                },
            )
            .await?;
            // A video's own subtitles read as its lyrics show as them; a paired video plays
            // in a track's place, with the track's lyrics.
            let lyrics_subtitles = !paired
                && catalog
                    .lyrics_cache_for_role(
                        &playable.media_uri,
                        "original",
                        "",
                        "",
                        "source",
                        &library::ReadCancellation::default(),
                    )
                    .await
                    .ok()
                    .flatten()
                    .and_then(|row| ::lyrics::LyricsBundle::from_cache_payload(&row.lyrics))
                    .is_some_and(|bundle| {
                        bundle
                            .documents()
                            .iter()
                            .any(|document| document.label.is_some())
                    });
            Ok((
                stream.with_download_buffer(buffer),
                playable,
                lyrics_subtitles,
            ))
        }
    }

    fn resolve_stream(
        &self,
        playback: WeakPlayback,
        run: RunId,
        occurrence: Arc<playback::QueueRow>,
        request: StreamRequest,
        next: bool,
    ) -> tokio::task::JoinHandle<()> {
        // The request names the track's paired video when that plays in the track's place.
        let video =
            (occurrence.track.access.video_uri.clone()).filter(|video| *video == request.media_uri);
        let paired = video.is_some();
        let picture = paired
            || occurrence.track.metadata.video && {
                let settings = self.settings.load();
                settings.ui.playback.show_video && settings.ui.playback.video_mode
            };
        let track = self.track_stream(occurrence.track.track_key, video, picture, request);
        let catalog = Arc::clone(&self.catalog);
        // Only Rufin's own player plays on into the next file.
        let next = next && self.playback_output().is_local();
        // A cast receiver shows the cover the cache holds.
        let cast_artwork = (!self.playback_output().is_local()).then(|| {
            (
                self.source.artwork().clone(),
                self.settings.load().ui.artwork_policy(),
            )
        });
        self.runtime.spawn(async move {
            // A radio station plays the stream its address leads to, whatever its source.
            if let Some(address) = library::station_stream(&occurrence.track.media_uri) {
                let result = crate::stations::resolve_stream(&address)
                    .await
                    .map(|stream| {
                        PreparedStream::new(
                            audio_processing::ResolvedStream::new(stream),
                            Some(playback::TrackLoudness::default()),
                        )
                        .with_row(occurrence, None)
                    })
                    .map_err(|message| {
                        playback::BackendFailure::with_kind(
                            playback::FailureKind::Connection,
                            message,
                        )
                    });
                playback.post(move |player, sample| match result {
                    Ok(stream) => {
                        player.stream_loading(run, sample);
                        player.stream_resolved(run, stream, None)
                    }
                    Err(error) => player.stream_failed(run, error, sample),
                });
                return;
            }
            let result = track.await;
            let sound = match &result {
                Ok((_, playable, _)) => measured_sound(&catalog, playable).await,
                Err(_) => None,
            };
            let result = result.map(|(mut stream, playable, lyrics_subtitles)| {
                if paired && stream.content_type.is_none() {
                    // The format that plays is the video's, not the track's.
                    stream.content_type = (playable.format.as_deref()).map(|format| {
                        audio_mime(format).unwrap_or_else(|| format!("video/{format}"))
                    });
                }
                let mut stream =
                    prepare_media_stream(stream, track_loudness(&playable), occurrence);
                stream.video |= paired;
                if stream.video {
                    stream.lyrics_subtitles = lyrics_subtitles;
                }
                if let Some((artwork, policy)) = cast_artwork {
                    stream.artwork_path = stream
                        .row
                        .as_ref()
                        .and_then(|row| row.track.artwork_binding.as_deref())
                        .and_then(|binding| {
                            artwork.cache_only_file(
                                &artwork::ArtworkRequest::new(
                                    artwork::ArtworkBinding::opaque(binding),
                                    512,
                                )
                                .with_external(policy),
                            )
                        })
                        .map(Arc::new);
                }
                stream
            });
            // The player plays on into a track that comes next only when its file holds no
            // video track. A transcode is audio alone.
            let result = match result {
                Ok(mut stream) if next && !stream.video && !stream.transcoded() => {
                    stream.video_track = sources::holds_video_track(&stream.stream).await;
                    Ok(stream)
                }
                result => result,
            };
            playback.post(move |player, sample| match result {
                Ok(stream) => player.stream_resolved(run, stream, sound),
                Err(error) => player.stream_failed(run, error, sample),
            });
        })
    }

    /// Reads what is stored of a track's loudness and sound again, for the run that plays
    /// the track or is about to.
    fn read_measured(&self, playback: WeakPlayback, run: RunId, track: library::TrackKey) {
        let catalog = Arc::clone(&self.catalog);
        self.runtime.spawn(async move {
            let Ok(Some(playable)) = catalog.playable(track).await else {
                return;
            };
            let sound = measured_sound(&catalog, &playable).await;
            let loudness = track_loudness(&playable);
            playback.post(move |player, _| player.measured(run, loudness, sound));
        });
    }

    /// What a committed settings change means for playback, in the order it applies.
    fn settings_changed(
        &self,
        previous: &crate::settings::Settings,
        current: &crate::settings::Settings,
    ) {
        if previous.player_display.seekbar_waveform_enabled
            != current.player_display.seekbar_waveform_enabled
        {
            self.waveform
                .settings_changed(self.current_media().map(|media| self.waveform_media(media)));
        }
        if !crate::analysis::near_wanted(previous) && crate::analysis::near_wanted(current) {
            self.source.analyze_near_again();
        }
        // The player saves its own volume and mute; only an edit of the rest, the output
        // included, concerns it.
        let edited = playback::PlaybackSettings {
            volume: current.playback.volume,
            muted: current.playback.muted,
            ..previous.playback.clone()
        };
        if edited != current.playback {
            self.playback_settings_changed(current.playback.clone());
        }
        let metered = self.settings.metered();
        let (before, after) = (
            previous.stream_quality(metered),
            current.stream_quality(metered),
        );
        if before != after {
            self.stream_quality_changed(before, after);
        } else if previous.application.mobile_data_stream_cache_ahead
            != current.application.mobile_data_stream_cache_ahead
            || previous.playback.stream_cache_skips_local
                != current.playback.stream_cache_skips_local
        {
            // The stream cache follows other tracks on mobile data, or other sources.
            self.stream_inputs_changed();
        }
        if previous.application.cast_proxy_enabled != current.application.cast_proxy_enabled {
            self.cast
                .set_proxy_media(current.application.cast_proxy_enabled);
        }
        if previous.cast_network_interface != current.cast_network_interface {
            self.cast
                .set_network_interface(current.cast_network_interface.clone());
        }
        if previous.cast_renderers != current.cast_renderers {
            self.cast.set_added_renderers(&current.cast_renderers);
        }
        if previous.application.auto_dj_refill_threshold
            != current.application.auto_dj_refill_threshold
        {
            self.send(Command::SetAutoDj {
                enabled: current.auto_dj_enabled,
                refill_threshold: usize::from(current.application.auto_dj_refill_threshold),
            });
        }
    }

    fn playback_settings_changed(&self, settings: playback::PlaybackSettings) {
        self.equalizer_output_changed(settings.audio_output.as_deref());
        self.send(Command::UpdateSettings(settings));
    }
    /// The quality streams are asked for changed: the next track resolves again, and so does
    /// the playing one when its own stream would be another.
    fn stream_quality_changed(&self, before: library::AudioQuality, after: library::AudioQuality) {
        let Some(active) = self.active() else {
            return;
        };
        active.command(Command::StreamInputsChanged);
        let Some(media) = self.current_media() else {
            return;
        };
        let catalog = Arc::clone(&self.catalog);
        self.runtime.spawn(async move {
            let track = &media.row.track;
            if let Ok(Some(playable)) = catalog.playable(track.track_key).await
                && playable.stream_encoding(before) != playable.stream_encoding(after)
            {
                active.command(Command::ResolveCurrentAgain(track.media_uri.clone()));
            }
        });
    }

    /// How many tracks after the playing one the stream cache fetches on this network.
    pub(crate) fn stream_cache_ahead(&self) -> usize {
        (self.settings.load().ui).stream_cache_ahead(self.settings.metered())
    }

    /// The playing track and the ones after it, for analysis.
    pub(crate) fn analyze_near(&self, tracks: Vec<library::TrackKey>) {
        self.source.analyze_near(tracks);
    }

    pub(crate) fn play_ahead(
        &self,
        playing: Option<library::TrackKey>,
        whole: Option<bool>,
        upcoming: Vec<library::TrackKey>,
    ) {
        self.source.downloads().play_ahead(playing, whole, upcoming);
    }

    /// A track's own file, read whole while it streams, is in `file` until its stream closes.
    pub(crate) fn keep_streamed(&self, media_uri: String, file: std::path::PathBuf, size: u64) {
        let downloads = self.source.downloads().clone();
        self.runtime
            .spawn(downloads.keep_streamed(media_uri, file, size));
    }

    pub(crate) fn stream_inputs_changed(&self) {
        if let Some(active) = self.active() {
            active.command(Command::StreamInputsChanged);
        }
    }
    /// Committed Changes the queue hears, or None after a lag.
    pub(crate) fn library_changed(&self, changes: Option<Vec<Arc<Change>>>) {
        if let Some(active) = self.active() {
            active.post(move |player, _| {
                player.library_changed(changes.as_deref());
            });
        }
    }

    pub(crate) fn current_media(&self) -> Option<Arc<playback::CurrentMedia>> {
        self.updates
            .current()
            .and_then(|view| view.transport.current.clone())
            .map(Arc::new)
    }

    fn active(&self) -> Option<Playback> {
        self.active.lock().clone()
    }

    /// The songs the playing radio station announced since it was tuned in, newest first.
    pub(crate) fn heard(&self) -> Vec<crate::stations::HeardSong> {
        crate::stations::Heard::songs(&self.heard)
    }

    /// Looks for the cover of the song a station announces, once a song, and tells the player
    /// when it is in the cache: the row shows the station's picture until then.
    fn seek_song_cover(&self, media: &playback::CurrentMedia) {
        let metadata = &media.row.track.metadata;
        let (Some(live), Some(run), Some(playback)) = (&media.live, media.id.run, self.active())
        else {
            return;
        };
        let song = (metadata.artist.clone(), metadata.title.clone());
        if live.station == song.1 {
            return;
        }
        let Some(binding) = library::station_song_cover(&song.0, &song.1) else {
            return;
        };
        if self.sought_cover.lock().replace(song.clone()).as_ref() == Some(&song) {
            return;
        }
        let artwork = self.source.artwork().clone();
        let request = artwork::ArtworkRequest::new(artwork::ArtworkBinding::opaque(&binding), 512)
            .with_external(self.settings.load().ui.artwork_policy());
        let playback = playback.downgrade();
        self.runtime.spawn(async move {
            if matches!(
                artwork.load(request).finish().await,
                artwork::ArtworkOutcome::Ready(_)
            ) {
                playback.post(move |player, _| player.song_cover_found(run, &song.0, &song.1));
            }
        });
    }

    /// Follows the song feed of the station that plays, where it has one, for as long as its
    /// run lasts: the feed tells the player when each song began.
    fn follow_station_feed(&self, media: Option<&playback::CurrentMedia>) {
        let wanted = media
            .filter(|media| media.live.is_some())
            .and_then(|media| {
                let stream = library::station_stream(&media.id.media_uri)?;
                Some((media.id.run?, sources::listen_moe_feed(&stream)?))
            });
        let mut followed = self.station_feed.lock();
        if followed.as_ref().map(|(run, _)| *run) == wanted.map(|(run, _)| run) {
            return;
        }
        if let Some((_, task)) = followed.take() {
            task.abort();
        }
        let (Some((run, feed)), Some(playback)) = (wanted, self.active()) else {
            return;
        };
        let playback = playback.downgrade();
        let task = self.runtime.spawn(async move {
            loop {
                let player = playback.clone();
                let ended = sources::listen_moe_songs(feed, move |song| {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |now| now.as_millis() as i64);
                    let age_millis = now - song.started_unix_millis;
                    player.post(move |player, sample| {
                        player.station_song(run, &song, age_millis, sample);
                    });
                    true
                })
                .await;
                if let Err(error) = ended {
                    tracing::debug!(%error, "a station's song feed ended");
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        *followed = Some((run, task.abort_handle()));
    }

    fn publish_current_media(&self, media: Option<Arc<playback::CurrentMedia>>) {
        crate::stations::Heard::note(&self.heard, media.as_deref());
        self.follow_station_feed(media.as_deref());
        if let Some(media) = media.as_deref() {
            self.seek_song_cover(media);
        }
        // A radio stream has no waveform to read.
        let waveform = media
            .as_ref()
            .filter(|media| media.live.is_none())
            .map(|media| self.waveform_media(Arc::clone(media)));
        self.video_previews.current_changed(waveform.clone());
        self.waveform.current_changed(waveform);
        self.lyrics.set_current(media);
    }

    fn waveform_media(&self, media: Arc<playback::CurrentMedia>) -> WaveformMedia {
        WaveformMedia {
            media,
            source: Arc::clone(&self.source),
            catalog: Arc::clone(&self.catalog),
        }
    }

    /// Turns Auto DJ on or off, or with `None` the other way from what it is.
    fn auto_dj(&self, enabled: Option<bool>) {
        // In a room Auto DJ is the room's, turned on and off by its host.
        if let Some(room) = self.room() {
            return match room.hosting() {
                true => room.ask(crate::room::Ask::AutoDj {
                    on: enabled.unwrap_or_else(|| !room.read(|shared| shared.modes.auto_dj)),
                }),
                false => self.own(Command::OperationFailed(localization::tr(
                    "Only the host turns Auto DJ on or off",
                ))),
            };
        }
        if self.rufin.lock().is_some()
            && let Some(projection) = self.current_projection()
        {
            self.send_cast_auto_dj(enabled.unwrap_or(!projection.view.controls.auto_dj_enabled));
            return;
        }
        let (value, threshold) = self
            .settings
            .edit(|stored| {
                stored.ui.auto_dj_enabled = enabled.unwrap_or(!stored.ui.auto_dj_enabled);
                Ok((
                    stored.ui.auto_dj_enabled,
                    stored.ui.application.auto_dj_refill_threshold,
                ))
            })
            .unwrap_or_else(|error| {
                warn!(%error, "could not save Auto DJ setting");
                (false, 1)
            });
        self.send(Command::SetAutoDj {
            enabled: value,
            refill_threshold: usize::from(threshold),
        })
    }
    /// Returns once the player has handled every command sent before this call and has
    /// published what they changed. A command a room or another device carries out is theirs
    /// to answer.
    pub fn settle(&self) {
        if let Some(active) = self.active() {
            let _ = active.projection();
        }
    }
    pub(crate) fn current_projection(&self) -> Option<PlaybackProjection> {
        self.updates.current().map(|view| PlaybackProjection {
            view: (*view).clone(),
            notices: Vec::new(),
        })
    }
    fn send(&self, command: Command) {
        let Some(command) = self.send_room(command) else {
            return;
        };
        let command = if command.addresses_occurrence() {
            command
        } else {
            let Some(command) = self.send_rufin(command) else {
                return;
            };
            let Some(command) = self.send_plex(command) else {
                return;
            };
            command
        };
        if let Some(active) = self.active() {
            active.command(command);
        }
    }

    fn start_output_backend(
        &self,
        output: &playback::PlaybackOutput,
    ) -> Result<Box<dyn PlaybackBackend>, String> {
        match output {
            playback::PlaybackOutput::Local | playback::PlaybackOutput::Stream(_) => {
                (self.start_backend)(self.processing_receiver(output))
            }
            playback::PlaybackOutput::Remote(output) => self
                .cast
                .connect(
                    output,
                    self.processing_receiver(&playback::PlaybackOutput::Remote(output.clone())),
                )
                .map(|backend| Box::new(backend) as Box<dyn PlaybackBackend>),
        }
    }
    fn select_output(
        &self,
        selected: playback::PlaybackOutput,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        // A renderer set to play through Rufin plays the engine's own stream.
        let live_route = live_route_of(&selected).filter(|_| {
            matches!(&selected, playback::PlaybackOutput::Remote(output)
                if self.settings.load().ui.cast_live_renderers.contains(&output.id))
        });
        let current = self.output.lock().clone();
        if current == selected
            || live_route
                .as_deref()
                .is_some_and(|stream| current.stream_device() == Some(stream))
        {
            return Ok(());
        }
        let live = match (&selected, &live_route) {
            (playback::PlaybackOutput::Remote(output), Some(_)) => {
                Some(self.cast.live_renderer(output)?)
            }
            _ => None,
        };
        let selected = match &live {
            Some(live) => playback::PlaybackOutput::Stream(live.output().clone()),
            None => selected,
        };
        if self.rufin.lock().is_some() {
            self.leave_rufin(cancelled.clone())?;
            if selected.is_local() {
                self.equalizer_output_changed(
                    self.settings.load().ui.playback.audio_output.as_deref(),
                );
                return Ok(());
            }
        }
        if matches!(&selected, playback::PlaybackOutput::Remote(output) if output.protocol == playback::RemoteOutputProtocol::RufinConnect)
        {
            // The Plex player's queue comes back here first, and goes on from here.
            if self.plex.lock().is_some() {
                self.leave_plex(cancelled.clone())?;
            }
            self.select_rufin(selected, cancelled)?;
            self.equalizer_output_changed(self.settings.load().ui.playback.audio_output.as_deref());
            return Ok(());
        }
        if matches!(&selected, playback::PlaybackOutput::Remote(output) if output.protocol == playback::RemoteOutputProtocol::PlexCompanion)
        {
            self.select_plex(selected, cancelled)?;
            self.equalizer_output_changed(self.settings.load().ui.playback.audio_output.as_deref());
            return Ok(());
        }
        if self.plex.lock().is_some() {
            self.leave_plex(cancelled)?;
            if selected.is_local() {
                self.equalizer_output_changed(
                    self.settings.load().ui.playback.audio_output.as_deref(),
                );
                return Ok(());
            }
        }
        let active = self
            .active()
            .ok_or_else(|| "Playback is unavailable".to_string())?;
        let backend = self.start_output_backend(&selected)?;
        active
            .replace_backend(selected.clone(), backend)
            .map_err(string_error)?;
        *self.output.lock() = selected;
        // The renderer left, if one played the stream, stops; the one chosen starts on it.
        let left = std::mem::replace(&mut *self.live_renderer.lock(), live);
        drop(left);
        if let Some(live) = &*self.live_renderer.lock()
            && let Err(error) = live.restart()
        {
            warn!(%error, "the renderer did not start the stream");
        }
        self.equalizer_output_changed(self.settings.load().ui.playback.audio_output.as_deref());
        Ok(())
    }

    /// Whether the UPnP renderer `output` plays the engine's own stream (Play through Rufin).
    /// The renderer that plays now goes over to the route chosen.
    pub fn set_live_route(&self, output: playback::RemoteOutput, live: bool) -> Result<(), String> {
        let id = output.id.clone();
        self.settings
            .update(|stored| {
                stored
                    .ui
                    .cast_live_renderers
                    .retain(|renderer| *renderer != id);
                if live {
                    stored.ui.cast_live_renderers.push(id.clone());
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        let id = live_route_of(&playback::PlaybackOutput::Remote(output.clone()));
        let playing = {
            let current = self.output.lock();
            *current == playback::PlaybackOutput::Remote(output.clone())
                || id
                    .as_deref()
                    .is_some_and(|id| current.stream_device() == Some(id))
        };
        if playing {
            self.select_output(
                playback::PlaybackOutput::Remote(output),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )?;
        }
        Ok(())
    }

    /// What the engine was told goes to the renderer that plays its stream: it plays and pauses
    /// with it, and starts the stream again where the user moved, dropping what it holds.
    pub(crate) fn follow_live_renderer(&self, command: &playback::BackendCommand) {
        if self.live_renderer.lock().is_none() {
            return;
        }
        let restart = matches!(
            command,
            playback::BackendCommand::Start { .. } | playback::BackendCommand::Seek { .. }
        );
        let play = matches!(command, playback::BackendCommand::Play { .. });
        let pause = matches!(
            command,
            playback::BackendCommand::Pause { .. } | playback::BackendCommand::FadeOut { .. }
        );
        if !(restart || play || pause) {
            return;
        }
        let Some(owner) = self.this.upgrade() else {
            return;
        };
        // The renderer answers over the network: the player does not wait for it.
        self.runtime.spawn_blocking(move || {
            let live = owner.live_renderer.lock();
            let Some(live) = live.as_ref() else {
                return;
            };
            let result = if restart {
                live.restart()
            } else if play {
                live.play()
            } else {
                live.pause()
            };
            if let Err(error) = result {
                warn!(%error, "the renderer did not follow playback");
            }
        });
    }
    fn clock_sample(&self) -> ClockSample {
        let now = SystemTime::now();
        let unix_seconds = unix_seconds(now);
        ClockSample {
            monotonic_millis: self
                .monotonic_origin
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
            unix_seconds,
            local_period: local_calendar_period(unix_seconds),
        }
    }
}

impl PlaybackOwner {
    pub fn play_selection(&self, request: PlayRequest) {
        if self.play_room(&request) {
            return;
        }
        if self.play_rufin(&request) {
            return;
        }
        if self.play_plex(&request) {
            return;
        }
        let Some(active) = self.active() else {
            return;
        };
        active.post(move |player, sample| {
            if let Err(error) = player.play(request, sample) {
                player.report_error(error.to_string());
            }
        });
    }
    pub fn insert(&self, input: library::MemberSelection, target: QueueReorderTarget) {
        self.insert_load(library::QueueLoad::tracks(input), target);
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    /// Why the stream cache cannot leave out the sources on the local network: none of them
    /// says where its server is there. None when one does.
    pub fn stream_cache_local_refusal(&self) -> Option<String> {
        let settings = self.settings.load();
        let mut sources = settings.sources.configured.iter();
        (!sources.any(|source| source.configuration.knows_local_address()))
            .then(|| localization::tr("You need to configure a local address"))
    }

    /// Whether the device's network is metered, as mobile data is: streams are then asked
    /// for the quality chosen for it.
    pub fn set_metered(&self, metered: bool) {
        let settings = self.settings.load();
        let was = self.settings.metered();
        self.settings.set_metered(metered);
        if was != metered && settings.ui.application.mobile_data_stream_quality.is_some() {
            self.stream_quality_changed(
                settings.ui.stream_quality(was),
                settings.ui.stream_quality(metered),
            );
        } else if settings.ui.stream_cache_ahead(was) != settings.ui.stream_cache_ahead(metered) {
            // The stream cache fetches another number of tracks ahead on this network.
            self.stream_inputs_changed();
        }
        if was != metered {
            // Analysis streams only where the network is not metered.
            self.source.library_analysis_changed();
            self.source.analyze_near_again();
        }
    }

    /// Whether the device runs on battery, which the whole-library analysis may wait out.
    pub fn set_on_battery(&self, on_battery: bool) {
        if self.settings.on_battery() != on_battery {
            self.settings.set_on_battery(on_battery);
            self.source.library_analysis_changed();
        }
    }
    pub fn remove(&self, position: usize) {
        self.send(Command::Remove(position));
    }
    pub fn remove_many(&self, selection: QueueSelection) {
        self.send(Command::RemoveMany(selection));
    }
    pub fn activate(&self, position: usize) {
        self.send(Command::Activate(position));
    }
    pub fn activate_occurrence(&self, id: u64) {
        self.send(Command::ActivateOccurrence(id));
    }
    pub fn move_selection_after_current(&self, selection: QueueSelection) {
        self.send(Command::MoveAfterCurrentSelection(selection));
    }
    pub fn reorder(&self, selection: QueueSelection, target: QueueReorderTarget) {
        self.send(Command::Reorder { selection, target });
    }
    pub fn clear(&self, include_current: bool) {
        self.send(Command::Clear { include_current });
    }
}

impl PlaybackOwner {
    /// The tracks a radio of `seed` plays. A steady tempo is the seed's.
    pub fn candidates(
        &self,
        seed: library::RadioSeed,
        requested: usize,
        cancellation: library::ReadCancellation,
    ) -> impl std::future::Future<Output = Result<Vec<library::TrackKey>, String>> + Send + 'static + use<>
    {
        self.picks(seed, library::SteadyTempo::Seed, requested, cancellation)
    }

    /// Radio and Auto DJ picks for `seed`, near `steady_tempo` where the user keeps a tempo.
    fn picks(
        &self,
        seed: library::RadioSeed,
        steady_tempo: library::SteadyTempo,
        requested: usize,
        cancellation: library::ReadCancellation,
    ) -> impl std::future::Future<Output = Result<Vec<library::TrackKey>, String>> + Send + 'static + use<>
    {
        let catalog = self.catalog.clone();
        let source = Arc::clone(&self.source);
        let selected = source.selected_library();
        async move {
            crate::radio::radio_candidates(
                &catalog,
                source,
                selected,
                seed,
                steady_tempo,
                requested,
                &cancellation,
            )
            .await
        }
    }

    pub fn play_radio(&self, request: RadioPlayRequest) {
        if self.send_room(Command::Radio(request.clone())).is_none() {
            return;
        }
        if self.radio_rufin(&request) {
            return;
        }
        if self.radio_plex(&request) {
            return;
        }
        self.send(Command::Radio(request));
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    pub fn play_pause(&self) {
        self.send(Command::PlayPause)
    }
    pub fn play(&self) {
        self.send(Command::Play)
    }
    /// Pauses this device alone, as the system does for a call: a room it follows plays on.
    pub fn pause_here(&self) {
        if self.room().is_some() {
            self.own(Command::Pause);
        } else {
            self.pause();
        }
    }
    pub fn pause(&self) {
        self.send(Command::Pause)
    }
    pub fn stop(&self) {
        self.send(Command::Stop)
    }
    pub fn next(&self) {
        self.send(Command::Next)
    }
    pub fn previous(&self) {
        self.send(Command::Previous)
    }
    pub fn seek_seconds(&self, seconds: u32) {
        self.seek_millis(u64::from(seconds) * 1000)
    }
    pub fn seek_millis(&self, millis: u64) {
        self.send(Command::Seek(millis))
    }
    /// Moves the position by `millis` from where playback is now, within the track.
    pub fn seek_by(&self, millis: i64) {
        let Some(projection) = self.current_projection() else {
            return;
        };
        let transport = &projection.view.transport;
        if transport.current.is_none() || transport.duration_millis == 0 {
            return;
        }
        let now = self.observed(Some(&projection));
        self.seek_millis(
            now.position_ms
                .saturating_add_signed(millis)
                .min(now.duration_ms),
        );
    }
    pub fn set_volume(&self, volume: f64) {
        self.send(Command::SetVolume(volume))
    }
    pub fn persist_volume(&self, volume: f64) {
        self.send(Command::PersistVolume(volume))
    }
    /// Moves the volume by `change` of its range from what the player shows, as a volume key
    /// does: a muted player sounds again, and this device keeps the new volume.
    pub fn adjust_volume(&self, change: f64) {
        if let Some(view) = self.updates.current() {
            let volume = (view.controls.volume + change).clamp(0.0, 1.0);
            self.set_volume(volume);
            if self.playback_output().is_local() {
                self.persist_volume(volume);
            }
        }
    }
    pub fn set_muted(&self, muted: bool) {
        self.send(Command::SetMuted(muted))
    }
    /// Mutes or unmutes from what the player shows, and says which it asked for.
    pub fn toggle_mute(&self) -> Option<bool> {
        let muted = !self.updates.current()?.controls.muted;
        self.set_muted(muted);
        Some(muted)
    }
    pub fn set_shuffle(&self, enabled: bool) {
        // A room's modes are the room's: this device keeps its own for after.
        if self.room().is_none()
            && let Err(error) = self.settings.edit(|stored| {
                stored.ui.shuffle_enabled = enabled;
                Ok(())
            })
        {
            warn!(%error, "could not save shuffle setting");
        }
        self.send(Command::SetShuffle {
            enabled,
            seed: random_u64(),
        })
    }
    /// Turns shuffle the other way from what the player shows.
    pub fn toggle_shuffle(&self) {
        if let Some(view) = self.updates.current() {
            self.set_shuffle(!view.controls.shuffle_enabled);
        }
    }
    /// Moves on from the repeat mode the player shows, wherever it plays.
    pub fn cycle_repeat(&self) {
        let shown = (self.updates.current()).map(|view| view.controls.repeat_mode);
        self.set_repeat(next_repeat(
            shown.unwrap_or_else(|| self.settings.load().ui.repeat_mode),
        ));
    }
    pub fn set_repeat(&self, repeat: QueueRepeatMode) {
        if self.room().is_none()
            && let Err(error) = self.settings.edit(|stored| {
                stored.ui.repeat_mode = repeat;
                Ok(())
            })
        {
            warn!(%error, "could not save repeat setting");
        }
        self.send(Command::SetRepeat(repeat))
    }
    pub fn toggle_auto_dj(&self) {
        self.auto_dj(None)
    }
    pub fn set_auto_dj(&self, enabled: bool) {
        self.auto_dj(Some(enabled))
    }
    pub fn set_sleep_timer(&self, request: SleepTimerRequest) {
        self.send(Command::SetSleepTimer(request))
    }
    fn set_visualizer_enabled(&self, enabled: bool) {
        if let Some(active) = self.active() {
            active.post(move |player, sample| {
                let _ = player.handle_command(Command::SetVisualizerEnabled(enabled), sample);
            });
        }
    }
    /// The pictures a seek bar shows of the video that plays, once they are made.
    pub fn video_previews(&self) -> Option<VideoPreviews> {
        self.video_previews.current()
    }
    /// Plays another audio track of the playing file, by its id.
    pub fn set_audio_track(&self, track: String) {
        if let Some(active) = self.active() {
            active.post(move |player, sample| {
                let _ = player.handle_command(Command::SetAudioTrack(track), sample);
            });
        }
    }
    /// Plays a subtitle track of the playing file, by its id, or none.
    pub fn set_subtitle_track(&self, track: Option<String>) {
        if let Some(active) = self.active() {
            active.post(move |player, sample| {
                let _ = player.handle_command(Command::SetSubtitleTrack(track), sample);
            });
        }
    }
    /// Whether a picture shows somewhere on this device.
    pub fn set_picture_enabled(&self, enabled: bool) {
        if let Some(active) = self.active() {
            active.post(move |player, sample| {
                let _ = player.handle_command(Command::SetPictureEnabled(enabled), sample);
            });
        }
    }
}

impl PlaybackOwner {
    pub fn available_audio_outputs(&self) -> Vec<playback::AudioOutput> {
        (self.audio_outputs)()
    }
    pub fn available_cast_networks(&self) -> Vec<playback::CastNetwork> {
        self.cast.available_networks().unwrap_or_default()
    }
    pub fn playback_output(&self) -> playback::PlaybackOutput {
        self.output.lock().clone()
    }
    pub fn discover_remote_outputs(&self) -> Result<Vec<playback::RemoteOutput>, String> {
        let mut outputs = self.cast.discover().unwrap_or_else(|error| {
            debug!(%error, "generic receiver discovery unavailable");
            Vec::new()
        });
        outputs.extend(self.discover_rufin());
        match self.discover_plex() {
            Ok(plex) => outputs.extend(plex),
            Err(error) if !outputs.is_empty() => {
                debug!(%error, "Plex receiver discovery unavailable")
            }
            Err(error) => return Err(error),
        }
        Ok(outputs)
    }
    pub fn select_playback_output(
        &self,
        output: playback::PlaybackOutput,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        self.select_output(output, cancelled)
    }
    pub fn shutdown(&self) {
        if let Some(receiver) = self.rufin.lock().take() {
            receiver.cancel();
        }
        if let Some(plex) = self.plex.lock().take() {
            plex.cancel();
        }
        if let Some(active) = self.active() {
            let _ = active.shutdown();
        }
        let (reply, done) = std::sync::mpsc::sync_channel(0);
        if self
            .store_sender
            .try_send(PlaybackStoreWork::Flush(reply))
            .is_ok()
        {
            let _ = done.recv();
        }
        self.take_active();
    }
}

/// Opens a playable from the first usable of its download, its mapped file and its own local
/// file, then its source's remote file or server stream. A local copy is usable when it is a
/// regular file with the size it should have; one that cannot be looked at is skipped. A
/// managed download gone from its folder or the wrong size is forgotten, so its rules download
/// it again. A local track with no usable copy is unavailable.
pub(crate) async fn prepare_stream<F>(
    playable: &library::Playable,
    request: StreamRequest,
    local: Option<&sources::SourceConfiguration>,
    downloads: Option<&crate::downloads::Downloads>,
    source: impl FnOnce(sources::SourceId) -> F + Send,
) -> Result<audio_processing::ResolvedStream, playback::BackendFailure>
where
    F: std::future::Future<Output = Result<Arc<sources::Source>, String>> + Send,
{
    let failure = playback::BackendFailure::new;
    let unavailable = || {
        let kind = playback::FailureKind::UnavailableMedia;
        playback::BackendFailure::with_kind(kind, kind.summary())
    };
    let unreachable = || {
        let kind = playback::FailureKind::Connection;
        playback::BackendFailure::with_kind(kind, kind.summary())
    };
    // Only playback opens a radio station, which has no end to read to.
    if library::station_stream(&request.media_uri).is_some() {
        return Err(unavailable());
    }
    // A room's song this library has no copy of.
    if request.media_uri.starts_with("rufin-room:") {
        return Err(unavailable());
    }
    let granted_uri = |uri: &str| {
        let path = library::file_media_path(uri)?;
        let (_, access) = local?.local_file_location(&path)?;
        url::Url::from_file_path(access).ok().map(String::from)
    };
    let granted = |uri: String| granted_uri(&uri).unwrap_or(uri);
    let cue = library::cue_media_parts(&request.media_uri);
    let file_uri = cue
        .as_ref()
        .map_or(request.media_uri.as_str(), |(_, uri, _, _)| uri);
    let granted_file = granted_uri(file_uri);
    let file_uri = granted_file.as_deref().unwrap_or(file_uri);
    let local_media =
        url::Url::parse(file_uri).is_ok_and(|uri| matches!(uri.scheme(), "file" | "content"));
    // A copy the stream cache keeps plays when it is the track's own audio or what the
    // stream would be now; an encoding kept for another quality is passed over.
    let streamed = library::media_encoding_key(playable.stream_encoding(request.quality));
    let download = playable
        .download
        .clone()
        .filter(|download| {
            (download.cached.as_deref()).is_none_or(|kept| kept == "original" || kept == streamed)
        })
        .map(|download| library::PlayableDownload {
            uri: granted(download.uri),
            ..download
        });
    let own = playable
        .local_uri()
        .map(granted)
        .or_else(|| local_media.then(|| file_uri.to_owned()));
    let candidates = Candidates {
        download: download.clone(),
        mapped: playable.mapped.clone(),
        own,
        failed: request.failed_local.clone(),
    };
    let (chosen, broken) = tokio::task::spawn_blocking(move || candidates.choose())
        .await
        .map_err(|error| failure(error.to_string()))?;
    if let (Some(broken), Some(downloads)) = (broken, downloads) {
        warn!(media_uri = %playable.media_uri, "forgetting a download that is gone or the wrong size");
        downloads.forget(playable.media_uri.clone(), broken);
    }
    let from_download = chosen
        .as_ref()
        .zip(download.as_ref())
        .is_some_and(|(chosen, download)| *chosen == download.uri);
    let cached = from_download && download.as_ref().is_some_and(|copy| copy.cached.is_some());
    // Downloads names its owned file using the actual transcoded extension.
    // Mapped and original files still use their parsed source format.
    let content_type = match &chosen {
        Some(uri) if from_download => {
            let path = if uri.starts_with("content:") {
                let uri = uri.clone();
                Some(
                    tokio::task::spawn_blocking(move || sources::stat_document(&uri))
                        .await
                        .map_err(|error| failure(error.to_string()))?
                        .map_err(|error| failure(error.to_string()))?
                        .name
                        .into(),
                )
            } else {
                library::file_media_path(uri)
            };
            path.and_then(|path: std::path::PathBuf| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .and_then(audio_mime)
            })
        }
        _ => None,
    };
    // A local track has nothing else to play from.
    if chosen.is_none() && (local_media || playable.source_kind.as_deref() == Some("local")) {
        return Err(unavailable());
    }
    if let Some((start, end)) = playable
        .window
        .filter(|_| chosen.is_some() || cue.is_some())
    {
        return Ok(direct_stream(
            chosen.unwrap_or_else(|| file_uri.to_owned()),
            playable.format.as_deref(),
        )
        .await
        .map_err(failure)?
        .with_content_type(content_type)
        .with_cached(cached)
        .with_window(start, end));
    }
    if let Some(uri) = chosen.or_else(|| library::normalize_direct_media_uri(file_uri)) {
        // A copy's rate is what its size comes to over the track.
        let bitrate = download
            .as_ref()
            .filter(|_| from_download && playable.duration_millis > 0)
            .and_then(|copy| copy.size)
            .and_then(|size| u32::try_from(size * 8 / playable.duration_millis).ok());
        return Ok(direct_stream(uri, playable.format.as_deref())
            .await
            .map_err(failure)?
            .with_content_type(content_type)
            .with_cached(cached)
            .with_bitrate(bitrate));
    }
    let source_id = playable
        .source_id
        .clone()
        .ok_or_else(|| failure(crate::source::source_access_unavailable()))?;
    let source = source(source_id).await.map_err(failure)?;
    let encoding = playable.stream_encoding(request.quality);
    let stream = source
        .stream(playable, request)
        .await
        .map_err(|error| match error {
            sources::SourceError::NotFound => unavailable(),
            sources::SourceError::Network(_) => unreachable(),
            error => failure(error.to_string()),
        })?;
    let bitrate = encoding
        .filter(|_| stream.transcoded())
        .and_then(|encoding| encoding.bitrate_kbps);
    Ok(stream.with_bitrate(bitrate))
}

/// A playable's local copies in the order playback tries them.
struct Candidates {
    download: Option<library::PlayableDownload>,
    mapped: Option<library::MappedFile>,
    own: Option<String>,
    /// The copy that failed to open or decode: it and the ones before it are passed over.
    failed: Option<String>,
}

impl Candidates {
    /// The first usable copy, and the path of a managed download that is gone from its folder
    /// or the wrong size. This blocks on the file system or the document provider.
    fn choose(self) -> (Option<String>, Option<String>) {
        let mut passed = self.failed.is_some();
        let mut broken = None;
        let mut pass = |uri: &str| {
            let skip = passed;
            if self.failed.as_deref() == Some(uri) {
                passed = false;
            }
            skip
        };
        if let Some(download) = &self.download
            && !pass(&download.uri)
        {
            match look(&download.uri, download.size) {
                Found::Usable => return (Some(download.uri.clone()), None),
                // A folder that is gone (an unmounted drive) keeps its downloads.
                Found::Missing if download.managed && folder_present(download) => {
                    broken = Some(download.uri.clone());
                }
                Found::Missing | Found::Unusable => {}
            }
        }
        if let Some(uri) = self
            .mapped
            .as_ref()
            .and_then(library::MappedFile::locate_playable)
            .map(|location| match location {
                library::LocalMediaLocation::File(path) => url::Url::from_file_path(path)
                    .map(String::from)
                    .unwrap_or_default(),
                library::LocalMediaLocation::Document(uri) => uri,
            })
            && !pass(&uri)
        {
            return (Some(uri), broken);
        }
        if let Some(uri) = &self.own
            && !pass(uri)
            && look(uri, None) == Found::Usable
        {
            return (Some(uri.clone()), broken);
        }
        (None, broken)
    }
}

#[derive(Debug, PartialEq)]
enum Found {
    Usable,
    /// Not there, or not the size it should be.
    Missing,
    /// Not a regular file, or it could not be looked at.
    Unusable,
}

/// Whether the folder a download was saved under is there.
fn folder_present(download: &library::PlayableDownload) -> bool {
    match download.root.as_deref() {
        Some(root) if root.starts_with("content:") => {
            sources::stat_document(root).is_ok_and(|entry| entry.directory)
        }
        Some(root) => std::path::Path::new(root).is_dir(),
        None => library::file_media_path(&download.uri)
            .and_then(|path| path.parent().map(std::path::Path::is_dir))
            .unwrap_or(false),
    }
}

fn look(uri: &str, size: Option<u64>) -> Found {
    let (file, actual) = if url::Url::parse(uri).is_ok_and(|uri| uri.scheme() == "content") {
        match sources::stat_document(uri) {
            Ok(entry) => (!entry.directory, entry.size),
            Err(sources::SourceError::NotFound) => return Found::Missing,
            Err(_) => return Found::Unusable,
        }
    } else {
        let Some(path) = library::file_media_path(uri) else {
            return Found::Unusable;
        };
        match std::fs::metadata(path) {
            Ok(metadata) => (metadata.is_file(), Some(metadata.len())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
            Err(_) => return Found::Unusable,
        }
    };
    if !file {
        Found::Unusable
    } else if size.is_some_and(|size| actual.is_some_and(|actual| actual != size)) {
        Found::Missing
    } else {
        Found::Usable
    }
}

async fn direct_stream(
    uri: String,
    format: Option<&str>,
) -> Result<audio_processing::ResolvedStream, String> {
    if library::document_media_id(&uri).is_some() {
        return Err(sources::SourceError::NotFound.to_string());
    }
    if url::Url::parse(&uri).is_ok_and(|uri| uri.scheme() == "content") {
        sources::resolve_document_stream(&uri, format)
            .await
            .map_err(string_error)
    } else {
        Ok(audio_processing::ResolvedStream::new(uri))
    }
}

/// What analysis holds of the sound of a playable's audio.
async fn measured_sound(catalog: &Catalog, playable: &library::Playable) -> Option<joins::Sound> {
    let stored = catalog.playing_analysis(playable.audio_hash?).await;
    joins::Sound::measured(&stored.ok()??)
}

/// The gains a playable carries, as the backend takes them.
pub(crate) fn track_loudness(playable: &library::Playable) -> playback::TrackLoudness {
    playback::TrackLoudness {
        track: playable.gains.track_loudness().map(Box::new),
        album: playable.gains.album_loudness().map(Box::new),
    }
}

fn prepare_media_stream(
    stream: audio_processing::ResolvedStream,
    loudness: playback::TrackLoudness,
    occurrence: Arc<playback::QueueRow>,
) -> PreparedStream {
    let content_type = occurrence
        .track
        .metadata
        .source_format
        .as_deref()
        .and_then(audio_mime);
    PreparedStream::new(stream, Some(loudness)).with_row(occurrence, content_type)
}

pub(crate) fn audio_mime(source_format: &str) -> Option<String> {
    let mime = match source_format.trim().to_ascii_lowercase().as_str() {
        "mp3" | "mp2" | "mpeg" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "mp4" => "audio/mp4",
        "aac" => "audio/aac",
        "opus" => "audio/ogg; codecs=opus",
        "vorbis" => "audio/ogg; codecs=vorbis",
        "ogg" | "oga" => "audio/ogg",
        "wav" | "wave" => "audio/wav",
        "webm" => "audio/webm",
        _ => return None,
    };
    Some(mime.to_string())
}

const fn next_repeat(value: QueueRepeatMode) -> QueueRepeatMode {
    match value {
        QueueRepeatMode::Off => QueueRepeatMode::All,
        QueueRepeatMode::All => QueueRepeatMode::One,
        QueueRepeatMode::One => QueueRepeatMode::Off,
    }
}
pub(crate) fn random_u64() -> u64 {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes)
        .map(|()| u64::from_le_bytes(bytes))
        .unwrap_or_else(|_| unix_seconds(SystemTime::now()) as u64)
}
fn random_identity() -> String {
    format!("{:016x}{:016x}", random_u64(), random_u64())
}
fn unix_seconds(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or_default()
}
fn local_calendar_period(unix_seconds: i64) -> String {
    crate::local_time::at(unix_seconds)
        .or_else(|| glib::DateTime::from_unix_utc(unix_seconds).ok())
        .and_then(|date| date.format("%Y-%m").ok())
        .map(|period| period.to_string())
        .unwrap_or_else(|| "1970-01".to_string())
}
fn empty_clock_sample() -> ClockSample {
    ClockSample {
        monotonic_millis: 0,
        unix_seconds: 0,
        local_period: "1970-01".to_string(),
    }
}
/// How many runs whose start report did not reach their server are remembered.
const UNREPORTED_RUNS: usize = 256;

/// What the report task sends to servers, in the order it happened.
enum ServerWork {
    /// A live playback report.
    Report(sources::SourceId, playback::SourceReportFact),
    /// Rufin recorded a qualified listen of a server's track that started at `started_at`.
    Played {
        source_id: sources::SourceId,
        media_uri: String,
        started_at: i64,
        listen: library::ListenKey,
    },
}

fn external_source_reporting_enabled(private_mode: bool) -> bool {
    !private_mode
}

#[cfg(test)]
mod tests {
    use super::{external_source_reporting_enabled, prepare_media_stream};

    fn test_media(source_format: &str) -> playback::TrackReference {
        playback::TrackReference {
            media_uri: library::source_entity_uri(
                &library::SourceId::new("source"),
                "track",
                "track",
            ),
            artwork_binding: None,
            metadata: library::TrackMetadata {
                audio_properties: Default::default(),
                title: "Track".to_string(),
                artist: "Artist".to_string(),
                album: "Album".to_string(),
                album_display_artist: None,
                duration_millis: 180_000,
                disc_number: 0,
                track_number: 0,
                year: None,
                release_date: None,
                source_format: Some(source_format.to_string()),
                musicbrainz_recording_id: None,
                musicbrainz_release_track_id: None,
                musicbrainz_album_id: None,
                musicbrainz_release_group_id: None,
                primary_artist_musicbrainz_id: None,
                ..Default::default()
            },
        }
    }

    fn test_occurrence(source_format: &str) -> playback::QueueRow {
        playback::QueueRow {
            occurrence_id: None,
            position: 0,
            provenance: playback::QueueProvenance::Manual,
            track: {
                let reference = test_media(source_format);
                library::TrackView {
                    track_key: library::TrackKey::from_raw(1),
                    source_key: None,
                    source_id: None,
                    object_id: None,
                    media_uri: reference.media_uri,
                    metadata: reference.metadata,
                    artwork_binding: reference.artwork_binding,
                    state: Default::default(),
                    access: Default::default(),
                    links: Default::default(),
                }
            },
        }
    }

    #[test]
    fn private_mode_gates_only_external_source_reporting() {
        assert!(external_source_reporting_enabled(false));
        assert!(!external_source_reporting_enabled(true));
    }

    #[test]
    fn prepared_original_stream_keeps_cast_format() {
        let prepared = prepare_media_stream(
            audio_processing::ResolvedStream::new("https://provider.example/stream?id=track"),
            playback::TrackLoudness::default(),
            test_occurrence("flac").into(),
        );

        assert_eq!(prepared.content_type.as_deref(), Some("audio/flac"));
    }

    #[test]
    fn provider_transcode_is_published_as_mpeg() {
        let prepared = prepare_media_stream(
            audio_processing::ResolvedStream::new("https://provider.example/stream?id=track")
                .with_content_type(Some("audio/mpeg".to_string())),
            playback::TrackLoudness::default(),
            test_occurrence("flac").into(),
        );

        assert_eq!(prepared.content_type.as_deref(), Some("audio/mpeg"));
    }

    #[tokio::test]
    async fn downloaded_transcode_keeps_its_actual_format_and_canonical_occurrence() {
        let folder = tempfile::tempdir().unwrap();
        let catalog = library::Catalog::open(folder.path().join("library.sqlite3"))
            .await
            .unwrap();
        let occurrence = test_occurrence("flac");
        catalog
            .queue_entries(
                library::QueueLoad::items(vec![(
                    occurrence.track.clone().into(),
                    library::QueueProvenance::Manual,
                )]),
                None,
            )
            .await
            .unwrap();
        let path = folder.path().join("track.opus");
        std::fs::write(&path, b"downloaded audio").unwrap();
        let uri = url::Url::from_file_path(&path).unwrap().to_string();
        catalog
            .save_download(&library::DownloadFile {
                media_uri: occurrence.track.media_uri.clone(),
                encoding: "mp3".into(),
                path: uri.clone(),
                storage_root: folder.path().to_string_lossy().into_owned(),
                relative_path: "track.opus".into(),
                managed: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let key = catalog
            .track_keys(
                std::slice::from_ref(&occurrence.track.media_uri),
                &library::ReadCancellation::new(),
            )
            .await
            .unwrap()[0];
        let playable = catalog.playable(key).await.unwrap().unwrap();
        let stream = super::prepare_stream(
            &playable,
            playback::StreamRequest::new(
                occurrence.track.media_uri.clone(),
                playback::AudioQuality::Original,
            ),
            None,
            None,
            |_| async { panic!("a completed download must resolve without contacting its source") },
        )
        .await
        .unwrap();
        let canonical = occurrence.track.media_uri.clone();
        let prepared = prepare_media_stream(
            stream,
            playback::TrackLoudness::default(),
            occurrence.into(),
        );
        assert_eq!(prepared.uri(), uri);
        assert_eq!(
            prepared.content_type.as_deref(),
            Some("audio/ogg; codecs=opus")
        );
        assert_eq!(prepared.row.as_ref().unwrap().track.media_uri, canonical);
    }

    #[test]
    fn a_download_is_forgotten_only_when_its_folder_is_there() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("downloads");
        std::fs::create_dir(&root).unwrap();
        let uri = url::Url::from_file_path(root.join("track.flac"))
            .unwrap()
            .to_string();
        let candidates = || super::Candidates {
            download: Some(library::PlayableDownload {
                uri: uri.clone(),
                size: Some(16),
                managed: true,
                root: Some(root.to_string_lossy().into_owned()),
                cached: None,
            }),
            mapped: None,
            own: None,
            failed: None,
        };
        assert_eq!(candidates().choose(), (None, Some(uri.clone())));
        // An unmounted drive: the folder is gone, and so is no download.
        std::fs::rename(&root, folder.path().join("unmounted")).unwrap();
        assert_eq!(candidates().choose(), (None, None));
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Error))]
#[cfg_attr(feature = "bindings", uniffi(flat_error))]
#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error("{0}")]
    Message(String),
}

#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PreparedQueuePage {
    pub revision: u64,
    pub rows: Vec<Arc<library::QueueRow>>,
    pub total: u64,
    pub window_offset: u64,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    pub async fn selection(
        self: Arc<Self>,
    ) -> Result<Arc<library::MemberSelection>, PlaybackError> {
        let runtime = self.runtime.clone();
        runtime
            .spawn(async move {
                let entries = self.queue_entries().await.map_err(PlaybackError::Message)?;
                Ok(Arc::new(library::MemberSelection::Keys {
                    source: None,
                    keys: entries
                        .iter()
                        .map(|entry| entry.track_key)
                        .collect::<Vec<_>>()
                        .into(),
                }))
            })
            .await
            .map_err(|error| PlaybackError::Message(error.to_string()))?
    }

    pub async fn queue_page(
        self: Arc<Self>,
        offset: u64,
        limit: u32,
        filter: String,
    ) -> Result<PreparedQueuePage, PlaybackError> {
        let runtime = self.runtime.clone();
        tokio_util::task::AbortOnDropHandle::new(runtime.spawn(async move {
            let revision = self.updates.current().map_or(0, |view| view.queue.revision);
            let page = self
                .receiver_queue_page(offset, limit, filter)
                .await
                .map_err(PlaybackError::Message)?;
            Ok(PreparedQueuePage {
                revision,
                rows: page.rows,
                total: page.total,
                window_offset: page.window_offset,
            })
        }))
        .await
        .map_err(|error| PlaybackError::Message(error.to_string()))?
    }

    pub async fn remote_outputs(
        self: Arc<Self>,
    ) -> Result<Vec<playback::RemoteOutput>, PlaybackError> {
        let runtime = self.runtime.clone();
        runtime
            .spawn_blocking(move || {
                self.discover_remote_outputs()
                    .map_err(PlaybackError::Message)
            })
            .await
            .map_err(|error| PlaybackError::Message(error.to_string()))?
    }

    /// Play through Rufin, for the UPnP renderer `output`: see `set_live_route`.
    pub async fn choose_live_route(
        self: Arc<Self>,
        output: playback::RemoteOutput,
        live: bool,
    ) -> Result<(), PlaybackError> {
        let runtime = self.runtime.clone();
        runtime
            .spawn_blocking(move || {
                self.set_live_route(output, live)
                    .map_err(PlaybackError::Message)
            })
            .await
            .map_err(|error| PlaybackError::Message(error.to_string()))?
    }

    /// The renderers added by address, as this device last reached them.
    pub fn added_renderers(&self) -> Vec<playback::AddedRenderer> {
        self.cast.added_renderers()
    }

    /// Asks the renderer at `entry` from this device, as the Add renderer dialog does.
    pub async fn check_renderer(self: Arc<Self>, entry: String) -> playback::AddedRenderer {
        let runtime = self.runtime.clone();
        runtime
            .spawn_blocking(move || self.cast.check_renderer(&entry))
            .await
            .unwrap_or_else(|error| playback::AddedRenderer {
                entry: String::new(),
                output: None,
                error: Some(error.to_string()),
            })
    }

    /// Whether the UPnP renderer `output` is set to play through Rufin.
    pub fn plays_live_route(&self, output: playback::RemoteOutput) -> bool {
        self.settings
            .load()
            .ui
            .cast_live_renderers
            .contains(&output.id)
    }

    pub async fn choose_output(
        self: Arc<Self>,
        output: playback::PlaybackOutput,
    ) -> Result<(), PlaybackError> {
        let runtime = self.runtime.clone();
        runtime
            .spawn_blocking(move || {
                self.select_playback_output(
                    output,
                    Arc::new(std::sync::atomic::AtomicBool::new(false)),
                )
                .map_err(PlaybackError::Message)
            })
            .await
            .map_err(|error| PlaybackError::Message(error.to_string()))?
    }
}

/// A view that draws the visualizer's levels; the engine stops measuring when the last goes.
pub struct VisualizerObserver {
    owner: std::sync::Weak<PlaybackOwner>,
}

impl Drop for VisualizerObserver {
    fn drop(&mut self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut observers = owner.visualizer_observers.lock();
        *observers = observers.saturating_sub(1);
        if *observers == 0 {
            owner.set_visualizer_enabled(false);
        }
    }
}

/// The stream id a UPnP renderer's live route plays, for a renderer output.
fn live_route_of(output: &playback::PlaybackOutput) -> Option<String> {
    match output {
        playback::PlaybackOutput::Remote(remote)
            if remote.protocol == playback::RemoteOutputProtocol::Upnp =>
        {
            Some(format!(
                "{}renderer:{}",
                playback::STREAM_OUTPUT_PREFIX,
                remote.id
            ))
        }
        _ => None,
    }
}

/// The visualizer's levels, for the views that draw them in Rust.
impl PlaybackOwner {
    /// The levels the engine measures, the latest first, while a view observes them.
    pub fn visualizer_frames(&self) -> tokio::sync::watch::Receiver<Arc<VisualizerPublication>> {
        self.visualizer.subscribe()
    }
    /// Keeps the engine measuring levels for one more view while the observer lives.
    pub fn observe_visualizer(&self) -> VisualizerObserver {
        let mut observers = self.visualizer_observers.lock();
        *observers += 1;
        if *observers == 1 {
            self.set_visualizer_enabled(true);
        }
        VisualizerObserver {
            owner: self.this.clone(),
        }
    }
}
