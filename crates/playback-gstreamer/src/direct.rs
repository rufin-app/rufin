//! Bit-perfect output: an output Rufin holds for itself gets each stream's decoded samples as
//! they are, in the one tuple resolved for that stream. Nothing changes them on the way: no
//! effects, volume or dither. Decoded streams reach it through the output session's mixer,
//! which hands one stream on as it came and sums two that overlap. DSD isn't decoded at all
//! where the output takes it: as DSD itself, or packed into PCM samples (DoP) for the
//! converter behind an output that takes only PCM; it and compressed audio for the receiver
//! behind the output pass from the player straight to the device.

use super::*;
use std::sync::atomic::AtomicBool;

/// An output Rufin holds for itself.
pub(super) trait DirectDevice: Send + Sync + std::fmt::Debug {
    /// The combinations the output takes, probed together.
    fn tuples(&self) -> &[OutputTuple];
    /// A sink playing to the output.
    fn make_sink(&self, name: &str) -> Result<gst::Element, BackendFailure>;
    /// What the hardware runs at, where it can be read, once the sink runs; an error when the
    /// output doesn't play the stream as it accepted it.
    fn readback(&self) -> Result<Option<OutputTuple>, String>;
    /// Sets the output's own level to `gain` (linear, up to the level it had when held) and its
    /// mute; false where it has no mute of its own, so silence stands in.
    fn set_level(&self, gain: f64, muted: bool) -> bool;
    /// Whether it has a level of its own that `set_level` sets; a fixed one stays as it is.
    fn has_own_volume(&self) -> bool;
    /// How long it takes to lock to a stream once it opens or changes rate: it plays silence
    /// that long first.
    fn lock_delay(&self) -> Duration {
        LOCK_DELAY
    }
    /// Whether Rufin plays to it: while it doesn't, the output may give way to another
    /// application that asks.
    fn set_playing(&self, _playing: bool) {}
    /// Whether the receiver behind it decodes `codec` at `rate` from IEC 61937 bursts; None
    /// where the output can't tell and its user says.
    fn decodes(&self, _codec: ReceiverCodec, _rate: u32) -> Option<bool> {
        Some(false)
    }
    /// Whether it plays in its full mode, where it has a basic one beside it.
    fn full_mode(&self) -> Option<bool> {
        None
    }
    /// The next hold, in its other mode, takes it on as this one lets go, without giving it back
    /// in between.
    fn hand_over(&self) {}
    /// A sink sending IEC 61937 bursts at `rate` to the output.
    fn make_burst_sink(&self, _name: &str, _rate: u32) -> Result<gst::Element, BackendFailure> {
        Err(BackendFailure::from(
            "This output takes no compressed audio",
        ))
    }
    /// What the output takes as DSD itself.
    fn dsd(&self) -> &[DsdTuple] {
        &[]
    }
    /// A sink playing DSD to the output as it is.
    fn make_dsd_sink(&self, _name: &str) -> Result<gst::Element, BackendFailure> {
        Err(BackendFailure::from("This output takes no DSD"))
    }
    /// What the hardware runs at while it plays DSD as it is, where `readback` reads PCM.
    fn dsd_readback(&self) -> Result<Option<DsdTuple>, String> {
        Ok(None)
    }
}

/// How a stream reaches a held output without being decoded.
#[derive(Clone, Debug)]
pub(super) enum Undecoded {
    /// Compressed audio in IEC 61937 bursts, for the receiver behind the output.
    Bursts(gst::Caps),
    /// DSD as it is, or packed into PCM samples (DoP).
    Dsd(HeldFormat),
}

impl Undecoded {
    /// How the stream of `format` passes to `device`, among the tuples it may play; None where
    /// it decodes instead.
    pub(super) fn of(
        device: &dyn DirectDevice,
        offered: &[OutputTuple],
        format: &gst::CapsRef,
        settings: &BackendAudioSettings,
    ) -> Option<Self> {
        if let Some(dsd) = dsd_format(format) {
            return device
                .dsd()
                .contains(&dsd)
                .then_some(HeldFormat::Dsd { tuple: dsd })
                .or_else(|| {
                    settings
                        .dop
                        .then(|| dsd.dop(offered))
                        .flatten()
                        .map(|tuple| HeldFormat::Dop { tuple })
                })
                .map(Self::Dsd);
        }
        bursts_for(device, offered, format, &settings.receiver_codecs).map(Self::Bursts)
    }
}

/// The rate and channels of DSD caps: GStreamer counts DSD in bytes a second.
pub(super) fn dsd_format(caps: &gst::CapsRef) -> Option<DsdTuple> {
    let structure = caps.structure(0)?;
    if structure.name() != "audio/x-dsd" {
        return None;
    }
    let (rate, channels) = caps_layout(caps)?;
    Some(DsdTuple {
        rate: rate.checked_mul(8)?,
        channels,
    })
}

fn dsd_caps(tuple: &DsdTuple) -> gst::Caps {
    gst::Caps::builder("audio/x-dsd")
        .field("rate", (tuple.rate / 8) as i32)
        .field("channels", i32::from(tuple.channels))
        .build()
}

/// What `device` takes, and what the receiver behind it decodes at 48 kHz, the rate every
/// receiver takes, where its bursts fit the tuples.
pub(super) fn held_output(device: &dyn DirectDevice) -> HeldOutput {
    let tuples = device.tuples().to_vec();
    let carries = |rate| {
        tuples
            .iter()
            .any(|tuple| (tuple.format, tuple.rate, tuple.channels) == (SampleFormat::S16, rate, 2))
    };
    let mut held = HeldOutput {
        own_volume: device.has_own_volume(),
        receiver_codecs: Vec::new(),
        asks_receiver: false,
        full_mode: device.full_mode(),
        tuples: tuples.clone(),
        dsd: device.dsd().to_vec(),
    };
    for (codec, burst_rate) in [
        (ReceiverCodec::Ac3, 48_000),
        (ReceiverCodec::Eac3, 192_000),
        (ReceiverCodec::Dts, 48_000),
    ] {
        match device.decodes(codec, 48_000) {
            Some(true) if carries(burst_rate) => held.receiver_codecs.push(codec),
            None if carries(burst_rate) => held.asks_receiver = true,
            _ => {}
        }
    }
    held
}

/// The bursts a shared output that names their codec in its caps takes a compressed stream
/// in: one that packs none itself, as Android's IEC 61937 tracks.
pub(super) fn output_bursts(output: &gst::Element, format: &gst::CapsRef) -> Option<gst::Caps> {
    let bursts = audio_processing::iec61937_caps(format)?;
    let packed = bursts.structure(0)?;
    let codec = packed.get::<&str>(audio_processing::IEC61937_CODEC).ok()?;
    let takes = output
        .static_pad("sink")?
        .query_caps(None)
        .iter()
        .any(|structure| {
            structure.get::<&str>(audio_processing::IEC61937_CODEC) == Ok(codec)
                && structure.can_intersect(packed)
        });
    takes.then_some(bursts)
}

/// The parser and the framer that pack a compressed stream into `bursts`.
pub(super) fn burst_chain(bursts: &gst::CapsRef) -> Result<[gst::Element; 2], BackendFailure> {
    let codec = bursts
        .structure(0)
        .and_then(|bursts| bursts.get::<&str>(audio_processing::IEC61937_CODEC).ok());
    let parser = gst::ElementFactory::make(if codec == Some("dts") {
        "dcaparse"
    } else {
        "ac3parse"
    })
    .build()
    .map_err(|error| BackendFailure::from(error.to_string()))?;
    Ok([parser, audio_processing::Iec61937Framer::new().upcast()])
}

/// The bursts a compressed stream passes to the receiver behind a held output in, among the
/// tuples it may play; None where it doesn't pass and decodes instead.
fn bursts_for(
    device: &dyn DirectDevice,
    offered: &[OutputTuple],
    format: &gst::CapsRef,
    receiver_codecs: &[ReceiverCodec],
) -> Option<gst::Caps> {
    let bursts = audio_processing::iec61937_caps(format)?;
    let structure = bursts.structure(0)?;
    let codec = match structure
        .get::<&str>(audio_processing::IEC61937_CODEC)
        .ok()?
    {
        "ac3" => ReceiverCodec::Ac3,
        "eac3" => ReceiverCodec::Eac3,
        _ => ReceiverCodec::Dts,
    };
    let (rate, _) = caps_layout(format)?;
    let (burst_rate, _) = caps_layout(&bursts)?;
    let carried = offered.iter().any(|tuple| {
        (tuple.format, tuple.rate, tuple.channels) == (SampleFormat::S16, burst_rate, 2)
    });
    (carried
        && device
            .decodes(codec, rate)
            .unwrap_or_else(|| receiver_codecs.contains(&codec)))
    .then_some(bursts)
}

pub(super) fn tuple_caps(tuple: &OutputTuple) -> gst::Caps {
    let mut caps = gst::Caps::builder("audio/x-raw")
        .field("format", tuple.format.gst_name())
        .field("layout", "interleaved")
        .field("rate", tuple.rate as i32)
        .field("channels", i32::from(tuple.channels));
    if let Some(mask) = tuple.channel_mask {
        caps = caps.field("channel-mask", gst::Bitmask::new(mask));
    }
    caps.build()
}

/// The rate and channels of decoded or parsed audio caps.
pub(super) fn caps_layout(caps: &gst::CapsRef) -> Option<(u32, u16)> {
    let structure = caps.structure(0)?;
    let rate = structure.get::<i32>("rate").ok()?;
    let channels = structure.get::<i32>("channels").ok()?;
    Some((u32::try_from(rate).ok()?, u16::try_from(channels).ok()?))
}

pub(super) fn decoded_format(caps: &gst::CapsRef) -> Option<DecodedFormat> {
    if let Some(dsd) = dsd_format(caps) {
        return Some(DecodedFormat {
            float: false,
            bits: 1,
            rate: dsd.rate,
            channels: dsd.channels,
        });
    }
    let info = gstreamer_audio::AudioInfo::from_caps(caps).ok()?;
    Some(DecodedFormat {
        float: info.format_info().is_float(),
        bits: u8::try_from(info.depth()).ok()?,
        rate: info.rate(),
        channels: u16::try_from(info.channels()).ok()?,
    })
}

/// Lossy formats, which can't play bit-perfect: a queued one plays gapless in the session's
/// tuple, converted where it differs. Their parsed rate isn't always what decodes, either: AAC
/// may carry SBR, and Opus decodes at 48 kHz.
pub(super) fn lossy(caps: &gst::CapsRef) -> bool {
    caps.structure(0).is_some_and(|structure| {
        matches!(
            structure.name().as_str(),
            "audio/mpeg"
                | "audio/x-opus"
                | "audio/x-vorbis"
                | "audio/x-speex"
                | "audio/x-wma"
                | "audio/x-ac3"
                | "audio/x-eac3"
                | "audio/x-dts"
        )
    })
}

/// A stream that passes to a held output undecoded: a compressed stream the receiver decodes
/// is parsed and packed into IEC 61937 bursts, which pass as 16-bit stereo samples in 40 ms
/// blocks. DSD is only regrouped into the bytes the device or the DoP packer takes.
/// The silence an output plays first, to lock to a stream that opens or changes rate.
pub(super) const LOCK_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub(super) struct DirectOutput {
    bin: gst::Element,
    /// The device's sink; none while the device is given back.
    sink: Arc<Mutex<Option<gst::Element>>>,
    /// Which of the device's sinks it is, to make it again.
    kind: SinkKind,
    /// What the sink takes its stream from.
    before_sink: gst::Element,
    /// Where what reaches the output first shows: the decoded or DSD caps, or the bursts'.
    facts: gst::Pad,
    format: HeldFormat,
    muted: Arc<AtomicBool>,
}

/// Which of a held device's sinks takes an undecoded stream.
#[derive(Clone, Copy, Debug)]
enum SinkKind {
    Bursts(u32),
    Dsd,
    Pcm,
}

impl SinkKind {
    fn make(self, device: &dyn DirectDevice, name: &str) -> Result<gst::Element, BackendFailure> {
        match self {
            Self::Bursts(rate) => device.make_burst_sink(name, rate),
            Self::Dsd => device.make_dsd_sink(name),
            Self::Pcm => device.make_sink(name),
        }
    }
}

impl DirectOutput {
    /// Passes `device` a stream `undecoded`.
    pub(super) fn new(
        device: &Arc<dyn DirectDevice>,
        undecoded: &Undecoded,
        name: &str,
    ) -> Result<Self, BackendFailure> {
        let failure = |error: gst::glib::BoolError| BackendFailure::from(error.to_string());
        let make = |factory: &str| gst::ElementFactory::make(factory).build().map_err(failure);
        let filter = |caps: Option<gst::Caps>| {
            let filter = make("capsfilter")?;
            if let Some(caps) = caps {
                filter.set_property("caps", caps);
            }
            Ok::<_, BackendFailure>(filter)
        };
        let split = || {
            let split = make("audiobuffersplit")?;
            // Whole nanoseconds at every common rate: until GStreamer 1.30 an output drops the
            // first sample of a first block that isn't (gstaudiobasesink.c, "Clipped start").
            split.set_property("output-buffer-duration", gst::Fraction::new(1, 25));
            Ok::<_, BackendFailure>(split)
        };
        // The chain, the pad silence is written on with the byte that is silent there, where
        // what arrives first shows, and the sink.
        let (chain, mute, facts, kind, format) = match undecoded {
            Undecoded::Bursts(bursts) => {
                let (rate, channels) =
                    caps_layout(bursts).ok_or("These bursts have no rate or channels")?;
                let tuple = OutputTuple {
                    format: SampleFormat::S16,
                    valid_bits: 16,
                    rate,
                    channels,
                    channel_mask: None,
                };
                let [parser, framer] = burst_chain(bursts)?;
                let filter = filter(Some(tuple_caps(&tuple)))?;
                let facts = framer.static_pad("src").expect("framer output");
                let mute = (filter.static_pad("src").expect("filter output"), 0);
                (
                    vec![parser, framer, filter, split()?],
                    mute,
                    Some(facts),
                    SinkKind::Bursts(rate),
                    HeldFormat::Pcm { tuple },
                )
            }
            Undecoded::Dsd(format @ HeldFormat::Dsd { tuple }) => {
                let regroup = make("dsdconvert")?;
                let filter = filter(Some(dsd_caps(tuple)))?;
                let mute = (
                    filter.static_pad("src").expect("filter output"),
                    audio_processing::DSD_SILENCE,
                );
                (vec![regroup, filter], mute, None, SinkKind::Dsd, *format)
            }
            Undecoded::Dsd(format @ HeldFormat::Dop { tuple }) => {
                let regroup = make("dsdconvert")?;
                let bytes = filter(Some(audio_processing::DopPacker::input_caps()))?;
                let packer = tuple
                    .format
                    .gst_name()
                    .parse::<gstreamer_audio::AudioFormat>()
                    .ok()
                    .and_then(audio_processing::DopPacker::new)
                    .ok_or("This output's samples can't carry DSD")?;
                let packed = filter(Some(tuple_caps(tuple)))?;
                let mute = (
                    bytes.static_pad("src").expect("filter output"),
                    audio_processing::DSD_SILENCE,
                );
                (
                    vec![regroup, bytes, packer.upcast(), packed, split()?],
                    mute,
                    None,
                    SinkKind::Pcm,
                    *format,
                )
            }
            Undecoded::Dsd(HeldFormat::Pcm { .. }) => {
                return Err(BackendFailure::from(
                    "Decoded audio plays through the mixer",
                ));
            }
        };
        let sink = kind.make(&**device, name)?;
        let before_sink = chain.last().expect("output path").clone();
        let chain = [chain, vec![sink.clone()]].concat();
        let bin = gst::Bin::new();
        bin.add_many(&chain).map_err(failure)?;
        gst::Element::link_many(&chain).map_err(failure)?;
        let input = chain[0].static_pad("sink").expect("output path input");
        let facts = facts.unwrap_or_else(|| input.clone());
        let ghost = gst::GhostPad::with_target(&input).map_err(failure)?;
        ghost.set_active(true).map_err(failure)?;
        bin.add_pad(&ghost).map_err(failure)?;

        // A queued stream that decodes asks what it may send before its start ends this
        // session: it is told decoded audio goes, as the decoded path would, and then ends at
        // that start instead of failing to negotiate.
        let playing = match undecoded {
            Undecoded::Dsd(_) => "audio/x-dsd",
            Undecoded::Bursts(bursts) => match bursts
                .structure(0)
                .and_then(|bursts| bursts.get::<&str>(audio_processing::IEC61937_CODEC).ok())
            {
                Some("eac3") => "audio/x-eac3",
                Some("dts") => "audio/x-dts",
                _ => "audio/x-ac3",
            },
        };
        let mut takes = gst::Caps::new_empty_simple(playing);
        takes.merge(gst::Caps::new_empty_simple("audio/x-raw"));
        input.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, move |_, info| {
            let Some(query) = info.query_mut() else {
                return gst::PadProbeReturn::Ok;
            };
            match query.view_mut() {
                gst::QueryViewMut::Caps(caps) => {
                    let takes = match caps.filter() {
                        Some(filter) => filter.intersect(&takes),
                        None => takes.clone(),
                    };
                    caps.set_result(&takes);
                    gst::PadProbeReturn::Handled
                }
                gst::QueryViewMut::AcceptCaps(accept)
                    if accept
                        .caps()
                        .structure(0)
                        .is_some_and(|caps| caps.name() == "audio/x-raw") =>
                {
                    accept.set_result(true);
                    gst::PadProbeReturn::Handled
                }
                _ => gst::PadProbeReturn::Ok,
            }
        });
        let (mute, silence) = mute;
        let muted = mute_on(&mute, silence);
        Ok(Self {
            bin: bin.upcast(),
            sink: Arc::new(Mutex::new(Some(sink))),
            kind,
            before_sink,
            facts,
            format,
            muted,
        })
    }

    pub(super) fn facts(&self) -> &gst::Pad {
        &self.facts
    }

    pub(super) fn element(&self) -> &gst::Element {
        &self.bin
    }

    pub(super) fn sink(&self) -> Option<gst::Element> {
        self.sink.lock().clone()
    }

    /// Finds the sink there is when called, without keeping the output.
    pub(super) fn sink_finder(&self) -> impl Fn() -> Option<gst::Element> + Send + Sync + 'static {
        let sink = Arc::downgrade(&self.sink);
        move || sink.upgrade()?.lock().clone()
    }

    /// The sink leaves, with what the device's own code holds of the device, which goes
    /// back. The stream stops before it: the sink that held it flushed it out.
    pub(super) fn let_go(&self) {
        let Some(sink) = self.sink.lock().take() else {
            return;
        };
        sink.set_locked_state(true);
        let _ = sink.set_state(gst::State::Null);
        if let Some(bin) = self.bin.downcast_ref::<gst::Bin>() {
            let _ = bin.remove(&sink);
        }
    }

    /// A sink of `device`, held again, takes the place of the one that left, named `name`.
    pub(super) fn take(
        &self,
        device: &Arc<dyn DirectDevice>,
        name: &str,
    ) -> Result<(), BackendFailure> {
        let failure = |error: gst::glib::BoolError| BackendFailure::from(error.to_string());
        let mut current = self.sink.lock();
        if current.is_some() {
            return Ok(());
        }
        let sink = self.kind.make(&**device, name)?;
        let bin = self.bin.downcast_ref::<gst::Bin>().expect("output bin");
        bin.add(&sink).map_err(failure)?;
        self.before_sink.link(&sink).map_err(failure)?;
        sink.sync_state_with_parent().map_err(failure)?;
        *current = Some(sink);
        Ok(())
    }

    /// What the session plays as.
    pub(super) fn format(&self) -> HeldFormat {
        self.format
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
}

/// Silence in place of what passes `pad` while `muted`: nothing on a held output's path may
/// scale the samples.
fn mute_on(pad: &gst::Pad, silence: u8) -> Arc<AtomicBool> {
    let muted = Arc::new(AtomicBool::new(false));
    let silent = Arc::clone(&muted);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if silent.load(Ordering::Relaxed)
            && let Some(buffer) = info.buffer_mut()
            && let Ok(mut map) = buffer.make_mut().map_writable()
        {
            map.fill(silence);
        }
        gst::PadProbeReturn::Ok
    });
    muted
}

/// What follows the mixer of an output session on a held output: the samples leave in the
/// tuple resolved for the session's format, in 40 ms blocks, with nothing on the way that
/// changes them. One stream at its own level comes out as it went in; two that overlap
/// come out as their sum.
pub(super) struct HeldTail {
    bin: gst::Element,
    sink: gst::Element,
    /// Fixes the tuple the device plays, once the session has a format.
    tuple: gst::Element,
    device: Arc<dyn DirectDevice>,
    offered: Vec<OutputTuple>,
    muted: Arc<AtomicBool>,
}

impl HeldTail {
    /// Plays to `device` in the tuples `offered`: what it takes, as the output's settings
    /// allow.
    pub(super) fn new(
        device: &Arc<dyn DirectDevice>,
        offered: Vec<OutputTuple>,
        name: &str,
    ) -> Result<Self, BackendFailure> {
        let failure = |error: gst::glib::BoolError| BackendFailure::from(error.to_string());
        let make = |factory: &str| gst::ElementFactory::make(factory).build().map_err(failure);
        let convert = make("audioconvert")?;
        convert.set_property_from_str("dithering", "none");
        convert.set_property_from_str("noise-shaping", "none");
        let tuple = make("capsfilter")?;
        let split = make("audiobuffersplit")?;
        // Whole nanoseconds at every common rate: until GStreamer 1.30 an output drops the
        // first sample of a first block that isn't (gstaudiobasesink.c, "Clipped start").
        split.set_property("output-buffer-duration", gst::Fraction::new(1, 25));
        let sink = device.make_sink(name)?;
        let chain = [&convert, &tuple, &split, &sink];
        let bin = gst::Bin::new();
        bin.add_many(chain).map_err(failure)?;
        gst::Element::link_many(chain).map_err(failure)?;
        let ghost =
            gst::GhostPad::with_target(&convert.static_pad("sink").expect("converter input"))
                .map_err(failure)?;
        ghost.set_active(true).map_err(failure)?;
        bin.add_pad(&ghost).map_err(failure)?;
        let muted = mute_on(&tuple.static_pad("src").expect("filter output"), 0);
        Ok(Self {
            bin: bin.upcast(),
            sink,
            tuple,
            device: Arc::clone(device),
            offered,
            muted,
        })
    }

    pub(super) fn element(&self) -> &gst::Element {
        &self.bin
    }

    pub(super) fn sink(&self) -> &gst::Element {
        &self.sink
    }

    pub(super) fn offered(&self) -> &[OutputTuple] {
        &self.offered
    }

    /// Whether this is the path to `device` in the tuples `offered`.
    pub(super) fn plays(&self, device: &Arc<dyn DirectDevice>, offered: &[OutputTuple]) -> bool {
        Arc::ptr_eq(&self.device, device) && self.offered == offered
    }

    /// The session plays streams of `layout`, a rate and channels, or none yet: the device
    /// plays the tuple resolved for them.
    pub(super) fn set_layout(&mut self, layout: Option<(u32, u16)>) {
        let tuple =
            layout.and_then(|(rate, channels)| OutputTuple::resolve(&self.offered, rate, channels));
        self.tuple.set_property(
            "caps",
            tuple.as_ref().map_or_else(gst::Caps::new_any, tuple_caps),
        );
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
}

/// The levels test outputs were set to, the latest last.
#[cfg(test)]
pub(super) static TEST_LEVELS: Mutex<Vec<f64>> = Mutex::new(Vec::new());

/// A held test output: an appsink that takes exactly `tuples`.
#[cfg(test)]
#[derive(Debug)]
pub(super) struct TestDevice {
    pub(super) tuples: Vec<OutputTuple>,
    /// What it takes as DSD itself, in bytes with each byte's oldest bit first.
    pub(super) dsd: Vec<DsdTuple>,
    /// It plays decoded samples, DSD and bursts at the clock's pace, as a device does, where a
    /// test follows what happens while they play; else it takes them as fast as they come.
    pub(super) paced: bool,
}

#[cfg(test)]
impl DirectDevice for TestDevice {
    fn tuples(&self) -> &[OutputTuple] {
        &self.tuples
    }

    fn make_sink(&self, name: &str) -> Result<gst::Element, BackendFailure> {
        let sink = gstreamer_app::AppSink::builder()
            .name(name)
            .caps(&self.tuples.iter().map(tuple_caps).collect::<gst::Caps>())
            .sync(self.paced)
            .build();
        if self.paced {
            sink.set_max_buffers(8);
        }
        Ok(sink.upcast())
    }

    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        Ok(None)
    }

    fn set_level(&self, gain: f64, _: bool) -> bool {
        TEST_LEVELS.lock().push(gain);
        false
    }

    fn has_own_volume(&self) -> bool {
        true
    }

    fn dsd(&self) -> &[DsdTuple] {
        &self.dsd
    }

    fn make_dsd_sink(&self, name: &str) -> Result<gst::Element, BackendFailure> {
        let caps = gst::Caps::builder("audio/x-dsd")
            .field("format", "DSDU8")
            .field("layout", "interleaved")
            .field("reversed-bytes", false)
            .build();
        let sink = gstreamer_app::AppSink::builder()
            .name(name)
            .caps(&caps)
            .sync(self.paced)
            .build();
        if self.paced {
            sink.set_max_buffers(8);
        }
        Ok(sink.upcast())
    }

    /// A receiver that decodes everything, where the tuples carry its bursts.
    fn decodes(&self, _: ReceiverCodec, _: u32) -> Option<bool> {
        Some(true)
    }

    fn make_burst_sink(&self, name: &str, rate: u32) -> Result<gst::Element, BackendFailure> {
        let caps = gstreamer_audio::AudioCapsBuilder::new_interleaved()
            .format(gstreamer_audio::AudioFormat::S16le)
            .channels(2)
            .rate(rate as i32)
            .build();
        let sink = gstreamer_app::AppSink::builder()
            .name(name)
            .caps(&caps)
            .sync(self.paced)
            .build();
        if self.paced {
            sink.set_max_buffers(8);
        }
        Ok(sink.upcast())
    }
}
