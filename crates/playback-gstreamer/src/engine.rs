use super::audio::{
    OutputWatch, audio_output_is_available, direct_device, holds, passthrough_allowed,
    release_direct_device, selected_output_unavailable, take_release_request,
};
use super::direct::decoded_format;
use super::pipeline::{AboutToFinishAction, Join, Picture, PlayerPipeline, SourceClock};
use super::session::{OutputSession, SessionMessage};
#[cfg(test)]
use super::visualizer::visualizer_pipeline_is_live;
use super::visualizer::{VisualizerAnalyzer, VisualizerTap};
use super::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{SyncSender, sync_channel};

const STATUS_FADE_DURATION: Duration = Duration::from_millis(300);
/// How fast a stream goes that makes way for a track asked for while it still faded in.
const MAKE_WAY_FADE: Duration = Duration::from_millis(40);
/// A stream that fades out below this level stops without being heard to.
const SILENT_LEVEL: f64 = 0.02;

/// Output warnings can repeat thousands of times a second; each element's are logged once
/// per window, with a count.
const AUDIO_WARNING_WINDOW: Duration = Duration::from_secs(1);
const AUDIO_WARNING_CATEGORIES: [&str; 3] = ["audiobasesink", "pulse", "opensles_ringbuffer"];

struct AudioWarningBurst {
    category: &'static str,
    element: Option<String>,
    first_message: String,
    last_message: String,
    count: u64,
    first_at: Instant,
    last_at: Instant,
}

type AudioWarnings = Arc<Mutex<Vec<AudioWarningBurst>>>;

/// Where the process's one log function puts an output warning: with the engine whose
/// players' names start with `prefix`. A warning from an object no engine names, such as a
/// ring buffer, goes to the oldest engine.
struct AudioWarningRoute {
    prefix: String,
    warnings: AudioWarnings,
    wake: Sender<WorkerInput>,
}

static AUDIO_WARNING_ROUTES: Mutex<Vec<AudioWarningRoute>> = Mutex::new(Vec::new());

fn route_audio_warnings(route: AudioWarningRoute) {
    // These clock corrections and device underruns are debug-log warnings, not bus messages.
    // Count them so diagnostic file/terminal I/O cannot block audio.
    static LOG: std::sync::Once = std::sync::Once::new();
    LOG.call_once(|| {
        gst::log::add_log_function(|category, level, _, _, _, object, message| {
            if level <= gst::DebugLevel::Warning {
                collect_audio_warning(category, object, message);
            }
        });
        // Whoever sets GST_DEBUG reads GStreamer's own printout at the levels they chose.
        // Otherwise it prints only these warnings, from the audio threads.
        if std::env::var_os("GST_DEBUG").is_none() {
            gst::log::remove_default_log_function();
            for category in AUDIO_WARNING_CATEGORIES {
                gst::log::set_threshold_for_name(category, gst::DebugLevel::Warning);
            }
        }
    });
    AUDIO_WARNING_ROUTES.lock().push(route);
}

fn collect_audio_warning(
    category: gst::DebugCategory,
    object: Option<&gst::log::LoggedObject>,
    message: &gst::DebugMessage,
) {
    let Some(category) = AUDIO_WARNING_CATEGORIES
        .into_iter()
        .find(|name| *name == category.name())
    else {
        return;
    };
    let Some(message) = message.get() else {
        return;
    };
    let element = object.map(|object| object.to_string());
    // Device providers only list outputs; one that finds no sound server (a container) is not a
    // playback problem. Their factory names all end in "deviceprovider".
    if element
        .as_deref()
        .is_some_and(|element| element.contains("deviceprovider"))
    {
        return;
    }
    let routes = AUDIO_WARNING_ROUTES.lock();
    let Some(route) = element
        .as_deref()
        .and_then(|element| {
            routes
                .iter()
                .find(|route| element.starts_with(&route.prefix))
        })
        .or_else(|| routes.first())
    else {
        return;
    };
    let now = Instant::now();
    let mut bursts = route.warnings.lock();
    let first = bursts.is_empty();
    match bursts
        .iter_mut()
        .find(|burst| burst.category == category && burst.element == element)
    {
        Some(burst) => {
            burst.count += 1;
            burst.last_message = message.to_string();
            burst.last_at = now;
        }
        None => bursts.push(AudioWarningBurst {
            category,
            element,
            first_message: message.to_string(),
            last_message: message.to_string(),
            count: 1,
            first_at: now,
            last_at: now,
        }),
    }
    drop(bursts);
    // The worker sets its next deadline by the oldest burst.
    if first {
        let _ = route.wake.send(WorkerInput::Wake);
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum TelemetryKind {
    Position,
    Duration,
    Buffering,
    Visualizer,
}

struct PendingTelemetry {
    sequence: u64,
    event: BackendEvent,
}

/// Everything the playback worker reacts to, in arrival order.
pub(super) enum WorkerInput {
    Command(Box<BackendCommand>),
    Processing(ProcessingRequest),
    Bus(Slot, PipelineId, gst::Message),
    /// What the output session's pipeline posted.
    Session(gst::Message),
    /// The output session could not open its output for a stream.
    OutputFailed(BackendFailure),
    /// A stream reaches a held output decoded in these caps.
    DirectCaps(Slot, PipelineId, gst::Caps),
    OutputsChanged,
    Wake,
    Shutdown,
}

#[derive(Default)]
pub(super) struct EventMailbox {
    next_sequence: u64,
    ready: VecDeque<BackendEvent>,
    latest: HashMap<(RunId, TelemetryKind), PendingTelemetry>,
    processing_meter: Option<BackendEvent>,
    waker: Option<EventWaker>,
}

impl EventMailbox {
    fn is_empty(&self) -> bool {
        self.ready.is_empty() && self.latest.is_empty() && self.processing_meter.is_none()
    }

    /// Returns the waker when this event makes the mailbox non-empty.
    fn push(&mut self, event: BackendEvent) -> Option<EventWaker> {
        let waker = self.is_empty().then(|| self.waker.clone()).flatten();
        self.insert(event);
        waker
    }

    fn insert(&mut self, event: BackendEvent) {
        if let BackendEvent::ProcessingMeter {
            output,
            mut peak_db,
            spectrum_db,
        } = event
        {
            if let Some(BackendEvent::ProcessingMeter {
                output: old_output,
                peak_db: old_peak,
                spectrum_db: old_spectrum,
            }) = self.processing_meter.as_mut()
                && *old_output == output
            {
                if peak_db.len() == old_peak.len() {
                    for (peak, old) in peak_db.iter_mut().zip(old_peak.iter()) {
                        *peak = peak.max(*old);
                    }
                }
                if !peak_db.is_empty() {
                    *old_peak = peak_db;
                }
                if !spectrum_db.is_empty() {
                    *old_spectrum = spectrum_db;
                }
            } else {
                self.processing_meter = Some(BackendEvent::ProcessingMeter {
                    output,
                    peak_db,
                    spectrum_db,
                });
            }
            return;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        if let Some(key) = telemetry_key(&event) {
            self.latest
                .insert(key, PendingTelemetry { sequence, event });
        } else {
            self.flush_telemetry();
            self.ready.push_back(event);
        }
    }

    fn drain(&mut self) -> Vec<BackendEvent> {
        self.flush_telemetry();
        if let Some(meter) = self.processing_meter.take() {
            self.ready.push_back(meter);
        }
        self.ready.drain(..).collect()
    }

    fn flush_telemetry(&mut self) {
        let mut telemetry = self
            .latest
            .drain()
            .map(|(_, event)| event)
            .collect::<Vec<_>>();
        telemetry.sort_unstable_by_key(|event| event.sequence);
        self.ready
            .extend(telemetry.into_iter().map(|event| event.event));
    }
}

fn telemetry_key(event: &BackendEvent) -> Option<(RunId, TelemetryKind)> {
    match event {
        BackendEvent::Position { run, .. } => Some((*run, TelemetryKind::Position)),
        BackendEvent::Duration { run, .. } => Some((*run, TelemetryKind::Duration)),
        BackendEvent::Buffering { run, .. } => Some((*run, TelemetryKind::Buffering)),
        BackendEvent::Visualizer { run, levels } if !levels.is_empty() => {
            Some((*run, TelemetryKind::Visualizer))
        }
        BackendEvent::Started { .. }
        | BackendEvent::State { .. }
        | BackendEvent::Seekable { .. }
        | BackendEvent::Ended { .. }
        | BackendEvent::Transitioned { .. }
        | BackendEvent::Bitstream { .. }
        | BackendEvent::DirectOutput { .. }
        | BackendEvent::StreamInfo { .. }
        | BackendEvent::NextNeeded { .. }
        | BackendEvent::NextQueued { .. }
        | BackendEvent::StreamBuffers { .. }
        | BackendEvent::StreamBuffered { .. }
        | BackendEvent::NextPreparationFailed { .. }
        | BackendEvent::AudioApplied { .. }
        | BackendEvent::OutputReturned
        | BackendEvent::ReleaseRequested
        | BackendEvent::OutputHeld { .. }
        | BackendEvent::DefaultOutputChanged { .. }
        | BackendEvent::ProcessingApplied { .. }
        | BackendEvent::ProcessingFailed { .. }
        | BackendEvent::ProcessingMeter { .. }
        | BackendEvent::Visualizer { .. }
        | BackendEvent::Picture { .. }
        | BackendEvent::Tracks { .. }
        | BackendEvent::OperationFailed { .. }
        | BackendEvent::TransportRejected { .. }
        | BackendEvent::TransportObserved { .. }
        | BackendEvent::Error { .. } => None,
    }
}

pub struct GStreamerPlaybackBackend {
    commands: Option<Sender<WorkerInput>>,
    events: Arc<Mutex<EventMailbox>>,
    thread: Option<thread::JoinHandle<()>>,
    processing: tokio::task::JoinHandle<()>,
}
impl GStreamerPlaybackBackend {
    pub fn new(
        mut processing: tokio::sync::watch::Receiver<ProcessingRequest>,
        picture: Option<Arc<dyn PictureHost>>,
    ) -> Result<Self, BackendError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|error| BackendError::Backend(error.to_string()))?;
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let thread_events = Arc::clone(&events);
        let initial = processing.borrow_and_update().clone();
        let (ready_sender, ready_receiver) = sync_channel(1);
        let thread = thread::Builder::new()
            .name("rufin-gstreamer-playback".to_string())
            .spawn(move || run_gstreamer_thread(thread_events, ready_sender, initial, picture))
            .map_err(|error| BackendError::Backend(error.to_string()))?;
        match ready_receiver.recv() {
            Ok(Ok(commands)) => Ok(Self {
                processing: runtime.spawn({
                    let commands = commands.clone();
                    async move {
                        while processing.changed().await.is_ok() {
                            let request = processing.borrow_and_update().clone();
                            if commands.send(WorkerInput::Processing(request)).is_err() {
                                break;
                            }
                        }
                    }
                }),
                commands: Some(commands),
                events,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(BackendError::Backend(error))
            }
            Err(_) => {
                let _ = thread.join();
                Err(BackendError::ChannelClosed)
            }
        }
    }
}
impl PlaybackBackend for GStreamerPlaybackBackend {
    fn send(&mut self, command: BackendCommand) -> Result<(), BackendError> {
        self.commands
            .as_ref()
            .ok_or(BackendError::ChannelClosed)?
            .send(WorkerInput::Command(Box::new(command)))
            .map_err(|_| BackendError::ChannelClosed)
    }

    fn drain_events(&mut self) -> Vec<BackendEvent> {
        self.events.lock().drain()
    }

    fn set_event_waker(&mut self, waker: EventWaker) {
        let pending = {
            let mut events = self.events.lock();
            events.waker = Some(Arc::clone(&waker));
            !events.is_empty()
        };
        if pending {
            waker();
        }
    }

    fn shutdown(&mut self) -> Result<(), BackendError> {
        self.processing.abort();
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(WorkerInput::Shutdown);
        }
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        thread
            .join()
            .map_err(|_| BackendError::Backend("GStreamer playback worker panicked".to_string()))
    }
}

impl Drop for GStreamerPlaybackBackend {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Slot {
    Primary,
    Secondary,
}

impl Slot {
    fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct PipelineId(pub(super) u64);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PreparedRun {
    pub(super) run: RunId,
    pub(super) stream: PreparedStream,
}

impl PreparedRun {
    fn from_next(next: &PreparedNext) -> Self {
        Self {
            run: next.run,
            stream: next.stream.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IncomingPhase {
    Prerolling,
    Seeking,
    Ready,
}

#[derive(Clone, Debug)]
struct IncomingPipeline {
    id: PipelineId,
    slot: Slot,
    item: PreparedNext,
    phase: IncomingPhase,
    /// When its player was asked to prepare it.
    asked: Instant,
}

impl IncomingPipeline {
    /// The stream is ready to join the one that plays.
    fn ready(&mut self) {
        self.phase = IncomingPhase::Ready;
        debug!(
            run = %self.item.run,
            elapsed_ms = self.asked.elapsed().as_millis() as u64,
            "the stream that follows is ready"
        );
    }
}

impl IncomingPipeline {
    fn fade_in(&self) -> Option<Duration> {
        fade_in(&self.item)
    }
}

/// How long the stream that follows fades in, where it plays over the one before and does
/// not start at its full level.
fn fade_in(item: &PreparedNext) -> Option<Duration> {
    let plan = item.transition;
    (plan.overlaps() && plan.fade_in_millis > 0)
        .then(|| Duration::from_millis(plan.fade_in_millis.min(plan.overlap_millis)))
}

#[derive(Clone, Debug)]
struct PendingHandoff {
    incoming: IncomingPipeline,
    from: Slot,
    old_run: RunId,
}

impl PendingHandoff {
    fn matches(&self, slot: Slot, id: PipelineId) -> bool {
        self.incoming.slot == slot && self.incoming.id == id
    }

    fn item(&self) -> &PreparedNext {
        &self.incoming.item
    }
}

/// What the second player is doing. Only one transition runs at a time.
#[derive(Clone, Debug, Default)]
enum Transition {
    #[default]
    None,
    /// The next item prerolls, paused, on the inactive slot.
    Preparing(IncomingPipeline),
    /// The prepared item was asked to play and commits once it reports Playing.
    Activating(PendingHandoff),
    /// Both players run while `from` fades out under its own gain curve.
    Overlap { from: Slot, old_run: RunId },
}

/// A track asked for while two streams sound: one fading out, and the one asked for just
/// before, which makes way. The track starts on that one's player once it has.
struct DeferredStart {
    item: PreparedRun,
    next: Option<PreparedNext>,
    start_position_millis: u64,
    skip_fade: Duration,
    fade_in: Duration,
}

/// The latest seek target. Only one seek runs at a time; a newer target waits for it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SeekState {
    /// Physical position of the seek the pipeline is performing.
    in_flight: Option<u64>,
    /// Physical position requested while a seek runs or before the session prerolled.
    queued: Option<u64>,
}

#[derive(Debug)]
pub(super) struct SharedBackendState {
    pub(super) settings: BackendAudioSettings,
    pub(super) processing: Option<ProcessingRequest>,
    pub(super) playback_rate: f64,
    pub(super) current: Option<PreparedRun>,
    pub(super) next: Option<PreparedNext>,
    pub(super) active: Slot,
    pub(super) visualizer_enabled: bool,
    pipeline_ids: [Option<PipelineId>; 2],
}
impl SharedBackendState {
    pub(super) fn new() -> Self {
        let settings = BackendAudioSettings::default();
        Self {
            current: None,
            processing: None,
            next: None,
            active: Slot::Primary,
            visualizer_enabled: false,
            playback_rate: DEFAULT_PLAYBACK_RATE,
            pipeline_ids: [None, None],
            settings,
        }
    }

    fn pipeline_id(&self, slot: Slot) -> Option<PipelineId> {
        self.pipeline_ids[slot.index()]
    }

    fn set_pipeline_id(&mut self, slot: Slot, id: Option<PipelineId>) {
        self.pipeline_ids[slot.index()] = id;
    }

    fn pipeline_is_live(&self, slot: Slot, id: PipelineId) -> bool {
        self.pipeline_id(slot) == Some(id)
    }

    pub(super) fn pipeline_is_current(&self, slot: Slot, id: PipelineId) -> bool {
        self.active == slot && self.pipeline_is_live(slot, id)
    }
}
#[derive(Debug, Default)]
pub(super) struct GaplessPlayback {
    pub(super) pending: Option<PreparedNext>,
    pub(super) about_to_finish_pending: bool,
    pub(super) next_needed: Option<RunId>,
    /// The run whose stream the player was just handed, until the host is told.
    pub(super) queued: Option<RunId>,
    /// The sound the player reads passes undecoded: it plays alone, so the next one queues
    /// behind it even where it was to play over it.
    pub(super) one_stream: bool,
    /// The file that plays has more than one stream.
    pub(super) several_streams: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StatusFadeTarget {
    Pause,
    Playing,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct StatusFade {
    slot: Slot,
    target: StatusFadeTarget,
    muted: bool,
}
impl StatusFade {
    pub(super) fn new(slot: Slot, target: StatusFadeTarget, muted: bool) -> Self {
        Self {
            slot,
            target,
            muted,
        }
    }
}
pub(super) struct GstEngine {
    inputs: Receiver<WorkerInput>,
    input_sender: Sender<WorkerInput>,
    pub(super) primary: PlayerPipeline,
    pub(super) secondary: PlayerPipeline,
    /// The one output both players play through: their streams meet in its mixer.
    pub(super) session: Arc<OutputSession>,
    pub(super) shared: Arc<Mutex<SharedBackendState>>,
    events: Arc<Mutex<EventMailbox>>,
    pub(super) visualizer: VisualizerAnalyzer,
    pub(super) last_position_tick: Instant,
    pub(super) seek: SeekState,
    // The stream whose buffering was last reported, and whether it is kept whole in a file.
    stream_buffers: Option<(String, bool)>,
    // Positions mean nothing before a session's first preroll.
    session_prerolled: bool,
    // A starting session passes through Paused before it plays.
    awaiting_playing: bool,
    pub(super) status_fade: Option<StatusFade>,
    pub(super) play_command_started_at: Option<Instant>,
    desired_playing: bool,
    next_pipeline_number: u64,
    transition: Transition,
    deferred: Option<DeferredStart>,
    /// The join the output could not play as an overlap, as it was planned, and the run it
    /// would have followed.
    refused: Option<(RunId, PreparedNext)>,
    /// What a stream queued behind the one that plays decodes to, told before a held output
    /// plays it: it is said of the stream's run once that run plays.
    queued_caps: Option<(Slot, PipelineId, gst::Caps)>,
    /// The run whose held output is read back once the output took its stream: until then
    /// the device plays what came before, maybe in another format.
    readback: Option<(Slot, PipelineId)>,
    audio_warnings: AudioWarnings,
    picture: Option<Picture>,
    /// The picture the host shows and the run it was reported for.
    shown_picture: Option<(RunId, PictureSize)>,
    /// The tracks last reported and the run they were reported for.
    shown_tracks: Option<(RunId, MediaTracks)>,
    /// Set by the worker; tests run without one.
    outputs: Option<OutputWatch>,
}
impl GstEngine {
    fn new(events: Arc<Mutex<EventMailbox>>, picture: Option<Arc<dyn PictureHost>>) -> Self {
        let shared = Arc::new(Mutex::new(SharedBackendState::new()));
        let (input_sender, inputs) = channel();
        let picture = picture.map(|host| Picture {
            host,
            wanted: Arc::default(),
        });
        static NEXT_ENGINE: AtomicU64 = AtomicU64::new(1);
        let name = format!("rufin-{}-", NEXT_ENGINE.fetch_add(1, Ordering::Relaxed));
        let session = OutputSession::new(&format!("{name}session"), input_sender.clone());
        let primary = PlayerPipeline::new(
            &format!("{name}primary-player"),
            Slot::Primary,
            Arc::clone(&shared),
            input_sender.clone(),
            picture.clone(),
            &session,
        );
        let secondary = PlayerPipeline::new(
            &format!("{name}secondary-player"),
            Slot::Secondary,
            Arc::clone(&shared),
            input_sender.clone(),
            picture.clone(),
            &session,
        );
        let visualizer = VisualizerAnalyzer::new(Arc::clone(&events), Arc::clone(&shared));
        let audio_warnings = AudioWarnings::default();
        route_audio_warnings(AudioWarningRoute {
            prefix: name,
            warnings: Arc::clone(&audio_warnings),
            wake: input_sender.clone(),
        });
        Self {
            inputs,
            input_sender,
            primary,
            secondary,
            session,
            shared,
            events,
            visualizer,
            last_position_tick: Instant::now(),
            seek: SeekState::default(),
            stream_buffers: None,
            session_prerolled: false,
            awaiting_playing: false,
            status_fade: None,
            play_command_started_at: None,
            desired_playing: false,
            next_pipeline_number: 1,
            transition: Transition::None,
            deferred: None,
            refused: None,
            queued_caps: None,
            readback: None,
            audio_warnings,
            picture,
            shown_picture: None,
            shown_tracks: None,
            outputs: None,
        }
    }

    fn incoming(&self) -> Option<&IncomingPipeline> {
        match &self.transition {
            Transition::Preparing(incoming) => Some(incoming),
            _ => None,
        }
    }

    fn incoming_mut(&mut self) -> Option<&mut IncomingPipeline> {
        match &mut self.transition {
            Transition::Preparing(incoming) => Some(incoming),
            _ => None,
        }
    }

    fn take_incoming(&mut self) -> Option<IncomingPipeline> {
        self.incoming()?;
        let Transition::Preparing(incoming) = std::mem::take(&mut self.transition) else {
            unreachable!();
        };
        Some(incoming)
    }

    fn activating(&self) -> Option<&PendingHandoff> {
        match &self.transition {
            Transition::Activating(pending) => Some(pending),
            _ => None,
        }
    }

    fn take_activating(&mut self) -> Option<PendingHandoff> {
        self.activating()?;
        let Transition::Activating(pending) = std::mem::take(&mut self.transition) else {
            unreachable!();
        };
        Some(pending)
    }

    /// Takes back a handoff that will not happen: the stream that plays had begun to fade
    /// for it, and plays at its own level again.
    fn abandon_activating(&mut self) -> Option<PendingHandoff> {
        let pending = self.take_activating()?;
        self.pipeline_for_slot(pending.from).clear_transition();
        Some(pending)
    }

    fn overlap(&self) -> Option<(Slot, RunId)> {
        match self.transition {
            Transition::Overlap { from, old_run } => Some((from, old_run)),
            _ => None,
        }
    }

    /// The players following transport: the current one, and an outgoing crossfade tail.
    fn running_slots(&self) -> impl Iterator<Item = Slot> + use<> {
        std::iter::once(self.active_slot()).chain(self.overlap().map(|(from, _)| from))
    }

    fn next_pipeline_id(&mut self) -> PipelineId {
        let id = PipelineId(self.next_pipeline_number);
        self.next_pipeline_number = self.next_pipeline_number.wrapping_add(1).max(1);
        id
    }

    fn start_pipeline(
        &mut self,
        slot: Slot,
        item: &PreparedRun,
        settings: &BackendAudioSettings,
        volume: f64,
        muted: bool,
        playback_rate: f64,
        startup_state: gst::State,
        fade_in: Option<Duration>,
        join: Join,
    ) -> Result<PipelineId, BackendFailure> {
        // A held card goes back, or makes way for another hold, only once neither player
        // refers to it: the other player keeps the one its last track played on. A hold that
        // outlives its release leaves the card at the level Rufin turned it to, which the next
        // hold reads as the most its volume may give.
        if !settings.bit_perfect {
            self.release_held_output();
        } else if !holds(
            settings.audio_output.as_deref(),
            self.holder(),
            settings.full_mode,
        ) {
            self.primary.release_output();
            self.secondary.release_output();
        }
        let id = self.next_pipeline_id();
        let previous_id = self.shared.lock().pipeline_id(slot);
        self.shared.lock().set_pipeline_id(slot, Some(id));
        let result = self.pipeline_for_slot_mut(slot).play_item(
            id,
            slot,
            item,
            settings,
            volume,
            muted,
            playback_rate,
            startup_state,
            fade_in,
            join,
        );
        if result.is_err() {
            let mut shared = self.shared.lock();
            if shared.pipeline_id(slot) == Some(id) {
                shared.set_pipeline_id(slot, previous_id);
            }
        }
        result.map(|()| id)
    }

    fn stop_pipeline(&mut self, slot: Slot) {
        self.shared.lock().set_pipeline_id(slot, None);
        self.pipeline_for_slot_mut(slot).stop();
    }

    fn clear_incoming(&mut self) {
        if let Some(incoming) = self.take_incoming() {
            self.stop_pipeline(incoming.slot);
        }
    }

    fn cancel_handoff_for_replan(&mut self) -> Option<RunId> {
        self.clear_incoming();
        let pending = self.abandon_activating()?;
        let ended = self.handoff_outgoing_ended(&pending);
        self.stop_pipeline(pending.incoming.slot);
        if ended {
            self.stop_pipeline(pending.from);
            Some(pending.old_run)
        } else {
            None
        }
    }

    fn handoff_outgoing_ended(&self, pending: &PendingHandoff) -> bool {
        !pending.incoming.item.transition.overlaps()
    }

    fn prepare_incoming(&mut self, next: &PreparedNext) {
        // The output takes one stream while passed through: no overlap or second player.
        if self.active_pipeline().takes_one_stream() {
            self.clear_incoming();
            return;
        }
        if self
            .incoming()
            .is_some_and(|incoming| incoming.item == *next)
            || self
                .activating()
                .is_some_and(|pending| pending.item() == next)
        {
            return;
        }
        if self.activating().is_some() {
            return;
        }
        let overlapping = self.overlap().is_some();
        let several_streams = (self.active_pipeline().gapless())
            .is_some_and(|gapless| gapless.lock().several_streams);
        let context = (|| {
            let shared = self.shared.lock();
            if overlapping {
                return None;
            }
            let current = shared.current.as_ref()?;
            let should_prepare = next.transition.overlaps()
                || gapless_uses_separate_pipeline(current, next, several_streams);
            should_prepare.then(|| {
                (
                    inactive_slot(shared.active),
                    shared.settings.clone(),
                    shared.playback_rate,
                    shared.settings.muted,
                )
            })
        })();
        let Some((slot, settings, playback_rate, muted)) = context else {
            self.clear_incoming();
            return;
        };

        self.clear_incoming();
        self.stop_pipeline(slot);
        let item = PreparedRun::from_next(next);
        let fade_in = fade_in(next);
        let id = match self.start_pipeline(
            slot,
            &item,
            &settings,
            settings.output_gain(),
            muted,
            playback_rate,
            gst::State::Paused,
            fade_in,
            Join::Later {
                overlaps: next.transition.overlaps(),
            },
        ) {
            Ok(id) => id,
            Err(error) => {
                self.report_next_preparation_failure(next.run, error);
                return;
            }
        };
        self.transition = Transition::Preparing(IncomingPipeline {
            id,
            slot,
            item: next.clone(),
            phase: IncomingPhase::Prerolling,
            asked: Instant::now(),
        });
    }

    fn incoming_matches(&self, slot: Slot, id: PipelineId) -> bool {
        self.incoming()
            .is_some_and(|incoming| incoming.slot == slot && incoming.id == id)
    }

    fn pending_handoff_matches(&self, slot: Slot, id: PipelineId) -> bool {
        self.activating()
            .is_some_and(|pending| pending.matches(slot, id))
    }

    fn handle_incoming_async_done(&mut self, slot: Slot, id: PipelineId) {
        if self.pipeline_for_slot(slot).seek_in_progress() {
            return;
        }
        let needs_initial_rate_seek = self.pipeline_for_slot(slot).needs_initial_rate_seek();
        let time_reopened = self
            .pipeline_for_slot(slot)
            .stream()
            .is_some_and(|stream| stream.time_offset_millis().is_some());
        let restart = self
            .incoming()
            .filter(|incoming| {
                incoming.slot == slot
                    && incoming.id == id
                    && incoming.phase == IncomingPhase::Prerolling
                    && (incoming.item.stream.end_millis().is_some() || needs_initial_rate_seek)
                    && incoming.item.stream.time_seekable()
                    && !time_reopened
                    && self.pipeline_for_slot(slot).native_seekable() == Some(false)
            })
            .map(|incoming| incoming.item.clone());
        if let Some(mut next) = restart {
            let planned = next.clone();
            match next.stream.reopened_at(0) {
                Ok(stream) => *next.stream.stream = stream,
                Err(error) => {
                    self.fail_incoming(slot, id, error.to_string().into());
                    return;
                }
            }
            self.clear_incoming();
            self.prepare_incoming(&next);
            if let Some(incoming) = self.incoming_mut() {
                incoming.item = planned;
            }
            return;
        }
        if self.incoming().is_some_and(|incoming| {
            incoming.slot == slot && incoming.id == id && incoming.item.transition.overlaps()
        }) && !self.may_join(slot, self.active_slot())
        {
            self.refuse_overlap();
            return;
        }
        // A stream prepared before the session had a format joins in the session's.
        let converts_late = self.pipeline_for_slot(slot).converts_late();
        let Some(incoming) = self
            .incoming_mut()
            .filter(|incoming| incoming.slot == slot && incoming.id == id)
        else {
            return;
        };
        let in_start = incoming.item.transition.in_start_millis;
        match incoming.phase {
            IncomingPhase::Prerolling
                if (incoming.item.stream.end_millis().is_some() && !time_reopened)
                    || needs_initial_rate_seek
                    || converts_late
                    || in_start > 0 =>
            {
                incoming.phase = IncomingPhase::Seeking;
                if let Err(error) = self.pipeline_for_slot(slot).seek_millis(in_start) {
                    self.fail_incoming(slot, id, error);
                } else if !self.pipeline_for_slot(slot).seek_in_progress()
                    && let Some(incoming) = self.incoming_mut()
                {
                    incoming.ready();
                }
            }
            IncomingPhase::Prerolling | IncomingPhase::Seeking => {
                incoming.ready();
            }
            IncomingPhase::Ready => {}
        }
    }

    fn begin_incoming_handoff(
        &mut self,
        slot: Slot,
        id: PipelineId,
        result: gst::StateChangeSuccess,
    ) -> bool {
        if self.activating().is_some() || !self.desired_playing {
            return false;
        }
        let (from, old_run) = {
            let shared = self.shared.lock();
            let Some(old_run) = shared.current.as_ref().map(|current| current.run) else {
                return false;
            };
            (shared.active, old_run)
        };
        let ready = self.incoming().is_some_and(|incoming| {
            incoming.slot == slot && incoming.id == id && incoming.phase == IncomingPhase::Ready
        });
        if !ready {
            return false;
        }
        let Some(incoming) = self.take_incoming() else {
            return false;
        };
        self.transition = Transition::Activating(PendingHandoff {
            incoming,
            from,
            old_run,
        });
        match result {
            gst::StateChangeSuccess::Async | gst::StateChangeSuccess::NoPreroll => true,
            gst::StateChangeSuccess::Success => self.confirm_handoff(slot, id),
        }
    }

    fn confirm_handoff(&mut self, slot: Slot, id: PipelineId) -> bool {
        if self.pipeline_for_slot(slot).is_buffering() {
            return false;
        }
        if !self.desired_playing {
            self.cancel_unconfirmed_handoff_for_pause();
            return false;
        }
        let Some(pending) = self
            .activating()
            .filter(|pending| pending.matches(slot, id))
        else {
            return false;
        };
        // An overlap is set up ahead of its start: the stream that follows takes over once the
        // output took the frame it joins on.
        if pending.incoming.item.transition.overlaps()
            && !self.pipeline_for_slot(slot).reached_output()
        {
            return false;
        }
        let (still_current, target_is_live) = {
            let shared = self.shared.lock();
            let target_is_live = shared.pipeline_is_live(slot, id);
            (
                shared.active == pending.from
                    && shared.current.as_ref().map(|current| current.run) == Some(pending.old_run)
                    && target_is_live
                    && shared.next.as_ref() == Some(&pending.incoming.item),
                target_is_live,
            )
        };
        if !still_current {
            self.abandon_activating();
            if target_is_live {
                self.stop_pipeline(slot);
            }
            return false;
        }
        let Some(PendingHandoff {
            incoming,
            from,
            old_run,
        }) = self.take_activating()
        else {
            return false;
        };
        if incoming.item.transition.overlaps() {
            self.commit_crossfade_handoff(incoming, from, old_run);
        } else {
            self.commit_prepared_gapless_handoff(incoming, from, old_run);
        }
        true
    }

    fn fail_handoff(&mut self, slot: Slot, id: PipelineId, error: BackendFailure) -> bool {
        if !self.pending_handoff_matches(slot, id) {
            return false;
        }
        let Some(pending) = self.abandon_activating() else {
            return false;
        };
        let ended = self.handoff_outgoing_ended(&pending);
        self.stop_pipeline(pending.incoming.slot);
        self.report_next_preparation_failure(pending.incoming.item.run, error);
        if ended {
            self.emit_ended(pending.old_run);
        }
        true
    }

    fn cancel_unconfirmed_handoff_for_pause(&mut self) {
        if self.activating().is_none() {
            return;
        }
        if let Some(old_run) = self.cancel_handoff_for_replan() {
            self.emit_ended(old_run);
        }
    }

    fn clear_incoming_candidate_at_end(&mut self, slot: Slot) {
        let target = match &self.transition {
            Transition::Activating(pending) if pending.from == slot => Some(pending.incoming.slot),
            Transition::Preparing(incoming) if self.is_active_slot(slot) => Some(incoming.slot),
            _ => None,
        };
        if let Some(target) = target {
            self.transition = Transition::None;
            self.stop_pipeline(target);
        }
    }

    fn gapless_handoff_waits_for_confirmation(&self, slot: Slot) -> bool {
        self.activating().is_some_and(|pending| {
            !pending.incoming.item.transition.overlaps() && pending.from == slot
        })
    }

    fn commit_prepared_gapless_handoff(
        &mut self,
        incoming: IncomingPipeline,
        from: Slot,
        old_run: RunId,
    ) {
        let slot = incoming.slot;
        self.stop_pipeline(from);
        let (volume, muted) = self.output_gain_state();
        self.pipeline_for_slot(slot)
            .set_output_volume(volume, muted);
        let visualizer_enabled = {
            let mut shared = self.shared.lock();
            shared.active = slot;
            shared.current = Some(PreparedRun::from_next(&incoming.item));
            shared.next = None;
            shared.visualizer_enabled
        };
        let new_run = incoming.item.run;
        self.apply_join_bounds();
        self.seek = SeekState::default();
        self.session_prerolled = true;
        self.awaiting_playing = false;
        self.last_position_tick = Instant::now();
        self.sync_visualizer_taps(visualizer_enabled);
        if visualizer_enabled {
            push_event(
                &self.events,
                BackendEvent::Visualizer {
                    run: new_run,
                    levels: Vec::new(),
                },
            );
        }
        push_event(
            &self.events,
            BackendEvent::Transitioned { old_run, new_run },
        );
        push_event(
            &self.events,
            BackendEvent::Position {
                run: new_run,
                millis: 0,
            },
        );
    }

    /// The stream that follows plays over the one that fades out, whose fade began as the
    /// other joined it.
    fn commit_crossfade_handoff(&mut self, incoming: IncomingPipeline, from: Slot, old_run: RunId) {
        let to = incoming.slot;
        let new_run = incoming.item.run;
        let visualizer_enabled = {
            let mut shared = self.shared.lock();
            shared.next = None;
            shared.active = to;
            shared.current = Some(PreparedRun::from_next(&incoming.item));
            shared.visualizer_enabled
        };
        self.transition = Transition::Overlap { from, old_run };
        self.apply_join_bounds();
        self.seek = SeekState::default();
        self.session_prerolled = true;
        self.awaiting_playing = false;
        let tap = self.visualizer_tap(to, visualizer_enabled);
        self.pipeline_for_slot_mut(to).set_visualizer_tap(tap);
        push_event(
            &self.events,
            BackendEvent::Transitioned { old_run, new_run },
        );
        push_event(
            &self.events,
            BackendEvent::Position {
                run: new_run,
                millis: 0,
            },
        );
        self.report_held_output();
    }

    /// Says what a held output plays of the run that plays: as that run takes over, and as
    /// two tracks begin or cease to play together.
    fn report_held_output(&mut self) {
        let slot = self.active_slot();
        let id = self.shared.lock().pipeline_id(slot);
        if let Some(id) = id {
            self.report_direct_output(slot, id, None);
        }
    }

    fn fail_incoming(&mut self, slot: Slot, id: PipelineId, error: BackendFailure) {
        if !self.incoming_matches(slot, id) {
            return;
        }
        let Some(incoming) = self.take_incoming() else {
            return;
        };
        self.stop_pipeline(slot);
        self.report_next_preparation_failure(incoming.item.run, error);
    }

    fn report_next_preparation_failure(&self, next_run: RunId, error: BackendFailure) {
        let current_run = self.timing_run_id();
        warn!(
            %error,
            current_run = current_run.map(RunId::get),
            next_run = %next_run,
            "next-stream preparation failed; retaining the cold-start fallback"
        );
        if let Some(current_run) = current_run {
            push_event(
                &self.events,
                BackendEvent::NextPreparationFailed {
                    current_run,
                    next_run,
                    error: error,
                },
            );
        }
    }

    fn handle_command(&mut self, command: BackendCommand) {
        // A track that waits to start gets what follows it there; anything else of its
        // transport starts it first.
        let command = match (&mut self.deferred, command) {
            (Some(deferred), BackendCommand::PrepareNext { current_run, next })
                if deferred.item.run == current_run =>
            {
                deferred.next = next;
                return;
            }
            (Some(_), command)
                if matches!(
                    command,
                    BackendCommand::Play { .. }
                        | BackendCommand::Pause { .. }
                        | BackendCommand::FadeOut { .. }
                        | BackendCommand::Stop { .. }
                        | BackendCommand::Seek { .. }
                        | BackendCommand::PrepareNext { .. }
                        | BackendCommand::SetPlaybackRate(_)
                        | BackendCommand::Release
                ) =>
            {
                self.start_deferred();
                command
            }
            (_, command) => command,
        };
        let command_run = command.run().or_else(|| self.timing_run_id());
        let changes_transport = matches!(
            command,
            BackendCommand::Start { .. }
                | BackendCommand::Play { .. }
                | BackendCommand::Pause { .. }
                | BackendCommand::FadeOut { .. }
        );
        let result = match command {
            BackendCommand::Start {
                run,
                current,
                next,
                start_position_millis,
                playback_rate,
                skip_fade_millis,
                fade_in_millis,
            } => {
                self.shared.lock().playback_rate = sanitize_playback_rate(playback_rate);
                self.play_prepared(
                    PreparedRun {
                        run,
                        stream: current,
                    },
                    next,
                    start_position_millis,
                    Duration::from_millis(skip_fade_millis),
                    Duration::from_millis(fade_in_millis),
                )
            }
            BackendCommand::PrepareNext { current_run, next } => {
                if self.run_is_current(current_run) {
                    let next = next.map(|next| self.without_refused_overlap(next));
                    self.prepare_next(next);
                }
                Ok(())
            }
            BackendCommand::ConfigureAudio(settings) => {
                debug!(
                    fade_on_play_stop = settings.fade_on_status_change,
                    volume_gain = settings.output_gain(),
                    muted = settings.muted,
                    desired_playing = self.desired_playing,
                    "GStreamer audio configuration requested"
                );
                let previous_settings = self.settings();
                // A held output opens anew, and so does the shared one it gives way to; so does
                // a held one whose rates or lock delay change, or whose DSD stops or starts
                // passing packed: a converter that plays the packing as noise goes quiet at once.
                let output_changed = previous_settings.audio_output != settings.audio_output
                    || previous_settings.bit_perfect != settings.bit_perfect
                    || settings.bit_perfect
                        && (previous_settings.bit_perfect_left_out
                            != settings.bit_perfect_left_out
                            || previous_settings.lock_delay_ms != settings.lock_delay_ms
                            || previous_settings.dop != settings.dop
                            || previous_settings.full_mode != settings.full_mode);
                if output_changed {
                    // A crossfade tail never moves to the new device.
                    self.finish_overlap();
                    // The choice stands: what plays waits for a device that is not there.
                    if let Some(selected) = settings.audio_output.as_deref()
                        && self.active_pipeline().has_session()
                        && !audio_output_is_available(selected)
                    {
                        let failure = selected_output_unavailable(selected);
                        self.shared.lock().settings = settings;
                        self.fail_playback(command_run, failure);
                        return;
                    }
                }
                let preserve_pitch_changed =
                    previous_settings.preserve_pitch != settings.preserve_pitch;
                if self.desired_playing {
                    self.cancel_status_fade();
                } else {
                    self.status_fade = None;
                }
                let mut ended_run = None;
                let result = (|| -> Result<(), BackendFailure> {
                    if !self.desired_playing {
                        if self.active_pipeline().has_session() {
                            if let Err(error) = self.active_pipeline().set_state(gst::State::Paused)
                            {
                                self.retire_playback();
                                return Err(error);
                            }
                            self.push_state(BackendState::Paused);
                        }
                    }
                    let reopen = output_changed && self.shared.lock().current.is_some();
                    self.shared.lock().settings = settings.clone();
                    if reopen {
                        ended_run = self.reopen_output()?;
                    } else {
                        self.primary.configure_audio(&settings)?;
                        self.secondary.configure_audio(&settings)?;
                        if preserve_pitch_changed && self.playback_rate() != DEFAULT_PLAYBACK_RATE {
                            self.set_playback_rate(self.playback_rate())?;
                        }
                        self.end_passthrough_if_needed()?;
                    }
                    if settings.visualizer_ignore_volume
                        != previous_settings.visualizer_ignore_volume
                    {
                        self.sync_visualizer_taps(self.visualizer_enabled());
                    }
                    let (gain, muted) = self.output_gain_state();
                    self.apply_output_gain_to_pipelines(gain, muted);
                    push_event(
                        &self.events,
                        BackendEvent::AudioApplied {
                            volume: settings.volume,
                            muted,
                        },
                    );
                    Ok(())
                })();
                if result.is_ok() {
                    if let Some(ended_run) = ended_run {
                        self.emit_ended(ended_run);
                    } else {
                        self.prepare_reserved_incoming();
                    }
                } else {
                    let _ = self.primary.configure_audio(&previous_settings);
                    let _ = self.secondary.configure_audio(&previous_settings);
                    self.shared.lock().settings = previous_settings;
                    let (gain, muted) = self.output_gain_state();
                    self.apply_output_gain_to_pipelines(gain, muted);
                }
                result
            }
            BackendCommand::SetOutputVolume {
                volume,
                volume_scale,
                muted,
            } => {
                let volume = if volume.is_finite() {
                    volume.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                {
                    let mut shared = self.shared.lock();
                    shared.settings.volume = volume;
                    shared.settings.volume_scale = volume_scale;
                    shared.settings.muted = muted;
                }
                let (gain, muted) = self.output_gain_state();
                self.apply_output_gain_to_pipelines(gain, muted);
                push_event(&self.events, BackendEvent::AudioApplied { volume, muted });
                self.end_passthrough_if_needed()
            }
            BackendCommand::SetLoudness { run, loudness } => {
                // A run that waits to play takes what it is prepared with.
                if self.timing_run_id() == Some(run) {
                    if let Some(current) = self.shared.lock().current.as_mut() {
                        current.stream.loudness = loudness.clone();
                    }
                    self.active_pipeline_mut().set_loudness(loudness);
                }
                Ok(())
            }
            BackendCommand::SetPlaybackRate(rate) => self.set_playback_rate(rate),
            BackendCommand::SetVisualizerEnabled(enabled) => self.set_visualizer_enabled(enabled),
            BackendCommand::SetPictureEnabled(enabled) => {
                self.set_picture_enabled(enabled);
                Ok(())
            }
            BackendCommand::Release => {
                if !self.desired_playing
                    && self.shared.lock().current.is_some()
                    && self.active_pipeline().has_session()
                {
                    self.give_output_back();
                } else {
                    self.retire_playback();
                    self.release_held_output();
                }
                Ok(())
            }
            BackendCommand::Play { run } => {
                if self.run_is_current(run) {
                    let result = self.start_status_resume();
                    if result.is_ok() {
                        self.prepare_reserved_incoming();
                    }
                    result
                } else {
                    Ok(())
                }
            }
            BackendCommand::Pause { run } => {
                if self.run_is_current(run) {
                    self.start_status_pause(None)
                } else {
                    Ok(())
                }
            }
            BackendCommand::FadeOut { run, millis } => {
                if self.run_is_current(run) {
                    self.start_status_pause(Some(Duration::from_millis(millis)))
                } else {
                    Ok(())
                }
            }
            BackendCommand::Stop { run } => {
                if !self.run_is_current(run) {
                    return;
                }
                self.retire_playback();
                push_event(&self.events, BackendEvent::Position { run, millis: 0 });
                push_event(
                    &self.events,
                    BackendEvent::State {
                        run,
                        state: BackendState::Stopped,
                    },
                );
                Ok(())
            }
            BackendCommand::Seek {
                run,
                position_millis,
            } => {
                if self.run_is_current(run) && self.active_pipeline().released_at().is_some() {
                    // The run plays on from there once it holds the output again.
                    let target = self.active_pipeline().physical_seek_target(position_millis);
                    self.active_pipeline_mut()
                        .move_released(gst::ClockTime::from_mseconds(target));
                    self.push_logical_position(position_millis);
                    Ok(())
                } else if self.run_is_current(run) {
                    let result = self.start_seek(position_millis);
                    if result.is_ok() {
                        self.prepare_reserved_incoming();
                    }
                    result
                } else {
                    Ok(())
                }
            }
        };

        if let Err(error) = result {
            let run = command_run;
            if let Some(run) = run
                && (changes_transport || !self.active_pipeline().has_session())
            {
                self.fail_playback(Some(run), error);
            } else {
                push_event(&self.events, BackendEvent::OperationFailed { run, error });
            }
        }
    }

    /// Starts `item`. With a `skip_fade`, what sounds fades out over it while `item` fades
    /// in over that, where the output plays the two together; else what plays stops at once.
    fn play_prepared(
        &mut self,
        item: PreparedRun,
        next: Option<PreparedNext>,
        start_position_millis: u64,
        skip_fade: Duration,
        fade_in: Duration,
    ) -> Result<(), BackendFailure> {
        // A track asked for while the one before it still waits to start takes its place.
        if let Some(deferred) = &mut self.deferred {
            *deferred = DeferredStart {
                item: item.clone(),
                next,
                start_position_millis,
                skip_fade,
                fade_in,
            };
            self.shared.lock().current = Some(item);
            self.push_state(BackendState::Buffering);
            return Ok(());
        }
        let fades = !skip_fade.is_zero() && self.desired_playing && self.status_fade.is_none();
        // The stream that sounds fades out under the new one. Where the stream that was to
        // play never sounded, or made way, the one still fading out before it fades on.
        let sounding = Some(self.active_slot())
            .filter(|slot| {
                fades
                    && self.pipeline_for_slot(*slot).sounds()
                    && self.shared.lock().pipeline_id(*slot).is_some()
            })
            .zip(self.timing_run_id());
        let fading = self.overlap().filter(|_| fades);
        // Two streams sound, and there are two players: the one that started last makes way
        // quickly, and the track starts on its player once it has. Stopping either at once
        // would be heard as a step.
        if let (Some((current, _)), Some((tail, _))) = (sounding, fading)
            && self.pipeline_for_slot(tail).transition_level() > SILENT_LEVEL
        {
            let _ = self
                .pipeline_for_slot(current)
                .overlap(MAKE_WAY_FADE, MAKE_WAY_FADE);
            {
                let mut shared = self.shared.lock();
                shared.set_pipeline_id(current, None);
                shared.current = Some(item.clone());
                shared.next = None;
            }
            self.deferred = Some(DeferredStart {
                item,
                next,
                start_position_millis,
                skip_fade,
                fade_in,
            });
            self.seek = SeekState::default();
            self.session_prerolled = false;
            self.awaiting_playing = true;
            self.clear_incoming();
            self.push_state(BackendState::Buffering);
            return Ok(());
        }
        self.desired_playing = true;
        let command_started_at = Instant::now();
        self.play_command_started_at = Some(command_started_at);
        let _ = self.cancel_status_fade();
        self.transition = Transition::None;
        let settings = self.settings();
        let playback_rate = self.playback_rate();
        let (slot, tail) = match (sounding, fading) {
            (Some((from, old_run)), _) => {
                self.stop_pipeline(inactive_slot(from));
                let _ = self.pipeline_for_slot(from).overlap(skip_fade, skip_fade);
                (inactive_slot(from), Some((from, old_run)))
            }
            (None, Some((from, old_run))) => {
                self.stop_pipeline(inactive_slot(from));
                (inactive_slot(from), Some((from, old_run)))
            }
            (None, None) => {
                self.stop_pipeline(Slot::Primary);
                self.stop_pipeline(Slot::Secondary);
                (Slot::Primary, None)
            }
        };
        let output_gain = settings.output_gain();
        let muted = settings.muted;
        let start_millis =
            SourceClock::from_stream(&item.stream).physical_seek(start_position_millis);
        let visualizer_enabled = {
            let mut shared = self.shared.lock();
            shared.settings = settings.clone();
            shared.current = Some(item.clone());
            shared.next = next;
            shared.active = slot;
            shared.visualizer_enabled
        };
        if visualizer_enabled {
            push_event(
                &self.events,
                BackendEvent::Visualizer {
                    run: item.run,
                    levels: Vec::new(),
                },
            );
        }
        self.push_state(BackendState::Buffering);
        let pipeline_started_at = Instant::now();
        let needs_preroll_seek = start_millis > 0
            || item.stream.end_millis().is_some()
            || playback_rate != DEFAULT_PLAYBACK_RATE;
        // A stream that fades in over another joins the mixer once it has audio to hand it:
        // the mixer would wait for it, and the stream that fades out with it. It plays as
        // soon as it has prepared.
        let startup_state = if needs_preroll_seek || tail.is_some() {
            gst::State::Paused
        } else {
            gst::State::Playing
        };
        let started = self.start_pipeline(
            slot,
            &item,
            &settings,
            output_gain,
            muted,
            playback_rate,
            startup_state,
            // Over what plays it fades in as that fades out; by itself, only where it was
            // asked to, and not on an output that takes its samples unchanged.
            tail.map(|_| skip_fade)
                .or_else(|| Some(fade_in).filter(|fade| !fade.is_zero() && !settings.bit_perfect)),
            match tail {
                Some(_) => Join::Later { overlaps: true },
                None if needs_preroll_seek => Join::AtSeek,
                None => Join::Now,
            },
        );
        if let Err(error) = started {
            if let Some((from, _)) = tail {
                self.stop_pipeline(from);
            }
            return Err(error);
        }
        if let Some((from, old_run)) = tail {
            self.transition = Transition::Overlap { from, old_run };
        }
        self.sync_visualizer_taps(visualizer_enabled);
        info!(
            run = %item.run,
            uri_scheme = %stream_uri_scheme(item.stream.uri()),
            stream_windowed = item.stream.end_millis().is_some(),
            start_millis,
            playback_rate,
            audio_output = self.pipeline_for_slot(slot).audio_output_factory().as_deref().unwrap_or("unknown"),
            fades_over = tail.is_some(),
            elapsed_ms = command_started_at.elapsed().as_millis(),
            pipeline_ms = pipeline_started_at.elapsed().as_millis(),
            "queued GStreamer playback item"
        );
        self.session_started(start_millis, needs_preroll_seek, gst::State::Playing);
        if let Some(duration) = self.pipeline_for_slot(slot).fixed_duration() {
            self.push_duration(duration);
        }
        self.apply_join_bounds();
        self.prepare_incoming_when_near();
        Ok(())
    }

    /// Starts the track that waited for a stream to make way.
    fn start_deferred(&mut self) {
        let Some(deferred) = self.deferred.take() else {
            return;
        };
        let run = deferred.item.run;
        if let Err(error) = self.play_prepared(
            deferred.item,
            deferred.next,
            deferred.start_position_millis,
            deferred.skip_fade,
            deferred.fade_in,
        ) {
            self.fail_playback(Some(run), error);
        }
    }

    /// `next` as it joins the run that plays: without its overlap where the output could
    /// not play the two together.
    fn without_refused_overlap(&self, mut next: PreparedNext) -> PreparedNext {
        if let Some((run, refused)) = &self.refused
            && Some(*run) == self.timing_run_id()
            && *refused == next
        {
            next.transition = NextTransition {
                overlap_millis: 0,
                fade_out_millis: 0,
                fade_in_millis: 0,
                ..next.transition
            };
        }
        next
    }

    /// Whether the stream the player in `joining` prepared may play over the one in `playing`.
    fn may_join(&self, joining: Slot, playing: Slot) -> bool {
        let playing = self.pipeline_for_slot(playing);
        !playing.takes_one_stream()
            && self
                .pipeline_for_slot(joining)
                .may_join(playing.played_layout())
    }

    /// An output plays two streams together only in one format, and converts none to make an
    /// overlap: the stream that follows plays in another, so it follows without one. A stream
    /// that passes undecoded plays alone, and what follows queues behind it as planned: the
    /// player prepared to play over it before its format was known goes.
    fn refuse_overlap(&mut self) {
        if self.active_pipeline().takes_one_stream() {
            self.clear_incoming();
            return;
        }
        let Some((run, planned)) = self.timing_run_id().zip(self.shared.lock().next.clone()) else {
            return;
        };
        debug!(
            ?run,
            next = ?planned.run,
            "the next track plays in another format than the output's: no overlap"
        );
        self.refused = Some((run, planned.clone()));
        let next = self.without_refused_overlap(planned);
        self.prepare_next(Some(next));
    }

    /// Tells the player that plays where its stream's sound ends before the stream that
    /// follows, and where that one's begins when it follows on this player, as the join
    /// between them plans.
    fn apply_join_bounds(&self) {
        let pipeline = self.active_pipeline();
        let one_stream = pipeline.takes_one_stream();
        let several_streams =
            (pipeline.gapless()).is_some_and(|gapless| gapless.lock().several_streams);
        let shared = self.shared.lock();
        let (out_end, next_start) = shared.next.as_ref().map_or((None, None), |next| {
            let follows = (shared.current.as_ref()).is_some_and(|current| {
                follows_on_player(current, next, one_stream, several_streams)
            });
            // The stream that follows is cut in its file's time, where a track of a
            // longer file does not start at zero.
            (
                next.transition.out_end_millis,
                follows.then(|| {
                    SourceClock::from_stream(&next.stream)
                        .physical_seek(next.transition.in_start_millis)
                }),
            )
        });
        drop(shared);
        pipeline.set_join_bounds(out_end, next_start);
    }

    fn prepare_next(&mut self, next: Option<PreparedNext>) {
        let Some(next) = next else {
            self.clear_prepared_next();
            return;
        };
        if self
            .incoming()
            .is_some_and(|incoming| incoming.item == next)
            || self
                .activating()
                .is_some_and(|pending| pending.item() == &next)
        {
            return;
        }

        if self.replan_incoming(&next) {
            return;
        }

        let ended_run = self.cancel_handoff_for_replan();
        if let Some(ended_run) = ended_run {
            let mut shared = self.shared.lock();
            shared.next = Some(next);
            drop(shared);
            self.emit_ended(ended_run);
            return;
        }

        self.set_next(&next);
        self.prepare_incoming_when_near();
    }

    /// Gives the stream that follows its player once the join is near. Until then it has
    /// none: a plan that changes mid-track changes no player, and no second decoder runs for
    /// the length of a track.
    fn prepare_incoming_when_near(&mut self) {
        // A run that gave its held output back prepares nothing until it holds it again.
        if self.incoming().is_some()
            || self.activating().is_some()
            || self.overlap().is_some()
            || self.active_pipeline().released_at().is_some()
        {
            return;
        }
        let Some(next) = self.shared.lock().next.clone() else {
            return;
        };
        if self.join_is_near(&next) {
            self.prepare_incoming(&next);
        }
    }

    /// Whether what is left of the stream that plays is within `PREPARE_LEAD` of where the
    /// next one joins it.
    fn join_is_near(&self, next: &PreparedNext) -> bool {
        // Nothing is known of what is left before the stream that plays has prepared, nor
        // for a moment after: the tick asks again. A stream whose length stays unknown has no
        // join to time.
        if !self.session_prerolled {
            return false;
        }
        let pipeline = self.active_pipeline();
        let (Some(position), Some(duration)) = (pipeline.joins_at(), pipeline.duration()) else {
            return false;
        };
        let remaining = pipeline.remaining(clock_millis(position), clock_millis(duration));
        let lead = next.transition.overlap_millis + PREPARE_LEAD.as_millis() as u64;
        remaining <= crossfade_start_remaining_millis(lead, self.playback_rate())
    }

    /// Takes `next` as the stream that follows and where the two are cut.
    fn set_next(&self, next: &PreparedNext) {
        {
            let mut shared = self.shared.lock();
            shared.next = Some(next.clone());
            if let Some(gapless) = self.pipeline_for_slot(shared.active).gapless() {
                gapless.lock().next_needed = None;
            }
        }
        self.apply_join_bounds();
    }

    /// Gives the stream that waits on the other player another plan for its join, whether it
    /// did. That player stays as it is where the plan changes nothing it was built for:
    /// whether the two streams overlap, where the stream starts, and whether it fades in. A
    /// setting someone drags sends a plan a step, and a player stopped and built again that
    /// often, a video's above all, does not survive it.
    fn replan_incoming(&mut self, next: &PreparedNext) -> bool {
        let Some(incoming) = self.incoming_mut().filter(|incoming| {
            let (old, new) = (incoming.item.transition, next.transition);
            incoming.item.run == next.run
                && incoming.item.stream == next.stream
                && old.overlaps() == new.overlaps()
                && old.in_start_millis == new.in_start_millis
                && fade_in(&incoming.item).is_some() == fade_in(next).is_some()
        }) else {
            return false;
        };
        incoming.item.transition = next.transition;
        let slot = incoming.slot;
        if let Some(fade_in) = fade_in(next) {
            self.pipeline_for_slot(slot).retime_fade_in(fade_in);
        }
        self.set_next(next);
        true
    }

    fn clear_prepared_next(&mut self) {
        let ended_run = self.cancel_handoff_for_replan();
        {
            let mut shared = self.shared.lock();
            shared.next = None;
            if let Some(gapless) = self.pipeline_for_slot(shared.active).gapless() {
                let mut gapless = gapless.lock();
                gapless.about_to_finish_pending = false;
                gapless.next_needed = None;
            }
        }
        self.apply_join_bounds();
        if let Some(ended_run) = ended_run {
            self.emit_ended(ended_run);
        }
    }

    pub(super) fn start_seek(&mut self, millis: u64) -> Result<(), BackendFailure> {
        let _ = self.cancel_status_fade();
        self.finish_overlap();
        // A queued URI, or a drain past a failed one, cannot be taken back by a seek.
        let current_after_gapless_cancel = self.cancel_handoff_for_seek().or_else(|| {
            (self.active_pipeline().has_pending_gapless() || self.active_pipeline().draining())
                .then(|| self.current_item().ok())
                .flatten()
        });
        let target_state = if self.desired_playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        let current_after_gapless_cancel = current_after_gapless_cancel.or_else(|| {
            (self.active_pipeline().native_seekable() == Some(false))
                .then(|| self.current_item().ok())
                .flatten()
                .filter(|item| item.stream.time_seekable())
        });
        // A held output opens again at the target. After a flush alsasink plays on for 200 ms
        // of what it held and drops the target's first 200 ms (GStreamer 1.28; playbin3 into
        // alsasink alone does it).
        let reopen = current_after_gapless_cancel.or_else(|| {
            (self.active_pipeline().direct_device().is_some())
                .then(|| self.current_item().ok())
                .flatten()
        });
        if let Some(current) = reopen {
            // Reopening a bounded source at its end asks for no audio; the track is finished.
            if current.stream.time_seekable()
                && current
                    .stream
                    .end_millis()
                    .is_some_and(|end| current.stream.start_millis().saturating_add(millis) >= end)
            {
                self.emit_ended(current.run);
                return Ok(());
            }
            self.start_item_session_at_millis(current, millis, target_state)?;
            self.push_logical_position(millis);
            return Ok(());
        }
        if !self.desired_playing
            && let Err(error) = self.active_pipeline().set_state(gst::State::Paused)
        {
            self.retire_playback();
            return Err(error);
        }
        let target = self.active_pipeline().physical_seek_target(millis);
        // Repeating the running target, as repeated lyric taps do, needs no new seek.
        if self.seek.in_flight == Some(target) {
            self.seek.queued = None;
            return Ok(());
        }
        if self.seek.in_flight.is_some() || !self.session_prerolled {
            self.seek.queued = Some(target);
            return Ok(());
        }
        self.send_seek(target).inspect_err(|error| {
            warn!(%error, target_millis = millis, "GStreamer seek request failed");
            if let Some(position) = self.active_pipeline().position() {
                self.push_position(clock_millis(position));
            }
        })
    }

    fn send_seek(&mut self, target: u64) -> Result<(), BackendFailure> {
        let state = if self.desired_playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        // A source that cannot seek natively reopens at the requested source time.
        if self.active_pipeline().native_seekable() == Some(false)
            && let Some(current) = self
                .current_item()
                .ok()
                .filter(|item| item.stream.time_seekable())
        {
            let logical = self.active_pipeline().logical_position(target);
            self.start_item_session_at_millis(current, logical, state)?;
            self.push_logical_position(logical);
            return Ok(());
        }
        self.active_pipeline().seek_physical_millis(target)?;
        self.seek.in_flight = self.active_pipeline().seek_in_progress().then_some(target);
        if let Err(error) = self.active_pipeline().set_state(state) {
            self.retire_playback();
            return Err(error);
        }
        Ok(())
    }

    /// Seek bookkeeping for a session just started at `start_millis`.
    fn session_started(&mut self, start_millis: u64, needs_preroll_seek: bool, state: gst::State) {
        self.seek = SeekState {
            in_flight: None,
            queued: needs_preroll_seek.then_some(start_millis),
        };
        self.session_prerolled = false;
        self.awaiting_playing = state == gst::State::Playing;
    }

    fn cancel_gapless_pending(&self) -> Option<(PreparedRun, PreparedNext)> {
        let shared = self.shared.lock();
        let gapless = self.pipeline_for_slot(shared.active).gapless()?;
        let mut gapless = gapless.lock();
        let pending = gapless.pending.take()?;
        let current = shared.current.clone()?;
        gapless.about_to_finish_pending = false;
        Some((current, pending))
    }

    fn cancel_handoff_for_seek(&mut self) -> Option<PreparedRun> {
        let pending = self.abandon_activating()?;
        let ended = self.handoff_outgoing_ended(&pending);
        self.stop_pipeline(pending.incoming.slot);
        if ended {
            self.shared.lock().current.clone()
        } else {
            None
        }
    }

    fn prepare_reserved_incoming(&mut self) {
        self.prepare_incoming_when_near();
    }

    fn current_item(&self) -> Result<PreparedRun, BackendFailure> {
        self.shared
            .lock()
            .current
            .clone()
            .ok_or_else(|| "No current playback item is active".into())
    }

    fn start_item_session_at_millis(
        &mut self,
        mut item: PreparedRun,
        position_millis: u64,
        target_state: gst::State,
    ) -> Result<(), BackendFailure> {
        let (settings, volume, muted, playback_rate, visualizer_enabled, slot) =
            self.session_context();
        if item.stream.time_seekable()
            && (item.stream.time_offset_millis().is_some()
                || self.active_pipeline().native_seekable() == Some(false))
        {
            *item.stream.stream = item
                .stream
                .reopened_at(position_millis)
                .map_err(|error| error.to_string())?;
        }
        // A reopened source begins where its server starts it; one that starts on whole
        // seconds begins a little before the position, with nothing in between to seek over.
        let start_millis = if item.stream.time_offset_millis().is_some() {
            0
        } else {
            SourceClock::from_stream(&item.stream).physical_seek(position_millis)
        };
        let run = item.run;
        let needs_preroll_seek = start_millis > 0
            || (item.stream.end_millis().is_some() && item.stream.time_offset_millis().is_none())
            || (playback_rate != DEFAULT_PLAYBACK_RATE
                && item.stream.time_offset_millis().is_none());
        let startup_state = if needs_preroll_seek {
            gst::State::Paused
        } else {
            target_state
        };
        self.start_pipeline(
            slot,
            &item,
            &settings,
            volume,
            muted,
            playback_rate,
            startup_state,
            None,
            if needs_preroll_seek {
                Join::AtSeek
            } else {
                Join::Now
            },
        )?;
        let tap = self.visualizer_tap(slot, visualizer_enabled);
        self.pipeline_for_slot_mut(slot).set_visualizer_tap(tap);
        self.session_started(start_millis, needs_preroll_seek, target_state);
        // A stream that passes undecoded tells so as it reaches the output.
        push_event(&self.events, BackendEvent::Bitstream { run, active: false });
        Ok(())
    }

    /// Plays what plays on from where it is, on its output opened anew. Returns the run
    /// that a handoff in progress ended.
    fn reopen_output(&mut self) -> Result<Option<RunId>, BackendFailure> {
        let Some(current) = self.shared.lock().current.clone() else {
            return Ok(None);
        };
        let position_millis = self.restart_position_millis();
        let ended_run = self.cancel_handoff_for_replan();
        let target_state = if self.desired_playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        self.start_item_session_at_millis(current, position_millis, target_state)?;
        self.push_logical_position(position_millis);
        if !self.desired_playing {
            self.push_state(BackendState::Paused);
        }
        Ok(ended_run)
    }

    /// The logical position a restarted session continues from.
    fn restart_position_millis(&self) -> u64 {
        self.seek
            .queued
            .or(self.seek.in_flight)
            .or_else(|| self.active_pipeline().position().map(clock_millis))
            .map(|position| self.active_pipeline().logical_position(position))
            .unwrap_or_default()
    }

    /// A setting that changes samples continues the current track decoded. A held output's
    /// level is its own, and nothing else changes its samples.
    fn end_passthrough_if_needed(&mut self) -> Result<(), BackendFailure> {
        if self.active_pipeline().bitstream_format().is_none()
            || self.active_pipeline().plays_held()
        {
            return Ok(());
        }
        let current = self.current_item()?;
        let allowed = {
            let shared = self.shared.lock();
            passthrough_allowed(
                &shared.settings,
                shared.playback_rate,
                shared.processing.as_ref(),
                current.stream.loudness.as_ref(),
            )
        };
        if allowed {
            return Ok(());
        }
        let position = self.restart_position_millis();
        let state = if self.desired_playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        self.start_item_session_at_millis(current, position, state)?;
        self.push_logical_position(position);
        if !self.desired_playing {
            self.push_state(BackendState::Paused);
        }
        self.prepare_reserved_incoming();
        Ok(())
    }

    fn session_context(&self) -> (BackendAudioSettings, f64, bool, f64, bool, Slot) {
        let shared = self.shared.lock();
        (
            shared.settings.clone(),
            shared.settings.output_gain(),
            shared.settings.muted,
            shared.playback_rate,
            shared.visualizer_enabled,
            shared.active,
        )
    }

    fn set_processing(&mut self, request: ProcessingRequest) {
        if let Err(message) =
            audio_processing::effects::EffectsBin::validate_available(&request.config)
        {
            push_event(
                &self.events,
                BackendEvent::ProcessingFailed {
                    output: request.output,
                    message,
                },
            );
            return;
        }
        self.shared.lock().processing = Some(request.clone());
        let mut applied = true;
        if let Err(message) = self.active_pipeline_mut().configure_processing(&request) {
            applied = false;
            push_event(
                &self.events,
                BackendEvent::ProcessingFailed {
                    output: request.output.clone(),
                    message: message.to_string(),
                },
            );
        }
        self.sync_processing_taps();
        if let Err(error) = self.end_passthrough_if_needed() {
            self.fail_playback(self.timing_run_id(), error);
        }
        // Without effects in use, nothing else reports neutral processing applied.
        let graph_unused = self.active_pipeline().plays_unaltered();
        if applied && (graph_unused || self.shared.lock().current.is_none()) {
            let rate = 48_000;
            let preamp_db = request.config.equalizer.as_ref().map_or(0.0, |p| {
                audio_processing::effects::effective_preamp_db(p, rate)
            });
            push_event(
                &self.events,
                BackendEvent::ProcessingApplied {
                    output: request.output,
                    config: request.config,
                    sample_rate: None,
                    preamp_db,
                },
            );
        }
    }

    fn poll_processing(&mut self) {
        let Some((polled, output)) = self
            .session
            .with_tail(|tail| (tail.processing.poll(), tail.processing_output()))
        else {
            return;
        };
        match polled {
            Ok(Some((config, sample_rate, preamp_db))) => push_event(
                &self.events,
                BackendEvent::ProcessingApplied {
                    output,
                    config,
                    sample_rate,
                    preamp_db,
                },
            ),
            Err(message) => push_event(
                &self.events,
                BackendEvent::ProcessingFailed { output, message },
            ),
            Ok(None) => {}
        }
    }

    /// Handles every input already queued. Returns false after a shutdown request.
    #[cfg(test)]
    fn poll_bus(&mut self) -> bool {
        let inputs = self.inputs.try_iter().collect();
        self.handle_inputs(inputs)
    }

    fn handle_inputs(&mut self, inputs: VecDeque<WorkerInput>) -> bool {
        let mut inputs = inputs.into_iter().peekable();
        let mut outputs_changed = false;
        while let Some(input) = inputs.next() {
            match input {
                WorkerInput::OutputsChanged => outputs_changed = true,
                WorkerInput::Command(command) => self.handle_command(*command),
                WorkerInput::Processing(request) => self.set_processing(request),
                WorkerInput::Bus(slot, id, message) => {
                    // Use the latest consecutive refill update to avoid an unnecessary pause.
                    let superseded = message.type_() == gst::MessageType::Buffering
                        && inputs.peek().is_some_and(|next| {
                            matches!(next, WorkerInput::Bus(next_slot, _, next)
                                if *next_slot == slot
                                    && next.type_() == gst::MessageType::Buffering
                                    && next.src() == message.src())
                        });
                    if !superseded {
                        self.handle_message(slot, id, &message);
                    }
                }
                WorkerInput::Session(message) => self.handle_session_message(&message),
                WorkerInput::OutputFailed(error) => self.output_failed(error),
                WorkerInput::DirectCaps(slot, id, caps) => {
                    if self.pipeline_for_slot(slot).awaits_stream_start() {
                        self.queued_caps = Some((slot, id, caps));
                    } else {
                        self.report_direct_output(slot, id, Some(&caps));
                        self.report_bitstream(slot, id);
                    }
                    // The stream that plays tells its format after the one prepared to
                    // play over it told its own: the two are compared again.
                    if self.is_active_slot(slot)
                        && let Some(joining) = self
                            .incoming()
                            .filter(|incoming| incoming.item.transition.overlaps())
                            .map(|incoming| incoming.slot)
                        && !self.may_join(joining, slot)
                    {
                        self.refuse_overlap();
                    }
                }
                WorkerInput::Wake => {}
                WorkerInput::Shutdown => return false,
            }
        }
        if outputs_changed {
            self.outputs_changed();
        }
        self.sync_hold();
        true
    }

    /// What the output session's pipeline posted: its failure fails what plays, and its
    /// effects report through it.
    fn output_failed(&mut self, error: BackendFailure) {
        error!(message = %error, "GStreamer output error");
        if self.active_pipeline().has_session() {
            self.fail_playback(self.timing_run_id(), error);
        }
    }

    fn handle_session_message(&mut self, message: &gst::Message) {
        match self.session.handle_message(message) {
            SessionMessage::Failed(error) => self.output_failed(error),
            SessionMessage::Processing => self.poll_processing(),
            SessionMessage::Meter(peak_db) => {
                if let Some(output) = self.active_pipeline().processing_output() {
                    push_event(
                        &self.events,
                        BackendEvent::ProcessingMeter {
                            output,
                            peak_db,
                            spectrum_db: Vec::new(),
                        },
                    );
                }
            }
            SessionMessage::Due | SessionMessage::None => {}
        }
    }

    /// What the players said of streams whose start or end the output has now taken.
    fn handle_due_messages(&mut self) {
        for (slot, id, message) in self.session.take_due() {
            self.handle_message(slot, id, &message);
        }
    }

    /// The engine's identity as the holder of an output, as its pipelines name it.
    fn holder(&self) -> usize {
        Arc::as_ptr(&self.shared) as usize
    }

    /// A held output gives way to another application that asks only while nothing plays.
    fn sync_hold(&self) {
        let pipeline = self.active_pipeline();
        if let Some(device) = pipeline.direct_device() {
            device.set_playing(self.desired_playing && pipeline.has_session());
        }
    }

    /// What plays on a device that left stops where it is, to play on when the device is back.
    fn outputs_changed(&mut self) {
        if take_release_request(self.holder()) {
            push_event(&self.events, BackendEvent::ReleaseRequested);
        }
        let settings = self.settings();
        let Some(change) = self
            .outputs
            .as_mut()
            .map(|outputs| outputs.change(settings.audio_output.as_deref()))
        else {
            return;
        };
        if change.returned {
            push_event(&self.events, BackendEvent::OutputReturned);
        }
        if let Some(device) = change.default {
            push_event(&self.events, BackendEvent::DefaultOutputChanged { device });
        }
        if change.reopen && self.active_pipeline().has_session() {
            // A crossfade tail never moves to the new device.
            self.finish_overlap();
            match self.reopen_output() {
                Ok(Some(ended_run)) => self.emit_ended(ended_run),
                Ok(None) => self.prepare_reserved_incoming(),
                Err(failure) => self.fail_playback(self.timing_run_id(), failure),
            }
        }
        if change.lost
            && let Some(run) = self.timing_run_id()
            && let Some(selected) = settings.audio_output.as_deref()
        {
            self.fail_playback(Some(run), selected_output_unavailable(selected));
        }
    }

    /// The next time the worker must act without a new input.
    fn next_deadline(&self) -> Option<Duration> {
        let warnings = self
            .audio_warnings
            .lock()
            .iter()
            .map(|burst| AUDIO_WARNING_WINDOW.saturating_sub(burst.first_at.elapsed()))
            .min();
        match (self.playback_deadline(), warnings) {
            (Some(playback), Some(warnings)) => Some(playback.min(warnings)),
            (playback, warnings) => playback.or(warnings),
        }
    }

    fn playback_deadline(&self) -> Option<Duration> {
        const STEP: Duration = Duration::from_millis(50);
        if self.status_fade.is_some() || self.deferred.is_some() || self.overlap().is_some() {
            return Some(STEP);
        }
        if !self.desired_playing || !self.active_pipeline().has_session() {
            return None;
        }
        if self
            .active_pipeline()
            .gapless()
            .is_some_and(|gapless| gapless.lock().about_to_finish_pending)
        {
            return Some(STEP);
        }
        // A picture is timed by the sound often enough that a pause or a seek does not show.
        if self.active_pipeline().shows_picture() {
            return Some(STEP * 2);
        }
        let report = Duration::from_millis(500).saturating_sub(self.last_position_tick.elapsed());
        Some(
            self.crossfade_start_wait()
                .map_or(report, |wait| wait.min(report)),
        )
    }

    fn crossfade_start_wait(&self) -> Option<Duration> {
        let overlap = self
            .shared
            .lock()
            .next
            .as_ref()
            .map(|next| next.transition.overlap_millis)
            .filter(|overlap| *overlap > 0)?;
        let pipeline = self.active_pipeline();
        let remaining = pipeline.remaining(
            clock_millis(pipeline.joins_at()?),
            clock_millis(pipeline.duration()?),
        );
        let start = crossfade_start_remaining_millis(
            overlap + OVERLAP_LEAD.as_millis() as u64,
            self.playback_rate(),
        );
        // Past the point it is set up at, readiness messages drive the start instead.
        let wait = remaining.checked_sub(start).filter(|wait| *wait > 0)?;
        Some(Duration::from_millis(
            (wait as f64 / self.playback_rate()).ceil() as u64,
        ))
    }

    /// What a held output plays for the run on `slot`: the decoded caps when a stream's caps
    /// arrive, the hardware's own report once the output took the stream. An output that
    /// doesn't play the stream as it accepted it fails playback: a hardware rate or format
    /// other than the one negotiated would play at the wrong pitch.
    fn report_direct_output(&mut self, slot: Slot, id: PipelineId, caps: Option<&gst::Caps>) {
        let live = self.shared.lock().pipeline_is_live(slot, id);
        if !live || !self.is_active_slot(slot) {
            return;
        }
        let pipeline = self.pipeline_for_slot(slot);
        let (Some(run), Some(format), Some(device)) = (
            self.run_for_slot(slot),
            pipeline.held_format(),
            pipeline.direct_device(),
        ) else {
            return;
        };
        // A player plays before the output has its stream: the output's session plays what
        // came before until the stream's first block reaches it, and a stream in another
        // format then opens the device again in that.
        if caps.is_none() && !pipeline.reached_output() {
            self.readback = Some((slot, id));
            return;
        }
        // Each stream that reaches the held output tells what the output is, before what it gets.
        if caps.is_some() {
            push_event(
                &self.events,
                BackendEvent::OutputHeld {
                    held: super::direct::held_output(&**device),
                },
            );
        }
        let reached = caps.cloned().or_else(|| pipeline.held_facts());
        let decoded = reached.as_ref().and_then(|caps| decoded_format(caps));
        let core_only = reached
            .as_ref()
            .and_then(|caps| {
                caps.structure(0)?
                    .get::<bool>(audio_processing::IEC61937_CORE)
                    .ok()
            })
            .unwrap_or(false);
        let read = || match format {
            HeldFormat::Dsd { .. } => device
                .dsd_readback()
                .map(|running| running.map(|tuple| HeldFormat::Dsd { tuple })),
            HeldFormat::Pcm { .. } | HeldFormat::Dop { .. } => device
                .readback()
                .map(|running| running.map(|tuple| HeldFormat::Pcm { tuple })),
        };
        let readback = match caps.is_none().then(read).transpose() {
            Ok(readback) => readback.flatten(),
            Err(reason) => {
                let failure = BackendFailure::with_kind(FailureKind::Output, reason);
                self.fail_playback(Some(run), failure);
                return;
            }
        };
        if let Some(readback) = readback
            && !format.runs_as(&readback)
        {
            let describe = |format: &HeldFormat| match format {
                HeldFormat::Pcm { tuple } | HeldFormat::Dop { tuple } => {
                    format!("{} Hz in {}", tuple.rate, tuple.format.gst_name())
                }
                HeldFormat::Dsd { tuple } => format!("DSD at {} Hz", tuple.rate),
            };
            let failure = BackendFailure::with_kind(
                FailureKind::Output,
                format!(
                    "The output runs at {}, not the {} it accepted",
                    describe(&readback),
                    describe(&format)
                ),
            );
            self.fail_playback(Some(run), failure);
            return;
        }
        if let Some(decoded) = decoded {
            push_event(
                &self.events,
                BackendEvent::DirectOutput {
                    run,
                    decoded,
                    output: format,
                    readback,
                    own_volume: device.has_own_volume(),
                    core_only,
                    mixed: self.overlap().is_some(),
                },
            );
        }
    }

    /// A stream that reaches the output undecoded, for the receiver behind it, plays as a
    /// bitstream: the run on `slot` is told so once it arrives, as bursts or whole.
    fn report_bitstream(&mut self, slot: Slot, id: PipelineId) {
        let live = self.shared.lock().pipeline_is_live(slot, id);
        let pipeline = self.pipeline_for_slot(slot);
        if !live
            || !self.is_active_slot(slot)
            || !(pipeline.bitstream_format())
                .is_some_and(|format| super::direct::dsd_format(&format).is_none())
        {
            return;
        }
        if let Some(run) = self.run_for_slot(slot) {
            push_event(&self.events, BackendEvent::Bitstream { run, active: true });
        }
    }

    fn log_audio_warnings(&self) {
        let bursts = {
            let mut bursts = self.audio_warnings.lock();
            if bursts
                .iter()
                .all(|burst| burst.first_at.elapsed() < AUDIO_WARNING_WINDOW)
            {
                return;
            }
            std::mem::take(&mut *bursts)
        };
        for burst in bursts {
            self.log_audio_warning(burst);
        }
    }

    fn log_audio_warning(&self, warning: AudioWarningBurst) {
        let element = warning.element.as_deref();
        let slot = if element.is_some_and(|name| self.session.owns_audio_output(name)) {
            Some(self.active_slot())
        } else {
            [Slot::Primary, Slot::Secondary].into_iter().find(|slot| {
                element.is_some_and(|name| self.pipeline_for_slot(*slot).owns_audio_output(name))
            })
        };
        let pipeline = slot.map(|slot| self.pipeline_for_slot(slot));
        let run = slot.and_then(|slot| self.run_for_slot(slot));
        let position_millis = pipeline.and_then(|pipeline| {
            pipeline
                .position()
                .map(|position| pipeline.logical_position(clock_millis(position)))
        });
        let duration_millis = pipeline.and_then(|pipeline| {
            pipeline
                .duration()
                .map(|duration| pipeline.logical_duration(clock_millis(duration)))
        });
        let role = match slot {
            Some(slot) if slot == self.active_slot() => "current",
            Some(_) if run.is_some() => "outgoing",
            Some(_) => "prepared",
            None => "unassigned",
        };
        let last_message = (warning.last_message != warning.first_message)
            .then_some(warning.last_message.as_str());
        warn!(
            category = warning.category, element = ?warning.element,
            message = %warning.first_message, ?last_message, count = warning.count,
            span_ms = (warning.last_at - warning.first_at).as_millis(),
            handling_delay_ms = warning.last_at.elapsed().as_millis(),
            ?slot, run = run.map(RunId::get), role,
            ?position_millis, ?duration_millis,
            buffering_percent = pipeline.and_then(PlayerPipeline::buffering_percent),
            "GStreamer audio output warning"
        );
    }

    fn handle_message(&mut self, slot: Slot, id: PipelineId, message: &gst::Message) {
        if !self.shared.lock().pipeline_is_live(slot, id) {
            return;
        }
        use gst::MessageView;

        let preroll_message = matches!(message.view(), MessageView::AsyncDone(_))
            || matches!(message.view(), MessageView::StateChanged(state)
                if state.current() == gst::State::Paused
                    && state.pending() == gst::State::VoidPending);
        if preroll_message
            && self.message_source_is_pipeline(slot, message)
            && let Err(error) = self.pipeline_for_slot(slot).complete_seek()
        {
            if self.incoming_matches(slot, id) {
                self.fail_incoming(slot, id, error);
            } else if self.is_active_slot(slot) {
                self.seek = SeekState::default();
                push_event(
                    &self.events,
                    BackendEvent::OperationFailed {
                        run: self.timing_run_id(),
                        error,
                    },
                );
                let target = if self.desired_playing {
                    gst::State::Playing
                } else {
                    gst::State::Paused
                };
                if let Err(error) = self.active_pipeline().set_state(target) {
                    self.fail_playback(self.timing_run_id(), error);
                } else if let Some(position) = self.active_pipeline().position() {
                    self.push_position(clock_millis(position));
                }
            } else if self.pending_handoff_matches(slot, id) {
                self.fail_handoff(slot, id, error);
            } else if self.error_is_relevant_slot(slot) {
                self.fail_playback(self.run_for_slot(slot), error);
            }
            return;
        }

        match message.view() {
            MessageView::StreamCollection(collection) => {
                self.pipeline_for_slot_mut(slot)
                    .stream_collection(&collection.stream_collection());
                // A file of several streams has the next one prepared in a player of its own.
                if slot == self.active_slot() {
                    self.prepare_reserved_incoming();
                }
                return;
            }
            MessageView::StreamsSelected(selected) => {
                self.pipeline_for_slot_mut(slot).streams_selected(selected);
                return;
            }
            MessageView::Toc(toc) => {
                self.pipeline_for_slot_mut(slot).toc(&toc.toc().0);
                return;
            }
            // downloadbuffer has every byte of its stream, in a file it removes on closing.
            MessageView::Element(element)
                if element
                    .structure()
                    .is_some_and(|structure| structure.has_name("GstCacheDownloadComplete")) =>
            {
                let file = (element.structure())
                    .and_then(|structure| structure.get::<String>("location").ok());
                let uri = (message.src().and_then(|buffer| buffer.parent()))
                    .filter(|source| source.has_property("uri"))
                    .and_then(|source| source.property::<Option<String>>("uri"));
                if let (Some(uri), Some(file)) = (uri, file) {
                    write_out_c_streams();
                    push_event(
                        &self.events,
                        BackendEvent::StreamBuffered {
                            uri,
                            file: file.into(),
                        },
                    );
                }
                return;
            }
            MessageView::StreamStart(_) if self.message_source_is_pipeline(slot, message) => {
                let initial = !self.pipeline_for_slot(slot).initial_stream_started;
                self.pipeline_for_slot_mut(slot).initial_stream_started = true;
                // Queuing the next URI can precede the current item's first message.
                if self.is_active_slot(slot) && !initial {
                    self.handle_stream_start();
                }
                return;
            }
            MessageView::Buffering(buffering) => {
                // The buffer of a stream's source says how it buffers: downloadbuffer keeps
                // the stream whole in a file, a queue does not.
                let whole = buffering.buffering_stats().0 == gst::BufferingMode::Download;
                if let Some(uri) = (message.src())
                    .and_then(|buffer| buffer.parent())
                    .filter(|source| source.has_property("uri"))
                    .and_then(|source| source.property::<Option<String>>("uri"))
                    .filter(|uri| {
                        (self.stream_buffers.as_ref())
                            .is_none_or(|(last, was)| last != uri || *was != whole)
                    })
                {
                    self.stream_buffers = Some((uri.clone(), whole));
                    push_event(&self.events, BackendEvent::StreamBuffers { uri, whole });
                }
                self.handle_buffering(
                    slot,
                    id,
                    buffering.percent().clamp(0, 100) as u8,
                    buffering.buffering_stats().0,
                );
                return;
            }
            MessageView::SegmentDone(_) => {
                self.pipeline_for_slot(slot).segment_done(message.seqnum())
            }
            MessageView::NewClock(clock) => {
                debug!(?slot, clock = ?clock.clock().map(|clock| clock.name()), "GStreamer playback clock selected");
            }
            // The documented recovery: pausing and resuming lets the pipeline select a clock.
            MessageView::ClockLost(_) => {
                if let Err(error) = self.pipeline_for_slot(slot).recover_clock() {
                    warn!(?slot, %error, "could not recover the GStreamer playback clock");
                }
            }
            MessageView::Latency(_) => self.pipeline_for_slot(slot).recalculate_latency(),
            MessageView::StateChanged(state)
                if state.current() == gst::State::Playing
                    && self.message_source_is_pipeline(slot, message) =>
            {
                self.pipeline_for_slot(slot).end_lock_delay();
            }
            // A held or passed-through output plays with no volume element, which playsink
            // says each time it builds its audio chain.
            MessageView::Warning(warning)
                if warning.error().matches(gst::StreamError::NotImplemented)
                    && self.pipeline_for_slot(slot).takes_one_stream() =>
            {
                debug!(?slot, message = %warning.error(), "GStreamer playback warning");
            }
            MessageView::Warning(warning) => {
                warn!(?slot, message = %warning.error(), details = ?warning.debug(), "GStreamer playback warning");
            }
            _ => {}
        }

        if self.pending_handoff_matches(slot, id) {
            match message.view() {
                MessageView::Error(error) => {
                    let output = self.pipeline_for_slot(slot).audio_output_factory();
                    let details = gstreamer_playback_error(
                        message,
                        "prepared playback handoff",
                        output.as_deref(),
                    )
                    .unwrap_or_else(|| BackendFailure::new(error.error().to_string()));
                    self.fail_handoff(slot, id, details);
                }
                MessageView::StateChanged(state)
                    if self.message_source_is_pipeline(slot, message)
                        && state.current() == gst::State::Playing
                        && state.pending() == gst::State::VoidPending =>
                {
                    self.confirm_handoff(slot, id);
                }
                _ => {}
            }
            return;
        }

        match message.view() {
            _ if preroll_message
                && self.incoming_matches(slot, id)
                && self.message_source_is_pipeline(slot, message) =>
            {
                self.handle_incoming_async_done(slot, id);
                return;
            }
            MessageView::Error(error) if self.incoming_matches(slot, id) => {
                let output = self.pipeline_for_slot(slot).audio_output_factory();
                let details =
                    gstreamer_playback_error(message, "prepared playback", output.as_deref())
                        .unwrap_or_else(|| BackendFailure::new(error.error().to_string()));
                self.fail_incoming(slot, id, details);
                return;
            }
            _ => {}
        }

        match message.view() {
            MessageView::StateChanged(state)
                if self.message_source_is_pipeline(slot, message) && self.is_active_slot(slot) =>
            {
                // Synchronous prerolls and live sources post no ASYNC_DONE for a queued seek.
                if preroll_message
                    && self.active_pipeline().has_prerolled()
                    && !self.active_pipeline().seek_in_progress()
                    && self.seek.queued.is_some()
                {
                    self.handle_async_done();
                    return;
                }
                if let Some(started_at) = self.play_command_started_at {
                    let run = self.timing_run_id();
                    debug!(
                        run = run.map(RunId::get).unwrap_or_default(),
                        ?slot,
                        old = ?state.old(),
                        current = ?state.current(),
                        pending = ?state.pending(),
                        elapsed_ms = started_at.elapsed().as_millis(),
                        "GStreamer startup state changed"
                    );
                }
                if state.current() == gst::State::Playing {
                    self.report_direct_output(slot, id, None);
                }
                let playback_state = match state.current() {
                    gst::State::Null | gst::State::Ready => BackendState::Stopped,
                    gst::State::Paused => BackendState::Paused,
                    gst::State::Playing => BackendState::Playing,
                    gst::State::VoidPending => BackendState::Buffering,
                };
                self.handle_state_changed(playback_state);
            }
            MessageView::AsyncDone(_)
                if self.is_active_slot(slot) && self.message_source_is_pipeline(slot, message) =>
            {
                if let Some(started_at) = self.play_command_started_at {
                    let run = self.timing_run_id();
                    debug!(
                        run = run.map(RunId::get).unwrap_or_default(),
                        ?slot,
                        elapsed_ms = started_at.elapsed().as_millis(),
                        "GStreamer startup async done"
                    );
                }
                self.handle_async_done();
            }
            MessageView::Tag(tag) if self.is_active_slot(slot) => {
                self.log_stream_diagnostics(slot, &tag.tags());
                if let Some(run) = self.run_for_slot(slot)
                    && let Some(info) = stream_info(&tag.tags())
                {
                    push_event(&self.events, BackendEvent::StreamInfo { run, info });
                }
            }
            MessageView::DurationChanged(_) if self.is_active_slot(slot) => {
                if !self.seek_busy()
                    && let Some(duration) = self.active_pipeline().duration()
                {
                    self.push_physical_duration(clock_millis(duration));
                }
            }
            MessageView::Eos(_) => self.handle_end(slot),
            MessageView::Error(error_message) => {
                let output = self.pipeline_for_slot(slot).audio_output_factory();
                let error = gstreamer_playback_error(message, "playback", output.as_deref())
                    .unwrap_or_else(|| BackendFailure::new(error_message.error().to_string()));
                let source = message
                    .src()
                    .map(|source| source.name().to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let active_slot = self.active_slot();
                let relevant = self.error_is_relevant_slot(slot);
                error!(
                    message = %error,
                    %source,
                    ?slot,
                    ?active_slot,
                    relevant,
                    "GStreamer playback error"
                );
                if relevant
                    && (self.handle_gapless_preload_error(slot, error_message, &error)
                        || self.handle_crossfade_next_error(slot, &error))
                {
                    return;
                }
                if relevant {
                    let run = self.run_for_slot(slot).or_else(|| self.timing_run_id());
                    self.fail_playback(run, error);
                }
            }
            _ => {}
        }
    }

    fn log_stream_diagnostics(&self, slot: Slot, tags: &gst::TagListRef) {
        let codec = tags
            .get::<gst::tags::AudioCodec>()
            .map(|value| value.get().to_string())
            .or_else(|| {
                tags.get::<gst::tags::Codec>()
                    .map(|value| value.get().to_string())
            })
            .or_else(|| {
                tags.get::<gst::tags::ContainerFormat>()
                    .map(|value| value.get().to_string())
            });
        let bitrate = tags
            .get::<gst::tags::Bitrate>()
            .map(|value| value.get())
            .or_else(|| {
                tags.get::<gst::tags::NominalBitrate>()
                    .map(|value| value.get())
            })
            .map(|bits_per_second| bits_per_second / 1_000);
        if codec.is_none() && bitrate.is_none() {
            return;
        }
        let run = self.run_for_slot(slot).or_else(|| self.timing_run_id());
        debug!(
            run = run.map(RunId::get).unwrap_or_default(),
            codec = codec.as_deref().unwrap_or("unknown"),
            reported_bitrate_kbps = bitrate,
            "received GStreamer stream metadata"
        );
    }

    fn handle_gapless_preload_error(
        &mut self,
        slot: Slot,
        message: &gst::message::Error,
        error: &BackendFailure,
    ) -> bool {
        if !self.is_active_slot(slot) {
            return false;
        }
        let Some(uri) = message
            .details()
            .and_then(|details| details.get::<&str>("uri").ok())
        else {
            return false;
        };
        let first = {
            let shared = self.shared.lock();
            // A pending item alone cannot identify the failing stream, including repeat.
            if shared
                .current
                .as_ref()
                .is_none_or(|item| item.stream.uri() == uri)
            {
                return false;
            }
            // The failed item can report again while its drain is under way.
            !self.pipeline_for_slot(slot).draining() && {
                let gapless = self.pipeline_for_slot(slot).gapless().unwrap().lock();
                if gapless
                    .pending
                    .as_ref()
                    .is_none_or(|item| item.stream.uri() != uri)
                {
                    return false;
                }
                true
            }
        };
        if first {
            let Some((current, pending)) = self.cancel_gapless_pending() else {
                return false;
            };
            let mut shared = self.shared.lock();
            if shared.next.as_ref() == Some(&pending) {
                shared.next = None;
            }
            drop(shared);
            warn!(
                next_run = %pending.run,
                error = %error,
                "gapless next stream failed before commit; finishing the current stream"
            );
            push_event(
                &self.events,
                BackendEvent::NextPreparationFailed {
                    current_run: current.run,
                    next_run: pending.run,
                    error: error.clone(),
                },
            );
        }
        let result = if self.pipeline_for_slot(slot).state_change_failed() {
            // This report failed the state change under way, which then never completes: the
            // session continues from its position in a new one.
            self.reopen_output()
        } else if first {
            // The current run ends with its own end, so core skips the failed item.
            self.pipeline_for_slot(slot).drain().map(|()| None)
        } else {
            // Another report changes nothing while the drain is under way.
            Ok(None)
        };
        match result {
            Ok(Some(ended_run)) => self.emit_ended(ended_run),
            Ok(None) => {}
            Err(error) => self.fail_playback(self.run_for_slot(slot), error),
        }
        true
    }

    fn handle_crossfade_next_error(&mut self, slot: Slot, error: &BackendFailure) -> bool {
        let Some((from, old_run)) = self.overlap().filter(|(from, _)| *from == slot) else {
            return false;
        };
        warn!(%error, old_run = %old_run, ?from, "outgoing crossfade tail failed");
        self.finish_overlap();
        true
    }

    fn handle_stream_start(&mut self) {
        let started = (|| {
            let mut shared = self.shared.lock();
            let gapless = self.pipeline_for_slot(shared.active).gapless()?;
            let mut gapless = gapless.lock();
            let item = gapless.pending.take()?;
            let old_run = shared.current.as_ref()?.run;
            if shared.next.as_ref() == Some(&item) {
                shared.next = None;
            }
            shared.current = Some(PreparedRun::from_next(&item));
            Some((old_run, item.run, item.stream))
        })();
        self.handle_stream_started_run(started);
    }

    fn handle_stream_started_run(&mut self, started: Option<(RunId, RunId, PreparedStream)>) {
        let Some((old_run, new_run, stream)) = started else {
            return;
        };
        info!(
            old_run = %old_run,
            new_run = %new_run,
            "gapless stream started"
        );
        self.seek = SeekState::default();
        self.last_position_tick = Instant::now();
        self.pipeline_for_slot_mut(self.active_slot())
            .activate_stream(&stream);
        self.apply_join_bounds();
        let visualizer_enabled = self.visualizer_enabled();
        self.sync_visualizer_taps(visualizer_enabled);
        if visualizer_enabled {
            push_event(
                &self.events,
                BackendEvent::Visualizer {
                    run: new_run,
                    levels: Vec::new(),
                },
            );
        }
        push_event(
            &self.events,
            BackendEvent::Transitioned { old_run, new_run },
        );
        if self
            .active_pipeline()
            .bitstream_format()
            .is_some_and(|format| super::direct::dsd_format(&format).is_none())
        {
            push_event(
                &self.events,
                BackendEvent::Bitstream {
                    run: new_run,
                    active: true,
                },
            );
        }
        // A held output keeps its caps when the next stream decodes the same way.
        let slot = self.active_slot();
        let id = self.shared.lock().pipeline_id(slot);
        if let Some(id) = id {
            if let Some((_, _, caps)) = self
                .queued_caps
                .take()
                .filter(|(queued, of, _)| (*queued, *of) == (slot, id))
            {
                self.report_direct_output(slot, id, Some(&caps));
            }
            self.report_direct_output(slot, id, None);
        }
        push_event(
            &self.events,
            BackendEvent::Position {
                run: new_run,
                millis: 0,
            },
        );
        self.push_seekable();
    }

    pub(super) fn handle_state_changed(&mut self, state: BackendState) {
        if state == BackendState::Playing {
            self.awaiting_playing = false;
        }
        // Starting sessions and flushing seeks pass through Paused on their way to playing.
        if self.desired_playing
            && matches!(state, BackendState::Stopped | BackendState::Paused)
            && (self.awaiting_playing || self.seek_busy())
        {
            return;
        }
        if state == BackendState::Paused && !self.desired_playing {
            self.sample_pause_position();
        }
        self.push_state(state);
    }

    fn seek_busy(&self) -> bool {
        self.seek.in_flight.is_some()
            || self.seek.queued.is_some()
            || self.active_pipeline().seek_in_progress()
    }

    fn handle_buffering(
        &mut self,
        slot: Slot,
        id: PipelineId,
        percent: u8,
        mode: gst::BufferingMode,
    ) {
        // uridecodebin3 forwards only its input item's buffering. Once the next item is queued,
        // the current one has been read whole, so the buffering is the next item's.
        if self.is_active_slot(slot)
            && percent < 100
            && self.active_pipeline().has_pending_gapless()
        {
            debug!(percent, "ignoring the queued item's buffering");
            return;
        }
        if let Err(error) = self.pipeline_for_slot(slot).set_buffering(percent, mode) {
            if self.fail_handoff(slot, id, error.clone())
                || self.handle_crossfade_next_error(slot, &error)
            {
                return;
            }
            if self.incoming_matches(slot, id) {
                self.fail_incoming(slot, id, error);
                return;
            }
            self.fail_playback(self.run_for_slot(slot), error);
            return;
        }
        // Both halves of a crossfade wait while either one refills.
        if let Some((from, _)) = self.overlap()
            && (slot == from || self.is_active_slot(slot))
        {
            let other = if slot == from {
                self.active_slot()
            } else {
                from
            };
            let held = self.pipeline_for_slot(slot).is_buffering();
            if let Err(error) = self.pipeline_for_slot(other).set_held(held)
                && !self.handle_crossfade_next_error(other, &error)
            {
                self.fail_playback(self.timing_run_id(), error);
                return;
            }
        }
        if matches!(percent, 0 | 100) {
            debug!(
                ?slot,
                pipeline_id = id.0,
                percent,
                ?mode,
                "GStreamer buffering"
            );
        }
        if !self.is_active_slot(slot) {
            return;
        }
        if let Some(run) = self.timing_run_id() {
            push_event(&self.events, BackendEvent::Buffering { run, percent });
        }
        if self.desired_playing && self.active_pipeline().is_buffering() {
            self.push_state(BackendState::Buffering);
        }
    }

    /// A preroll finished: send the queued target, or finish the seek that ran.
    fn handle_async_done(&mut self) {
        self.push_seekable();
        self.session_prerolled = true;
        if self.active_pipeline().seek_in_progress() {
            return;
        }
        self.seek.in_flight = None;
        if let Some(target) = self.seek.queued.take() {
            let run = self.timing_run_id();
            let Err(error) = self.send_seek(target) else {
                return;
            };
            if !self.active_pipeline().has_session() {
                if let Some(run) = run {
                    push_event(&self.events, BackendEvent::Error { run, error });
                }
                return;
            }
            warn!(%error, target_millis = target, "queued seek failed; playing from the current position");
            let state = if self.desired_playing {
                gst::State::Playing
            } else {
                gst::State::Paused
            };
            if let Err(error) = self.active_pipeline().set_state(state) {
                self.fail_playback(run, error);
                return;
            }
        }
        // A track asked for over the one that plays, on an output that cannot play the two
        // together: the one that plays stops, and the track starts by itself in its own
        // format, which its player prepares it in again.
        if let Some((tail, _)) = self.overlap()
            && self.active_pipeline().holds_prepared()
            && !self.may_join(self.active_slot(), tail)
        {
            self.finish_overlap();
            let position = self.active_pipeline().position().map_or(0, clock_millis);
            if let Err(error) = self.active_pipeline().play_alone(position) {
                self.fail_playback(self.timing_run_id(), error);
            }
            return;
        }
        // A stream that prepared apart from the mixer, to fade in over another, plays now.
        if self.desired_playing
            && self.active_pipeline().holds_prepared()
            && !self.active_pipeline().is_buffering()
            && let Err(error) = self.active_pipeline().set_state(gst::State::Playing)
        {
            self.fail_playback(self.timing_run_id(), error);
            return;
        }
        if let Some(position) = self.active_pipeline().position() {
            self.push_position(clock_millis(position));
        }
    }

    fn push_state(&mut self, state: BackendState) {
        let state = if self.desired_playing
            && self.active_pipeline().is_buffering()
            && matches!(state, BackendState::Playing | BackendState::Paused)
        {
            BackendState::Buffering
        } else {
            state
        };
        let run = self.timing_run_id();
        if state == BackendState::Playing
            && let Some(started_at) = self.play_command_started_at.take()
        {
            info!(
                run = run.map(RunId::get).unwrap_or_default(),
                elapsed_ms = started_at.elapsed().as_millis(),
                "GStreamer playback reached playing"
            );
            if let Some(run) = run {
                push_event(&self.events, BackendEvent::Started { run });
            }
        }
        if let Some(run) = run {
            push_event(&self.events, BackendEvent::State { run, state });
        }
    }

    fn handle_end(&mut self, slot: Slot) {
        let pipeline_id = self.shared.lock().pipeline_id(slot);
        debug!(
            ?slot,
            pipeline_id = pipeline_id.map(|id| id.0),
            run = self.run_for_slot(slot).map(RunId::get),
            "GStreamer end of stream"
        );
        if self.overlap().is_some_and(|(from, _)| from == slot) {
            self.finish_overlap();
            return;
        }
        if self.gapless_handoff_waits_for_confirmation(slot) {
            return;
        }
        if self.desired_playing && self.is_active_slot(slot) && self.promote_prepared_gapless() {
            return;
        }
        if self.is_active_slot(slot) {
            self.clear_incoming_candidate_at_end(slot);
            let run = self.timing_run_id();
            info!(
                run = run.map(RunId::get).unwrap_or_default(),
                "playback reached end"
            );
            if let Some(run) = run {
                self.emit_ended(run);
            }
        }
    }

    /// Pauses after the status fade, or after `fade_out` whatever the status fade setting.
    fn start_status_pause(&mut self, fade_out: Option<Duration>) -> Result<(), BackendFailure> {
        if !self.desired_playing {
            return Ok(());
        }
        self.desired_playing = false;
        let previous_fade = self.status_fade.take();
        self.cancel_unconfirmed_handoff_for_pause();
        let (volume, muted, enabled) = self.status_fade_gain_settings();
        let enabled = enabled || fade_out.is_some() && !self.active_pipeline().plays_unaltered();
        let duration = fade_out.unwrap_or(STATUS_FADE_DURATION);
        debug!(
            fade_on_play_stop = enabled,
            volume_gain = volume,
            muted,
            ?fade_out,
            "GStreamer pause requested"
        );
        if !self.active_pipeline().has_session() {
            self.push_state(BackendState::Paused);
            return Ok(());
        }
        if !enabled
            || muted
            || volume <= 0.0
            || self.active_pipeline().is_buffering()
            || self.seek_busy()
        {
            self.pause_current_pipeline()?;
            return Ok(());
        }
        let slot = self.active_slot();
        self.status_fade = Some(StatusFade::new(slot, StatusFadeTarget::Pause, muted));
        let start = previous_fade.is_none().then_some(volume);
        self.pipeline_for_slot(slot)
            .fade_output(start, 0.0, duration);
        self.with_tail(|tail| {
            tail.fade_output(start, 0.0, duration);
            Ok(())
        });
        Ok(())
    }

    /// Lets a crossfade tail follow transport; its failure retires only the tail.
    fn with_tail(&mut self, apply: impl FnOnce(&PlayerPipeline) -> Result<(), BackendFailure>) {
        let Some((from, _)) = self.overlap() else {
            return;
        };
        if let Err(error) = apply(self.pipeline_for_slot(from)) {
            self.handle_crossfade_next_error(from, &error);
        }
    }

    fn start_status_resume(&mut self) -> Result<(), BackendFailure> {
        if let Some(at) = self.active_pipeline().released_at() {
            self.hold_output_again(at)?;
        }
        self.desired_playing = true;
        let previous_fade = self.status_fade.take();
        let (volume, muted, enabled) = self.status_fade_gain_settings();
        debug!(
            fade_on_play_stop = enabled,
            volume_gain = volume,
            muted,
            "GStreamer resume requested"
        );
        if self.seek_busy() {
            self.active_pipeline().set_output_volume(volume, muted);
            if self.active_pipeline().seek_in_progress() {
                self.active_pipeline().set_state(gst::State::Playing)?;
            }
            self.push_state(BackendState::Buffering);
            return Ok(());
        }
        if !self.active_pipeline().has_session() {
            return if self.current_item().is_ok() {
                Err("No active GStreamer session to resume".into())
            } else {
                Ok(())
            };
        }
        if self.active_pipeline().is_buffering() || !enabled || muted || volume <= 0.0 {
            self.with_tail(|tail| {
                tail.set_output_volume(volume, muted);
                tail.set_state(gst::State::Playing).map(drop)
            });
        }
        if self.active_pipeline().is_buffering() {
            self.active_pipeline().set_output_volume(volume, muted);
            self.active_pipeline().set_state(gst::State::Playing)?;
            self.push_state(BackendState::Buffering);
            return Ok(());
        }
        if !enabled || muted || volume <= 0.0 {
            self.active_pipeline().set_output_volume(volume, muted);
            return self
                .active_pipeline()
                .set_state(gst::State::Playing)
                .map(|result| {
                    if result != gst::StateChangeSuccess::Async {
                        self.handle_state_changed(BackendState::Playing);
                    }
                });
        }
        let slot = self.active_slot();
        let start = previous_fade.is_none().then_some(0.0);
        self.pipeline_for_slot(slot)
            .fade_output(start, volume, STATUS_FADE_DURATION);
        self.with_tail(|tail| {
            tail.fade_output(start, volume, STATUS_FADE_DURATION);
            tail.set_state(gst::State::Playing).map(drop)
        });
        self.pipeline_for_slot(slot)
            .set_state(gst::State::Playing)
            .map(|result| {
                if result != gst::StateChangeSuccess::Async {
                    self.handle_state_changed(BackendState::Playing);
                }
                self.status_fade = Some(StatusFade::new(slot, StatusFadeTarget::Playing, muted));
            })
    }

    /// A run that gave its held output back while it waited holds it again, its players play
    /// to it as before, and it goes back to `at`, what was heard last: what the output took
    /// and didn't play went with it, and the seek restarts a stream that passes undecoded,
    /// stopped as its sink left.
    fn hold_output_again(&mut self, at: gst::ClockTime) -> Result<(), BackendFailure> {
        let settings = self.settings();
        let (gain, muted) = self.output_gain_state();
        let device = direct_device(
            settings.audio_output.as_deref(),
            self.holder(),
            settings.full_mode,
            if muted { 0.0 } else { gain },
        )?;
        self.primary.hold_output_again(&device, &settings)?;
        self.secondary.hold_output_again(&device, &settings)?;
        let position = self.active_pipeline().logical_position(clock_millis(at));
        self.start_seek(position)
    }

    fn update_status_fade(&mut self) {
        let Some(fade) = self.status_fade else {
            return;
        };
        let pipeline = self.pipeline_for_slot(fade.slot);
        if !pipeline.is_buffering() && self.timing_run_id().is_some() && !pipeline.fade_finished() {
            return;
        }

        self.status_fade = None;
        match fade.target {
            StatusFadeTarget::Pause => {
                self.pipeline_for_slot(fade.slot)
                    .set_output_volume(0.0, fade.muted);
                if let Err(error) = self.pause_current_pipeline() {
                    self.fail_playback(self.timing_run_id(), error);
                    return;
                }
            }
            StatusFadeTarget::Playing => {
                let (volume, muted) = self.output_gain_state();
                self.pipeline_for_slot(fade.slot)
                    .set_output_volume(volume, muted);
                self.with_tail(|tail| {
                    tail.set_output_volume(volume, muted);
                    Ok(())
                });
            }
        }
    }

    fn pause_current_pipeline(&mut self) -> Result<(), BackendFailure> {
        self.sample_pause_position();
        self.with_tail(|tail| tail.set_state(gst::State::Paused).map(drop));
        if self.active_pipeline().set_state(gst::State::Paused)? != gst::StateChangeSuccess::Async {
            self.handle_state_changed(BackendState::Paused);
        }
        Ok(())
    }

    fn sample_pause_position(&mut self) {
        if let Some(position) = self.active_pipeline().position() {
            self.push_position(clock_millis(position));
        }
    }

    fn cancel_status_fade(&mut self) -> Option<StatusFade> {
        let fade = self.status_fade.take();
        if let Some(fade) = fade {
            let (volume, muted) = self.output_gain_state();
            let volume = if self.desired_playing { volume } else { 0.0 };
            self.pipeline_for_slot(fade.slot)
                .set_output_volume(volume, muted);
            self.with_tail(|tail| {
                tail.set_output_volume(volume, muted);
                Ok(())
            });
        }
        fade
    }

    fn status_fade_gain_settings(&self) -> (f64, bool, bool) {
        // Compressed audio and held outputs have no gain to fade.
        let one_stream = self.active_pipeline().plays_unaltered();
        let shared = self.shared.lock();
        (
            shared.settings.output_gain(),
            shared.settings.muted,
            shared.settings.fade_on_status_change && !one_stream,
        )
    }

    fn tick(&mut self) {
        self.handle_due_messages();
        if let Some((slot, id)) = self
            .readback
            .filter(|(slot, _)| self.pipeline_for_slot(*slot).reached_output())
        {
            self.readback = None;
            self.report_direct_output(slot, id, None);
        }
        // The stream that made way is heard no more: the track that waited starts.
        if self.deferred.is_some() {
            let made_way = self.active_pipeline();
            if !made_way.sounds() || made_way.transition_finished() {
                self.start_deferred();
            }
        }
        self.sync_processing_taps();
        if self.desired_playing
            && self.active_pipeline().is_playing()
            && !self.active_pipeline().is_buffering()
            && !self.seek_busy()
            && !self.active_pipeline().has_pending_gapless()
            && self.active_pipeline().take_segment_done()
        {
            self.continue_segment();
        }
        // The stream that follows goes as soon as it is known, paused or not. Not during a
        // seek: the end of the stream that plays counts as gone from the decoder until the
        // seek's flush has passed it, and the join would be given up.
        if !self.seek_busy()
            && self.active_pipeline().gapless().is_some_and(|gapless| {
                let gapless = gapless.lock();
                gapless.about_to_finish_pending && gapless.pending.is_none()
            })
        {
            let deferred_preload = {
                let mut shared = self.shared.lock();
                self.pipeline_for_slot(shared.active)
                    .gapless()
                    .and_then(|gapless| {
                        let mut gapless = gapless.lock();
                        if !gapless.about_to_finish_pending || shared.next.is_none() {
                            return None;
                        }
                        match about_to_finish_action(&mut shared, &mut gapless) {
                            AboutToFinishAction::Preload(next) => Some(*next),
                            AboutToFinishAction::Ignore => None,
                        }
                    })
            };
            if let Some(item) = deferred_preload {
                match self
                    .active_pipeline_mut()
                    .queue_following_stream(&item.stream)
                {
                    Ok(true) => {
                        info!(
                            next_run = %item.run,
                            uri = %item.stream.redacted_uri(),
                            "preloading late gapless next stream"
                        );
                        if let Some(gapless) = self.active_pipeline().gapless() {
                            gapless.lock().queued = Some(item.run);
                        }
                    }
                    // What plays has ended: its end starts the next stream in a new session.
                    Ok(false) => {
                        self.cancel_gapless_pending();
                    }
                    Err(error) => {
                        self.cancel_gapless_pending();
                        self.report_next_preparation_failure(item.run, error);
                    }
                }
            }
        }
        let next_needed = self
            .active_pipeline()
            .gapless()
            .and_then(|gapless| gapless.lock().next_needed.take());
        if let Some(run) = next_needed {
            push_event(&self.events, BackendEvent::NextNeeded { run });
        }
        let queued = self
            .active_pipeline()
            .gapless()
            .and_then(|gapless| gapless.lock().queued.take());
        if let Some(run) = queued {
            push_event(&self.events, BackendEvent::NextQueued { run });
        }
        self.update_status_fade();
        if self.status_fade.is_some() {
            return;
        }
        self.prepare_incoming_when_near();
        self.maybe_start_crossfade();
        self.confirm_reached_overlap();
        // A tail whose fade has rendered is silent; its EOS may still be far off.
        if self
            .overlap()
            .is_some_and(|(from, _)| self.pipeline_for_slot(from).transition_finished())
        {
            self.finish_overlap();
        }

        if self.last_position_tick.elapsed() >= Duration::from_millis(500) {
            self.last_position_tick = Instant::now();
            if self.seek_busy() || !self.session_prerolled {
                return;
            }
            debug!(
                run = self.timing_run_id().map(RunId::get),
                "querying GStreamer playback timing"
            );
            if tracing::enabled!(tracing::Level::DEBUG) {
                self.active_pipeline().log_output_timing();
            }
            let position = self.active_pipeline().position();
            if let Some(position) = position {
                self.push_position(clock_millis(position));
            }
            let duration = self.active_pipeline().duration();
            if let Some(duration) = duration {
                self.push_physical_duration(clock_millis(duration));
            }
            debug!(
                run = self.timing_run_id().map(RunId::get),
                position_millis = position.map(clock_millis),
                duration_millis = duration.map(clock_millis),
                buffering_percent = self.active_pipeline().buffering_percent(),
                pipeline_playing = self.active_pipeline().is_playing(),
                "GStreamer playback timing"
            );
        }
    }

    /// Positions wait for running seeks and the first preroll, so none are stale.
    pub(super) fn push_position(&mut self, millis: u64) {
        if self.seek_busy() || !self.session_prerolled {
            return;
        }
        let logical_millis = self.active_pipeline().logical_position(millis);
        if self.timing_run_id().is_some() {
            self.push_logical_position(logical_millis);
        }
    }

    fn promote_prepared_gapless(&mut self) -> bool {
        if !self.desired_playing {
            return false;
        }
        let Some(incoming) = self.incoming().filter(|incoming| {
            incoming.phase == IncomingPhase::Ready && !incoming.item.transition.overlaps()
        }) else {
            return false;
        };
        let slot = incoming.slot;
        let id = incoming.id;
        let (volume, muted) = self.output_gain_state();
        self.pipeline_for_slot(slot)
            .set_output_volume(volume, muted);
        let pipeline = self.pipeline_for_slot(slot);
        match pipeline
            .join_output(None)
            .and_then(|()| pipeline.set_state(gst::State::Playing))
        {
            Ok(result) => self.begin_incoming_handoff(slot, id, result),
            Err(error) => {
                self.fail_incoming(slot, id, error);
                false
            }
        }
    }

    fn continue_segment(&mut self) {
        let one_stream = self.active_pipeline().takes_one_stream();
        let next = {
            let shared = self.shared.lock();
            let Some(gapless) = self.pipeline_for_slot(shared.active).gapless() else {
                return;
            };
            let next = shared
                .next
                .as_ref()
                .filter(|next| {
                    (!next.transition.overlaps() || one_stream)
                        && shared
                            .current
                            .as_ref()
                            .is_some_and(|current| current.stream.uri() == next.stream.uri())
                })
                .cloned();
            if let Some(next) = next.as_ref() {
                gapless.lock().pending = Some(next.clone());
            }
            next
        };
        if let Err(error) = self
            .active_pipeline()
            .continue_segment(next.as_ref().map(|next| &next.stream))
        {
            if let Some(next) = next {
                self.cancel_gapless_pending();
                self.report_next_preparation_failure(next.run, error);
            }
            self.handle_end(self.active_slot());
        }
    }

    fn push_logical_position(&self, millis: u64) {
        if let Some(run) = self.timing_run_id() {
            push_event(&self.events, BackendEvent::Position { run, millis });
        }
    }

    pub(super) fn push_duration(&self, millis: u64) {
        if let Some(run) = self.duration_run_id() {
            push_event(&self.events, BackendEvent::Duration { run, millis });
        }
    }

    fn push_seekable(&self) {
        let Some(run) = self.timing_run_id() else {
            return;
        };
        let Some(seekable) = self.active_pipeline().seekable() else {
            return;
        };
        push_event(&self.events, BackendEvent::Seekable { run, seekable });
    }

    fn push_physical_duration(&self, millis: u64) {
        self.push_duration(self.active_pipeline().logical_duration(millis));
    }

    fn emit_ended(&mut self, run: RunId) {
        if self.run_is_current(run) {
            if !self.active_pipeline().has_pending_gapless() {
                if let Some(position) = self.active_pipeline().position() {
                    self.push_logical_position(
                        self.active_pipeline()
                            .logical_position(clock_millis(position)),
                    );
                }
                if let Some(duration) = self.active_pipeline().duration() {
                    self.push_physical_duration(clock_millis(duration));
                }
            }
            self.retire_playback();
        }
        push_event(&self.events, BackendEvent::Ended { run });
    }

    fn timing_run_id(&self) -> Option<RunId> {
        self.shared.lock().current.as_ref().map(|item| item.run)
    }

    fn duration_run_id(&self) -> Option<RunId> {
        let shared = self.shared.lock();
        if self.pipeline_for_slot(shared.active).has_pending_gapless() {
            return None;
        }
        shared.current.as_ref().map(|item| item.run)
    }

    fn run_is_current(&self, run: RunId) -> bool {
        self.timing_run_id() == Some(run)
    }

    /// Sets up the overlap a join plans once the stream that plays is that close to its end,
    /// a lead before it starts: the one that follows joins the mixer on the frame the overlap
    /// starts on, and takes over once the output took that frame.
    fn maybe_start_crossfade(&mut self) {
        if !self.desired_playing || self.seek_busy() || self.overlap().is_some() {
            return;
        }
        let Some(next) = self
            .shared
            .lock()
            .next
            .clone()
            .filter(|next| next.transition.overlaps())
        else {
            return;
        };
        let plan = next.transition;
        let crossfade_start_remaining =
            crossfade_start_remaining_millis(plan.overlap_millis, self.playback_rate());
        let set_up_remaining = crossfade_start_remaining_millis(
            plan.overlap_millis + OVERLAP_LEAD.as_millis() as u64,
            self.playback_rate(),
        );
        // The overlap starts behind what the player has handed on, not at what is heard.
        let Some(position) = self.active_pipeline().joins_at() else {
            return;
        };
        let Some(duration) = self.active_pipeline().duration() else {
            return;
        };
        let position_ms = clock_millis(position);
        let duration_ms = clock_millis(duration);
        let logical_position = self.active_pipeline().logical_position(position_ms);
        let logical_duration = self.active_pipeline().logical_duration(duration_ms);
        let remaining = self.active_pipeline().remaining(position_ms, duration_ms);
        if logical_duration == 0
            || logical_position >= logical_duration
            || remaining > set_up_remaining
            || logical_duration <= crossfade_start_remaining.saturating_add(1_000)
        {
            return;
        }
        let Some((to, id)) = self
            .incoming()
            .filter(|incoming| incoming.item == next && incoming.phase == IncomingPhase::Ready)
            .map(|incoming| (incoming.slot, incoming.id))
        else {
            return;
        };
        if !self.may_join(to, self.active_slot()) {
            self.refuse_overlap();
            return;
        }
        // The session's format can have changed since the stream was prepared: it is made
        // again in that format, and joins once it is ready.
        if self.pipeline_for_slot(to).converts_late() {
            if let Some(incoming) = self.incoming_mut() {
                incoming.phase = IncomingPhase::Seeking;
            }
            if let Err(error) = self.pipeline_for_slot(to).seek_millis(plan.in_start_millis) {
                self.fail_incoming(to, id, error);
            }
            return;
        }
        // The overlap starts where the plan has it, or on the next sample of the stream that
        // plays once that has passed, and the stream that follows starts on that very frame:
        // the two fades are one overlap.
        let from = self.active_slot();
        let overlap = Duration::from_millis(plan.overlap_millis);
        let (at, lasts) = self
            .pipeline_for_slot(from)
            .planned_overlap(overlap, Duration::from_millis(plan.fade_out_millis));
        let pipeline = self.pipeline_for_slot(to);
        // An overlap cut short by the stream's end is matched by the fade that comes in.
        if lasts < overlap {
            pipeline.fit_fade_in(lasts);
        }
        match pipeline
            .join_output(at)
            .and_then(|()| pipeline.set_state(gst::State::Playing))
        {
            Ok(result) => {
                self.begin_incoming_handoff(to, id, result);
            }
            Err(error) => {
                self.pipeline_for_slot(from).clear_transition();
                self.fail_incoming(to, id, error);
            }
        }
    }

    /// The stream an overlap was set up for takes over once its player plays and the output
    /// took the frame it joins on.
    fn confirm_reached_overlap(&mut self) {
        let Some((slot, id)) = self
            .activating()
            .filter(|pending| pending.incoming.item.transition.overlaps())
            .map(|pending| (pending.incoming.slot, pending.incoming.id))
        else {
            return;
        };
        if self.pipeline_for_slot(slot).is_playing() {
            self.confirm_handoff(slot, id);
        }
    }

    /// Retires the crossfade tail. The current player keeps its own fade-in curve.
    fn finish_overlap(&mut self) {
        let Some((from, _)) = self.overlap() else {
            return;
        };
        self.transition = Transition::None;
        self.stop_pipeline(from);
        if let Err(error) = self.active_pipeline().set_held(false) {
            self.fail_playback(self.timing_run_id(), error);
            return;
        }
        self.prepare_reserved_incoming();
        self.report_held_output();
    }

    fn settings(&self) -> BackendAudioSettings {
        self.shared.lock().settings.clone()
    }

    fn playback_rate(&self) -> f64 {
        self.shared.lock().playback_rate
    }

    fn set_playback_rate(&mut self, rate: f64) -> Result<(), BackendFailure> {
        let rate = sanitize_playback_rate(rate);
        // A held output plays at the rate core gives it; passthrough ends when it can't.
        if self.active_pipeline().takes_one_stream() {
            self.shared.lock().playback_rate = rate;
            return self.end_passthrough_if_needed();
        }
        // Rebuilding players under a crossfade would lose its curves; the change ends it.
        self.finish_overlap();
        let (active, settings) = {
            let shared = self.shared.lock();
            (shared.active, shared.settings.clone())
        };
        let handoff_in_progress = self.activating().is_some();
        let reprepare = self
            .incoming()
            .filter(|incoming| incoming.phase == IncomingPhase::Seeking)
            .map(|incoming| incoming.item.clone());
        if reprepare.is_some() {
            self.clear_incoming();
        }

        for slot in [active, inactive_slot(active)] {
            let incoming_phase = self
                .incoming()
                .filter(|incoming| incoming.slot == slot)
                .map(|incoming| incoming.phase);
            let seek_current_position = slot == active
                || handoff_in_progress
                || matches!(
                    incoming_phase,
                    Some(IncomingPhase::Seeking | IncomingPhase::Ready)
                );
            // Before its first preroll the session keeps its queued target for later.
            let seek_position = if slot == active && !self.session_prerolled {
                None
            } else {
                let pending = (slot == active)
                    .then_some(self.seek.queued.or(self.seek.in_flight))
                    .flatten();
                seek_current_position
                    .then(|| pending.or(self.pipeline_for_slot(slot).position().map(clock_millis)))
                    .flatten()
            };
            let time_stream = self
                .pipeline_for_slot(slot)
                .stream()
                .filter(|stream| {
                    stream.time_seekable()
                        && self.pipeline_for_slot(slot).native_seekable() != Some(true)
                })
                .cloned();
            if let Some(mut stream) = time_stream {
                if let Some(position) = seek_position {
                    let logical = self.pipeline_for_slot(slot).logical_position(position);
                    stream.stream = Box::new(
                        stream
                            .reopened_at(logical)
                            .map_err(|error| error.to_string())?,
                    );
                    let incoming = self
                        .incoming()
                        .or(self.activating().map(|handoff| &handoff.incoming))
                        .filter(|incoming| incoming.slot == slot);
                    let fade_in = incoming.and_then(IncomingPipeline::fade_in);
                    let run = self
                        .run_for_slot(slot)
                        .or(incoming.map(|incoming| incoming.item.run))
                        .ok_or("No playback item is active")?;
                    let previous_rate = self.playback_rate();
                    self.shared.lock().playback_rate = rate;
                    let state = if self.desired_playing && (slot == active || handoff_in_progress) {
                        gst::State::Playing
                    } else {
                        gst::State::Paused
                    };
                    let id = match self.start_pipeline(
                        slot,
                        &PreparedRun { run, stream },
                        &settings,
                        settings.output_gain(),
                        settings.muted,
                        rate,
                        state,
                        fade_in,
                        if slot == active || handoff_in_progress {
                            Join::Now
                        } else {
                            Join::Later {
                                overlaps: fade_in.is_some(),
                            }
                        },
                    ) {
                        Ok(id) => id,
                        Err(error) => {
                            self.shared.lock().playback_rate = previous_rate;
                            return Err(error);
                        }
                    };
                    let tap = self.visualizer_tap(slot, self.visualizer_enabled());
                    self.pipeline_for_slot_mut(slot).set_visualizer_tap(tap);
                    match &mut self.transition {
                        Transition::Preparing(incoming) if incoming.slot == slot => {
                            incoming.id = id;
                            incoming.phase = IncomingPhase::Prerolling;
                        }
                        Transition::Activating(handoff) if handoff.incoming.slot == slot => {
                            handoff.incoming.id = id;
                        }
                        _ => {}
                    }
                    if slot == active {
                        self.session_started(0, false, state);
                        self.push_logical_position(logical);
                    }
                    continue;
                } else if slot == active {
                    let target = self
                        .seek
                        .queued
                        .unwrap_or_else(|| self.active_pipeline().physical_seek_target(0));
                    self.seek.queued = Some(target);
                }
            }
            let seek_started = self.pipeline_for_slot_mut(slot).set_playback_rate(
                rate,
                seek_position,
                &settings,
            )?;
            let seeking = self.pipeline_for_slot(slot).seek_in_progress();
            if slot == active {
                self.shared.lock().playback_rate = rate;
                if seek_started {
                    self.seek = SeekState {
                        in_flight: seek_position.filter(|_| seeking),
                        queued: None,
                    };
                }
            }
            if seek_started
                && let Some(incoming) = self.incoming_mut().filter(|incoming| incoming.slot == slot)
            {
                incoming.phase = if seeking {
                    IncomingPhase::Seeking
                } else {
                    IncomingPhase::Ready
                };
            }
        }
        if let Some(next) = reprepare {
            self.prepare_incoming(&next);
        }
        Ok(())
    }

    fn output_gain_state(&self) -> (f64, bool) {
        let shared = self.shared.lock();
        (shared.settings.output_gain(), shared.settings.muted)
    }

    fn apply_output_gain_to_pipelines(&mut self, volume: f64, muted: bool) {
        let running: Vec<Slot> = self.running_slots().collect();
        let fade = self.status_fade.as_mut().map(|fade| {
            fade.muted = muted;
            fade.target
        });
        for slot in [Slot::Primary, Slot::Secondary] {
            let pipeline = self.pipeline_for_slot(slot);
            match fade {
                Some(target) if running.contains(&slot) => pipeline.retarget_output(
                    if target == StatusFadeTarget::Pause {
                        0.0
                    } else {
                        volume
                    },
                    muted,
                ),
                _ => pipeline.set_output_volume(volume, muted),
            }
        }
    }

    fn visualizer_enabled(&self) -> bool {
        self.shared.lock().visualizer_enabled
    }

    fn visualizer_tap(&self, slot: Slot, enabled: bool) -> Option<VisualizerTap> {
        if !enabled {
            return None;
        }
        let (pipeline_id, run, ignore_volume) = (|| {
            let shared = self.shared.lock();
            if shared.active != slot {
                return None;
            }
            Some((
                shared.pipeline_id(slot)?,
                shared.current.as_ref()?.run,
                shared.settings.visualizer_ignore_volume,
            ))
        })()?;
        Some(self.visualizer.tap(slot, pipeline_id, run, ignore_volume))
    }

    fn sync_processing_taps(&mut self) {
        let output = self
            .shared
            .lock()
            .processing
            .as_ref()
            .filter(|request| request.spectrum)
            .map(|request| request.output.clone());
        let active = self.active_slot();
        for slot in [Slot::Primary, Slot::Secondary] {
            // The effects are the session's: the player that plays taps them.
            let tap = output
                .as_ref()
                .filter(|output| {
                    slot == active
                        && self.pipeline_for_slot(slot).processing_output().as_ref()
                            == Some(*output)
                })
                .and_then(|output| {
                    let shared = self.shared.lock();
                    let pipeline_id = shared.pipeline_id(slot)?;
                    let run = shared.current.as_ref()?.run;
                    Some(
                        self.visualizer
                            .tap(slot, pipeline_id, run, true)
                            .measurement(output.clone()),
                    )
                });
            self.pipeline_for_slot_mut(slot).set_processing_tap(tap);
        }
    }

    fn sync_visualizer_taps(&mut self, enabled: bool) {
        let primary_tap = self.visualizer_tap(Slot::Primary, enabled);
        let secondary_tap = self.visualizer_tap(Slot::Secondary, enabled);
        self.primary.set_visualizer_tap(primary_tap);
        self.secondary.set_visualizer_tap(secondary_tap);
    }

    fn set_visualizer_enabled(&mut self, enabled: bool) -> Result<(), BackendFailure> {
        let changed = {
            let mut shared = self.shared.lock();
            let changed = shared.visualizer_enabled != enabled;
            shared.visualizer_enabled = enabled;
            changed
        };
        if changed && let Some(run) = self.timing_run_id() {
            push_event(
                &self.events,
                BackendEvent::Visualizer {
                    run,
                    levels: Vec::new(),
                },
            );
        }
        if enabled {
            self.sync_visualizer_taps(true);
        } else if changed {
            self.sync_visualizer_taps(false);
        }
        Ok(())
    }

    /// What starts from here on plays with its picture or without. The owner starts what
    /// plays now again where it is: a picture that joins a stream that already plays stalls
    /// the Android decoders.
    fn set_picture_enabled(&mut self, enabled: bool) {
        if let Some(picture) = &self.picture {
            picture.wanted.store(enabled, Ordering::Release);
        }
    }

    /// Tells the host and the run's owner which picture plays and which tracks the file has,
    /// when that changed.
    fn sync_picture(&mut self) {
        let run = self
            .shared
            .lock()
            .current
            .as_ref()
            .map(|current| current.run);
        let tracks = run.map(|run| (run, self.active_pipeline().tracks().clone()));
        if tracks != self.shown_tracks {
            if let Some((run, tracks)) = tracks.clone() {
                push_event(&self.events, BackendEvent::Tracks { run, tracks });
            }
            self.shown_tracks = tracks;
        }
        let Some(host) = self.picture.as_ref().map(|picture| &picture.host) else {
            return;
        };
        let picture = self.active_pipeline().picture();
        let shown = run.zip(picture.map(|(_, size)| size));
        if shown == self.shown_picture {
            return;
        }
        host.show(picture.filter(|_| run.is_some()).map(|(sink, _)| sink));
        if let Some(run) = run {
            push_event(
                &self.events,
                BackendEvent::Picture {
                    run,
                    size: shown.map(|(_, size)| size),
                },
            );
        }
        self.shown_picture = shown;
    }

    fn active_pipeline(&self) -> &PlayerPipeline {
        self.pipeline_for_slot(self.active_slot())
    }

    fn active_pipeline_mut(&mut self) -> &mut PlayerPipeline {
        let slot = self.active_slot();
        self.pipeline_for_slot_mut(slot)
    }

    fn pipeline_for_slot(&self, slot: Slot) -> &PlayerPipeline {
        match slot {
            Slot::Primary => &self.primary,
            Slot::Secondary => &self.secondary,
        }
    }

    fn pipeline_for_slot_mut(&mut self, slot: Slot) -> &mut PlayerPipeline {
        match slot {
            Slot::Primary => &mut self.primary,
            Slot::Secondary => &mut self.secondary,
        }
    }

    fn active_slot(&self) -> Slot {
        self.shared.lock().active
    }

    fn is_active_slot(&self, slot: Slot) -> bool {
        self.active_slot() == slot
    }

    fn error_is_relevant_slot(&self, slot: Slot) -> bool {
        self.running_slots().any(|running| running == slot)
    }

    fn run_for_slot(&self, slot: Slot) -> Option<RunId> {
        if let Some((from, old_run)) = self.overlap()
            && from == slot
        {
            return Some(old_run);
        }
        let shared = self.shared.lock();
        (shared.active == slot)
            .then(|| shared.current.as_ref().map(|current| current.run))
            .flatten()
    }

    fn fail_playback(&mut self, run: Option<RunId>, error: BackendFailure) {
        self.retire_playback();
        if let Some(run) = run {
            push_event(&self.events, BackendEvent::Error { run, error });
        }
    }

    fn retire_playback(&mut self) {
        self.deferred = None;
        self.queued_caps = None;
        self.readback = None;
        self.desired_playing = false;
        self.seek = SeekState::default();
        self.session_prerolled = false;
        self.awaiting_playing = false;
        self.status_fade = None;
        self.play_command_started_at = None;
        self.transition = Transition::None;
        self.stop_pipeline(Slot::Primary);
        self.stop_pipeline(Slot::Secondary);
        {
            let mut shared = self.shared.lock();
            shared.current = None;
            shared.next = None;
            shared.active = Slot::Primary;
        }
    }

    fn message_source_is_pipeline(&self, slot: Slot, message: &gst::Message) -> bool {
        self.pipeline_for_slot(slot)
            .message_source_is_pipeline(message)
    }

    fn shutdown(&mut self) {
        self.transition = Transition::None;
        self.stop_pipeline(Slot::Primary);
        self.stop_pipeline(Slot::Secondary);
        // A held output gets back its rate and level when Rufin quits.
        self.release_held_output();
        self.sync_picture();
    }

    /// Lets go of the output held here: its sinks stop and the hold ends.
    /// A run that waits keeps its players, its picture and its place: only the held output
    /// goes back, and the run holds it again as it plays. What would follow it on the output
    /// is prepared again then.
    fn give_output_back(&mut self) {
        if self.active_pipeline().plays_held() {
            self.finish_overlap();
            if let Some(ended) = self.cancel_handoff_for_replan() {
                self.emit_ended(ended);
            }
            self.primary.give_output_back();
            self.secondary.give_output_back();
        }
        release_direct_device(self.holder());
    }

    fn release_held_output(&mut self) {
        self.pipeline_for_slot_mut(Slot::Primary).release_output();
        self.pipeline_for_slot_mut(Slot::Secondary).release_output();
        release_direct_device(self.holder());
    }
}

impl Drop for GstEngine {
    fn drop(&mut self) {
        // A held output plays on after its players stop, and a feed may wait on it: it closes
        // before the players go.
        self.session.close();
        AUDIO_WARNING_ROUTES
            .lock()
            .retain(|route| !Arc::ptr_eq(&route.warnings, &self.audio_warnings));
    }
}

#[instrument(skip_all)]
fn run_gstreamer_thread(
    events: Arc<Mutex<EventMailbox>>,
    ready: SyncSender<Result<Sender<WorkerInput>, String>>,
    processing: ProcessingRequest,
    picture: Option<Arc<dyn PictureHost>>,
) {
    let startup_started_at = Instant::now();
    if let Err(error) = ensure_gstreamer_initialized() {
        let _ = ready.send(Err(format!("GStreamer init failed: {error}")));
        return;
    }

    let mut engine = GstEngine::new(Arc::clone(&events), picture);
    engine.set_processing(processing);
    if ready.send(Ok(engine.input_sender.clone())).is_err() {
        return;
    }
    info!(
        elapsed_ms = startup_started_at.elapsed().as_millis(),
        "GStreamer playback backend is ready"
    );
    let outputs_changed = engine.input_sender.clone();
    engine.outputs = Some(OutputWatch::start(move || {
        let _ = outputs_changed.send(WorkerInput::OutputsChanged);
    }));

    loop {
        let first = match engine.next_deadline() {
            Some(wait) => engine.inputs.recv_timeout(wait).ok(),
            None => engine.inputs.recv().ok(),
        };
        let inputs = first.into_iter().chain(engine.inputs.try_iter()).collect();
        if !engine.handle_inputs(inputs) {
            break;
        }
        engine.log_audio_warnings();
        engine.tick();
        engine.sync_picture();
    }
    engine.shutdown();
}
/// The stream to queue behind the one that ends, when it follows in the same player. It goes
/// at once, playing or not: playbin takes it only until the stream that ends has left the
/// decoder, which a short file does while its player still prepares.
pub(super) fn handle_about_to_finish(
    shared: &Arc<Mutex<SharedBackendState>>,
    gapless: &Arc<Mutex<GaplessPlayback>>,
    slot: Slot,
    id: PipelineId,
) -> Option<PreparedStream> {
    let action =
        about_to_finish_action_for_pipeline(&mut shared.lock(), &mut gapless.lock(), slot, id);

    match action {
        AboutToFinishAction::Preload(next) => {
            info!(
                next_run = %next.run,
                uri = %next.stream.redacted_uri(),
                "preloading gapless next stream"
            );
            Some(next.stream)
        }
        AboutToFinishAction::Ignore => None,
    }
}

fn about_to_finish_action_for_pipeline(
    shared: &mut SharedBackendState,
    gapless: &mut GaplessPlayback,
    slot: Slot,
    id: PipelineId,
) -> AboutToFinishAction {
    if !shared.pipeline_is_current(slot, id) || shared.current.is_none() {
        return AboutToFinishAction::Ignore;
    }
    about_to_finish_action(shared, gapless)
}

pub(super) fn about_to_finish_action(
    shared: &mut SharedBackendState,
    gapless: &mut GaplessPlayback,
) -> AboutToFinishAction {
    if gapless.pending.is_some() {
        // The next source can finish reading before its stream-start arrives.
        gapless.about_to_finish_pending = true;
        return AboutToFinishAction::Ignore;
    }
    let Some(next) = shared.next.as_ref() else {
        gapless.about_to_finish_pending = true;
        gapless.next_needed = shared.current.as_ref().map(|current| current.run);
        return AboutToFinishAction::Ignore;
    };

    if !gapless_preload_should_run(shared, next, gapless.one_stream, gapless.several_streams) {
        gapless.about_to_finish_pending = false;
        return AboutToFinishAction::Ignore;
    }

    if next.stream.end_millis().is_some() || !gapless_preload_source_is_supported(next.stream.uri())
    {
        debug!(
            next_run = %next.run,
            uri = %next.stream.redacted_uri(),
            "skipping gapless preload for non-local stream"
        );
        gapless.about_to_finish_pending = false;
        return AboutToFinishAction::Ignore;
    }

    gapless.pending = Some(next.clone());
    gapless.about_to_finish_pending = false;
    AboutToFinishAction::Preload(Box::new(next.clone()))
}

fn gapless_preload_should_run(
    shared: &SharedBackendState,
    next: &PreparedNext,
    one_stream: bool,
    several_streams: bool,
) -> bool {
    let Some(current) = shared.current.as_ref() else {
        return false;
    };
    current.stream.window().is_none()
        && follows_on_player(current, next, one_stream, several_streams)
}

/// Whether `next` plays on the player of `current`, right after it: queued behind it, or as
/// the next part of its file. Else it plays on the other player, or starts by itself once
/// `current` ended.
fn follows_on_player(
    current: &PreparedRun,
    next: &PreparedNext,
    one_stream: bool,
    several_streams: bool,
) -> bool {
    (!next.transition.overlaps() || one_stream)
        && !gapless_uses_separate_pipeline(current, next, several_streams)
}

pub(super) fn gapless_preload_source_is_supported(uri: &str) -> bool {
    uri.starts_with("file://") || uri.starts_with("http://") || uri.starts_with("https://")
}
fn inactive_slot(slot: Slot) -> Slot {
    match slot {
        Slot::Primary => Slot::Secondary,
        Slot::Secondary => Slot::Primary,
    }
}

fn gapless_uses_separate_pipeline(
    current: &PreparedRun,
    next: &PreparedNext,
    several_streams: bool,
) -> bool {
    // A video, a file that holds a video track, and a file of several streams, play in a
    // player of its own. playbin makes and takes away an output for each kind of stream a
    // queued file has while the file before still plays, which stops the player where the two
    // differ: it picks a queued file's video track whether its picture plays or not.
    // uridecodebin3 (1.28, main) switches over on each of the queued file's streams at once
    // and releases an input the queued file leaves over twice.
    (current.stream.video || next.stream.video || next.stream.video_track || several_streams)
        || (current.stream.window().is_some() || next.stream.window().is_some())
            && (current.stream.window().is_none() || current.stream.uri() != next.stream.uri())
}

/// How long before two streams join the one that follows is given its player. Its copy on
/// this device is ready within a fraction of a second; a stream from a server first buffers
/// up to three seconds of audio.
const PREPARE_LEAD: Duration = Duration::from_secs(10);

/// How long before an overlap starts it is set up: it starts on its planned frame however late
/// the engine gets to it within that, as a busy system has it.
const OVERLAP_LEAD: Duration = Duration::from_millis(500);

fn crossfade_start_remaining_millis(crossfade_millis: u64, playback_rate: f64) -> u64 {
    ((crossfade_millis as f64) * sanitize_playback_rate(playback_rate))
        .round()
        .clamp(0.0, u64::MAX as f64) as u64
}

/// What a tag message says of the stream: the song a radio stream announces, the address it
/// sends with it, and its codec and bitrate. None when it names none of them.
fn stream_info(tags: &gst::TagListRef) -> Option<playback::StreamInfo> {
    let text = |value: &str| Some(value.trim().to_string()).filter(|value| !value.is_empty());
    let info = playback::StreamInfo {
        title: tags
            .get::<gst::tags::Title>()
            .and_then(|value| text(value.get())),
        artist: tags
            .get::<gst::tags::Artist>()
            .and_then(|value| text(value.get())),
        link: tags
            .get::<gst::tags::Homepage>()
            .and_then(|value| text(value.get())),
        codec: tags
            .get::<gst::tags::AudioCodec>()
            .and_then(|value| text(value.get())),
        // The measured bitrate moves by a few bits a second; rounded to kbps it holds still.
        bitrate: tags
            .get::<gst::tags::NominalBitrate>()
            .map(|value| value.get())
            .or_else(|| tags.get::<gst::tags::Bitrate>().map(|value| value.get()))
            .map(|bitrate| (bitrate + 500) / 1000 * 1000)
            .filter(|bitrate| *bitrate > 0),
    };
    (info != playback::StreamInfo::default()).then_some(info)
}

/// downloadbuffer writes its file through C stdio and says it is complete with its last write
/// still in its stream's buffer, which reaches the file only at its next read or when it
/// closes. Its file fills out of order (typefinding and seeks fetch the end first), so it has
/// its full length before then, with that write's range still unwritten. Flushing every C
/// stream of the process writes it out.
#[allow(unsafe_code)]
fn write_out_c_streams() {
    // SAFETY: fflush(NULL) takes each stream's own lock; it touches no Rust-owned memory.
    unsafe {
        libc::fflush(std::ptr::null_mut());
    }
}

pub(super) fn push_event(events: &Arc<Mutex<EventMailbox>>, event: BackendEvent) {
    let waker = events.lock().push(event);
    if let Some(waker) = waker {
        waker();
    }
}
fn clock_millis(clock_time: gst::ClockTime) -> u64 {
    clock_time.mseconds()
}
fn stream_uri_scheme(uri: &str) -> &str {
    uri.split_once(':')
        .map(|(scheme, _)| scheme)
        .unwrap_or("unknown")
}
#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use library::LoudnessMeasurement;

    use super::*;

    const ACTIVE_PIPELINE: PipelineId = PipelineId(7);

    #[test]
    fn crossfade_trigger_tracks_playback_rate() {
        assert_eq!(crossfade_start_remaining_millis(5_000, 0.5), 2_500);
        assert_eq!(crossfade_start_remaining_millis(5_000, 1.0), 5_000);
        assert_eq!(crossfade_start_remaining_millis(5_000, 1.5), 7_500);
        assert_eq!(crossfade_start_remaining_millis(5_000, 2.0), 10_000);
    }

    const INCOMING_PIPELINE: PipelineId = PipelineId(8);

    struct HandoffFixture {
        engine: GstEngine,
        events: Arc<Mutex<EventMailbox>>,
        old_run: RunId,
        next_run: RunId,
    }

    impl HandoffFixture {
        fn separate(transition: NextTransition) -> Self {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            let old_run = RunId::new(1);
            let next_run = RunId::new(2);
            let (current_stream, next_stream) = if transition == NextTransition::GAPLESS {
                (
                    ResolvedStream::new("file:///music/current.flac").with_window(0, 30_000),
                    ResolvedStream::new("file:///music/next.flac").with_window(30_000, 60_000),
                )
            } else {
                (
                    ResolvedStream::new("file:///music/current.flac"),
                    ResolvedStream::new("file:///music/next.flac"),
                )
            };
            let next = PreparedNext::new(next_run, next_stream, transition);
            {
                let mut shared = engine.shared.lock();
                shared.current = Some(PreparedRun {
                    run: old_run,
                    stream: current_stream.into(),
                });
                shared.next = Some(next.clone());
                shared.active = Slot::Primary;
                shared.set_pipeline_id(Slot::Primary, Some(ACTIVE_PIPELINE));
                shared.set_pipeline_id(Slot::Secondary, Some(INCOMING_PIPELINE));
            }
            engine.transition = Transition::Preparing(IncomingPipeline {
                id: INCOMING_PIPELINE,
                slot: Slot::Secondary,
                item: next.clone(),
                phase: IncomingPhase::Ready,
                asked: Instant::now(),
            });
            engine.desired_playing = true;
            Self {
                engine,
                events,
                old_run,
                next_run,
            }
        }

        fn begin_separate(&mut self) {
            assert!(self.engine.begin_incoming_handoff(
                Slot::Secondary,
                INCOMING_PIPELINE,
                gst::StateChangeSuccess::Async,
            ));
        }

        fn current_run(&self) -> Option<RunId> {
            self.engine
                .shared
                .lock()
                .current
                .as_ref()
                .map(|item| item.run)
        }

        fn drain(&self) -> Vec<BackendEvent> {
            self.events.lock().drain()
        }
    }

    #[test]
    fn gapless_normalization_can_share_the_audio_graph() {
        let direct_loudness = TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: None,
                true_peak: None,
                replay_gain_db: Some(-4.0),
                replay_gain_peak: Some(0.8),
            })),
            album: None,
        };
        let current = PreparedRun {
            run: RunId::new(1),
            stream: PreparedStream::new(
                ResolvedStream::new("file:///music/current.flac"),
                Some(direct_loudness.clone()),
            ),
        };
        let direct_next = PreparedNext::new(
            RunId::new(2),
            PreparedStream::new(
                ResolvedStream::new("file:///music/direct-next.flac"),
                Some(direct_loudness),
            ),
            NextTransition::GAPLESS,
        );
        let native_next = PreparedNext::new(
            RunId::new(3),
            PreparedStream::from(ResolvedStream::new("file:///music/native-next.flac")),
            NextTransition::GAPLESS,
        );

        assert!(!gapless_uses_separate_pipeline(
            &current,
            &direct_next,
            false
        ));
        assert!(!gapless_uses_separate_pipeline(
            &current,
            &native_next,
            false
        ));
    }

    #[test]
    fn repeated_stream_is_preloaded_on_the_current_pipeline() {
        let mut gapless = GaplessPlayback::default();
        let pipeline = PipelineId(5);
        let current_run = RunId::new(10);
        let repeated = PreparedStream::from(ResolvedStream::new("file:///music/repeated.flac"));
        let next = PreparedNext::new(RunId::new(11), repeated.clone(), NextTransition::GAPLESS);
        let mut shared = SharedBackendState::new();
        shared.active = Slot::Primary;
        shared.current = Some(PreparedRun {
            run: current_run,
            stream: repeated,
        });
        shared.next = Some(next.clone());
        shared.set_pipeline_id(Slot::Primary, Some(pipeline));

        assert!(!gapless_uses_separate_pipeline(
            shared.current.as_ref().expect("current stream"),
            &next,
            false,
        ));
        let distinct = PreparedNext::new(
            RunId::new(12),
            ResolvedStream::new("file:///music/distinct.flac"),
            NextTransition::GAPLESS,
        );
        assert!(!gapless_uses_separate_pipeline(
            shared.current.as_ref().expect("current stream"),
            &distinct,
            false,
        ));
        assert_eq!(
            about_to_finish_action_for_pipeline(&mut shared, &mut gapless, Slot::Primary, pipeline),
            AboutToFinishAction::Preload(Box::new(next.clone()))
        );
        assert_eq!(shared.next, Some(next.clone()));
        assert_eq!(gapless.pending, Some(next));
    }

    #[test]
    fn held_output_level_follows_the_volume() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::{TEST_LEVELS, TestDevice};
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("held.wav");
        write_silent_mono_wave(&path, 16_000);
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S16,
                valid_bits: 16,
                rate: 8_000,
                channels: 1,
                channel_mask: None,
            }],
            dsd: Vec::new(),
            paced: true,
        }));
        TEST_LEVELS.lock().clear();
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.shared.lock().settings = BackendAudioSettings {
            bit_perfect: true,
            ..BackendAudioSettings::default()
        };
        engine
            .play_prepared(
                PreparedRun {
                    run: RunId::new(1),
                    stream: ResolvedStream::new(uri.as_str()).into(),
                },
                None,
                0,
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reported = Vec::new();
        while !reported.iter().any(|event| {
            matches!(
                event,
                BackendEvent::State {
                    state: BackendState::Playing,
                    ..
                }
            )
        }) {
            engine.poll_bus();
            engine.tick();
            reported.extend(events.lock().drain());
            assert!(
                Instant::now() < deadline,
                "held output never played: {reported:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        for volume in [0.25, 0.75] {
            engine.handle_command(BackendCommand::SetOutputVolume {
                volume,
                volume_scale: VolumeScale::Perceptual,
                muted: false,
            });
            let level = TEST_LEVELS.lock().last().copied();
            assert_eq!(level, Some(VolumeScale::Perceptual.gain(volume)));
        }
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        engine.shutdown();
    }

    #[test]
    fn held_output_plays_decoded_samples_unchanged_in_the_resolved_tuple() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("direct.wav");
        write_silent_mono_wave(&path, 8_000);
        // Every 16-bit value from both ends of the range, the first sample included.
        let source = (0..8_000_i32)
            .map(|i| (i * 8_191 % 65_536 - 32_768) as i16)
            .collect::<Vec<_>>();
        let mut wav = std::fs::read(&path).unwrap();
        for (sample, bytes) in source.iter().zip(wav[44..].chunks_exact_mut(2)) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        let tuple = |format: SampleFormat| OutputTuple {
            format,
            valid_bits: format.bits(),
            rate: 8_000,
            channels: 1,
            channel_mask: None,
        };
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![tuple(SampleFormat::S16), tuple(SampleFormat::S32)],
            dsd: Vec::new(),
            paced: false,
        }));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.shared.lock().settings = BackendAudioSettings {
            bit_perfect: true,
            ..BackendAudioSettings::default()
        };
        engine
            .play_prepared(
                PreparedRun {
                    run: RunId::new(1),
                    // A measured peak past full scale lowers a decode to floating point,
                    // never an integer one.
                    stream: PreparedStream::new(
                        ResolvedStream::new(uri.as_str()),
                        Some(measured_peak(2.0)),
                    ),
                },
                None,
                0,
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap();
        let sink = engine
            .primary
            .audio_output()
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        let (mut output, mut caps, mut reported) = (Vec::new(), None, Vec::new());
        let deadline = Instant::now() + Duration::from_secs(10);
        while output.len() < source.len() {
            engine.poll_bus();
            engine.tick();
            reported.extend(events.lock().drain());
            if let Some(error) = reported
                .iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("direct output failed: {error:?}");
            }
            while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                caps.get_or_insert_with(|| sample.caps().unwrap().to_owned());
                let map = sample.buffer().unwrap().map_readable().unwrap();
                output.extend(
                    map.chunks_exact(4)
                        .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap())),
                );
            }
            assert!(
                Instant::now() < deadline,
                "direct output stopped at {} samples",
                output.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        engine.poll_bus();
        reported.extend(events.lock().drain());
        engine.shutdown();

        // The deepest format at the stream's rate, and every sample only padded.
        assert_eq!(
            caps.unwrap(),
            super::direct::tuple_caps(&tuple(SampleFormat::S32))
        );
        for (index, (out, src)) in output.iter().zip(&source).enumerate() {
            assert_eq!(*out, i32::from(*src) << 16, "sample {index} changed");
        }
        // The output stays open after the stream, with silence.
        assert!(output[source.len()..].iter().all(|sample| *sample == 0));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { run, decoded, output, .. }
                if *run == RunId::new(1)
                    && *decoded == DecodedFormat { float: false, bits: 16, rate: 8_000, channels: 1 }
                    && *output == HeldFormat::Pcm { tuple: tuple(SampleFormat::S32) }
        )));
    }

    fn measured_peak(peak: f64) -> TrackLoudness {
        TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: Some(-8.0),
                true_peak: Some(peak),
                replay_gain_db: None,
                replay_gain_peak: None,
            })),
            album: None,
        }
    }

    /// The first `frames` 32-bit samples a held test output at `rate` and `channels` gets of
    /// `path`, played with `loudness`.
    fn held_samples(
        path: &std::path::Path,
        loudness: Option<TrackLoudness>,
        rate: u32,
        channels: u16,
        frames: usize,
    ) -> Vec<i32> {
        use super::direct::TestDevice;
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S32,
                valid_bits: 32,
                rate,
                channels,
                channel_mask: None,
            }],
            dsd: Vec::new(),
            paced: false,
        }));
        let settings = BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        };
        let bytes = frames * usize::from(channels) * 4;
        let (_, output, _) = render_held(settings, path, loudness, None, bytes);
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        output[..bytes]
            .chunks_exact(4)
            .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap()))
            .collect()
    }

    /// A decode to floating point, as a lossy one's, can pass full scale, where a held
    /// output's integer samples end: one with a measured peak plays at the gain that puts that
    /// peak at full scale.
    #[test]
    fn held_output_plays_a_lossy_decode_below_its_measured_peak() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lossy.m4a");
        std::fs::write(
            &path,
            include_bytes!("../tests/fixtures/aac-gapless-priming.m4a"),
        )
        .unwrap();
        // Its 130804 frames of sound.
        let unmeasured = held_samples(&path, None, 44_100, 2, 130_804);
        let measured = held_samples(&path, Some(measured_peak(2.0)), 44_100, 2, 130_804);
        assert!(
            unmeasured
                .iter()
                .any(|sample| sample.unsigned_abs() > 1 << 30),
            "the fixture plays too quietly to tell a gain"
        );
        assert_eq!(measured.len(), unmeasured.len());
        for (index, (half, whole)) in measured.iter().zip(&unmeasured).enumerate() {
            assert!(
                (i64::from(*half) - i64::from(*whole) / 2).abs() <= 2,
                "sample {index}: {half} is not half of {whole}"
            );
        }
    }

    /// What passes full scale on a held output, as a decode not measured yet can, meets a
    /// limiter rather than the converter's clipping: the sound after it comes back from
    /// below, where clipping would have left it as it was.
    #[test]
    fn held_output_limits_what_passes_full_scale() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("float.wav");
        // 32-bit float at 8 kHz: a 440 Hz tone at half scale, a second of it at 1.5 times
        // full scale, then half scale again.
        let source = (0..24_000)
            .map(|n| {
                let level = if (8_000..16_000).contains(&n) {
                    1.5
                } else {
                    0.5
                };
                (level * (2.0 * std::f64::consts::PI * 440.0 * f64::from(n) / 8_000.0).sin()) as f32
            })
            .collect::<Vec<_>>();
        let data = source
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for field in [16_u32.to_le_bytes(), [3, 0, 1, 0]] {
            wav.extend_from_slice(&field);
        }
        for field in [8_000_u32, 32_000] {
            wav.extend_from_slice(&field.to_le_bytes());
        }
        wav.extend_from_slice(&[4, 0, 32, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        std::fs::write(&path, wav).unwrap();
        let output = held_samples(&path, None, 8_000, 1, source.len());
        let converted = |sample: f32| {
            (f64::from(sample) * 2_147_483_648.0)
                .round()
                .clamp(-2_147_483_648.0, 2_147_483_647.0) as i64
        };
        for index in 0..8_000 {
            assert!(
                (i64::from(output[index]) - converted(source[index])).abs() <= 1,
                "sample {index} changed before anything passed full scale"
            );
        }
        // The first crest after the loud second.
        let crest = (16_000..16_020)
            .max_by(|a, b| source[*a].abs().total_cmp(&source[*b].abs()))
            .unwrap();
        assert!(
            (i64::from(output[crest]).abs() as f64) < 0.8 * converted(source[crest]).abs() as f64,
            "the sound after the loud second came back at once: {} for {}",
            output[crest],
            converted(source[crest])
        );
    }

    /// `path`'s AC-3 or E-AC-3 frames as Rufin's framer packs them into IEC 61937 bursts.
    fn iec61937_framed(path: &std::path::Path) -> Vec<u8> {
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("filesrc")
            .property("location", path)
            .build()
            .unwrap();
        let parser = gst::ElementFactory::make("ac3parse").build().unwrap();
        let framer = audio_processing::Iec61937Framer::new().upcast::<gst::Element>();
        let sink = gstreamer_app::AppSink::builder().sync(false).build();
        let chain = [&source, &parser, &framer, sink.upcast_ref()];
        pipeline.add_many(chain).unwrap();
        gst::Element::link_many(chain).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        pulled(&pipeline, &sink)
    }

    /// What `sink` takes until `pipeline` ends. One that fails never ends: it fails the test,
    /// with its error, instead of leaving it waiting.
    fn pulled(pipeline: &gst::Pipeline, sink: &gstreamer_app::AppSink) -> Vec<u8> {
        let mut bytes = Vec::new();
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(10)) {
            bytes.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
        }
        let error = pipeline
            .bus()
            .unwrap()
            .pop_filtered(&[gst::MessageType::Error]);
        assert!(sink.is_eos(), "the pipeline did not end: {error:?}");
        pipeline.set_state(gst::State::Null).unwrap();
        bytes
    }

    #[test]
    fn held_output_passes_what_the_receiver_decodes_as_iec61937_bursts() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        // 12 E-AC3 5.1 frames at 48 kHz: bursts at four times the rate.
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/surround-a.eac3");
        let bursts = OutputTuple {
            format: SampleFormat::S16,
            valid_bits: 16,
            rate: 192_000,
            channels: 2,
            channel_mask: None,
        };
        let framed = iec61937_framed(&path);
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![bursts],
            dsd: Vec::new(),
            paced: false,
        }));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str())
                .into(),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let (mut output, mut reported) = (Vec::new(), Vec::new());
        let deadline = Instant::now() + Duration::from_secs(10);
        while output.len() < framed.len()
            || !reported
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { .. }))
        {
            engine.poll_bus();
            engine.tick();
            reported.extend(events.lock().drain());
            if let Some(error) = reported
                .iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("passthrough failed: {error:?}");
            }
            let sink = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
            while let Some(sample) = sink
                .as_ref()
                .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
            {
                output.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
            }
            assert!(
                Instant::now() < deadline,
                "passthrough stopped at {} bytes",
                output.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        engine.shutdown();

        assert!(!framed.is_empty());
        assert_eq!(
            output[..framed.len()],
            framed[..],
            "the bursts reached the output changed"
        );
        // The receiver is told of a pause after them: the output stays open.
        assert!(pause_bursts_only(&output[framed.len()..], 4));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Bitstream { run, active: true } if *run == RunId::new(1)
        )));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { run, output, core_only: false, .. }
                if *run == RunId::new(1) && *output == HeldFormat::Pcm { tuple: bursts }
        )));
    }

    #[test]
    fn shared_output_packs_the_bursts_it_names_and_goes_on_into_the_same_bursts() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let encoded = |name: &str, wave: &str| {
            let path = directory.path().join(name);
            let encode = gst::parse::launch(&format!(
                "audiotestsrc wave={wave} num-buffers=40 ! audio/x-raw,rate=48000,channels=2 \
                 ! avenc_ac3 bitrate=192000 ! ac3parse ! filesink name=output"
            ))
            .unwrap();
            encode
                .downcast_ref::<gst::Bin>()
                .unwrap()
                .by_name("output")
                .unwrap()
                .set_property("location", &path);
            encode.set_state(gst::State::Playing).unwrap();
            encode
                .bus()
                .unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos]);
            encode.set_state(gst::State::Null).unwrap();
            path
        };
        let (first, second) = (
            encoded("first.ac3", "sine"),
            encoded("second.ac3", "square"),
        );
        let mut framed = iec61937_framed(&first);
        framed.extend(iec61937_framed(&second));
        let stream = |path: &std::path::Path| {
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
        };
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            audio_output: Some("appsink".into()),
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: stream(&first).into(),
            next: Some(PreparedNext::new(
                RunId::new(2),
                stream(&second),
                NextTransition::GAPLESS,
            )),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let player = engine.shared.lock().pipeline_id(Slot::Primary);
        let (mut output, mut reported) = (Vec::new(), Vec::new());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !reported
            .iter()
            .any(|event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(2)))
        {
            engine.poll_bus();
            engine.tick();
            reported.extend(events.lock().drain());
            if let Some(error) = reported
                .iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("passthrough failed: {error:?}");
            }
            let sink = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
            while let Some(sample) = sink
                .as_ref()
                .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
            {
                let caps = sample.caps().unwrap().structure(0).unwrap().to_owned();
                if caps.has_field(audio_processing::IEC61937_CODEC) {
                    if output.is_empty() {
                        assert_eq!(
                            engine.shared.lock().pipeline_id(Slot::Primary),
                            player,
                            "the player started over to pass its stream undecoded"
                        );
                    }
                    output.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
                }
            }
            assert!(
                Instant::now() < deadline,
                "passthrough stopped at {} bytes",
                output.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.shutdown();

        assert!(!framed.is_empty());
        assert_eq!(output, framed, "the bursts reached the output changed");
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Bitstream { run, active: true } if *run == RunId::new(1)
        )));
        // The second file went on in the first one's session: the output never closed.
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Transitioned { new_run, .. } if *new_run == RunId::new(2)
        )));
        assert!(
            !reported
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)))
        );
    }

    /// A DSDIFF file of stereo DSD64: `frames` holds a byte of each channel in turn, each
    /// byte's oldest bit first.
    fn write_dff(path: &std::path::Path, frames: &[u8]) {
        let chunk = |id: &[u8; 4], body: &[u8]| {
            let mut chunk = id.to_vec();
            chunk.extend_from_slice(&(body.len() as u64).to_be_bytes());
            chunk.extend_from_slice(body);
            chunk.resize(chunk.len() + body.len() % 2, 0);
            chunk
        };
        let mut sound = b"SND ".to_vec();
        sound.extend(chunk(b"FS  ", &2_822_400_u32.to_be_bytes()));
        sound.extend(chunk(b"CHNL", b"\x00\x02SLFTSRGT"));
        sound.extend(chunk(b"CMPR", b"DSD \x0enot compressed\x00"));
        let mut body = b"DSD ".to_vec();
        body.extend(chunk(b"FVER", &0x0105_0000_u32.to_be_bytes()));
        body.extend(chunk(b"PROP", &sound));
        body.extend(chunk(b"DSD ", frames));
        let mut file = b"FRM8".to_vec();
        file.extend_from_slice(&(body.len() as u64).to_be_bytes());
        file.extend(body);
        std::fs::write(path, file).unwrap();
    }

    /// A DSF file of stereo DSD64 from whole 4096-byte blocks of each channel, each byte's
    /// newest bit first as DSF stores it.
    fn write_dsf(path: &std::path::Path, left: &[u8], right: &[u8]) {
        assert!(left.len() == right.len() && left.len() % 4096 == 0);
        let mut data = Vec::new();
        for (left, right) in left.chunks(4096).zip(right.chunks(4096)) {
            data.extend_from_slice(left);
            data.extend_from_slice(right);
        }
        let mut file = b"DSD ".to_vec();
        for value in [28, 28 + 52 + 12 + data.len() as u64, 0] {
            file.extend_from_slice(&value.to_le_bytes());
        }
        file.extend_from_slice(b"fmt ");
        file.extend_from_slice(&52_u64.to_le_bytes());
        for value in [1_u32, 0, 2, 2, 2_822_400, 1] {
            file.extend_from_slice(&value.to_le_bytes());
        }
        file.extend_from_slice(&(left.len() as u64 * 8).to_le_bytes());
        for value in [4096_u32, 0] {
            file.extend_from_slice(&value.to_le_bytes());
        }
        file.extend_from_slice(b"data");
        file.extend_from_slice(&(12 + data.len() as u64).to_le_bytes());
        file.extend(data);
        std::fs::write(path, file).unwrap();
    }

    /// Plays `current` then `next` on the held test output and returns the caps and bytes that
    /// reached it, with what the engine reported.
    fn render_held(
        settings: BackendAudioSettings,
        current: &std::path::Path,
        loudness: Option<TrackLoudness>,
        next: Option<&std::path::Path>,
        expected: usize,
    ) -> (gst::Caps, Vec<u8>, Vec<BackendEvent>) {
        let stream = |path: &std::path::Path| {
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
        };
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(settings));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: PreparedStream::new(stream(current), loudness),
            next: next.map(|next| {
                PreparedNext::new(RunId::new(2), stream(next), NextTransition::GAPLESS)
            }),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let (mut output, mut caps, mut reported) = (Vec::new(), None, Vec::new());
        let deadline = Instant::now() + Duration::from_secs(10);
        while output.len() < expected {
            engine.poll_bus();
            engine.tick();
            reported.extend(events.lock().drain());
            if let Some(error) = reported
                .iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("the held output failed: {error:?}");
            }
            let sink = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
            while let Some(sample) = sink
                .as_ref()
                .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
            {
                caps = sample.caps().map(|caps| caps.to_owned());
                output.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
            }
            assert!(
                Instant::now() < deadline,
                "the held output stopped at {} of {expected} bytes",
                output.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // What the output took last may hold a stream's start, which a tick tells.
        engine.poll_bus();
        engine.tick();
        reported.extend(events.lock().drain());
        engine.shutdown();
        (caps.expect("output caps"), output, reported)
    }

    #[test]
    fn held_output_takes_dsd_as_it_is_and_goes_on_into_the_same_dsd() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        // Every byte value in both files, so each bit and the order show at the output.
        let frames = (0..2 * 86 * 4096_u32)
            .map(|i| (i * 31 % 251) as u8)
            .collect::<Vec<_>>();
        let (first, second) = (
            directory.path().join("first.dff"),
            directory.path().join("second.dsf"),
        );
        write_dff(&first, &frames);
        let channel = |offset: u32| {
            (0..43 * 4096_u32)
                .map(|i| ((i + offset) * 37 % 253) as u8)
                .collect::<Vec<_>>()
        };
        let (left, right) = (channel(0), channel(101));
        write_dsf(&second, &left, &right);
        let mut expected = frames.clone();
        // DSF holds each channel apart with every byte's newest bit first.
        expected.extend(
            left.iter()
                .zip(&right)
                .flat_map(|(left, right)| [left.reverse_bits(), right.reverse_bits()]),
        );
        let dsd = DsdTuple {
            rate: 2_822_400,
            channels: 2,
        };
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S32,
                valid_bits: 32,
                rate: 352_800,
                channels: 2,
                channel_mask: None,
            }],
            dsd: vec![dsd],
            paced: false,
        }));
        let (caps, output, reported) = render_held(
            BackendAudioSettings {
                bit_perfect: true,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            },
            &first,
            None,
            Some(&second),
            expected.len(),
        );
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;

        assert_eq!(caps.structure(0).unwrap().name(), "audio/x-dsd");
        // The output stays open after the second file, with DSD's idle pattern.
        assert!(
            output[expected.len()..]
                .iter()
                .all(|byte| *byte == audio_processing::DSD_SILENCE)
        );
        if let Some(index) = output
            .iter()
            .zip(&expected)
            .position(|(out, dsd)| out != dsd)
        {
            panic!("DSD byte {index} changed on its way to the output");
        }
        // One session carried both files.
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Transitioned { new_run, .. } if *new_run == RunId::new(2)
        )));
        assert!(
            !reported
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)))
        );
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { run, decoded, output, .. }
                if *run == RunId::new(1)
                    && *decoded == DecodedFormat { float: false, bits: 1, rate: 2_822_400, channels: 2 }
                    && *output == HeldFormat::Dsd { tuple: dsd }
        )));
        assert!(
            !reported
                .iter()
                .any(|event| matches!(event, BackendEvent::Bitstream { active: true, .. }))
        );
    }

    /// A held output passing a receiver Dolby stays open from its first track to Rufin's
    /// release: through a seek, a skip to another track and the end of the last one. It never
    /// stops, and what it plays is whole bursts of the files, with IEC 61937 pause bursts
    /// wherever no track plays. The first track passes undecoded from its start, in the player
    /// it started in.
    #[test]
    fn a_held_output_plays_pause_bursts_through_a_seek_a_skip_and_the_end() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        // Noise: no two AC-3 frames alike, so each burst tells where it is from.
        let encoded = |name: &str| {
            let path = directory.path().join(name);
            let encode = gst::parse::launch(
                "audiotestsrc wave=white-noise num-buffers=150 \
                 ! audio/x-raw,rate=48000,channels=2 ! avenc_ac3 bitrate=192000 ! ac3parse \
                 ! filesink name=output",
            )
            .unwrap();
            encode
                .downcast_ref::<gst::Bin>()
                .unwrap()
                .by_name("output")
                .unwrap()
                .set_property("location", &path);
            encode.set_state(gst::State::Playing).unwrap();
            encode
                .bus()
                .unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos]);
            encode.set_state(gst::State::Null).unwrap();
            path
        };
        let (first, second) = (encoded("first.ac3"), encoded("second.ac3"));
        const BURST: usize = 1536 * 4;
        let bursts = |path: &std::path::Path| {
            iec61937_framed(path)
                .chunks_exact(BURST)
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>()
        };
        let (first_bursts, second_bursts) = (bursts(&first), bursts(&second));
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S16,
                valid_bits: 16,
                rate: 48_000,
                channels: 2,
                channel_mask: None,
            }],
            dsd: Vec::new(),
            paced: true,
        }));
        let stream = |path: &std::path::Path| -> PreparedStream {
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str()).into()
        };
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        let start = |engine: &mut GstEngine, run: u64, path: &std::path::Path| {
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(run),
                current: stream(path),
                next: None,
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
        };
        start(&mut engine, 1, &first);
        let player = engine.shared.lock().pipeline_id(Slot::Primary);
        let (mut output, mut reported) = (Vec::new(), Vec::new());
        let mut sink: Option<gstreamer_app::AppSink> = None;
        // Runs the engine until `done`: the output's sink plays on, once it has, and stays
        // the one sink.
        let mut run_until =
            |engine: &mut GstEngine,
             output: &mut Vec<u8>,
             what: &str,
             done: &dyn Fn(&[u8], &[BackendEvent]) -> bool| {
                let deadline = Instant::now() + Duration::from_secs(20);
                while !done(output, &reported) {
                    assert!(Instant::now() < deadline, "{what}: {} bytes", output.len());
                    engine.poll_bus();
                    engine.tick();
                    reported.extend(events.lock().drain());
                    if let Some(error) = reported
                        .iter()
                        .find(|event| matches!(event, BackendEvent::Error { .. }))
                    {
                        panic!("{what}: {error:?}");
                    }
                    let current = engine
                        .active_pipeline()
                        .audio_output()
                        .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                    if let Some(sink) = &sink {
                        assert_eq!(
                            current.as_ref(),
                            Some(sink),
                            "{what}: the output opened again"
                        );
                        assert_eq!(
                            sink.current_state(),
                            gst::State::Playing,
                            "{what}: it stopped"
                        );
                    }
                    while let Some(sample) = current
                        .as_ref()
                        .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                    {
                        sink.get_or_insert_with(|| current.clone().unwrap());
                        output.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
        run_until(&mut engine, &mut output, "playing", &|output, _| {
            output.len() >= 20 * BURST
        });
        assert_eq!(
            engine.shared.lock().pipeline_id(Slot::Primary),
            player,
            "the player started over to pass its stream undecoded"
        );
        engine.handle_command(BackendCommand::Seek {
            run: RunId::new(1),
            position_millis: 2_000,
        });
        let seeked = output.len();
        run_until(&mut engine, &mut output, "seeking", &|output, _| {
            output.len() >= seeked + 30 * BURST
        });
        engine.handle_command(BackendCommand::Stop { run: RunId::new(1) });
        start(&mut engine, 2, &second);
        run_until(
            &mut engine,
            &mut output,
            "the next track",
            &|output, reported| {
                reported.iter().any(
                    |event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(2)),
                ) && output.len() >= BURST
                    && output[output.len() - 12..output.len() - 4]
                        == [0x72, 0xF8, 0x1F, 0x4E, 3, 0, 32, 0]
            },
        );
        engine.shutdown();
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;

        // Whole bursts of the files, and pause bursts between them.
        let (mut at, mut played) = (0, Vec::new());
        while at < output.len() {
            let rest = &output[at..];
            if rest.len() >= 12 && rest[..8] == [0x72, 0xF8, 0x1F, 0x4E, 3, 0, 32, 0] {
                at += 12;
                continue;
            }
            let burst = &rest[..BURST.min(rest.len())];
            let known = [(1, &first_bursts), (2, &second_bursts)]
                .into_iter()
                .find_map(|(file, bursts)| {
                    bursts
                        .iter()
                        .position(|known| known == burst)
                        .map(|index| (file, index))
                });
            let Some(known) = known else {
                panic!("byte {at} begins no whole burst of either file nor a pause");
            };
            played.push(known);
            at += BURST;
        }
        // The first file from its start, then from about where the seek went, the second
        // whole, each burst after the one before it.
        let seek = played
            .windows(2)
            .position(|pair| pair[1] != (pair[0].0, pair[0].1 + 1))
            .expect("a seek");
        assert!(
            played[..=seek]
                .iter()
                .enumerate()
                .all(|(index, &burst)| burst == (1, index))
        );
        let skip = seek
            + 1
            + played[seek + 1..]
                .windows(2)
                .position(|pair| pair[1] != (pair[0].0, pair[0].1 + 1))
                .expect("a skip");
        let resumed = played[seek + 1];
        assert_eq!(resumed.0, 1);
        assert!(
            (55..=65).contains(&resumed.1),
            "the seek to 2 s went on from burst {}",
            resumed.1
        );
        assert!(
            played[seek + 1..=skip]
                .windows(2)
                .all(|pair| pair[1] == (1, pair[0].1 + 1))
        );
        let next = played[skip + 1..].to_vec();
        assert_eq!(
            next,
            (0..second_bursts.len())
                .map(|index| (2, index))
                .collect::<Vec<_>>(),
            "the second file plays whole after the skip"
        );
    }

    /// A held output playing decoded samples stays open through a skip: the first track up to
    /// where it was left, silence, and the next track whole, sample for sample, then silence.
    #[test]
    fn a_held_output_plays_silence_between_two_tracks_a_skip_joins() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let ramp = |from: i16| (0..16_000).map(|i| from + i as i16).collect::<Vec<_>>();
        let (first, second) = (ramp(1), ramp(-16_001));
        let (first_stream, second_stream) = (
            wave_of(directory.path(), "first.wav", &first),
            wave_of(directory.path(), "second.wav", &second),
        );
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S32,
                valid_bits: 32,
                rate: 8_000,
                channels: 1,
                channel_mask: None,
            }],
            dsd: Vec::new(),
            paced: true,
        }));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        let start = |engine: &mut GstEngine, run: u64, stream: &ResolvedStream| {
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(run),
                current: stream.clone().into(),
                next: None,
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
        };
        start(&mut engine, 1, &first_stream);
        let (mut samples, mut reported) = (Vec::<i16>::new(), Vec::new());
        let mut sink: Option<gstreamer_app::AppSink> = None;
        let mut run_until =
            |engine: &mut GstEngine,
             samples: &mut Vec<i16>,
             what: &str,
             done: &dyn Fn(&[i16], &[BackendEvent]) -> bool| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !done(samples, &reported) {
                    assert!(
                        Instant::now() < deadline,
                        "{what}: {} samples",
                        samples.len()
                    );
                    engine.poll_bus();
                    engine.tick();
                    reported.extend(events.lock().drain());
                    let current = engine
                        .active_pipeline()
                        .audio_output()
                        .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                    if let Some(sink) = &sink {
                        assert_eq!(
                            current.as_ref(),
                            Some(sink),
                            "{what}: the output opened again"
                        );
                        assert_eq!(
                            sink.current_state(),
                            gst::State::Playing,
                            "{what}: it stopped"
                        );
                    }
                    while let Some(sample) = current
                        .as_ref()
                        .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                    {
                        sink.get_or_insert_with(|| current.clone().unwrap());
                        let map = sample.buffer().unwrap().map_readable().unwrap();
                        samples.extend(map.chunks_exact(4).map(|bytes| {
                            (i32::from_le_bytes(bytes.try_into().unwrap()) >> 16) as i16
                        }));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
        run_until(&mut engine, &mut samples, "playing", &|samples, _| {
            samples.len() >= 4_000
        });
        engine.handle_command(BackendCommand::Stop { run: RunId::new(1) });
        start(&mut engine, 2, &second_stream);
        run_until(
            &mut engine,
            &mut samples,
            "the next track",
            &|samples, reported| {
                reported.iter().any(
                    |event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(2)),
                ) && samples.ends_with(&[0; 320])
            },
        );
        engine.shutdown();
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;

        let left = samples.iter().position(|sample| *sample == 0).unwrap();
        assert_eq!(difference(&samples[..left], &first[..left]), None);
        let joined = left
            + samples[left..]
                .iter()
                .position(|sample| *sample != 0)
                .unwrap();
        assert!(
            joined - left <= 4 * 320,
            "{} samples of silence between the tracks",
            joined - left
        );
        let end = joined + second.len();
        assert_eq!(difference(&samples[joined..end], &second), None);
        assert!(samples[end..].iter().all(|sample| *sample == 0));
    }

    #[test]
    fn held_output_passes_bursts_and_goes_on_into_the_same_bursts() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        // E-AC-3 5.1 at 48 kHz: both files pack into bursts at 192 kHz.
        let fixture = |name: &str| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name)
        };
        let (first, second) = (fixture("surround-a.eac3"), fixture("surround-b.eac3"));
        let bursts = OutputTuple {
            format: SampleFormat::S16,
            valid_bits: 16,
            rate: 192_000,
            channels: 2,
            channel_mask: None,
        };
        let mut expected = iec61937_framed(&first);
        expected.extend(iec61937_framed(&second));
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![bursts],
            dsd: Vec::new(),
            paced: false,
        }));
        let (_, output, reported) = render_held(
            BackendAudioSettings {
                bit_perfect: true,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            },
            &first,
            None,
            Some(&second),
            expected.len(),
        );
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;

        assert_eq!(
            output[..expected.len()],
            expected[..],
            "the bursts reached the output changed"
        );
        assert!(pause_bursts_only(&output[expected.len()..], 4));
        // Both files played in one output session, so the output never closed between them.
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Transitioned { new_run, .. } if *new_run == RunId::new(2)
        )));
        assert!(
            !reported
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)))
        );
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::Bitstream { run, active: true } if *run == RunId::new(2)
        )));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { run, output, core_only: false, .. }
                if *run == RunId::new(1) && *output == HeldFormat::Pcm { tuple: bursts }
        )));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { run, output, .. }
                if *run == RunId::new(2) && *output == HeldFormat::Pcm { tuple: bursts }
        )));
    }

    #[test]
    fn held_output_ends_its_bursts_where_a_decoded_stream_follows() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let first =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/surround-a.eac3");
        // All are decoded on their way out (only the playing codec passes undecoded), so before
        // they start they ask the Dolby output whether it takes decoded audio. FLAC is lossless,
        // AC-3 and Opus lossy, which the held output resolves differently.
        for (name, encoder) in [
            ("next.flac", "flacenc"),
            ("next.ac3", "avenc_ac3 bitrate=192000 ! ac3parse"),
            ("next.opus", "opusenc ! oggmux"),
        ] {
            let next = directory.path().join(name);
            let encode = gst::parse::launch(&format!(
                "audiotestsrc num-buffers=40 ! audio/x-raw,rate=48000,channels=2 \
                 ! {encoder} ! filesink name=output"
            ))
            .unwrap();
            encode
                .downcast_ref::<gst::Bin>()
                .unwrap()
                .by_name("output")
                .unwrap()
                .set_property("location", &next);
            encode.set_state(gst::State::Playing).unwrap();
            encode
                .bus()
                .unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos]);
            encode.set_state(gst::State::Null).unwrap();
            let framed = iec61937_framed(&first);
            *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
                tuples: vec![OutputTuple {
                    format: SampleFormat::S16,
                    valid_bits: 16,
                    rate: 192_000,
                    channels: 2,
                    channel_mask: None,
                }],
                dsd: Vec::new(),
                // Play in real time, so the next track is prepared while track 1 still plays.
                paced: true,
            }));
            let stream = |path: &std::path::Path| {
                ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
            };
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                bit_perfect: true,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(1),
                current: stream(&first).into(),
                next: Some(PreparedNext::new(
                    RunId::new(2),
                    stream(&next),
                    NextTransition::GAPLESS,
                )),
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let (mut output, mut reported) = (Vec::new(), Vec::new());
            // What the bursts' own sink took: the decoded track plays on another.
            let mut bursts: Option<gstreamer_app::AppSink> = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            while output.len() < framed.len()
                || !reported.iter().any(
                    |event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)),
                )
            {
                engine.poll_bus();
                engine.tick();
                reported.extend(events.lock().drain());
                if let Some(error) = reported
                    .iter()
                    .find(|event| matches!(event, BackendEvent::Error { .. }))
                {
                    panic!("the held output failed: {error:?}");
                }
                // The sink the bursts arrive at, the first to take any.
                let sink = bursts.clone().or_else(|| {
                    engine
                        .active_pipeline()
                        .audio_output()
                        .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
                });
                while let Some(sample) = sink
                    .as_ref()
                    .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                {
                    bursts.get_or_insert_with(|| sink.clone().unwrap());
                    output.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
                }
                assert!(
                    Instant::now() < deadline,
                    "the bursts stopped at {} bytes",
                    output.len()
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            // The app then starts the decoded track on the same held output.
            hear_decoded_start(&mut engine, &events, stream(&next), name);
            *super::audio::TEST_DIRECT_DEVICE.lock() = None;
            engine.shutdown();

            assert_eq!(
                output[..framed.len()],
                framed[..],
                "the bursts reached the output changed ({name})"
            );
            // The receiver is told of a pause until the decoded track opens the output anew.
            assert!(pause_bursts_only(&output[framed.len()..], 4), "{name}");
            // The Dolby session ends where the next track starts (the app then starts it normally),
            // and the next track isn't marked as one that fails to decode.
            assert!(
                !reported
                    .iter()
                    .any(|event| matches!(event, BackendEvent::NextPreparationFailed { .. })),
                "{name}"
            );
        }
    }

    /// Starts `next` as run 2, as the app does after run 1 ended without going on into it, and
    /// waits until its decoded samples reach the output: blocks with sound in them and no IEC
    /// 61937 burst. Fails on an engine error, or after 10 s.
    fn hear_decoded_start(
        engine: &mut GstEngine,
        events: &Arc<Mutex<EventMailbox>>,
        next: ResolvedStream,
        name: &str,
    ) {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        // Counts the bytes of decoded sound in what `sink` hands over.
        fn take(sink: &gstreamer_app::AppSink, wait: gst::ClockTime, heard: &AtomicUsize) {
            while let Some(sample) = sink.try_pull_sample(wait) {
                let block = sample.buffer().unwrap().map_readable().unwrap();
                let burst = block
                    .windows(4)
                    .any(|word| word == [0x72, 0xF8, 0x1F, 0x4E]);
                if !burst && block.iter().any(|byte| *byte != 0) {
                    heard.fetch_add(block.len(), Ordering::Relaxed);
                }
            }
        }
        let output = |engine: &GstEngine| {
            engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
        };
        // A device plays on by itself: what the first track left in the output drains on its own
        // thread while the engine starts the next one, which may wait for it to play out.
        let heard = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let left = output(engine);
        let drain = left.clone().map(|sink| {
            let (heard, done) = (Arc::clone(&heard), Arc::clone(&done));
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    take(&sink, gst::ClockTime::from_mseconds(10), &heard);
                }
            })
        });
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(2),
            current: next.into(),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while heard.load(Ordering::Relaxed) < 32_768 {
            engine.poll_bus();
            engine.tick();
            if let Some(error) = events
                .lock()
                .drain()
                .into_iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("the decoded track failed ({name}): {error:?}");
            }
            // The decoded track's own output, where it isn't the one the drain thread takes.
            if let Some(sink) = output(engine).filter(|sink| Some(sink) != left.as_ref()) {
                take(&sink, gst::ClockTime::ZERO, &heard);
            }
            assert!(
                Instant::now() < deadline,
                "the decoded track reached the output with {} bytes ({name})",
                heard.load(Ordering::Relaxed)
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        done.store(true, Ordering::Relaxed);
        if let Some(drain) = drain {
            drain.join().unwrap();
        }
    }

    #[test]
    fn held_dsd_output_plays_a_decoded_track_started_after_it() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.dff");
        let frames = (0..2 * 86 * 4096_u32)
            .map(|i| (i * 31 % 251) as u8)
            .collect::<Vec<_>>();
        write_dff(&first, &frames);
        // Lossy, so the held output resolves its format, not the DSD session's.
        let next = directory.path().join("next.opus");
        let encode = gst::parse::launch(
            "audiotestsrc num-buffers=200 ! audio/x-raw,rate=48000,channels=2 \
             ! opusenc ! oggmux ! filesink name=output",
        )
        .unwrap();
        encode
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("output")
            .unwrap()
            .set_property("location", &next);
        encode.set_state(gst::State::Playing).unwrap();
        encode
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos]);
        encode.set_state(gst::State::Null).unwrap();
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![
                OutputTuple {
                    format: SampleFormat::S32,
                    valid_bits: 32,
                    rate: 352_800,
                    channels: 2,
                    channel_mask: None,
                },
                OutputTuple {
                    format: SampleFormat::S32,
                    valid_bits: 32,
                    rate: 48_000,
                    channels: 2,
                    channel_mask: None,
                },
            ],
            dsd: vec![DsdTuple {
                rate: 2_822_400,
                channels: 2,
            }],
            paced: true,
        }));
        let stream = |path: &std::path::Path| {
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
        };
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: stream(&first).into(),
            next: Some(PreparedNext::new(
                RunId::new(2),
                stream(&next),
                NextTransition::GAPLESS,
            )),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        // The DSD track plays out and ends its session where the decoded one starts.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            engine.poll_bus();
            engine.tick();
            let fresh = events.lock().drain();
            if let Some(error) = fresh
                .iter()
                .find(|event| matches!(event, BackendEvent::Error { .. }))
            {
                panic!("the DSD track failed: {error:?}");
            }
            if fresh
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)))
            {
                break;
            }
            if let Some(sink) = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
            {
                while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            }
            assert!(Instant::now() < deadline, "the DSD track never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
        hear_decoded_start(&mut engine, &events, stream(&next), "after DSD");
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        engine.shutdown();
    }

    /// Dolby that follows a decoded track on a held output, after its end or in its place, plays
    /// its bursts whole: the output is read back once it took them, not while it still plays
    /// the decoded track's format.
    #[test]
    fn held_output_passes_bursts_where_they_follow_a_decoded_stream() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let encoded = |name: &str, encoder: &str| {
            let path = directory.path().join(name);
            let encode = gst::parse::launch(&format!(
                "audiotestsrc num-buffers=20 ! audio/x-raw,format=S32LE,rate=48000,channels=2 \
                 ! {encoder} ! filesink name=output"
            ))
            .unwrap();
            (encode.downcast_ref::<gst::Bin>().unwrap())
                .by_name("output")
                .unwrap()
                .set_property("location", &path);
            encode.set_state(gst::State::Playing).unwrap();
            encode
                .bus()
                .unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos]);
            encode.set_state(gst::State::Null).unwrap();
            path
        };
        // 24 bits, which play as 32-bit samples: another format than the bursts' 16.
        let decoded = encoded(
            "first.flac",
            "audioconvert ! audio/x-raw,format=S24LE ! flacenc",
        );
        let dolby = encoded(
            "next.ac3",
            "audioconvert ! avenc_ac3 bitrate=192000 ! ac3parse",
        );
        let framed = iec61937_framed(&dolby);
        let tuple = |format| OutputTuple {
            format,
            valid_bits: format.bits(),
            rate: 48_000,
            channels: 2,
            channel_mask: None,
        };
        let stream = |path: &std::path::Path| {
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
        };
        for replaces in [false, true] {
            *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
                tuples: vec![tuple(SampleFormat::S16), tuple(SampleFormat::S32)],
                dsd: Vec::new(),
                // In real time, so the Dolby track can take the place of one that plays.
                paced: true,
            }));
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                bit_perfect: true,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            let start = |engine: &mut GstEngine, run: u64, path: &std::path::Path| {
                engine.handle_command(BackendCommand::Start {
                    run: RunId::new(run),
                    current: stream(path).into(),
                    next: None,
                    start_position_millis: 0,
                    playback_rate: 1.0,
                    skip_fade_millis: 0,
                    fade_in_millis: 0,
                });
            };
            start(&mut engine, 1, &decoded);
            let (mut played, mut output, mut reported) = (0, Vec::new(), Vec::new());
            let mut started = false;
            let deadline = Instant::now() + Duration::from_secs(10);
            while output.len() < framed.len() {
                engine.poll_bus();
                engine.tick();
                reported.extend(events.lock().drain());
                if let Some(error) = reported
                    .iter()
                    .find(|event| matches!(event, BackendEvent::Error { .. }))
                {
                    panic!("the held output failed: {error:?}");
                }
                let sink = (engine.active_pipeline().audio_output())
                    .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                while let Some(sample) = sink
                    .as_ref()
                    .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                {
                    let bytes = sample.buffer().unwrap().map_readable().unwrap();
                    let format = (sample.caps())
                        .and_then(|caps| gstreamer_audio::AudioInfo::from_caps(caps).ok())
                        .map(|info| info.format());
                    match format {
                        Some(gstreamer_audio::AudioFormat::S16le) => {
                            output.extend_from_slice(&bytes);
                        }
                        _ => played += bytes.len(),
                    }
                }
                let decoded_ended = reported.iter().any(
                    |event| matches!(event, BackendEvent::Ended { run } if *run == RunId::new(1)),
                );
                if !started && (if replaces { played > 0 } else { decoded_ended }) {
                    started = true;
                    start(&mut engine, 2, &dolby);
                }
                assert!(
                    Instant::now() < deadline,
                    "the bursts stopped at {} bytes ({replaces})",
                    output.len()
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            *super::audio::TEST_DIRECT_DEVICE.lock() = None;
            engine.shutdown();

            assert!(played > 0, "the decoded track did not play ({replaces})");
            assert_eq!(
                output[..framed.len()],
                framed[..],
                "the bursts reached the output changed ({replaces})"
            );
            // The output was read back as it played the bursts.
            assert!(
                reported.iter().any(|event| matches!(
                    event,
                    BackendEvent::DirectOutput { run, readback: Some(HeldFormat::Pcm { tuple: running }), .. }
                        if *run == RunId::new(2) && *running == tuple(SampleFormat::S16)
                )),
                "{replaces}"
            );
        }
    }

    #[test]
    fn held_output_that_takes_only_pcm_gets_dsd_packed_as_dop() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let frames = (0..2 * 176_400_u32)
            .map(|i| (i * 31 % 251) as u8)
            .collect::<Vec<_>>();
        let path = directory.path().join("packed.dff");
        write_dff(&path, &frames);
        // Two bytes of a channel a sample, the older one above, under the marker.
        let expected = frames
            .chunks_exact(4)
            .enumerate()
            .flat_map(|(sample, dsd)| {
                let marker = if sample % 2 == 0 { 0x05 } else { 0xfa };
                [0, dsd[2], dsd[0], marker, 0, dsd[3], dsd[1], marker]
            })
            .collect::<Vec<_>>();
        let tuple = |format: SampleFormat, rate| OutputTuple {
            format,
            valid_bits: format.bits(),
            rate,
            channels: 2,
            channel_mask: None,
        };
        let tuples = vec![
            tuple(SampleFormat::S16, 176_400),
            tuple(SampleFormat::S24Packed, 176_400),
            tuple(SampleFormat::S32, 176_400),
            tuple(SampleFormat::S32, 352_800),
        ];
        let play = |dop| {
            *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
                tuples: tuples.clone(),
                dsd: Vec::new(),
                paced: false,
            }));
            let rendered = render_held(
                BackendAudioSettings {
                    bit_perfect: true,
                    dop,
                    fade_on_status_change: false,
                    ..BackendAudioSettings::default()
                },
                &path,
                None,
                None,
                expected.len(),
            );
            *super::audio::TEST_DIRECT_DEVICE.lock() = None;
            rendered
        };
        let layout = |caps: &gst::Caps| {
            let caps = caps.structure(0).unwrap();
            (
                caps.get::<String>("format").unwrap(),
                caps.get::<i32>("rate").unwrap(),
            )
        };
        let (caps, output, reported) = play(true);
        let carried = tuple(SampleFormat::S32, 176_400);
        assert_eq!(layout(&caps), ("S32LE".to_owned(), 176_400));
        if let Some(index) = output
            .iter()
            .zip(&expected)
            .position(|(out, dop)| out != dop)
        {
            panic!("DoP byte {index} is not the file's DSD");
        }
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { output, .. } if *output == HeldFormat::Dop { tuple: carried }
        )));

        // Without the converter's word for it, the output gets the DSD decoded.
        let (caps, _, reported) = play(false);
        assert_eq!(layout(&caps), ("S32LE".to_owned(), 352_800));
        assert!(reported.iter().any(|event| matches!(
            event,
            BackendEvent::DirectOutput { decoded, output, .. }
                if decoded.float && matches!(output, HeldFormat::Pcm { .. })
        )));
    }

    #[test]
    fn held_output_continues_gaplessly_only_in_the_same_tuple() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        // Longer than a player reads ahead as it starts. A file read to its end by then asks
        // for its next while uridecodebin3 still counts the file as unstarted, and the next's
        // URI replaces the file's instead of following it (GStreamer 1.28 and main).
        const FRAMES: usize = 32_000;
        // A ramp per file, so the order and every sample show at the output.
        let ramp = |offset: i32| (0..FRAMES).map(move |index| (offset + index as i32) as i16);
        let write = |name: &str, rate: u32, offset: i32| {
            let path = directory.path().join(name);
            write_silent_mono_wave(&path, FRAMES as u32);
            let mut wav = std::fs::read(&path).unwrap();
            wav[24..28].copy_from_slice(&rate.to_le_bytes());
            wav[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
            for (bytes, sample) in wav[44..].chunks_exact_mut(2).zip(ramp(offset)) {
                bytes.copy_from_slice(&sample.to_le_bytes());
            }
            std::fs::write(&path, wav).unwrap();
            ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str())
        };
        let first = write("first.wav", 8_000, 0);
        let same = write("same.wav", 8_000, 10_000);
        let faster = write("faster.wav", 16_000, 20_000);
        let tuple = |rate| OutputTuple {
            format: SampleFormat::S32,
            valid_bits: 32,
            rate,
            channels: 1,
            channel_mask: None,
        };
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![tuple(8_000), tuple(16_000)],
            dsd: Vec::new(),
            paced: false,
        }));
        let render =
            |next: &ResolvedStream| {
                let events = Arc::new(Mutex::new(EventMailbox::default()));
                let mut engine = GstEngine::new(Arc::clone(&events), None);
                engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                    bit_perfect: true,
                    fade_on_status_change: false,
                    ..BackendAudioSettings::default()
                }));
                engine.handle_command(BackendCommand::Start {
                    run: RunId::new(1),
                    current: first.clone().into(),
                    next: Some(PreparedNext::new(
                        RunId::new(2),
                        next.clone(),
                        NextTransition::GAPLESS,
                    )),
                    start_position_millis: 0,
                    playback_rate: 1.0,
                    skip_fade_millis: 0,
                    fade_in_millis: 0,
                });
                let (mut samples, mut rates, mut transitions) = (Vec::new(), Vec::new(), 0);
                let deadline = Instant::now() + Duration::from_secs(10);
                while samples.len() < 2 * FRAMES || transitions == 0 {
                    assert!(
                        Instant::now() < deadline,
                        "stopped at {} samples in {rates:?} after {transitions} transitions",
                        samples.len(),
                    );
                    engine.poll_bus();
                    engine.tick();
                    let drained = events.lock().drain();
                    for event in drained {
                        match event {
                            BackendEvent::Transitioned { .. } => transitions += 1,
                            BackendEvent::Ended { run } if run == RunId::new(1) => {
                                panic!("{run:?} ended")
                            }
                            BackendEvent::Error { error, .. } => panic!("{error:?}"),
                            _ => {}
                        }
                    }
                    let sink = engine
                        .active_pipeline()
                        .audio_output()
                        .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                    while let Some(sample) = sink
                        .as_ref()
                        .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                    {
                        let rate = super::direct::caps_layout(sample.caps().unwrap())
                            .unwrap()
                            .0;
                        if rates.last() != Some(&rate) {
                            rates.push(rate);
                        }
                        let map = sample.buffer().unwrap().map_readable().unwrap();
                        samples.extend(map.chunks_exact(4).map(|bytes| {
                            (i32::from_le_bytes(bytes.try_into().unwrap()) >> 16) as i16
                        }));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                engine.shutdown();
                (samples, rates, transitions)
            };

        // The output stays open after the second file, with silence.
        let played = |samples: &[i16], expected: &[i16]| {
            assert!(samples[expected.len()..].iter().all(|sample| *sample == 0));
            difference(&samples[..expected.len()], expected)
        };
        let (samples, rates, transitions) = render(&same);
        assert_eq!((rates, transitions), (vec![8_000], 1));
        let expected = ramp(0).chain(ramp(10_000)).collect::<Vec<i16>>();
        assert_eq!(
            played(&samples, &expected),
            None,
            "the same tuple continues without a lost sample"
        );
        // The output plays the first file out, then opens for the second one's tuple.
        let (samples, rates, transitions) = render(&faster);
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        assert_eq!((rates, transitions), (vec![8_000, 16_000], 1));
        let expected = ramp(0).chain(ramp(20_000)).collect::<Vec<i16>>();
        assert_eq!(
            played(&samples, &expected),
            None,
            "another tuple starts after a gap, unchanged"
        );
    }

    /// Plays `first` then `next` to a held test output that takes 32-bit mono at 8 and at
    /// 16 kHz, joined as `transition` plans. Returns what the output took, the rates it took
    /// it in, and how often one track went over into the next.
    fn play_held(
        first: &ResolvedStream,
        next: &ResolvedStream,
        transition: NextTransition,
    ) -> (Vec<i16>, Vec<u32>, Vec<(u64, bool)>) {
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let tuple = |rate| OutputTuple {
            format: SampleFormat::S32,
            valid_bits: 32,
            rate,
            channels: 1,
            channel_mask: None,
        };
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::new(TestDevice {
            tuples: vec![tuple(8_000), tuple(16_000)],
            dsd: Vec::new(),
            paced: true,
        }));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: first.clone().into(),
            next: Some(PreparedNext::new(RunId::new(2), next.clone(), transition)),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let (mut samples, mut rates, mut told) = (Vec::new(), Vec::new(), Vec::new());
        // The last stream's end is told as the output takes it; the output then plays it, and
        // stays open with silence after it.
        let (mut ended, mut silent) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(ended && silent) {
            assert!(
                Instant::now() < deadline,
                "stopped at {} samples in {rates:?}, told {told:?}",
                samples.len(),
            );
            engine.poll_bus();
            engine.tick();
            let drained = events.lock().drain();
            for event in drained {
                match event {
                    // Each run's verdict, as often as it changes.
                    BackendEvent::DirectOutput { run, mixed, .. } => {
                        if told.last() != Some(&(run.get(), mixed)) {
                            told.push((run.get(), mixed));
                        }
                    }
                    BackendEvent::Ended { run } if run == RunId::new(2) => ended = true,
                    BackendEvent::Ended { run } => panic!("{run:?} ended"),
                    BackendEvent::Error { error, .. } => panic!("{error:?}"),
                    _ => {}
                }
            }
            let sink = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
            while let Some(sample) = sink
                .as_ref()
                .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
            {
                let rate = super::direct::caps_layout(sample.caps().unwrap())
                    .unwrap()
                    .0;
                if rates.last() != Some(&rate) {
                    rates.push(rate);
                }
                let map = sample.buffer().unwrap().map_readable().unwrap();
                let block = map
                    .chunks_exact(4)
                    .map(|bytes| (i32::from_le_bytes(bytes.try_into().unwrap()) >> 16) as i16)
                    .collect::<Vec<_>>();
                silent = ended && block.iter().all(|sample| *sample == 0);
                if !silent {
                    samples.extend(block);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.shutdown();
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        // Silence the output played before the block that held only silence.
        while samples.last() == Some(&0) {
            samples.pop();
        }
        (samples, rates, told)
    }

    /// A held output plays two tracks of one format over each other: each track's samples
    /// as the file has them while it plays alone, and more than either where they overlap.
    #[test]
    fn a_held_output_overlaps_two_tracks_of_one_format() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        let directory = tempfile::tempdir().unwrap();
        let first = wave_of(directory.path(), "first.wav", &[8_192; 24_000]);
        let second = wave_of(directory.path(), "second.wav", &[4_096; 24_000]);
        let (samples, rates, told) = play_held(&first, &second, NextTransition::crossfade(500));
        assert_eq!(rates, vec![8_000]);
        // The second track is mixed while the first plays under it, then plays as it is.
        assert_eq!(told, vec![(1, false), (2, true), (2, false)]);
        let from = samples.iter().position(|sample| *sample != 8_192).unwrap();
        let to = samples.iter().rposition(|sample| *sample != 4_096).unwrap();
        assert!(
            (20_000..21_000).contains(&from) && (3_000..=4_000).contains(&(to - from)),
            "the overlap runs from {from} to {to}"
        );
        assert!(
            samples.len().abs_diff(48_000 - (to + 1 - from)) <= 2,
            "{} samples around an overlap from {from} to {to}",
            samples.len()
        );
        let loudest = samples[from..=to].iter().copied().max().unwrap();
        assert!(loudest > 8_192, "the overlap is no sum: {loudest}");
    }

    /// Turning bit-perfect off gives the held output back, though the player the first track
    /// of an overlap played on is the one that no longer plays.
    #[test]
    fn a_held_output_goes_back_after_an_overlap_when_bit_perfect_ends() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        use super::direct::TestDevice;
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let first = wave_of(directory.path(), "first.wav", &[8_192; 24_000]);
        let second = wave_of(directory.path(), "second.wav", &[4_096; 24_000]);
        let device: Arc<dyn super::direct::DirectDevice> = Arc::new(TestDevice {
            tuples: vec![OutputTuple {
                format: SampleFormat::S32,
                valid_bits: 32,
                rate: 8_000,
                channels: 1,
                channel_mask: None,
            }],
            dsd: Vec::new(),
            paced: true,
        });
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::clone(&device));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let held = BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        };
        engine.handle_command(BackendCommand::ConfigureAudio(held.clone()));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: first.into(),
            next: Some(PreparedNext::new(
                RunId::new(2),
                second,
                NextTransition::crossfade(500),
            )),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let mut told = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while told.last() != Some(&(2, false)) {
            assert!(Instant::now() < deadline, "no overlap, told {told:?}");
            engine.poll_bus();
            engine.tick();
            for event in events.lock().drain() {
                match event {
                    BackendEvent::DirectOutput { run, mixed, .. } => {
                        if told.last() != Some(&(run.get(), mixed)) {
                            told.push((run.get(), mixed));
                        }
                    }
                    BackendEvent::Error { error, .. } => panic!("{error:?}"),
                    _ => {}
                }
            }
            if let Some(sink) = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
            {
                while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(told, vec![(1, false), (2, true), (2, false)]);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: false,
            audio_output: Some("appsink".to_string()),
            ..held
        }));
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        assert_eq!(
            Arc::strong_count(&device),
            1,
            "the held output is still held"
        );
        engine.shutdown();
    }

    /// Plays `stream` to `device` held, pauses once `before` bytes reached it, gives the output
    /// back while the run waits, and plays on. Returns the bytes the output took before the
    /// release and after it.
    /// The output stays open after the run, with silence of `silence` bytes: what it took
    /// after the release ends where that begins, at a frame of `frame` bytes. A mixed block
    /// can hold the run's end and the silence's start.
    fn pause_release_play(
        stream: ResolvedStream,
        device: super::direct::TestDevice,
        before: usize,
        silence: u8,
        frame: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        ensure_gstreamer_initialized().unwrap();
        let device: Arc<dyn super::direct::DirectDevice> = Arc::new(device);
        *super::audio::TEST_DIRECT_DEVICE.lock() = Some(Arc::clone(&device));
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            bit_perfect: true,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        let run = RunId::new(1);
        engine.handle_command(BackendCommand::Start {
            run,
            current: stream.into(),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        // Runs the engine until `done` says so, taking what reaches the output into `taken`.
        let run_until =
            |engine: &mut GstEngine,
             taken: &mut Vec<u8>,
             what: &str,
             done: &mut dyn FnMut(&BackendEvent, usize) -> bool| {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    assert!(Instant::now() < deadline, "{what}: {} bytes", taken.len());
                    engine.poll_bus();
                    engine.tick();
                    let mut finished = false;
                    for event in events.lock().drain() {
                        if let BackendEvent::Error { error, .. } = &event {
                            panic!("{what}: {error:?}");
                        }
                        finished |= done(&event, taken.len());
                    }
                    let sink = engine
                        .active_pipeline()
                        .audio_output()
                        .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                    while let Some(sample) = sink
                        .as_ref()
                        .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                    {
                        let map = sample.buffer().unwrap().map_readable().unwrap();
                        taken.extend_from_slice(&map);
                    }
                    if finished || done(&BackendEvent::OutputReturned, taken.len()) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
        let (mut first, mut then) = (Vec::new(), Vec::new());
        run_until(&mut engine, &mut first, "playing", &mut |_, taken| {
            taken >= before
        });
        engine.handle_command(BackendCommand::Pause { run });
        run_until(&mut engine, &mut first, "pausing", &mut |event, _| {
            matches!(
                event,
                BackendEvent::State {
                    state: BackendState::Paused,
                    ..
                }
            )
        });
        // What reached the output while it paused.
        let paused_at = Instant::now() + Duration::from_millis(200);
        run_until(&mut engine, &mut first, "paused", &mut |_, _| {
            Instant::now() >= paused_at
        });

        engine.handle_command(BackendCommand::Release);
        engine.poll_bus();
        engine.tick();
        // Only the test and its stand-in for the system hold the output now.
        assert_eq!(Arc::strong_count(&device), 2, "the output is still held");
        assert!(
            engine.active_pipeline().has_session(),
            "the waiting run left its player"
        );

        engine.handle_command(BackendCommand::Play { run });
        assert!(
            Arc::strong_count(&device) > 2,
            "the output is not held again"
        );
        run_until(
            &mut engine,
            &mut then,
            "playing on",
            &mut |event, _| matches!(event, BackendEvent::Ended { run: ended } if *ended == run),
        );
        // The run's end is told as the output takes it: the output plays it out, then silence.
        let deadline = Instant::now() + Duration::from_secs(10);
        'silence: loop {
            assert!(Instant::now() < deadline, "no silence after the run");
            engine.poll_bus();
            engine.tick();
            let sink = engine
                .active_pipeline()
                .audio_output()
                .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
            while let Some(sample) = sink
                .as_ref()
                .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
            {
                let map = sample.buffer().unwrap().map_readable().unwrap();
                if map.iter().all(|byte| *byte == silence) {
                    break 'silence;
                }
                then.extend_from_slice(&map);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        while then
            .rchunks_exact(frame)
            .next()
            .is_some_and(|last| last.iter().all(|byte| *byte == silence))
        {
            then.truncate(then.len() - frame);
        }
        engine.shutdown();
        *super::audio::TEST_DIRECT_DEVICE.lock() = None;
        (first, then)
    }

    /// Where what the output took after a release rejoins `expected`, which it plays out, and
    /// how far that is back from where it was before the release.
    fn rejoined<T: PartialEq + Copy + std::fmt::Debug>(
        first: &[T],
        then: &[T],
        expected: &[T],
    ) -> usize {
        assert_eq!(difference(first, &expected[..first.len()]), None);
        let rejoins = expected.len().checked_sub(then.len()).unwrap_or_else(|| {
            panic!(
                "{} taken after the release of {}",
                then.len(),
                expected.len()
            )
        });
        assert_eq!(difference(then, &expected[rejoins..]), None);
        assert!(
            rejoins <= first.len(),
            "{} skipped over the release",
            rejoins - first.len()
        );
        first.len() - rejoins
    }

    /// A paused run gives a held output back and keeps its player: playing on holds the output
    /// again and goes on from what it played, without loading the run again.
    #[test]
    fn a_paused_run_gives_its_held_output_back_and_plays_on() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        let directory = tempfile::tempdir().unwrap();
        let ramp = (0..24_000).map(|i| i as i16).collect::<Vec<_>>();
        let stream = wave_of(directory.path(), "ramp.wav", &ramp);
        let (first, then) = pause_release_play(
            stream,
            super::direct::TestDevice {
                tuples: vec![OutputTuple {
                    format: SampleFormat::S32,
                    valid_bits: 32,
                    rate: 8_000,
                    channels: 1,
                    channel_mask: None,
                }],
                dsd: Vec::new(),
                paced: true,
            },
            4 * 8_000,
            0,
            4,
        );
        let samples = |bytes: &[u8]| {
            bytes
                .chunks_exact(4)
                .map(|bytes| (i32::from_le_bytes(bytes.try_into().unwrap()) >> 16) as i16)
                .collect::<Vec<_>>()
        };
        let again = rejoined(&samples(&first), &samples(&then), &ramp);
        // What reached the output and wasn't heard yet plays again: no more than it holds.
        assert!(again <= 800, "{again} samples played again");
    }

    /// DSD that passes to a held output undecoded keeps its player while the output goes back,
    /// and its sink is made again as the run plays on.
    #[test]
    fn a_paused_dsd_run_gives_its_held_output_back_and_plays_on() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        let directory = tempfile::tempdir().unwrap();
        let frames = (0..2 * 86 * 4096_u32)
            .map(|i| (i * 31 % 251) as u8)
            .collect::<Vec<_>>();
        let path = directory.path().join("noise.dff");
        write_dff(&path, &frames);
        let (first, then) = pause_release_play(
            ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str()),
            super::direct::TestDevice {
                tuples: vec![OutputTuple {
                    format: SampleFormat::S32,
                    valid_bits: 32,
                    rate: 352_800,
                    channels: 2,
                    channel_mask: None,
                }],
                dsd: vec![DsdTuple {
                    rate: 2_822_400,
                    channels: 2,
                }],
                paced: true,
            },
            frames.len() / 3,
            audio_processing::DSD_SILENCE,
            2,
        );
        let again = rejoined(&first, &then, &frames);
        // A tenth of a second at most.
        assert!(again <= 70_560, "{again} bytes played again");
    }

    /// A held output converts no track to make an overlap: a track in another format than
    /// the one that plays follows it whole, after the output played the first one out.
    #[test]
    fn a_held_output_does_not_overlap_two_formats() {
        let _device = super::audio::TEST_DIRECT_DEVICE_USE.lock();
        let directory = tempfile::tempdir().unwrap();
        let first = wave_of(directory.path(), "first.wav", &[8_192; 24_000]);
        let second = {
            let stream = wave_of(directory.path(), "second.wav", &[4_096; 24_000]);
            let path = directory.path().join("second.wav");
            let mut wav = std::fs::read(&path).unwrap();
            wav[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
            wav[28..32].copy_from_slice(&32_000_u32.to_le_bytes());
            std::fs::write(&path, wav).unwrap();
            stream
        };
        let (samples, rates, told) = play_held(&first, &second, NextTransition::crossfade(500));
        assert_eq!(rates, vec![8_000, 16_000]);
        assert_eq!(told, vec![(1, false), (2, false)]);
        let expected = [[8_192_i16; 24_000], [4_096; 24_000]].concat();
        assert_eq!(difference(&samples, &expected), None);
    }

    /// A file queued behind one of another rate on a shared output: the output plays the
    /// first out and goes on in the second one's rate, and no sample of either is lost.
    #[test]
    fn a_queued_file_of_another_rate_plays_whole() {
        let directory = tempfile::tempdir().unwrap();
        let ramp = |offset: i16| (0..4_000).map(|index| offset + index).collect::<Vec<i16>>();
        let (first, second) = (ramp(0), ramp(10_000));
        let faster = {
            let stream = wave_of(directory.path(), "second.wav", &second);
            let path = directory.path().join("second.wav");
            let mut wav = std::fs::read(&path).unwrap();
            wav[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
            wav[28..32].copy_from_slice(&32_000_u32.to_le_bytes());
            std::fs::write(&path, wav).unwrap();
            stream
        };
        let mut rendering = Rendering::new();
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &first),
            Some(PreparedNext::new(
                RunId::new(2),
                faster,
                NextTransition::GAPLESS,
            )),
        );
        rendering.run("the two rates", |rendering| rendering.ended(2));
        assert!(rendering.transitioned(2));
        // The test output takes one rate: the second file reaches it resampled to half its
        // frames, still the ramp it is from its first block to its last.
        assert_eq!(
            difference(&rendering.samples[..4_000], &level(&first)),
            None
        );
        let rest = &rendering.samples[4_000..];
        assert_eq!(rest.len(), 2_000);
        let astray = (64..1_936).find(|index| {
            let expected = (10_000 + 2 * *index as i32) as f32 / 32_768.0;
            (rest[*index] - expected).abs() > 0.002
        });
        assert_eq!(astray, None, "the second file is not whole");
    }

    /// A shared output converts no track to make an overlap either: a crossfade into a track
    /// of another rate plays the first whole, then the second whole in its own rate, so the
    /// second never keeps the first one's format.
    #[test]
    fn a_shared_output_does_not_overlap_two_formats() {
        let directory = tempfile::tempdir().unwrap();
        let first = [8_192_i16; 24_000];
        let faster = {
            let stream = wave_of(directory.path(), "second.wav", &[4_096; 24_000]);
            let path = directory.path().join("second.wav");
            let mut wav = std::fs::read(&path).unwrap();
            wav[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
            wav[28..32].copy_from_slice(&32_000_u32.to_le_bytes());
            std::fs::write(&path, wav).unwrap();
            stream
        };
        let mut rendering = Rendering::new();
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &first),
            Some(PreparedNext::new(
                RunId::new(2),
                faster,
                NextTransition::crossfade(500),
            )),
        );
        rendering.run("a crossfade into another rate", |rendering| {
            rendering.ended(2)
        });
        assert!(rendering.transitioned(2));
        assert_eq!(
            difference(&rendering.samples[..24_000], &level(&first)),
            None
        );
        // The test output takes one rate: the second reaches it at half its frames.
        let rest = &rendering.samples[24_000..];
        assert_eq!(rest.len(), 12_000);
        let astray = (64..11_936).find(|index| (rest[*index] - 0.125).abs() > 0.002);
        assert_eq!(astray, None, "the second file is not whole");
    }

    #[test]
    fn fresh_playback_outputs_the_selected_gain_and_mute() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("initial-volume.wav");
        write_silent_wave(&path);
        let mut wav = std::fs::read(&path).unwrap();
        for bytes in wav[44..].chunks_exact_mut(2) {
            bytes.copy_from_slice(&8192_i16.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");

        for (volume_scale, muted, expected_gain) in [
            (VolumeScale::Perceptual, false, 0.056_234_132_519_034_91),
            (VolumeScale::Linear, false, 0.5),
            (VolumeScale::Perceptual, true, 0.056_234_132_519_034_91),
        ] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(events, None);
            let settings = BackendAudioSettings {
                volume: 0.5,
                volume_scale,
                muted,
                audio_output: Some("appsink".to_string()),
                ..BackendAudioSettings::default()
            };
            engine.shared.lock().settings = settings;

            engine
                .play_prepared(
                    PreparedRun {
                        run: RunId::new(1),
                        stream: ResolvedStream::new(uri.as_str()).into(),
                    },
                    None,
                    0,
                    Duration::ZERO,
                    Duration::ZERO,
                )
                .expect("start fresh playback");

            let sink = engine
                .primary
                .audio_output()
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let sample = loop {
                engine.poll_bus();
                engine.tick();
                if let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    break sample;
                }
                assert!(Instant::now() < deadline, "no audio output after startup");
                std::thread::sleep(Duration::from_millis(1));
            };
            let map = sample.buffer().unwrap().map_readable().unwrap();
            let expected = if muted { 0.0 } else { 0.25 * expected_gain };
            assert!(!map.is_empty());
            for bytes in map.as_slice().chunks_exact(4) {
                let actual = f32::from_le_bytes(bytes.try_into().unwrap());
                assert!(
                    (f64::from(actual) - expected).abs() < 0.0001,
                    "first audio sample {actual}, expected {expected}"
                );
            }
            engine.shutdown();
        }
    }

    #[test]
    fn startup_seek_waits_for_preroll_before_playing() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("startup-seek.wav");
        write_long_silent_wave(&path);
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.shared.lock().settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };

        engine
            .play_prepared(
                PreparedRun {
                    run: RunId::new(1),
                    stream: ResolvedStream::new(uri.as_str()).into(),
                },
                None,
                5_000,
                Duration::ZERO,
                Duration::ZERO,
            )
            .expect("start playback with a saved position");
        assert!(engine.primary.has_or_targets_state(gst::State::Paused));
        assert!(events.lock().drain().iter().any(|event| matches!(
            event,
            BackendEvent::State {
                state: BackendState::Buffering,
                ..
            }
        )));
        assert_eq!(engine.seek.queued, Some(5_000));
        engine
            .primary
            .audio_output()
            .unwrap()
            .set_property("sync", true);
        engine.push_position(5_000);
        assert!(!engine.primary.is_playing());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !engine.primary.is_playing() && Instant::now() < deadline {
            engine.poll_bus();
            engine.tick();
            thread::sleep(Duration::from_millis(10));
        }
        engine.poll_bus();
        assert!(engine.primary.is_playing());
        assert!(events.lock().drain().iter().any(|event| matches!(
            event,
            BackendEvent::State {
                state: BackendState::Playing,
                ..
            }
        )));
        assert!(engine.primary.position().unwrap().mseconds() >= 5_000);
        engine.shutdown();
    }

    #[test]
    fn visualizer_enablement_resets_the_current_run() {
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let run = RunId::new(1);
        {
            let mut shared = engine.shared.lock();
            shared.current = Some(PreparedRun {
                run,
                stream: ResolvedStream::new("file:///music/current.flac").into(),
            });
            shared.set_pipeline_id(Slot::Primary, Some(PipelineId(7)));
        }

        engine
            .set_visualizer_enabled(true)
            .expect("enable visualizer");

        assert!(engine.shared.lock().visualizer_enabled);
        assert!(matches!(
            events.lock().drain().as_slice(),
            [BackendEvent::Visualizer {
                run: emitted_run,
                levels,
            }] if *emitted_run == run && levels.is_empty()
        ));
    }

    #[test]
    fn seeks_wait_for_the_running_seek_and_keep_only_the_latest_target() {
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(events, None);
        engine.shared.lock().current = Some(PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new("file:///music/current.flac").into(),
        });
        engine.desired_playing = true;
        engine.session_prerolled = true;
        engine.seek.in_flight = Some(1_000);

        engine.start_seek(2_000).unwrap();
        engine.start_seek(3_000).unwrap();
        assert_eq!(engine.seek.queued, Some(3_000));
        // Repeating the running target, as repeated lyric taps do, drops the queued one.
        engine.start_seek(1_000).unwrap();
        assert_eq!(engine.seek.queued, None);
        assert_eq!(engine.seek.in_flight, Some(1_000));
    }

    #[test]
    fn device_change_restores_playback_from_a_physically_paused_output() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("audio-device-change.wav");
        write_long_silent_wave(&path);
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let current = PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new(uri.as_str()).into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let pipeline_id = engine
            .start_pipeline(
                Slot::Primary,
                &current,
                &settings,
                settings.volume,
                settings.muted,
                DEFAULT_PLAYBACK_RATE,
                gst::State::Paused,
                None,
                Join::Now,
            )
            .expect("start paused output");
        {
            let mut shared = engine.shared.lock();
            shared.settings = settings.clone();
            shared.current = Some(current);
            shared.set_pipeline_id(Slot::Primary, Some(pipeline_id));
        }
        engine.desired_playing = true;

        let mut changed = settings;
        changed.audio_output = Some("appsink".to_string());
        engine.handle_command(BackendCommand::ConfigureAudio(changed));

        let applied = events.lock().drain();
        assert!(engine.desired_playing);
        assert_eq!(
            engine.primary.audio_output_factory().as_deref(),
            Some("appsink")
        );
        engine.handle_state_changed(BackendState::Playing);

        let resumed_events = events.lock().drain();
        assert!(
            resumed_events.iter().any(|event| matches!(
                event,
                BackendEvent::State {
                    run,
                    state: BackendState::Playing,
                } if *run == RunId::new(1)
            )),
            "audio configuration events: {applied:?}; resume events: {resumed_events:?}"
        );
        engine.shutdown();
    }

    #[test]
    fn an_unavailable_device_selection_stands_and_stops_what_plays() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("unavailable-audio-device.wav");
        write_long_silent_wave(&path);
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let current = PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new(uri.as_str()).into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let pipeline_id = engine
            .start_pipeline(
                Slot::Primary,
                &current,
                &settings,
                settings.volume,
                settings.muted,
                DEFAULT_PLAYBACK_RATE,
                gst::State::Paused,
                None,
                Join::Now,
            )
            .expect("start paused output");
        {
            let mut shared = engine.shared.lock();
            shared.settings = settings.clone();
            shared.current = Some(current);
            shared.set_pipeline_id(Slot::Primary, Some(pipeline_id));
        }
        engine.desired_playing = true;

        let mut changed = settings;
        changed.audio_output = Some("gst-device:unavailable".to_string());
        engine.handle_command(BackendCommand::ConfigureAudio(changed));

        assert!(!engine.desired_playing);
        assert!(!engine.primary.has_session());
        assert_eq!(
            engine.shared.lock().settings.audio_output.as_deref(),
            Some("gst-device:unavailable")
        );
        assert!(events.lock().drain().iter().any(|event| matches!(
            event,
            BackendEvent::Error { run, error }
                if *run == RunId::new(1) && error.kind() == FailureKind::Output
        )));
        engine.shutdown();
    }

    #[test]
    fn preserve_pitch_change_at_normal_speed_preserves_the_current_pipeline() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("preserve-pitch-change.wav");
        write_long_silent_wave(&path);
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(events, None);
        let current = PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new(uri.as_str()).into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            preserve_pitch: true,
            ..BackendAudioSettings::default()
        };
        let pipeline_id = engine
            .start_pipeline(
                Slot::Primary,
                &current,
                &settings,
                settings.volume,
                settings.muted,
                DEFAULT_PLAYBACK_RATE,
                gst::State::Paused,
                None,
                Join::Now,
            )
            .expect("start paused output");
        {
            let mut shared = engine.shared.lock();
            shared.settings = settings.clone();
            shared.current = Some(current);
            shared.set_pipeline_id(Slot::Primary, Some(pipeline_id));
        }

        let mut changed = settings;
        changed.preserve_pitch = false;
        engine.handle_command(BackendCommand::ConfigureAudio(changed));

        let shared = engine.shared.lock();
        assert!(!shared.settings.preserve_pitch);
        assert_eq!(shared.pipeline_id(Slot::Primary), Some(pipeline_id));
        drop(shared);
        engine.shutdown();
    }

    #[test]
    fn unconfirmed_gapless_activation_keeps_the_old_run_until_playing() {
        for result in [
            gst::StateChangeSuccess::Async,
            gst::StateChangeSuccess::NoPreroll,
        ] {
            let mut fixture = HandoffFixture::separate(NextTransition::GAPLESS);
            assert!(fixture.engine.begin_incoming_handoff(
                Slot::Secondary,
                INCOMING_PIPELINE,
                result,
            ));

            assert_eq!(fixture.current_run(), Some(fixture.old_run));
            assert!(fixture.engine.incoming().is_none());
            assert!(matches!(
                fixture.engine.activating(),
                Some(PendingHandoff {
                    incoming,
                    from: Slot::Primary,
                    old_run,
                }) if incoming.id == INCOMING_PIPELINE
                    && incoming.item.run == fixture.next_run
                    && *old_run == fixture.old_run
            ));
            assert!(fixture.drain().is_empty());
        }
    }

    #[test]
    fn matching_playing_confirmation_commits_gapless_handoff_once() {
        let mut fixture = HandoffFixture::separate(NextTransition::GAPLESS);
        fixture.begin_separate();

        assert!(
            fixture
                .engine
                .confirm_handoff(Slot::Secondary, INCOMING_PIPELINE)
        );
        assert!(
            !fixture
                .engine
                .confirm_handoff(Slot::Secondary, INCOMING_PIPELINE)
        );

        let shared = fixture.engine.shared.lock();
        assert_eq!(
            shared.current.as_ref().map(|item| item.run),
            Some(fixture.next_run)
        );
        assert_eq!(shared.active, Slot::Secondary);
        drop(shared);
        assert!(matches!(fixture.engine.transition, Transition::None));
        assert_eq!(
            fixture
                .drain()
                .into_iter()
                .filter(|event| matches!(event, BackendEvent::Transitioned { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn crossfade_overlap_starts_only_after_the_incoming_pipeline_is_playing() {
        let mut fixture = HandoffFixture::separate(NextTransition::crossfade(5_000));
        fixture.begin_separate();
        assert!(fixture.engine.overlap().is_none());
        assert!(fixture.drain().is_empty());

        assert!(
            fixture
                .engine
                .confirm_handoff(Slot::Secondary, INCOMING_PIPELINE)
        );

        assert_eq!(
            fixture.engine.overlap(),
            Some((Slot::Primary, fixture.old_run))
        );
        let shared = fixture.engine.shared.lock();
        assert_eq!(shared.active, Slot::Secondary);
        assert_eq!(
            shared.current.as_ref().map(|item| item.run),
            Some(fixture.next_run)
        );
        drop(shared);
        assert!(fixture.drain().iter().any(|event| matches!(
            event,
            BackendEvent::Transitioned {
                old_run: transitioned_old,
                new_run: transitioned_new,
            } if *transitioned_old == fixture.old_run
                && *transitioned_new == fixture.next_run
        )));
    }

    #[test]
    fn failed_asynchronous_gapless_activation_falls_back_after_the_old_run_ends() {
        let mut fixture = HandoffFixture::separate(NextTransition::GAPLESS);
        fixture.begin_separate();

        fixture.engine.fail_handoff(
            Slot::Secondary,
            INCOMING_PIPELINE,
            "incoming activation failed".into(),
        );

        let shared = fixture.engine.shared.lock();
        assert!(shared.current.is_none());
        assert!(shared.next.is_none());
        drop(shared);
        assert!(matches!(
            fixture.drain().as_slice(),
            [
                BackendEvent::NextPreparationFailed {
                    current_run,
                    next_run: failed_next,
                    ..
                },
                BackendEvent::Ended { run: ended_run }
            ] if *current_run == fixture.old_run
                && *failed_next == fixture.next_run
                && *ended_run == fixture.old_run
        ));
    }

    #[test]
    fn volume_scale_change_preserves_an_unconfirmed_handoff() {
        let mut fixture = HandoffFixture::separate(NextTransition::crossfade(5_000));
        fixture.begin_separate();

        fixture
            .engine
            .handle_command(BackendCommand::SetOutputVolume {
                volume: 0.5,
                volume_scale: VolumeScale::Perceptual,
                muted: false,
            });

        assert!(fixture.engine.activating().is_some());
        let (gain, muted) = fixture.engine.output_gain_state();
        assert!((gain - VolumeScale::Perceptual.gain(0.5)).abs() < f64::EPSILON);
        assert!(!muted);
        assert!(
            !fixture
                .drain()
                .iter()
                .any(|event| matches!(event, BackendEvent::Ended { .. }))
        );
    }

    #[test]
    fn pause_cancels_an_unconfirmed_crossfade_and_late_playing_cannot_commit_it() {
        let mut fixture = HandoffFixture::separate(NextTransition::crossfade(5_000));
        fixture.begin_separate();

        fixture.engine.handle_command(BackendCommand::Pause {
            run: fixture.old_run,
        });

        assert!(matches!(fixture.engine.transition, Transition::None));
        assert!(
            !fixture
                .engine
                .confirm_handoff(Slot::Secondary, INCOMING_PIPELINE)
        );
        assert_eq!(fixture.current_run(), Some(fixture.old_run));
        assert!(fixture.drain().iter().all(|event| !matches!(
            event,
            BackendEvent::Transitioned { .. } | BackendEvent::Ended { .. }
        )));
    }

    #[test]
    fn another_plan_for_the_same_stream_keeps_the_player_that_holds_it_ready() {
        ensure_gstreamer_initialized().unwrap();
        let mut fixture = HandoffFixture::separate(NextTransition::crossfade(5_000));
        let mut next = fixture
            .engine
            .incoming()
            .expect("the waiting player")
            .item
            .clone();
        let replan = |fixture: &mut HandoffFixture, next: &PreparedNext| {
            let _ = fixture.engine.handle_command(BackendCommand::PrepareNext {
                current_run: fixture.old_run,
                next: Some(next.clone()),
            });
        };
        // A longer overlap that ends the stream earlier, as a dragged crossfade setting sends.
        next.transition = NextTransition {
            out_end_millis: Some(170_000),
            ..NextTransition::crossfade(9_000)
        };
        replan(&mut fixture, &next);
        let incoming = fixture.engine.incoming().expect("the waiting player");
        assert_eq!(
            (incoming.id, incoming.item.transition),
            (INCOMING_PIPELINE, next.transition)
        );
        assert_eq!(fixture.engine.shared.lock().next.as_ref(), Some(&next));

        // A plan that starts the stream elsewhere is one the player was not built for.
        next.transition.in_start_millis = 400;
        replan(&mut fixture, &next);
        let kept =
            (fixture.engine.incoming()).is_some_and(|incoming| incoming.id == INCOMING_PIPELINE);
        assert!(!kept);
    }

    #[test]
    fn late_backend_states_after_pause_cannot_authorize_a_transition() {
        for late_state in [BackendState::Buffering, BackendState::Playing] {
            let mut crossfade = HandoffFixture::separate(NextTransition::crossfade(5_000));
            crossfade.engine.handle_command(BackendCommand::Pause {
                run: crossfade.old_run,
            });
            crossfade.engine.handle_state_changed(late_state);
            crossfade.engine.maybe_start_crossfade();

            assert!(crossfade.engine.incoming().is_some());

            let mut gapless = HandoffFixture::separate(NextTransition::GAPLESS);
            gapless.engine.handle_command(BackendCommand::Pause {
                run: gapless.old_run,
            });
            gapless.engine.handle_state_changed(late_state);
            gapless.engine.handle_end(Slot::Primary);

            assert_eq!(gapless.current_run(), None);
            assert!(gapless.engine.activating().is_none());
            assert!(gapless.drain().iter().all(|event| !matches!(
                event,
                BackendEvent::Transitioned { .. } | BackendEvent::NextPreparationFailed { .. }
            )));
        }
    }

    #[test]
    fn pause_intent_survives_handoff_audio_reconfiguration_and_late_playing_state() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("playback fixture directory");
        let path = directory.path().join("pause-fade.wav");
        write_silent_wave(&path);
        let uri = gst::glib::filename_to_uri(&path, None).expect("playback fixture URI");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let old_run = RunId::new(1);
        let new_run = RunId::new(2);
        let current = PreparedRun {
            run: old_run,
            stream: ResolvedStream::new(uri.as_str()).into(),
        };
        let next = PreparedNext::new(
            new_run,
            ResolvedStream::new(uri.as_str()),
            NextTransition::GAPLESS,
        );
        let mut settings = BackendAudioSettings::default();
        settings.audio_output = Some("fakesink".to_string());
        let pipeline_id = engine
            .start_pipeline(
                Slot::Primary,
                &current,
                &settings,
                settings.volume,
                settings.muted,
                DEFAULT_PLAYBACK_RATE,
                gst::State::Paused,
                None,
                Join::Now,
            )
            .expect("start inert GStreamer session");
        {
            let mut shared = engine.shared.lock();
            shared.settings = settings.clone();
            shared.current = Some(current);
            engine.primary.gapless().unwrap().lock().pending = Some(next);
            shared.active = Slot::Primary;
            shared.set_pipeline_id(Slot::Primary, Some(pipeline_id));
        }
        engine.desired_playing = true;

        engine.handle_command(BackendCommand::Pause { run: old_run });
        let original_fade = engine.status_fade.expect("pause fade");
        engine.handle_stream_start();
        assert_eq!(engine.timing_run_id(), Some(new_run));

        engine.handle_command(BackendCommand::Pause { run: new_run });

        let preserved_fade = engine.status_fade.expect("preserved pause fade");
        assert_eq!(preserved_fade.slot, original_fade.slot);
        assert_eq!(preserved_fade.target, StatusFadeTarget::Pause);

        events.lock().drain();
        let mut unavailable_settings = settings.clone();
        unavailable_settings.audio_output = Some("rufin-test-missing-output".to_string());
        engine.handle_command(BackendCommand::ConfigureAudio(unavailable_settings));
        assert!(!engine.desired_playing);
        assert!(engine.status_fade.is_none());
        let failed_events = events.lock().drain();
        let paused = failed_events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    BackendEvent::State {
                        run,
                        state: BackendState::Paused,
                    } if *run == new_run
                )
            })
            .expect("paused acknowledgement before reconfiguration");
        let error = failed_events
            .iter()
            .position(|event| matches!(event, BackendEvent::OperationFailed { run: Some(run), .. } if *run == new_run))
            .expect("audio reconfiguration error");
        assert!(paused < error);

        let mut configured_settings = settings;
        configured_settings.fade_on_status_change = false;
        engine.handle_command(BackendCommand::ConfigureAudio(configured_settings));
        assert!(!engine.desired_playing);
        assert!(engine.status_fade.is_none());
        assert!(events.lock().drain().iter().any(|event| matches!(
            event,
            BackendEvent::State {
                run,
                state: BackendState::Paused,
            } if *run == new_run
        )));

        engine.handle_command(BackendCommand::Play { run: new_run });
        assert!(engine.desired_playing);
        assert!(engine.status_fade.is_none());
        engine.handle_command(BackendCommand::Pause { run: new_run });
        assert!(!engine.desired_playing);

        engine.handle_state_changed(BackendState::Playing);
        engine.start_seek(0).expect("seek while paused");
        assert!(!engine.session_prerolled && !engine.awaiting_playing);
        assert!(!engine.desired_playing);
        engine.shutdown();
    }

    fn write_silent_wave(path: &std::path::Path) {
        write_silent_mono_wave(path, 800);
    }

    #[test]
    fn repeats_and_cue_windows_preserve_samples_on_one_pipeline() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("segments.wav");
        write_silent_mono_wave(&path, 16_000);
        let source = (0..16_000)
            .map(|i| ((i % 1000) as i16 - 500) * 16)
            .collect::<Vec<_>>();
        let mut wav = std::fs::read(&path).unwrap();
        for (sample, bytes) in source.iter().zip(wav[44..].chunks_exact_mut(2)) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        for (first, second) in [
            (None, None),
            (Some((250, 750)), Some((250, 750))),
            (Some((250, 750)), Some((750, 1250))),
        ] {
            let stream = |window: Option<(u64, u64)>| {
                let stream = ResolvedStream::new(uri.as_str());
                window.map_or(stream.clone(), |(start, end)| {
                    stream.with_window(start, end)
                })
            };
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(1),
                current: stream(first).into(),
                next: Some(PreparedNext::new(
                    RunId::new(2),
                    stream(second),
                    NextTransition::GAPLESS,
                )),
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let sink = engine
                .active_pipeline()
                .audio_output()
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let mut samples = Vec::new();
            let mut transitions = 0;
            let mut ended = false;
            let deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < deadline && !ended {
                engine.poll_bus();
                engine.tick();
                while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    let map = sample.buffer().unwrap().map_readable().unwrap();
                    samples.extend(
                        map.as_slice()
                            .chunks_exact(4)
                            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                    );
                }
                for event in events.lock().drain() {
                    match event {
                        BackendEvent::Transitioned { old_run, new_run } => {
                            assert_eq!((old_run, new_run), (RunId::new(1), RunId::new(2)));
                            transitions += 1;
                            assert!(!engine.secondary.has_session());
                        }
                        BackendEvent::Ended { run } => {
                            assert_eq!(run, RunId::new(2));
                            ended = true;
                        }
                        BackendEvent::Error { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.shutdown();
            assert!(ended, "no EOS for {first:?} -> {second:?}");
            assert_eq!(transitions, 1);
            let expected = [first, second]
                .into_iter()
                .flat_map(|window| {
                    let (start, end) = window.unwrap_or((0, 2000));
                    source[start as usize * 8..end as usize * 8]
                        .iter()
                        .map(|sample| f32::from(*sample) / 32768.0)
                })
                .collect::<Vec<_>>();
            assert_eq!(
                samples.len(),
                expected.len(),
                "sample count for {first:?} -> {second:?}"
            );
            assert!(
                samples
                    .iter()
                    .zip(&expected)
                    .all(|(actual, expected)| (actual - expected).abs() < 0.00001),
                "samples changed at {first:?} -> {second:?}"
            );
        }
    }

    #[test]
    fn accepted_compressed_audio_reaches_the_output_undecoded_and_switches_at_format_changes() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let wave = directory.path().join("decoded.wav");
        write_silent_mono_wave(&wave, 4_000);
        let wave = ResolvedStream::new(gst::glib::filename_to_uri(&wave, None).unwrap().as_str());
        let fixture = |name: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name);
            ResolvedStream::new(gst::glib::filename_to_uri(path, None).unwrap().as_str())
        };
        // 12 E-AC3 5.1 frames each.
        let (first, second) = (fixture("surround-a.eac3"), fixture("surround-b.eac3"));
        let crossfade = NextTransition::crossfade(1_000);

        #[derive(Debug, Default)]
        struct Rendered {
            formats: Vec<String>,
            frames: usize,
            samples: usize,
            transitions: usize,
            ended: Vec<RunId>,
            largest_gap: Duration,
            passed_through: Vec<RunId>,
            /// The player that started, and those the stream passed whole on.
            started: Option<PipelineId>,
            passed_on: Vec<Option<PipelineId>>,
        }
        // Plays until `last` ends. A core that receives `Ended` starts the queued item cold.
        let render = |volume: f64,
                      current: PreparedStream,
                      next: Option<(&ResolvedStream, NextTransition)>,
                      last: RunId| {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                fade_on_status_change: false,
                volume,
                ..BackendAudioSettings::default()
            }));
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(1),
                current,
                next: next.map(|(stream, transition)| {
                    PreparedNext::new(RunId::new(2), stream.clone(), transition)
                }),
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let mut rendered = Rendered {
                started: engine.shared.lock().pipeline_id(Slot::Primary),
                ..Rendered::default()
            };
            // A slow worker: short sources finish reading and queue their next item first.
            std::thread::sleep(Duration::from_millis(500));
            let mut end = None::<gst::ClockTime>;
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline && !rendered.ended.contains(&last) {
                engine.poll_bus();
                engine.tick();
                assert!(
                    !(engine.active_pipeline().takes_one_stream()
                        && engine.secondary.has_session()),
                    "a second player opened beside a passed-through stream"
                );
                let sink = engine
                    .active_pipeline()
                    .audio_output()
                    .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok());
                while let Some(sample) = sink
                    .as_ref()
                    .and_then(|sink| sink.try_pull_sample(gst::ClockTime::ZERO))
                {
                    let format = sample
                        .caps()
                        .unwrap()
                        .structure(0)
                        .unwrap()
                        .name()
                        .to_string();
                    let buffer = sample.buffer().unwrap();
                    if format == "audio/x-eac3" {
                        rendered.frames += 1;
                        let player = engine.shared.lock().pipeline_id(Slot::Primary);
                        if rendered.passed_on.last() != Some(&player) {
                            rendered.passed_on.push(player);
                        }
                        let segment = sample.segment().unwrap();
                        let segment = segment.downcast_ref::<gst::ClockTime>().unwrap();
                        let start = segment.to_running_time(buffer.pts().unwrap()).unwrap();
                        if let Some(end) = end {
                            rendered.largest_gap = rendered.largest_gap.max(Duration::from_nanos(
                                start.nseconds().abs_diff(end.nseconds()),
                            ));
                        }
                        end = Some(start + buffer.duration().unwrap());
                    } else {
                        rendered.samples += buffer.size() / 4;
                    }
                    if rendered.formats.last() != Some(&format) {
                        rendered.formats.push(format);
                    }
                }
                let drained = events.lock().drain();
                for event in drained {
                    match event {
                        BackendEvent::Transitioned { .. } => rendered.transitions += 1,
                        BackendEvent::Bitstream { run, active: true } => {
                            rendered.passed_through.push(run);
                        }
                        BackendEvent::Ended { run } => {
                            rendered.ended.push(run);
                            if run == RunId::new(1)
                                && let Some((stream, _)) = next
                                && rendered.transitions == 0
                            {
                                engine.handle_command(BackendCommand::Start {
                                    run: RunId::new(2),
                                    current: stream.clone().into(),
                                    next: None,
                                    start_position_millis: 0,
                                    playback_rate: 1.0,
                                    skip_fade_millis: 0,
                                    fade_in_millis: 0,
                                });
                            }
                        }
                        BackendEvent::Error { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.shutdown();
            assert!(rendered.ended.contains(&last), "{rendered:?}");
            rendered
        };

        let passed = render(1.0, first.clone().into(), None, RunId::new(1));
        assert_eq!(
            (passed.formats, passed.frames),
            (vec!["audio/x-eac3".into()], 12)
        );
        // It passes so from its start: the player that started never started over.
        assert_eq!(passed.passed_on, [passed.started]);
        // Volume below 100% changes samples, so the track stays decoded.
        let decoded = render(0.5, first.clone().into(), None, RunId::new(1));
        assert_eq!(decoded.formats, ["audio/x-raw"]);
        assert!(decoded.samples > 0 && decoded.frames == 0, "{decoded:?}");
        assert!(decoded.passed_through.is_empty(), "{decoded:?}");
        // A passed-through album stays one gapless stream; a crossfade can't mix it.
        let album = render(
            1.0,
            first.clone().into(),
            Some((&second, crossfade)),
            RunId::new(2),
        );
        assert_eq!((album.frames, album.transitions), (24, 1), "{album:?}");
        assert!(album.largest_gap < Duration::from_micros(1), "{album:?}");
        // Both runs are labelled, including the one that started gaplessly.
        assert_eq!(
            album.passed_through,
            [RunId::new(1), RunId::new(2)],
            "{album:?}"
        );
        // A format change finishes the current track, then starts the next one in its mode. So
        // does a track whose own level lets it pass, after one whose level its gain changes.
        let lowered = TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: None,
                true_peak: None,
                replay_gain_db: Some(-4.0),
                replay_gain_peak: Some(0.5),
            })),
            album: None,
        };
        for (current, next, formats) in [
            (
                wave.clone().into(),
                &second,
                ["audio/x-raw", "audio/x-eac3"],
            ),
            (
                PreparedStream::new(wave.clone(), Some(lowered)),
                &second,
                ["audio/x-raw", "audio/x-eac3"],
            ),
            (first.clone().into(), &wave, ["audio/x-eac3", "audio/x-raw"]),
        ] {
            let changed = render(
                1.0,
                current,
                Some((next, NextTransition::GAPLESS)),
                RunId::new(2),
            );
            assert_eq!(changed.formats, formats, "{changed:?}");
            assert_eq!(
                (changed.frames, changed.samples, changed.transitions),
                (12, 4_000, 0),
                "{changed:?}"
            );
            assert_eq!(changed.ended, [RunId::new(1), RunId::new(2)]);
        }
    }

    fn write_long_silent_wave(path: &std::path::Path) {
        write_silent_mono_wave(path, 80_000);
    }

    #[test]
    fn aac_priming_seeks_render_audio_and_end_at_the_real_duration() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("priming.m4a");
        // Generated 440 Hz AAC: no edit list, iTunSMPB delay 2112 and padding 204.
        std::fs::write(
            &path,
            include_bytes!("../tests/fixtures/aac-gapless-priming.m4a"),
        )
        .unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        for (paused_seek, target) in [(false, 1_700), (true, 1_700), (false, 0)] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            let run = RunId::new(1);
            engine.handle_command(BackendCommand::Start {
                run,
                current: ResolvedStream::new(uri.as_str()).into(),
                next: None,
                start_position_millis: 700,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let sink = engine
                .primary
                .audio_output()
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let mut frames = [0_usize; 2];
            let mut peak = [0.0_f32; 2];
            let mut sought = false;
            let mut ended = false;
            let mut last_audio = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline && !ended {
                engine.poll_bus();
                engine.tick();
                while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    let buffer = sample.buffer().unwrap();
                    let map = buffer.map_readable().unwrap();
                    last_audio = Some(Instant::now());
                    let index = usize::from(sought);
                    frames[index] += map.len() / 4;
                    for bytes in map.as_slice().chunks_exact(4) {
                        peak[index] =
                            peak[index].max(f32::from_le_bytes(bytes.try_into().unwrap()).abs());
                    }
                }
                for event in events.lock().drain() {
                    match event {
                        BackendEvent::Ended { run: finished } => {
                            assert_eq!(finished, run);
                            assert!(
                                last_audio.unwrap().elapsed() < Duration::from_millis(400),
                                "AAC EOS stalled after the last rendered buffer"
                            );
                            ended = true;
                        }
                        BackendEvent::Error { error, .. }
                        | BackendEvent::OperationFailed { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                if !sought && frames[0] >= 1_600 {
                    assert!(engine.primary.position().unwrap().mseconds() >= 850);
                    if paused_seek {
                        engine.handle_command(BackendCommand::Pause { run });
                        let paused = engine.primary.position().unwrap();
                        std::thread::sleep(Duration::from_millis(100));
                        engine.poll_bus();
                        engine.tick();
                        assert!(!engine.primary.is_playing());
                        assert!(
                            engine
                                .primary
                                .position()
                                .unwrap()
                                .absdiff(paused)
                                .mseconds()
                                <= 2
                        );
                    }
                    engine.handle_command(BackendCommand::Seek {
                        run,
                        position_millis: target,
                    });
                    if paused_seek {
                        engine.handle_command(BackendCommand::Play { run });
                    }
                    sought = true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.shutdown();
            assert!(
                sought && ended,
                "AAC seek never resumed or reached EOS, paused={paused_seek}"
            );
            // Everything from the target to the end of the 130804 frames of sound, at the
            // test output's 8 kHz: a seek neither skips nor repeats any of it.
            let rest = (130_804.0 / 44_100.0 - target as f64 / 1_000.0) * 8_000.0;
            assert!(
                (frames[1] as f64 - rest).abs() <= 400.0,
                "a seek to {target} ms played {} frames of {rest:.0}",
                frames[1]
            );
            assert!(
                peak.iter().all(|peak| *peak > 0.1),
                "Playing produced silence: {peak:?}"
            );
        }
    }

    #[test]
    fn aac_priming_repeat_one_renders_each_run_without_stalls_or_lost_audio() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repeat-priming.m4a");
        std::fs::write(
            &path,
            include_bytes!("../tests/fixtures/aac-gapless-priming.m4a"),
        )
        .unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        let mut reference = Vec::new();
        for runs in [1_u64, 4] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            engine.handle_command(BackendCommand::Start {
                run: RunId::new(1),
                current: ResolvedStream::new(uri.as_str()).into(),
                next: None,
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let sink = engine
                .primary
                .audio_output()
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let mut samples = Vec::new();
            let mut transitions = 0;
            let mut positions = [0_u64; 4];
            let mut ended = false;
            let mut last_audio = None;
            let deadline = Instant::now() + Duration::from_secs(runs * 3 + 5);
            while Instant::now() < deadline && !ended {
                engine.poll_bus();
                engine.tick();
                while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    let map = sample.buffer().unwrap().map_readable().unwrap();
                    last_audio = Some(Instant::now());
                    samples.extend(
                        map.as_slice()
                            .chunks_exact(4)
                            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                    );
                }
                for event in events.lock().drain() {
                    match event {
                        BackendEvent::NextNeeded { run } => {
                            engine.handle_command(BackendCommand::PrepareNext {
                                current_run: run,
                                next: (run.get() < runs).then(|| {
                                    PreparedNext::new(
                                        RunId::new(run.get() + 1),
                                        ResolvedStream::new(uri.as_str()),
                                        NextTransition::GAPLESS,
                                    )
                                }),
                            })
                        }
                        BackendEvent::Transitioned { old_run, new_run } => {
                            assert!(
                                last_audio.unwrap().elapsed() < Duration::from_millis(400),
                                "repeat stalled after the last rendered buffer"
                            );
                            transitions += 1;
                            assert_eq!(old_run.get(), transitions);
                            assert_eq!(new_run.get(), transitions + 1);
                        }
                        BackendEvent::Position { run, millis } => {
                            let previous = &mut positions[(run.get() - 1) as usize];
                            assert!(
                                millis.saturating_add(20) >= *previous,
                                "repeat position oscillated for {run}: {previous} -> {millis}"
                            );
                            *previous = millis;
                        }
                        BackendEvent::Ended { run } => {
                            assert_eq!(run.get(), runs);
                            assert!(
                                last_audio.unwrap().elapsed() < Duration::from_millis(400),
                                "final repeat stalled before EOS"
                            );
                            ended = true;
                        }
                        BackendEvent::Error { error, .. }
                        | BackendEvent::OperationFailed { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.shutdown();
            assert!(
                ended,
                "repeat playback stalled after {transitions} transitions"
            );
            assert_eq!(transitions, runs - 1);
            assert!(
                positions[..runs as usize]
                    .iter()
                    .all(|position| *position > 2_000),
                "a repeated run never advanced its clock: {positions:?}"
            );
            if runs == 1 {
                assert!(samples.len() > 23_000);
                assert!(samples.iter().any(|sample| sample.abs() > 0.1));
                reference = samples;
            } else {
                assert!(
                    samples.len().abs_diff(reference.len() * runs as usize) <= runs as usize,
                    "repeat lost or inserted audio: {} vs {}",
                    samples.len(),
                    reference.len() * runs as usize
                );
                let width = reference.len() / 4;
                for chunk in samples.chunks(width) {
                    let energy = chunk.iter().map(|sample| sample * sample).sum::<f32>()
                        / chunk.len() as f32;
                    assert!(energy > 0.01, "repeat rendered a silent span");
                }
            }
        }
    }

    /// A stream whose sound ends before the end it states, as one does whose last frames its
    /// decoder dropped, leaves a hole before the stream that follows it gaplessly: the hole
    /// plays where the stream ends, never inside the next one's sound.
    #[test]
    fn a_hole_before_a_gapless_join_plays_at_the_join() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("states-longer.m4a");
        // The fixture's iTunSMPB says 130804 frames of sound (1FEF4). Claiming 135924 (212F4),
        // more than the file holds, the stream ends after its 131008 decoded frames and the
        // next one begins at the file's length, 133120 frames: a hole of 48 ms.
        let mut file = include_bytes!("../tests/fixtures/aac-gapless-priming.m4a").to_vec();
        let at = file
            .windows(16)
            .position(|bytes| bytes == b"000000000001FEF4")
            .unwrap();
        file[at..at + 16].copy_from_slice(b"00000000000212F4");
        std::fs::write(&path, file).unwrap();
        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            audio_output: Some("appsink".into()),
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: ResolvedStream::new(uri.as_str()).into(),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let sink = engine
            .primary
            .audio_output()
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        let mut samples = Vec::new();
        let mut ended = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !ended {
            engine.poll_bus();
            engine.tick();
            while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                let map = sample.buffer().unwrap().map_readable().unwrap();
                samples.extend(
                    map.as_slice()
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                );
            }
            for event in events.lock().drain() {
                match event {
                    BackendEvent::NextNeeded { run } => {
                        engine.handle_command(BackendCommand::PrepareNext {
                            current_run: run,
                            next: (run.get() == 1).then(|| {
                                PreparedNext::new(
                                    RunId::new(2),
                                    ResolvedStream::new(uri.as_str()),
                                    NextTransition::GAPLESS,
                                )
                            }),
                        })
                    }
                    BackendEvent::Ended { run } => ended = run == RunId::new(2),
                    BackendEvent::Error { error, .. }
                    | BackendEvent::OperationFailed { error, .. } => panic!("{error:?}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.shutdown();
        assert!(ended, "the second run never ended");

        // The test output plays 8 kHz: spans of at least 30 ms that hold no sound, after the
        // first sound. The tone never pauses that long.
        let first = samples
            .iter()
            .position(|sample| sample.abs() > 0.01)
            .unwrap();
        let mut quiet = Vec::new();
        let mut start = None;
        for (index, sample) in samples.iter().enumerate().skip(first) {
            match (sample.abs() < 0.001, start) {
                (true, None) => start = Some(index),
                (false, Some(from)) => {
                    if index - from >= 240 {
                        quiet.push((from, index));
                    }
                    start = None;
                }
                _ => {}
            }
        }
        // The first run's 131008 frames of sound end 2.971 s in.
        let seconds = |frame: usize| frame as f64 / 8_000.0;
        assert!(
            matches!(quiet[..], [(from, to)]
                if (2.9..3.05).contains(&seconds(from)) && seconds(to - from) >= 0.035),
            "the hole is not where the first run ends: {:?}",
            quiet
                .iter()
                .map(|&(from, to)| (seconds(from), seconds(to)))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn pause_resume_fades_render_smoothly_without_position_reversal() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fade-tone.wav");
        write_long_silent_wave(&path);
        let mut wav = std::fs::read(&path).unwrap();
        for sample in wav[44..].chunks_exact_mut(2) {
            sample.copy_from_slice(&8192_i16.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        for (fade_enabled, disable_after_pause) in [(true, false), (false, false), (true, true)] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            let settings = BackendAudioSettings {
                audio_output: Some("appsink".into()),
                fade_on_status_change: fade_enabled,
                volume: 0.5,
                volume_scale: VolumeScale::Linear,
                ..BackendAudioSettings::default()
            };
            let expected_level = 0.25 * settings.output_gain() as f32;
            engine.handle_command(BackendCommand::ConfigureAudio(settings.clone()));
            let run = RunId::new(1);
            let current = PreparedRun {
                run,
                stream: ResolvedStream::new(
                    gst::glib::filename_to_uri(&path, None).unwrap().as_str(),
                )
                .into(),
            };
            engine
                .start_pipeline(
                    Slot::Primary,
                    &current,
                    &settings,
                    settings.output_gain(),
                    settings.muted,
                    1.0,
                    gst::State::Null,
                    None,
                    Join::Now,
                )
                .unwrap();
            let output = engine.primary.audio_output().unwrap();
            let output_bin = output.parent().unwrap().downcast::<gst::Bin>().unwrap();
            let gain = output_bin.by_name("rufin-output-gain").unwrap();
            let downstream = gain
                .static_pad("src")
                .unwrap()
                .peer()
                .unwrap()
                .parent_element()
                .unwrap();
            let queue = gst::ElementFactory::make("queue")
                .property("max-size-time", 400_000_000_u64)
                .property("max-size-bytes", 0_u32)
                .property("max-size-buffers", 0_u32)
                .build()
                .unwrap();
            output_bin.add(&queue).unwrap();
            gain.unlink(&downstream);
            gst::Element::link_many([&gain, &queue, &downstream]).unwrap();
            engine.handle_command(BackendCommand::Start {
                run,
                current: current.stream,
                next: None,
                start_position_millis: 3_000,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            let sink = engine
                .primary
                .audio_output()
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let mut down = Vec::new();
            let mut up = Vec::new();
            let mut frames = 0;
            let mut pause_requested = false;
            let mut resumed = false;
            let mut paused_position = 0;
            let mut last_position = 0;
            let deadline = Instant::now() + Duration::from_secs(6);
            while Instant::now() < deadline
                && (up.len() < 60
                    || !engine.primary.fade_finished()
                    || up
                        .last()
                        .is_none_or(|level: &f32| *level < expected_level * 0.996))
            {
                engine.poll_bus();
                engine.tick();
                while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    let map = sample.buffer().unwrap().map_readable().unwrap();
                    let values = map
                        .as_slice()
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    frames += values.len();
                    let level = values.iter().sum::<f32>() / values.len() as f32;
                    if resumed {
                        up.push(level);
                    } else if pause_requested {
                        down.push(level);
                    }
                }
                for event in events.lock().drain() {
                    match event {
                        BackendEvent::Position { millis, .. } => {
                            assert!(
                                millis.saturating_add(20) >= last_position,
                                "pause/resume reversed playback position: {last_position} -> {millis}"
                            );
                            last_position = millis;
                        }
                        BackendEvent::Error { error, .. }
                        | BackendEvent::OperationFailed { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                if !pause_requested
                    && frames >= 3_200
                    && queue.property::<u64>("current-level-time") >= 300_000_000
                {
                    engine.handle_command(BackendCommand::Pause { run });
                    pause_requested = true;
                } else if pause_requested && !resumed && !engine.primary.is_playing() {
                    let position = engine.primary.position().unwrap();
                    paused_position = position.mseconds();
                    std::thread::sleep(Duration::from_millis(120));
                    engine.poll_bus();
                    engine.tick();
                    assert!(
                        engine
                            .primary
                            .position()
                            .unwrap()
                            .absdiff(position)
                            .mseconds()
                            <= 2
                    );
                    assert!(sink.try_pull_sample(gst::ClockTime::ZERO).is_none());
                    if disable_after_pause {
                        let mut changed = settings.clone();
                        changed.fade_on_status_change = false;
                        engine.handle_command(BackendCommand::ConfigureAudio(changed));
                    }
                    if !fade_enabled {
                        engine.handle_command(BackendCommand::ConfigureAudio(settings.clone()));
                        engine.handle_command(BackendCommand::Seek {
                            run,
                            position_millis: paused_position,
                        });
                        let preroll_deadline = Instant::now() + Duration::from_secs(3);
                        while engine.primary.seek_in_progress() || !engine.primary.has_prerolled() {
                            engine.poll_bus();
                            engine.tick();
                            assert!(
                                Instant::now() < preroll_deadline,
                                "paused seek did not preroll"
                            );
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                    engine.handle_command(BackendCommand::Play { run });
                    resumed = true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let final_position = engine.primary.position().unwrap().mseconds();
            engine.shutdown();
            assert!(
                pause_requested,
                "fade test did not queue enough PCM ahead of playback"
            );
            assert!(
                resumed && up.len() >= 30,
                "resume did not render sustained audio"
            );
            assert!(final_position >= paused_position + 300);
            if fade_enabled {
                assert!(
                    down.len() >= 10
                        && down[0] > expected_level * 0.8
                        && *down.last().unwrap() < expected_level * 0.2,
                    "pause did not render a fade: {down:?}"
                );
            }
            if fade_enabled && !disable_after_pause {
                assert!(
                    up[0] < expected_level * 0.2 && *up.last().unwrap() > expected_level * 0.96,
                    "resume did not render a fade: {up:?}"
                );
                for levels in [&down, &up] {
                    assert!(
                        levels
                            .windows(2)
                            .all(|pair| (pair[1] - pair[0]).abs() < expected_level * 0.16),
                        "fade contained an audible amplitude jump: {levels:?}"
                    );
                }
            } else {
                let levels = if disable_after_pause {
                    &up[up.len().saturating_sub(30)..]
                } else {
                    &up[..]
                };
                assert!(
                    levels
                        .iter()
                        .all(|level| (*level - expected_level).abs() < 0.00001),
                    "fade-off playback stayed muted after queued PCM drained: {up:?}"
                );
            }
        }
    }

    fn write_silent_mono_wave(path: &std::path::Path, frames: u32) {
        const SAMPLE_RATE: u32 = 8_000;
        const CHANNELS: u16 = 1;
        const BITS_PER_SAMPLE: u16 = 16;
        let bytes_per_frame = u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8);
        let data_len = frames * bytes_per_frame;
        let mut file = File::create(path).expect("create playback fixture");
        file.write_all(b"RIFF").expect("write RIFF");
        file.write_all(&(36 + data_len).to_le_bytes())
            .expect("write RIFF size");
        file.write_all(b"WAVEfmt ").expect("write WAVE format");
        file.write_all(&16_u32.to_le_bytes())
            .expect("write format size");
        file.write_all(&1_u16.to_le_bytes())
            .expect("write PCM format");
        file.write_all(&CHANNELS.to_le_bytes())
            .expect("write channel count");
        file.write_all(&SAMPLE_RATE.to_le_bytes())
            .expect("write sample rate");
        file.write_all(&(SAMPLE_RATE * bytes_per_frame).to_le_bytes())
            .expect("write byte rate");
        file.write_all(&(bytes_per_frame as u16).to_le_bytes())
            .expect("write block alignment");
        file.write_all(&BITS_PER_SAMPLE.to_le_bytes())
            .expect("write sample size");
        file.write_all(b"data").expect("write data tag");
        file.write_all(&data_len.to_le_bytes())
            .expect("write data size");
        for _ in 0..frames {
            file.write_all(&0_i16.to_le_bytes()).expect("write sample");
        }
    }

    #[test]
    fn seek_cancels_each_unconfirmed_handoff_and_late_confirmation_is_inert() {
        let mut separate = HandoffFixture::separate(NextTransition::GAPLESS);
        separate.begin_separate();

        let restored = separate
            .engine
            .cancel_handoff_for_seek()
            .expect("separate gapless handoff restores the current run");

        assert_eq!(restored.run, separate.old_run);
        assert!(separate.engine.activating().is_none());
        assert!(
            !separate
                .engine
                .confirm_handoff(Slot::Secondary, INCOMING_PIPELINE)
        );
        assert_eq!(separate.current_run(), Some(separate.old_run));
        assert!(separate.drain().is_empty());
    }

    #[test]
    fn failed_incoming_pipeline_keeps_the_current_and_reserved_next() {
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let current_run = RunId::new(1);
        let next = PreparedNext::new(
            RunId::new(2),
            ResolvedStream::new("https://music.example/next.flac"),
            NextTransition::crossfade(5_000),
        );
        let incoming_id = PipelineId(8);
        {
            let mut shared = engine.shared.lock();
            shared.current = Some(PreparedRun {
                run: current_run,
                stream: ResolvedStream::new("https://music.example/current.flac").into(),
            });
            shared.next = Some(next.clone());
            shared.set_pipeline_id(Slot::Secondary, Some(incoming_id));
        }
        engine.transition = Transition::Preparing(IncomingPipeline {
            id: incoming_id,
            slot: Slot::Secondary,
            item: next.clone(),
            phase: IncomingPhase::Prerolling,
            asked: Instant::now(),
        });

        engine.fail_incoming(Slot::Secondary, incoming_id, "next stream failed".into());

        let shared = engine.shared.lock();
        assert_eq!(
            shared.current.as_ref().map(|item| item.run),
            Some(current_run)
        );
        assert_eq!(shared.next, Some(next));
        assert_eq!(shared.pipeline_id(Slot::Secondary), None);
        drop(shared);
        assert!(matches!(
            events.lock().drain().as_slice(),
            [BackendEvent::NextPreparationFailed {
                current_run: failed_current,
                next_run: failed_next,
                ..
            }] if *failed_current == current_run && *failed_next == RunId::new(2)
        ));
    }

    #[test]
    fn synchronous_next_preparation_failure_is_not_a_current_playback_error() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let current_run = RunId::new(1);
        let current_pipeline = PipelineId(7);
        let next = PreparedNext::new(
            RunId::new(2),
            ResolvedStream::new("https://music.example/next.flac"),
            NextTransition::crossfade(5_000),
        );
        {
            let mut shared = engine.shared.lock();
            shared.current = Some(PreparedRun {
                run: current_run,
                stream: ResolvedStream::new("https://music.example/current.flac").into(),
            });
            shared.set_pipeline_id(Slot::Primary, Some(current_pipeline));
            shared.settings.audio_output = Some("rufin-test-missing-output".to_string());
        }
        engine.handle_command(BackendCommand::PrepareNext {
            current_run,
            next: Some(next.clone()),
        });
        // The join comes near: the next stream is given its player.
        engine.prepare_incoming(&next);

        let shared = engine.shared.lock();
        assert_eq!(
            shared.current.as_ref().map(|item| item.run),
            Some(current_run)
        );
        assert_eq!(shared.next, Some(next));
        assert_eq!(shared.pipeline_id(Slot::Primary), Some(current_pipeline));
        drop(shared);
        let events = events.lock().drain();
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, BackendEvent::Error { .. }))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::NextPreparationFailed {
                current_run: failed_current,
                next_run: failed_next,
                ..
            } if *failed_current == current_run && *failed_next == RunId::new(2)
        )));
    }

    #[test]
    fn failed_uri_preload_does_not_claim_current_or_unattributed_errors() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let current_uri = "https://music.example/current.flac";
        let next_uri = "https://music.example/next.flac";
        // An appsrc that never pushes keeps its session's state change under way.
        for (current_uri, failed_uri, pending_uri, next_failed, startup) in [
            (
                current_uri,
                Some(next_uri),
                next_uri,
                true,
                gst::State::Null,
            ),
            (
                "appsrc://",
                Some(next_uri),
                next_uri,
                true,
                gst::State::Paused,
            ),
            (
                current_uri,
                Some(current_uri),
                next_uri,
                false,
                gst::State::Null,
            ),
            (
                current_uri,
                Some(current_uri),
                current_uri,
                false,
                gst::State::Null,
            ),
            (current_uri, None, next_uri, false, gst::State::Null),
        ] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            let current_run = RunId::new(1);
            let current = PreparedRun {
                run: current_run,
                stream: ResolvedStream::new(current_uri).into(),
            };
            let settings = BackendAudioSettings {
                audio_output: Some("fakesink".to_string()),
                ..BackendAudioSettings::default()
            };
            let pipeline = engine
                .start_pipeline(
                    Slot::Primary,
                    &current,
                    &settings,
                    settings.volume,
                    settings.muted,
                    DEFAULT_PLAYBACK_RATE,
                    startup,
                    None,
                    Join::Now,
                )
                .expect("create session");
            let next = PreparedNext::new(
                RunId::new(2),
                ResolvedStream::new(pending_uri),
                NextTransition::GAPLESS,
            );
            {
                let mut shared = engine.shared.lock();
                shared.current = Some(current);
                engine.primary.gapless().unwrap().lock().pending = Some(next);
            }
            let details = gst::Structure::builder("message-details")
                .field_if_some("uri", failed_uri)
                .build();
            let message = gst::message::Error::builder(gst::ResourceError::Read, "stream failed")
                .details(details)
                .build();
            engine.handle_message(Slot::Primary, pipeline, &message);

            let reported = events.lock().drain();
            if next_failed {
                // The current run keeps its session and ends with its own end.
                assert!(engine.primary.has_session() && engine.primary.draining());
                assert_eq!(
                    engine.shared.lock().pipeline_id(Slot::Primary),
                    Some(pipeline)
                );
                assert!(matches!(
                    reported.as_slice(),
                    [BackendEvent::NextPreparationFailed {
                        current_run: failed_current,
                        next_run: failed_next,
                        ..
                    }] if *failed_current == current_run && *failed_next == RunId::new(2)
                ));
                // Its repeated report changes nothing, also while a state change is under way.
                engine.handle_message(Slot::Primary, pipeline, &message);
                assert!(events.lock().drain().is_empty());
                assert_eq!(
                    engine.shared.lock().pipeline_id(Slot::Primary),
                    Some(pipeline)
                );
            } else {
                assert!(!engine.primary.has_session());
                let events = reported;
                assert!(matches!(
                    events.as_slice(),
                    [BackendEvent::Error { run, .. }] if *run == current_run
                ));
            }
        }
    }

    #[test]
    fn source_clock_maps_one_cue_window_everywhere() {
        let stream = ResolvedStream::new("file:///music/cue.flac").with_window(60_000, 90_000);
        let clock = SourceClock::from_stream(&stream);

        assert_eq!(clock.physical_seek(12_345), 72_345);
        assert_eq!(clock.physical_seek(40_000), 90_000);
        assert_eq!(clock.logical_position(72_345), 12_345);
        assert_eq!(clock.logical_position(95_000), 30_000);
        assert_eq!(clock.logical_duration(180_000), 30_000);
        assert_eq!(clock.remaining(72_345, 180_000), 17_655);
    }

    #[test]
    fn replaced_pipeline_cannot_consume_next_or_relabel_visualizer_work() {
        let old = PipelineId(4);
        let current = PipelineId(5);
        let current_run = RunId::new(10);
        let next = PreparedNext::new(
            RunId::new(11),
            ResolvedStream::new("file:///music/next.flac"),
            NextTransition::GAPLESS,
        );
        let mut shared = SharedBackendState::new();
        shared.active = Slot::Primary;
        shared.current = Some(PreparedRun {
            run: current_run,
            stream: ResolvedStream::new("file:///music/current.flac").into(),
        });
        shared.next = Some(next.clone());
        shared.visualizer_enabled = true;
        shared.set_pipeline_id(Slot::Primary, Some(current));

        assert_eq!(
            about_to_finish_action_for_pipeline(
                &mut shared,
                &mut GaplessPlayback::default(),
                Slot::Primary,
                old,
            ),
            AboutToFinishAction::Ignore
        );
        assert_eq!(shared.next, Some(next));

        let shared = Arc::new(Mutex::new(shared));
        assert!(!visualizer_pipeline_is_live(
            &shared,
            Slot::Primary,
            old,
            current_run,
        ));
        assert!(visualizer_pipeline_is_live(
            &shared,
            Slot::Primary,
            current,
            current_run,
        ));
    }

    #[test]
    fn processing_changes_and_new_events_wake_their_owners() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let _runtime = runtime.enter();
        let (requests, receiver) = tokio::sync::watch::channel(ProcessingRequest::default());
        let mut backend = GStreamerPlaybackBackend::new(receiver, None).unwrap();
        let (woke, wakes) = std::sync::mpsc::channel();
        backend.set_event_waker(Arc::new(move || {
            let _ = woke.send(());
        }));
        // Wakes go before the drain: a wake taken after it may be the only one for an
        // event still in the mailbox, and no later event wakes a mailbox that is not empty.
        while wakes.try_recv().is_ok() {}
        backend.drain_events();

        requests.send_modify(|request| request.meter = !request.meter);
        // The worker's own startup events can wake core first.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            wakes
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a processing change reaches the idle worker and wakes core");
            if backend
                .drain_events()
                .iter()
                .any(|event| matches!(event, BackendEvent::ProcessingApplied { .. }))
            {
                break;
            }
        }
        backend.shutdown().unwrap();
    }

    #[test]
    fn event_mailbox_coalesces_telemetry_without_crossing_ordered_events() {
        let first = RunId::new(1);
        let second = RunId::new(2);
        let mut mailbox = EventMailbox::default();

        mailbox.push(BackendEvent::Position {
            run: first,
            millis: 10,
        });
        mailbox.push(BackendEvent::Position {
            run: first,
            millis: 20,
        });
        mailbox.push(BackendEvent::Duration {
            run: first,
            millis: 90,
        });
        mailbox.push(BackendEvent::Position {
            run: second,
            millis: 30,
        });
        mailbox.push(BackendEvent::State {
            run: first,
            state: BackendState::Playing,
        });
        mailbox.push(BackendEvent::Position {
            run: first,
            millis: 40,
        });
        mailbox.push(BackendEvent::Position {
            run: first,
            millis: 50,
        });
        mailbox.push(BackendEvent::Visualizer {
            run: first,
            levels: vec![0.5],
        });
        mailbox.push(BackendEvent::Visualizer {
            run: first,
            levels: vec![0.75],
        });
        mailbox.push(BackendEvent::Visualizer {
            run: first,
            levels: Vec::new(),
        });
        mailbox.push(BackendEvent::Buffering {
            run: first,
            percent: 10,
        });
        mailbox.push(BackendEvent::Buffering {
            run: first,
            percent: 100,
        });
        mailbox.push(BackendEvent::Ended { run: first });

        assert_eq!(
            mailbox.drain(),
            vec![
                BackendEvent::Position {
                    run: first,
                    millis: 20,
                },
                BackendEvent::Duration {
                    run: first,
                    millis: 90,
                },
                BackendEvent::Position {
                    run: second,
                    millis: 30,
                },
                BackendEvent::State {
                    run: first,
                    state: BackendState::Playing,
                },
                BackendEvent::Position {
                    run: first,
                    millis: 50,
                },
                BackendEvent::Visualizer {
                    run: first,
                    levels: vec![0.75],
                },
                BackendEvent::Visualizer {
                    run: first,
                    levels: Vec::new(),
                },
                BackendEvent::Buffering {
                    run: first,
                    percent: 100,
                },
                BackendEvent::Ended { run: first },
            ]
        );
    }

    fn constant_tone(directory: &std::path::Path, name: &str, frames: u32) -> ResolvedStream {
        let path = directory.join(name);
        write_silent_mono_wave(&path, frames);
        let mut wav = std::fs::read(&path).unwrap();
        for sample in wav[44..].chunks_exact_mut(2) {
            sample.copy_from_slice(&8192_i16.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str())
    }

    /// Records levels on the streaming thread as buffers render. Reading them from the
    /// test loop lets the appsink queue fill, and retiring a pipeline flushes it unread.
    fn record_levels(
        pipeline: &PlayerPipeline,
        levels: &Arc<Mutex<Vec<f32>>>,
        recording: &mut Option<gstreamer_app::AppSink>,
    ) {
        let Some(sink) = pipeline
            .audio_output()
            .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
        else {
            return;
        };
        if recording.as_ref() == Some(&sink) {
            return;
        }
        let drain = {
            let levels = Arc::clone(levels);
            move |sink: &gstreamer_app::AppSink| {
                let mut levels = levels.lock();
                while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                    let map = sample.buffer().unwrap().map_readable().unwrap();
                    let values = map
                        .as_slice()
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    levels.push(values.iter().sum::<f32>() / values.len() as f32);
                }
            }
        };
        drain(&sink);
        sink.set_callbacks(
            gstreamer_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    drain(sink);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        *recording = Some(sink);
    }

    #[test]
    fn crossfade_envelopes_follow_rendered_audio_through_a_refill() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            audio_output: Some("appsink".into()),
            volume: 1.0,
            volume_scale: VolumeScale::Linear,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: constant_tone(directory.path(), "current.wav", 24_000).into(),
            next: Some(PreparedNext::new(
                RunId::new(2),
                constant_tone(directory.path(), "next.wav", 32_000),
                NextTransition::crossfade(1_000),
            )),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        // Both streams are one steady level, so the output's level is the sum of their fades.
        let full = 0.25_f32;
        let levels = Arc::new(Mutex::new(Vec::<f32>::new()));
        let mut sink = None;
        let rendered = || levels.lock().len();
        let mut overlapping_from = None;
        let mut held: Option<(Instant, PipelineId, usize)> = None;
        let mut released = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline
            && !(released
                && engine.overlap().is_none()
                && levels
                    .lock()
                    .last()
                    .is_some_and(|level| (*level - full).abs() <= full * 0.01))
        {
            record_levels(&engine.primary, &levels, &mut sink);
            engine.poll_bus();
            engine.tick();
            for event in events.lock().drain() {
                if let BackendEvent::Error { error, .. } = event {
                    panic!("{error:?}");
                }
            }
            if engine.overlap().is_some() {
                overlapping_from.get_or_insert_with(rendered);
            }
            if held.is_none()
                && overlapping_from.is_some_and(|from| rendered() >= from + 10)
                && engine.overlap().is_some()
            {
                let id = engine.shared.lock().pipeline_id(Slot::Secondary).unwrap();
                // A refilling incoming stream holds both halves of the crossfade.
                engine.handle_buffering(Slot::Secondary, id, 50, gst::BufferingMode::Stream);
                held = Some((Instant::now(), id, rendered()));
            }
            if let Some((started, id, before)) = held
                && !released
                && started.elapsed() >= Duration::from_millis(400)
            {
                assert!(rendered() <= before + 20, "a held crossfade kept rendering");
                engine.handle_buffering(Slot::Secondary, id, 100, gst::BufferingMode::Stream);
                released = true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.shutdown();
        assert!(released, "the crossfade never started");
        let levels: Vec<f32> = levels.lock().clone();
        // One stream fades out as the other fades in, at equal power: together they are
        // never quieter than one alone, and louder than one in the middle of the overlap.
        assert!(
            levels
                .iter()
                .all(|level| (full * 0.99..full * 1.43).contains(level)),
            "the overlap dipped or peaked: {levels:?}"
        );
        assert!(
            levels.iter().any(|level| *level > full * 1.2),
            "the two streams never sounded together: {levels:?}"
        );
        assert!(
            levels
                .windows(2)
                .all(|pair| (pair[1] - pair[0]).abs() < full * 0.12),
            "a fade jumped: {levels:?}"
        );
        assert!(
            (levels.last().unwrap() - full).abs() <= full * 0.01,
            "the stream that faded in is not at its level: {levels:?}"
        );
    }

    #[test]
    fn failed_queued_uri_plays_the_current_track_to_its_end() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let frames = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/surround-a.eac3"),
        )
        .unwrap();
        let passed_through = |name: &str, repeats: usize| {
            let path = directory.path().join(name);
            std::fs::write(&path, frames.repeat(repeats)).unwrap();
            ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str())
        };
        for (current, expected, bitstream) in [
            (
                constant_tone(directory.path(), "long.wav", 48_000),
                48_000,
                false,
            ),
            (passed_through("long.eac3", 4), 48, true),
        ] {
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let mut engine = GstEngine::new(Arc::clone(&events), None);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                ..BackendAudioSettings::default()
            }));
            let current_run = RunId::new(1);
            let missing = directory.path().join("missing.wav");
            engine.handle_command(BackendCommand::Start {
                run: current_run,
                current: current.into(),
                next: Some(PreparedNext::new(
                    RunId::new(2),
                    ResolvedStream::new(
                        gst::glib::filename_to_uri(&missing, None).unwrap().as_str(),
                    ),
                    NextTransition::GAPLESS,
                )),
                start_position_millis: 0,
                playback_rate: 1.0,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            // Decoded samples, or passed-through frames, that the output took, on whichever
            // path to it the stream played.
            let rendered = Arc::new(Mutex::new(0_usize));
            let mut recording = None::<gstreamer_app::AppSink>;
            let (mut failed, mut passed, mut ended) = (false, false, false);
            let deadline = Instant::now() + Duration::from_secs(12);
            while Instant::now() < deadline && !ended {
                if let Some(sink) = engine
                    .primary
                    .audio_output()
                    .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
                    .filter(|sink| recording.as_ref() != Some(sink))
                {
                    // An appsink holds its EOS until every sample is taken, those queued
                    // before the callback included.
                    let count = {
                        let rendered = Arc::clone(&rendered);
                        move |sink: &gstreamer_app::AppSink| {
                            while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                                let raw = sample.caps().unwrap().structure(0).unwrap().name()
                                    == "audio/x-raw";
                                if raw != bitstream {
                                    let buffer = sample.buffer().unwrap();
                                    *rendered.lock() += if raw { buffer.size() / 4 } else { 1 };
                                }
                            }
                        }
                    };
                    let callback = count.clone();
                    sink.set_callbacks(
                        gstreamer_app::AppSinkCallbacks::builder()
                            .new_sample(move |sink| {
                                callback(sink);
                                Ok(gst::FlowSuccess::Ok)
                            })
                            .build(),
                    );
                    count(&sink);
                    recording = Some(sink);
                }
                engine.poll_bus();
                engine.tick();
                for event in events.lock().drain() {
                    match event {
                        BackendEvent::Bitstream { active, .. } => passed |= active,
                        BackendEvent::NextPreparationFailed { error, .. } => {
                            assert_eq!(error.kind(), FailureKind::UnavailableMedia);
                            failed = true;
                        }
                        BackendEvent::Ended { run } => {
                            assert_eq!(run, current_run);
                            ended = true;
                        }
                        BackendEvent::Error { error, .. } => panic!("{error:?}"),
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.shutdown();
            let case = (expected, bitstream);
            assert!(failed, "the queued URI did not fail: {case:?}");
            assert!(ended, "the current track never ended: {case:?}");
            assert_eq!(passed, bitstream);
            assert_eq!(*rendered.lock(), expected, "{case:?}");
        }
    }

    #[test]
    fn clearing_preloaded_next_prevents_its_audio_from_playing() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths = [
            directory.path().join("current.wav"),
            directory.path().join("removed.wav"),
        ];
        for (index, path) in paths.iter().enumerate() {
            write_silent_mono_wave(path, 16_000);
            let mut wav = std::fs::read(path).unwrap();
            for bytes in wav[44..].chunks_exact_mut(2) {
                bytes.copy_from_slice(
                    &(if index == 0 { -8192_i16 } else { 8192_i16 }).to_le_bytes(),
                );
            }
            std::fs::write(path, wav).unwrap();
        }
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            audio_output: Some("appsink".into()),
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: ResolvedStream::new(
                gst::glib::filename_to_uri(&paths[0], None)
                    .unwrap()
                    .as_str(),
            )
            .into(),
            next: Some(PreparedNext::new(
                RunId::new(2),
                ResolvedStream::new(
                    gst::glib::filename_to_uri(&paths[1], None)
                        .unwrap()
                        .as_str(),
                ),
                NextTransition::GAPLESS,
            )),
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        let sink = engine
            .active_pipeline()
            .audio_output()
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        let mut cleared = false;
        let mut ended = false;
        let mut samples = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !ended {
            engine.poll_bus();
            engine.tick();
            if !cleared && engine.primary.has_pending_gapless() && !samples.is_empty() {
                engine.handle_command(BackendCommand::PrepareNext {
                    current_run: RunId::new(1),
                    next: None,
                });
                cleared = true;
            }
            while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                let map = sample.buffer().unwrap().map_readable().unwrap();
                samples.extend(
                    map.as_slice()
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                );
            }
            for event in events.lock().drain() {
                match event {
                    BackendEvent::Transitioned { .. } => {
                        assert!(cleared, "next track started before the test issued removal");
                        panic!("removed track started");
                    }
                    BackendEvent::Ended { run } => {
                        assert_eq!(run, RunId::new(1));
                        ended = true;
                    }
                    BackendEvent::Error { error, .. } => panic!("{error:?}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.shutdown();
        assert!(cleared, "next track was not preloaded");
        assert!(ended, "current track did not finish");
        assert_eq!(samples.len(), 16_000);
        assert!(
            samples
                .iter()
                .all(|sample| (*sample + 0.25).abs() < 0.00001)
        );
    }

    #[test]
    fn gapless_preload_cannot_relabel_the_next_duration_as_current() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let mut engine = GstEngine::new(Arc::clone(&events), None);
        let current_run = RunId::new(1);
        let next_run = RunId::new(2);
        let current = PreparedRun {
            run: current_run,
            stream: ResolvedStream::new("file:///music/current.flac").into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        engine
            .start_pipeline(
                Slot::Primary,
                &current,
                &settings,
                settings.volume,
                settings.muted,
                DEFAULT_PLAYBACK_RATE,
                gst::State::Null,
                None,
                Join::Now,
            )
            .expect("create inactive session");
        {
            let mut shared = engine.shared.lock();
            shared.current = Some(current);
            engine.primary.gapless().unwrap().lock().pending = Some(PreparedNext::new(
                next_run,
                ResolvedStream::new("file:///music/next.flac"),
                NextTransition::GAPLESS,
            ));
        }

        engine.push_duration(240_000);
        assert!(events.lock().drain().is_empty());

        engine.handle_stream_start();
        events.lock().drain();
        engine.push_duration(240_000);
        assert_eq!(
            events.lock().drain(),
            vec![BackendEvent::Duration {
                run: next_run,
                millis: 240_000,
            }]
        );
        engine.shutdown();
    }

    /// A file of these samples at the test rate: 8 kHz, one channel.
    fn wave_of(directory: &std::path::Path, name: &str, samples: &[i16]) -> ResolvedStream {
        let path = directory.join(name);
        write_silent_mono_wave(&path, samples.len() as u32);
        let mut wav = std::fs::read(&path).unwrap();
        for (sample, bytes) in samples.iter().zip(wav[44..].chunks_exact_mut(2)) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str())
    }

    /// A video of these samples at the test rate beside a picture as long. Its player shows
    /// the picture on a sink synced to the clock, as the app's sink is, so it decodes the
    /// file no faster than it plays.
    fn clip_of(directory: &std::path::Path, name: &str, samples: &[i16]) -> PreparedStream {
        ensure_gstreamer_initialized().unwrap();
        let path = directory.join(name);
        let producer = gst::parse::launch(
            "matroskamux name=mux ! filesink name=output \
             appsrc name=sound format=time \
               ! audio/x-raw,format=S16LE,layout=interleaved,rate=8000,channels=1 ! mux. \
             videotestsrc name=picture ! video/x-raw,width=16,height=16,framerate=25/1 ! mux.",
        )
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
        producer
            .by_name("output")
            .unwrap()
            .set_property("location", &path);
        let pictures = (samples.len() as u64 * 25).div_ceil(8_000);
        producer
            .by_name("picture")
            .unwrap()
            .set_property("num-buffers", i32::try_from(pictures).unwrap());
        let sound = producer
            .by_name("sound")
            .unwrap()
            .downcast::<gstreamer_app::AppSrc>()
            .unwrap();
        sound.set_caps(Some(
            &gst::Caps::builder("audio/x-raw")
                .field("format", "S16LE")
                .field("layout", "interleaved")
                .field("rate", 8_000_i32)
                .field("channels", 1_i32)
                .build(),
        ));
        producer.set_state(gst::State::Playing).unwrap();
        let time = |frames: usize| gst::ClockTime::from_nseconds(frames as u64 * 125_000);
        for (index, block) in samples.chunks(800).enumerate() {
            let bytes = block.iter().flat_map(|sample| sample.to_le_bytes());
            let mut buffer = gst::Buffer::from_slice(bytes.collect::<Vec<u8>>());
            let buffer_ref = buffer.get_mut().unwrap();
            buffer_ref.set_pts(time(index * 800));
            buffer_ref.set_duration(time(block.len()));
            sound.push_buffer(buffer).unwrap();
        }
        sound.end_of_stream().unwrap();
        let done = producer
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(10),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .unwrap();
        producer.set_state(gst::State::Null).unwrap();
        assert!(matches!(done.view(), gst::MessageView::Eos(_)), "{done:?}");
        PreparedStream {
            video: true,
            ..ResolvedStream::new(gst::glib::filename_to_uri(&path, None).unwrap().as_str()).into()
        }
    }

    /// How long a picture's decoder takes to start, as a hardware one does: the first picture
    /// is ready this long after the sound.
    const PICTURE_STARTS: Duration = Duration::from_millis(500);

    /// How long after a device takes sound it is heard.
    const OUTPUT_HOLDS: gst::ClockTime = gst::ClockTime::from_mseconds(200);

    /// Shows each player's picture on a sink that times pictures as the app's do, and keeps
    /// the sinks to tell what reached them.
    struct DrawnPictures {
        sinks: Mutex<Vec<DrawnPicture>>,
    }

    impl PictureHost for DrawnPictures {
        fn sink(&self) -> Result<gst::Element, String> {
            let sink = glib::Object::new::<DrawnPicture>();
            self.sinks.lock().push(sink.clone());
            Ok(sink.upcast())
        }

        fn show(&self, _: Option<&gst::Element>) {}
    }

    /// A picture as it reached its sink while the sink played, once its player timed it.
    #[derive(Clone, Copy)]
    struct Arrived {
        /// Its time in its stream, and the segment that came with the stream or its last seek.
        stream: gst::ClockTime,
        segment: gst::Seqnum,
        /// The clock's time the sink shows it at.
        due: gst::ClockTime,
    }

    /// What reached the picture sink of one player.
    struct Shown {
        player: String,
        /// The pictures, a list for each stream the player showed.
        streams: Vec<Vec<Arrived>>,
    }

    impl DrawnPictures {
        fn shown(&self) -> Vec<Shown> {
            use gst::subclass::prelude::ObjectSubclassIsExt;
            (self.sinks.lock().iter())
                .map(|sink| {
                    let imp = sink.imp();
                    let mut streams = Vec::<Vec<Arrived>>::new();
                    for picture in imp.pictures.lock().iter().copied() {
                        // A stream that follows on the same player starts its time over, and a
                        // seek starts it anew.
                        match streams.last_mut() {
                            Some(stream)
                                if stream.last().is_some_and(|last| {
                                    picture.segment == last.segment && picture.stream > last.stream
                                }) =>
                            {
                                stream.push(picture);
                            }
                            _ => streams.push(vec![picture]),
                        }
                    }
                    Shown {
                        player: imp.player.lock().clone().unwrap_or_default(),
                        streams,
                    }
                })
                .collect()
        }

        /// The player called `name`, while it plays.
        fn player(&self, name: &str) -> Option<gst::Bin> {
            (self.sinks.lock().iter())
                .filter_map(|sink| top_of(sink.upcast_ref()).downcast::<gst::Bin>().ok())
                .find(|player| player.name() == name)
        }
    }

    /// The element at the top of the bins `element` is in: its pipeline.
    fn top_of(element: &gst::Element) -> gst::Object {
        let mut top = element.clone().upcast::<gst::Object>();
        while let Some(parent) = top.parent() {
            top = parent;
        }
        top
    }

    glib::wrapper! {
        /// A picture sink as the app's are to the base class that times them: synced to the
        /// clock, so that its player decodes no faster than it plays, and telling what is
        /// upstream of it when it showed a picture late. Its first picture is ready well after
        /// the sound, as a hardware decoder that starts has it.
        struct DrawnPicture(ObjectSubclass<drawn::DrawnPicture>)
            @extends gstreamer_app::gst_base::BaseSink, gst::Element, gst::Object;
    }

    mod drawn {
        use super::*;
        use gstreamer_app::gst_base::prelude::*;
        use gstreamer_app::gst_base::subclass::prelude::*;

        #[derive(Default)]
        pub(super) struct DrawnPicture {
            /// Each picture that reached the sink while it played.
            pub(super) pictures: Mutex<Vec<Arrived>>,
            /// The player the sink shows the picture of.
            pub(super) player: Mutex<Option<String>>,
            /// The sink started, and its first picture is not ready yet.
            starting: std::sync::atomic::AtomicBool,
            /// What reaches the sink is kept.
            watched: std::sync::atomic::AtomicBool,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for DrawnPicture {
            const NAME: &'static str = "RufinTestDrawnPicture";
            type Type = super::DrawnPicture;
            type ParentType = gstreamer_app::gst_base::BaseSink;
        }

        impl ObjectImpl for DrawnPicture {
            fn constructed(&self) {
                self.parent_constructed();
                let sink = self.obj();
                sink.set_sync(true);
                sink.set_max_lateness(-1);
                sink.set_property("qos", true);
            }
        }

        impl GstObjectImpl for DrawnPicture {}

        impl ElementImpl for DrawnPicture {
            fn pad_templates() -> &'static [gst::PadTemplate] {
                static TEMPLATES: std::sync::LazyLock<Vec<gst::PadTemplate>> =
                    std::sync::LazyLock::new(|| {
                        vec![
                            gst::PadTemplate::new(
                                "sink",
                                gst::PadDirection::Sink,
                                gst::PadPresence::Always,
                                &gst::Caps::builder("video/x-raw").build(),
                            )
                            .unwrap(),
                        ]
                    });
                &TEMPLATES
            }
        }

        impl BaseSinkImpl for DrawnPicture {
            fn start(&self) -> Result<(), gst::ErrorMessage> {
                self.starting.store(true, Ordering::Release);
                // The player times each picture as it reaches the sink, before what is kept
                // of it here: it watched the sink before the sink started.
                if !self.watched.swap(true, Ordering::AcqRel) {
                    let weak = self.obj().downgrade();
                    self.obj().static_pad("sink").unwrap().add_probe(
                        gst::PadProbeType::BUFFER,
                        move |pad, info| {
                            if let (Some(sink), Some(time)) = (
                                weak.upgrade(),
                                info.buffer().and_then(|buffer| buffer.pts()),
                            ) {
                                sink.imp().arrived(pad, time);
                            }
                            gst::PadProbeReturn::Ok
                        },
                    );
                }
                Ok(())
            }

            fn prepare(&self, _: &gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
                // The sink prerolls with the first picture once it is ready.
                if self.starting.swap(false, Ordering::AcqRel) {
                    std::thread::sleep(PICTURE_STARTS);
                }
                Ok(gst::FlowSuccess::Ok)
            }
        }

        impl DrawnPicture {
            /// The picture at `time` reached the sink, with the segment its player handed on.
            fn arrived(&self, pad: &gst::Pad, time: gst::ClockTime) {
                let sink = self.obj();
                let Some(event) = pad.sticky_event::<gst::event::Segment>(0) else {
                    return;
                };
                let Some(segment) = event.segment().downcast_ref::<gst::ClockTime>().cloned()
                else {
                    return;
                };
                let (Some(stream), Some(running), Some(base)) = (
                    segment.to_stream_time(time),
                    segment.to_running_time(time),
                    sink.base_time(),
                ) else {
                    return;
                };
                // A player tries its sink before it takes it in, and is torn down once its run
                // ends: it is the sink's own while pictures reach it.
                self.player
                    .lock()
                    .get_or_insert_with(|| top_of(sink.upcast_ref()).name().to_string());
                // One a sink that does not play yet prerolls with is due nowhere yet.
                if sink.current_state() != gst::State::Playing {
                    return;
                }
                self.pictures.lock().push(Arrived {
                    stream,
                    segment: event.seqnum(),
                    due: base + running + sink.latency(),
                });
            }
        }
    }

    /// What the output's mixer took of one stream, on one of its inputs.
    struct Mixed {
        pad: gst::Pad,
        /// The player the stream came from.
        player: String,
        /// The output's base time once it played, and its running times where the first block
        /// the mixer took of the stream starts and the last one ends.
        base: gst::ClockTime,
        from: gst::ClockTime,
        until: gst::ClockTime,
        /// When the stream left the mixer: its end reached it, or its feed let go of it.
        left: Arc<Mutex<Option<Instant>>>,
        /// When the player's sound reached its own end.
        player_ended: Arc<Mutex<Option<Instant>>>,
    }

    /// Keeps what the mixer's input `pad` takes of each stream. A feed hands its player's
    /// blocks on in a thread named after the player.
    fn watch_mixer_input(
        pad: &gst::Pad,
        mixed: &Arc<Mutex<Vec<Mixed>>>,
        pictures: &Option<Arc<DrawnPictures>>,
    ) {
        let (mixed, pictures) = (Arc::clone(mixed), pictures.clone());
        pad.add_probe(
            gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
            move |pad, info| {
                let mut mixed = mixed.lock();
                let known = mixed.iter().rposition(|input| &input.pad == pad);
                if let Some(event) = info.event() {
                    if event.type_() == gst::EventType::Eos
                        && let Some(known) = known
                    {
                        mixed[known].left.lock().get_or_insert_with(Instant::now);
                    }
                    return gst::PadProbeReturn::Ok;
                }
                let times = (pad.sticky_event::<gst::event::Segment>(0))
                    .and_then(|event| event.segment().downcast_ref::<gst::ClockTime>().cloned())
                    .zip(info.buffer())
                    .and_then(|(segment, buffer)| {
                        let start = buffer.pts()?;
                        Some((
                            segment.to_running_time(start)?,
                            segment.to_running_time(start + buffer.duration()?)?,
                        ))
                    });
                let Some((from, until)) = times else {
                    return gst::PadProbeReturn::Ok;
                };
                // The output has its base time once it plays, after it prerolled.
                let base = (pad.parent_element())
                    .and_then(|mixer| mixer.base_time())
                    .unwrap_or_default();
                if let Some(known) = known {
                    mixed[known].until = until;
                    mixed[known].base = base;
                    return gst::PadProbeReturn::Ok;
                }
                let player = (std::thread::current().name())
                    .and_then(|name| name.strip_suffix("-feed"))
                    .unwrap_or_default()
                    .to_string();
                let player_ended = Arc::<Mutex<Option<Instant>>>::default();
                if let Some(feed) = (pictures.as_ref())
                    .and_then(|pictures| pictures.player(&player))
                    .and_then(|bin| bin.by_name(&format!("{player}-feed")))
                    .and_then(|feed| feed.static_pad("sink"))
                {
                    let ended = Arc::clone(&player_ended);
                    feed.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                        if info
                            .event()
                            .is_some_and(|event| event.type_() == gst::EventType::Eos)
                        {
                            ended.lock().get_or_insert_with(Instant::now);
                        }
                        gst::PadProbeReturn::Ok
                    });
                }
                let left = Arc::<Mutex<Option<Instant>>>::default();
                let unlinked = Arc::clone(&left);
                pad.connect_unlinked(move |_, _| {
                    unlinked.lock().get_or_insert_with(Instant::now);
                });
                mixed.push(Mixed {
                    pad: pad.clone(),
                    player,
                    base,
                    from,
                    until,
                    left,
                    player_ended,
                });
                gst::PadProbeReturn::Ok
            },
        );
    }

    /// An engine that plays to a test output, and what that output took.
    struct Rendering {
        engine: GstEngine,
        events: Arc<Mutex<EventMailbox>>,
        samples: Vec<f32>,
        seen: Vec<BackendEvent>,
        /// What the output's mixer took of each stream, in the order it took them.
        mixed: Arc<Mutex<Vec<Mixed>>>,
        /// The output those are taken at.
        watched: Option<gst::Element>,
        /// Where the players show a video's picture.
        pictures: Option<Arc<DrawnPictures>>,
    }

    impl Rendering {
        fn new() -> Self {
            Self::with_picture_host(None)
        }

        /// An engine that shows a video's picture, on sinks that time it as the app's do and
        /// have each first picture ready well after the sound. Its output plays what it takes
        /// a while later, as a device does: a player in the mixer runs as far ahead of what is
        /// heard of it, and its picture is timed by what is heard.
        fn showing_pictures() -> Self {
            Self::with_picture_host(Some(Arc::new(DrawnPictures {
                sinks: Mutex::default(),
            })))
        }

        fn with_picture_host(pictures: Option<Arc<DrawnPictures>>) -> Self {
            ensure_gstreamer_initialized().unwrap();
            let events = Arc::new(Mutex::new(EventMailbox::default()));
            let shows = pictures.is_some();
            let host = pictures.clone().map(|host| host as Arc<dyn PictureHost>);
            let mut engine = GstEngine::new(Arc::clone(&events), host);
            engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some("appsink".into()),
                volume: 1.0,
                volume_scale: VolumeScale::Linear,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
            engine.handle_command(BackendCommand::SetPictureEnabled(shows));
            Self {
                engine,
                events,
                samples: Vec::new(),
                seen: Vec::new(),
                mixed: Arc::default(),
                watched: None,
                pictures,
            }
        }

        fn start(&mut self, run: u64, current: ResolvedStream, next: Option<PreparedNext>) {
            self.start_at(run, current, next, 0, 0);
        }

        fn start_at(
            &mut self,
            run: u64,
            current: impl Into<PreparedStream>,
            next: Option<PreparedNext>,
            start_position_millis: u64,
            skip_fade_millis: u64,
        ) {
            self.engine.handle_command(BackendCommand::Start {
                run: RunId::new(run),
                current: current.into(),
                next,
                start_position_millis,
                playback_rate: 1.0,
                skip_fade_millis,
                fade_in_millis: 0,
            });
            // The output opened for the stream, and plays once a player's first block reaches
            // it.
            if self.pictures.is_some() {
                let output =
                    (self.engine.session.output()).expect("the output opens as the stream starts");
                top_of(&output)
                    .downcast::<gst::Pipeline>()
                    .expect("the output plays in a pipeline")
                    .set_latency(OUTPUT_HOLDS);
            }
        }

        /// Runs the engine until `done` says so, taking what the output is handed.
        fn run(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !done(self) {
                self.engine.poll_bus();
                self.engine.tick();
                if let Some(sink) = self
                    .engine
                    .session
                    .output()
                    .and_then(|output| output.downcast::<gstreamer_app::AppSink>().ok())
                {
                    if self.watched.as_ref() != Some(sink.upcast_ref()) {
                        self.watch(sink.upcast_ref());
                    }
                    while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
                        let map = sample.buffer().unwrap().map_readable().unwrap();
                        self.samples.extend(
                            map.as_slice()
                                .chunks_exact(4)
                                .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                        );
                    }
                }
                for event in self.events.lock().drain() {
                    if let BackendEvent::Error { error, .. } = &event {
                        panic!("{what}: {error:?}");
                    }
                    self.seen.push(event);
                }
                assert!(
                    Instant::now() < deadline,
                    "{what}: timed out with {} samples",
                    self.samples.len()
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Keeps what reaches `output` and its mixer.
        fn watch(&mut self, output: &gst::Element) {
            let mixer = (top_of(output).downcast::<gst::Bin>().ok()).and_then(|session| {
                session
                    .iterate_recurse()
                    .into_iter()
                    .flatten()
                    .find(|element| {
                        element
                            .factory()
                            .is_some_and(|factory| factory.name() == "audiomixer")
                    })
            });
            if let Some(mixer) = mixer {
                for pad in mixer.sink_pads() {
                    watch_mixer_input(&pad, &self.mixed, &self.pictures);
                }
                let (mixed, pictures) = (Arc::clone(&self.mixed), self.pictures.clone());
                mixer.connect_pad_added(move |_, pad| {
                    if pad.direction() == gst::PadDirection::Sink {
                        watch_mixer_input(pad, &mixed, &pictures);
                    }
                });
            }
            self.watched = Some(output.clone());
        }

        fn ended(&self, run: u64) -> bool {
            self.seen.iter().any(
                |event| matches!(event, BackendEvent::Ended { run: ended } if ended.get() == run),
            )
        }

        fn transitioned(&self, to: u64) -> bool {
            self.seen.iter().any(
                |event| matches!(event, BackendEvent::Transitioned { new_run, .. } if new_run.get() == to),
            )
        }
    }

    /// Where what played first differs from what was expected, short enough to read.
    /// Whether `rest`, what a held output played after its last stream, is the silence it
    /// goes on with in IEC 61937 bursts: pause bursts, `period` frames each.
    fn pause_bursts_only(rest: &[u8], period: usize) -> bool {
        rest.chunks(period * 4).all(|burst| {
            burst.len() == period * 4 && burst[..8] == [0x72, 0xF8, 0x1F, 0x4E, 3, 0, 32, 0]
        })
    }

    fn difference<T: PartialEq + Copy + std::fmt::Debug>(
        played: &[T],
        expected: &[T],
    ) -> Option<String> {
        let at = played
            .iter()
            .zip(expected)
            .position(|(played, expected)| played != expected)
            .or_else(|| {
                (played.len() != expected.len()).then(|| played.len().min(expected.len()))
            })?;
        let around = |samples: &[T]| {
            samples[at.saturating_sub(2).min(samples.len())..(at + 3).min(samples.len())].to_vec()
        };
        Some(format!(
            "at {at}: {:?} played, {:?} expected; {} played of {}",
            around(played),
            around(expected),
            played.len(),
            expected.len()
        ))
    }

    fn level(samples: &[i16]) -> Vec<f32> {
        samples
            .iter()
            .map(|sample| f32::from(*sample) / 32768.0)
            .collect()
    }

    /// Serves the files of `directory` over HTTP with byte ranges, as Rufin's file server
    /// serves a share's, and returns its address.
    fn serve_ranges(directory: &std::path::Path) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let directory = directory.to_owned();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let directory = directory.clone();
                std::thread::spawn(move || {
                    use std::io::BufRead;
                    let mut reader = std::io::BufReader::new(&socket);
                    let (mut request, mut range) = (String::new(), None);
                    reader.read_line(&mut request).unwrap();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() <= 2 {
                            break;
                        }
                        if let Some((start, end)) = line
                            .to_ascii_lowercase()
                            .strip_prefix("range: bytes=")
                            .and_then(|range| range.trim().split_once('-'))
                        {
                            range = Some((start.parse::<usize>().unwrap(), end.parse().ok()));
                        }
                    }
                    let name = request.split_whitespace().nth(1).unwrap();
                    let body = std::fs::read(directory.join(name.trim_start_matches('/'))).unwrap();
                    let last = body.len() - 1;
                    let (start, end) = range
                        .map_or((0, last), |(start, end): (_, Option<usize>)| {
                            (start, end.unwrap_or(last).min(last))
                        });
                    let status = match range {
                        Some(_) => format!(
                            "206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}",
                            body.len()
                        ),
                        None => "200 OK".into(),
                    };
                    let mut socket = &socket;
                    let _ = write!(
                        socket,
                        "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n",
                        end + 1 - start
                    );
                    let _ = socket.write_all(&body[start..=end]);
                });
            }
        });
        address
    }

    /// FLAC, DSF, DSDIFF and Monkey's Audio streamed from a server, as a share's files are,
    /// seek where the file itself does, forward and back to the start. Their parsers seek
    /// only by reading elsewhere in the stream; FFmpeg demuxes the last three.
    #[test]
    fn a_streamed_file_seeks_where_its_file_does() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        // Noise, so that no two places play alike, and more of it than a few megabytes of
        // memory hold, so that a seek back reads what came long before.
        let mut state = 0x2545_f491_u32;
        let mut noise = |length: usize| {
            (0..length)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state as u8
                })
                .collect::<Vec<_>>()
        };
        // Eight seconds of DSD64.
        let (left, right) = (noise(705 * 4096), noise(705 * 4096));
        write_dsf(&directory.path().join("noise.dsf"), &left, &right);
        write_dff(&directory.path().join("noise.dff"), &noise(2 * 705 * 4096));
        std::fs::write(
            directory.path().join("steps.ape"),
            include_bytes!("../tests/fixtures/steps.ape"),
        )
        .unwrap();
        let flac = gst::parse::launch(
            "audiotestsrc wave=white-noise volume=0.8 num-buffers=300 samplesperbuffer=4800 \
             ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! flacenc ! filesink name=file",
        )
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
        // A property, as the launch syntax would read a Windows path's backslashes as escapes.
        flac.by_name("file")
            .unwrap()
            .set_property("location", directory.path().join("noise.flac"));
        flac.set_state(gst::State::Playing).unwrap();
        flac.bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(30), &[gst::MessageType::Eos])
            .unwrap();
        flac.set_state(gst::State::Null).unwrap();
        let address = serve_ranges(directory.path());
        let bits = |samples: &[f32]| {
            samples
                .iter()
                .map(|sample| sample.to_bits())
                .collect::<Vec<_>>()
        };
        for (name, target) in [
            ("noise.flac", 25_000),
            ("noise.dsf", 6_000),
            ("noise.dff", 6_000),
            ("steps.ape", 16_850),
        ] {
            let file = gst::glib::filename_to_uri(directory.path().join(name), None).unwrap();
            // What the file plays from `start`, after its first eighth of a second of the
            // output's 8 kHz stereo: a DSD filter carries some of what it played before a seek
            // over into it.
            let from_file = |start| {
                let mut reference = Rendering::new();
                reference.start_at(1, ResolvedStream::new(file.as_str()), None, start, 0);
                reference.run(&format!("{name} from its file"), |rendering| {
                    rendering.samples.len() >= 5_024
                });
                bits(&reference.samples[1_024..5_024])
            };
            let mut streamed = Rendering::new();
            streamed.start(1, ResolvedStream::new(format!("{address}/{name}")), None);
            streamed.run(&format!("{name} streamed"), |rendering| {
                rendering.samples.len() >= 4_000
            });
            assert!(
                streamed
                    .seen
                    .iter()
                    .any(|event| matches!(event, BackendEvent::Seekable { seekable: true, .. })),
                "{name} streamed is not seekable"
            );
            // Forward, then back to the start as a track that starts while another plays
            // seeks. Each seek comes once a second of the stream has played, as a listener's
            // does, not while its start still settles.
            let mut settled_from = 0;
            for target in [target, 0] {
                streamed.run(
                    &format!("{name} before the seek to {target} ms"),
                    |rendering| rendering.samples.len() >= settled_from + 16_000,
                );
                let sought = streamed.samples.len();
                settled_from = sought;
                streamed.engine.handle_command(BackendCommand::Seek {
                    run: RunId::new(1),
                    position_millis: target,
                });
                streamed.run(
                    &format!("{name} after the seek to {target} ms"),
                    |rendering| rendering.samples.len() >= sought + 5_024,
                );
                let expected = from_file(target);
                let played = bits(&streamed.samples[sought..]);
                if played.get(1_024..5_024) != Some(expected.as_slice()) {
                    // Where the file's sound turned up, if it did: before or after the place
                    // the seek should have brought it to.
                    let found = played
                        .windows(expected.len())
                        .position(|window| window == expected.as_slice());
                    panic!(
                        "{name}: the seek to {target} ms played elsewhere than the file's: its \
                         sound came {found:?} samples after the seek, not 1024"
                    );
                }
            }
        }
    }

    /// A faster speed plays fewer samples: with the pitch kept the tone stays, without it the
    /// tone rises with the speed. The mixer plays every stream at one rate, so the speed is
    /// applied before it either way.
    #[test]
    fn a_speed_plays_shorter_with_or_without_its_pitch() {
        let directory = tempfile::tempdir().unwrap();
        // 200 Hz at 8 kHz: forty frames a cycle.
        let tone = (0..16_000)
            .map(|index| {
                ((index as f64 / 40.0 * std::f64::consts::TAU).sin() * 8_192.0).round() as i16
            })
            .collect::<Vec<_>>();
        for (preserve_pitch, cycle) in [(false, 32.0), (true, 40.0)] {
            let mut rendering = Rendering::new();
            rendering
                .engine
                .handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                    audio_output: Some("appsink".into()),
                    volume: 1.0,
                    volume_scale: VolumeScale::Linear,
                    fade_on_status_change: false,
                    preserve_pitch,
                    ..BackendAudioSettings::default()
                }));
            rendering.engine.handle_command(BackendCommand::Start {
                run: RunId::new(1),
                current: wave_of(directory.path(), "tone.wav", &tone).into(),
                next: None,
                start_position_millis: 0,
                playback_rate: 1.25,
                skip_fade_millis: 0,
                fade_in_millis: 0,
            });
            rendering.run("the faster tone", |rendering| rendering.ended(1));
            let samples = &rendering.samples;
            assert!(
                (12_400..=13_200).contains(&samples.len()),
                "pitch kept {preserve_pitch}: {} frames played of 16000 at 1.25",
                samples.len()
            );
            let middle = &samples[2_000..10_000];
            let rises = middle
                .windows(2)
                .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                .count();
            let measured = middle.len() as f64 / rises as f64;
            assert!(
                (measured - cycle).abs() < 1.0,
                "pitch kept {preserve_pitch}: a cycle lasts {measured} frames, not {cycle}"
            );
            let position = rendering.seen.iter().rev().find_map(|event| match event {
                BackendEvent::Position { millis, .. } => Some(*millis),
                _ => None,
            });
            assert!(
                position.is_none_or(|position| position <= 2_000),
                "pitch kept {preserve_pitch}: the position ran to {position:?}"
            );
        }
    }

    /// A track measured while it plays: its gain moves to the measured one over a few
    /// seconds, without a step and without a stop.
    #[test]
    fn a_gain_measured_while_the_track_plays_comes_in_slowly() {
        let directory = tempfile::tempdir().unwrap();
        let gain = |db: f64| TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: None,
                true_peak: None,
                replay_gain_db: Some(db),
                replay_gain_peak: None,
            })),
            album: None,
        };
        let mut rendering = Rendering::new();
        let stream = wave_of(directory.path(), "tone.wav", &[8_192; 48_000]);
        rendering.engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: PreparedStream::new(stream, None),
            next: None,
            start_position_millis: 0,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 0,
        });
        rendering.run("the start of the track", |rendering| {
            rendering.samples.len() >= 4_000
        });
        rendering
            .engine
            .handle_command(BackendCommand::SetLoudness {
                run: RunId::new(1),
                loudness: Some(gain(-6.0)),
            });
        rendering.run("the rest of the track", |rendering| rendering.ended(1));
        let samples = &rendering.samples;
        assert_eq!(samples.len(), 48_000, "the track did not play whole");
        let (full, lowered) = (0.25_f32, 0.25 * 10_f32.powf(-6.0 / 20.0));
        assert!((samples[0] - full).abs() < 0.0001);
        assert!(
            (samples.last().unwrap() - lowered).abs() < 0.0005,
            "the track ends at {}, not {lowered}",
            samples.last().unwrap()
        );
        let step = samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(step < 0.0001, "the gain stepped by {step}");
        // Three seconds of the track's own time at 8 kHz.
        let moving = samples
            .iter()
            .filter(|sample| {
                (**sample - full).abs() > 0.0005 && (**sample - lowered).abs() > 0.0005
            })
            .count();
        assert!(
            (20_000..=24_000).contains(&moving),
            "the gain moved over {moving} frames"
        );
    }

    /// Two files queued on one player, each with silence around its sound: the join plays
    /// each only where its sound is, and the second follows the first on the next sample.
    #[test]
    fn a_join_without_overlap_plays_each_stream_only_where_its_sound_is() {
        let directory = tempfile::tempdir().unwrap();
        let sound = |seed: i32, from: usize, to: usize| {
            (0..16_000)
                .map(|index| match (from..to).contains(&index) {
                    true => ((index as i32 * seed) % 1_997 - 998) as i16 * 16 + 5,
                    false => 0,
                })
                .collect::<Vec<i16>>()
        };
        let (first, second) = (sound(7, 2_000, 12_000), sound(13, 4_000, 16_000));
        let mut rendering = Rendering::new();
        rendering.start_at(
            1,
            wave_of(directory.path(), "first.wav", &first),
            Some(PreparedNext::new(
                RunId::new(2),
                wave_of(directory.path(), "second.wav", &second),
                NextTransition {
                    out_end_millis: Some(1_500),
                    in_start_millis: 500,
                    ..NextTransition::GAPLESS
                },
            )),
            250,
            0,
        );
        rendering.run("the trimmed join", |rendering| rendering.ended(2));
        assert!(rendering.transitioned(2));
        assert!(!rendering.engine.secondary.has_session());
        let expected = [&first[2_000..12_000], &second[4_000..]].concat();
        assert_eq!(rendering.samples.len(), expected.len());
        let wrong = rendering
            .samples
            .iter()
            .zip(level(&expected))
            .position(|(actual, expected)| (actual - expected).abs() > 0.00001);
        assert_eq!(wrong, None, "the join changed or moved a sample");
    }

    /// A track added while the one that plays is paused near its end, once its file was read
    /// to the end, follows it without a gap once it plays on: every frame of both, in order.
    #[test]
    fn a_track_added_while_paused_near_the_end_joins_without_a_gap() {
        let directory = tempfile::tempdir().unwrap();
        // Another value at each frame, so a frame lost, doubled or moved shows.
        let ramp = |from: i32, frames: i32| {
            (from..from + frames)
                .map(|frame| (frame * 7) as i16)
                .collect::<Vec<_>>()
        };
        let (first, second) = (ramp(0, 40_000), ramp(40_000, 8_000));
        let mut rendering = Rendering::new();
        rendering.start(1, wave_of(directory.path(), "first.wav", &first), None);
        // The file was read to its end and nothing follows yet. Its end is still before the
        // decoder's output, which takes the stream that follows until it has passed.
        rendering.run("the first track", |rendering| {
            (rendering.seen.iter())
                .any(|event| matches!(event, BackendEvent::NextNeeded { run } if run.get() == 1))
        });
        let heard = rendering.samples.len();
        rendering
            .engine
            .handle_command(BackendCommand::Pause { run: RunId::new(1) });
        rendering.run("the pause", |rendering| {
            !rendering.engine.primary.is_playing()
        });
        rendering
            .engine
            .handle_command(BackendCommand::PrepareNext {
                current_run: RunId::new(1),
                next: Some(PreparedNext::new(
                    RunId::new(2),
                    wave_of(directory.path(), "second.wav", &second),
                    NextTransition::GAPLESS,
                )),
            });
        let paused = Instant::now();
        rendering.run("the paused track", |_| {
            paused.elapsed() >= Duration::from_millis(300)
        });
        rendering
            .engine
            .handle_command(BackendCommand::Play { run: RunId::new(1) });
        rendering.run("the join", |rendering| {
            rendering.ended(2) || rendering.ended(1)
        });
        assert!(
            rendering.transitioned(2) && !rendering.ended(1),
            "the first track ended by itself, paused {heard} frames in: {:?}",
            rendering.seen
        );
        let played = (rendering.samples.iter())
            .map(|sample| (sample * 32_768.0).round() as i16)
            .collect::<Vec<_>>();
        assert_eq!(
            difference(&played, &[first, second].concat()),
            None,
            "the join lost, doubled or moved a frame"
        );
    }

    /// A join that overlaps, as a plan for two tracks with silence around their sound says:
    /// the second starts where its sound does, over the end of the first one's sound, and the
    /// first is left as it is.
    #[test]
    fn a_planned_overlap_joins_the_two_streams_where_their_sound_is() {
        let directory = tempfile::tempdir().unwrap();
        let tone = |from: usize, to: usize| {
            (0..16_000)
                .map(|index| {
                    if (from..to).contains(&index) {
                        8_192
                    } else {
                        0
                    }
                })
                .collect::<Vec<i16>>()
        };
        let mut rendering = Rendering::new();
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &tone(0, 12_000)),
            Some(PreparedNext::new(
                RunId::new(2),
                wave_of(directory.path(), "second.wav", &tone(4_000, 16_000)),
                NextTransition {
                    overlap_millis: 500,
                    fade_out_millis: 0,
                    fade_in_millis: 500,
                    out_end_millis: Some(1_500),
                    in_start_millis: 500,
                },
            )),
        );
        rendering.run("the planned overlap", |rendering| rendering.ended(2));
        let full = 0.25_f32;
        let samples = &rendering.samples;
        // Never the silence around either sound, and never quieter than one stream alone.
        let quiet = samples.iter().position(|sample| *sample < full - 0.001);
        assert_eq!(
            quiet, None,
            "silence played, or a stream was faded that should not be"
        );
        let loudest = samples.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            (full * 1.9..=full * 2.0 + 0.001).contains(&loudest),
            "the second stream did not come up under the first: {loudest}"
        );
        // The first plays a second alone, the second a second and a half from its sound's
        // start: the overlap takes half a second of both, less a block or two of start. A
        // fade's first frame is silent.
        let joined = samples.iter().position(|sample| *sample > full + 0.00002);
        assert!(
            joined.is_some_and(|joined| (8_000..8_900).contains(&joined)),
            "the overlap started at {joined:?}"
        );
        let whole = joined.unwrap() + 12_000;
        assert!(
            samples.len().abs_diff(whole) <= 2,
            "{} frames played, the two sounds joined are {whole}",
            samples.len()
        );
    }

    /// The level of the sound in the streams of a join.
    const JOIN_SOUND: i16 = 8_192;
    /// The first stream of a join: three seconds of sound, then a second and a half of
    /// silence, as a video's credits or a track's run-out have.
    const FIRST_SOUND: usize = 24_000;
    const FIRST_LENGTH: usize = 36_000;
    /// Where the first stream starts: far enough from its join that the stream that follows
    /// has started by then, picture and all, as the engine starts it well ahead of a join.
    /// Its sound ends inside one of the output's blocks, as a track's does: the mixer waits
    /// there for the rest of that block.
    const FIRST_START_MILLIS: u64 = 610;
    /// The second: half a second of silence, then a second of sound.
    const SECOND_SILENCE: usize = 4_000;
    const SECOND_LENGTH: usize = 12_000;
    /// Every pairing of a video and a sound file, as the first and the second stream.
    const JOIN_PAIRS: [(bool, bool); 4] =
        [(true, true), (true, false), (false, true), (false, false)];

    /// The two streams of a join, each a video or a sound file as `videos` says.
    fn join_streams(
        directory: &std::path::Path,
        videos: (bool, bool),
    ) -> (PreparedStream, PreparedStream) {
        let first = (0..FIRST_LENGTH)
            .map(|index| if index < FIRST_SOUND { JOIN_SOUND } else { 0 })
            .collect::<Vec<_>>();
        let second = (0..SECOND_LENGTH)
            .map(|index| {
                if index < SECOND_SILENCE {
                    0
                } else {
                    JOIN_SOUND
                }
            })
            .collect::<Vec<_>>();
        let file = |video: bool, name: &str, samples: &[i16]| {
            if video {
                clip_of(directory, &format!("{name}.mkv"), samples)
            } else {
                wave_of(directory, &format!("{name}.wav"), samples).into()
            }
        };
        (
            file(videos.0, "first", &first),
            file(videos.1, "second", &second),
        )
    }

    /// `plan` cut to the sound of the streams of a join, as a plan for analysed tracks is.
    fn cut_to_sound(plan: NextTransition) -> NextTransition {
        NextTransition {
            out_end_millis: Some(FIRST_SOUND as u64 / 8),
            in_start_millis: SECOND_SILENCE as u64 / 8,
            ..plan
        }
    }

    /// What every output is owed of a join: `planned` frames, as much of each stream as the
    /// join plays; where the plan cuts the silence around their sound, none of it, and the
    /// stream cut leaving the mixer before its player ends; and each video's pictures.
    /// `starts` says where in its stream each stream the mixer takes starts, in the order it
    /// takes them.
    fn join_played_as_owed(
        rendering: &Rendering,
        planned: Option<usize>,
        cut: bool,
        starts: &[u64],
    ) -> Result<(), String> {
        let mut problems = Vec::new();
        let played = rendering.samples.len();
        if let Some(planned) = planned
            && played.abs_diff(planned) > 800
        {
            problems.push(format!("{played} frames played, the join plays {planned}"));
        }
        let level = f32::from(JOIN_SOUND) / 32_768.0;
        if cut
            && let Some(at) = rendering
                .samples
                .iter()
                .position(|sample| *sample < level / 2.0)
        {
            problems.push(format!("silence played at frame {at} of {played}"));
        }
        if cut {
            problems.extend(cut_left_the_mixer(rendering));
        }
        problems.extend(pictures_shown_as_owed(rendering, starts));
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// A stream cut where nothing follows it on its player leaves the mixer before its player
    /// gets to its own end: the mixer waits for every stream in it, and what the player
    /// decodes after the cut comes no faster than it plays where a picture holds the player to
    /// the clock. It leaves by its end where its sound ends, or as the engine lets go of its
    /// player. A stream that follows on the same player continues on its input.
    fn cut_left_the_mixer(rendering: &Rendering) -> Option<String> {
        let mixed = rendering.mixed.lock();
        let [cut, _, ..] = mixed.as_slice() else {
            return None;
        };
        let (left, player_ended) = (*cut.left.lock(), *cut.player_ended.lock());
        match (left, player_ended) {
            (Some(left), player_ended) if player_ended.is_none_or(|player| left < player) => None,
            (Some(_), _) => {
                Some("the stream cut stayed in the mixer until its player ended".into())
            }
            (None, _) => Some("the stream cut never left the mixer".into()),
        }
    }

    /// How far from its sound a picture may be due: well past how long a machine busy with
    /// other work holds a thread back, and well short of a picture that holds while the
    /// sound goes on.
    const PICTURE_DRIFT: gst::ClockTime = gst::ClockTime::from_mseconds(500);

    /// What each video's pictures are owed where it plays: each one shown while its sink
    /// plays is due within `PICTURE_DRIFT` of its sound, and one whose sound is cut has none
    /// to meet. `starts` says where in its stream each stream the mixer takes starts.
    fn pictures_shown_as_owed(rendering: &Rendering, starts: &[u64]) -> Vec<String> {
        let Some(pictures) = &rendering.pictures else {
            return Vec::new();
        };
        let (shown, mixed) = (pictures.shown(), rendering.mixed.lock());
        let latency = (rendering.watched.as_ref())
            .and_then(|output| output.downcast_ref::<gstreamer_app::gst_base::BaseSink>())
            .map(|output| {
                use gstreamer_app::gst_base::prelude::*;
                output.latency()
            })
            .unwrap_or_default();
        let mut problems = Vec::new();
        for sink in &shown {
            for stream in &sink.streams {
                let first = stream[0].stream;
                let off = (stream.iter())
                    .filter_map(|picture| {
                        let (input, start) =
                            (mixed.iter().zip(starts)).find_map(|(input, start)| {
                                let start = gst::ClockTime::from_mseconds(*start);
                                (input.player == sink.player
                                    && picture.stream >= start
                                    && picture.stream < start + (input.until - input.from))
                                    .then_some((input, start))
                            })?;
                        let sound = input.base + input.from + (picture.stream - start) + latency;
                        let off = picture.due.nseconds() as i64 - sound.nseconds() as i64;
                        (off.unsigned_abs() > PICTURE_DRIFT.nseconds())
                            .then(|| format!("{} ({}ms)", picture.stream, off / 1_000_000))
                    })
                    .collect::<Vec<_>>();
                if !off.is_empty() {
                    problems.push(format!(
                        "the pictures of the stream from {first} were due away from their sound \
                         at {} (how much later)",
                        off.join(", ")
                    ));
                }
            }
        }
        problems
    }

    /// Plays the join `plan` asks for between streams that are videos or not as `videos`
    /// says, and holds the output to what it is owed.
    fn join_plays_through(plan: NextTransition, videos: (bool, bool)) -> Result<(), String> {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = join_streams(directory.path(), videos);
        let mut rendering = Rendering::showing_pictures();
        rendering.start_at(
            1,
            first,
            Some(PreparedNext::new(RunId::new(2), second, plan)),
            FIRST_START_MILLIS,
            0,
        );
        rendering.run("the join", |rendering| rendering.ended(2));
        let first_end = plan
            .out_end_millis
            .map_or(FIRST_LENGTH, |end| end as usize * 8);
        let planned = first_end - FIRST_START_MILLIS as usize * 8 + SECOND_LENGTH
            - plan.in_start_millis as usize * 8
            - plan.overlap_millis as usize * 8;
        join_played_as_owed(
            &rendering,
            Some(planned),
            plan.out_end_millis.is_some(),
            &[FIRST_START_MILLIS, plan.in_start_millis],
        )
    }

    /// Runs `case` for every pairing of a video and a sound file, and fails with each pairing
    /// that does not play through.
    fn every_join_pair(what: &str, case: impl Fn((bool, bool)) -> Result<(), String>) {
        let kind = |video: bool| if video { "a video" } else { "a sound file" };
        let failures = JOIN_PAIRS
            .into_iter()
            .filter_map(|videos| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(videos)))
                    .unwrap_or_else(|panic| {
                        Err((panic.downcast_ref::<String>().cloned())
                            .or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string()))
                            .unwrap_or_default())
                    })
                    .err()
                    .map(|problem| format!("{} to {}: {problem}", kind(videos.0), kind(videos.1)))
            })
            .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{what}:\n{}", failures.join("\n"));
    }

    #[test]
    fn a_gapless_join_plays_through_between_videos_and_sound_files() {
        every_join_pair("a gapless join", |videos| {
            join_plays_through(NextTransition::GAPLESS, videos)
        });
    }

    #[test]
    fn a_gapless_join_cut_to_the_sound_plays_through_between_videos_and_sound_files() {
        every_join_pair("a gapless join cut to the sound", |videos| {
            join_plays_through(cut_to_sound(NextTransition::GAPLESS), videos)
        });
    }

    /// Everything a stream output sent, once it stopped sending, with the headers it began with.
    fn stream_bytes(
        chunks: &mut tokio::sync::broadcast::Receiver<playback::StreamChunk>,
    ) -> (Vec<u8>, usize) {
        let mut bytes = Vec::new();
        let mut headers = 0;
        let mut quiet_since = Instant::now();
        while quiet_since.elapsed() < Duration::from_millis(1_500) {
            match chunks.try_recv() {
                Ok(playback::StreamChunk::Header(header)) => {
                    headers += 1;
                    bytes.extend_from_slice(&header);
                    quiet_since = Instant::now();
                }
                Ok(playback::StreamChunk::Media(media)) => {
                    bytes.extend_from_slice(&media);
                    quiet_since = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        (bytes, headers)
    }

    /// Decodes what a stream output sent, header first, to its samples.
    fn decoded_stream(bytes: Vec<u8>) -> Vec<i16> {
        let pipeline = gst::parse::launch(
            "appsrc name=input ! decodebin ! audioconvert dithering=none ! \
             audio/x-raw,format=S16LE,channels=1 ! appsink name=output sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let input = pipeline
            .by_name("input")
            .unwrap()
            .downcast::<gstreamer_app::AppSrc>()
            .unwrap();
        let output = pipeline
            .by_name("output")
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        input.push_buffer(gst::Buffer::from_slice(bytes)).unwrap();
        input.end_of_stream().unwrap();
        pulled(&pipeline, &output)
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes(bytes.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn a_stream_output_carries_a_gapless_join_sample_for_sample() {
        let stream = playback::streams().open(
            playback::StreamKind::Browser,
            "engine-test",
            "Test".into(),
            playback::StreamFormat {
                codec: library::AudioCodec::Flac,
                fragmented: true,
            },
        );
        let (_, mut chunks) = stream.subscribe();
        // Every sample differs from its neighbours, so a gap or a repeat moves all that
        // follows.
        let ramp = |length: usize, phase: usize| {
            (0..length)
                .map(|index| ((index + phase) % 4_000) as i16 * 4 - 8_000)
                .collect::<Vec<_>>()
        };
        let (first, second) = (ramp(16_000, 0), ramp(12_000, 1_234));
        let directory = tempfile::tempdir().unwrap();
        let mut rendering = Rendering::new();
        rendering
            .engine
            .handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some(stream.output().id.clone()),
                volume: 1.0,
                volume_scale: VolumeScale::Linear,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &first),
            Some(PreparedNext::new(
                RunId::new(2),
                wave_of(directory.path(), "second.wav", &second),
                NextTransition::GAPLESS,
            )),
        );
        rendering.run("the stream", |rendering| rendering.ended(2));
        let (bytes, headers) = stream_bytes(&mut chunks);
        assert_eq!(
            headers, 1,
            "the stream starts once and runs on across the join"
        );
        let played = decoded_stream(bytes);
        let expected = [first, second].concat();
        assert!(
            played.len() >= expected.len() - 4_000,
            "the stream carried {} of {} samples",
            played.len(),
            expected.len()
        );
        let first_off = (played.iter().zip(&expected))
            .position(|(played, expected)| played.abs_diff(*expected) > 1);
        assert_eq!(first_off, None, "the stream differs from what played");
    }

    #[test]
    fn a_stream_output_runs_on_into_a_track_at_another_rate() {
        let stream = playback::streams().open(
            playback::StreamKind::Browser,
            "engine-test-rate",
            "Test".into(),
            playback::StreamFormat {
                codec: library::AudioCodec::Flac,
                fragmented: true,
            },
        );
        let (_, mut chunks) = stream.subscribe();
        let ramp = |length: usize| {
            (0..length)
                .map(|index| (index % 4_000) as i16 * 4 - 8_000)
                .collect::<Vec<_>>()
        };
        let (first, second) = (ramp(16_000), ramp(24_000));
        let directory = tempfile::tempdir().unwrap();
        // The second track is at twice the first's rate.
        let faster = wave_of(directory.path(), "second.wav", &second);
        let path = directory.path().join("second.wav");
        let mut wav = std::fs::read(&path).unwrap();
        wav[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
        wav[28..32].copy_from_slice(&32_000_u32.to_le_bytes());
        std::fs::write(&path, wav).unwrap();
        let mut rendering = Rendering::new();
        rendering
            .engine
            .handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some(stream.output().id.clone()),
                volume: 1.0,
                volume_scale: VolumeScale::Linear,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &first),
            Some(PreparedNext::new(
                RunId::new(2),
                faster,
                NextTransition::GAPLESS,
            )),
        );
        rendering.run("the stream", |rendering| rendering.ended(2));
        // Each header begins a part the page plays on from.
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut quiet_since = Instant::now();
        while quiet_since.elapsed() < Duration::from_millis(1_500) {
            match chunks.try_recv() {
                Ok(playback::StreamChunk::Header(header)) => {
                    parts.push(header.to_vec());
                    quiet_since = Instant::now();
                }
                Ok(playback::StreamChunk::Media(media)) => {
                    parts.last_mut().unwrap().extend_from_slice(&media);
                    quiet_since = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert_eq!(
            parts.len(),
            2,
            "a new header starts the sound at the new rate"
        );
        let played = parts.into_iter().map(decoded_stream).collect::<Vec<_>>();
        for (part, expected) in played.iter().zip([&first, &second]) {
            assert!(
                part.len() >= expected.len() - 4_000,
                "a part carried {} of {} samples",
                part.len(),
                expected.len()
            );
        }
    }

    #[test]
    fn a_stream_output_runs_on_into_a_track_with_another_channel_count() {
        let stream = playback::streams().open(
            playback::StreamKind::Browser,
            "engine-test-channels",
            "Test".into(),
            playback::StreamFormat {
                codec: library::AudioCodec::Flac,
                fragmented: true,
            },
        );
        let (_, mut chunks) = stream.subscribe();
        let ramp = |length: usize| {
            (0..length)
                .map(|index| (index % 4_000) as i16 * 4 - 8_000)
                .collect::<Vec<_>>()
        };
        let (first, second) = (ramp(16_000), ramp(24_000));
        let directory = tempfile::tempdir().unwrap();
        // The first track is stereo, the second mono.
        let stereo = wave_of(directory.path(), "first.wav", &first);
        let path = directory.path().join("first.wav");
        let mut wav = std::fs::read(&path).unwrap();
        wav[22..24].copy_from_slice(&2_u16.to_le_bytes());
        wav[28..32].copy_from_slice(&32_000_u32.to_le_bytes());
        wav[32..34].copy_from_slice(&4_u16.to_le_bytes());
        std::fs::write(&path, wav).unwrap();
        let mut rendering = Rendering::new();
        rendering
            .engine
            .handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some(stream.output().id.clone()),
                volume: 1.0,
                volume_scale: VolumeScale::Linear,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
        rendering.start(
            1,
            stereo,
            Some(PreparedNext::new(
                RunId::new(2),
                wave_of(directory.path(), "second.wav", &second),
                NextTransition::GAPLESS,
            )),
        );
        rendering.run("the stream", |rendering| rendering.ended(2));
        // Each header begins a part the page plays on from.
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut quiet_since = Instant::now();
        while quiet_since.elapsed() < Duration::from_millis(1_500) {
            match chunks.try_recv() {
                Ok(playback::StreamChunk::Header(header)) => {
                    parts.push(header.to_vec());
                    quiet_since = Instant::now();
                }
                Ok(playback::StreamChunk::Media(media)) => {
                    parts.last_mut().unwrap().extend_from_slice(&media);
                    quiet_since = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert_eq!(
            parts.len(),
            2,
            "a new header starts the sound at the new rate"
        );
        let played = parts.into_iter().map(decoded_stream).collect::<Vec<_>>();
        // The stereo track holds half as many frames as samples, each played as one.
        for (part, expected) in played.iter().zip([&first[..first.len() / 2], &second[..]]) {
            assert!(
                part.len() >= expected.len() - 4_000,
                "a part carried {} of {} samples",
                part.len(),
                expected.len()
            );
        }
    }

    #[test]
    fn a_stream_output_runs_on_from_a_video_into_the_next() {
        ensure_gstreamer_initialized().unwrap();
        let stream = playback::streams().open(
            playback::StreamKind::Browser,
            "engine-test-video-join",
            "Test".into(),
            playback::StreamFormat {
                codec: library::AudioCodec::Flac,
                fragmented: true,
            },
        );
        let (_, mut chunks) = stream.subscribe();
        let id = stream.output().id.clone();
        let tone = vec![4_000_i16; 24_000];
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (
            clip_of(directory.path(), "first.mkv", &tone),
            clip_of(directory.path(), "second.mkv", &tone),
        );
        // With the browser's picture host. The clips are too small for an H.264 encoder, so
        // only the sound is checked.
        let events = Arc::new(Mutex::new(EventMailbox::default()));
        let host = super::stream::stream_pictures(&id) as Arc<dyn PictureHost>;
        let mut engine = GstEngine::new(Arc::clone(&events), Some(host));
        engine.handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
            audio_output: Some(id),
            volume: 1.0,
            volume_scale: VolumeScale::Linear,
            fade_on_status_change: false,
            ..BackendAudioSettings::default()
        }));
        engine.handle_command(BackendCommand::SetPictureEnabled(true));
        let mut rendering = Rendering {
            engine,
            events,
            samples: Vec::new(),
            seen: Vec::new(),
            mixed: Arc::default(),
            watched: None,
            pictures: None,
        };
        // A join with a video restarts the session's output; both tracks still arrive whole.
        rendering.start_at(
            1,
            first,
            Some(PreparedNext::new(
                RunId::new(2),
                second,
                NextTransition::GAPLESS,
            )),
            0,
            0,
        );
        rendering.run("the stream", |rendering| rendering.ended(2));
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut quiet_since = Instant::now();
        while quiet_since.elapsed() < Duration::from_millis(1_500) {
            match chunks.try_recv() {
                Ok(playback::StreamChunk::Header(header)) => {
                    parts.push(header.to_vec());
                    quiet_since = Instant::now();
                }
                Ok(playback::StreamChunk::Media(media)) => {
                    parts.last_mut().unwrap().extend_from_slice(&media);
                    quiet_since = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let played: usize = parts
            .into_iter()
            .map(|part| decoded_stream(part).len())
            .sum();
        assert!(
            played >= 2 * tone.len() - 4_000,
            "the stream carried {played} of {} samples",
            2 * tone.len()
        );
    }

    #[test]
    fn a_stream_output_runs_on_through_a_pause_and_a_seek() {
        let stream = playback::streams().open(
            playback::StreamKind::Browser,
            "engine-test-seek",
            "Test".into(),
            playback::StreamFormat {
                codec: library::AudioCodec::Flac,
                fragmented: true,
            },
        );
        let (_, mut chunks) = stream.subscribe();
        let track = (0..24_000)
            .map(|index| (index % 4_000) as i16 * 4 - 8_000)
            .collect::<Vec<_>>();
        let directory = tempfile::tempdir().unwrap();
        let mut rendering = Rendering::new();
        rendering
            .engine
            .handle_command(BackendCommand::ConfigureAudio(BackendAudioSettings {
                audio_output: Some(stream.output().id.clone()),
                volume: 1.0,
                volume_scale: VolumeScale::Linear,
                fade_on_status_change: false,
                ..BackendAudioSettings::default()
            }));
        rendering.start(1, wave_of(directory.path(), "track.wav", &track), None);
        let wait = |rendering: &mut Rendering, what: &str, millis: u64| {
            let until = Instant::now() + Duration::from_millis(millis);
            rendering.run(what, |_| Instant::now() >= until);
        };
        wait(&mut rendering, "the start", 800);
        let run = RunId::new(1);
        rendering
            .engine
            .handle_command(BackendCommand::Pause { run });
        wait(&mut rendering, "the pause", 500);
        rendering
            .engine
            .handle_command(BackendCommand::Play { run });
        wait(&mut rendering, "playing again", 300);
        rendering.engine.handle_command(BackendCommand::Seek {
            run,
            position_millis: 2_000,
        });
        rendering.run("the rest", |rendering| rendering.ended(1));
        let (bytes, headers) = stream_bytes(&mut chunks);
        assert_eq!(headers, 1, "the stream runs on in one timeline");
        let played = decoded_stream(bytes);
        assert!(
            played.len() < track.len(),
            "the seek skipped part of the track: {} of {} samples",
            played.len(),
            track.len()
        );
        // What played last is the track's end, from the place it was sought to.
        let tail = &played[played.len().saturating_sub(2_000)..];
        let found = (16_000..=track.len() - tail.len()).any(|start| {
            (tail.iter().zip(&track[start..])).all(|(played, track)| played.abs_diff(*track) <= 1)
        });
        assert!(found, "the stream's end differs from the track's");
    }

    #[test]
    fn a_crossfade_plays_through_between_videos_and_sound_files() {
        every_join_pair("a crossfade", |videos| {
            join_plays_through(NextTransition::crossfade(500), videos)
        });
    }

    #[test]
    fn a_crossfade_cut_to_the_sound_plays_through_between_videos_and_sound_files() {
        every_join_pair("a crossfade cut to the sound", |videos| {
            join_plays_through(cut_to_sound(NextTransition::crossfade(500)), videos)
        });
    }

    /// The engine gets to a crossfade late, as a busy system has it, over the moment its
    /// overlap starts: the overlap still starts where the plan has it, and plays whole.
    #[test]
    fn a_crossfade_plays_its_whole_overlap_when_the_engine_is_late() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = join_streams(directory.path(), (false, false));
        let plan = NextTransition::crossfade(500);
        let mut rendering = Rendering::new();
        rendering.start_at(
            1,
            first,
            Some(PreparedNext::new(RunId::new(2), second, plan)),
            FIRST_START_MILLIS,
            0,
        );
        // The engine sets an overlap up by what its player has handed on, which runs ahead of
        // what is heard: it is late from just before that reaches where the overlap starts.
        let overlap_starts =
            gst::ClockTime::from_mseconds(FIRST_LENGTH as u64 / 8 - plan.overlap_millis);
        rendering.run("the first stream", |rendering| {
            (rendering.engine.active_pipeline().joins_at())
                .is_some_and(|handed| handed + gst::ClockTime::from_mseconds(100) >= overlap_starts)
        });
        std::thread::sleep(Duration::from_millis(400));
        rendering.run("the join", |rendering| rendering.ended(2));
        let planned = FIRST_LENGTH - FIRST_START_MILLIS as usize * 8 + SECOND_LENGTH
            - plan.overlap_millis as usize * 8;
        if let Err(problem) =
            join_played_as_owed(&rendering, Some(planned), false, &[FIRST_START_MILLIS, 0])
        {
            panic!("{problem}");
        }
    }

    /// A video played from its start or from further on, whose picture is ready well after
    /// its sound: its pictures keep to its sound.
    #[test]
    fn a_video_plays_through_from_where_it_starts() {
        let failures = [0, FIRST_START_MILLIS]
            .into_iter()
            .filter_map(|start| {
                let directory = tempfile::tempdir().unwrap();
                let (video, _) = join_streams(directory.path(), (true, false));
                let mut rendering = Rendering::showing_pictures();
                rendering.start_at(1, video, None, start, 0);
                rendering.run("the video", |rendering| rendering.samples.len() >= 8_000);
                join_played_as_owed(&rendering, None, false, &[start])
                    .err()
                    .map(|problem| format!("from {start} ms: {problem}"))
            })
            .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Another track is asked for just before the sound of the one that plays ends, where
    /// the join that was planned cuts it: the fade it makes way with is cut short there. The
    /// track asked for fades in from silence once its player is ready, which can be after
    /// the cut: the sound is owed until it is asked for, and from where it has faded in.
    #[test]
    fn a_skip_just_before_the_sound_is_cut_plays_through_between_videos_and_sound_files() {
        every_join_pair("a skip just before the sound is cut", |videos| {
            let directory = tempfile::tempdir().unwrap();
            let (first, second) = join_streams(directory.path(), videos);
            let mut rendering = Rendering::showing_pictures();
            rendering.start_at(
                1,
                first,
                Some(PreparedNext::new(
                    RunId::new(2),
                    second.clone(),
                    cut_to_sound(NextTransition::GAPLESS),
                )),
                FIRST_START_MILLIS,
                0,
            );
            let asked_at = (FIRST_SOUND as u64 / 8 - FIRST_START_MILLIS - 250) as usize * 8;
            rendering.run("the first stream", |rendering| {
                rendering.samples.len() >= asked_at
            });
            rendering.engine.handle_command(BackendCommand::Start {
                run: RunId::new(3),
                current: second,
                next: None,
                start_position_millis: SECOND_SILENCE as u64 / 8,
                playback_rate: 1.0,
                skip_fade_millis: 500,
                fade_in_millis: 0,
            });
            rendering.run("the track asked for", |rendering| rendering.ended(3));
            // What the mixer took of the track asked for, which plays last; an output that
            // played out before it joined starts its time over.
            let (played, owed) = (
                (rendering.mixed.lock().last()).map_or(0, |asked| {
                    ((asked.until - asked.from).nseconds() / 125_000) as usize
                }),
                SECOND_LENGTH - SECOND_SILENCE,
            );
            let faded_in = rendering.samples.len().saturating_sub(played) + 4_000;
            let level = f32::from(JOIN_SOUND) / 32_768.0;
            let mut problems = (rendering.samples.iter().enumerate())
                .find(|(at, sample)| !(asked_at..faded_in).contains(at) && **sample < level / 2.0)
                .map(|(at, _)| {
                    format!(
                        "silence played at frame {at}, the track asked for faded in by {faded_in}"
                    )
                })
                .into_iter()
                .chain((played.abs_diff(owed) > 800).then(|| {
                    format!("{played} frames of the track asked for played, from its sound {owed}")
                }))
                .chain(cut_left_the_mixer(&rendering))
                .collect::<Vec<_>>();
            problems.extend(
                join_played_as_owed(
                    &rendering,
                    None,
                    false,
                    &[FIRST_START_MILLIS, SECOND_SILENCE as u64 / 8],
                )
                .err(),
            );
            if problems.is_empty() {
                Ok(())
            } else {
                Err(problems.join("; "))
            }
        });
    }

    /// A track that starts by itself where its beginning is cut fades in over what it was
    /// asked to, and plays at its level from then on.
    #[test]
    fn a_stream_that_starts_by_itself_fades_in_where_asked() {
        let directory = tempfile::tempdir().unwrap();
        let mut rendering = Rendering::new();
        let _ = rendering.engine.handle_command(BackendCommand::Start {
            run: RunId::new(1),
            current: wave_of(directory.path(), "tone.wav", &[8_192; 16_000]).into(),
            next: None,
            start_position_millis: 500,
            playback_rate: 1.0,
            skip_fade_millis: 0,
            fade_in_millis: 200,
        });
        rendering.run("the faded start", |rendering| rendering.ended(1));
        let full = 0.25_f32;
        let samples = &rendering.samples;
        // The tone is cut at half a second: what is left of its two seconds plays.
        assert!(
            samples.len().abs_diff(12_000) <= 2,
            "{} frames played",
            samples.len()
        );
        // 200 ms of 8 kHz audio are 1600 frames: silent at first, half way up in between,
        // and at the tone's level once the fade is over.
        assert!(
            samples[0] < full * 0.05,
            "the first frame is at {}",
            samples[0]
        );
        assert!(
            (full * 0.5..full * 0.9).contains(&samples[800]),
            "half way through the fade the level is {}",
            samples[800]
        );
        assert!(
            samples[1_700..]
                .iter()
                .all(|sample| (*sample - full).abs() < 0.001)
        );
    }

    /// Two equal-power fades of one overlap start on one frame: their sum is the same on
    /// both sides of the overlap's middle.
    #[test]
    fn the_two_fades_of_an_overlap_start_on_one_frame() {
        let directory = tempfile::tempdir().unwrap();
        let mut rendering = Rendering::new();
        rendering.start(
            1,
            wave_of(directory.path(), "first.wav", &[8_192; 24_000]),
            Some(PreparedNext::new(
                RunId::new(2),
                wave_of(directory.path(), "second.wav", &[8_192; 16_000]),
                NextTransition::crossfade(1_000),
            )),
        );
        rendering.run("the crossfade", |rendering| rendering.ended(2));
        let full = 0.25_f32;
        let samples = &rendering.samples;
        let differs = |sample: &f32| (sample - full).abs() > 0.0005;
        let from = samples.iter().position(differs).unwrap();
        let to = samples.iter().rposition(differs).unwrap();
        assert!(
            (7_000..=8_000).contains(&(to - from)),
            "the overlap lasts {} frames",
            to - from
        );
        let lopsided = (0..(to - from) / 2)
            .find(|offset| (samples[from + offset] - samples[to - offset]).abs() > 0.002);
        assert_eq!(lopsided, None, "the fades do not start on one frame");
        let loudest = samples.iter().copied().fold(0.0_f32, f32::max);
        assert!((full * 1.40..full * 1.42).contains(&loudest), "{loudest}");
    }

    /// The level of each block of a rendering from `from` on.
    fn block_levels(samples: &[f32], from: usize) -> Vec<f32> {
        samples[from..]
            .chunks(320)
            .map(|block| block.iter().sum::<f32>() / block.len() as f32)
            .collect()
    }

    /// A skip to another track with a skip fade: what plays fades out while the track that
    /// starts fades in, with no step in level; and a second skip during the fade goes on from
    /// the level it finds.
    #[test]
    fn a_skip_fades_what_plays_under_the_track_that_starts() {
        let directory = tempfile::tempdir().unwrap();
        for skips in [1_usize, 2] {
            let mut rendering = Rendering::new();
            let tone = |name: &str| wave_of(directory.path(), name, &[8_192; 32_000]);
            rendering.start(1, tone("first.wav"), None);
            rendering.run("the first track", |rendering| {
                rendering.samples.len() >= 4_000
            });
            let skipped = rendering.samples.len();
            rendering.start_at(2, tone("second.wav"), None, 0, 600);
            assert!(
                rendering.engine.overlap().is_some(),
                "the skip cut what played"
            );
            if skips == 2 {
                rendering.run("part of the fade", |rendering| {
                    rendering.samples.len() >= skipped + 1_600
                });
                rendering.start_at(3, tone("third.wav"), None, 0, 600);
            }
            rendering.run("the fade's end", |rendering| {
                rendering.engine.overlap().is_none() && rendering.samples.len() >= skipped + 12_000
            });
            rendering.engine.shutdown();
            let full = 0.25_f32;
            let levels = block_levels(&rendering.samples, skipped);
            // Every stream is one steady level, so only a fade moves a sample from the one
            // before: a stream that stopped while it sounded shows as a step.
            let step = rendering
                .samples
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                step < 0.01,
                "{skips} skips: a sample stepped by {step}: {levels:?}"
            );
            assert!(
                levels[1] > full * 0.5,
                "{skips} skips: what played was cut: {levels:?}"
            );
            assert!(
                (levels.last().unwrap() - full).abs() < full * 0.02,
                "{skips} skips: the track that started is not at its level: {levels:?}"
            );
        }
    }

    /// A skip while nothing sounds starts the track plainly: there is nothing to fade.
    #[test]
    fn a_skip_while_paused_starts_the_track_at_its_level() {
        let directory = tempfile::tempdir().unwrap();
        let mut rendering = Rendering::new();
        let tone = |name: &str| wave_of(directory.path(), name, &[8_192; 16_000]);
        rendering.start(1, tone("first.wav"), None);
        rendering.run("the first track", |rendering| {
            rendering.samples.len() >= 2_000
        });
        rendering
            .engine
            .handle_command(BackendCommand::Pause { run: RunId::new(1) });
        rendering.run("the pause", |rendering| {
            !rendering.engine.primary.is_playing()
        });
        let paused = rendering.samples.len();
        rendering.start_at(2, tone("second.wav"), None, 0, 600);
        assert!(rendering.engine.overlap().is_none());
        rendering.run("the track that starts", |rendering| rendering.ended(2));
        // Everything after the pause is the second track, whole and at its level.
        let after = &rendering.samples[paused..];
        let started = after.len() - 16_000;
        assert!(
            started < 2_000,
            "{started} frames of the paused track played on"
        );
        assert!(
            after[started..]
                .iter()
                .all(|sample| (sample - 0.25).abs() < 0.0005),
            "the track that started faded in"
        );
    }
}
