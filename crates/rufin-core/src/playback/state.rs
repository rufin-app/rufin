use super::{
    PlaybackOwner,
    actor::{PlaybackError, WeakPlayback},
    joins::{self, Sound},
    queue::{OccurrenceId, Sequence, SequenceError},
    sleep_timer::{SleepTimer, SleepTimerDue, SleepTimerRequest},
};
use crate::playback::{QueueReorderTarget, QueueSelection};
use playback::{
    BackendFailure, ControlsView, CurrentMedia, CurrentMediaId, FailureKind, PlaybackBackend,
    PlaybackNotice, PlaybackProjection, PlaybackView, PositionDiscontinuity, SourceReportFact,
    SourceReportPhase, TransportStatus, TransportView,
};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};
use tokio::task::JoinHandle;

use crate::playback::QueuePlacement;
use playback::{
    BackendCommand, BackendEvent, BackendState, NextTransition, PlaybackOutput, PlaybackSettings,
    PreparedNext, PreparedStream, QueueProvenance, QueueRepeatMode, QueueRow, RunEndReason, RunId,
    StreamRequest, TrackLoudness, manual_end_is_skip, qualified_play_threshold_millis,
};

/// The listen of a run another device continues: that device carries it on, so one play
/// across devices is one listen.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ContinuedListen {
    pub(crate) play_id: String,
    pub(crate) started_at: i64,
    pub(crate) local_period: String,
    pub(crate) audible_millis: u64,
    pub(crate) qualified: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClockSample {
    pub monotonic_millis: u64,
    pub unix_seconds: i64,
    pub local_period: String,
}

/// A receiver observation, applied without issuing transport commands or reporting
/// another player's listen as Rufin activity. Queue metadata remains windowed.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalPlayback {
    pub queue: Option<library::QueueRestore>,
    pub queue_total: usize,
    pub queue_offset: usize,
    pub status: TransportStatus,
    pub position_millis: Option<u64>,
    pub duration_millis: u64,
    pub volume: f64,
    pub muted: bool,
    pub repeat: QueueRepeatMode,
    pub shuffle: bool,
    /// The rate its playhead moves at.
    pub rate: f64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoDjRequest {
    pub seed_run: Option<RunId>,
    pub seed_media_uri: String,
    /// The track the refill is picked for: the last one the user queued, not Auto DJ's own.
    pub anchor_media_uri: String,
    pub requested_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Radio(crate::playback::RadioPlayRequest),
    OperationFailed(String),
    /// Text a server's session sent for this device's user.
    ServerMessage(String),
    /// The owner checks an output for bit-perfect playback, playing as these options say: the
    /// player plays a quiet tone through it in place of what played. What the check learns is
    /// saved once the tone ends; `turn_on` turns bit-perfect playback on for it then.
    CheckOutput {
        options: playback::BitPerfectOptions,
        turn_on: bool,
    },
    ObserveExternal {
        output: PlaybackOutput,
        observation: ExternalPlayback,
    },
    ApplyQueue(crate::playback::PlayRequest),
    Activate(usize),
    ActivateOccurrence(u64),
    Remove(usize),
    RemoveMany(QueueSelection),
    Reorder {
        selection: QueueSelection,
        target: crate::playback::QueueReorderTarget,
    },
    Insert {
        input: library::QueueLoad,
        target: crate::playback::QueueReorderTarget,
    },
    MoveAfterCurrentSelection(QueueSelection),
    Clear {
        include_current: bool,
    },
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    Seek(u64),
    SetVolume(f64),
    SetMuted(bool),
    PersistVolume(f64),
    SetRepeat(QueueRepeatMode),
    SetShuffle {
        enabled: bool,
        seed: u64,
    },
    SetAutoDj {
        enabled: bool,
        refill_threshold: usize,
    },
    UpdateSettings(PlaybackSettings),
    SetVisualizerEnabled(bool),
    SetPictureEnabled(bool),
    /// The playing file plays this audio track.
    SetAudioTrack(String),
    /// The playing file plays this subtitle track, or none.
    SetSubtitleTrack(Option<String>),
    StreamInputsChanged,
    ResolveCurrentAgain(String),
    SetSleepTimer(SleepTimerRequest),
    /// A room leads this player, with the modes it plays by, or lets it go. While it leads,
    /// a song this player cannot play waits for the room to move on, the queue it mirrors
    /// is not saved and the modes it shows are the room's.
    Follow(Option<crate::room::Modes>),
}

impl Command {
    pub(super) fn addresses_occurrence(&self) -> bool {
        matches!(
            self,
            Self::ActivateOccurrence(_)
                | Self::MoveAfterCurrentSelection(QueueSelection::Occurrences(_))
                | Self::RemoveMany(QueueSelection::Occurrences(_))
                | Self::Reorder {
                    selection: QueueSelection::Occurrences(_),
                    ..
                }
                | Self::Reorder {
                    target: QueueReorderTarget::BeforeOccurrence(_)
                        | QueueReorderTarget::AfterOccurrence(_),
                    ..
                }
                | Self::Insert {
                    target: QueueReorderTarget::BeforeOccurrence(_)
                        | QueueReorderTarget::AfterOccurrence(_),
                    ..
                }
        )
    }
}

/// A stream names a new song at its next block, half of one late on average.
const TITLE_DELAY_MILLIS: i64 = 330;

/// A song of a station whose feed tells when its songs begin.
#[derive(Clone, Debug)]
struct SongClock {
    title: String,
    artists: Vec<String>,
    /// The other names the feed gives the title, and the song's artists.
    also_titled: Vec<String>,
    also_credited: Vec<String>,
    duration_millis: u64,
    /// When the station began it, on the clock of [`ClockSample::monotonic_millis`].
    began_millis: i64,
}

#[derive(Clone, Debug)]
struct RunContext {
    id: RunId,
    play_id: String,
    row: Arc<QueueRow>,
    status: TransportStatus,
    duration_millis: u64,
    audible_millis: u64,
    started_at_unix_seconds: Option<i64>,
    local_period: Option<String>,
    last_monotonic_millis: Option<u64>,
    position_observed_at_millis: u64,
    qualified: bool,
    desired_playing: bool,
    resolved_stream: Option<PreparedStream>,
    /// What analysis measured of the stream's sound.
    sound: Option<Sound>,
    /// The run follows a track of its own album in the queue: it starts where its file
    /// does, with the pause the album has there.
    continues_album: bool,
    backend_loaded: bool,
    /// The loaded run waits with the held output given back: it holds it again as it plays.
    output_released: bool,
    seekable: bool,
    /// A radio station: it has no end, no place to seek to, and no listen of its own.
    live: bool,
    /// What the stream's tags said: the song a station announces, its codec and bitrate.
    stream: playback::StreamInfo,
    /// When the announced song began to be heard: the time, its period, and what of the run
    /// was heard by then.
    song_heard_from: Option<(i64, String, u64)>,
    /// The announced song's cover was found; until then the row shows the station's picture.
    song_cover: bool,
    /// The song that is heard, where the station's feed tells when its songs begin.
    song_clock: Option<SongClock>,
    /// The song the feed says the station has begun, which is heard once the stream names it.
    next_song: Option<SongClock>,
    /// How far what is heard runs behind the station, once that is known: a song change
    /// measures it, and a station heard before tells it on tuning in. Without it nothing
    /// says where in its song the stream is.
    stream_delay_millis: Option<i64>,
    /// When the run began to load its stream and when it was first heard: the stream is
    /// behind its station by what the server sent ahead and by the time between these.
    loading_from_millis: Option<u64>,
    heard_from_millis: Option<u64>,
    /// The run stopped to buffer after it was heard, which put it further behind.
    stalled: bool,
    bitstream: bool,
    verdict: Option<playback::OutputVerdict>,
    held_format: Option<playback::HeldFormat>,
    fixed_volume: bool,
    picture: Option<playback::PictureSize>,
    /// The tracks and chapters of the file that plays.
    tracks: playback::MediaTracks,
    /// A seek was sent; the position that answers it is saved.
    seeking: bool,
    /// The local copy that failed to open or decode; the run tries the next one only once.
    failed_local: Option<String>,
    /// The paired video that failed to open; the run plays its track in its place.
    failed_video: Option<String>,
    /// Another stream of this track is being resolved while this one plays on; it takes over
    /// when it is ready, and a failure leaves this one playing.
    resolving_again: bool,
    /// When and in which period the continued listen started, for the start of this run.
    continued_start: Option<(i64, String)>,
    /// The queue moved on to this run by itself, after a track that ended or one that could
    /// not play. Nobody picked it, so it is passed over quietly when its server is already
    /// said not to answer.
    advanced: bool,
}

impl SongClock {
    /// Whether the line a stream sends for its song is this song's.
    fn names(&self, named: &str) -> bool {
        let title = self.title.trim();
        !title.is_empty() && named.trim().ends_with(title)
    }
}

impl RunContext {
    /// How long the run took from loading its stream to being heard.
    fn startup_millis(&self) -> Option<i64> {
        Some(self.heard_from_millis? as i64 - self.loading_from_millis? as i64)
    }

    /// The place in the song that is heard at `monotonic_millis`, where its beginning is known.
    fn song_place(&self, monotonic_millis: u64) -> Option<u64> {
        let song = self.song_clock.as_ref().filter(|_| self.live)?;
        let heard_from = song.began_millis + self.stream_delay_millis?;
        Some((monotonic_millis as i64 - heard_from).clamp(0, song.duration_millis as i64) as u64)
    }

    fn resolving(id: RunId, play_id: String, entry: &Arc<QueueRow>) -> Self {
        let live = library::station_stream(&entry.track.media_uri).is_some();
        Self {
            id,
            play_id,
            row: entry.clone(),
            duration_millis: entry.track.metadata.duration_millis.max(0) as u64,
            status: TransportStatus::Resolving,
            audible_millis: 0,
            started_at_unix_seconds: None,
            local_period: None,
            last_monotonic_millis: None,
            position_observed_at_millis: 0,
            qualified: false,
            desired_playing: true,
            resolved_stream: None,
            sound: None,
            continues_album: false,
            backend_loaded: false,
            output_released: false,
            seekable: !live,
            live,
            stream: playback::StreamInfo::default(),
            song_heard_from: None,
            song_cover: false,
            song_clock: None,
            next_song: None,
            stream_delay_millis: None,
            loading_from_millis: None,
            heard_from_millis: None,
            stalled: false,
            bitstream: false,
            verdict: None,
            held_format: None,
            fixed_volume: false,
            picture: None,
            tracks: playback::MediaTracks::default(),
            seeking: false,
            failed_local: None,
            failed_video: None,
            resolving_again: false,
            continued_start: None,
            advanced: false,
        }
    }

    /// The listen of this run; a run nothing was heard of records none.
    fn listen(&self, skipped: bool) -> Option<library::ListenWrite> {
        if self.audible_millis == 0 || self.live {
            return None;
        }
        let track = &self.row.track;
        let metadata = &track.metadata;
        Some(library::ListenWrite {
            external_id: Some(self.play_id.clone()),
            media_uri: track.media_uri.clone(),
            title: metadata.title.clone(),
            artist: metadata.artist.clone(),
            album: metadata.album.clone(),
            duration_millis: metadata.duration_millis,
            disc_number: (metadata.disc_number > 0).then_some(metadata.disc_number),
            track_number: (metadata.track_number > 0).then_some(metadata.track_number),
            year: metadata.year,
            release_date: metadata.release_date.clone(),
            source_format: metadata.source_format.clone(),
            musicbrainz_recording_id: metadata.musicbrainz_recording_id.clone(),
            musicbrainz_release_track_id: metadata.musicbrainz_release_track_id.clone(),
            started_at: self.started_at_unix_seconds?,
            local_period: self.local_period.clone()?,
            listened_millis: self.audible_millis.min(i64::MAX as u64) as i64,
            skipped,
        })
    }

    /// The song a radio station announces, as scrobbling names it; None without an artist.
    fn announced(&self) -> Option<library::TrackMetadata> {
        let (artist, title) =
            playback::announced_song(self.stream.title.as_deref()?, self.stream.artist.as_deref())?;
        (self.live && !artist.is_empty()).then(|| library::TrackMetadata {
            title,
            artist,
            ..Default::default()
        })
    }

    fn advance_clock(&mut self, monotonic_millis: u64) {
        if self.status == TransportStatus::Playing
            && let Some(previous) = self.last_monotonic_millis
        {
            self.audible_millis = self
                .audible_millis
                .saturating_add(monotonic_millis.saturating_sub(previous));
        }
        self.last_monotonic_millis = Some(monotonic_millis);
    }
}

// Drains backend events as they arrive; the actor turn publishes the result.
fn event_waker(playback: &WeakPlayback) -> playback::EventWaker {
    let playback = playback.clone();
    Arc::new(move || playback.post(|_, _| {}))
}

// Stops a run of failures, such as a removed drive, from walking a long queue.
const MAX_CONSECUTIVE_SKIPS: usize = 5;

/// An output check whose tone plays: how the output plays in it, whether it turns bit-perfect
/// playback on once it passes, and what the player learned of the output.
#[derive(Debug)]
struct OutputCheckRun {
    run: RunId,
    options: playback::BitPerfectOptions,
    turn_on: bool,
    held: Option<playback::HeldOutput>,
}

#[derive(Clone, Debug)]
enum NextResolution {
    Resolving,
    Ready(PreparedStream),
    Unplayable,
}

#[derive(Clone, Debug)]
struct NextPlan {
    current_run: RunId,
    next_run: RunId,
    occurrence: OccurrenceId,
    request: StreamRequest,
    /// The next track is of the current one's album.
    same_album: bool,
    /// What analysis measured of the next stream's sound.
    sound: Option<Sound>,
    /// How the next stream joins the current one, by what is known of the two now.
    transition: NextTransition,
    resolution: NextResolution,
    /// The local copy that failed to open or decode; the next run tries the next one only once.
    failed_local: Option<String>,
    /// The paired video that failed to open; the next run plays its track in its place.
    failed_video: Option<String>,
    /// The player holds this plan's stream behind the one it plays.
    held: bool,
}

#[derive(Clone, Debug)]
struct FailedRun {
    desired_playing: bool,
    /// It stopped because its audio output left, and plays on when that is back.
    awaiting_output: bool,
}

#[derive(Clone, Debug)]
enum QueueCompletion {
    /// Replaces the queue, and drops the first `superseded` deferred commands, which were
    /// waiting for the request it cancelled.
    Replace {
        superseded: usize,
    },
    Insert {
        target: QueueReorderTarget,
    },
}

pub(super) struct Player {
    owner: Weak<PlaybackOwner>,
    playback: WeakPlayback,
    /// Started on first use, so launching starts no audio pipeline.
    backend: Option<Box<dyn PlaybackBackend>>,
    backend_errors: Vec<BackendEvent>,
    stream_tasks: HashMap<RunId, JoinHandle<()>>,
    dirty: bool,
    current_media_changed: bool,
    notices: Vec<PlaybackNotice>,
    external: Option<ExternalPlayback>,
    external_clock_millis: u64,
    sequence: Sequence,
    /// The playing track, whether its stream is read whole, and the ones after it, as the
    /// stream cache last heard of them.
    ahead: Option<(
        Option<library::TrackKey>,
        Option<bool>,
        Vec<library::TrackKey>,
    )>,
    /// The playing track and the ones after it, as analysis last heard them.
    near: Vec<library::TrackKey>,
    /// Whether the stream read from each URI is kept whole in a file while it plays, as the
    /// player said of the playing track's and the next one's.
    stream_buffers: HashMap<String, bool>,
    pending_queue: Option<(u64, QueueCompletion, JoinHandle<()>)>,
    pending_hydration: Option<JoinHandle<()>>,
    queue_loading: bool,
    next_queue_request: u64,
    queue_transport: Option<TransportStatus>,
    deferred_queue: VecDeque<Command>,
    play_id_prefix: Arc<str>,
    current_run: Option<RunContext>,
    /// The run a track change left in the player until the step ends: the next run's Start
    /// replaces it (fading in over it where tracks crossfade); else it's stopped then.
    leaving: Option<RunId>,
    failed_run: Option<FailedRun>,
    next_plan: Option<NextPlan>,
    restored_paused: bool,
    next_run_number: u64,
    candidate_tasks: HashMap<u64, (QueuePlacement, JoinHandle<()>)>,
    settings: PlaybackSettings,
    playback_output: PlaybackOutput,
    output_volume: f64,
    output_muted: bool,
    /// The host has somewhere to show a picture now.
    picture_shown: bool,
    /// The backend plays pictures: one shows and videos play.
    picture_plays: bool,
    auto_dj_enabled: bool,
    auto_dj_refill_threshold: usize,
    auto_dj_in_flight: Option<AutoDjRequest>,
    auto_dj_waiting_for_continuation: bool,
    /// The song a Clear queue kept. Auto DJ fills the queue once it ends or another plays.
    auto_dj_held: Option<OccurrenceId>,
    buffering_percent: Option<u8>,
    last_error: Option<String>,
    consecutive_skips: usize,
    following: Option<crate::room::Modes>,
    /// How often a radio stream joined again in a row without being heard for a while.
    live_rejoins: usize,
    /// A radio station announced another song, which scrobbling announces in turn.
    announced_changed: bool,
    /// What each station's server sends ahead on connecting, by its address, as its song
    /// changes measured it: a later run of the station is that far behind from its start.
    stream_leads: HashMap<String, i64>,
    sleep_timer: Option<SleepTimer>,
    /// The backend holds an output for bit-perfect playback: since it loaded a run with
    /// bit-perfect on, until Rufin gives it back.
    holds_output: bool,
    /// When the held output goes back while nothing plays to it.
    release_at: Option<u64>,
    /// The output check whose tone plays.
    check: Option<OutputCheckRun>,
    /// The output and changes each warning was given for: one warning each per session.
    warned: std::collections::HashSet<(Option<String>, Vec<playback::Alteration>)>,
}

/// How long a held output stays Rufin's while nothing plays to it.
const RELEASE_AFTER_MILLIS: u64 = 10_000;

impl Player {
    pub(super) fn new(
        sequence: Sequence,
        play_id_prefix: impl Into<Arc<str>>,
        mut settings: PlaybackSettings,
        playback_output: PlaybackOutput,
        auto_dj_enabled: bool,
        auto_dj_refill_threshold: usize,
        mut backend: Option<Box<dyn PlaybackBackend>>,
        owner: Weak<PlaybackOwner>,
        playback: WeakPlayback,
    ) -> Self {
        settings.sanitize();
        let output_volume = settings.volume;
        let output_muted = settings.muted;
        let restored_paused = sequence.selected().is_some();
        if let Some(backend) = &mut backend {
            backend.set_event_waker(event_waker(&playback));
        }
        Self {
            owner,
            playback,
            backend,
            backend_errors: Vec::new(),
            stream_tasks: HashMap::new(),
            dirty: false,
            current_media_changed: false,
            notices: Vec::new(),
            external: None,
            external_clock_millis: 0,
            sequence,
            ahead: None,
            near: Vec::new(),
            stream_buffers: HashMap::new(),
            pending_queue: None,
            pending_hydration: None,
            queue_loading: false,
            next_queue_request: 1,
            queue_transport: None,
            deferred_queue: VecDeque::new(),
            play_id_prefix: play_id_prefix.into(),
            current_run: None,
            leaving: None,
            failed_run: None,
            next_plan: None,
            restored_paused,
            next_run_number: 1,
            candidate_tasks: HashMap::new(),
            settings,
            playback_output,
            output_volume,
            output_muted,
            picture_shown: false,
            picture_plays: false,
            auto_dj_enabled,
            auto_dj_refill_threshold: auto_dj_refill_threshold.max(1),
            auto_dj_in_flight: None,
            auto_dj_waiting_for_continuation: false,
            auto_dj_held: None,
            buffering_percent: None,
            last_error: None,
            consecutive_skips: 0,
            following: None,
            live_rejoins: 0,
            announced_changed: false,
            stream_leads: HashMap::new(),
            sleep_timer: None,
            holds_output: false,
            release_at: None,
            check: None,
            warned: std::collections::HashSet::new(),
        }
    }

    pub(super) fn stream_runs(&self) -> [Option<RunId>; 2] {
        [
            self.current_run.as_ref().map(|run| run.id),
            self.next_plan.as_ref().map(|plan| plan.next_run),
        ]
    }

    pub(super) fn sequence(&self) -> &Sequence {
        &self.sequence
    }

    pub(super) fn page_entries(
        &self,
        offset: usize,
        limit: usize,
    ) -> (Vec<(usize, Option<u64>, library::QueueEntry)>, usize) {
        let rows = self
            .sequence
            .page_entries(offset, limit)
            .into_iter()
            .map(|(position, entry)| {
                let id = self
                    .external
                    .is_none()
                    .then(|| self.sequence.id_at(position).map(|id| id.0))
                    .flatten();
                (position, id, entry)
            })
            .collect();
        (rows, self.sequence.total())
    }

    pub(super) fn external_queue_extent(&self) -> Option<(usize, usize)> {
        self.external
            .as_ref()
            .map(|external| (external.queue_total, external.queue_offset))
    }

    pub(super) fn handoff_snapshot(&self) -> (library::QueueRestore, Option<SourceReportFact>) {
        if self.external.is_some() {
            let mut queue = self.sequence.snapshot();
            queue.ids = Arc::from([]);
            return (queue, None);
        }
        let restored = self.sequence.selected().map(|entry| {
            let run = RunId::new(self.next_run_number);
            let mut current = RunContext::resolving(run, self.play_id(run), entry);
            current.status = TransportStatus::Paused;
            current.desired_playing = false;
            current
        });
        (
            self.sequence.snapshot(),
            self.current_run
                .as_ref()
                .or(restored.as_ref())
                .map(|run| self.source_report(run, SourceReportPhase::Progress, false)),
        )
    }
    pub(super) fn next_session_identifier(&self) -> String {
        self.play_id(RunId::new(self.next_run_number))
    }

    fn observe_external(
        &mut self,
        output: PlaybackOutput,
        mut observation: ExternalPlayback,
        sample: &ClockSample,
    ) -> Result<(), SequenceError> {
        self.advance_external_clock(sample);
        let already_external = self.external.is_some();
        self.external_clock_millis = sample.monotonic_millis;
        // Hold the same entry's playhead for ignored previews and buffering
        // reports, including when queue metadata is refreshed at the same time.
        if already_external
            && (observation.position_millis.is_none()
                || observation.status == TransportStatus::Buffering)
            && observation.queue.as_ref().is_none_or(|queue| {
                let current_offset = self.external_queue_extent().map_or(0, |(_, offset)| offset);
                queue
                    .current_index
                    .map(|position| position + observation.queue_offset)
                    == self
                        .sequence
                        .selected_index()
                        .map(|position| position + current_offset)
                    && queue
                        .current_index
                        .and_then(|position| queue.order.get(position))
                        .and_then(|member| queue.entries.get(*member as usize))
                        .map(|entry| entry.track_key)
                        == self
                            .sequence
                            .selected_index()
                            .and_then(|position| self.sequence.entry_at(position))
                            .map(|entry| entry.track_key)
            })
        {
            observation.position_millis = Some(self.sequence.progress_millis());
        }
        // Validate the captured queue before retiring the local run.
        let sequence = observation
            .queue
            .take()
            .map(|queue| {
                Sequence::from_window(queue, self.sequence.revision() + 1, self.sequence.next_id())
            })
            .transpose()?;

        if self.external.is_none() {
            if let Some(run) = self.current_run() {
                self.send_backend(BackendCommand::Stop { run });
            }
            self.finish_current(RunEndReason::Stopped, sample);
            self.cancel_queue_read();
            self.queue_loading = false;
            self.deferred_queue.clear();
            self.cancel_candidate_tasks(false);
            self.auto_dj_in_flight = None;
        }
        let previous_current = self.external_current();
        let queue_changed = sequence.is_some();
        if let Some(sequence) = sequence {
            self.sequence = sequence;
            self.dirty = true;
            self.current_media_changed = true;
        }
        self.dirty |= queue_changed
            || self.external.as_ref() != Some(&observation)
            || self.playback_output != output;
        if let Some(position) = observation.position_millis {
            self.sequence.set_progress_millis(position);
        }
        self.sequence.set_repeat_mode(observation.repeat);
        self.sequence.observe_shuffle(observation.shuffle);
        self.output_volume = observation.volume;
        self.output_muted = observation.muted;
        self.playback_output = output;
        self.external = Some(observation);
        self.last_error = None;
        self.failed_run = None;
        if already_external && queue_changed {
            self.maybe_request_auto_dj();
        }
        // The receiver moved to another track: one more track end for the sleep timer.
        if already_external
            && previous_current.is_some()
            && self.external_current() != previous_current
            && self.sleep_track_ended()
        {
            self.owner().send(Command::Pause);
        }
        Ok(())
    }

    fn external_current(&self) -> Option<(usize, library::TrackKey)> {
        let offset = self.external_queue_extent().map_or(0, |(_, offset)| offset);
        let index = self.sequence.selected_index()?;
        Some((
            index + offset,
            self.sequence.entry_at(index)?.track_key.clone(),
        ))
    }

    /// The external playhead is interpolated between receiver reports.
    pub(super) fn external_clock_running(&self) -> bool {
        let duration = self.duration_millis();
        self.external
            .as_ref()
            .is_some_and(|external| external.status == TransportStatus::Playing)
            && self.sequence.selected_index().is_some()
            && (duration == 0 || self.sequence.progress_millis() < duration)
    }

    /// The rate the playhead moves at: the receiver's while one plays, else this device's
    /// on its own output and 1x on another.
    fn playback_rate(&self) -> f64 {
        match &self.external {
            Some(external) => external.rate,
            None if self.playback_output.is_local() => self.settings.effective_playback_rate(),
            None => 1.0,
        }
    }

    pub(super) fn advance_external_clock(&mut self, sample: &ClockSample) {
        let Some(external) = self.external.as_ref() else {
            return;
        };
        let elapsed = sample
            .monotonic_millis
            .saturating_sub(self.external_clock_millis) as f64
            * external.rate;
        self.external_clock_millis = sample.monotonic_millis;
        if external.status != TransportStatus::Playing || self.sequence.selected_index().is_none() {
            return;
        }
        let previous = self.sequence.progress_millis();
        let mut position = previous.saturating_add(elapsed as u64);
        let duration = self.duration_millis();
        if duration > 0 {
            position = position.min(duration);
        }
        self.sequence.set_progress_millis(position);
        self.dirty |= position != previous;
    }

    /// The listen of the current run as far as it was heard, for a device that continues it.
    pub(super) fn current_listen(&mut self, sample: &ClockSample) -> Option<ContinuedListen> {
        let current = self.current_run.as_mut()?;
        current.advance_clock(sample.monotonic_millis);
        Some(ContinuedListen {
            play_id: current.play_id.clone(),
            started_at: current.started_at_unix_seconds?,
            local_period: current.local_period.clone()?,
            audible_millis: current.audible_millis,
            qualified: current.qualified,
        })
    }

    /// Plays `queue` here from its current entry. With `listen` the run carries on the listen
    /// another device started of that entry.
    pub(super) fn adopt_local(
        &mut self,
        queue: library::QueueRestore,
        stream: PreparedStream,
        sound: Option<Sound>,
        playing: bool,
        listen: Option<ContinuedListen>,
        backend: Box<dyn PlaybackBackend>,
        sample: &ClockSample,
    ) -> Result<(), PlaybackError> {
        let sequence =
            Sequence::from_window(queue, self.sequence.revision() + 1, self.sequence.next_id())?;
        if sequence.selected().is_none() {
            return Err(SequenceError::MissingSelectedEntry.into());
        }
        let _ = self.swap_backend(backend);
        self.finish_current(RunEndReason::Replaced, sample);
        self.cancel_queue_read();
        self.cancel_candidate_tasks(false);
        self.deferred_queue.clear();
        self.queue_loading = false;
        self.queue_transport = None;
        self.adopt_sequence(sequence, stream, sound, playing);
        if let (Some(current), Some(listen)) = (self.current_run.as_mut(), listen) {
            current.play_id = listen.play_id;
            current.audible_millis = listen.audible_millis;
            current.qualified = listen.qualified;
            current.continued_start = Some((listen.started_at, listen.local_period));
        }
        Ok(())
    }

    fn adopt_sequence(
        &mut self,
        sequence: Sequence,
        stream: PreparedStream,
        sound: Option<Sound>,
        playing: bool,
    ) {
        // Nothing is to save of a queue another device or a room held.
        let before = Some(self.sequence.stopped())
            .filter(|_| self.external.is_none() && self.following.is_none());
        self.external = None;
        self.sequence = sequence;
        self.sequence.persist_membership(before);
        self.playback_output = PlaybackOutput::Local;
        self.output_volume = self.settings.volume;
        self.output_muted = self.settings.muted;
        self.current_run = None;
        self.failed_run = None;
        self.next_plan = None;
        self.auto_dj_in_flight = None;
        self.auto_dj_waiting_for_continuation = false;
        self.dirty = true;
        if let Some(entry) = self.sequence.selected().cloned() {
            let run = self.next_run_id();
            let mut current = RunContext::resolving(run, self.play_id(run), &entry);
            current.desired_playing = playing;
            self.current_run = Some(current);
            self.replan_next_if_changed();

            self.current_stream_resolved(run, stream, sound);
            self.current_media_changed = true;
            self.sequence.persist_state();
        }
    }
    pub(super) fn take_queue_persistence(&mut self) -> Option<library::QueueUpdate> {
        let dirty = self.sequence.take_persistence();
        if self.external.is_some() || self.following.is_some() {
            None
        } else {
            dirty
        }
    }
    pub(super) fn playback_output(&self) -> &PlaybackOutput {
        &self.playback_output
    }

    pub(super) fn output_volume(&self) -> f64 {
        self.output_volume
    }

    pub(super) fn output_muted(&self) -> bool {
        self.output_muted
    }

    pub(super) fn status(&self) -> TransportStatus {
        if let Some(external) = &self.external {
            return external.status;
        }
        self.current_run
            .as_ref()
            .map(|run| {
                if run.status == TransportStatus::Resolving && !run.desired_playing {
                    TransportStatus::Paused
                } else {
                    run.status
                }
            })
            .unwrap_or_else(|| {
                if self.restored_paused {
                    TransportStatus::Paused
                } else if self.last_error.is_some() {
                    TransportStatus::Failed
                } else {
                    TransportStatus::Stopped
                }
            })
    }

    pub(super) fn desired_playing(&self) -> bool {
        if let Some(external) = &self.external {
            return matches!(
                external.status,
                TransportStatus::Playing | TransportStatus::Buffering
            );
        }
        self.current_run
            .as_ref()
            .is_some_and(|run| run.desired_playing)
    }

    pub(super) fn current_run(&self) -> Option<RunId> {
        self.current_run.as_ref().map(|run| run.id)
    }

    pub(super) fn can_seek(&self) -> bool {
        match self.current_run.as_ref() {
            Some(run) => run.seekable,
            None => self.duration_millis() > 0,
        }
    }

    pub(super) fn position_millis(&self) -> u64 {
        self.sequence.progress_millis()
    }

    /// Where a starting run begins: the saved place, and for a radio station the stream's own.
    /// On this device's player a track that starts from its beginning starts at its sound
    /// where silence is skipped, unless it follows a track of its own album.
    fn start_position_millis(&self) -> u64 {
        let Some(run) = self.current_run.as_ref() else {
            return self.sequence.progress_millis();
        };
        match self.sequence.progress_millis() {
            _ if run.live => 0,
            0 if !run.continues_album && self.playback_output.is_local() => {
                joins::start_millis(&self.settings, run.sound.as_ref())
            }
            position => position,
        }
    }

    /// How long the current run's stream fades in where it starts by itself: from its
    /// beginning, as `start_position_millis` has it.
    fn start_fade_in_millis(&self) -> u64 {
        let Some(run) = self.current_run.as_ref() else {
            return 0;
        };
        let from_its_beginning = self.sequence.progress_millis() == 0
            && !run.live
            && !run.continues_album
            && self.playback_output.is_local();
        if from_its_beginning {
            joins::start_fade_in_millis(&self.settings, run.sound.as_ref())
        } else {
            0
        }
    }

    /// Starts the current run's stream in the player, from where playback is. A run a track
    /// change left there fades out under it.
    fn start_current(&mut self, run: RunId, stream: PreparedStream) {
        let skip_fade_millis = match self.leaving.take() {
            Some(_) => joins::skip_fade_millis(&self.settings),
            None => 0,
        };
        let start = BackendCommand::Start {
            run,
            current: stream,
            next: self.prepared_next(run),
            start_position_millis: self.start_position_millis(),
            playback_rate: self.settings.effective_playback_rate(),
            skip_fade_millis,
            fade_in_millis: self.start_fade_in_millis(),
        };
        // A session that starts holds the output again.
        if let Some(current) = self.current_run.as_mut() {
            current.output_released = false;
        }
        self.send_backend(start);
    }

    pub(super) fn position_observed_at_millis(&self) -> u64 {
        if self.external.is_some() {
            self.external_clock_millis
        } else {
            self.current_run
                .as_ref()
                .map(|run| run.position_observed_at_millis)
                .unwrap_or_default()
        }
    }

    pub(super) fn duration_millis(&self) -> u64 {
        if let Some(external) = &self.external {
            if external.duration_millis > 0 {
                return external.duration_millis;
            }
        }
        self.current_run
            .as_ref()
            .map(|run| run.duration_millis)
            .or_else(|| {
                self.sequence
                    .selected()
                    .map(|entry| entry.track.metadata.duration_millis.max(0) as u64)
            })
            .unwrap_or_default()
    }

    pub(super) fn buffering_percent(&self) -> Option<u8> {
        self.buffering_percent
    }

    pub(super) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub(super) fn settings(&self) -> &PlaybackSettings {
        &self.settings
    }

    /// What the engine plays with: the settings, with the stream in place of the chosen device
    /// while a stream output plays.
    fn backend_audio(&self) -> playback::BackendAudioSettings {
        let mut settings = self.settings.clone();
        if let Some(stream) = self.playback_output.stream_device() {
            settings.audio_output = Some(stream.to_string());
        }
        settings.into()
    }

    pub(super) fn replace_output(&mut self, output: PlaybackOutput) {
        self.external = None;
        self.playback_output = output;
        self.last_error = None;
        // A browser page that becomes the output shows the picture.
        self.send_picture_enabled();
        if self.playback_output.is_local() {
            self.output_volume = self.settings.volume;
            self.output_muted = self.settings.muted;
        }
        let Some(current) = self.current_run.as_mut() else {
            self.dirty = true;
            if let Some(failed) = self.failed_run.take() {
                if failed.desired_playing {
                    self.begin_selected_run();
                } else {
                    self.restored_paused = true;
                }
            }
            return;
        };
        let Some(stream) = current.resolved_stream.clone() else {
            self.dirty = true;
            return;
        };
        let run = current.id;
        let desired_playing = current.desired_playing;
        current.backend_loaded = false;
        if !desired_playing {
            current.status = TransportStatus::Paused;
            self.dirty = true;
            return;
        }
        current.status = TransportStatus::Buffering;
        current.backend_loaded = true;
        self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
        self.start_current(run, stream);
        self.dirty = true;
    }

    pub(super) fn auto_dj_enabled(&self) -> bool {
        self.auto_dj_enabled
    }

    fn play_radio(&mut self, request: crate::playback::RadioPlayRequest) {
        let cancel = library::ReadCancellation::new();
        let candidates = self.owner().candidates(request.seed, 20, cancel);
        self.start_candidates(request.placement, QueueProvenance::Radio, candidates);
    }

    fn start_candidates(
        &mut self,
        placement: QueuePlacement,
        provenance: QueueProvenance,
        candidates: impl std::future::Future<Output = Result<Vec<library::TrackKey>, String>>
        + Send
        + 'static,
    ) {
        if matches!(placement, QueuePlacement::Replace { .. }) {
            self.cancel_candidate_tasks(false);
            self.auto_dj_in_flight = None;
            self.auto_dj_waiting_for_continuation = false;
        }
        let was_loading = self.queue_loading();
        let id = self.next_queue_request;
        self.next_queue_request = id.wrapping_add(1);
        let playback = self.playback.clone();
        let task = self.owner().runtime.spawn(async move {
            let result = candidates.await;
            playback.post(move |player, sample| {
                if let Err(error) = player.complete_candidates(id, result, provenance, sample) {
                    player.report_error(error.to_string());
                }
            });
        });
        self.candidate_tasks.insert(id, (placement, task));
        self.dirty |= self.queue_loading() != was_loading;
    }

    fn complete_candidates(
        &mut self,
        id: u64,
        result: Result<Vec<library::TrackKey>, String>,
        provenance: QueueProvenance,
        sample: &ClockSample,
    ) -> Result<(), SequenceError> {
        let was_loading = self.queue_loading();
        let Some((placement, _)) = self.candidate_tasks.remove(&id) else {
            return Ok(());
        };
        self.dirty |= self.queue_loading() != was_loading;
        match result {
            Ok(candidates) if !candidates.is_empty() => self.apply_batch(
                crate::playback::PlayRequest::from_input(
                    library::QueueLoad::track_keys(candidates, provenance),
                    placement,
                ),
                sample,
            ),
            Ok(_) => Ok(()),
            Err(error) => Ok(self.report_error(error)),
        }
    }

    fn cancel_candidate_tasks(&mut self, replacement_only: bool) {
        let was_loading = self.queue_loading();
        self.candidate_tasks.retain(|_, (placement, task)| {
            if !replacement_only || matches!(placement, QueuePlacement::Replace { .. }) {
                task.abort();
                false
            } else {
                true
            }
        });
        self.dirty |= self.queue_loading() != was_loading;
    }

    pub(super) fn play(
        &mut self,
        request: crate::playback::PlayRequest,
        sample: &ClockSample,
    ) -> Result<(), SequenceError> {
        if let Some((context, track_key, rank)) =
            request.activation_context(self.sequence.shuffle_enabled())
            && self.activate_context(&context, track_key, rank, sample)
        {
            return Ok(());
        }
        if matches!(request.placement, QueuePlacement::Replace { .. }) {
            self.cancel_candidate_tasks(false);
            self.auto_dj_in_flight = None;
            self.auto_dj_waiting_for_continuation = false;
        }
        self.apply_batch(request, sample)
    }

    pub(super) fn handle_command(
        &mut self,
        command: Command,
        sample: &ClockSample,
    ) -> Result<(), SequenceError> {
        if self.external.is_some() && command.addresses_occurrence() {
            return Ok(());
        }
        if self.pending_queue.is_some()
            && matches!(
                &command,
                Command::Insert { .. } | Command::SetShuffle { .. }
            )
        {
            self.deferred_queue.push_back(command);
            return Ok(());
        }
        match command {
            Command::Radio(request) => Ok(self.play_radio(request)),
            Command::OperationFailed(message) => {
                self.last_error = Some(message.clone());
                Ok({
                    self.report_error(message);
                    self.dirty = true;
                })
            }
            Command::ServerMessage(text) => {
                self.notices.push(PlaybackNotice::Message(text));
                Ok(())
            }
            Command::CheckOutput { options, turn_on } => {
                Ok(self.check_output(options, turn_on, sample))
            }
            Command::ObserveExternal {
                output,
                observation,
            } => self.observe_external(output, observation, sample),
            Command::ApplyQueue(request) => self.apply_batch(request, sample),
            Command::Activate(position) => Ok(self.activate(&position, sample)),
            Command::ActivateOccurrence(id) => Ok({
                if let Some(position) = self.sequence.index_of(OccurrenceId(id)) {
                    self.activate_index(position, sample);
                }
            }),
            Command::Remove(position) => Ok(self.remove(&position, sample)),
            Command::RemoveMany(selection) => Ok(self.remove_many(&selection, sample)),
            Command::Reorder { selection, target } => Ok(self.reorder(&selection, &target, sample)),
            Command::Insert { input, target } => Ok(self.insert(input, &target)),
            Command::MoveAfterCurrentSelection(selection) => Ok({
                let target = self
                    .sequence
                    .selected_index()
                    .map_or(QueueReorderTarget::End, QueueReorderTarget::After);
                self.reorder(&selection, &target, sample);
            }),
            Command::Clear { include_current } => Ok(self.clear(include_current, sample)),
            Command::PlayPause => Ok(self.play_pause(sample)),
            Command::Play => Ok(self.set_playing(true, sample)),
            Command::Pause => Ok(self.set_playing(false, sample)),
            Command::Stop => Ok(self.stop(sample, true)),
            Command::Next => Ok(self.next(sample)),
            Command::Previous => Ok(self.previous(sample)),
            Command::Seek(position_millis) => Ok(self.seek(position_millis)),
            Command::SetVolume(volume) => Ok(self.set_output(volume, false)),
            // A mute is saved, and so is a volume committed after it settled, which keeps a mute
            // set since.
            Command::SetMuted(muted) => Ok(self.save_output(self.output_volume, muted)),
            Command::PersistVolume(volume) => Ok(self.save_output(volume, self.output_muted)),
            Command::SetRepeat(repeat) => Ok(self.set_repeat(repeat)),
            Command::SetShuffle { enabled, seed } => Ok(self.set_shuffle(enabled, seed)),
            Command::SetAutoDj {
                enabled,
                refill_threshold,
            } => Ok(self.set_auto_dj(enabled, refill_threshold)),
            Command::UpdateSettings(settings) => Ok(self.update_settings(settings)),
            Command::SetVisualizerEnabled(enabled) => Ok({
                self.send_backend(BackendCommand::SetVisualizerEnabled(enabled));
            }),
            Command::SetPictureEnabled(shown) => Ok({
                self.picture_shown = shown;
                self.send_picture_enabled();
            }),
            Command::SetAudioTrack(track) => Ok(self.choose_tracks(|choice| {
                choice.audio = Some(track);
            })),
            Command::SetSubtitleTrack(track) => Ok(self.choose_tracks(|choice| {
                choice.subtitle = track.map_or(playback::SubtitleChoice::Off, |track| {
                    playback::SubtitleChoice::Track(track)
                });
            })),
            Command::StreamInputsChanged => Ok(self.stream_inputs_changed()),
            Command::ResolveCurrentAgain(media_uri) => Ok(self.resolve_current_again(&media_uri)),
            Command::SetSleepTimer(request) => Ok(self.set_sleep_timer(request, sample)),
            Command::Follow(following) => Ok({
                let left = self.following.is_some() && following.is_none();
                self.following = following;
                // What this player holds of the room's queue is its own from here on, in
                // the place of the queue saved before the room.
                if left {
                    self.sequence.persist_membership(None);
                }
            }),
        }
    }

    /// Follows committed Changes, or everything after a lag. Identity moves move queue entries,
    /// whose saved rows their Write moved already. Changed tracks that the queue shows read the
    /// shown rows again; their committed favorites and ratings show in them as they are. After a
    /// lag or a forgotten source, whose Write deleted its entries, the queue follows the saved one.
    pub(super) fn library_changed(&mut self, changes: Option<&[Arc<library::Change>]>) {
        let Some(changes) = changes else {
            self.reread_membership();
            self.sequence.refresh_metadata();
            return;
        };
        let mut rekeys = Vec::new();
        let mut refresh = false;
        for scope in changes.iter().flat_map(|change| &change.scopes) {
            match scope {
                library::Scope::Reload | library::Scope::Display => refresh = true,
                library::Scope::Rekey { old, new } => rekeys.push((*old, *new)),
                library::Scope::Tracks { keys, .. } => refresh |= self.sequence.shows_any(keys),
                library::Scope::State { items } => {
                    let mut shown = false;
                    self.edit_queue(|sequence| shown = sequence.show_states(items));
                    self.dirty |= shown;
                    // A read in flight may have taken its rows before this commit.
                    refresh |= self.pending_hydration.is_some();
                }
                library::Scope::Source {
                    phase: library::SourcePhase::Removed,
                    ..
                } => self.reread_membership(),
                _ => {}
            }
        }
        if !rekeys.is_empty() {
            let mut changed = false;
            self.edit_queue(|sequence| changed = sequence.rekey_tracks(&rekeys));
            self.dirty |= changed;
        }
        if refresh {
            self.sequence.refresh_metadata();
        }
    }

    /// The stream cache has a copy of a track now: when it is the next one, it resolves
    /// again and plays from this device. One the player already holds stays as it is: its
    /// replacement would start in a new session, after a gap.
    pub(super) fn copy_kept(&mut self, media_uri: &str) {
        let next = (self.next_plan.as_ref())
            .filter(|plan| !plan.held)
            .and_then(|plan| self.sequence.at_id(plan.occurrence));
        if next.is_some_and(|row| row.track.media_uri == media_uri) {
            self.replan_next(true);
        }
    }

    /// A run's stream is there, with what analysis measured of its sound.
    pub(super) fn stream_resolved(
        &mut self,
        run: RunId,
        stream: impl Into<PreparedStream>,
        sound: Option<Sound>,
    ) {
        let mut stream = stream.into();
        stream.tracks = self.chosen_tracks(stream.lyrics_subtitles);
        self.stream_tasks.remove(&run);
        if self.current_run.as_mut().is_some_and(|current| {
            current.id == run
                && (std::mem::take(&mut current.resolving_again)
                    || current.status == TransportStatus::Resolving)
        }) {
            return self.current_stream_resolved(run, stream, sound);
        }
        let Some(plan) = self.next_plan.as_mut().filter(|plan| {
            plan.next_run == run
                && self
                    .current_run
                    .as_ref()
                    .is_some_and(|current| current.id == plan.current_run)
        }) else {
            return;
        };
        stream.row = self.sequence.at_id(plan.occurrence).cloned();
        plan.resolution = NextResolution::Ready(stream);
        plan.sound = sound;
        plan.held = false;
        self.decide_join();
        self.send_prepared_next();
    }

    /// Decides how the next track joins the current one, by the settings and what is known
    /// of the two tracks' sound now. Whether that is another plan than before.
    fn decide_join(&mut self) -> bool {
        let Some(plan) = self.next_plan.as_mut() else {
            return false;
        };
        let outgoing = (self.current_run.as_ref())
            .filter(|current| current.id == plan.current_run)
            .and_then(|current| current.sound.as_ref());
        let transition = joins::join(
            &self.settings,
            plan.same_album,
            outgoing,
            plan.sound.as_ref(),
        );
        std::mem::replace(&mut plan.transition, transition) != transition
    }

    /// Hands the player the next stream and how it joins, once the current stream is there
    /// too. A plan it was handed before is replaced.
    fn send_prepared_next(&mut self) {
        let Some(current) = self.current_run.as_ref().filter(|current| {
            matches!(
                current.status,
                TransportStatus::Buffering | TransportStatus::Playing | TransportStatus::Paused
            )
        }) else {
            return;
        };
        let current_run = current.id;
        if let Some(next) = self.prepared_next(current_run) {
            self.send_backend(BackendCommand::PrepareNext {
                current_run,
                next: Some(next),
            });
        }
    }

    /// The plan for the next stream changed after the player was handed it: the player takes
    /// it again. A stream it already holds behind the one it plays stays as it is: its
    /// replacement would start in a new session, after a gap.
    fn send_changed_next(&mut self) {
        if self.next_plan.as_ref().is_some_and(|plan| !plan.held) {
            self.send_prepared_next();
        }
    }

    /// Analysis stored something of a track: a run that plays the track, or is about to,
    /// reads what is stored of it again. A paired video that plays in the track's place is
    /// another file.
    pub(super) fn track_measured(&mut self, track: library::TrackKey) {
        let current = (self.current_run.as_ref()).map(|current| {
            (
                current.id,
                current.row.clone(),
                current.failed_video.clone(),
            )
        });
        let next = self.next_plan.as_ref().and_then(|plan| {
            let row = self.sequence.at_id(plan.occurrence)?.clone();
            Some((plan.next_run, row, plan.failed_video.clone()))
        });
        for (run, row, failed_video) in [current, next].into_iter().flatten() {
            if row.track.track_key == track
                && self.stream_uri(&row, failed_video.as_deref()) == row.track.media_uri
            {
                self.owner()
                    .read_measured(self.playback.clone(), run, track);
            }
        }
    }

    /// What is stored of a run's track now: its loudness and its sound. The playing run's
    /// gain moves to the new loudness, and the join with the next track is decided again.
    pub(super) fn measured(&mut self, run: RunId, loudness: TrackLoudness, sound: Option<Sound>) {
        let loudness = Some(loudness);
        if let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        {
            let Some(stream) = current.resolved_stream.as_mut() else {
                return;
            };
            current.sound = sound;
            if stream.loudness != loudness {
                stream.loudness = loudness.clone();
                if current.backend_loaded {
                    self.send_backend(BackendCommand::SetLoudness { run, loudness });
                }
            }
            if self.decide_join() {
                self.send_changed_next();
            }
        } else if let Some(plan) = self.next_plan.as_mut().filter(|plan| plan.next_run == run) {
            let NextResolution::Ready(stream) = &mut plan.resolution else {
                return;
            };
            plan.sound = sound;
            // A stream the player already holds behind the one it plays stays as it took it.
            if plan.held {
                return;
            }
            let regained = stream.loudness != loudness;
            stream.loudness = loudness;
            if self.decide_join() || regained {
                self.send_prepared_next();
            }
        }
    }

    pub(super) fn stream_failed(
        &mut self,
        run: RunId,
        error: BackendFailure,
        sample: &ClockSample,
    ) {
        self.stream_tasks.remove(&run);
        if let Some(current) = (self.current_run.as_mut())
            .filter(|current| current.id == run && current.resolving_again)
        {
            // What plays goes on, and a paired video that did not open is not asked for again.
            current.resolving_again = false;
            let row = current.row.clone();
            let video = self.asked_video(&row, None);
            if let Some(current) = self.current_run.as_mut() {
                current.failed_video = video;
            }
            return;
        }
        if self.rejoin_live(run, sample) {
            return;
        }
        if self.current_run() == Some(run) && self.play_track_for_video(&error) {
            return;
        }
        if (self.next_plan.as_ref()).is_some_and(|plan| plan.next_run == run)
            && self.plan_track_for_video(&error)
        {
            return;
        }
        if let Some(current) = self
            .current_run
            .as_ref()
            .filter(|current| current.id == run)
        {
            let desired_playing = current.desired_playing;
            // A room's song this library has no copy of: the player waits it out in silence.
            let sits_out =
                self.following.is_some() && current.row.track.media_uri.starts_with("rufin-room:");
            let told =
                !sits_out && self.tells(&error, &current.row.track.media_uri, current.advanced);
            self.dirty = true;
            self.finish_current(RunEndReason::Failed, sample);
            self.buffering_percent = None;
            if told {
                self.report_error(error.message().to_string());
            }
            if !self.skip_unplayable(error.kind(), desired_playing) && !sits_out {
                self.last_error = Some(error.message().to_string());
            }
            return;
        }
        if let Some(plan) = self.next_plan.as_mut().filter(|plan| plan.next_run == run) {
            if error.kind().skippable() {
                plan.resolution = NextResolution::Unplayable;
            } else {
                self.next_plan = None;
            }
        }
    }

    pub(super) fn handle_backend(&mut self, event: BackendEvent, sample: &ClockSample) {
        if self.check_event(&event) {
            return;
        }
        match event {
            BackendEvent::Started { run } => self.accept_started(run, sample),
            BackendEvent::State { run, state } => self.accept_state(run, state, sample),
            BackendEvent::TransportObserved { run, state } => {
                let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run)
                else {
                    return;
                };
                if state == BackendState::Stopped {
                    self.dirty = true;
                    self.finish_current(RunEndReason::Stopped, sample);
                    return;
                }
                let desired_playing = match state {
                    BackendState::Playing => true,
                    BackendState::Paused => false,
                    BackendState::Buffering => current.desired_playing,
                    BackendState::Stopped => unreachable!(),
                };
                let intent_changed = current.desired_playing != desired_playing;
                current.desired_playing = desired_playing;
                self.accept_state(run, state, sample);
                self.dirty |= intent_changed;
            }
            BackendEvent::Position { run, millis } => self.accept_position(run, millis, sample),
            BackendEvent::Duration { run, millis } => self.accept_duration(run, millis),
            BackendEvent::Seekable { run, seekable } => self.accept_seekable(run, seekable),
            BackendEvent::StreamInfo { run, info } => {
                let next_song = self.current_run.as_ref().is_some_and(|current| {
                    current.id == run
                        && current.live
                        && info.title.is_some()
                        && info.title != current.stream.title
                });
                if next_song {
                    self.heard_song(sample);
                    self.announced_changed = true;
                }
                let named = info.title.clone();
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run)
                {
                    if next_song {
                        current.song_cover = false;
                        current.song_heard_from = Some((
                            sample.unix_seconds,
                            sample.local_period.clone(),
                            current.audible_millis,
                        ));
                    }
                    let before = current.stream.clone();
                    let stream = &mut current.stream;
                    // A new title is a new song, which the old artist and link do not describe.
                    if info.title.is_some() && info.title != stream.title {
                        stream.artist = None;
                        stream.link = None;
                    }
                    stream.title = info.title.or(stream.title.take());
                    stream.artist = info.artist.or(stream.artist.take());
                    stream.link = info.link.or(stream.link.take());
                    // A stream's encoding does not change while it plays: the first word stays.
                    stream.codec = stream.codec.take().or(info.codec);
                    stream.bitrate = stream.bitrate.or(info.bitrate);
                    if next_song {
                        current.song_clock = current
                            .next_song
                            .take()
                            .filter(|song| named.as_deref().is_some_and(|named| song.names(named)));
                        // A song that takes over from one heard before began where the stream
                        // named it: what is heard is this far behind the station. The first
                        // name of a run says nothing of when its song began.
                        if let Some(song) = current
                            .song_clock
                            .as_ref()
                            .filter(|_| before.title.is_some())
                        {
                            let delay = (sample.monotonic_millis as i64
                                - TITLE_DELAY_MILLIS
                                - song.began_millis)
                                .clamp(0, 30_000);
                            current.stream_delay_millis = Some(delay);
                            if let (Some(startup), false) =
                                (current.startup_millis(), current.stalled)
                            {
                                tracing::debug!(
                                    delay,
                                    startup,
                                    "measured a station stream's delay"
                                );
                                self.stream_leads
                                    .insert(current.row.track.media_uri.clone(), delay - startup);
                            }
                        }
                    }
                    if current.live && current.stream != before {
                        self.current_media_changed = true;
                        self.dirty = true;
                    }
                }
                self.follow_song(sample);
            }
            BackendEvent::Bitstream { run, active } => {
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run && current.bitstream != active)
                {
                    current.bitstream = active;
                    self.dirty = true;
                }
            }
            BackendEvent::DirectOutput {
                run,
                decoded,
                output,
                readback: _,
                own_volume,
                core_only,
                mixed,
            } => {
                let verdict = if core_only {
                    playback::OutputVerdict::Altered {
                        changes: vec![playback::Alteration::CoreOnly],
                    }
                } else {
                    playback::OutputVerdict::judge(&decoded, &output)
                };
                let verdict = if mixed { verdict.mixed() } else { verdict };
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run && current.fixed_volume == own_volume)
                {
                    current.fixed_volume = !own_volume;
                    self.dirty = true;
                }
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run && current.held_format != Some(output))
                {
                    current.held_format = Some(output);
                    self.dirty = true;
                }
                if let Some(current) = self.current_run.as_mut().filter(|current| {
                    current.id == run && current.verdict.as_ref() != Some(&verdict)
                }) {
                    // One warning per output and change in a session.
                    if let playback::OutputVerdict::Altered { changes } = &verdict
                        && self
                            .warned
                            .insert((self.settings.audio_output.clone(), changes.clone()))
                    {
                        self.notices.push(PlaybackNotice::Message(
                            crate::settings::presentation::output_altered_notice(changes),
                        ));
                    }
                    current.verdict = Some(verdict);
                    self.dirty = true;
                }
            }
            BackendEvent::Picture { run, size } => {
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run && current.picture != size)
                {
                    current.picture = size;
                    // What follows the playing media learns that it shows a picture.
                    self.current_media_changed = true;
                    self.dirty = true;
                }
            }
            BackendEvent::Tracks { run, tracks } => {
                if let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run && current.tracks != tracks)
                {
                    current.tracks = tracks;
                    self.dirty = true;
                }
            }
            BackendEvent::Buffering { run, percent } => self.accept_buffering(run, percent),
            BackendEvent::Ended { run } => self.accept_ended(run, sample),
            BackendEvent::Transitioned { old_run, new_run } => {
                self.accept_transitioned(old_run, new_run, sample)
            }
            BackendEvent::NextNeeded { run } => {
                if self
                    .current_run
                    .as_ref()
                    .is_some_and(|current| current.id == run)
                    && self.next_plan.is_none()
                {
                    self.replan_next_if_changed();
                }
            }
            BackendEvent::NextQueued { run } => {
                if let Some(plan) = (self.next_plan.as_mut()).filter(|plan| plan.next_run == run) {
                    plan.held = true;
                }
            }
            BackendEvent::StreamBuffers { uri, whole } => {
                // Kept for the streams of the playing track and the next one.
                let current =
                    (self.current_run.as_ref()).and_then(|run| run.resolved_stream.as_ref());
                let next = (self.next_plan.as_ref()).and_then(|plan| match &plan.resolution {
                    NextResolution::Ready(stream) => Some(stream),
                    _ => None,
                });
                let followed = [current, next]
                    .map(|stream| stream.map(|stream| stream.stream.uri().to_owned()));
                let follows = |uri: &str| followed.iter().flatten().any(|followed| followed == uri);
                self.stream_buffers.retain(|kept, _| follows(kept));
                if follows(&uri) {
                    self.stream_buffers.insert(uri, whole);
                }
            }
            BackendEvent::StreamBuffered { uri, file, size } => {
                let current = (self.current_run.as_ref())
                    .and_then(|run| Some((run.resolved_stream.as_ref()?, &run.row)));
                let next = (self.next_plan.as_ref()).and_then(|plan| match &plan.resolution {
                    NextResolution::Ready(stream) => Some((stream, stream.row.as_ref()?)),
                    _ => None,
                });
                if let Some((_, row)) =
                    [current, next].into_iter().flatten().find(|(stream, row)| {
                        stream.stream.uri() == uri && reads_own_file_whole(stream, row)
                    })
                {
                    self.owner()
                        .keep_streamed(row.track.media_uri.clone(), file, size);
                }
            }
            BackendEvent::NextPreparationFailed {
                current_run,
                next_run,
                error,
            } => {
                let Some(plan) = self
                    .next_plan
                    .as_mut()
                    .filter(|plan| plan.current_run == current_run && plan.next_run == next_run)
                else {
                    return;
                };
                let failed = match &plan.resolution {
                    NextResolution::Ready(stream) if plan.failed_local.is_none() => {
                        retried_local(stream, error.kind())
                    }
                    _ => None,
                };
                let media_uri = plan.request.media_uri.clone();
                if failed.is_none() && self.plan_track_for_video(&error) {
                    if error.kind() == FailureKind::Connection
                        && let Some((source, _, _)) = library::source_entity_parts(&media_uri)
                    {
                        self.owner().source_answered(&source, false);
                    }
                    return self.send_backend(BackendCommand::PrepareNext {
                        current_run,
                        next: None,
                    });
                }
                let Some(plan) = self.next_plan.as_mut() else {
                    return;
                };
                let retry = failed.is_some();
                if retry {
                    plan.resolution = NextResolution::Resolving;
                    plan.failed_local = failed.clone();
                } else if error.kind().skippable() {
                    plan.resolution = NextResolution::Unplayable;
                }
                if retry || error.kind().skippable() {
                    self.send_backend(BackendCommand::PrepareNext {
                        current_run,
                        next: None,
                    });
                }
                match failed {
                    Some(failed) => self.resolve_next_plan_candidate(failed),
                    None => {
                        if error.kind() == FailureKind::Connection
                            && let Some((source, _, _)) = library::source_entity_parts(&media_uri)
                        {
                            self.owner().source_answered(&source, false);
                        }
                        if self.tells(&error, &media_uri, true) {
                            self.report_error(error.message().to_string());
                        }
                    }
                }
            }
            BackendEvent::ProcessingApplied {
                output,
                config,
                sample_rate,
                preamp_db,
            } => {
                self.owner()
                    .equalizer_applied(output, config, sample_rate, preamp_db);
            }
            BackendEvent::DefaultOutputChanged { device } => {
                self.owner().default_output_changed(device.clone());
            }
            BackendEvent::ProcessingFailed { output, message } => {
                self.owner().equalizer_failed(output, message.clone());
                self.report_error(message);
            }
            BackendEvent::ProcessingMeter {
                output,
                peak_db,
                spectrum_db,
            } => {
                self.owner().equalizer_meter(output, peak_db, spectrum_db);
            }
            BackendEvent::AudioApplied { volume, muted } => {
                if self.output_volume == volume && self.output_muted == muted {
                    return;
                }
                self.output_volume = volume;
                self.output_muted = muted;
                if self.playback_output.is_local() {
                    self.settings.volume = volume;
                    self.settings.muted = muted;
                }
                self.dirty = true;
            }
            BackendEvent::ReleaseRequested => {
                if self.holds_output && !self.plays_to_output() {
                    self.release_output();
                }
            }
            // The backend holds the output again for a run that waits, as an output setting
            // made it open the run anew: it goes back after a while as before.
            BackendEvent::OutputHeld { .. } => {
                if let Some(run) = self.current_run.as_mut() {
                    run.output_released = false;
                }
            }
            BackendEvent::OutputReturned => {
                if self
                    .failed_run
                    .as_ref()
                    .is_some_and(|failed| failed.awaiting_output && failed.desired_playing)
                {
                    self.set_playing(true, sample);
                }
            }
            BackendEvent::Visualizer { run, levels } => {
                if self
                    .current_run
                    .as_ref()
                    .is_some_and(|current| current.id == run)
                {
                    self.owner().publish_visualizer(run, levels);
                }
            }
            BackendEvent::Error { run, error } => {
                if error.kind() == FailureKind::ModeBlocked {
                    self.owner().block_full_mode();
                }
                if self.rejoin_live(run, sample) {
                    return;
                }
                let Some(current) = self
                    .current_run
                    .as_ref()
                    .filter(|current| current.id == run)
                else {
                    return;
                };
                if current.failed_local.is_none()
                    && let Some(failed) = current
                        .resolved_stream
                        .as_ref()
                        .and_then(|stream| retried_local(stream, error.kind()))
                {
                    return self.resolve_next_candidate(failed);
                }
                let unanswered = (error.kind() == FailureKind::Connection)
                    .then(|| streamed_source(current))
                    .flatten();
                if self.play_track_for_video(&error) {
                    if let Some(source) = unanswered {
                        self.owner().source_answered(&source, false);
                    }
                    return;
                }
                let Some(current) = self.current_run.as_ref() else {
                    return;
                };
                let failed = FailedRun {
                    desired_playing: current.desired_playing,
                    awaiting_output: error.kind() == FailureKind::Output,
                };
                if failed.awaiting_output {
                    // The track keeps its place, paused, and plays on when its output is
                    // back; the listener hears why it stopped.
                    self.dirty = true;
                    self.finish_current(RunEndReason::Stopped, sample);
                    self.report_error(error.message().to_string());
                    self.failed_run = Some(failed);
                    self.restored_paused = true;
                    return;
                }
                if error.kind() == FailureKind::Connection
                    && let Some(source) = streamed_source(current)
                {
                    self.owner().source_answered(&source, false);
                }
                let told = self.tells(&error, &current.row.track.media_uri, current.advanced);
                self.dirty = true;
                self.finish_current(RunEndReason::Failed, sample);
                if told {
                    self.report_error(error.message().to_string());
                }
                if !self.skip_unplayable(error.kind(), failed.desired_playing) {
                    self.failed_run = Some(failed);
                    self.last_error = Some(error.message().to_string());
                }
            }
            BackendEvent::OperationFailed { run, error } => {
                if run.is_some() && run != self.current_run() {
                    return;
                }
                self.report_error(error.message().to_string());
            }
            BackendEvent::TransportRejected {
                run,
                requested_playing,
                error,
            } => {
                let Some(current) = self
                    .current_run
                    .as_mut()
                    .filter(|current| current.id == run)
                else {
                    return;
                };
                let observed_playing = matches!(
                    current.status,
                    TransportStatus::Playing | TransportStatus::Buffering
                );
                let view_changed = current.desired_playing == requested_playing
                    && current.desired_playing != observed_playing;
                if view_changed {
                    current.desired_playing = observed_playing;
                }

                self.report_error(error.message().to_string());
                self.dirty |= view_changed;
            }
        }
    }

    pub(super) fn complete_auto_dj(
        &mut self,
        seed_run: Option<RunId>,
        seed_media_uri: &str,
        load: library::QueueLoad,
        sample: &ClockSample,
    ) -> Result<bool, SequenceError> {
        if self.external.is_some() {
            return Ok(false);
        }
        if !self.auto_dj_in_flight.as_ref().is_some_and(|request| {
            request.seed_run == seed_run && request.seed_media_uri == seed_media_uri
        }) {
            return Ok(false);
        }
        self.auto_dj_in_flight = None;
        if !self.auto_dj_enabled
            || self.sequence.selected_index().is_none()
            || self.sequence.remaining_after_selected() >= self.auto_dj_refill_threshold
        {
            self.dirty = true;
            return Ok(true);
        }
        self.apply_batch(
            crate::playback::PlayRequest::from_input(load, QueuePlacement::End),
            sample,
        )?;
        Ok(true)
    }

    pub(super) fn complete_auto_dj_candidates(
        &mut self,
        seed_run: Option<RunId>,
        seed_media_uri: &str,
        mut candidates: Vec<library::TrackKey>,
        requested_count: usize,
        sample: &ClockSample,
    ) -> Result<bool, SequenceError> {
        candidates.truncate(requested_count);
        if candidates.is_empty() {
            return Ok(self.auto_dj_unavailable(seed_run, seed_media_uri, None));
        }
        self.complete_auto_dj(
            seed_run,
            seed_media_uri,
            library::QueueLoad::track_keys(candidates, QueueProvenance::AutoDj),
            sample,
        )
    }

    pub(super) fn auto_dj_unavailable(
        &mut self,
        seed_run: Option<RunId>,
        seed_media_uri: &str,
        error: Option<String>,
    ) -> bool {
        if !self
            .auto_dj_in_flight
            .as_ref()
            .is_some_and(|key| key.seed_run == seed_run && key.seed_media_uri == seed_media_uri)
        {
            return false;
        }
        self.auto_dj_in_flight = None;
        self.auto_dj_waiting_for_continuation = false;
        if let Some(error) = error {
            self.report_error(error);
        }
        self.dirty = true;
        true
    }

    fn apply_batch(
        &mut self,
        request: crate::playback::PlayRequest,
        _sample: &ClockSample,
    ) -> Result<(), SequenceError> {
        let replacing = matches!(request.placement, QueuePlacement::Replace { .. });
        let loading_changed = !self.queue_loading;
        self.queue_loading = true;
        if self.pending_queue.is_some() && !replacing {
            self.deferred_queue.push_back(Command::ApplyQueue(request));
            self.dirty |= loading_changed;
            return Ok(());
        }
        if replacing {
            self.queue_transport = None;
        }
        let completion = match request.placement {
            QueuePlacement::Replace { .. } => QueueCompletion::Replace {
                superseded: self.deferred_queue.len(),
            },
            QueuePlacement::AfterCurrent => QueueCompletion::Insert {
                target: self
                    .sequence
                    .selected_index()
                    .and_then(|index| self.sequence.id_at(index))
                    .map_or(QueueReorderTarget::End, |id| {
                        QueueReorderTarget::AfterOccurrence(id.0)
                    }),
            },
            QueuePlacement::End => QueueCompletion::Insert {
                target: QueueReorderTarget::End,
            },
        };
        self.request_queue(request, completion);
        Ok(())
    }

    pub(super) fn queue_loading(&self) -> bool {
        self.queue_loading || !self.candidate_tasks.is_empty()
    }

    fn request_queue(
        &mut self,
        request: crate::playback::PlayRequest,
        completion: QueueCompletion,
    ) {
        let id = self.next_queue_request;
        self.next_queue_request = id.wrapping_add(1);
        self.queue_loading = true;
        self.cancel_queue_read();
        let owner = self.owner();
        let catalog = owner.catalog.clone();
        let playback = self.playback.clone();
        let shuffled = self.sequence.shuffle_enabled();
        let task = owner.runtime.spawn(async move {
            let result = request
                .prepare(&catalog, shuffled, super::random_u64())
                .await;
            playback.post(move |player, sample| {
                if let Err(error) = player.complete_queue(id, result, sample) {
                    player.report_error(error.to_string());
                }
            });
        });
        self.pending_queue = Some((id, completion, task));
        self.dirty = true;
    }

    pub(super) fn hydrate_queue(&mut self) {
        if (self.external.is_some() && !self.sequence.refreshing_metadata())
            || self.pending_queue.is_some()
            || self.pending_hydration.is_some()
        {
            return;
        }
        let Some(entries) = self.sequence.read_request() else {
            self.dirty |= self.queue_loading;
            self.queue_loading = false;
            return;
        };
        let owner = self.owner();
        let catalog = owner.catalog.clone();
        let playback = self.playback.clone();
        self.pending_hydration = Some(owner.runtime.spawn(async move {
            let requested = entries
                .iter()
                .enumerate()
                .map(|(position, (_, entry))| (position, entry.clone()))
                .collect::<Vec<_>>();
            // An entry whose track the Store no longer holds has no row and keeps the one it has.
            let result = catalog
                .queue_rows_for_entries(&requested, &library::ReadCancellation::new())
                .await
                .map(|rows| {
                    rows.iter()
                        .map(|row| (entries[row.position].0, row.track.clone()))
                        .collect()
                })
                .map_err(crate::string_error);
            playback.post(move |player, sample| player.complete_queue_metadata(result, sample));
        }));
    }

    fn complete_queue_metadata(
        &mut self,
        result: Result<Vec<(OccurrenceId, library::TrackView)>, String>,
        sample: &ClockSample,
    ) {
        self.pending_hydration = None;
        match result {
            Ok(rows) => self.dirty |= self.sequence.hydrate(rows),
            Err(error) => self.report_error(error),
        }
        if self.external.is_some() {
            return;
        }
        if matches!(
            self.pending_queue,
            Some((_, QueueCompletion::Replace { .. }, _))
        ) {
            return;
        }
        if self.current_run.is_none()
            && matches!(
                self.queue_transport,
                Some(TransportStatus::Playing | TransportStatus::Paused)
            )
            && !self.restored_paused
        {
            self.begin_selected_run();
            if self.queue_transport == Some(TransportStatus::Paused) {
                self.set_playing(false, sample);
            }
        } else {
            // A pair made or removed while its track plays.
            self.play_video_stream();
            self.replan_next_if_changed();
        }
        if self.current_run.is_some() {
            self.queue_transport = None;
        }
    }

    /// Stops the current run: its entry left the queue.
    fn stop_queue_run(&mut self, sample: &ClockSample) {
        if let Some(run) = &self.current_run {
            self.send_backend(BackendCommand::Stop { run: run.id });
        }
        self.finish_current(RunEndReason::Stopped, sample);
    }

    /// Ends the current run for a track someone picked in its place. On this device the run stays
    /// in the player until the step ends, so a track started in the same step replaces it (and
    /// fades in over it where tracks crossfade); else it stops then.
    fn skip_current(&mut self, sample: &ClockSample) {
        if let Some(run) = self.current_run.as_ref() {
            let id = run.id;
            if run.backend_loaded && self.playback_output.is_local() {
                if joins::skip_fade_millis(&self.settings) > 0 {
                    // It plays on into nothing: what was to follow it is no longer the plan.
                    self.send_backend(BackendCommand::PrepareNext {
                        current_run: id,
                        next: None,
                    });
                }
                self.leaving = Some(id);
            } else {
                self.send_backend(BackendCommand::Stop { run: id });
            }
        }
        self.finish_current(RunEndReason::ManualSkip, sample);
    }

    /// Stops the run a track change left in the player.
    fn stop_leaving(&mut self) {
        if let Some(run) = self.leaving.take() {
            self.send_backend(BackendCommand::Stop { run });
        }
    }

    fn edit_queue(&mut self, edit: impl FnOnce(&mut Sequence)) {
        edit(&mut self.sequence);
        if let (Some(run), Some(row)) = (self.current_run.as_mut(), self.sequence.selected()) {
            run.row = row.clone();
            if let Some(stream) = &mut run.resolved_stream {
                stream.row = Some(row.clone());
            }
        }
    }

    fn changed_queue(&mut self, changed: bool, stop: bool, sample: &ClockSample) {
        self.dirty = true;
        if changed {
            if stop {
                self.queue_transport = Some(TransportStatus::Stopped);
                self.stop_queue_run(sample);
            } else {
                self.skip_current(sample);
            }
            self.restored_paused = false;
            if !stop && self.queue_transport != Some(TransportStatus::Stopped) {
                self.begin_selected_run();
                if self.queue_transport == Some(TransportStatus::Paused) {
                    self.set_playing(false, sample);
                }
            }
            self.current_media_changed = true;
        } else {
            self.replan_next_if_changed();
        }
        self.sequence.persist_state();
        if self.sequence.selected_index().is_none() {
            self.auto_dj_in_flight = None;
            self.auto_dj_waiting_for_continuation = false;
        }
        self.maybe_request_auto_dj();
    }

    pub(super) fn complete_queue(
        &mut self,
        id: u64,
        result: Result<super::commands::QueueBatch, String>,
        sample: &ClockSample,
    ) -> Result<bool, SequenceError> {
        let Some((_, completion, task)) =
            self.pending_queue.take_if(|(pending, _, _)| *pending == id)
        else {
            return Ok(false);
        };
        task.abort();
        match result {
            Err(error) => {
                self.queue_loading = false;

                self.report_error(error);
                self.dirty = true;
            }
            Ok(page) => match completion {
                QueueCompletion::Replace { superseded } => {
                    self.deferred_queue
                        .drain(..superseded.min(self.deferred_queue.len()));
                    self.skip_current(sample);
                    self.sequence.add_page(page, QueueReorderTarget::End, true);
                    self.restored_paused = false;
                    self.changed_queue(true, false, sample);
                }
                QueueCompletion::Insert { target } => {
                    let advance =
                        self.auto_dj_waiting_for_continuation && self.current_run.is_none();
                    let had_current = self.sequence.selected_index().is_some();
                    self.edit_queue(|sequence| sequence.add_page(page, target, false));
                    if advance {
                        self.sequence.advance_index(false);
                        self.auto_dj_waiting_for_continuation = false;
                    }
                    self.changed_queue(advance || !had_current, false, sample)
                }
            },
        };
        if self.current_run.is_some() {
            self.queue_transport = None;
        }
        while self.pending_queue.is_none()
            && let Some(command) = self.deferred_queue.pop_front()
        {
            self.handle_command(command, sample)?;
        }
        Ok(true)
    }

    pub(super) fn activate_context(
        &mut self,
        context_id: &str,
        track_key: library::TrackKey,
        source_rank: usize,
        sample: &ClockSample,
    ) -> bool {
        let Some(index) = self
            .sequence
            .context_index(context_id, track_key, source_rank)
        else {
            return false;
        };
        self.activate_index(index, sample);
        true
    }

    fn activate(&mut self, position: &usize, sample: &ClockSample) {
        self.activate_index(*position, sample)
    }

    fn activate_index(&mut self, index: usize, sample: &ClockSample) {
        if index >= self.sequence.total() {
            return;
        }
        self.cancel_candidate_tasks(true);
        self.restored_paused = false;
        self.dirty = true;
        self.skip_current(sample);
        if !self.sequence.activate_index(index) {
            return;
        }
        self.begin_selected_run();
    }

    fn remove(&mut self, id: &usize, sample: &ClockSample) {
        self.remove_many(&QueueSelection::Positions(vec![*id]), sample)
    }
    fn remove_many(&mut self, selection: &QueueSelection, sample: &ClockSample) {
        let previous = self
            .sequence
            .selected_index()
            .and_then(|i| self.sequence.id_at(i));
        let removing_current = previous.is_some_and(|id| match selection {
            QueueSelection::Positions(positions) => positions
                .iter()
                .any(|&i| self.sequence.id_at(i) == Some(id)),
            QueueSelection::Occurrences(ids) => ids.contains(&id.0),
        });
        if removing_current {
            self.skip_current(sample);
        }
        self.edit_queue(|sequence| sequence.remove(selection));
        self.changed_queue(removing_current, false, sample);
    }
    /// Removes the entries of tracks Delete permanently deleted. A queue another device or a
    /// room holds stays theirs.
    pub(super) fn tracks_deleted(&mut self, tracks: &[library::TrackKey], sample: &ClockSample) {
        if self.external.is_some() || self.following.is_some() {
            return;
        }
        let gone = self.sequence.holding(tracks);
        if !gone.is_empty() {
            self.remove_many(&QueueSelection::Occurrences(gone), sample);
        }
    }
    /// Compares the queue with the saved one once its edits are saved: a Write that deleted or
    /// moved saved entries, which a forgotten source or a missed change did, wrote the truth.
    /// A queue another device or a room holds is never saved, so it stays theirs.
    fn reread_membership(&mut self) {
        if self.external.is_some() || self.following.is_some() {
            return;
        }
        if let Some(update) = self.take_queue_persistence() {
            self.owner().save_queue(update);
        }
        let entries = (0..self.sequence.total())
            .filter_map(|i| {
                Some((
                    self.sequence.id_at(i)?.0,
                    self.sequence.entry_at(i)?.track_key,
                ))
            })
            .collect();
        let _ = (self.owner().store_sender).try_send(super::PlaybackStoreWork::Membership(entries));
    }

    /// Entries the saved queue lost leave; entries whose saved track moved follow it.
    pub(super) fn saved_membership(
        &mut self,
        moves: &[(u64, library::TrackKey, Option<library::TrackKey>)],
        sample: &ClockSample,
    ) {
        let rekeys = (moves.iter())
            .filter_map(|(_, old, new)| Some((*old, (*new)?)))
            .collect::<Vec<_>>();
        let mut changed = false;
        self.edit_queue(|sequence| changed = sequence.rekey_tracks(&rekeys));
        self.dirty |= changed;
        let gone = (moves.iter())
            .filter_map(|(id, _, new)| new.is_none().then_some(*id))
            .collect::<Vec<_>>();
        let current = (self.sequence.selected_index())
            .and_then(|i| self.sequence.id_at(i))
            .is_some_and(|id| gone.contains(&id.0));
        if current {
            self.stop_queue_run(sample)
        }
        self.edit_queue(|sequence| sequence.forget(&QueueSelection::Occurrences(gone)));
        self.changed_queue(current, true, sample);
    }
    fn reorder(
        &mut self,
        selection: &QueueSelection,
        target: &QueueReorderTarget,
        sample: &ClockSample,
    ) {
        self.edit_queue(|sequence| sequence.reorder(selection, target));
        self.changed_queue(false, false, sample)
    }
    fn insert(&mut self, input: library::QueueLoad, target: &QueueReorderTarget) {
        if self.current_run.is_none() {
            self.queue_transport.get_or_insert(TransportStatus::Stopped);
        }
        self.request_queue(
            crate::playback::PlayRequest::from_input(input, QueuePlacement::End),
            QueueCompletion::Insert {
                target: match target {
                    QueueReorderTarget::Before(i) => self
                        .sequence
                        .id_at(*i)
                        .map_or(QueueReorderTarget::End, |id| {
                            QueueReorderTarget::BeforeOccurrence(id.0)
                        }),
                    QueueReorderTarget::After(i) => self
                        .sequence
                        .id_at(*i)
                        .map_or(QueueReorderTarget::End, |id| {
                            QueueReorderTarget::AfterOccurrence(id.0)
                        }),
                    target => target.clone(),
                },
            },
        )
    }
    fn clear(&mut self, include_current: bool, sample: &ClockSample) {
        let previous = self.sequence.selected_index();
        if include_current {
            self.stop_queue_run(sample)
        }
        self.cancel_queue_read();
        self.queue_loading = false;
        self.deferred_queue.clear();
        let removing_current = include_current || self.sequence.selected_index().is_none();
        if removing_current {
            self.sleep_timer = None;
        }
        self.edit_queue(|sequence| sequence.clear(removing_current));
        if !removing_current {
            self.auto_dj_in_flight = None;
            self.auto_dj_held = self.selected_occurrence();
        }
        self.changed_queue(removing_current && previous.is_some(), true, sample);
    }

    fn play_pause(&mut self, sample: &ClockSample) {
        let playing = self
            .current_run
            .as_ref()
            .is_some_and(|run| run.desired_playing);
        self.set_playing(!playing, sample)
    }

    fn set_playing(&mut self, desired_playing: bool, sample: &ClockSample) {
        if desired_playing {
            self.live_rejoins = 0;
            // A paused radio stream holds what it played when it paused. Playing joins the
            // stream again, where it is now.
            if let Some(run) = self.current_run.as_ref().filter(|run| {
                run.live && run.backend_loaded && run.status == TransportStatus::Paused
            }) {
                let run = run.id;
                self.dirty = true;
                self.send_backend(BackendCommand::Stop { run });
                self.finish_current(RunEndReason::Stopped, sample);
                self.begin_selected_run();
                return;
            }
        }
        if self.pending_queue.is_some() || self.pending_hydration.is_some() {
            self.queue_transport = Some(if desired_playing {
                TransportStatus::Playing
            } else {
                TransportStatus::Paused
            });
        }
        let Some(run) = self.current_run.as_mut() else {
            if !desired_playing {
                if let Some(failed) = self.failed_run.as_mut() {
                    failed.desired_playing = false;
                }
                return;
            }
            self.restored_paused = false;
            self.dirty = true;
            self.begin_selected_run();
            return;
        };
        let command = match run.status {
            TransportStatus::Resolving => {
                if run.desired_playing == desired_playing {
                    return;
                }
                run.desired_playing = desired_playing;
                self.dirty = true;
                return;
            }
            TransportStatus::Paused => {
                if !desired_playing {
                    if !run.desired_playing {
                        return;
                    }
                    run.desired_playing = false;
                    BackendCommand::Pause { run: run.id }
                } else {
                    run.desired_playing = true;
                    if !run.backend_loaded
                        && let Some(stream) = run.resolved_stream.clone()
                    {
                        run.status = TransportStatus::Buffering;
                        run.backend_loaded = true;
                        let run_id = run.id;
                        self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
                        self.start_current(run_id, stream);

                        self.dirty = true;
                        return;
                    }
                    run.output_released = false;
                    BackendCommand::Play { run: run.id }
                }
            }
            TransportStatus::Playing | TransportStatus::Buffering => {
                if run.desired_playing == desired_playing {
                    return;
                }
                run.desired_playing = desired_playing;
                if desired_playing {
                    BackendCommand::Play { run: run.id }
                } else {
                    BackendCommand::Pause { run: run.id }
                }
            }
            TransportStatus::Stopped | TransportStatus::Failed => {
                return;
            }
        };

        self.send_backend(command);
        // Where it paused, and that it plays or not, is saved as it changes.
        self.sequence.persist_state();
        self.dirty = true;
    }

    fn stop(&mut self, sample: &ClockSample, reset_position: bool) {
        self.failed_run = None;
        self.sleep_timer = None;
        if self.pending_queue.is_some() || self.pending_hydration.is_some() {
            self.queue_transport = Some(TransportStatus::Stopped);
        }
        let Some(run) = self.current_run.as_ref().map(|run| run.id) else {
            if !reset_position || (self.sequence.progress_millis() == 0 && !self.restored_paused) {
                return;
            }
            self.restored_paused = false;
            self.sequence.set_progress_millis(0);

            self.sequence.persist_state();
            self.dirty = true;
            return;
        };
        self.cancel_candidate_tasks(true);
        self.dirty = true;
        self.send_backend(BackendCommand::Stop { run });
        self.finish_current(RunEndReason::Stopped, sample);
        if reset_position {
            self.sequence.set_progress_millis(0);
        }
        self.sequence.persist_state();
    }

    pub(super) fn shutdown(&mut self, sample: &ClockSample) {
        self.cancel_candidate_tasks(false);
        self.auto_dj_in_flight = None;
        self.auto_dj_waiting_for_continuation = false;
        self.dirty = true;
        self.stop_leaving();
        if let Some(run) = self.current_run.as_ref() {
            self.send_backend(BackendCommand::Stop { run: run.id });
        }
        self.finish_current(RunEndReason::Stopped, sample);
        self.sequence.persist_state();
    }

    fn next(&mut self, sample: &ClockSample) {
        self.restored_paused = false;
        self.dirty = true;
        let reserved = self.next_plan.clone();
        self.cancel_candidate_tasks(true);
        self.skip_current(sample);
        let sleep = self.sleep_track_ended();
        let next_position = self.sequence.advance_index(false);
        let Some(next_position) = next_position else {
            self.auto_dj_waiting_for_continuation = true;
            self.maybe_request_auto_dj();
            return;
        };
        self.next_plan =
            reserved.filter(|plan| Some(plan.occurrence) == self.sequence.id_at(next_position));
        self.promote_or_begin(next_position, !sleep);
    }

    fn previous(&mut self, sample: &ClockSample) {
        if self.position_millis() > 10_000 {
            return self.seek(0);
        }
        let Some(index) = self.sequence.previous_index() else {
            return self.seek(0);
        };
        self.restored_paused = false;
        self.dirty = true;
        self.cancel_candidate_tasks(true);
        self.skip_current(sample);
        self.sequence.activate_index(index);
        self.begin_selected_run();
    }

    fn seek(&mut self, position_millis: u64) {
        let Some(run) = self.current_run.as_ref() else {
            self.sequence.set_progress_millis(position_millis);

            self.sequence.persist_state();
            self.dirty = true;
            return;
        };
        if !run.seekable && position_millis != 0 {
            return;
        }
        let (run, loaded) = (run.id, run.backend_loaded);
        if loaded {
            self.send_backend(BackendCommand::Seek {
                run,
                position_millis,
            });
            if let Some(current) = self.current_run.as_mut() {
                current.seeking = true;
            }
        } else {
            // Nothing plays this run yet; its start uses the stored position.
            self.sequence.set_progress_millis(position_millis);
            self.sequence.persist_state();
            self.dirty = true;
        }
        self.notices.push(PlaybackNotice::PositionDiscontinuity(
            PositionDiscontinuity {
                run,
                position_millis,
            },
        ));
    }

    fn accept_seekable(&mut self, run: RunId, seekable: bool) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        if current.seekable == seekable || current.live {
            return;
        }
        current.seekable = seekable;
        self.dirty = true;
    }

    fn set_output(&mut self, volume: f64, muted: bool) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if (self.output_volume, self.output_muted) == (volume, muted) {
            return;
        }
        (self.output_volume, self.output_muted) = (volume, muted);
        if self.playback_output.is_local() {
            (self.settings.volume, self.settings.muted) = (volume, muted);
        }
        self.send_backend(BackendCommand::SetOutputVolume {
            volume,
            volume_scale: self.settings.volume_scale,
            muted,
        });
        self.dirty = true;
    }

    fn save_output(&mut self, volume: f64, muted: bool) {
        self.set_output(volume, muted);
        if self.playback_output.is_local() {
            self.owner().persist_output(
                self.settings.volume,
                self.settings.muted,
                self.settings.audio_output.clone(),
            );
        }
    }

    fn set_repeat(&mut self, repeat: QueueRepeatMode) {
        if self.sequence.repeat_mode() == repeat {
            return;
        }
        self.sequence.set_repeat_mode(repeat);
        self.dirty = true;
        self.replan_next_if_changed();
        self.maybe_request_auto_dj();
    }

    fn set_shuffle(&mut self, enabled: bool, seed: u64) {
        if self.sequence.shuffle_enabled() == enabled {
            return;
        }
        self.edit_queue(|sequence| sequence.shuffle(enabled, seed));
        self.dirty = true;
        self.replan_next_if_changed();
    }

    fn set_auto_dj(&mut self, enabled: bool, refill_threshold: usize) {
        let refill_threshold = refill_threshold.max(1);
        if self.auto_dj_enabled == enabled && self.auto_dj_refill_threshold == refill_threshold {
            return;
        }
        self.auto_dj_enabled = enabled;
        self.auto_dj_refill_threshold = refill_threshold;
        if !enabled {
            self.auto_dj_in_flight = None;
            self.auto_dj_waiting_for_continuation = false;
            self.auto_dj_held = None;
        }
        self.dirty = true;
        self.maybe_request_auto_dj();
    }

    fn update_settings(&mut self, mut settings: PlaybackSettings) {
        settings.sanitize();
        if settings == self.settings {
            return;
        }
        let normalization_enabled = self.settings.loudness_normalization
            == playback::LoudnessNormalization::Off
            && settings.loudness_normalization != playback::LoudnessNormalization::Off;
        let playback_rate = settings.effective_playback_rate();
        let playback_rate_changed = playback_rate != self.settings.effective_playback_rate();
        let output_changed = settings.volume != self.settings.volume
            || settings.volume_scale != self.settings.volume_scale
            || settings.muted != self.settings.muted;
        let output_reopens = settings.audio_output != self.settings.audio_output
            || settings.bit_perfect() != self.settings.bit_perfect();
        let audio_configuration_changed = settings.loudness_normalization
            != self.settings.loudness_normalization
            || settings.loudness_normalization_scope != self.settings.loudness_normalization_scope
            || settings.ebu_r128_target_lufs != self.settings.ebu_r128_target_lufs
            || output_reopens
            || settings.preserve_pitch != self.settings.preserve_pitch
            || settings.audio_fade_on_status_change != self.settings.audio_fade_on_status_change
            || settings.visualizer_ignore_volume != self.settings.visualizer_ignore_volume;
        let visualizer_fft_changed =
            settings.visualizer_fft_size != self.settings.visualizer_fft_size;
        let plays_videos = self.plays_videos();
        self.settings = settings.clone();
        self.dirty = true;
        // The output opens anew and says again what it does with the stream.
        if output_reopens && let Some(current) = self.current_run.as_mut() {
            current.verdict = None;
            current.held_format = None;
        }
        if self.plays_videos() != plays_videos {
            self.send_picture_enabled();
            self.play_video_stream();
        }
        if self.playback_output.is_local() {
            self.output_volume = settings.volume;
            self.output_muted = settings.muted;
        }
        if visualizer_fft_changed
            || (self.playback_output.is_local() && audio_configuration_changed)
        {
            self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
        } else if self.playback_output.is_local() && output_changed {
            self.send_backend(BackendCommand::SetOutputVolume {
                volume: settings.volume,
                volume_scale: settings.volume_scale,
                muted: settings.muted,
            });
        }
        if self.playback_output.is_local() && playback_rate_changed {
            self.send_backend(BackendCommand::SetPlaybackRate(playback_rate));
        }
        if normalization_enabled {
            self.replan_next(true);
        } else {
            self.replan_next_if_changed();
        }
    }

    fn stream_inputs_changed(&mut self) {
        self.replan_next(true);
    }

    /// The playing track's server stream would now be another: it resolves again while this
    /// one plays on, and goes on from where it is. A copy on this device plays on.
    fn resolve_current_again(&mut self, media_uri: &str) {
        let Some(current) = self.current_run.as_mut().filter(|current| {
            current.row.track.media_uri == media_uri
                && current
                    .resolved_stream
                    .as_ref()
                    .is_some_and(|stream| !stream.stream.local_input)
        }) else {
            return;
        };
        current.resolving_again = true;
        let (run, row) = (current.id, current.row.clone());
        self.resolve_current(run, &row);
    }

    fn current_stream_resolved(
        &mut self,
        run: RunId,
        mut stream: PreparedStream,
        sound: Option<Sound>,
    ) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        stream.row = Some(current.row.clone());
        // The tracks someone chose for this file stay chosen.
        if let Some(playing) = &current.resolved_stream {
            stream.tracks = playing.tracks.clone();
        }
        current.sound = sound;
        let desired_playing = current.desired_playing;
        if !desired_playing {
            current.status = TransportStatus::Paused;
            current.resolved_stream = Some(stream);
            // A stream that replaces a loaded one starts when playback does.
            current.backend_loaded = false;
            self.decide_join();
            self.dirty = true;
            return;
        }
        current.status = TransportStatus::Buffering;
        current.resolved_stream = Some(stream.clone());
        current.backend_loaded = true;
        // The next stream goes to the player with this one, joined by what is known now.
        self.decide_join();
        self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
        self.start_current(run, stream);

        self.dirty = true;
    }

    fn prepared_next(&self, current_run: RunId) -> Option<PreparedNext> {
        self.next_plan.as_ref().and_then(|plan| {
            if plan.current_run != current_run {
                return None;
            }
            let NextResolution::Ready(stream) = &plan.resolution else {
                return None;
            };
            Some(PreparedNext::new(
                plan.next_run,
                stream.clone(),
                plan.transition,
            ))
        })
    }

    fn accept_started(&mut self, run: RunId, sample: &ClockSample) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        self.consecutive_skips = 0;
        current.backend_loaded = true;
        // The stream that started came from its server, which answers.
        if let (Some(source), Some(owner)) = (streamed_source(current), self.owner.upgrade()) {
            owner.source_answered(&source, true);
        }
        if current.started_at_unix_seconds.is_some() {
            if current.status != TransportStatus::Buffering {
                return;
            }
            current.status = TransportStatus::Playing;
            current.last_monotonic_millis = Some(sample.monotonic_millis);
            self.dirty = true;
            return;
        }
        self.dirty = true;
        self.mark_started(sample);
    }

    fn accept_state(&mut self, run: RunId, state: BackendState, sample: &ClockSample) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        current.advance_clock(sample.monotonic_millis);
        let status = match state {
            BackendState::Stopped => TransportStatus::Stopped,
            BackendState::Buffering => TransportStatus::Buffering,
            BackendState::Paused => TransportStatus::Paused,
            BackendState::Playing => TransportStatus::Playing,
        };
        if current.status == status {
            return;
        }
        current.status = status;
        if current.live {
            match status {
                TransportStatus::Buffering if current.heard_from_millis.is_some() => {
                    current.stalled = true;
                }
                _ => {}
            }
        }
        self.dirty = true;
        self.qualify_current();
        if status == TransportStatus::Paused {
            self.sequence.persist_state();
        }
    }

    fn accept_position(&mut self, run: RunId, millis: u64, sample: &ClockSample) {
        // A stream's consumer plays behind what the engine sent it: the place is what it hears.
        let lag = (self.playback_output.stream_device())
            .and_then(|stream| playback::streams().get(stream))
            .map_or(0, |stream| stream.lag_millis());
        let millis = millis.saturating_sub(lag);
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        let clock_changed = current.position_observed_at_millis != sample.monotonic_millis;
        current.position_observed_at_millis = sample.monotonic_millis;
        current.advance_clock(sample.monotonic_millis);
        // A station's song with a known beginning is followed by the clock, not by the time
        // listened.
        let playhead_millis = match current.song_place(sample.monotonic_millis) {
            Some(place) => place,
            None if current.duration_millis == 0 => millis,
            None => millis.min(current.duration_millis),
        };
        let changed = self.sequence.progress_millis() != playhead_millis;
        if std::mem::take(&mut current.seeking) {
            self.sequence.persist_state();
        }
        if !changed && current.status == TransportStatus::Paused {
            return;
        }
        // A crash loses at most ten seconds of the place in the track.
        if self.sequence.progress_millis() / 10_000 != playhead_millis / 10_000 {
            self.sequence.persist_state();
        }
        if current.audible_millis > 0 {
            self.sequence.mark_played();
        }
        self.sequence.set_progress_millis(playhead_millis);
        self.dirty |= changed || clock_changed;
        self.qualify_current();
    }

    fn accept_duration(&mut self, run: RunId, millis: u64) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run)
        else {
            return;
        };
        if millis == 0 || current.duration_millis == millis || current.live {
            return;
        }
        current.duration_millis = millis;
        self.dirty = true;
    }

    fn accept_buffering(&mut self, run: RunId, percent: u8) {
        if !self
            .current_run
            .as_ref()
            .is_some_and(|current| current.id == run)
        {
            return;
        }
        // The level is kept only while a refill is under way.
        self.buffering_percent = (percent < 100).then_some(percent);
        self.dirty = true;
    }

    fn accept_ended(&mut self, run: RunId, sample: &ClockSample) {
        if !self
            .current_run
            .as_ref()
            .is_some_and(|current| current.id == run)
        {
            return;
        }
        if self.rejoin_live(run, sample) {
            return;
        }
        let desired_playing = self
            .current_run
            .as_ref()
            .is_some_and(|current| current.desired_playing);
        self.dirty = true;
        let reserved = self.next_plan.clone();
        self.finish_current(RunEndReason::Completed, sample);
        let sleep = self.sleep_track_ended();
        let next = self.sequence.advance_index(true);
        if let Some(next) = next {
            self.next_plan =
                reserved.filter(|plan| Some(plan.occurrence) == self.sequence.id_at(next));
            self.promote_or_begin(next, desired_playing && !sleep);
            self.advanced();
        } else {
            self.auto_dj_waiting_for_continuation = true;
            self.maybe_request_auto_dj();
        }
    }

    /// Records the song a radio station announced, as it ends or the station stops, once half
    /// a minute of it was heard: it scrobbles as the scrobbling settings say. Nothing tells how
    /// long the song is, so the time heard stands for it.
    fn heard_song(&mut self, sample: &ClockSample) {
        let Some(current) = self.current_run.as_mut().filter(|run| run.live) else {
            return;
        };
        current.advance_clock(sample.monotonic_millis);
        let Some((started_at, local_period, heard_before)) = current.song_heard_from.take() else {
            return;
        };
        let heard = current.audible_millis.saturating_sub(heard_before);
        let Some(song) = current.announced().filter(|_| heard >= 30_000) else {
            return;
        };
        let listen = library::ListenWrite {
            external_id: Some(format!("{}:{started_at}", current.play_id)),
            media_uri: library::station_song_uri(&song.artist, &song.title),
            title: song.title,
            artist: song.artist,
            album: String::new(),
            duration_millis: heard as i64,
            disc_number: None,
            track_number: None,
            year: None,
            release_date: None,
            source_format: None,
            musicbrainz_recording_id: None,
            musicbrainz_release_track_id: None,
            started_at,
            local_period,
            listened_millis: heard as i64,
            skipped: false,
        };
        self.owner().record_activity(None, Box::new(listen));
    }

    /// A radio stream that ended or failed while it should play joins again: a station has no
    /// end. Three joins in a row that were not heard for ten seconds give up, and the failure
    /// shows.
    fn rejoin_live(&mut self, run: RunId, sample: &ClockSample) -> bool {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run && current.live && current.desired_playing)
        else {
            return false;
        };
        current.advance_clock(sample.monotonic_millis);
        if current.audible_millis >= 10_000 {
            self.live_rejoins = 0;
        }
        if self.live_rejoins >= 3 {
            return false;
        }
        self.live_rejoins += 1;
        self.dirty = true;
        self.send_backend(BackendCommand::Stop { run });
        self.finish_current(RunEndReason::Stopped, sample);
        self.begin_selected_run();
        true
    }

    fn accept_transitioned(&mut self, old_run: RunId, new_run: RunId, sample: &ClockSample) {
        let current_run = self.current_run.as_ref().map(|current| current.id);
        if current_run == Some(new_run) {
            return;
        }
        if current_run != Some(old_run) {
            self.send_backend(BackendCommand::Stop { run: new_run });
            return;
        }
        let desired_playing = self
            .current_run
            .as_ref()
            .is_none_or(|current| current.desired_playing);
        if !self
            .next_plan
            .as_ref()
            .is_some_and(|plan| plan.current_run == old_run && plan.next_run == new_run)
        {
            self.send_backend(BackendCommand::Stop { run: new_run });
            self.accept_ended(old_run, sample);
            return;
        }
        let Some(position) = self
            .next_plan
            .as_ref()
            .and_then(|plan| self.sequence.index_of(plan.occurrence))
        else {
            return;
        };
        let Some(plan) = self.next_plan.clone() else {
            return;
        };
        self.dirty = true;
        self.finish_current(RunEndReason::Completed, sample);
        let desired_playing = desired_playing && !self.sleep_track_ended();
        if !self.sequence.activate_backend(position) {
            return;
        }
        self.install_reserved_run(&plan, position, desired_playing);
        if let Some(current) = self.current_run.as_mut() {
            current.resolved_stream = match plan.resolution {
                NextResolution::Ready(stream) => Some(stream),
                _ => None,
            };
            current.backend_loaded = true;
        }
        self.advanced();
        self.mark_started(sample);
        if !desired_playing {
            self.send_backend(BackendCommand::Pause { run: new_run });
        }
    }

    fn promote_or_begin(&mut self, position: usize, desired_playing: bool) {
        let mut plan = self
            .next_plan
            .take()
            .filter(|plan| Some(plan.occurrence) == self.sequence.id_at(position));
        if plan
            .as_ref()
            .is_some_and(|plan| matches!(plan.resolution, NextResolution::Unplayable))
        {
            if self.skip_unplayable(FailureKind::UnavailableMedia, desired_playing) {
                return;
            }
            plan = None;
        }
        let Some(plan) = plan else {
            self.begin_selected_run();
            if !desired_playing && let Some(current) = self.current_run.as_mut() {
                current.desired_playing = false;
            }
            return;
        };
        self.install_reserved_run(&plan, position, desired_playing);
        match plan.resolution {
            NextResolution::Ready(stream) if desired_playing => {
                if let Some(current) = self.current_run.as_mut() {
                    current.status = TransportStatus::Buffering;
                    current.resolved_stream = Some(stream.clone());
                    current.backend_loaded = true;
                }
                self.start_current(plan.next_run, stream);
            }
            NextResolution::Ready(stream) => {
                if let Some(current) = self.current_run.as_mut() {
                    current.status = TransportStatus::Paused;
                    current.resolved_stream = Some(stream);
                }
            }
            NextResolution::Resolving | NextResolution::Unplayable => {}
        }
    }

    /// The queue moved on to the current run by itself: after a track that ended or one that
    /// could not play.
    fn advanced(&mut self) {
        if let Some(current) = self.current_run.as_mut() {
            current.advanced = true;
        }
    }

    /// Whether a failure of the track `media_uri` is said. A server that does not connect is
    /// said once until it answers again, and again for each track someone picked: the queue
    /// passes quietly over the other tracks it moves on to (`advanced`).
    fn tells(&self, error: &BackendFailure, media_uri: &str, advanced: bool) -> bool {
        if error.kind() != FailureKind::Connection {
            return true;
        }
        let first = library::source_entity_parts(media_uri)
            .is_none_or(|(source, _, _)| self.owner().tell_unreachable(&source));
        first || !advanced
    }

    /// Moves past a track that cannot play. Returns false when playback should stop.
    /// An unreachable server passes on to the next track with a copy on this device, at most
    /// once around the queue.
    fn skip_unplayable(&mut self, failure: FailureKind, desired_playing: bool) -> bool {
        let unreachable = failure == FailureKind::Connection;
        let limit = if unreachable {
            self.sequence.total()
        } else {
            MAX_CONSECUTIVE_SKIPS
        };
        if !(failure.skippable() || unreachable)
            || self.following.is_some()
            || !self.settings.skip_unplayable_tracks
            || self.sequence.repeat_mode() == QueueRepeatMode::One
            || self.consecutive_skips >= limit
        {
            return false;
        }
        let Some(position) = self.sequence.advance_index(false) else {
            return false;
        };
        self.consecutive_skips += 1;
        self.promote_or_begin(position, desired_playing);
        self.advanced();
        true
    }

    /// Makes the run a plan reserved for the next track the current one.
    fn install_reserved_run(&mut self, plan: &NextPlan, position: usize, desired_playing: bool) {
        let Some(entry) = self
            .sequence
            .selected()
            .filter(|entry| entry.position == position)
            .cloned()
        else {
            return;
        };
        let run = plan.next_run;
        let mut current = RunContext::resolving(run, self.play_id(run), &entry);
        current.desired_playing = desired_playing;
        current.failed_local = plan.failed_local.clone();
        current.failed_video = plan.failed_video.clone();
        current.sound = plan.sound.clone();
        current.continues_album = plan.same_album;
        self.current_run = Some(current);
        self.failed_run = None;
        self.current_media_changed = true;
        self.next_plan = None;
        self.buffering_percent = None;
        self.last_error = None;
        self.sequence.persist_state();
        self.replan_next_if_changed();
    }

    fn begin_selected_run(&mut self) {
        if self.queue_transport == Some(TransportStatus::Stopped) {
            self.queue_transport = None;
        }
        self.failed_run = None;
        let Some(entry) = self.sequence.selected().cloned() else {
            // The run begins when the metadata read completes.
            self.queue_transport.get_or_insert(TransportStatus::Playing);
            self.sequence.need_metadata();
            self.current_run = None;
            self.next_plan = None;
            return;
        };
        let run = self.next_run_id();
        self.current_run = Some(RunContext::resolving(run, self.play_id(run), &entry));
        self.current_media_changed = true;
        self.next_plan = None;
        self.buffering_percent = None;
        self.last_error = None;
        self.resolve_current(run, &entry);
        self.replan_next_if_changed();
        self.sequence.persist_state();
    }

    fn replan_next_if_changed(&mut self) {
        self.replan_next(false);
    }

    fn replan_next(&mut self, force: bool) {
        self.plan_next(force);
        if force {
            // What the stream cache fetches may have changed: it hears again.
            self.ahead = None;
        }
    }

    /// Tells the stream cache the playing track, whether its stream is read whole, and the
    /// ones playback reaches after it, when they changed. Whether it is read whole is not known
    /// until the stream is, and until the player says how it buffers or starts playing it.
    fn play_ahead(&mut self) {
        let current = self.current_run.as_ref();
        let playing = current.map(|current| current.row.track.track_key);
        let whole = current.and_then(|current| {
            let stream = current.resolved_stream.as_ref()?;
            if !reads_own_file_whole(stream, &current.row) {
                return Some(false);
            }
            (self.stream_buffers.get(stream.stream.uri()).copied())
                .or_else(|| current.started_at_unix_seconds.map(|_| false))
        });
        let stops = (self.sleep_timer.as_ref()).is_some_and(SleepTimer::stops_after_current);
        let upcoming = if playing.is_none() || stops || !self.playback_output.is_local() {
            Vec::new()
        } else {
            self.sequence.upcoming(self.owner().stream_cache_ahead())
        };
        let ahead = (playing, whole, upcoming);
        let follows_anew = self.ahead.as_ref() != Some(&ahead);
        if follows_anew {
            self.owner().play_ahead(ahead.0, ahead.1, ahead.2.clone());
            self.ahead = Some(ahead);
        }
        // Analysis hears the playing track and the next few, whether or not a stream cache
        // fetches them, and again when the cache follows other tracks: it reads from the
        // server the ones the cache is not about to have a copy of.
        let near = playing.map_or_else(Vec::new, |playing| {
            let mut near = self.sequence.upcoming(crate::analysis::NEAR_AHEAD);
            near.insert(0, playing);
            near
        });
        if follows_anew || self.near != near {
            self.owner().analyze_near(near.clone());
            self.near = near;
        }
    }

    fn plan_next(&mut self, force: bool) {
        let Some(current) = self.current_run.as_ref() else {
            self.next_plan = None;
            return;
        };
        let current_run = current.id;
        let current_occurrence = current.row.occurrence_id;
        let Some(_) = self
            .sequence
            .selected()
            .filter(|entry| entry.occurrence_id == current_occurrence)
        else {
            self.next_plan = None;
            return;
        };
        let next = self
            .sequence
            .peek_next_eos()
            .filter(|_| {
                !self
                    .sleep_timer
                    .as_ref()
                    .is_some_and(SleepTimer::stops_after_current)
            })
            .cloned();
        let Some(next) = next else {
            if self.next_plan.take().is_some() {
                self.send_backend(BackendCommand::PrepareNext {
                    current_run,
                    next: None,
                });
            }
            return;
        };
        let request = StreamRequest::original(self.stream_uri(&next, None));
        let same_album = (self.sequence.selected())
            .is_some_and(|entry| joins::same_album(&entry.track.metadata, &next.track.metadata));
        if !force
            && let Some(plan) = self.next_plan.as_mut().filter(|plan| {
                plan.current_run == current_run
                    && Some(plan.occurrence.0) == next.occurrence_id
                    && plan.request == request
            })
        {
            // The same stream follows. The settings, or what the tracks say of their album,
            // may join it another way now.
            plan.same_album = same_album;
            if self.decide_join() {
                self.send_changed_next();
            }
            return;
        }
        if self.next_plan.take().is_some() {
            self.send_backend(BackendCommand::PrepareNext {
                current_run,
                next: None,
            });
        }
        let next_run = self.next_run_id();
        self.next_plan = Some(NextPlan {
            current_run,
            next_run,
            occurrence: OccurrenceId(next.occurrence_id.expect("local queue entry")),
            request: request.clone(),
            same_album,
            sound: None,
            transition: NextTransition::GAPLESS,
            resolution: NextResolution::Resolving,
            failed_local: None,
            failed_video: None,
            held: false,
        });
        self.decide_join();
        let mut request = request;
        request.session_identifier = Some(self.play_id(next_run));
        self.resolve_stream(next_run, next, request, true);
    }

    /// A local copy failed to open or decode: the run resolves again past it, from where it
    /// was.
    fn resolve_next_candidate(&mut self, failed: String) {
        let Some(current) = self.current_run.as_mut() else {
            return;
        };
        current.status = TransportStatus::Resolving;
        current.resolved_stream = None;
        current.backend_loaded = false;
        current.failed_local = Some(failed.clone());
        let (run, row) = (current.id, current.row.clone());
        let play_id = current.play_id.clone();
        let failed_video = current.failed_video.clone();
        let mut request = StreamRequest::original(self.stream_uri(&row, failed_video.as_deref()));
        request.session_identifier = Some(play_id);
        request.failed_local = Some(failed);
        self.dirty = true;
        self.resolve_stream(run, row, request, false);
    }

    /// The prepared next stream's local copy failed to open or decode: the next run resolves
    /// again past it.
    fn resolve_next_plan_candidate(&mut self, failed: String) {
        let Some(plan) = self.next_plan.as_ref() else {
            return;
        };
        let (next_run, occurrence) = (plan.next_run, plan.occurrence);
        let mut request = plan.request.clone();
        request.session_identifier = Some(self.play_id(next_run));
        request.failed_local = Some(failed);
        let Some(row) = self.sequence.at_id(occurrence).cloned() else {
            self.next_plan = None;
            return;
        };
        request.media_uri = self.stream_uri(&row, plan.failed_video.as_deref());
        self.resolve_stream(next_run, row, request, true);
    }

    /// Every track with a video plays it: the Video toggle is on while videos are offered.
    /// A picture is shown: by the host's window, or by the browser page that is the output.
    fn picture_wanted(&self) -> bool {
        self.picture_shown
            || matches!(&self.playback_output,
                PlaybackOutput::Stream(stream) if stream.kind == playback::StreamKind::Browser)
    }

    fn plays_videos(&self) -> bool {
        self.settings.show_video && self.settings.video_mode
    }

    /// The paired video a row's stream is asked for by while videos play, unless that video
    /// failed to open for the run.
    fn asked_video(&self, row: &QueueRow, failed_video: Option<&str>) -> Option<String> {
        (row.track.access.video_uri.clone())
            .filter(|video| self.plays_videos() && failed_video != Some(video.as_str()))
    }

    /// What a row's stream is asked for by: its paired video, or the track itself.
    fn stream_uri(&self, row: &QueueRow, failed_video: Option<&str>) -> String {
        self.asked_video(row, failed_video)
            .unwrap_or_else(|| row.track.media_uri.clone())
    }

    /// The paired video the current run asked for did not open: the run plays its track from
    /// where it was, and asks for that video again on another run. A failed output fails the
    /// track as well. Returns whether the track resolves.
    fn play_track_for_video(&mut self, error: &BackendFailure) -> bool {
        if matches!(error.kind(), FailureKind::Output | FailureKind::ModeBlocked) {
            return false;
        }
        let Some(current) = self.current_run.as_ref() else {
            return false;
        };
        let Some(video) = self.asked_video(&current.row, current.failed_video.as_deref()) else {
            return false;
        };
        tracing::info!(%video, %error, "a paired video did not open; its track plays");
        let row = current.row.clone();
        let duration = row.track.metadata.duration_millis.max(0) as u64;
        if duration > 0 && self.sequence.progress_millis() >= duration {
            self.sequence.set_progress_millis(0);
        }
        let current = self.current_run.as_mut().expect("current run");
        current.status = TransportStatus::Resolving;
        current.resolved_stream = None;
        current.backend_loaded = false;
        current.resolving_again = false;
        current.failed_local = None;
        current.failed_video = Some(video);
        let run = current.id;
        self.current_media_changed = true;
        self.dirty = true;
        self.resolve_current(run, &row);
        true
    }

    /// The paired video the next plan asked for did not open: the next run resolves its
    /// track. Returns whether it does.
    fn plan_track_for_video(&mut self, error: &BackendFailure) -> bool {
        if matches!(error.kind(), FailureKind::Output | FailureKind::ModeBlocked) {
            return false;
        }
        let Some(plan) = self.next_plan.as_ref() else {
            return false;
        };
        let Some(row) = self.sequence.at_id(plan.occurrence).cloned() else {
            return false;
        };
        let Some(video) = self.asked_video(&row, plan.failed_video.as_deref()) else {
            return false;
        };
        tracing::info!(%video, %error, "a paired video did not open; its track plays");
        let plan = self.next_plan.as_mut().expect("next plan");
        plan.resolution = NextResolution::Resolving;
        plan.failed_local = None;
        plan.failed_video = Some(video);
        plan.held = false;
        let next_run = plan.next_run;
        let mut request = StreamRequest::original(row.track.media_uri.clone());
        request.session_identifier = Some(self.play_id(next_run));
        self.resolve_stream(next_run, row, request, true);
        true
    }

    /// Plays what the current track is while videos play or do not, from where playback is:
    /// its paired video in its place or the track itself, from the start when the other one
    /// ends before that, and a video as its own file.
    fn play_video_stream(&mut self) {
        // The queue's row is the track as the library has it now: a pair made while the
        // track plays is on it, and not on the row the run started with.
        let Some((run, row, plays, encoded, failed_video)) =
            (self.current_run.as_mut()).and_then(|run| {
                let row = (self.sequence.selected())
                    .filter(|row| row.track.media_uri == run.row.track.media_uri)?;
                run.row = row.clone();
                // A switch under way is not started again.
                let stream = run
                    .resolved_stream
                    .as_ref()
                    .filter(|_| !run.resolving_again)?;
                let plays = stream.video && !row.track.metadata.video;
                let encoded = stream.stream.transcoded() && row.track.metadata.video;
                Some((
                    run.id,
                    row.clone(),
                    plays,
                    encoded,
                    run.failed_video.clone(),
                ))
            })
        else {
            return;
        };
        let access = &row.track.access;
        let video = self.asked_video(&row, failed_video.as_deref()).is_some();
        // A video a server encodes is sound alone: with its picture it is the file itself.
        if plays == video && !(encoded && self.plays_videos()) {
            return;
        }
        let length = if video {
            access.video_duration_millis.unwrap_or_default()
        } else {
            row.track.metadata.duration_millis
        };
        if length > 0 && self.sequence.progress_millis() >= length as u64 {
            self.sequence.set_progress_millis(0);
        }
        if let Some(current) = self.current_run.as_mut() {
            current.resolving_again = true;
        }
        self.current_media_changed = true;
        self.dirty = true;
        self.resolve_current(run, &row);
    }

    fn resolve_current(&mut self, run: RunId, entry: &std::sync::Arc<QueueRow>) {
        let failed_video = (self.current_run.as_ref())
            .filter(|current| current.id == run)
            .and_then(|current| current.failed_video.clone());
        let mut request = StreamRequest::original(self.stream_uri(entry, failed_video.as_deref()));
        request.session_identifier = Some(
            self.current_run
                .as_ref()
                .filter(|current| current.id == run)
                .map_or_else(|| self.play_id(run), |current| current.play_id.clone()),
        );
        self.resolve_stream(run, entry.clone(), request, false);
    }

    fn mark_started(&mut self, sample: &ClockSample) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|run| run.started_at_unix_seconds.is_none())
        else {
            return;
        };
        current.status = TransportStatus::Playing;
        if current.live {
            current.heard_from_millis = Some(sample.monotonic_millis);
            // A station heard before is as far behind as then, less or more by how long this
            // run took to be heard.
            if let (Some(lead), Some(startup)) = (
                self.stream_leads.get(&current.row.track.media_uri),
                current.startup_millis(),
            ) {
                tracing::debug!(
                    lead,
                    startup,
                    "a station stream's delay is known from before"
                );
                current.stream_delay_millis = Some(lead + startup);
                self.current_media_changed = true;
            }
        }
        let (started_at, local_period) = current
            .continued_start
            .take()
            .unwrap_or_else(|| (sample.unix_seconds, sample.local_period.clone()));
        current.started_at_unix_seconds = Some(started_at);
        current.local_period = Some(local_period);
        current.last_monotonic_millis = Some(sample.monotonic_millis);
        self.notices.push(PlaybackNotice::RunStarted(current.id));
        let current = self.current_run.as_ref().unwrap();
        self.owner()
            .report_source(self.source_report(current, SourceReportPhase::Started, false));
        self.qualify_current();
    }

    fn qualify_current(&mut self) {
        let Some(current) = self.current_run.as_mut() else {
            return;
        };
        if current.qualified
            || current.started_at_unix_seconds.is_none()
            || current.audible_millis < qualified_play_threshold_millis(current.duration_millis)
        {
            return;
        }
        current.qualified = true;
        let key = current.row.track.track_key;
        if let Some(listen) = current.listen(false) {
            self.owner().record_activity(Some(key), Box::new(listen));
        }
    }

    fn finish_current(&mut self, reason: RunEndReason, sample: &ClockSample) {
        self.failed_run = None;
        if reason != RunEndReason::Failed {
            self.consecutive_skips = 0;
        }
        let Some(current) = self.current_run.as_mut() else {
            self.next_plan = None;
            return;
        };
        current.advance_clock(sample.monotonic_millis);
        self.qualify_current();
        self.heard_song(sample);
        let Some(current) = self.current_run.take() else {
            return;
        };
        self.current_media_changed = true;
        if current.started_at_unix_seconds.is_some() {
            self.owner().report_source(self.source_report(
                &current,
                SourceReportPhase::Ended,
                reason == RunEndReason::Failed,
            ));
            if !current.qualified
                && manual_end_is_skip(
                    reason,
                    current.duration_millis,
                    current.audible_millis,
                    self.sequence.progress_millis(),
                )
                && let Some(listen) = current.listen(true)
            {
                self.owner()
                    .record_activity(Some(current.row.track.track_key), Box::new(listen));
            }
        }
        if reason == RunEndReason::Completed {
            self.sequence.set_progress_millis(0);
        }
        self.sequence.persist_state();
        self.next_plan = None;
        self.buffering_percent = None;
    }

    fn source_report(
        &self,
        current: &RunContext,
        phase: SourceReportPhase,
        failed: bool,
    ) -> SourceReportFact {
        SourceReportFact {
            transcoded: current
                .resolved_stream
                .as_ref()
                .is_some_and(|stream| stream.transcoded()),
            run: current.id,
            session_identifier: current.play_id.clone(),
            queue_id: None,
            queue_item_id: None,
            media_uri: current.row.track.media_uri.clone(),
            phase,
            started_at_unix_seconds: current.started_at_unix_seconds.unwrap_or_default(),
            position_millis: self.sequence.progress_millis(),
            playback_rate: self.playback_rate(),
            duration_millis: (current.duration_millis > 0).then_some(current.duration_millis),
            paused: !current.desired_playing,
            muted: self.settings.muted,
            volume: self.settings.volume,
            shuffle: self.sequence.shuffle_enabled(),
            repeat_mode: self.sequence.repeat_mode(),
            failed,
        }
    }

    fn play_id(&self, run: RunId) -> String {
        format!("{}:{}", self.play_id_prefix, run.get())
    }

    fn selected_occurrence(&self) -> Option<OccurrenceId> {
        self.sequence
            .selected_index()
            .and_then(|index| self.sequence.id_at(index))
    }

    fn maybe_request_auto_dj(&mut self) {
        if let Some(held) = self.auto_dj_held {
            if self.selected_occurrence() == Some(held) && !self.auto_dj_waiting_for_continuation {
                return;
            }
            self.auto_dj_held = None;
        }
        if matches!(&self.playback_output, PlaybackOutput::Remote(output) if output.protocol == playback::RemoteOutputProtocol::RufinConnect)
        {
            return;
        }
        let remaining = self.external.as_ref().map_or_else(
            || self.sequence.remaining_after_selected(),
            |external| {
                external.queue_total.saturating_sub(
                    external.queue_offset
                        + self.sequence.selected_index().map_or(0, |index| index + 1),
                )
            },
        );
        if !self.auto_dj_enabled
            || remaining >= self.auto_dj_refill_threshold
            || self.auto_dj_in_flight.is_some()
        {
            return;
        }
        let Some(seed) = self
            .sequence
            .selected()
            .filter(|seed| library::station_stream(&seed.track.media_uri).is_none())
        else {
            return;
        };
        let anchor = self
            .sequence
            .auto_dj_anchor()
            .filter(|anchor| library::station_stream(&anchor.track.media_uri).is_none())
            .unwrap_or(seed);
        let request = AutoDjRequest {
            seed_run: self.current_run(),
            seed_media_uri: seed.track.media_uri.clone(),
            anchor_media_uri: anchor.track.media_uri.clone(),
            requested_count: usize::from(
                self.owner()
                    .settings
                    .load()
                    .ui
                    .application
                    .auto_dj_refill_count,
            ),
        };
        self.auto_dj_in_flight = Some(request.clone());
        self.owner().request_auto_dj(self.playback.clone(), request);
    }

    /// Plays the check's tone through the player in place of what played there, which loads
    /// again where it paused: the output stays with Rufin all along.
    fn check_output(
        &mut self,
        options: playback::BitPerfectOptions,
        turn_on: bool,
        sample: &ClockSample,
    ) {
        if !self.playback_output.is_local() {
            self.owner().output_check_failed(
                "Bit-perfect playback is for this device's own outputs".to_owned(),
            );
            return;
        }
        let tone = match super::output_check::check_tone() {
            Ok(tone) => tone,
            Err(reason) => {
                tracing::warn!(%reason, "could not start the output check");
                self.owner().output_check_failed(reason);
                return;
            }
        };
        if self.desired_playing() {
            self.set_playing(false, sample);
        }
        if let Some(run) = self.current_run.as_mut() {
            run.backend_loaded = false;
        }
        let mut settings = self.settings.clone();
        settings.audio_output = Some(options.output.clone());
        settings.set_bit_perfect(&options.output, true);
        settings.save_bit_perfect_options(options.clone());
        let run = self.next_run_id();
        self.check = Some(OutputCheckRun {
            run,
            options,
            turn_on,
            held: None,
        });
        tracing::info!(%run, "playing the output check's tone");
        self.send_backend(BackendCommand::ConfigureAudio(settings.into()));
        self.send_backend(BackendCommand::Start {
            run,
            current: playback::PreparedStream::new(
                audio_processing::ResolvedStream::new(&tone),
                None,
            ),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
    }

    /// What the player says of the check's tone; true for its events.
    fn check_event(&mut self, event: &BackendEvent) -> bool {
        let Some(check) = self.check.as_ref().map(|check| check.run) else {
            return false;
        };
        match event {
            BackendEvent::OutputHeld { held } => {
                if let Some(check) = self.check.as_mut() {
                    check.held = Some(held.clone());
                }
                self.owner().output_check_held(held.clone());
                true
            }
            BackendEvent::DirectOutput {
                run,
                decoded,
                output,
                core_only,
                ..
            } if *run == check => {
                if !core_only {
                    self.owner()
                        .output_check_result(playback::OutputVerdict::judge(decoded, output));
                }
                true
            }
            BackendEvent::Error { run, error }
            | BackendEvent::OperationFailed {
                run: Some(run),
                error,
            } if *run == check => {
                if error.kind() == FailureKind::ModeBlocked {
                    self.owner().block_full_mode();
                }
                self.owner().output_check_failed(error.message().to_owned());
                self.end_check(false);
                true
            }
            BackendEvent::Ended { run } if *run == check => {
                self.end_check(true);
                true
            }
            _ => false,
        }
    }

    /// The check's tone ends: a check that played to its end saves what it learned, and turns
    /// the output on where it was asked to. The player takes the settings it plays with then,
    /// so an output now on stays held, and keeps the output or gives it back as they say.
    fn end_check(&mut self, passed: bool) {
        let Some(check) = self.check.take() else {
            return;
        };
        tracing::info!(run = %check.run, passed, "the output check's tone ended");
        if passed && let Some(held) = check.held {
            let output = check.options.output.clone();
            let options = playback::BitPerfectOptions {
                checked: Some(held),
                ..check.options
            };
            self.settings.save_bit_perfect_options(options.clone());
            if check.turn_on {
                self.settings.turn_bit_perfect(&output, true);
            }
            self.owner().output_check_passed(options, check.turn_on);
        }
        self.owner().output_check_ended();
        self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
        self.set_holds_output(true);
    }

    fn next_run_id(&mut self) -> RunId {
        let run = RunId::new(self.next_run_number);
        self.next_run_number = self.next_run_number.wrapping_add(1).max(1);
        run
    }
}

/// The stream may be read whole into a file while it plays, and is the track's own file: not a
/// server's encoding of it, nor a paired video in its place. Its file is the copy the stream
/// cache would fetch.
fn reads_own_file_whole(stream: &PreparedStream, row: &QueueRow) -> bool {
    stream.stream.download_buffer().is_some()
        && !stream.stream.transcoded()
        && !(stream.video && !row.track.metadata.video)
}

/// The server a run streams from. None for a run that plays a copy on this device, and for a
/// radio station.
fn streamed_source(current: &RunContext) -> Option<sources::SourceId> {
    let local = current.resolved_stream.as_ref().is_some_and(|stream| {
        let uri = stream.uri();
        uri.starts_with("file:") || uri.starts_with("content:")
    });
    if local {
        return None;
    }
    library::source_entity_parts(&current.row.track.media_uri).map(|(source, _, _)| source)
}

/// The local copy a stream opened, when its failure means the next copy may play.
fn retried_local(stream: &PreparedStream, failure: FailureKind) -> Option<String> {
    let uri = stream.uri();
    ((uri.starts_with("file:") || uri.starts_with("content:"))
        && (failure.skippable() || failure == FailureKind::DeniedAccess))
        .then(|| uri.to_owned())
}

impl Player {
    /// The station's feed began `song`, `age_millis` ago by the station's clock. It is heard
    /// already when the stream names it, as on tuning in; else once the stream does.
    pub(super) fn station_song(
        &mut self,
        run: RunId,
        song: &sources::ListenMoeSong,
        age_millis: i64,
        sample: &ClockSample,
    ) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run && current.live)
        else {
            return;
        };
        let song = SongClock {
            title: song.title.clone(),
            artists: song.artists.clone(),
            also_titled: song.also_titled.clone(),
            also_credited: song.also_credited.clone(),
            duration_millis: song.duration_millis,
            began_millis: sample.monotonic_millis as i64 - age_millis,
        };
        if current
            .stream
            .title
            .as_deref()
            .is_some_and(|named| song.names(named))
        {
            current.song_clock = Some(song);
            self.current_media_changed = true;
            self.dirty = true;
            self.follow_song(sample);
        } else {
            current.next_song = Some(song);
        }
    }

    /// Puts the position at the place in the song that is heard, where that is known.
    fn follow_song(&mut self, sample: &ClockSample) {
        let Some(current) = self.current_run.as_mut() else {
            return;
        };
        let Some(place) = current.song_place(sample.monotonic_millis) else {
            return;
        };
        current.position_observed_at_millis = sample.monotonic_millis;
        if self.sequence.progress_millis() != place {
            self.sequence.set_progress_millis(place);
            self.dirty = true;
        }
    }

    /// A station's run begins to load its stream now.
    pub(super) fn stream_loading(&mut self, run: RunId, sample: &ClockSample) {
        if let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run && current.live)
        {
            current.loading_from_millis = Some(sample.monotonic_millis);
        }
    }

    /// The cover of the song `run` announces was found: its row shows it from now on.
    pub(super) fn song_cover_found(&mut self, run: RunId, artist: &str, title: &str) {
        let Some(current) = self
            .current_run
            .as_mut()
            .filter(|current| current.id == run && current.live && !current.song_cover)
        else {
            return;
        };
        let announced = current.stream.title.as_deref().and_then(|announced| {
            playback::announced_song(announced, current.stream.artist.as_deref())
        });
        if announced.is_some_and(|(by, song)| by == artist && song == title) {
            current.song_cover = true;
            self.current_media_changed = true;
            self.dirty = true;
        }
    }

    /// The current row of a radio station, showing the song the stream announces: its title and
    /// artist, with the station as the album. A stream that announces none shows the station.
    fn live_row(&self, row: Arc<QueueRow>) -> Arc<QueueRow> {
        let Some((title, artist, link, found, duration_millis)) = self
            .current_run
            .as_ref()
            .filter(|run| run.live)
            .and_then(|run| {
                let stream = &run.stream;
                let (artist, title) =
                    playback::announced_song(stream.title.as_deref()?, stream.artist.as_deref())?;
                // The feed names the song's artists as its lyrics and cover are found by.
                let (artist, duration_millis) = match &run.song_clock {
                    Some(song) if !song.artists.is_empty() => {
                        (song.artists.join(", "), song.duration_millis)
                    }
                    Some(song) => (artist, song.duration_millis),
                    None => (artist, 0),
                };
                Some((
                    title,
                    artist,
                    stream.link.clone(),
                    run.song_cover,
                    duration_millis,
                ))
            })
        else {
            return row;
        };
        let mut row = row;
        let shown = Arc::make_mut(&mut row);
        shown.track.artwork_binding = library::station_song_artwork(
            &artist,
            &title,
            link.as_deref(),
            found,
            shown.track.artwork_binding.as_deref(),
        );
        let station = std::mem::replace(&mut shown.track.metadata.title, title);
        shown.track.metadata.artist = artist;
        shown.track.metadata.album = station;
        shown.track.metadata.duration_millis = duration_millis as i64;
        row
    }

    pub(super) fn view(&self) -> PlaybackView {
        let sequence = self.sequence();
        let settings = self.settings();
        let mut summary = playback::QueueSummaryView {
            revision: sequence.revision(),
            total: sequence.total(),
            current_index: sequence.selected_index(),
            next_index: sequence
                .next_index_eos()
                .filter(|index| *index < sequence.total()),
            can_next: sequence.next_index(false).is_some(),
        };
        let offset = self.external_queue_extent().map_or(0, |(_, offset)| offset);
        let projected_row = |row: &Arc<QueueRow>| {
            let mut row = row.clone();
            if self.external.is_some() {
                let row = Arc::make_mut(&mut row);
                row.position += offset;
                row.occurrence_id = None;
            }
            row
        };
        if let Some((total, offset)) = self.external_queue_extent() {
            summary.total = total;
            summary.current_index = summary.current_index.map(|index| index + offset);
            summary.next_index = summary.next_index.map(|index| index + offset);
            summary.can_next = summary.current_index.is_some_and(|index| index + 1 < total)
                || sequence.repeat_mode() != QueueRepeatMode::Off;
        }
        PlaybackView {
            queue_loading: self.queue_loading(),
            queue: summary,
            queue_window: sequence.entries().iter().map(projected_row).collect(),
            transport: TransportView {
                current: sequence.selected().map(|entry| CurrentMedia {
                    stream: self.current_run.as_ref().and_then(|run| {
                        run.resolved_stream
                            .as_ref()
                            .map(|stream| playback::CurrentStream {
                                delivery: if stream.cached() {
                                    playback::StreamDelivery::Cached
                                } else if stream.local_input {
                                    playback::StreamDelivery::Local
                                } else {
                                    playback::StreamDelivery::Streaming
                                },
                                format: stream.content_type.clone(),
                                bitrate_kbps: stream.bitrate_kbps,
                                transcoded: stream.transcoded(),
                                bitstream: run.bitstream,
                                verdict: run.verdict.clone(),
                                held_format: run.held_format,
                                fixed_volume: run.fixed_volume,
                                picture: run.picture,
                                paired_video: stream.video && !run.row.track.metadata.video,
                                tracks: run.tracks.clone(),
                            })
                    }),
                    id: CurrentMediaId {
                        run: self.current_run(),
                        media_uri: entry.track.media_uri.clone(),
                    },
                    row: self.live_row(projected_row(entry)),
                    // The row says it is a station, also before it plays, as after a restart.
                    live: library::station_stream(&entry.track.media_uri)
                        .is_some()
                        .then(|| {
                            let stream = self.current_run.as_ref().map(|run| &run.stream);
                            let song = self
                                .current_run
                                .as_ref()
                                .and_then(|run| run.song_clock.as_ref());
                            playback::LiveStream {
                                station: entry.track.metadata.title.clone(),
                                also_titled: song
                                    .map(|song| song.also_titled.clone())
                                    .unwrap_or_default(),
                                also_credited: song
                                    .map(|song| {
                                        // Each artist by itself too: the row joins them.
                                        song.artists
                                            .iter()
                                            .chain(&song.also_credited)
                                            .cloned()
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                codec: stream.and_then(|stream| stream.codec.clone()),
                                bitrate: stream.and_then(|stream| stream.bitrate),
                                timed: self.current_run.as_ref().is_some_and(|run| {
                                    run.song_clock.is_some() && run.stream_delay_millis.is_some()
                                }),
                            }
                        }),
                }),
                state: self.status(),
                desired_playing: self.desired_playing(),
                position_millis: self.position_millis(),
                position_observed_at_millis: self.position_observed_at_millis(),
                playback_rate: self.playback_rate(),
                duration_millis: self.duration_millis(),
                can_seek: self.can_seek(),
                buffering_percent: self.buffering_percent(),
                error: self.last_error().map(str::to_string),
            },
            controls: ControlsView {
                repeat_mode: sequence.repeat_mode(),
                // A room's order is its shuffle, and its Auto DJ is the host's.
                shuffle_enabled: (self.following)
                    .map_or(sequence.shuffle_enabled(), |room| room.shuffle),
                auto_dj_enabled: (self.following)
                    .map_or(self.auto_dj_enabled(), |room| room.auto_dj),
                volume: if self.output_muted() {
                    0.0
                } else {
                    self.output_volume()
                },
                muted: self.output_muted(),
                audio_output: settings.audio_output.clone(),
                playback_output: self.playback_output().clone(),
                sleep_timer: self.sleep_timer.as_ref().map(|timer| {
                    let selected = sequence.selected_index().unwrap_or(0);
                    timer.view(
                        self.desired_playing(),
                        self.duration_millis()
                            .saturating_sub(self.position_millis()),
                        (selected + 1..).map(|index| {
                            sequence
                                .at(index)
                                .map(|row| row.track.metadata.duration_millis.max(0) as u64)
                        }),
                        self.playback_rate(),
                    )
                }),
                // The owner's check, filled in as it publishes.
                output_setup: None,
            },
        }
    }
}

impl Player {
    fn owner(&self) -> Arc<PlaybackOwner> {
        self.owner
            .upgrade()
            .expect("playback owner held by actor turn")
    }

    /// The backend, started now when nothing used it yet.
    fn backend(&mut self) -> Result<&mut Box<dyn PlaybackBackend>, String> {
        if self.backend.is_none() {
            let backend = self.owner().start_output_backend(&self.playback_output)?;
            self.install_backend(backend);
        }
        Ok(self.backend.as_mut().expect("the backend was just started"))
    }

    /// A video's picture is decoded while the host shows one and videos play. A backend
    /// learns of it when it starts.
    fn send_picture_enabled(&mut self) {
        let plays = self.picture_wanted() && self.plays_videos();
        if self.backend.is_none() || std::mem::replace(&mut self.picture_plays, plays) == plays {
            return;
        }
        self.send_backend(BackendCommand::SetPictureEnabled(plays));
        self.restart_video();
    }

    /// The playing file plays other tracks of its own.
    fn choose_tracks(&mut self, choose: impl FnOnce(&mut playback::TrackChoice)) {
        let Some(stream) =
            (self.current_run.as_mut()).and_then(|current| current.resolved_stream.as_mut())
        else {
            return;
        };
        let before = stream.tracks.clone();
        choose(&mut stream.tracks);
        if stream.tracks != before {
            self.restart_video();
        }
    }

    /// The tracks a file plays before anyone chose: the subtitle track in the preferred
    /// language, where the file has one. Where the video's text subtitles show as lyrics, only
    /// a track the player draws is picked.
    fn chosen_tracks(&self, lyrics_subtitles: bool) -> playback::TrackChoice {
        let language = self.settings.subtitle_language.trim().to_owned();
        playback::TrackChoice {
            audio: None,
            subtitle: match (language.is_empty(), lyrics_subtitles) {
                (true, _) => playback::SubtitleChoice::Off,
                (false, false) => playback::SubtitleChoice::Language(language),
                (false, true) => playback::SubtitleChoice::DrawnLanguage(language),
            },
        }
    }

    /// A video that plays starts again where it is, as it now plays: with its picture or
    /// without it, with other tracks. A picture or a track that joins a stream that already
    /// plays stalls the Android decoders.
    fn restart_video(&mut self) {
        let Some(current) = self.current_run.as_mut() else {
            return;
        };
        let Some(stream) = (current.resolved_stream.clone())
            .filter(|stream| stream.video && current.backend_loaded)
        else {
            return;
        };
        if !current.desired_playing {
            current.backend_loaded = false;
            return;
        }
        current.status = TransportStatus::Buffering;
        let run = current.id;
        self.send_backend(BackendCommand::ConfigureAudio(self.backend_audio()));
        self.start_current(run, stream);
        self.dirty = true;
    }

    pub(super) fn start_backend(&mut self) {
        if let Err(error) = self.backend() {
            self.report_error(error);
        }
    }

    fn send_backend(&mut self, command: BackendCommand) {
        // Playing the queue ends a check whose tone plays, with the settings it plays with.
        if matches!(
            command,
            BackendCommand::Start { .. } | BackendCommand::Play { .. }
        ) && self
            .check
            .as_ref()
            .is_some_and(|check| command.run() != Some(check.run))
        {
            self.end_check(false);
            self.owner().close_output_check();
        }
        self.owner().follow_live_renderer(&command);
        let run = command.run();
        let sent = self
            .backend()
            .and_then(|backend| backend.send(command).map_err(|error| error.to_string()));
        if let Err(error) = sent {
            let error = BackendFailure::new(error);
            self.backend_errors.push(match run {
                Some(run) => BackendEvent::Error { run, error },
                None => BackendEvent::OperationFailed { run, error },
            });
        }
    }

    /// Resolves the run's stream; `next` when the run plays after the current one.
    fn resolve_stream(
        &mut self,
        run: RunId,
        row: Arc<QueueRow>,
        request: StreamRequest,
        next: bool,
    ) {
        let task = self
            .owner()
            .resolve_stream(self.playback.clone(), run, row, request, next);
        if let Some(previous) = self.stream_tasks.insert(run, task) {
            previous.abort();
        }
    }

    fn cancel_queue_read(&mut self) {
        if let Some((_, _, task)) = self.pending_queue.take() {
            task.abort();
        }
    }

    pub(super) fn report_error(&mut self, error: String) {
        tracing::warn!(%error, "Playback operation failed");
        self.notices.push(PlaybackNotice::OperationFailed(error));
    }

    pub(super) fn drive(&mut self, clock: &dyn Fn() -> ClockSample) {
        let events = self
            .backend
            .as_mut()
            .map(|backend| backend.drain_events())
            .unwrap_or_default();
        if events.is_empty()
            && self.external.is_none()
            && self.sleep_timer.is_none()
            && self.release_at.is_none()
        {
            return;
        }
        let sample = clock();
        for event in events {
            self.handle_backend(event, &sample);
        }
        self.advance_external_clock(&sample);
        self.check_sleep_timer(&sample);
        self.check_release(&sample);
        self.publish(&sample);
    }

    /// Whether a loaded run plays, or is about to.
    fn plays_to_output(&self) -> bool {
        self.current_run.as_ref().is_some_and(|run| {
            run.backend_loaded
                && matches!(
                    run.status,
                    TransportStatus::Resolving
                        | TransportStatus::Buffering
                        | TransportStatus::Playing
                )
        })
    }

    /// Gives the held output back once nothing played to it for a while: paused, stopped or at
    /// the queue's end. Turning bit-perfect off gives it back at once.
    fn check_release(&mut self, sample: &ClockSample) {
        // The check's tone plays to the output; its end decides.
        if self.check.is_some() {
            return;
        }
        let loaded = self
            .current_run
            .as_ref()
            .is_some_and(|run| run.backend_loaded && !run.output_released);
        let holds = self.settings.bit_perfect() && (self.holds_output || loaded);
        // A loaded run gives the output back as the backend reopens it shared; nothing else
        // would.
        if self.holds_output && !holds && !loaded {
            self.release_output();
            return;
        }
        self.set_holds_output(holds);
        if !self.holds_output || self.plays_to_output() {
            self.release_at = None;
            return;
        }
        let now = sample.monotonic_millis;
        match self.release_at {
            None => self.release_at = Some(now + RELEASE_AFTER_MILLIS),
            Some(at) if now >= at => self.release_output(),
            Some(_) => {}
        }
    }

    fn set_holds_output(&mut self, holds: bool) {
        if holds != self.holds_output {
            self.holds_output = holds;
            self.owner()
                .holds_output
                .store(holds, std::sync::atomic::Ordering::Release);
        }
    }

    /// A paused run stays loaded where it is, its picture with it, and holds the output
    /// again when it plays.
    fn release_output(&mut self) {
        self.release_at = None;
        self.set_holds_output(false);
        if let Some(run) = self.current_run.as_mut() {
            run.output_released = run.backend_loaded;
        }
        self.send_backend(BackendCommand::Release);
    }

    /// How long the worker may wait for a message: the external playhead moves every frame,
    /// and the sleep timer has a time.
    pub(super) fn wait_millis(&self, now: u64) -> Option<u64> {
        let external = self.external_clock_running().then_some(33);
        let sleep = self
            .sleep_timer
            .as_ref()
            .and_then(|timer| timer.wait_millis(now));
        let release = self.release_at.map(|at| at.saturating_sub(now));
        external.into_iter().chain(sleep).chain(release).min()
    }

    fn set_sleep_timer(&mut self, request: SleepTimerRequest, sample: &ClockSample) {
        let now = sample.monotonic_millis;
        match request {
            SleepTimerRequest::Start {
                choice,
                finish_track,
            } => self.sleep_timer = SleepTimer::new(choice, finish_track, now),
            SleepTimerRequest::Extend => {
                if let Some(timer) = self.sleep_timer.as_mut() {
                    timer.extend(now);
                }
            }
            SleepTimerRequest::FinishTrack { enabled } => {
                if let Some(timer) = self.sleep_timer.as_mut() {
                    timer.set_finish_track(enabled, now);
                }
            }
            SleepTimerRequest::Off => self.sleep_timer = None,
        }
        self.dirty = true;
        self.replan_next(false);
        self.check_sleep_timer(sample);
    }

    fn check_sleep_timer(&mut self, sample: &ClockSample) {
        let Some(timer) = self.sleep_timer.as_mut() else {
            return;
        };
        match timer.due(sample.monotonic_millis) {
            SleepTimerDue::Waiting => {}
            SleepTimerDue::FinishTrack => {
                self.dirty = true;
                self.replan_next(false);
            }
            SleepTimerDue::FadeOut { millis } => {
                self.sleep_timer = None;
                self.dirty = true;
                self.sleep_pause(millis, sample);
            }
        }
    }

    /// Counts a track end for the sleep timer; true when playback stops after it.
    fn sleep_track_ended(&mut self) -> bool {
        let stop = self
            .sleep_timer
            .as_mut()
            .is_some_and(SleepTimer::track_ended);
        if stop {
            self.sleep_timer = None;
            self.dirty = true;
        }
        stop
    }

    fn sleep_pause(&mut self, millis: u64, sample: &ClockSample) {
        // A receiver is paused the way its controls pause it.
        if self.external.is_some() {
            self.owner().send(Command::Pause);
            return;
        }
        if let Some(run) = self.current_run.as_mut().filter(|run| {
            run.desired_playing
                && matches!(
                    run.status,
                    TransportStatus::Playing | TransportStatus::Buffering
                )
        }) {
            run.desired_playing = false;
            let run = run.id;
            self.send_backend(BackendCommand::FadeOut { run, millis });
        } else {
            self.set_playing(false, sample);
        }
    }

    pub(super) fn publish(&mut self, sample: &ClockSample) {
        for event in std::mem::take(&mut self.backend_errors) {
            self.handle_backend(event, sample);
        }
        // The run a track change left playing stays only to fade out under a run that is about
        // to start; otherwise it's stopped now.
        let fades_under = joins::skip_fade_millis(&self.settings) > 0
            && (self.current_run.as_ref()).is_some_and(|current| current.desired_playing);
        if !fades_under {
            self.stop_leaving();
        }
        self.hydrate_queue();
        let live = self.stream_runs();
        self.stream_tasks.retain(|run, task| {
            if live.contains(&Some(*run)) {
                true
            } else {
                task.abort();
                false
            }
        });
        self.play_ahead();
        let current_media_changed = std::mem::take(&mut self.current_media_changed);
        if current_media_changed && self.current_run.is_some() {
            self.maybe_request_auto_dj();
        }
        if std::mem::take(&mut self.dirty) || !self.notices.is_empty() || current_media_changed {
            let projection = PlaybackProjection {
                view: self.view(),
                notices: std::mem::take(&mut self.notices),
            };
            let view = &projection.view;
            let transport = projection.reporting_transport();
            let position_millis = transport.position_millis;
            let previous = self.owner().updates.current();
            let state_changed = previous.as_ref().is_none_or(|previous| {
                previous.transport.current.as_ref().map(|media| &media.id)
                    != view.transport.current.as_ref().map(|media| &media.id)
                    || previous.transport.effective_state() != transport.state
            });
            if state_changed || std::mem::take(&mut self.announced_changed) {
                let playing = self.current_run.as_ref().filter(|run| {
                    run.started_at_unix_seconds.is_some()
                        && transport.state == TransportStatus::Playing
                });
                // A radio station's row names the station: the song it announces is what plays.
                let announced = playing.and_then(RunContext::announced);
                self.owner().scrobbler.now_playing(match playing {
                    Some(run) if run.live => announced.as_ref(),
                    Some(run) => Some(&run.row.track.metadata),
                    None => None,
                });
            }
            if let Some(current) = self
                .current_run
                .as_ref()
                .filter(|run| run.started_at_unix_seconds.is_some())
                && (state_changed
                    || position_millis != view.transport.position_millis
                    || previous.as_ref().is_none_or(|previous| {
                        previous.transport.playback_rate != view.transport.playback_rate
                            || previous.controls != view.controls
                            || previous.transport.position_millis / 10_000
                                != view.transport.position_millis / 10_000
                    }))
            {
                let mut report = self.source_report(current, SourceReportPhase::Progress, false);
                report.position_millis = position_millis;
                report.paused = transport.state != TransportStatus::Playing;
                report.volume = self.output_volume;
                report.muted = self.output_muted;
                self.owner().report_source(report);
            }
            self.owner().publish(projection, current_media_changed);
        }
        let persistence = self.take_queue_persistence();
        if let Some(update) = persistence {
            self.owner().save_queue(update);
        }
    }

    pub(super) fn projection(&self) -> PlaybackProjection {
        PlaybackProjection {
            view: self.view(),
            notices: Vec::new(),
        }
    }

    pub(super) fn replace_backend(
        &mut self,
        output: PlaybackOutput,
        backend: Box<dyn PlaybackBackend>,
    ) {
        if let Some(mut previous) = self.install_backend(backend) {
            if let Some(run) = self.current_run()
                && let Err(error) = previous.send(BackendCommand::Stop { run })
            {
                self.report_error(error.to_string());
            }
            previous.drain_events();
            if let Err(error) = previous.shutdown() {
                self.report_error(error.to_string());
            }
        }
        self.replace_output(output);
    }

    fn install_backend(
        &mut self,
        mut backend: Box<dyn PlaybackBackend>,
    ) -> Option<Box<dyn PlaybackBackend>> {
        backend.set_event_waker(event_waker(&self.playback));
        // The run a track change left playing goes with the backend that played it.
        self.leaving = None;
        // A backend starts without a picture.
        self.picture_plays = self.picture_wanted() && self.plays_videos();
        if self.picture_plays
            && let Err(error) = backend.send(BackendCommand::SetPictureEnabled(true))
        {
            self.report_error(error.to_string());
        }
        self.backend.replace(backend)
    }

    fn swap_backend(&mut self, backend: Box<dyn PlaybackBackend>) -> Result<(), PlaybackError> {
        let Some(mut previous) = self.install_backend(backend) else {
            return Ok(());
        };
        let stopped = self
            .current_run()
            .map_or(Ok(()), |run| previous.send(BackendCommand::Stop { run }));
        previous.drain_events();
        let shutdown = previous.shutdown();
        stopped
            .and(shutdown)
            .map_err(|error| PlaybackError::BackendShutdown(error.to_string()))
    }

    pub(super) fn shutdown_backend(&mut self) -> Result<(), playback::BackendError> {
        self.cancel_queue_read();
        self.cancel_candidate_tasks(false);
        if let Some(task) = self.pending_hydration.take() {
            task.abort();
        }
        for (_, task) in self.stream_tasks.drain() {
            task.abort();
        }
        self.backend
            .as_mut()
            .map_or(Ok(()), |backend| backend.shutdown())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.cancel_queue_read();
        self.cancel_candidate_tasks(false);
        if let Some(task) = self.pending_hydration.take() {
            task.abort();
        }
        for (_, task) in self.stream_tasks.drain() {
            task.abort();
        }
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
pub(super) mod tests;
