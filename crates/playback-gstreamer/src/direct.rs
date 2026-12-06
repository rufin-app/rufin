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

/// Parsers whose rate is not what their decoder puts out: AAC may carry SBR, and Opus always
/// decodes at 48 kHz.
pub(super) fn parsed_rate_is_unknown(caps: &gst::CapsRef) -> bool {
    caps.structure(0).is_some_and(|structure| {
        structure.name() == "audio/x-opus"
            || structure.name() == "audio/mpeg"
                && structure
                    .get::<i32>("mpegversion")
                    .is_ok_and(|version| version != 1)
    })
}

/// The direct output path: `audioresample` and `audioconvert` work only when a stream's
/// tuple was resolved away from its own rate or layout, then the tuple's caps, 40 ms blocks
/// and the device.
#[derive(Clone, Debug)]
pub(super) struct DirectOutput {
    bin: gst::Element,
    sink: gst::Element,
    tuple: Arc<Mutex<Option<OutputTuple>>>,
    muted: Arc<AtomicBool>,
}

impl DirectOutput {
    pub(super) fn new(device: &Arc<dyn DirectDevice>, name: &str) -> Result<Self, BackendFailure> {
        let make = |factory: &str| {
            gst::ElementFactory::make(factory)
                .build()
                .map_err(|error| BackendFailure::from(error.to_string()))
        };
        let resample = make("audioresample")?;
        resample.set_property("quality", 10_i32);
        let convert = make("audioconvert")?;
        convert.set_property_from_str("dithering", "none");
        convert.set_property_from_str("noise-shaping", "none");
        let filter = make("capsfilter")?;
        let split = make("audiobuffersplit")?;
        // Whole nanoseconds at every common rate: until GStreamer 1.30 an output drops the
        // first sample of a first block that isn't (gstaudiobasesink.c, "Clipped start").
        split.set_property("output-buffer-duration", gst::Fraction::new(1, 25));
        let sink = device.make_sink(name)?;
        let bin = gst::Bin::new();
        let chain = [&resample, &convert, &filter, &split, &sink];
        bin.add_many(chain)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        gst::Element::link_many(chain).map_err(|error| BackendFailure::from(error.to_string()))?;
        let input = resample.static_pad("sink").expect("resampler input");
        let ghost = gst::GhostPad::with_target(&input)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        ghost
            .set_active(true)
            .map_err(|error| BackendFailure::from(error.to_string()))?;
        bin.add_pad(&ghost)
            .map_err(|error| BackendFailure::from(error.to_string()))?;

        let tuple = Arc::new(Mutex::new(None::<OutputTuple>));
        // The first decoded caps of a session fix its tuple, before they reach the converters.
        let offered = device.tuples().to_vec();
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
            tuple,
            muted,
        })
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
}
