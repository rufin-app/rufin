//! Bit-perfect output: an output Rufin holds for itself gets each stream's decoded samples as
//! they are, in the one tuple resolved for that stream. Nothing changes them on the way: no
//! effects, volume or dither.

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
        Duration::from_millis(50)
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
pub(super) fn bursts_for(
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

/// The direct output path: `audioresample` and `audioconvert` work only when a stream's
/// tuple was resolved away from its own rate or layout, then the tuple's caps, 40 ms blocks
/// and the device. A compressed stream the receiver decodes is parsed and packed into IEC 61937
/// bursts instead, which pass as 16-bit stereo samples.
#[derive(Clone, Debug)]
pub(super) struct DirectOutput {
    bin: gst::Element,
    sink: gst::Element,
    /// Where what reaches the output first shows: the decoded caps, or the bursts'.
    facts: gst::Pad,
    tuple: Arc<Mutex<Option<OutputTuple>>>,
    muted: Arc<AtomicBool>,
}

impl DirectOutput {
    /// Plays to `device` in the tuples `offered`: what it takes, as the output's settings allow;
    /// or passes it `bursts` of a compressed stream.
    pub(super) fn new(
        device: &Arc<dyn DirectDevice>,
        offered: Vec<OutputTuple>,
        bursts: Option<&gst::Caps>,
        name: &str,
    ) -> Result<Self, BackendFailure> {
        let make = |factory: &str| {
            gst::ElementFactory::make(factory)
                .build()
                .map_err(|error| BackendFailure::from(error.to_string()))
        };
        let (head, sink, tuple) = match bursts.zip(bursts.and_then(|bursts| caps_layout(bursts))) {
            Some((bursts, (rate, channels))) => {
                let tuple = OutputTuple {
                    format: SampleFormat::S16,
                    valid_bits: 16,
                    rate,
                    channels,
                    channel_mask: None,
                };
                (
                    burst_chain(bursts)?,
                    device.make_burst_sink(name, rate)?,
                    Some(tuple),
                )
            }
            None => {
                let resample = make("audioresample")?;
                resample.set_property("quality", 10_i32);
                let convert = make("audioconvert")?;
                convert.set_property_from_str("dithering", "none");
                convert.set_property_from_str("noise-shaping", "none");
                ([resample, convert], device.make_sink(name)?, None)
            }
        };
        let filter = make("capsfilter")?;
        if let Some(tuple) = &tuple {
            filter.set_property("caps", tuple_caps(tuple));
        }
        let split = make("audiobuffersplit")?;
        // Whole nanoseconds at every common rate: until GStreamer 1.30 an output drops the
        // first sample of a first block that isn't (gstaudiobasesink.c, "Clipped start").
        split.set_property("output-buffer-duration", gst::Fraction::new(1, 25));
        let bin = gst::Bin::new();
        let chain = [&head[0], &head[1], &filter, &split, &sink];
        bin.add_many(chain)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        gst::Element::link_many(chain).map_err(|error| BackendFailure::from(error.to_string()))?;
        let input = head[0].static_pad("sink").expect("output path input");
        let facts = match tuple {
            Some(_) => head[1].static_pad("src").expect("framer output"),
            None => input.clone(),
        };
        let ghost = gst::GhostPad::with_target(&input)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        ghost
            .set_active(true)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        bin.add_pad(&ghost)
            .map_err(|error| BackendFailure::from(error.to_string()))?;

        let tuple = Arc::new(Mutex::new(tuple));
        // The first decoded caps of a session fix its tuple, before they reach the converters.
        let (resolved, caps_filter) = (Arc::clone(&tuple), filter.downgrade());
        input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            let Some(gst::EventView::Caps(caps)) = info.event().map(|event| event.view()) else {
                return gst::PadProbeReturn::Ok;
            };
            let mut resolved = lock_recover(&resolved);
            if resolved.is_none()
                && let Some((rate, channels)) = caps_layout(caps.caps())
                && let Some(tuple) = OutputTuple::resolve(&offered, rate, channels)
                && let Some(filter) = caps_filter.upgrade()
            {
                filter.set_property("caps", tuple_caps(&tuple));
                *resolved = Some(tuple);
            }
            gst::PadProbeReturn::Ok
        });
        let muted = Arc::new(AtomicBool::new(false));
        let silent = Arc::clone(&muted);
        // Mute sends silence: nothing on this path may scale the samples.
        filter
            .static_pad("src")
            .expect("tuple filter output")
            .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if silent.load(Ordering::Relaxed)
                    && let Some(buffer) = info.buffer_mut()
                    && let Ok(mut map) = buffer.make_mut().map_writable()
                {
                    map.fill(0);
                }
                gst::PadProbeReturn::Ok
            });
        Ok(Self {
            bin: bin.upcast(),
            sink,
            facts,
            tuple,
            muted,
        })
    }

    pub(super) fn facts(&self) -> &gst::Pad {
        &self.facts
    }

    pub(super) fn element(&self) -> &gst::Element {
        &self.bin
    }

    pub(super) fn sink(&self) -> &gst::Element {
        &self.sink
    }

    /// The session's tuple, once its first stream's caps arrived.
    pub(super) fn tuple(&self) -> Option<OutputTuple> {
        *lock_recover(&self.tuple)
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
}

/// A held test output: an appsink that takes exactly `tuples`.
#[cfg(test)]
#[derive(Debug)]
pub(super) struct TestDevice {
    pub(super) tuples: Vec<OutputTuple>,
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
            .sync(false)
            .build();
        Ok(sink.upcast())
    }

    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        Ok(None)
    }

    fn set_level(&self, _: f64, _: bool) -> bool {
        false
    }

    fn has_own_volume(&self) -> bool {
        false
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
            .sync(false)
            .build();
        Ok(sink.upcast())
    }
}
