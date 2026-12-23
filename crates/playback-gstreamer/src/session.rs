//! One output for an engine's players. Each player ends in a feed: an appsink, which keeps the
//! player's own preroll, pause and seek, and a thread that hands its blocks to a mixer in the
//! output's pipeline. The mixer sums what the feeds hand it, so two streams overlap in one
//! output, and the equalizer, the volume and the taps that follow it get the sum.
//!
//! A feed counts frames: each block sits where the last one ended, as an output aligns blocks,
//! and a stream that joins starts on the frame it is given. What a player's bus says of a
//! stream's start or end waits here until the output has taken that frame.
//!
//! Streams that pass undecoded reach the output the same way, one at a time, through a funnel
//! that takes the mixer's place, with nothing after it that would change them.
//!
//! An output Rufin holds stays open from the first stream it plays until Rufin lets go of it or
//! a stream needs another format: a receiver or converter behind it that loses its signal
//! locks again, and may click as it does. Between streams, and while a player seeks, it plays
//! silence of its format from where the last stream left off, and the next stream follows on
//! from the silence.

use super::audio::{AudioTail, make_audio_output};
use super::direct::{DirectDevice, HeldKind, HeldTail, caps_layout, tuple_caps};
use super::engine::{PipelineId, Slot, WorkerInput};
use super::*;
use audio_processing::effects::EffectsBin;
use gstreamer_app as gst_app;
use gstreamer_audio as gst_audio;
use parking_lot::Condvar;
use std::sync::atomic::AtomicU64;
use std::thread::JoinHandle;

const NS: u64 = 1_000_000_000;
/// A block this close to where the last one ended follows it sample for sample.
const ALIGNED: u64 = 40_000_000;
/// The blocks the mixer makes: whole nanoseconds at every common rate, as the players' are.
const MIXED_BLOCK: (i32, i32) = (1, 25);
/// How far ahead of the clock a held output's silence is handed on: a stream that follows it
/// starts after what was.
const FILLER_AHEAD: Duration = Duration::from_millis(120);

fn frames(time: gst::ClockTime, rate: u64) -> u64 {
    (u128::from(time.nseconds()) * u128::from(rate) / u128::from(NS)) as u64
}

/// Rounded up, so the mixer's own rounding down lands on the frame again.
fn stamp(frame: u64, rate: u64) -> gst::ClockTime {
    gst::ClockTime::from_nseconds(
        (u128::from(frame) * u128::from(NS)).div_ceil(u128::from(rate)) as u64,
    )
}

fn floating() -> &'static str {
    if cfg!(target_endian = "little") {
        "F64LE"
    } else {
        "F64BE"
    }
}

/// What a player hands on until a session asks for its own format.
fn any_layout() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", floating())
        .field("layout", "interleaved")
        .build()
}

/// What a feed takes from its player: decoded samples in the layout it converts them to, or
/// what passes undecoded: IEC 61937 bursts, DSD bytes, or Dolby and DTS whole, for an output
/// that packs them itself.
fn handed() -> gst::Caps {
    let mut caps = any_layout();
    caps.merge(
        gst_audio::AudioCapsBuilder::new_interleaved()
            .format(gst_audio::AudioFormat::S16le)
            .channels(2)
            .build(),
    );
    caps.merge(audio_processing::DopPacker::input_caps());
    for whole in WHOLE {
        caps.merge(gst::Caps::new_empty_simple(whole));
    }
    caps
}

/// Compressed audio an output may take whole.
const WHOLE: [&str; 3] = ["audio/x-ac3", "audio/x-eac3", "audio/x-dts"];

fn same_format(left: &gst_audio::AudioInfo, right: &gst_audio::AudioInfo) -> bool {
    left.format() == right.format()
        && left.rate() == right.rate()
        && left.channels() == right.channels()
        && left.positions() == right.positions()
}

/// A stream's format as the session counts it: its caps, its frames a second and the bytes of
/// a frame. DSD counts a byte of each channel as a frame. Dolby or DTS that passes whole
/// counts the samples it decodes to, and has no frame size: its blocks say how long they last.
#[derive(Clone)]
struct StreamFormat {
    caps: gst::Caps,
    rate: u32,
    bpf: Option<usize>,
    /// The layout of samples, which says what goes on in the same format; none for DSD, nor for
    /// Dolby or DTS that passes whole.
    info: Option<gst_audio::AudioInfo>,
}

impl StreamFormat {
    fn of(caps: &gst::CapsRef) -> Option<Self> {
        // Only raw audio has a frame size. GStreamer is asked about nothing else: for encoded
        // caps of more than two channels it reads channel positions it never set and warns,
        // for every block (GStreamer 1.28).
        if caps
            .structure(0)
            .is_some_and(|structure| structure.name() == "audio/x-raw")
            && let Ok(info) = gst_audio::AudioInfo::from_caps(caps)
            && info.bpf() > 0
        {
            return Some(Self {
                caps: caps.to_owned(),
                rate: info.rate(),
                bpf: Some(info.bpf() as usize),
                info: Some(info),
            });
        }
        let structure = caps.structure(0)?;
        let (rate, bpf) = match structure.name().as_str() {
            "audio/x-dsd" => {
                let (rate, channels) = caps_layout(caps)?;
                (rate, Some(usize::from(channels)))
            }
            name if WHOLE.contains(&name) => (
                u32::try_from(structure.get::<i32>("rate").ok()?).ok()?,
                None,
            ),
            _ => return None,
        };
        Some(Self {
            caps: caps.to_owned(),
            rate,
            bpf,
            info: None,
        })
    }

    /// The frames `buffer` holds: what its bytes make, or what its length makes at the
    /// stream's rate, rounded, as a parser rounds a frame's length down to a nanosecond.
    fn frames_in(&self, buffer: &gst::BufferRef) -> u64 {
        match self.bpf {
            Some(bpf) => (buffer.size() / bpf.max(1)) as u64,
            None => buffer.duration().map_or(0, |duration| {
                ((u128::from(duration.nseconds()) * u128::from(self.rate) + u128::from(NS / 2))
                    / u128::from(NS)) as u64
            }),
        }
    }

    /// Whether the stream passes undecoded: as bursts, DSD, or Dolby or DTS whole.
    fn undecoded(&self) -> bool {
        self.info.is_none()
            || (self.caps.structure(0))
                .is_some_and(|structure| structure.has_field(audio_processing::IEC61937_CODEC))
    }

    /// Whether a stream in `other` goes on in this format. Bursts that differ only in what
    /// they carry pass as the same samples.
    fn same(&self, other: &Self) -> bool {
        match (&self.info, &other.info) {
            (Some(left), Some(right)) => same_format(left, right),
            (None, None) => self.caps == other.caps,
            _ => false,
        }
    }

    /// The caps a held output gets: bursts are plain samples to it, whatever they carry.
    fn held_caps(&self) -> gst::Caps {
        let bursts = (self.caps.structure(0))
            .is_some_and(|structure| structure.has_field(audio_processing::IEC61937_CODEC));
        match &self.info {
            Some(info) if bursts => info.to_caps().unwrap_or_else(|_| self.caps.clone()),
            _ => self.caps.clone(),
        }
    }

    /// A block of silence `frames` long: IEC 61937 pause bursts, DSD's idle pattern, zeros.
    fn silence(&self, frames: usize) -> Option<Vec<u8>> {
        let structure = self.caps.structure(0)?;
        if structure.has_field(audio_processing::IEC61937_CODEC) {
            return audio_processing::pause_bursts(&self.caps, frames);
        }
        let byte = match self.info {
            Some(_) => 0,
            None => audio_processing::DSD_SILENCE,
        };
        Some(vec![byte; frames * self.bpf?])
    }
}

/// What a held output plays while no stream does: silence of the session's format in blocks
/// from where the last stream left off, so the device runs on in it.
struct Filler {
    /// The mixer's pad it hands its blocks to.
    pad: gst::Pad,
    quit: Arc<AtomicBool>,
    /// The frame its next block starts on.
    next: Arc<AtomicU64>,
    /// Its thread has handed on its last block.
    done: std::sync::mpsc::Receiver<()>,
}

/// What follows the mixer, or the funnel undecoded streams pass.
enum Tail {
    /// The equalizer and effects, the volume, and an output shared with other applications.
    Shared(AudioTail),
    /// The shared output alone, for streams that pass to it undecoded: nothing on their way
    /// may change them.
    Passed {
        output: gst::Element,
        /// The output settings name.
        audio_output: Option<String>,
    },
    /// An output Rufin holds, which gets the samples as they are.
    Held(HeldTail),
}

impl Tail {
    fn element(&self) -> &gst::Element {
        match self {
            Self::Shared(tail) => tail.element(),
            Self::Passed { output, .. } => output,
            Self::Held(tail) => tail.element(),
        }
    }

    /// The output's own element, as the device plays it.
    fn output(&self) -> &gst::Element {
        match self {
            Self::Shared(tail) => tail.output(),
            Self::Passed { output, .. } => output,
            Self::Held(tail) => tail.sink(),
        }
    }

    /// Where an output that played out waits for what follows. A shared one stays open. A
    /// held device closes, and opens again for the tuple that follows, as it does between
    /// two starts: a card does not always take another rate while it is open (the kernel's
    /// loopback card kept the rate it had, and played the next track at it).
    fn rest(&self) -> gst::State {
        match self {
            Self::Shared(_) | Self::Passed { .. } => gst::State::Ready,
            Self::Held(_) => gst::State::Null,
        }
    }

    /// Whether a stream in `caps` takes another path to the device than this one: on a held
    /// output, one for another kind of stream; on a shared one, the output's own for a stream
    /// that passes undecoded. A shared output's own path stays until the session closes:
    /// nothing decoded follows an undecoded stream on it.
    fn leaves_for(&self, caps: &gst::CapsRef) -> bool {
        match self {
            Self::Held(tail) => !tail.kind().same_path(&tail.kind_for(caps)),
            Self::Shared(_) => StreamFormat::of(caps).is_some_and(|format| format.undecoded()),
            Self::Passed { .. } => false,
        }
    }

    /// The path to the same device a stream in `caps` takes, named `name`.
    fn path_for(&self, caps: &gst::CapsRef, name: &str) -> Result<Self, BackendFailure> {
        match self {
            Self::Held(tail) => tail.for_kind(tail.kind_for(caps), name).map(Self::Held),
            Self::Shared(tail) => {
                let audio_output = tail.audio_output().map(str::to_owned);
                let output = make_audio_output(audio_output.as_deref(), name)?;
                #[cfg(test)]
                super::audio::configure_test_output(&output);
                Ok(Self::Passed {
                    output,
                    audio_output,
                })
            }
            Self::Passed { .. } => Err(BackendFailure::from(
                "Decoded audio plays through the mixer",
            )),
        }
    }
}

struct Built {
    pipeline: gst::Pipeline,
    /// The mixer, or the funnel undecoded streams pass one at a time.
    mixer: gst::Element,
    /// Fixes what the mixer makes: the session's format.
    format: gst::Element,
    tail: Tail,
}

impl Built {
    /// `pad` goes back to the mixer, with what it was handed. A funnel lets go of a pad only
    /// once the block it hands on was taken. An output that `stands` still never takes it:
    /// that block is flushed out first, and a paused output plays nothing meanwhile. One that
    /// plays takes it in its time, which the pad waits for on a thread of its own: the session
    /// goes on meanwhile, and an output that hangs holds up nothing else.
    fn release(&self, pad: &gst::Pad, stands: bool) {
        let funnel = (self.mixer.factory()).is_some_and(|factory| factory.name() == "funnel");
        if !funnel {
            self.mixer.release_request_pad(pad);
        } else if stands {
            pad.send_event(gst::event::FlushStart::new());
            self.mixer.release_request_pad(pad);
            if let Some(src) = self.mixer.static_pad("src") {
                src.push_event(gst::event::FlushStop::new(false));
            }
        } else {
            let (funnel, pad) = (self.mixer.clone(), pad.clone());
            let _ = std::thread::Builder::new()
                .name("funnel-release".into())
                .spawn(move || funnel.release_request_pad(&pad));
        }
    }
}

#[derive(Default)]
struct SessionState {
    built: Option<Built>,
    /// What every feed hands over while the session lasts.
    format: Option<StreamFormat>,
    feeds: Vec<std::sync::Weak<Feed>>,
    /// The mixer's pads of streams that ended, and the frame each ended on: they go once the
    /// mixer has passed it.
    retired: Vec<(gst::Pad, u64)>,
    /// The output played everything it was handed and ended.
    played_out: bool,
    /// A feed waits with a stream in these caps for the session to end and start in them.
    changing: Option<gst::Caps>,
    /// The first error the output posted, for the state change that failed on it.
    error: Option<gst::Message>,
    playing: bool,
    /// The output played since it started over: its device holds what it was handed, and
    /// its clock went on.
    started: bool,
    /// How long a held output plays silence as it first plays a format, while the device
    /// locks to it.
    lock_delay: Duration,
    /// The silence a held output plays while no stream does.
    filler: Option<Filler>,
}

/// What the engine does about a message from the output.
pub(super) enum SessionMessage {
    /// The output failed.
    Failed(BackendFailure),
    /// The effects changed what they apply.
    Processing,
    /// The levels after the effects.
    Meter(Vec<f64>),
    /// Something may be due: a stream's start or end the output has now taken.
    Due,
    None,
}

pub(super) struct OutputSession {
    name: String,
    inputs: Sender<WorkerInput>,
    state: Mutex<SessionState>,
    /// The end of the last block the mixer made, in frames since it started or was flushed.
    mixed: AtomicU64,
    /// The end of the last block the output took.
    arrived: AtomicU64,
    /// The earliest frame something waits for the output to take.
    watched: AtomicU64,
    /// Counts the session's starts and flushes: frames count from zero after each.
    epoch: AtomicU64,
    /// The frames a second of the session's format, zero until a stream brought one. The
    /// output may play at another rate; frames here are always the session's.
    frames_a_second: AtomicU64,
    changed: Condvar,
}

impl OutputSession {
    pub(super) fn new(name: &str, inputs: Sender<WorkerInput>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_string(),
            inputs,
            state: Mutex::default(),
            mixed: AtomicU64::new(0),
            arrived: AtomicU64::new(0),
            watched: AtomicU64::new(u64::MAX),
            epoch: AtomicU64::new(0),
            frames_a_second: AtomicU64::new(0),
            changed: Condvar::new(),
        })
    }

    fn output_name(&self) -> String {
        format!("{}-audio-output", self.name)
    }

    /// Whether `name` is the output or one of the elements it made.
    pub(super) fn owns_audio_output(&self, name: &str) -> bool {
        let prefix = self.output_name();
        name == prefix || name.starts_with(&format!("{prefix}-"))
    }

    /// Opens the output `settings` names, unless it is the one that stands: its path for
    /// decoded streams, or its own one while a stream passes to it undecoded. The one that
    /// stands plays on until the new one has opened. The device is open after: it tells what
    /// it takes.
    pub(super) fn open(
        self: &Arc<Self>,
        settings: &BackendAudioSettings,
        processing: Option<&ProcessingRequest>,
    ) -> Result<(), BackendFailure> {
        let standing = {
            let state = self.state.lock();
            let selected = settings.audio_output.as_deref();
            (state.built.as_ref())
                .filter(|built| match &built.tail {
                    Tail::Shared(tail) => tail.uses_output(selected),
                    Tail::Passed { audio_output, .. } => {
                        audio_output.as_deref() == selected && state.format.is_some()
                    }
                    Tail::Held(_) => false,
                })
                .map(|built| {
                    let output = built.tail.output().factory().map(|factory| factory.name());
                    (built.pipeline.clone(), output)
                })
        };
        if let Some((pipeline, output)) = standing {
            if pipeline.current_state() < gst::State::Ready
                && pipeline.set_state(gst::State::Ready).is_err()
            {
                let error = self.state.lock().error.take();
                return Err(error
                    .and_then(|message| {
                        gstreamer_playback_error(&message, "opening the output", output.as_deref())
                    })
                    .unwrap_or_else(|| {
                        BackendFailure::with_kind(
                            FailureKind::Output,
                            FailureKind::Output.summary(),
                        )
                    }));
            }
            return Ok(());
        }
        let mut tail = AudioTail::new(&self.output_name(), settings)?;
        if let Some(request) = processing
            && tail.uses_output(request.local_device.as_deref())
        {
            tail.processing.update(&request.config)?;
            tail.processing.set_meter(request.meter)?;
            tail.set_processing_output(&request.output);
        }
        self.build(Tail::Shared(tail), Duration::ZERO)
    }

    /// Opens the output Rufin holds as `device`, for the tuples `settings` allow of it,
    /// unless it is the one that stands.
    pub(super) fn open_held(
        self: &Arc<Self>,
        device: &Arc<dyn DirectDevice>,
        settings: &BackendAudioSettings,
    ) -> Result<(), BackendFailure> {
        let offered = OutputTuple::allowed(device.tuples(), &settings.bit_perfect_left_out);
        let lock_delay = device.lock_delay() + Duration::from_millis(settings.lock_delay_ms.into());
        {
            let mut state = self.state.lock();
            if state.built.as_ref().is_some_and(|built| {
                matches!(&built.tail, Tail::Held(tail) if tail.plays(device, &offered, settings.dop))
            }) {
                state.lock_delay = lock_delay;
                return Ok(());
            }
        }
        let tail = HeldTail::new(
            device,
            offered,
            settings.dop,
            HeldKind::Decoded,
            &self.output_name(),
        )?;
        self.build(Tail::Held(tail), lock_delay)
    }

    fn build(self: &Arc<Self>, tail: Tail, lock_delay: Duration) -> Result<(), BackendFailure> {
        let failure = |error: gst::glib::BoolError| BackendFailure::from(error.to_string());
        let pipeline = gst::Pipeline::builder()
            .name(format!("{}-output", self.name))
            .build();
        let mixes = match &tail {
            Tail::Shared(_) => true,
            Tail::Passed { .. } => false,
            Tail::Held(tail) => tail.kind().mixes(),
        };
        // A held output's sink takes bursts as the plain samples they are. A shared one reads
        // what they carry from their caps.
        let plain = matches!(tail, Tail::Held(_));
        let mixer = if mixes {
            gst::ElementFactory::make("audiomixer")
                .property(
                    "output-buffer-duration-fraction",
                    gst::Fraction::new(MIXED_BLOCK.0, MIXED_BLOCK.1),
                )
                // A feed places each block itself (`Feed::take`): on the frame after the last
                // one, or past a hole it keeps. The mixer's own wait before it takes a hole, a
                // second by default, played that hole a second late, inside the next stream's
                // sound.
                .property("discont-wait", 0_u64)
                .build()
                .map_err(failure)?
        } else {
            // Undecoded streams are not summed: one plays at a time, block after block, as
            // the feeds and the silence between them place them.
            let funnel = gst::ElementFactory::make("funnel")
                .build()
                .map_err(failure)?;
            funnel.static_pad("src").expect("funnel output").add_probe(
                gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
                move |_, info| {
                    match &mut info.data {
                        // A held output gets the same caps for every stream that goes on in its
                        // format: other caps would have it set itself up again.
                        Some(gst::PadProbeData::Event(event)) if plain => {
                            if let gst::EventView::Caps(caps) = event.view()
                                && let Some(format) = StreamFormat::of(caps.caps())
                            {
                                *event = gst::event::Caps::builder(&format.held_caps())
                                    .seqnum(event.seqnum())
                                    .build();
                            }
                        }
                        // Each block follows the one before on the frame its feed placed it.
                        Some(gst::PadProbeData::Buffer(buffer)) => {
                            let resync = gst::BufferFlags::DISCONT | gst::BufferFlags::RESYNC;
                            if buffer.flags().intersects(resync) {
                                buffer.make_mut().unset_flags(resync);
                            }
                        }
                        _ => {}
                    }
                    gst::PadProbeReturn::Ok
                },
            );
            funnel
        };
        let format = gst::ElementFactory::make("capsfilter")
            .build()
            .map_err(failure)?;
        let chain = [&mixer, &format, tail.element()];
        pipeline.add_many(chain).map_err(failure)?;
        gst::Element::link_many(chain).map_err(failure)?;
        pipeline.connect_deep_element_added(|_, _, element| {
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "pulsesink")
            {
                super::audio::hold_pulse_loop();
            }
        });
        // A held path lets go of the device before another one opens it: a card with one
        // substream refuses a second opener, and one with several gives it the next substream,
        // which is not the one its readback reads (the kernel's loopback card played Dolby that
        // followed PCM on its second).
        if matches!(tail, Tail::Held(_)) {
            let held = (self.state.lock().built.as_ref())
                .filter(|built| matches!(built.tail, Tail::Held(_)))
                .map(|built| built.pipeline.clone());
            if let Some(held) = held {
                let _ = held.set_state(gst::State::Null);
            }
        }
        // The device opens here, so one that is not there fails before anything plays to it.
        let bus = pipeline.bus().expect("pipeline bus");
        if pipeline.set_state(gst::State::Ready).is_err() {
            let error = bus
                .pop_filtered(&[gst::MessageType::Error])
                .and_then(|message| {
                    let output = tail.output().factory().map(|factory| factory.name());
                    gstreamer_playback_error(&message, "opening the output", output.as_deref())
                })
                .unwrap_or_else(|| {
                    BackendFailure::with_kind(FailureKind::Output, FailureKind::Output.summary())
                });
            let _ = pipeline.set_state(gst::State::Null);
            return Err(error);
        }
        let session = Arc::downgrade(self);
        bus.set_sync_handler(move |_, message| {
            if let Some(session) = session.upgrade() {
                if message.type_() == gst::MessageType::Error {
                    session
                        .state
                        .lock()
                        .error
                        .get_or_insert_with(|| message.clone());
                }
                let _ = session.inputs.send(WorkerInput::Session(message.clone()));
            }
            gst::BusSyncReply::Drop
        });
        let session = Arc::downgrade(self);
        mixer.static_pad("src").expect("mixer output").add_probe(
            gst::PadProbeType::BUFFER,
            move |pad, info| {
                if let (Some(session), Some(buffer), Some(caps)) =
                    (session.upgrade(), info.buffer(), pad.current_caps())
                    && let Some(format) = StreamFormat::of(&caps)
                {
                    session
                        .mixed
                        .fetch_add(format.frames_in(buffer), Ordering::AcqRel);
                }
                gst::PadProbeReturn::Ok
            },
        );
        let session = Arc::downgrade(self);
        tail.output()
            .static_pad("sink")
            .expect("output input")
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                if let (Some(session), Some(buffer)) = (session.upgrade(), info.buffer())
                    && let Some(end) = buffer
                        .pts()
                        .map(|pts| pts + buffer.duration().unwrap_or(gst::ClockTime::ZERO))
                {
                    let _ = pad;
                    let rate = session.frames_a_second.load(Ordering::Acquire);
                    let arrived = frames(end, rate);
                    session.arrived.store(arrived, Ordering::Release);
                    if arrived >= session.watched.load(Ordering::Acquire) {
                        let _ = session.inputs.send(WorkerInput::Wake);
                    }
                }
                gst::PadProbeReturn::Ok
            });
        let old = {
            let mut state = self.state.lock();
            self.start_over(&mut state);
            state.playing = false;
            state.lock_delay = lock_delay;
            let old = state.built.replace(Built {
                pipeline,
                mixer,
                format,
                tail,
            });
            self.wait_for_lock(&state);
            old
        };
        if let Some(old) = old {
            old.pipeline
                .bus()
                .expect("pipeline bus")
                .unset_sync_handler();
            let _ = old.pipeline.set_state(gst::State::Null);
        }
        Ok(())
    }

    /// The session has no stream: its frames count from zero for the next one, in a format
    /// that one brings.
    fn start_over(&self, state: &mut SessionState) {
        self.stop_filling(state);
        let pads = state
            .feeds
            .drain(..)
            .filter_map(|feed| feed.upgrade())
            .filter_map(|feed| feed.unlinked())
            .chain(state.retired.drain(..).map(|(pad, _)| pad))
            .collect::<Vec<_>>();
        let stands = !state.playing;
        if let Some(built) = &mut state.built {
            for pad in pads {
                built.release(&pad, stands);
            }
            match &mut built.tail {
                Tail::Shared(tail) => tail.clear(),
                Tail::Passed { .. } => {}
                Tail::Held(tail) => tail.set_layout(None),
            }
        }
        state.format = None;
        state.played_out = false;
        state.changing = None;
        state.error = None;
        state.started = false;
        self.wait_for_lock(state);
        self.flushed();
    }

    /// A player seeks: an output that played starts over in the format it had and takes its
    /// feeds again, so the stream after the seek plays from its first block. Only flushed, it
    /// would play on for what its device holds and drop as much of what follows (GStreamer
    /// 1.28's audio sinks: playbin3 into pulsesink alone does it). An output that has not
    /// played holds nothing, and its timeline is new: it stays as it is.
    fn start_again(&self) {
        let Some((pipeline, rest)) = ({
            let state = self.state.lock();
            (state.built.as_ref())
                .filter(|_| state.started)
                .map(|built| (built.pipeline.clone(), built.tail.rest()))
        }) else {
            return;
        };
        // It stops before its feeds leave: a mixer left without an input ends, and an output
        // that ends is taken to have played its stream out.
        let _ = pipeline.set_state(rest);
        let feeds = {
            let mut state = self.state.lock();
            let feeds = (state.feeds.iter())
                .filter_map(|feed| feed.upgrade())
                .collect::<Vec<_>>();
            let format = state.format.clone();
            self.start_over(&mut state);
            if let Some(format) = format {
                self.take_format(&mut state, format);
            }
            state.playing = false;
            feeds
        };
        for feed in feeds {
            if let Err(error) = feed.attach(None) {
                warn!(%error, "a feed could not join the output again after a seek");
            }
        }
        if let Err(error) = self.follow_feeds() {
            warn!(%error, "the output did not start again after a seek");
        }
    }

    /// The output waits out its lock delay the next time it plays: once for each format.
    fn wait_for_lock(&self, state: &SessionState) {
        if let Some(built) = &state.built {
            let nanos = u64::try_from(state.lock_delay.as_nanos()).unwrap_or(u64::MAX);
            built.pipeline.set_property("delay", nanos);
        }
    }

    /// The session plays `format` from here on.
    fn take_format(&self, state: &mut SessionState, format: StreamFormat) {
        if let Some(built) = &mut state.built {
            // A shared output reads what bursts carry from their caps.
            let caps = match &built.tail {
                Tail::Held(_) => format.held_caps(),
                Tail::Shared(_) | Tail::Passed { .. } => format.caps.clone(),
            };
            built.format.set_property("caps", caps);
            if let (Tail::Held(tail), Some(info)) = (&mut built.tail, &format.info) {
                tail.set_layout(Some((info.rate(), info.channels() as u16)));
            }
        }
        self.frames_a_second
            .store(u64::from(format.rate), Ordering::Release);
        state.format = Some(format);
    }

    /// The tuples a held output may play, where the session plays to one.
    fn held_offer(&self) -> Option<Vec<OutputTuple>> {
        match &self.state.lock().built.as_ref()?.tail {
            Tail::Held(tail) => Some(tail.offered().to_vec()),
            Tail::Shared(_) | Tail::Passed { .. } => None,
        }
    }

    /// The mixer starts at frame zero again.
    fn flushed(&self) {
        self.mixed.store(0, Ordering::Release);
        self.arrived.store(0, Ordering::Release);
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// A held output that plays goes on with silence from `from` on, where no stream plays
    /// in it. One that stands still stays as it is, open.
    fn fill(&self, state: &mut SessionState, from: u64) {
        if state.filler.is_some() || !state.playing || state.changing.is_some() {
            return;
        }
        let (Some(built), Some(format)) = (&state.built, &state.format) else {
            return;
        };
        if !matches!(built.tail, Tail::Held(_)) {
            return;
        }
        let rate = u64::from(format.rate);
        let frames = (rate * MIXED_BLOCK.0 as u64 / MIXED_BLOCK.1 as u64) as usize;
        let Some(block) = format.silence(frames) else {
            return;
        };
        let block: Arc<[u8]> = block.into();
        let Some(pad) = built.mixer.request_pad_simple("sink_%u") else {
            return;
        };
        let src = gst::Pad::builder(gst::PadDirection::Src)
            .event_function(|_, _, _| true)
            .build();
        if src.set_active(true).is_err() || src.link(&pad).is_err() {
            built.mixer.release_request_pad(&pad);
            return;
        }
        let quit = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicU64::new(from));
        let caps = format.caps.clone();
        let (stopped, at) = (Arc::clone(&quit), Arc::clone(&next));
        let (finished, done) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("{}-filler", self.name))
            .spawn(move || {
                src.push_event(gst::event::StreamStart::new(&format!("filler-{from}")));
                src.push_event(gst::event::Caps::new(&caps));
                src.push_event(gst::event::Segment::new(&gst::FormattedSegment::<
                    gst::ClockTime,
                >::new()));
                let started = Instant::now();
                let mut handed = Duration::ZERO;
                let length = Duration::from_nanos(frames as u64 * NS / rate);
                while !stopped.load(Ordering::Acquire) {
                    let ahead = handed.saturating_sub(started.elapsed());
                    if ahead > FILLER_AHEAD {
                        std::thread::sleep((ahead - FILLER_AHEAD).min(Duration::from_millis(20)));
                        continue;
                    }
                    let next = at.load(Ordering::Acquire);
                    let mut buffer = gst::Buffer::from_slice(Arc::clone(&block));
                    {
                        let buffer = buffer.get_mut().expect("a new buffer");
                        buffer.set_pts(stamp(next, rate));
                        buffer.set_duration(stamp(next + frames as u64, rate) - stamp(next, rate));
                    }
                    if src.push(buffer).is_err() {
                        break;
                    }
                    at.store(next + frames as u64, Ordering::Release);
                    handed += length;
                }
                let _ = finished.send(());
            });
        if spawned.is_err() {
            built.mixer.release_request_pad(&pad);
            return;
        }
        state.filler = Some(Filler {
            pad,
            quit,
            next,
            done,
        });
    }

    /// The silence ends: the frame what follows it starts on.
    fn stop_filling(&self, state: &mut SessionState) -> Option<u64> {
        let filler = state.filler.take()?;
        filler.quit.store(true, Ordering::Release);
        if let Some(built) = &state.built {
            built.release(&filler.pad, !state.playing);
        }
        // The block it hands on plays, or returns once its pad has gone. An output that takes
        // none, one that hangs, is not waited for further.
        let _ = filler.done.recv_timeout(Duration::from_millis(500));
        Some(filler.next.load(Ordering::Acquire))
    }

    /// The stream of `feed` ended on `end`: a held output that plays goes on with silence from
    /// there, where no other stream plays on.
    fn fill_after(&self, feed: &Feed, end: u64) {
        let mut state = self.state.lock();
        let others = (state.feeds.iter())
            .filter_map(|other| other.upgrade())
            .any(|other| !std::ptr::eq(&*other, feed) && !other.has_ended());
        if !others {
            self.fill(&mut state, end);
        }
    }

    fn is_held(&self) -> bool {
        (self.state.lock().built.as_ref()).is_some_and(|built| matches!(built.tail, Tail::Held(_)))
    }

    /// Closes the output: nothing plays to it.
    pub(super) fn close(&self) {
        let pipeline = {
            let mut state = self.state.lock();
            self.start_over(&mut state);
            state.playing = false;
            state.built.as_ref().map(|built| built.pipeline.clone())
        };
        if let Some(pipeline) = pipeline {
            let _ = pipeline.set_state(gst::State::Null);
        }
        self.changed.notify_all();
    }

    fn rate(&self) -> Option<u64> {
        self.state
            .lock()
            .format
            .as_ref()
            .map(|format| u64::from(format.rate))
    }

    /// The caps of the session's format, once a stream brought one.
    fn format_caps(&self) -> Option<gst::Caps> {
        self.state
            .lock()
            .format
            .as_ref()
            .map(|format| format.caps.clone())
    }

    /// Whether a feed other than `feed` has a stream in the mixer.
    fn others_play(&self, feed: &Feed) -> bool {
        self.state
            .lock()
            .feeds
            .iter()
            .filter_map(|other| other.upgrade())
            .any(|other| !std::ptr::eq(&*other, feed) && !other.has_ended())
    }

    /// A pad for `feed` into the mixer. A session that played out starts over for it.
    fn link(&self, feed: &Arc<Feed>) -> Result<(gst::Pad, gst::Pad), BackendFailure> {
        let failure = |error: gst::glib::BoolError| BackendFailure::from(error.to_string());
        // The output ended; it takes a stream again once it was stopped. An output that
        // changes state may post an error, which is kept under the lock.
        let stopped = {
            let mut state = self.state.lock();
            let stopped = (state.built.as_ref())
                .filter(|_| state.played_out)
                .map(|built| (built.pipeline.clone(), built.tail.rest()));
            if stopped.is_some() {
                self.start_over(&mut state);
                state.playing = false;
            }
            stopped
        };
        if let Some((pipeline, rest)) = stopped {
            let _ = pipeline.set_state(rest);
        }
        let mut state = self.state.lock();
        let built = state.built.as_ref().ok_or("No audio output is open")?;
        let src = gst::Pad::builder(gst::PadDirection::Src)
            .event_function(|_, _, _| true)
            .build();
        src.set_active(true).map_err(failure)?;
        let pad = built
            .mixer
            .request_pad_simple("sink_%u")
            .ok_or("The mixer gave no input")?;
        src.link(&pad)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        state.feeds.push(Arc::downgrade(feed));
        Ok((src, pad))
    }

    /// The mixer takes blocks once the output is at least paused: a feed that joins an output
    /// that stands still brings it there, or what it hands on would be lost.
    fn take_blocks(&self) {
        let pipeline = self
            .state
            .lock()
            .built
            .as_ref()
            .map(|built| built.pipeline.clone());
        if let Some(pipeline) = pipeline {
            let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
            if current.max(pending) < gst::State::Paused {
                let _ = pipeline.set_state(gst::State::Paused);
            }
        }
    }

    /// Takes `feed` out of the mixer. A stream that ended keeps its pad until the mixer has
    /// passed its last frame; any other leaves at once, with what it had queued.
    fn unlink(&self, feed: &Feed, src: &gst::Pad, pad: gst::Pad, ended: Option<u64>) {
        let idle = {
            let mut state = self.state.lock();
            state.feeds.retain(|other| {
                other
                    .upgrade()
                    .is_some_and(|other| !std::ptr::eq(&*other, feed))
            });
            let _ = src.unlink(&pad);
            match (ended, &state.built) {
                (Some(end), Some(_)) if !state.feeds.is_empty() => state.retired.push((pad, end)),
                (_, Some(built)) => built.release(&pad, !state.playing),
                _ => {}
            }
            let idle = state.feeds.is_empty() && state.changing.is_none();
            // A held output stays open: it plays silence on from where the mixer is, or stands
            // still where it was paused.
            let held =
                (state.built.as_ref()).is_some_and(|built| matches!(built.tail, Tail::Held(_)));
            if idle && held {
                let from = self.mixed.load(Ordering::Acquire);
                self.fill(&mut state, from);
            }
            idle && !held
        };
        self.changed.notify_all();
        if idle {
            self.close();
        }
    }

    /// Takes a stream in `caps` from `feed` into the session's format, which the first
    /// stream brings. A stream in another format ends the session and starts it again in its
    /// own, unless another stream still plays: then its blocks are not taken. A stream that
    /// passes undecoded takes its own path to the device, and on a held output so does a
    /// decoded one after it. Returns which of its times in the mixer the feed is in for the
    /// block: a session that started over took it in anew.
    fn accept(self: &Arc<Self>, feed: &Feed, link: u64, caps: &gst::Caps) -> Option<u64> {
        let format = StreamFormat::of(caps)?;
        let mut state = self.state.lock();
        // A block taken before the player stopped and started again is not this link's.
        if feed.link() != Some(link) {
            return None;
        }
        let leaves = state.built.as_ref()?.tail.leaves_for(caps);
        match (&state.format, leaves) {
            (Some(current), false) if current.same(&format) => {
                self.follow_silence(&mut state, feed, link)?;
                return Some(link);
            }
            (None, false) => {
                self.take_format(&mut state, format);
                return Some(link);
            }
            // Nothing played yet: the path for this kind of stream takes the place of the one
            // the output opened with.
            (None, true) => {
                drop(state);
                return self.take_path(format, feed);
            }
            (Some(_), _) => {}
        }
        let others = state
            .feeds
            .iter()
            .filter_map(|other| other.upgrade())
            .any(|other| !std::ptr::eq(&*other, feed) && !other.has_ended());
        if others {
            warn!(%caps, "a stream in another format than the session's joined it");
            return None;
        }
        // The session ends with what it was handed, then starts in the new format. Silence
        // it plays gives way at once.
        self.stop_filling(&mut state);
        state.changing = Some(caps.clone());
        drop(state);
        feed.end_session();
        let mut state = self.state.lock();
        while state.changing.is_some() && !feed.quit.load(Ordering::Acquire) {
            self.changed.wait(&mut state);
        }
        state
            .format
            .as_ref()
            .is_some_and(|current| current.same(&format))
            .then(|| feed.link())
            .flatten()
    }

    /// A stream that goes on in the format a held output plays silence in takes over from the
    /// silence once its player plays: the silence ends at its next block, and the stream
    /// follows on from there. None where the feed left meanwhile.
    fn follow_silence(
        &self,
        state: &mut parking_lot::MutexGuard<'_, SessionState>,
        feed: &Feed,
        link: u64,
    ) -> Option<()> {
        while state.filler.is_some()
            && !feed.is_running()
            && feed.link() == Some(link)
            && !feed.quit.load(Ordering::Acquire)
        {
            self.changed.wait_for(state, Duration::from_millis(100));
        }
        if feed.link() != Some(link) {
            return None;
        }
        if let Some(at) = self.stop_filling(state) {
            feed.follow_on(at);
        }
        Some(())
    }

    /// The output's path for streams in `format` takes the place of the one there, which
    /// played nothing yet, and the session takes `format` with its feeds. Returns which of its
    /// times in the mixer `feed` is in now.
    fn take_path(self: &Arc<Self>, format: StreamFormat, feed: &Feed) -> Option<u64> {
        let (tail, lock_delay, feeds) = {
            let state = self.state.lock();
            let tail = (state.built.as_ref()?.tail).path_for(&format.caps, &self.output_name());
            let feeds = (state.feeds.iter())
                .filter_map(|feed| feed.upgrade())
                .collect::<Vec<_>>();
            (tail, state.lock_delay, feeds)
        };
        if let Err(error) = tail.and_then(|tail| self.build(tail, lock_delay)) {
            warn!(%error, "the output did not open for this stream");
            let _ = self.inputs.send(WorkerInput::OutputFailed(error));
            return None;
        }
        self.take_format(&mut self.state.lock(), format);
        for other in feeds {
            if let Err(error) = other.attach(None) {
                warn!(%error, "a feed could not join the output again");
            }
        }
        if let Err(error) = self.follow_feeds() {
            warn!(%error, "the output did not follow its feeds");
        }
        feed.link()
    }

    /// The output played out a session whose feed waits with a stream in another format:
    /// the session starts again in that format, and the feed hands the stream on. A stream
    /// that reaches the device another way takes its own path to it.
    fn change_format(self: &Arc<Self>) {
        let (caps, feeds, path, lock_delay) = {
            let state = self.state.lock();
            let Some(caps) = state.changing.clone() else {
                return;
            };
            let feeds = state
                .feeds
                .iter()
                .filter_map(|feed| feed.upgrade())
                .collect::<Vec<_>>();
            let path = (state.built.as_ref())
                .map(|built| &built.tail)
                .filter(|tail| tail.leaves_for(&caps))
                .map(|tail| tail.path_for(&caps, &self.output_name()));
            (caps, feeds, path, state.lock_delay)
        };
        let rebuilt = match path {
            Some(tail) => match tail.and_then(|tail| self.build(tail, lock_delay)) {
                Ok(()) => true,
                Err(error) => {
                    warn!(%error, "the output did not open for this stream");
                    let _ = self.inputs.send(WorkerInput::OutputFailed(error));
                    return;
                }
            },
            None => false,
        };
        let (pipeline, rest) = {
            let mut state = self.state.lock();
            self.start_over(&mut state);
            let Some((pipeline, rest)) = state
                .built
                .as_ref()
                .map(|built| (built.pipeline.clone(), built.tail.rest()))
            else {
                return;
            };
            if let Some(format) = StreamFormat::of(&caps) {
                self.take_format(&mut state, format);
            }
            // The feed that waits goes on once it is in the session again.
            state.changing = Some(caps.clone());
            state.playing = false;
            (pipeline, rest)
        };
        debug!(%caps, "the output session starts again in another format");
        // A path built anew stands ready already.
        if !rebuilt {
            let _ = pipeline.set_state(rest);
        }
        for feed in feeds {
            if let Err(error) = feed.attach(None) {
                warn!(%error, "a feed could not join the session again");
            }
            feed.carry();
        }
        self.state.lock().changing = None;
        self.changed.notify_all();
        if let Err(error) = self.follow_feeds() {
            warn!(%error, "the output session did not start again");
        }
    }

    /// The output plays while every feed with a stream in the mixer does: one that pauses or
    /// refills would leave the mixer waiting, and the output playing silence in its place.
    pub(super) fn follow_feeds(&self) -> Result<(), BackendFailure> {
        // A stream that waits to follow silence looks again.
        self.changed.notify_all();
        let (pipeline, playing, output) = {
            let mut state = self.state.lock();
            // A held output that plays silence plays on until a stream takes over from it.
            if state.filler.is_some() {
                return Ok(());
            }
            let feeds = state
                .feeds
                .iter()
                .filter_map(|feed| feed.upgrade())
                .filter(|feed| !feed.has_ended())
                .collect::<Vec<_>>();
            let playing = !feeds.is_empty() && feeds.iter().all(|feed| feed.is_running());
            let Some(built) = &state.built else {
                return Ok(());
            };
            if feeds.is_empty() || state.played_out {
                return Ok(());
            }
            let pipeline = built.pipeline.clone();
            let output = built.tail.output().factory().map(|factory| factory.name());
            state.playing = playing;
            state.started |= playing;
            state.error = None;
            (pipeline, playing, output)
        };
        let target = if playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        pipeline.set_state(target).map(drop).map_err(|error| {
            self.state
                .lock()
                .error
                .take()
                .and_then(|message| {
                    gstreamer_playback_error(
                        &message,
                        &format!("output state change to {target:?}"),
                        output.as_deref(),
                    )
                })
                .unwrap_or_else(|| {
                    error!(?target, %error, "the output's state change failed");
                    BackendFailure::with_kind(FailureKind::Output, FailureKind::Output.summary())
                })
        })
    }

    /// Lets go of a held output: its path leaves, so the device can go back.
    pub(super) fn release_held(&self) {
        let released = {
            let mut state = self.state.lock();
            if !matches!(
                state.built.as_ref().map(|built| &built.tail),
                Some(Tail::Held(_))
            ) {
                return;
            }
            self.start_over(&mut state);
            state.playing = false;
            state.built.take()
        };
        if let Some(built) = released {
            built
                .pipeline
                .bus()
                .expect("pipeline bus")
                .unset_sync_handler();
            let _ = built.pipeline.set_state(gst::State::Null);
        }
        self.changed.notify_all();
    }

    /// The session's own time of what is heard now.
    pub(super) fn position(&self) -> Option<gst::ClockTime> {
        let pipeline = self
            .state
            .lock()
            .built
            .as_ref()
            .map(|built| built.pipeline.clone())?;
        pipeline.query_position::<gst::ClockTime>()
    }

    /// The frame of the session's time heard now.
    fn heard(&self) -> Option<u64> {
        Some(frames(self.position()?, self.rate()?))
    }

    /// Something waits for the output to take `frame`.
    fn watch(&self, frame: u64) {
        self.watched.fetch_min(frame, Ordering::AcqRel);
        if self.arrived.load(Ordering::Acquire) >= frame {
            let _ = self.inputs.send(WorkerInput::Wake);
        }
    }

    /// What players said of streams the output has now taken up to their start or end, and
    /// the pads of streams the mixer is done with.
    pub(super) fn take_due(&self) -> Vec<(Slot, PipelineId, gst::Message)> {
        let (feeds, played_out, filling) = {
            let mut state = self.state.lock();
            let mixed = self.mixed.load(Ordering::Acquire);
            if let Some(built) = &state.built {
                let mixer = built.mixer.clone();
                state.retired.retain(|(pad, end)| {
                    let passed = mixed > *end;
                    if passed {
                        mixer.release_request_pad(pad);
                    }
                    !passed
                });
            }
            let feeds = state
                .feeds
                .iter()
                .filter_map(|feed| feed.upgrade())
                .collect::<Vec<_>>();
            (feeds, state.played_out, state.filler.is_some())
        };
        let arrived = self.arrived.load(Ordering::Acquire);
        self.watched.store(u64::MAX, Ordering::Release);
        let mut due = Vec::new();
        let playing = feeds.iter().filter(|feed| !feed.has_ended()).count();
        for feed in &feeds {
            // A stream's end is heard once the output played it: another stream, or the
            // silence a held output plays on with, carries the output past it; the last one's
            // end is the output's own.
            let passed = playing > 0 || filling;
            let (messages, next) = feed.due(arrived, played_out, passed);
            due.extend(messages);
            if let Some(next) = next {
                self.watched.fetch_min(next, Ordering::AcqRel);
            }
        }
        // A frame may have arrived between reading and watching.
        if self.arrived.load(Ordering::Acquire) >= self.watched.load(Ordering::Acquire) {
            let _ = self.inputs.send(WorkerInput::Wake);
        }
        due
    }

    /// What a message the output posted means for the engine.
    pub(super) fn handle_message(self: &Arc<Self>, message: &gst::Message) -> SessionMessage {
        if EffectsBin::is_change_message(message) {
            return SessionMessage::Processing;
        }
        match message.view() {
            gst::MessageView::Eos(_) => {
                let changing = {
                    let mut state = self.state.lock();
                    state.played_out = state.changing.is_none();
                    state.changing.is_some()
                };
                if changing {
                    self.change_format();
                    SessionMessage::None
                } else {
                    SessionMessage::Due
                }
            }
            gst::MessageView::Error(_) => {
                let output = self
                    .state
                    .lock()
                    .built
                    .as_ref()
                    .and_then(|built| built.tail.output().factory())
                    .map(|factory| factory.name().to_string());
                SessionMessage::Failed(
                    gstreamer_playback_error(message, "output", output.as_deref()).unwrap_or_else(
                        || {
                            BackendFailure::with_kind(
                                FailureKind::Output,
                                FailureKind::Output.summary(),
                            )
                        },
                    ),
                )
            }
            gst::MessageView::Warning(warning) => {
                warn!(message = %warning.error(), details = ?warning.debug(), "GStreamer output warning");
                SessionMessage::None
            }
            // The output locked as it first played. A pause leaves it the audio it had, which
            // a resume plays on at once, so waiting again there only splits it from what
            // follows.
            gst::MessageView::StateChanged(change) if change.current() == gst::State::Playing => {
                let state = self.state.lock();
                if let Some(built) = &state.built
                    && message.src() == Some(built.pipeline.upcast_ref::<gst::Object>())
                {
                    built.pipeline.set_property("delay", 0_u64);
                }
                SessionMessage::None
            }
            gst::MessageView::Latency(_) => {
                let pipeline = self
                    .state
                    .lock()
                    .built
                    .as_ref()
                    .map(|built| built.pipeline.clone());
                if let Some(pipeline) = pipeline {
                    let _ = pipeline.recalculate_latency();
                }
                SessionMessage::None
            }
            gst::MessageView::ClockLost(_) => {
                let (pipeline, playing) = {
                    let state = self.state.lock();
                    (
                        state.built.as_ref().map(|built| built.pipeline.clone()),
                        state.playing,
                    )
                };
                // The documented recovery: pausing and resuming lets the pipeline select a clock.
                if let Some(pipeline) = pipeline.filter(|_| playing) {
                    let _ = pipeline.set_state(gst::State::Paused);
                    let _ = pipeline.set_state(gst::State::Playing);
                }
                SessionMessage::None
            }
            _ => self
                .with_tail(|tail| tail.processing.meter_message(message))
                .flatten()
                .map_or(SessionMessage::None, SessionMessage::Meter),
        }
    }

    /// Runs `apply` on what follows the mixer, when an output shared with other applications
    /// is open: a held one has no effects, volume or taps.
    pub(super) fn with_tail<T>(&self, apply: impl FnOnce(&mut AudioTail) -> T) -> Option<T> {
        match &mut self.state.lock().built.as_mut()?.tail {
            Tail::Shared(tail) => Some(apply(tail)),
            Tail::Passed { .. } | Tail::Held(_) => None,
        }
    }

    /// Runs `apply` on the path to a held output, when one is open.
    pub(super) fn with_held<T>(&self, apply: impl FnOnce(&mut HeldTail) -> T) -> Option<T> {
        match &mut self.state.lock().built.as_mut()?.tail {
            Tail::Held(tail) => Some(apply(tail)),
            Tail::Shared(_) | Tail::Passed { .. } => None,
        }
    }

    /// Whether the output's volume fade has played out.
    pub(super) fn fade_finished(&self) -> bool {
        let Some(end) = self.with_tail(|tail| tail.fade_end()).flatten() else {
            return true;
        };
        self.position().is_some_and(|position| position >= end)
    }

    /// The output's own element, as the device plays it.
    pub(super) fn output(&self) -> Option<gst::Element> {
        self.state
            .lock()
            .built
            .as_ref()
            .map(|built| built.tail.output().clone())
    }
}

/// Where the sound of two streams that follow each other on one player ends and begins.
#[derive(Clone, Copy)]
struct JoinBounds {
    /// The group of the stream that ends there; none until the player's first stream is
    /// in the mixer.
    stream: Option<Option<gst::GroupId>>,
    out_end: Option<gst::ClockTime>,
    /// Where the stream that follows it on this player starts, when one does. Where none
    /// does, the stream ends in the mixer where its sound does: the mixer waits for every
    /// stream in it, and the rest the player decodes comes no faster than it would play
    /// where a picture holds the player to the clock.
    next_start: Option<gst::ClockTime>,
}

/// Where a stretch of a stream sits in the session.
#[derive(Clone, Copy, Debug)]
struct Mark {
    epoch: u64,
    frame: u64,
    stream: gst::ClockTime,
    /// The stream's time that passes in a second of the session's.
    speed: f64,
    /// The player's own running time there: what its picture is timed by.
    running: gst::ClockTime,
}

impl FeedState {
    /// The session frame the stream starts on in the mixer: where it was planned to, or where
    /// its first block went.
    fn first_frame(&self, epoch: u64) -> Option<u64> {
        self.link.as_ref()?;
        self.start.or_else(|| {
            (self.marks.iter())
                .find(|mark| mark.epoch == epoch)
                .map(|mark| mark.frame)
        })
    }
}

struct FeedState {
    /// The player plays something: its blocks are taken.
    open: bool,
    /// The pad that feeds the mixer and the mixer's pad it is linked to.
    link: Option<(gst::Pad, gst::Pad)>,
    /// The frame the stream starts on, when one was planned for it.
    start: Option<u64>,
    /// The session frame the next block starts on.
    next: Option<u64>,
    /// The player's running time the next block is expected at.
    expected: Option<gst::ClockTime>,
    /// The session frames a second of this feed's blocks.
    rate: u64,
    announce: bool,
    need_segment: bool,
    /// The player's running time went on from before the session started: its next block is
    /// where the session starts, whatever running time it carries.
    carried: bool,
    /// The feed left a held output for a seek, and joins it again with what the seek brings.
    rejoins: bool,
    /// The block the player's sink prerolled with, until the thread has looked at it.
    prerolled: Option<gst::Sample>,
    /// The player starts where a seek takes it. Until that seek's flush, the block it
    /// prerolled with is not handed on: a held output takes no flush, and would play it.
    awaits_seek: bool,
    /// The block a paused player prerolled with, handed on already.
    early: Option<gst::Buffer>,
    /// The last block taken from the player.
    last: Option<gst::Buffer>,
    /// The player plays: its blocks keep coming.
    running: bool,
    /// The stream joins others: it comes in the session's format.
    joins: bool,
    /// The frame the stream ended on, once it has.
    ended: Option<u64>,
    /// The player's end reached its sink after the last flush. The sink itself still tells of
    /// an end from before a seek until it takes the flush, after this feed has: a stream taken
    /// as ended then would never play again.
    sink_ended: bool,
    marks: Vec<Mark>,
    /// The count of the stream the last block belonged to.
    stream: Option<u64>,
    /// The group of the stream the player is said to play: the first one in the mixer, then
    /// each whose start was passed on.
    current: Option<Option<gst::GroupId>>,
    /// Streams that began in the mixer, by their group, and the frame each began on.
    began: Vec<(Option<gst::GroupId>, u64)>,
    /// What the player's bus said of streams that started, until the output takes their start.
    started: Vec<(Option<gst::GroupId>, gst::Message)>,
    /// What the player's bus said of its end, until the output has played it.
    end: Option<gst::Message>,
    /// The player's session the held messages belong to.
    player: PipelineId,
    /// The frame the stream the player is said to play began on: what is heard before it
    /// belongs to the stream before, whose time is not this one's.
    current_from: u64,
    /// Counts the times the feed went into the mixer.
    links: u64,
    /// Where the sound of the stream that plays ends and that of the one after it begins.
    join: Option<JoinBounds>,
    /// Silence was cut ahead of the next block: it follows the last one, whatever running
    /// time it carries.
    spliced: bool,
    /// The group of the stream the last block belonged to.
    group: Option<Option<gst::GroupId>>,
    /// The stream that starts where its sound begins, and where that is.
    starting: Option<(Option<gst::GroupId>, gst::ClockTime)>,
    /// What the stream the player decodes last started as, and whether its codec is lossy.
    decoded: Option<(gst::Caps, bool)>,
    /// The stream ended in the mixer where its sound was cut, and the player's end was
    /// passed on there: the end the player reaches after it is not heard.
    cut: bool,
}

/// A player's end in the output session.
pub(super) struct Feed {
    slot: Slot,
    session: Arc<OutputSession>,
    sink: gst_app::AppSink,
    /// What the player converts to before the sink: the session's format for a stream that
    /// joins others, any layout otherwise.
    format: gst::Element,
    state: Mutex<FeedState>,
    wake: Condvar,
    /// Counts the player's flushes; each block carries the count it arrived under.
    generation: AtomicU64,
    /// Counts the streams whose blocks the player's sink was sent; each block carries the
    /// count of its own. `groups` holds the group of a stream that started and whose segment
    /// is still to come, and which group each count stands for, as the player numbers them.
    streams: AtomicU64,
    groups: Mutex<(
        Option<Option<gst::GroupId>>,
        Vec<(u64, Option<gst::GroupId>)>,
    )>,
    quit: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Feed {
    pub(super) fn new(name: &str, slot: Slot, session: &Arc<OutputSession>) -> Arc<Self> {
        let sink = gst_app::AppSink::builder()
            .name(format!("{name}-feed"))
            .caps(&handed())
            .sync(false)
            .max_buffers(1)
            .build();
        let format = gst::ElementFactory::make("capsfilter")
            .name(format!("{name}-feed-format"))
            .property("caps", any_layout())
            .build()
            .expect("capsfilter");
        let feed = Arc::new(Self {
            slot,
            session: Arc::clone(session),
            sink: sink.clone(),
            format,
            state: Mutex::new(FeedState {
                open: false,
                link: None,
                start: None,
                next: None,
                expected: None,
                rate: 0,
                announce: false,
                need_segment: false,
                carried: false,
                rejoins: false,
                prerolled: None,
                awaits_seek: false,
                early: None,
                last: None,
                running: false,
                joins: false,
                ended: None,
                sink_ended: false,
                marks: Vec::new(),
                stream: None,
                current: None,
                began: Vec::new(),
                started: Vec::new(),
                end: None,
                player: PipelineId(0),
                current_from: 0,
                links: 0,
                join: None,
                spliced: false,
                group: None,
                starting: None,
                decoded: None,
                cut: false,
            }),
            wake: Condvar::new(),
            generation: AtomicU64::new(0),
            streams: AtomicU64::new(0),
            groups: Mutex::default(),
            quit: AtomicBool::new(false),
            thread: Mutex::new(None),
        });
        let weak = Arc::downgrade(&feed);
        sink.static_pad("sink").expect("feed input").add_probe(
            gst::PadProbeType::BUFFER
                | gst::PadProbeType::BUFFER_LIST
                | gst::PadProbeType::EVENT_DOWNSTREAM
                | gst::PadProbeType::EVENT_FLUSH,
            move |_, info| {
                let Some(feed) = weak.upgrade() else {
                    return gst::PadProbeReturn::Ok;
                };
                let tag = |buffer: &mut gst::BufferRef| {
                    buffer.set_offset(feed.generation.load(Ordering::Acquire));
                    buffer.set_offset_end(feed.streams.load(Ordering::Acquire));
                };
                match &mut info.data {
                    Some(gst::PadProbeData::Buffer(buffer)) => tag(buffer.make_mut()),
                    Some(gst::PadProbeData::BufferList(list)) => {
                        list.make_mut().foreach_mut(|mut buffer, _| {
                            tag(buffer.make_mut());
                            std::ops::ControlFlow::Continue(Some(buffer))
                        });
                    }
                    Some(gst::PadProbeData::Event(event)) => feed.event(event),
                    _ => {}
                }
                gst::PadProbeReturn::Ok
            },
        );
        // The sink drops the block it prerolled with each time a block is asked of it, and
        // that is once for every event it holds: the feed keeps the block instead.
        let prerolls = Arc::downgrade(&feed);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_preroll(move |sink| {
                    if let Some(feed) = prerolls.upgrade() {
                        feed.state.lock().prerolled =
                            sink.property::<Option<gst::Sample>>("last-sample");
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let runner = Arc::downgrade(&feed);
        let thread = std::thread::Builder::new()
            .name(format!("{name}-feed"))
            .spawn(move || Feed::run(runner))
            .expect("feed thread");
        *feed.thread.lock() = Some(thread);
        feed
    }

    /// The elements a player's audio ends in: the format it converts to, then the sink.
    pub(super) fn elements(&self) -> (&gst::Element, &gst::Element) {
        (&self.format, self.sink.upcast_ref())
    }

    /// A seek in the player flushes the mixer and what the output holds, through the feed's
    /// pad; a stream that starts is counted, so its blocks tell where it began.
    fn event(self: &Arc<Self>, event: &gst::Event) {
        let seqnum = event.seqnum();
        match event.view() {
            gst::EventView::StreamStart(start) => {
                self.groups.lock().0 = Some(start.group_id());
            }
            // A stream's blocks follow its segment: what the player still held of the stream
            // before comes after the new stream's start, and before its segment.
            gst::EventView::Segment(_) => {
                let mut groups = self.groups.lock();
                if let Some(group) = groups.0.take() {
                    let serial = self.streams.fetch_add(1, Ordering::AcqRel) + 1;
                    groups.1.push((serial, group));
                    let excess = groups.1.len().saturating_sub(8);
                    groups.1.drain(..excess);
                }
            }
            gst::EventView::Eos(_) => self.state.lock().sink_ended = true,
            gst::EventView::FlushStart(_) => {
                self.generation.fetch_add(1, Ordering::AcqRel);
                let link = self.state.lock().link.clone();
                if let Some((src, _)) = link {
                    // A held output plays on, with silence until the stream is back from where
                    // the seek lands: flushed, its device would stop.
                    if self.session.is_held() {
                        self.state.lock().rejoins = true;
                        self.detach();
                    } else {
                        src.push_event(gst::event::FlushStart::builder().seqnum(seqnum).build());
                    }
                }
            }
            gst::EventView::FlushStop(_) => {
                let mut state = self.state.lock();
                state.prerolled = None;
                state.awaits_seek = false;
                state.early = None;
                state.last = None;
                state.next = None;
                state.expected = None;
                state.need_segment = true;
                state.carried = false;
                state.ended = None;
                state.sink_ended = false;
                state.cut = false;
                state.marks.clear();
                state.current_from = 0;
                // What was said of streams before the seek is true of them at once.
                state.began.iter_mut().for_each(|(_, frame)| *frame = 0);
                let link = state.link.clone();
                let rejoins = std::mem::take(&mut state.rejoins);
                drop(state);
                if rejoins {
                    if let Err(error) = self.attach(None) {
                        warn!(%error, "a feed could not join the held output again after a seek");
                    }
                    self.session.watch(0);
                } else if let Some((src, _)) = link {
                    // The flush ends in the mixer too, which drops what it mixes until then.
                    // An output that played then starts over and takes the feed again.
                    self.session.flushed();
                    src.push_event(gst::event::FlushStop::builder(true).seqnum(seqnum).build());
                    self.session.start_again();
                    self.session.watch(0);
                }
            }
            _ => {}
        }
    }

    /// The player starts where a seek takes it: what it prerolls with before goes nowhere.
    pub(super) fn await_seek(&self) {
        self.state.lock().awaits_seek = true;
    }

    /// The player starts something: its blocks are taken once the feed is in the mixer.
    pub(super) fn open(&self, player: PipelineId) {
        let mut state = self.state.lock();
        state.open = true;
        state.player = player;
        state.awaits_seek = false;
        state.join = None;
        state.starting = None;
        state.joins = false;
        state.running = false;
        state.decoded = None;
        self.format.set_property("caps", any_layout());
        self.wake.notify_all();
    }

    /// The player stops: the feed leaves the mixer, and what it held of the player is gone.
    pub(super) fn close(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.detach();
        let mut state = self.state.lock();
        state.open = false;
        state.running = false;
        state.joins = false;
        state.prerolled = None;
        state.early = None;
        state.last = None;
        state.ended = None;
        state.sink_ended = false;
        state.cut = false;
        state.marks.clear();
        state.began.clear();
        state.started.clear();
        state.end = None;
        self.wake.notify_all();
    }

    /// The stream joins others in the mixer, so it comes in the session's format; or it
    /// plays alone and brings its own.
    pub(super) fn set_joins(&self, joins: bool) {
        self.state.lock().joins = joins;
        self.choose_format();
    }

    /// A stream starts in the player, decoded as `caps`, from a codec that is `lossy` or not.
    pub(super) fn stream_starts(&self, caps: &gst::Caps, lossy: bool) {
        self.state.lock().decoded = Some((caps.clone(), lossy));
        self.choose_format();
    }

    /// Whether a stream queued behind the one that plays has started in the player and waits
    /// for the output to reach it.
    pub(super) fn awaits_stream_start(&self) -> bool {
        let state = self.state.lock();
        state.current.is_some()
            && (state.started.iter()).any(|(group, _)| Some(*group) != state.current)
    }

    /// What the stream the player decodes last started as.
    pub(super) fn decoded(&self) -> Option<gst::Caps> {
        self.state
            .lock()
            .decoded
            .as_ref()
            .map(|(caps, _)| caps.clone())
    }

    /// The tuple a held output plays a stream of `caps` in by itself.
    fn held_tuple_for(offered: &[OutputTuple], caps: &gst::Caps) -> Option<OutputTuple> {
        let (rate, channels) = caps_layout(caps)?;
        OutputTuple::resolve(offered, rate, channels)
    }

    /// The tuple a held output plays the player's stream in: the one resolved for what the
    /// feed hands on. None on a shared output, and until a stream started.
    pub(super) fn held_tuple(&self) -> Option<OutputTuple> {
        let offered = self.session.held_offer()?;
        Self::held_tuple_for(&offered, &self.format.property::<gst::Caps>("caps")).or_else(|| {
            // A stream prepared before the session had a format comes as it decodes.
            let handed = self.sink.static_pad("sink")?.current_caps()?;
            Self::held_tuple_for(&offered, &handed)
        })
    }

    /// The rate and channels the stream the player decodes plays in by itself, and whether an
    /// overlap may convert it anyway: only a lossy one on a held output, which plays no lossy
    /// stream as it is. None until a stream started.
    pub(super) fn own_layout(&self) -> Option<((u32, u16), bool)> {
        let (caps, lossy) = self.state.lock().decoded.clone()?;
        match self.session.held_offer() {
            Some(offered) => Self::held_tuple_for(&offered, &caps)
                .map(|tuple| ((tuple.rate, tuple.channels), lossy)),
            None => Some((caps_layout(&caps)?, false)),
        }
    }

    /// The rate and channels the feed hands its stream on in: those it converts to, else
    /// those the stream comes in. On a held output, those of the tuple resolved for them.
    pub(super) fn played_layout(&self) -> Option<(u32, u16)> {
        if self.session.held_offer().is_some() {
            return self.held_tuple().map(|tuple| (tuple.rate, tuple.channels));
        }
        caps_layout(&self.format.property::<gst::Caps>("caps")).or_else(|| {
            let handed = self.sink.static_pad("sink")?.current_caps()?;
            caps_layout(&handed)
        })
    }

    /// Fixes what the player converts to for the stream that starts: the session's format
    /// where the stream joins another, its own otherwise. On a held output its own is that of
    /// the tuple resolved for it, and a lossy stream, which no output plays as it is, goes
    /// on in the format that plays.
    pub(super) fn choose_format(&self) {
        let (joins, decoded) = {
            let state = self.state.lock();
            (state.joins, state.decoded.clone())
        };
        let session = self.session.format_caps();
        // A lossy track only joins the session's format if that format is ordinary decoded
        // audio. After a Dolby, DTS or DSD track the session is still in that bitstream
        // format, and a decoded track can't be converted into it.
        let plays_decoded = session
            .as_ref()
            .and_then(|caps| StreamFormat::of(caps))
            .is_some_and(|format| !format.undecoded());
        let caps = if joins || self.session.others_play(self) {
            session
        } else {
            match (self.session.held_offer(), decoded) {
                (Some(_), Some((_, true))) if plays_decoded => session,
                // The mixer takes the tuple's layout in its own samples.
                (Some(offered), Some((caps, _))) => {
                    Self::held_tuple_for(&offered, &caps).map(|tuple| {
                        let mut caps = tuple_caps(&tuple);
                        caps.make_mut().set("format", floating());
                        caps
                    })
                }
                _ => None,
            }
        };
        self.format
            .set_property("caps", caps.unwrap_or_else(any_layout));
    }

    /// Whether the player prepared its stream in another format than the session's, which a
    /// stream that joins needs: it converts from its next block on.
    pub(super) fn converts_late(&self) -> bool {
        if !self.state.lock().joins {
            return false;
        }
        let (Some(session), Some(current)) = (
            self.session.format_caps(),
            self.sink
                .static_pad("sink")
                .and_then(|pad| pad.current_caps()),
        ) else {
            return false;
        };
        let differs = match (
            gst_audio::AudioInfo::from_caps(&session),
            gst_audio::AudioInfo::from_caps(&current),
        ) {
            (Ok(session), Ok(current)) => !same_format(&session, &current),
            _ => false,
        };
        if differs {
            self.format.set_property("caps", session);
        }
        differs
    }

    /// Puts the feed in the mixer. Its stream starts on `at`, else where the mixer is.
    pub(super) fn attach(self: &Arc<Self>, at: Option<u64>) -> Result<(), BackendFailure> {
        if self.state.lock().link.is_some() {
            return Ok(());
        }
        let link = self.session.link(self)?;
        self.session.take_blocks();
        let mut state = self.state.lock();
        state.link = Some(link);
        state.links += 1;
        state.start = at;
        state.next = None;
        state.expected = None;
        state.announce = true;
        state.need_segment = true;
        state.ended = None;
        state.cut = false;
        state.joins = false;
        state.stream = None;
        state.current = None;
        state.began.clear();
        state.current_from = 0;
        state.spliced = false;
        state.group = None;
        self.wake.notify_all();
        Ok(())
    }

    /// Takes the feed out of the mixer.
    pub(super) fn detach(&self) {
        let (link, ended) = {
            let mut state = self.state.lock();
            (state.link.take(), state.ended)
        };
        if let Some((src, pad)) = link {
            self.session.unlink(self, &src, pad, ended);
        }
    }

    /// The session lets go of the feed; the mixer's pad it had goes back to the mixer.
    fn unlinked(&self) -> Option<gst::Pad> {
        let mut state = self.state.lock();
        state.marks.clear();
        let (src, pad) = state.link.take()?;
        let _ = src.unlink(&pad);
        Some(pad)
    }

    /// The player's running time goes on from before the session started.
    fn carry(&self) {
        self.state.lock().carried = true;
    }

    /// The stream follows silence that ended on `frame`: its first block starts there.
    fn follow_on(&self, frame: u64) {
        let mut state = self.state.lock();
        if state.next.is_none() {
            state.start = Some(frame);
            state.carried = true;
        }
    }

    /// Ends the session with what this feed handed it.
    fn end_session(&self) {
        if let Some((src, _)) = self.state.lock().link.clone() {
            src.push_event(gst::event::Eos::new());
        }
    }

    pub(super) fn is_attached(&self) -> bool {
        self.state.lock().link.is_some()
    }

    /// Where the stream the player is said to play ends, when before its own end, and where
    /// the stream that follows it on this player starts, when one does: both where their
    /// sound does.
    pub(super) fn set_join(
        &self,
        out_end: Option<gst::ClockTime>,
        next_start: Option<gst::ClockTime>,
    ) {
        let mut state = self.state.lock();
        state.join = Some(JoinBounds {
            stream: state.current,
            out_end,
            next_start,
        });
    }

    /// Another player's stream plays over the end of this one: nothing follows it on this
    /// player.
    pub(super) fn nothing_follows(&self) {
        if let Some(join) = self.state.lock().join.as_mut() {
            join.next_start = None;
        }
    }

    /// Which of its times in the mixer the feed is in now.
    fn link(&self) -> Option<u64> {
        let state = self.state.lock();
        state.link.as_ref().map(|_| state.links)
    }

    fn has_ended(&self) -> bool {
        self.state.lock().ended.is_some()
    }

    fn is_running(&self) -> bool {
        self.state.lock().running
    }

    /// The player plays or holds; the output follows.
    pub(super) fn set_running(&self, running: bool) -> Result<(), BackendFailure> {
        let attached = {
            let mut state = self.state.lock();
            state.running = running;
            state.link.is_some()
        };
        if attached {
            self.session.follow_feeds()
        } else {
            Ok(())
        }
    }

    /// The stream's own time of what is heard now, once the feed handed a block of it to the
    /// mixer: its start until the output has reached it.
    pub(super) fn position(&self) -> Option<gst::ClockTime> {
        let heard = self.session.heard().unwrap_or(0);
        let epoch = self.session.epoch.load(Ordering::Acquire);
        let arrived = self.session.arrived.load(Ordering::Acquire);
        let state = self.state.lock();
        let mut marks = state.marks.iter().filter(|mark| mark.epoch == epoch);
        // Until the output has a block of the stream, what it plays first is the block the
        // sink holds; the player's own clock runs ahead of it.
        let Some(first) = marks.next().filter(|_| state.link.is_some()) else {
            drop(state);
            return self.held();
        };
        // An output's clock runs on while it waits for audio, and a stream that follows is
        // the player's once its start was said: what is heard lies between the two.
        let last = state
            .began
            .iter()
            .filter(|(group, frame)| Some(*group) != state.current && *frame > state.current_from)
            .map(|(_, frame)| frame.saturating_sub(1))
            .min()
            .map_or(arrived, |next| arrived.min(next));
        let heard = heard.min(last).max(state.current_from);
        let mark = marks
            .take_while(|mark| mark.frame <= heard)
            .last()
            .unwrap_or(first);
        let time = |frames: u64| {
            let passed = frames as f64 / state.rate.max(1) as f64 * mark.speed;
            gst::ClockTime::from_nseconds((passed * NS as f64) as u64)
        };
        // Before the stream's first block the output plays the silence a seek left ahead of
        // it: the stream's time runs up to that block, as an output counts it. A stream that
        // waits for the frame it joins on is at its start until then.
        Some(if heard >= mark.frame {
            mark.stream + time(heard - mark.frame)
        } else {
            let silence = (mark.running.nseconds() as f64 * mark.speed) as u64;
            let ahead = time(mark.frame - heard).min(gst::ClockTime::from_nseconds(silence));
            mark.stream.saturating_sub(ahead)
        })
    }

    /// The stream's time of the block the player's sink holds.
    fn held(&self) -> Option<gst::ClockTime> {
        let sample = self.sink.property::<Option<gst::Sample>>("last-sample")?;
        let pts = sample.buffer()?.pts()?;
        sample
            .segment()?
            .downcast_ref::<gst::ClockTime>()?
            .to_stream_time(pts)
    }

    /// The player's running time of what is heard now, which its picture follows; in
    /// nanoseconds, below zero while the output has not reached the player's first block.
    pub(super) fn heard_running(&self) -> Option<i64> {
        let heard = self.session.heard()?;
        let epoch = self.session.epoch.load(Ordering::Acquire);
        let state = self.state.lock();
        state.link.as_ref()?;
        let mut marks = state.marks.iter().filter(|mark| mark.epoch == epoch);
        let first = marks.next()?;
        let mark = marks
            .take_while(|mark| mark.frame <= heard)
            .last()
            .unwrap_or(first);
        let ahead = (i128::from(heard) - i128::from(mark.frame)) * i128::from(NS)
            / i128::from(state.rate.max(1));
        i64::try_from(i128::from(mark.running.nseconds()) + ahead).ok()
    }

    /// Whether the output took the first frame of what the feed handed on since it joined the
    /// mixer.
    pub(super) fn reached_output(&self) -> bool {
        let epoch = self.session.epoch.load(Ordering::Acquire);
        let arrived = self.session.arrived.load(Ordering::Acquire);
        (self.state.lock().first_frame(epoch)).is_some_and(|first| first < arrived)
    }

    /// Whether the player's sound reaches the feed, and the output has played none of what the
    /// feed handed on since the output last started over: nothing heard yet tells how much
    /// later than its own time the player's picture shows. An output that starts plays its
    /// first frame only once its device took enough, and tells its start as heard until then.
    pub(super) fn sound_unheard(&self) -> bool {
        if !(self.sink.static_pad("sink")).is_some_and(|pad| pad.has_current_caps()) {
            return false;
        }
        let Some(heard) = self.session.heard() else {
            return false;
        };
        let epoch = self.session.epoch.load(Ordering::Acquire);
        let state = self.state.lock();
        state.link.is_some()
            && !(state.marks.iter())
                .find(|mark| mark.epoch == epoch)
                .is_some_and(|first| heard > first.frame)
    }

    /// The session frame the stream's time `stream` plays on, where the mixer has not passed
    /// it and it lies in the stretch of the stream the feed last handed on.
    pub(super) fn frame_at(&self, stream: gst::ClockTime) -> Option<u64> {
        let epoch = self.session.epoch.load(Ordering::Acquire);
        let mixed = self.session.mixed.load(Ordering::Acquire);
        let state = self.state.lock();
        state.link.as_ref()?;
        let mark = state.marks.last().filter(|mark| mark.epoch == epoch)?;
        let ahead =
            stream.checked_sub(mark.stream)?.nseconds() as f64 / mark.speed.max(f64::MIN_POSITIVE);
        let frame = mark.frame + (ahead * state.rate as f64 / NS as f64).round() as u64;
        (mixed..mixed + state.rate)
            .contains(&frame)
            .then_some(frame)
    }

    /// Keeps what the player's bus says of a stream's start or of its end, when the output
    /// has not taken that frame yet. False where the message goes on as it is.
    pub(super) fn hold(&self, message: &gst::Message) -> bool {
        let mut state = self.state.lock();
        if state.link.is_none() || !state.open {
            return false;
        }
        match message.view() {
            gst::MessageView::StreamStart(start) => {
                state.started.push((start.group_id(), message.clone()));
            }
            gst::MessageView::Eos(_) if state.cut => {}
            gst::MessageView::Eos(_) => state.end = Some(message.clone()),
            _ => return false,
        }
        drop(state);
        // The engine looks at what is due at once: the frame may have been taken already.
        self.session.watch(0);
        true
    }

    /// The held messages whose frame the output has taken, and the next frame one waits for.
    /// `passed` says another stream plays on in the output, so this one's end is heard once
    /// its frame is; else its end is heard when the output has played out.
    fn due(
        &self,
        arrived: u64,
        played_out: bool,
        passed: bool,
    ) -> (Vec<(Slot, PipelineId, gst::Message)>, Option<u64>) {
        let mut state = self.state.lock();
        let player = state.player;
        let ended = state
            .ended
            .is_some_and(|end| played_out || passed && end <= arrived);
        let mut due = Vec::new();
        let mut waiting = None::<u64>;
        let held = std::mem::take(&mut state.started);
        for (group, message) in held {
            let began = state
                .began
                .iter()
                .find(|(known, _)| *known == group)
                .map(|(_, frame)| *frame);
            match began {
                // From here on the player's position is the stream's that began.
                Some(frame) if frame <= arrived || played_out => {
                    state.began.retain(|(known, _)| *known != group);
                    state.current = Some(group);
                    state.current_from = frame;
                    due.push((self.slot, player, message));
                }
                // A stream that started and ended without a block is said to have started.
                None if ended => due.push((self.slot, player, message)),
                began => {
                    waiting = waiting.into_iter().chain(began).min();
                    state.started.push((group, message));
                }
            }
        }
        if ended && let Some(message) = state.end.take() {
            due.push((self.slot, player, message));
        }
        // A stream set up ahead of where it joins takes over once the output took its start.
        let first = state
            .first_frame(self.session.epoch.load(Ordering::Acquire))
            .filter(|first| *first >= arrived)
            .map(|first| first + 1);
        let next = waiting
            .into_iter()
            .chain(state.end.as_ref().and(state.ended).filter(|_| passed))
            .chain(first)
            .min();
        (due, next)
    }

    /// Takes what the player's sink holds, block by block, and hands it to the mixer.
    fn run(feed: std::sync::Weak<Self>) {
        loop {
            let Some(feed) = feed.upgrade() else {
                return;
            };
            {
                let mut state = feed.state.lock();
                while !(state.open && state.link.is_some()) && !feed.quit.load(Ordering::Acquire) {
                    feed.wake.wait_for(&mut state, Duration::from_millis(200));
                    if std::sync::Arc::strong_count(&feed) == 1 {
                        return;
                    }
                }
            }
            if feed.quit.load(Ordering::Acquire) {
                return;
            }
            // The block a paused player prerolled with goes on once the player has prerolled
            // whole: the output prerolls with it, and starts the moment both play. The sound
            // prerolls before a picture whose decoder is still starting, and an output that
            // prerolled then would play that block and wait for the player.
            let prerolled = feed
                .player_prerolled()
                .then(|| {
                    let mut state = feed.state.lock();
                    (!state.awaits_seek)
                        .then(|| state.prerolled.take())
                        .flatten()
                })
                .flatten();
            // A player that paused between two blocks prerolled with the next while the sink
            // still held the one before: that one goes on first, and the prerolled block as
            // the sink renders it. The sink is looked at after the prerolled block was taken,
            // so none it held before that block slips past it.
            let mut sample = feed.sink.try_pull_sample(gst::ClockTime::ZERO);
            if sample.is_none() {
                if let Some(prerolled) = prerolled
                    && let Some(buffer) = prerolled.buffer_owned()
                {
                    let mut state = feed.state.lock();
                    let known = [&state.early, &state.last]
                        .into_iter()
                        .flatten()
                        .any(|known| known.as_ptr() == buffer.as_ptr());
                    if !known && state.link.is_some() {
                        state.early = Some(buffer);
                        drop(state);
                        feed.take(&prerolled);
                    }
                }
                sample = feed.sink.try_pull_sample(gst::ClockTime::from_mseconds(10));
            }
            match sample {
                Some(sample) => {
                    // The sink renders what the player plays, the block it prerolled with too.
                    let early = {
                        let mut state = feed.state.lock();
                        state.prerolled = None;
                        state.early.take()
                    };
                    if let (Some(early), Some(buffer)) = (&early, sample.buffer())
                        && early.as_ptr() == buffer.as_ptr()
                    {
                        continue;
                    }
                    feed.take(&sample);
                }
                None => feed.end(),
            }
        }
    }

    /// Whether the player has prerolled every sink it has, its picture's too.
    fn player_prerolled(&self) -> bool {
        let mut player = self.sink.clone().upcast::<gst::Object>();
        while let Some(parent) = player.parent() {
            player = parent;
        }
        player.downcast::<gst::Element>().is_ok_and(|player| {
            player.state(gst::ClockTime::ZERO).0 != Ok(gst::StateChangeSuccess::Async)
        })
    }

    /// The player's stream ended: the mixer plays out what it has of it. An end from before a
    /// seek is not the end of what plays after it, so it goes on under the lock a flush takes.
    fn end(&self) {
        let state = self.state.lock();
        if !(state.sink_ended && self.sink.is_eos())
            || self.sink.current_state() < gst::State::Paused
        {
            return;
        }
        if state.ended.is_some() || state.link.is_none() {
            return;
        }
        // A held output plays silence on from where the stream ends, so it doesn't end with it.
        let end = (state.next).unwrap_or_else(|| self.session.mixed.load(Ordering::Acquire));
        let generation = self.generation.load(Ordering::Acquire);
        drop(state);
        self.session.fill_after(self, end);
        let state = self.state.lock();
        if self.generation.load(Ordering::Acquire) == generation {
            self.end_stream(state);
        }
    }

    /// The stream ends in the mixer, which plays out what it has of it.
    fn end_stream(&self, mut state: parking_lot::MutexGuard<'_, FeedState>) {
        if state.ended.is_some() {
            return;
        }
        let Some((src, _)) = state.link.clone() else {
            return;
        };
        let end = state
            .next
            .unwrap_or_else(|| self.session.mixed.load(Ordering::Acquire));
        state.ended = Some(end);
        let held = state.end.is_some();
        drop(state);
        if held {
            self.session.watch(end);
        }
        // The output goes on without a stream that ended.
        if let Err(error) = self.session.follow_feeds() {
            warn!(%error, "the output did not follow its feeds");
        }
        // With nothing of the feed's held: a funnel hands the end straight to the output's
        // sink, which keeps it until it has played what came before.
        src.push_event(gst::event::Eos::new());
    }

    fn take(&self, sample: &gst::Sample) {
        let (Some(buffer), Some(caps), Some(segment)) =
            (sample.buffer_owned(), sample.caps_owned(), sample.segment())
        else {
            return;
        };
        // A block from before the player's last flush.
        if buffer.offset() != self.generation.load(Ordering::Acquire) {
            return;
        }
        let Some(link) = self
            .link()
            .and_then(|link| self.session.accept(self, link, &caps))
        else {
            return;
        };
        let Some(format) = StreamFormat::of(&caps) else {
            return;
        };
        // Bursts and DSD go whole: a burst cut short is no burst, and no join trims them.
        let undecoded = format.undecoded();
        let rate = u64::from(format.rate);
        let generation = buffer.offset();
        let stream = buffer.offset_end();
        let group = self
            .groups
            .lock()
            .1
            .iter()
            .find(|(serial, _)| *serial == stream)
            .and_then(|(_, group)| *group);
        let mut state = self.state.lock();
        let Some((src, _)) = state.link.clone() else {
            return;
        };
        if state.links != link || buffer.offset() != self.generation.load(Ordering::Acquire) {
            return;
        }
        state.last = Some(buffer.clone());
        state.rate = rate;
        let Some(time) = segment.downcast_ref::<gst::ClockTime>() else {
            return;
        };
        // An output clips each block to its segment; the mixer sees one segment, so here.
        // The segment is narrowed to the stream's sound where a join says where that ends,
        // and where that of the stream after it begins.
        let mut bounds = time.clone();
        let last_group = state.group;
        let mut alone = false;
        if let Some(mut join) = state.join.filter(|_| !undecoded) {
            let ends = *join.stream.get_or_insert(group);
            state.join = Some(join);
            if ends == group {
                if let Some(end) = join
                    .out_end
                    .and_then(|end| time.position_from_stream_time(end))
                    && bounds.stop().is_none_or(|stop| end < stop)
                {
                    bounds.set_stop(end);
                    alone = join.next_start.is_none();
                }
            } else if last_group == Some(ends) {
                state.starting = join.next_start.map(|start| (group, start));
                state.join = None;
            }
        }
        match state.starting.filter(|_| !undecoded) {
            Some((starting, start)) if starting == group => {
                if let Some(start) = time.position_from_stream_time(start)
                    && bounds.start().is_none_or(|from| start > from)
                {
                    bounds.set_start(start);
                }
            }
            Some(_) => state.starting = None,
            None => {}
        }
        state.group = Some(group);
        let whole = buffer.size();
        let cut_off = alone
            && (bounds.stop())
                .zip(buffer.pts())
                .is_some_and(|(stop, pts)| pts >= stop);
        let clipped = if undecoded {
            Some(buffer)
        } else {
            let bpf = format.bpf.unwrap_or_default() as u32;
            gst_audio::audio_buffer_clip(buffer, bounds.as_ref(), format.rate, bpf)
        };
        let Some(mut buffer) = clipped else {
            // Nothing follows on this player: its stream ends where its sound does, and the
            // player's with it, whatever of the stream it still decodes. A held output plays
            // silence on from there.
            if cut_off {
                if state.ended.is_none() {
                    let end =
                        (state.next).unwrap_or_else(|| self.session.mixed.load(Ordering::Acquire));
                    drop(state);
                    self.session.fill_after(self, end);
                    let mut state = self.state.lock();
                    if state.ended.is_some()
                        || state.links != link
                        || self.generation.load(Ordering::Acquire) != generation
                    {
                        return;
                    }
                    state.cut = true;
                    let end = gst::message::Eos::builder().src(&self.sink).build();
                    state.end.get_or_insert(end);
                    self.end_stream(state);
                }
                return;
            }
            // Silence a join cuts: what follows continues where the sound left off.
            state.spliced |= bounds != *time;
            return;
        };
        state.spliced |= bounds != *time && buffer.size() != whole;
        let count = format.frames_in(&buffer);
        let running = buffer.pts().and_then(|pts| time.to_running_time(pts));
        let close =
            |a: gst::ClockTime, b: gst::ClockTime| a.nseconds().abs_diff(b.nseconds()) < ALIGNED;
        let spliced = std::mem::take(&mut state.spliced);
        let start = match (state.next, state.expected, running) {
            (Some(next), ..) if spliced => next,
            // Where the last block ended, as an output aligns blocks that are close.
            (Some(next), Some(expected), Some(running)) if close(expected, running) => next,
            // A real hole in the stream keeps its length.
            (Some(next), Some(expected), Some(running)) if running > expected => {
                next + frames(running - expected, rate)
            }
            (Some(next), ..) => next,
            // The player's running time zero sits where the stream was planned, or where the
            // mixer is, and the first block follows by its own running time, as an output
            // places it: after a seek that is not always zero. A player that plays on from an
            // earlier session starts the new one with its next block.
            (None, ..) => {
                let zero = state
                    .start
                    .take()
                    .unwrap_or_else(|| self.session.mixed.load(Ordering::Acquire));
                match (std::mem::take(&mut state.carried) || spliced, running) {
                    (false, Some(running)) => zero + frames(running, rate),
                    _ => zero,
                }
            }
        };
        let epoch = self.session.epoch.load(Ordering::Acquire);
        if let (Some(position), Some(running)) = (
            buffer.pts().and_then(|pts| time.to_stream_time(pts)),
            running,
        ) {
            let speed = (time.rate() * time.applied_rate()).abs();
            // The stretch goes on while both of the block's times are where it puts them.
            let known = state
                .marks
                .last()
                .filter(|mark| mark.epoch == epoch)
                .map(|mark| {
                    let passed = (start.saturating_sub(mark.frame)) as f64 / rate as f64;
                    let stream = mark.stream.nseconds() as f64 + passed * mark.speed * NS as f64;
                    let player = mark.running.nseconds() as f64 + passed * NS as f64;
                    (stream - position.nseconds() as f64)
                        .abs()
                        .max((player - running.nseconds() as f64).abs())
                });
            if known.is_none_or(|off| off > 1_000_000.0) {
                state.marks.push(Mark {
                    epoch,
                    frame: start,
                    stream: position,
                    speed,
                    running,
                });
                let excess = state.marks.len().saturating_sub(32);
                state.marks.drain(..excess);
            }
        }
        if state.stream != Some(stream) {
            state.stream = Some(stream);
            // The first stream in the mixer is the one the player is said to play.
            if state.current.is_none() {
                state.current = Some(group);
            }
            state.began.push((group, start));
            let excess = state.began.len().saturating_sub(8);
            state.began.drain(..excess);
            if !state.started.is_empty() {
                self.session.watch(start);
            }
        }
        state.next = Some(start + count);
        state.expected = running.map(|running| running + stamp(count, rate));
        let mut events = Vec::new();
        if std::mem::take(&mut state.announce) {
            events.push(gst::event::StreamStart::new(&format!("feed-{:p}", self)));
            events.push(gst::event::Caps::new(&caps));
        }
        if std::mem::take(&mut state.need_segment) {
            events.push(gst::event::Segment::new(&gst::FormattedSegment::<
                gst::ClockTime,
            >::new()));
        }
        drop(state);
        {
            let buffer = buffer.make_mut();
            buffer.set_pts(stamp(start, rate));
            buffer.set_dts(gst::ClockTime::NONE);
            buffer.set_duration(stamp(start + count, rate) - stamp(start, rate));
            buffer.set_offset(gst::format::Buffers::OFFSET_NONE);
            buffer.set_offset_end(gst::format::Buffers::OFFSET_NONE);
            buffer.unset_flags(gst::BufferFlags::DISCONT | gst::BufferFlags::RESYNC);
        }
        for event in events {
            src.push_event(event);
        }
        let _ = src.push(buffer);
    }
}

impl Feed {
    /// The player is gone: the thread that took its blocks ends.
    pub(super) fn shut_down(&self) {
        self.quit.store(true, Ordering::Release);
        self.wake.notify_all();
        self.session.changed.notify_all();
        if let Some(thread) = self.thread.lock().take() {
            let _ = thread.join();
        }
    }
}
