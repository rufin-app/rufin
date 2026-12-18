//! Packs parsed AC-3, E-AC-3 and DTS frames into IEC 61937 bursts carried as 16-bit stereo PCM,
//! so a PCM sink sends them to a receiver unchanged.

use gst::glib;
use gst::prelude::*;
use gst::subclass::prelude::*;
use gstreamer as gst;
use gstreamer_audio as gst_audio;
use parking_lot::Mutex;
use std::ops::ControlFlow;
use std::sync::LazyLock;

/// Output caps field naming what the bursts carry: `ac3`, `eac3` or `dts`.
pub const IEC61937_CODEC: &str = "iec61937-codec";
/// Output caps field that is true when the bursts carry only the input's core
/// (DTS-HD, or AC-3 with E-AC-3 substreams).
pub const IEC61937_CORE: &str = "iec61937-core";

/// Pa, Pb, Pc and Pd.
const PREAMBLE: usize = 8;

#[derive(Clone, Copy)]
enum Codec {
    Ac3,
    Eac3,
    /// Samples per frame, core frame bytes and input byte order.
    Dts {
        samples: u32,
        core: usize,
        big_endian: bool,
    },
}

#[derive(Clone, Copy)]
struct Input {
    codec: Codec,
    rate: u32,
}

impl Input {
    fn from_caps(caps: &gst::CapsRef) -> Option<Self> {
        let s = caps.structure(0)?;
        let codec = match s.name().as_str() {
            "audio/x-ac3" => Codec::Ac3,
            "audio/x-eac3" => Codec::Eac3,
            _ => {
                let samples = s.get::<i32>("block-size").ok()? as u32;
                let core = s.get::<i32>("frame-size").ok()? as usize;
                // A frame that leaves no room for the preamble is decoded instead.
                (PREAMBLE + core <= samples as usize * 4).then_some(())?;
                Codec::Dts {
                    samples,
                    core,
                    big_endian: s.get::<i32>("endianness").ok()? == 4321,
                }
            }
        };
        Some(Self {
            codec,
            rate: s.get::<i32>("rate").ok()? as u32,
        })
    }

    /// IEC 60958 frames (one 16-bit stereo sample) per burst, and their rate.
    fn period(&self) -> (u64, u32) {
        match self.codec {
            Codec::Ac3 => (1536, self.rate),
            Codec::Eac3 => (6144, self.rate * 4),
            Codec::Dts { samples, .. } => (samples.into(), self.rate),
        }
    }

    fn caps(&self, core: bool) -> gst::Caps {
        gst_audio::AudioCapsBuilder::new_interleaved()
            .format(gst_audio::AudioFormat::S16le)
            .channels(2)
            .rate(self.period().1 as i32)
            .field(
                IEC61937_CODEC,
                match self.codec {
                    Codec::Ac3 => "ac3",
                    Codec::Eac3 => "eac3",
                    Codec::Dts { .. } => "dts",
                },
            )
            .field(IEC61937_CORE, core)
            .build()
    }
}

/// The audio blocks of an E-AC-3 frame that starts a burst (independent substream 0, or AC-3),
/// `None` for the substream frames that join it.
fn eac3_blocks(frame: &[u8]) -> Option<u32> {
    let [_, _, stream, _, rate, bsid, ..] = *frame else {
        return None;
    };
    if bsid >> 3 <= 10 {
        return Some(6);
    }
    // Stream type 0 or 2 (independent) with substream id 0.
    (stream >> 3 & 0b01111 == 0).then(|| {
        if rate >> 6 == 3 {
            6
        } else {
            [1, 2, 3, 6][usize::from(rate >> 4 & 3)]
        }
    })
}

#[derive(Default)]
struct State {
    input: Option<Input>,
    core: bool,
    /// E-AC-3 frames waiting for their burst, the first one's PTS and their audio blocks.
    pending: Vec<u8>,
    pending_pts: Option<gst::ClockTime>,
    blocks: u32,
    /// The first burst's PTS since the last discontinuity, and the IEC frames sent since.
    base: Option<gst::ClockTime>,
    frames: u64,
}

impl State {
    /// `None` when the payload doesn't fit the burst period.
    fn burst(
        &mut self,
        input: &Input,
        pc: u16,
        payload: &[u8],
        pts: Option<gst::ClockTime>,
    ) -> Option<gst::Buffer> {
        let (frames, rate) = input.period();
        let mut data = vec![0; frames as usize * 4];
        let end = PREAMBLE + payload.len();
        if end > data.len() {
            return None;
        }
        let (pd, big_endian) = match input.codec {
            Codec::Eac3 => (payload.len(), true),
            // Bits of whole payload words, as FFmpeg's packer counts them.
            Codec::Ac3 => (payload.len().next_multiple_of(2) * 8, true),
            Codec::Dts { big_endian, .. } => (payload.len().next_multiple_of(2) * 8, big_endian),
        };
        for (word, value) in data
            .chunks_exact_mut(2)
            .zip([0xF872, 0x4E1F, pc, pd as u16])
        {
            word.copy_from_slice(&value.to_le_bytes());
        }
        data[PREAMBLE..end].copy_from_slice(payload);
        if big_endian {
            // A final odd byte becomes the high byte of its word.
            for word in data[PREAMBLE..end.next_multiple_of(2)].chunks_exact_mut(2) {
                word.swap(0, 1);
            }
        }
        let mut buffer = gst::Buffer::from_mut_slice(data);
        let buffer_mut = buffer.get_mut().unwrap();
        if self.frames == 0 {
            self.base = pts;
            buffer_mut.set_flags(gst::BufferFlags::DISCONT);
        }
        let time = |frames: u64| {
            gst::ClockTime::SECOND
                .mul_div_floor(frames, rate.into())
                .unwrap()
        };
        let start = time(self.frames);
        self.frames += frames;
        buffer_mut.set_pts(self.base.map(|base| base + start));
        buffer_mut.set_duration(time(self.frames) - start);
        Some(buffer)
    }

    /// The pending E-AC-3 burst when it holds all its blocks; a partial one is dropped.
    fn drain(&mut self, input: &Input) -> Option<Option<gst::Buffer>> {
        let payload = std::mem::take(&mut self.pending);
        let complete = std::mem::take(&mut self.blocks) >= 6;
        complete.then(|| self.burst(input, 0x15, &payload, self.pending_pts))
    }
}

glib::wrapper! {
    /// Takes `audio/x-ac3` and `audio/x-eac3` from ac3parse (`alignment=frame`) and 16-bit
    /// `audio/x-dts` from dcaparse; gives `audio/x-raw, S16LE, 2 channels` at the IEC rate with
    /// [`IEC61937_CODEC`] and [`IEC61937_CORE`]. 14-bit DTS and frames of other than 512, 1024 or
    /// 2048 samples are refused as not negotiated.
    pub struct Iec61937Framer(ObjectSubclass<imp::Iec61937Framer>)
        @extends gst::Element, gst::Object;
}

impl Iec61937Framer {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for Iec61937Framer {
    fn default() -> Self {
        Self::new()
    }
}

/// The caps of the bursts a parsed stream packs into, or None for a stream the framer refuses.
/// Whether they carry only its core shows once frames arrive.
pub fn iec61937_caps(parsed: &gst::CapsRef) -> Option<gst::Caps> {
    let takes = <imp::Iec61937Framer as ElementImpl>::pad_templates()
        .iter()
        .find(|template| template.direction() == gst::PadDirection::Sink)?
        .caps()
        .can_intersect(parsed);
    takes
        .then(|| Input::from_caps(parsed))?
        .map(|input| input.caps(false))
}

mod imp {
    use super::*;

    pub struct Iec61937Framer {
        sinkpad: gst::Pad,
        srcpad: gst::Pad,
        state: Mutex<State>,
    }

    impl Iec61937Framer {
        fn state(&self) -> parking_lot::MutexGuard<'_, State> {
            self.state.lock()
        }

        fn chain(&self, buffer: gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
            let mut state = self.state();
            let input = state.input.ok_or(gst::FlowError::NotNegotiated)?;
            let mut bursts = Vec::new();
            if buffer.flags().contains(gst::BufferFlags::DISCONT) {
                bursts.extend(state.drain(&input));
                state.frames = 0;
            }
            let pts = buffer.pts();
            let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
            let frame = map.as_slice();
            match input.codec {
                Codec::Ac3 => match *frame {
                    [_, _, _, _, _, info, ..] if info >> 3 <= 10 => {
                        let pc = 0x01 | u16::from(info & 7) << 8;
                        bursts.push(state.burst(&input, pc, frame, pts));
                    }
                    // E-AC-3 substreams extending an AC-3 stream stay out of AC-3 bursts.
                    _ => state.core = true,
                },
                Codec::Eac3 => {
                    let blocks = eac3_blocks(frame);
                    if blocks.is_some() && state.blocks >= 6 {
                        bursts.extend(state.drain(&input));
                    }
                    // A substream frame without its independent frame is dropped.
                    if !state.pending.is_empty() || blocks.is_some() {
                        if state.pending.is_empty() {
                            state.pending_pts = pts;
                        }
                        state.pending.extend_from_slice(frame);
                        state.blocks += blocks.unwrap_or(0);
                    }
                }
                Codec::Dts { samples, core, .. } => {
                    // DTS-HD frames follow their core with extension substreams.
                    state.core |= frame.len() > core;
                    let core = &frame[..core.min(frame.len())];
                    let pc = 11 + samples as u16 / 1024;
                    bursts.push(state.burst(&input, pc, core, pts));
                }
            }
            let caps = input.caps(state.core);
            drop(state);
            for burst in bursts {
                self.push(burst, &caps)?;
            }
            Ok(gst::FlowSuccess::Ok)
        }

        fn push(
            &self,
            burst: Option<gst::Buffer>,
            caps: &gst::Caps,
        ) -> Result<gst::FlowSuccess, gst::FlowError> {
            let Some(burst) = burst else {
                gst::element_imp_error!(
                    self,
                    gst::StreamError::Format,
                    ["Frames exceed their IEC 61937 burst period"]
                );
                return Err(gst::FlowError::Error);
            };
            let current = self.srcpad.current_caps();
            if current.as_ref() != Some(caps) {
                self.srcpad.push_event(gst::event::Caps::new(caps));
                if current.is_none() {
                    // The segment and later sticky events waited for the output caps.
                    self.sinkpad.sticky_events_foreach(|event| {
                        if event.type_() > gst::EventType::Caps {
                            self.srcpad.push_event(event.clone());
                        }
                        ControlFlow::Continue(gst::EventForeachAction::Keep)
                    });
                }
            }
            self.srcpad.push(burst)
        }

        /// Sends the pending E-AC-3 burst if it is complete.
        fn drain(&self) {
            let (burst, caps) = {
                let mut state = self.state();
                let Some(input) = state.input else {
                    return;
                };
                (state.drain(&input), input.caps(state.core))
            };
            if let Some(burst) = burst {
                let _ = self.push(burst, &caps);
            }
        }

        fn sink_event(&self, pad: &gst::Pad, event: gst::Event) -> bool {
            // Between two tracks in the same format no caps event comes, only the next track's
            // segment. Send the burst still waiting for its frames first, so it plays at its own
            // track's time, and count the next track's bursts afresh.
            if matches!(event.view(), gst::EventView::Segment(_)) {
                self.drain();
                self.state().frames = 0;
            }
            match event.view() {
                gst::EventView::Caps(caps) => {
                    let Some(input) = Input::from_caps(caps.caps()) else {
                        return false;
                    };
                    self.drain();
                    let mut state = self.state();
                    if state.input.map(|old| old.period().1) != Some(input.period().1) {
                        state.frames = 0;
                    }
                    state.input = Some(input);
                    state.core = false;
                    true
                }
                gst::EventView::Eos(_) => {
                    self.drain();
                    gst::Pad::event_default(pad, Some(&*self.obj()), event)
                }
                gst::EventView::FlushStop(_) => {
                    let mut state = self.state();
                    state.pending.clear();
                    state.blocks = 0;
                    state.frames = 0;
                    drop(state);
                    gst::Pad::event_default(pad, Some(&*self.obj()), event)
                }
                // Kept on the sink pad until the first burst sets the output caps.
                _ if event.is_sticky()
                    && event.type_() > gst::EventType::Caps
                    && self.srcpad.current_caps().is_none() =>
                {
                    true
                }
                _ => gst::Pad::event_default(pad, Some(&*self.obj()), event),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Iec61937Framer {
        const NAME: &'static str = "RufinIec61937Framer";
        type Type = super::Iec61937Framer;
        type ParentType = gst::Element;

        fn with_class(klass: &Self::Class) -> Self {
            let sinkpad = gst::Pad::builder_from_template(&klass.pad_template("sink").unwrap())
                .chain_function(|_, parent, buffer| {
                    Self::catch_panic_pad_function(
                        parent,
                        || Err(gst::FlowError::Error),
                        |framer| framer.chain(buffer),
                    )
                })
                .event_function(|pad, parent, event| {
                    Self::catch_panic_pad_function(
                        parent,
                        || false,
                        |framer| framer.sink_event(pad, event),
                    )
                })
                .build();
            let srcpad =
                gst::Pad::builder_from_template(&klass.pad_template("src").unwrap()).build();
            Self {
                sinkpad,
                srcpad,
                state: Mutex::default(),
            }
        }
    }

    impl ObjectImpl for Iec61937Framer {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_pad(&self.sinkpad).unwrap();
            obj.add_pad(&self.srcpad).unwrap();
        }
    }

    impl GstObjectImpl for Iec61937Framer {}

    impl ElementImpl for Iec61937Framer {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static METADATA: LazyLock<gst::subclass::ElementMetadata> = LazyLock::new(|| {
                gst::subclass::ElementMetadata::new(
                    "IEC 61937 framer",
                    "Codec/Payloader/Audio",
                    "Packs AC-3, E-AC-3 and DTS frames into IEC 61937 bursts",
                    "Rufin",
                )
            });
            Some(&METADATA)
        }

        fn pad_templates() -> &'static [gst::PadTemplate] {
            static PADS: LazyLock<Vec<gst::PadTemplate>> = LazyLock::new(|| {
                let frames = |name| {
                    gst::Structure::builder(name)
                        .field("framed", true)
                        .field("alignment", "frame")
                        .build()
                };
                let sink = gst::Caps::builder_full()
                    .structure(frames("audio/x-ac3"))
                    .structure(frames("audio/x-eac3"))
                    .structure(
                        gst::Structure::builder("audio/x-dts")
                            .field("framed", true)
                            .field("depth", 16)
                            .field("block-size", gst::List::new([512, 1024, 2048]))
                            .build(),
                    )
                    .build();
                let src = gst_audio::AudioCapsBuilder::new_interleaved()
                    .format(gst_audio::AudioFormat::S16le)
                    .channels(2)
                    .build();
                [
                    ("sink", gst::PadDirection::Sink, sink),
                    ("src", gst::PadDirection::Src, src),
                ]
                .into_iter()
                .map(|(name, direction, caps)| {
                    gst::PadTemplate::new(name, direction, gst::PadPresence::Always, &caps).unwrap()
                })
                .collect()
            });
            &PADS
        }

        fn change_state(
            &self,
            transition: gst::StateChange,
        ) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
            let result = self.parent_change_state(transition)?;
            if transition == gst::StateChange::PausedToReady {
                *self.state() = State::default();
            }
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ensure_gstreamer_initialized;
    use gstreamer_app as gst_app;
    use std::sync::Arc;

    #[derive(Default)]
    struct Run {
        caps: Option<gst::Caps>,
        bursts: Vec<gst::Buffer>,
        /// Whether every burst arrived in a time segment.
        timed: bool,
        /// The framer's input.
        frames: Vec<gst::Buffer>,
        /// Each burst's running time in the segment it arrived in.
        running: Vec<Option<gst::ClockTime>>,
    }

    struct Expected {
        pc: u16,
        pd: usize,
        /// Big-endian bitstream bytes.
        payload: Vec<u8>,
        pts: Option<gst::ClockTime>,
    }

    /// The framer and a sink collecting its output, in a pipeline.
    fn pipeline() -> (gst::Pipeline, Iec61937Framer, Arc<Mutex<Run>>) {
        ensure_gstreamer_initialized().unwrap();
        let pipeline = gst::Pipeline::new();
        let framer = Iec61937Framer::new();
        let run = Arc::new(Mutex::new(Run {
            timed: true,
            ..Run::default()
        }));
        let output = run.clone();
        // The tests feed from their own thread while the pipeline starts: a sink that takes
        // part in its state changes would hold that thread until the pipeline plays, which a
        // flush sent meanwhile can keep from ever happening.
        let sink = gst_app::AppSink::builder()
            .sync(false)
            .async_(false)
            .callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let mut output = output.lock();
                        let running = sample
                            .buffer()
                            .and_then(|buffer| buffer.pts())
                            .zip(sample.segment().and_then(|segment| {
                                segment.downcast_ref::<gst::ClockTime>().cloned()
                            }))
                            .and_then(|(pts, segment)| segment.to_running_time(pts));
                        output.running.push(running);
                        output.caps = sample.caps_owned();
                        output.bursts.push(sample.buffer_owned().unwrap());
                        output.timed &= sample
                            .segment()
                            .is_some_and(|segment| segment.format() == gst::Format::Time);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            )
            .build();
        pipeline
            .add_many([framer.upcast_ref::<gst::Element>(), sink.upcast_ref()])
            .unwrap();
        framer.link(&sink).unwrap();
        let input = run.clone();
        framer
            .static_pad("sink")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, probe| {
                input.lock().frames.push(probe.buffer().unwrap().clone());
                gst::PadProbeReturn::Ok
            });
        (pipeline, framer, run)
    }

    fn play(pipeline: &gst::Pipeline, feed: impl FnOnce()) -> Result<(), String> {
        pipeline.set_state(gst::State::Playing).unwrap();
        feed();
        let message = pipeline.bus().unwrap().timed_pop_filtered(
            gst::ClockTime::from_seconds(30),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipeline.set_state(gst::State::Null).unwrap();
        match message.as_ref().map(|message| message.view()) {
            Some(gst::MessageView::Eos(_)) => Ok(()),
            Some(gst::MessageView::Error(error)) => {
                Err(format!("{} {:?}", error.error(), error.debug()))
            }
            _ => Err("timed out".into()),
        }
    }

    /// Frames what `upstream`, ending in a parser, gives.
    fn frame(upstream: &str) -> Result<Run, String> {
        frame_with(upstream, |_| {})
    }

    fn frame_with(upstream: &str, setup: impl FnOnce(&gst::Bin)) -> Result<Run, String> {
        let (pipeline, framer, run) = pipeline();
        // Only the parser's output is exposed; a demuxer links to the parser later.
        let source = gst::parse::bin_from_description(upstream, false).unwrap();
        setup(&source);
        let output = source.find_unlinked_pad(gst::PadDirection::Src).unwrap();
        source
            .add_pad(&gst::GhostPad::with_target(&output).unwrap())
            .unwrap();
        pipeline.add(&source).unwrap();
        source.link(&framer).unwrap();
        play(&pipeline, || {})?;
        Ok(std::mem::take(&mut *run.lock()))
    }

    fn frame_file(bytes: &[u8], parser: &str) -> Result<Run, String> {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("input");
        std::fs::write(&path, bytes).unwrap();
        // A property, not the description: its parser takes a Windows path's backslashes as
        // escapes.
        frame_with(&format!("filesrc name=input ! {parser}"), |source| {
            source
                .by_name("input")
                .unwrap()
                .set_property("location", path.to_str().unwrap());
        })
    }

    fn encode(upstream: &str) -> Vec<u8> {
        ensure_gstreamer_initialized().unwrap();
        let pipeline = gst::parse::launch(&format!("{upstream} ! appsink name=out sync=false"))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        let sink = pipeline
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        // An encoder that fails posts an error and never ends the stream: watch for both.
        let (bus, started) = (pipeline.bus().unwrap(), std::time::Instant::now());
        let mut bytes = Vec::new();
        loop {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                bytes.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
                continue;
            }
            match bus
                .pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error])
                .as_ref()
                .map(|message| message.view())
            {
                Some(gst::MessageView::Eos(_)) => break,
                Some(gst::MessageView::Error(error)) => {
                    panic!("{upstream} failed: {} {:?}", error.error(), error.debug())
                }
                _ => assert!(
                    started.elapsed() < std::time::Duration::from_secs(30),
                    "{upstream} timed out"
                ),
            }
        }
        // The last samples can arrive with the end.
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
            bytes.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
        }
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(!bytes.is_empty(), "{upstream} encoded nothing");
        bytes
    }

    fn bytes(buffer: &gst::Buffer) -> Vec<u8> {
        buffer.map_readable().unwrap().to_vec()
    }

    /// Checks the output caps, then each burst's preamble, payload, padding and timing:
    /// `frames` IEC frames per burst, on one clock from the first burst, at its input frame's PTS
    /// where one is expected.
    fn check(run: &Run, codec: &str, core: bool, rate: u32, frames: u64, expected: &[Expected]) {
        let s = run
            .caps
            .as_ref()
            .expect("output caps")
            .structure(0)
            .unwrap();
        assert_eq!(
            (
                s.name().as_str(),
                s.get::<&str>("format").unwrap(),
                s.get::<&str>("layout").unwrap(),
                s.get::<i32>("channels").unwrap(),
                s.get::<i32>("rate").unwrap(),
                s.get::<&str>(IEC61937_CODEC).unwrap(),
                s.get::<bool>(IEC61937_CORE).unwrap(),
            ),
            (
                "audio/x-raw",
                "S16LE",
                "interleaved",
                2,
                rate as i32,
                codec,
                core
            )
        );
        assert!(run.timed, "bursts outside a time segment");
        assert_eq!(run.bursts.len(), expected.len(), "bursts");
        let time = |n: u64| {
            gst::ClockTime::SECOND
                .mul_div_floor(n, rate.into())
                .unwrap()
        };
        let first = run.bursts[0].pts().unwrap();
        for (index, (burst, expected)) in run.bursts.iter().zip(expected).enumerate() {
            let data = bytes(burst);
            assert_eq!(data.len() as u64, frames * 4, "burst {index} period");
            let words: Vec<u16> = data
                .chunks_exact(2)
                .map(|word| u16::from_le_bytes([word[0], word[1]]))
                .collect();
            assert_eq!(
                words[..4],
                [0xF872, 0x4E1F, expected.pc, expected.pd as u16],
                "burst {index} preamble"
            );
            let payload: Vec<u8> = words[4..].iter().flat_map(|w| w.to_be_bytes()).collect();
            let (body, padding) = payload.split_at(expected.payload.len());
            assert!(body == expected.payload, "burst {index} payload");
            assert!(padding.iter().all(|&b| b == 0), "burst {index} padding");
            let start = index as u64 * frames;
            assert_eq!(burst.pts(), Some(first + time(start)), "burst {index} PTS");
            assert_eq!(
                burst.duration(),
                Some(time(start + frames) - time(start)),
                "burst {index} duration"
            );
            assert_eq!(
                burst.flags().contains(gst::BufferFlags::DISCONT),
                index == 0,
                "burst {index} discontinuity"
            );
            // Parsers add up rounded frame durations; a frame lasts 5 ms or more.
            if let Some(input) = expected.pts {
                assert!(
                    burst.pts().unwrap().nseconds().abs_diff(input.nseconds()) < 100_000,
                    "burst {index} at {} for input at {input}",
                    burst.pts().unwrap()
                );
            }
        }
    }

    /// One burst per group of `size` input frames; a trailing partial group has none.
    fn eac3_expected(frames: &[gst::Buffer], size: usize) -> Vec<Expected> {
        frames
            .chunks_exact(size)
            .map(|group| {
                let payload = group.iter().flat_map(bytes).collect::<Vec<_>>();
                Expected {
                    pc: 0x15,
                    pd: payload.len(),
                    payload,
                    pts: group[0].pts(),
                }
            })
            .collect()
    }

    /// An E-AC-3 frame at 48 kHz, stereo, of `words` 16-bit words filled with `fill`.
    fn eac3_frame(stream_type: u8, blocks: usize, words: usize, fill: u8) -> Vec<u8> {
        let mut frame = vec![fill; words * 2];
        let size = words - 1;
        let code = [1, 2, 3, 6].iter().position(|&b| b == blocks).unwrap() as u8;
        frame[..6].copy_from_slice(&[
            0x0B,
            0x77,
            stream_type << 6 | (size >> 8) as u8,
            size as u8,
            code << 4 | 2 << 1,
            16 << 3,
        ]);
        frame
    }

    #[test]
    fn ac3_frames_become_one_burst_each() {
        let run = frame(
            "audiotestsrc num-buffers=60 ! audio/x-raw,rate=44100,channels=2 \
             ! avenc_ac3 bitrate=448000 audio-service-type=hi ! ac3parse",
        )
        .unwrap();
        let expected: Vec<_> = run
            .frames
            .iter()
            .map(|frame| {
                let payload = bytes(frame);
                Expected {
                    pc: 0x01 | u16::from(payload[5] & 7) << 8,
                    pd: payload.len() * 8,
                    payload,
                    pts: frame.pts(),
                }
            })
            .collect();
        // Pc carries the frame's bitstream mode (hearing impaired).
        assert_eq!(expected[0].pc, 0x0301);
        check(&run, "ac3", false, 44_100, 1536, &expected);
    }

    #[test]
    fn eac3_bursts_hold_six_blocks_of_every_substream() {
        let run = frame(
            "audiotestsrc num-buffers=60 ! audio/x-raw,rate=48000,channels=2 \
             ! avenc_eac3 ! ac3parse",
        )
        .unwrap();
        check(
            &run,
            "eac3",
            false,
            192_000,
            6144,
            &eac3_expected(&run.frames, 1),
        );

        // Encoders write 6 blocks per frame; these frames carry fewer, some with a
        // dependent substream, and end with a partial burst.
        for blocks in [1, 2, 3, 6] {
            for dependent in [false, true] {
                let per_burst = 6 / blocks;
                let units = per_burst * 4 + usize::from(blocks < 6);
                let mut stream = Vec::new();
                for unit in 0..units {
                    let fill = 0x80 | unit as u8;
                    stream.extend(eac3_frame(0, blocks, 64 + unit * 7, fill));
                    if dependent {
                        stream.extend(eac3_frame(1, blocks, 40 + unit, !fill));
                    }
                }
                let run = frame_file(&stream, "ac3parse").unwrap();
                assert_eq!(run.frames.len(), units * (1 + usize::from(dependent)));
                let size = per_burst * (1 + usize::from(dependent));
                let mut expected = eac3_expected(&run.frames, size);
                if dependent {
                    // ac3parse 1.28 advances its PTS over dependent frames too; bursts keep
                    // their period from the first one.
                    expected
                        .iter_mut()
                        .skip(1)
                        .for_each(|burst| burst.pts = None);
                }
                check(&run, "eac3", false, 192_000, 6144, &expected);
            }
        }
    }

    #[test]
    fn eac3_pending_burst_leaves_in_its_own_segment() {
        // Two tracks in a row in the same format: no caps event between them, only the second
        // track's segment. The burst still waiting for frames belongs to the first track and must
        // go out in its segment.
        let (pipeline, framer, run) = pipeline();
        let pad = gst::Pad::builder(gst::PadDirection::Src).build();
        pad.link(&framer.static_pad("sink").unwrap()).unwrap();
        let push = |pts: u64| {
            let mut buffer = gst::Buffer::from_mut_slice(eac3_frame(0, 6, 32, 0x80 | pts as u8));
            let buffer_mut = buffer.get_mut().unwrap();
            buffer_mut.set_pts(gst::ClockTime::from_mseconds(pts));
            // The parser marks the first frame of each segment, as baseparse does.
            if pts == 0 {
                buffer_mut.set_flags(gst::BufferFlags::DISCONT);
            }
            assert!(pad.push(buffer).is_ok());
        };
        play(&pipeline, || {
            pad.set_active(true).unwrap();
            pad.push_event(gst::event::StreamStart::new("first"));
            pad.push_event(gst::event::Caps::new(
                &gst::Caps::builder("audio/x-eac3")
                    .field("framed", true)
                    .field("alignment", "frame")
                    .field("rate", 48_000)
                    .field("channels", 2)
                    .build(),
            ));
            pad.push_event(gst::event::Segment::new(&gst::FormattedSegment::<
                gst::ClockTime,
            >::new()));
            for pts in [0, 32, 64] {
                push(pts);
            }
            // The second track's timestamps start at 0 again; it plays 96 ms after the first.
            let mut next = gst::FormattedSegment::<gst::ClockTime>::new();
            next.set_base(gst::ClockTime::from_mseconds(96));
            pad.push_event(gst::event::StreamStart::new("second"));
            pad.push_event(gst::event::Segment::new(&next));
            for pts in [0, 32] {
                push(pts);
            }
            pad.push_event(gst::event::Eos::new());
        })
        .unwrap();
        let running: Vec<_> = run
            .lock()
            .running
            .iter()
            .map(|time| time.map(gst::ClockTime::mseconds))
            .collect();
        assert_eq!(running, [0, 32, 64, 96, 128].map(Some));
    }

    #[test]
    fn eac3_partial_bursts_end_at_discontinuities_and_flushes() {
        let (pipeline, framer, run) = pipeline();
        let pad = gst::Pad::builder(gst::PadDirection::Src).build();
        pad.link(&framer.static_pad("sink").unwrap()).unwrap();
        let mut sent = Vec::new();
        let mut push = |pts: u64, discont: bool| {
            let mut buffer = gst::Buffer::from_mut_slice(eac3_frame(0, 1, 32, 0x80 | pts as u8));
            let buffer_mut = buffer.get_mut().unwrap();
            buffer_mut.set_pts(gst::ClockTime::from_mseconds(pts));
            if discont {
                buffer_mut.set_flags(gst::BufferFlags::DISCONT);
            }
            sent.push(buffer.clone());
            assert!(pad.push(buffer).is_ok());
        };
        play(&pipeline, || {
            pad.set_active(true).unwrap();
            pad.push_event(gst::event::StreamStart::new("eac3"));
            pad.push_event(gst::event::Caps::new(
                &gst::Caps::builder("audio/x-eac3")
                    .field("framed", true)
                    .field("alignment", "frame")
                    .field("rate", 48_000)
                    .field("channels", 2)
                    .build(),
            ));
            let segment = gst::FormattedSegment::<gst::ClockTime>::new();
            pad.push_event(gst::event::Segment::new(&segment));
            // Three blocks, then a discontinuity with six and one more.
            for (index, pts) in [0, 5, 10, 1000, 1005, 1010, 1016, 1021, 1026, 1032]
                .into_iter()
                .enumerate()
            {
                push(pts, index == 3);
            }
            pad.push_event(gst::event::FlushStart::new());
            pad.push_event(gst::event::FlushStop::new(true));
            pad.push_event(gst::event::Segment::new(&segment));
            for pts in [2000, 2005, 2010, 2016, 2021, 2026] {
                push(pts, false);
            }
            pad.push_event(gst::event::Eos::new());
        })
        .unwrap();
        let run = run.lock();
        let expected: Vec<_> = [&sent[3..9], &sent[10..16]]
            .into_iter()
            .map(|group| group.iter().flat_map(bytes).collect::<Vec<_>>())
            .collect();
        assert_eq!(run.bursts.len(), 2);
        for ((burst, payload), pts) in run.bursts.iter().zip(expected).zip([1000, 2000]) {
            assert_eq!(burst.pts(), Some(gst::ClockTime::from_mseconds(pts)));
            assert!(burst.flags().contains(gst::BufferFlags::DISCONT));
            let data = bytes(burst);
            assert_eq!(
                u16::from_le_bytes([data[6], data[7]]) as usize,
                payload.len()
            );
            let body: Vec<u8> = data[8..8 + payload.len()]
                .chunks_exact(2)
                .flat_map(|word| [word[1], word[0]])
                .collect();
            assert!(body == payload);
        }
    }

    fn dts_frames(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        let mut rest = stream;
        while rest.len() >= 8 {
            let size = (usize::from(rest[5] & 3) << 12
                | usize::from(rest[6]) << 4
                | usize::from(rest[7] >> 4))
                + 1;
            frames.push(rest[..size].to_vec());
            rest = &rest[size..];
        }
        frames
    }

    /// Rewrites a big-endian DTS frame's sample count and size; the payload is cut or zero-filled.
    fn dts_frame(frame: &[u8], samples: usize, size: usize) -> Vec<u8> {
        let mut frame = frame.to_vec();
        frame.resize(size, 0);
        let (blocks, size) = (samples / 32 - 1, size - 1);
        frame[4] = frame[4] & !1 | (blocks >> 6) as u8;
        frame[5] = (blocks as u8 & 0x3f) << 2 | (size >> 12) as u8;
        frame[6] = (size >> 4) as u8;
        frame[7] = frame[7] & 0x0f | (size as u8 & 0x0f) << 4;
        frame
    }

    fn swap_words(bytes: &[u8]) -> Vec<u8> {
        bytes
            .chunks(2)
            .flat_map(|w| w.iter().rev().copied())
            .collect()
    }

    #[test]
    fn dts_bursts_follow_frame_size_and_byte_order() {
        let encoded = encode(
            "audiotestsrc num-buffers=80 ! audio/x-raw,rate=48000,channels=2 \
             ! avenc_dca strict=experimental",
        );
        let frames = dts_frames(&encoded);
        let expect = |run: &Run, samples: usize, core: usize| -> Vec<Expected> {
            run.frames
                .iter()
                .map(|frame| {
                    let payload = bytes(frame)[..core].to_vec();
                    Expected {
                        pc: 11 + samples as u16 / 1024,
                        pd: payload.len().next_multiple_of(2) * 8,
                        payload,
                        pts: frame.pts(),
                    }
                })
                .collect()
        };

        let size = frames[0].len();
        let big_endian = frame_file(&encoded, "dcaparse").unwrap();
        check(
            &big_endian,
            "dts",
            false,
            48_000,
            512,
            &expect(&big_endian, 512, size),
        );
        // Little-endian input gives the same bursts.
        let little_endian = frame_file(&swap_words(&encoded), "dcaparse").unwrap();
        assert_eq!(little_endian.bursts.len(), big_endian.bursts.len());
        for (a, b) in little_endian.bursts.iter().zip(&big_endian.bursts) {
            assert!(bytes(a) == bytes(b));
        }
        assert_eq!(little_endian.caps, big_endian.caps);

        // Types II and III, the last with an odd frame size, counted in whole words.
        for (samples, size) in [(1024, size), (2048, size - 1)] {
            let stream: Vec<u8> = frames
                .iter()
                .flat_map(|frame| dts_frame(frame, samples, size))
                .collect();
            let run = frame_file(&stream, "dcaparse").unwrap();
            check(
                &run,
                "dts",
                false,
                48_000,
                samples as u64,
                &expect(&run, samples, size),
            );
        }

        // DTS-HD: an extension substream follows each core and stays out of the bursts.
        let extension = |index: usize| {
            let mut substream = vec![0x64, 0x58, 0x20, 0x25];
            // User bits, substream index 0, short header of 16 bytes, 96 bytes in all.
            let header = (16_u64 << 21 | 95 << 5).to_be_bytes();
            substream.extend_from_slice(&header[3..]);
            substream.resize(96, index as u8);
            substream
        };
        let stream: Vec<u8> = frames
            .iter()
            .enumerate()
            .flat_map(|(index, frame)| [frame.clone(), extension(index)].concat())
            .collect();
        let run = frame_file(&stream, "dcaparse").unwrap();
        assert_eq!(bytes(&run.frames[0]).len(), size + 96);
        check(&run, "dts", true, 48_000, 512, &expect(&run, 512, size));
    }

    #[test]
    fn fourteen_bit_dts_is_refused() {
        let encoded = encode(
            "audiotestsrc num-buffers=20 ! audio/x-raw,rate=48000,channels=2 \
             ! avenc_dca strict=experimental bitrate=768000",
        );
        // Each frame's bits in 14-bit words, sign-extended to 16 bits; the frames would fit
        // their bursts.
        let mut stream = Vec::new();
        for frame in dts_frames(&encoded) {
            let bits: Vec<u16> = frame
                .iter()
                .flat_map(|byte| (0..8).rev().map(move |bit| u16::from(byte >> bit & 1)))
                .collect();
            for chunk in bits.chunks(14) {
                let word = chunk.iter().fold(0, |word, &bit| word << 1 | bit) << (14 - chunk.len());
                let word = if word & 0x2000 != 0 {
                    word | 0xC000
                } else {
                    word
                };
                stream.extend_from_slice(&word.to_be_bytes());
            }
        }
        let error = frame_file(&stream, "dcaparse")
            .err()
            .expect("14-bit DTS refused");
        assert!(error.contains("not-negotiated"), "{error}");
    }
}
