use super::ensure_gstreamer_initialized;
use audio_processing::effects::{EffectsBin, ProcessingConfig, SafetyLimiter};
use gstreamer as gst;
#[cfg(test)]
use gstreamer_app as gst_app;
use gstreamer_audio::gst_base::{BaseTransform, prelude::BaseTransformExt};
use gstreamer_controller::{self as controller, prelude::*};
use parking_lot::Mutex;
use playback::TrackLoudness;
use playback::{
    AudioOutput, BackendAudioSettings, BackendFailure, DEFAULT_PLAYBACK_RATE, FailureKind,
    LoudnessNormalization, LoudnessNormalizationScope, ProcessingRequest,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const AUDIO_OUTPUT_DEVICE_PREFIX: &str = "gst-device:";
pub(super) type SharedQueuedLoudness = Arc<Mutex<Option<TrackLoudness>>>;

/// A player's own part of its audio: conversion, normalization, the transition fade and tempo.
/// It ends in the feed that hands the player's blocks to the output session.
pub(super) struct AudioGraph {
    input: gst::Element,
    tempo_bin: gst::Element,
    sink: gst::Element,
    /// The element the player's audio ends in.
    #[cfg(test)]
    end: gst::Element,
    // Crossfade gain stays apart from user volume, mute and status fades.
    transition: BaseTransform,
    transition_curve: controller::InterpolationControlSource,
    /// Where the curve's next change starts: the end of the last buffer its element took in.
    transition_frontier: Arc<AtomicU64>,
    /// The fade-in waits for the stream to be heard: what the player prepares of it until
    /// then is not played, so a seek starts the fade over.
    fade_in_waits: Arc<AtomicBool>,
    state: Arc<Mutex<AudioGraphState>>,
}

struct AudioGraphState {
    settings: BackendAudioSettings,
    /// Passes the stream through untouched at 1.0, while normalization is off.
    loudness: gst::Element,
    /// Moves the gain of a stream that is heard, where its measurement arrives late.
    loudness_curve: controller::InterpolationControlSource,
    /// The gain the stream moves to from its next block on.
    ramp: Option<f64>,
    tempo: Option<gst::Element>,
    current_loudness: Option<TrackLoudness>,
    tags: gst::TagList,
    pending: Option<(BackendAudioSettings, Option<gst::Element>)>,
}

impl AudioGraphState {
    fn apply_loudness(&mut self) {
        self.ramp = None;
        self.loudness.set_control_binding_disabled("volume", true);
        apply_loudness_gain(&self.loudness, self.loudness_gain());
    }

    fn loudness_gain(&self) -> f64 {
        self.current_loudness
            .as_ref()
            .and_then(|loudness| normalizing_gain(&self.settings, loudness, &self.tags))
            .map_or(0.0, |(gain, peak)| clipping_safe_gain_db(gain, peak))
    }
}

impl AudioGraph {
    /// `feed` is where the audio ends: the format it is converted to, then the sink.
    /// `stream_format` runs as each stream's decoded format arrives, before it is converted,
    /// with whether the stream's codec is lossy.
    pub(super) fn new(
        feed: (&gst::Element, &gst::Element),
        settings: &BackendAudioSettings,
        playback_rate: f64,
        current_loudness: Option<TrackLoudness>,
        queued_loudness: SharedQueuedLoudness,
        stream_format: impl Fn(&gst::Caps, bool) + Send + Sync + 'static,
    ) -> Result<Self, BackendFailure> {
        let (format, end) = feed;
        let convert_in = make_element("audioconvert", "rufin-audio-convert-in")?;
        let resample = make_element("audioresample", "rufin-audio-resample")?;
        // Only runs for a stream that joins another in the other's rate; then at its best filter.
        resample.set_property("quality", 10_i32);
        let split = make_element("audiobuffersplit", "rufin-audio-buffer-split")?;
        // Decoder packets can span half a second. Keep output and analysis paced in
        // short blocks, including for WavPack, without changing the audio samples. The
        // blocks follow the resampler and last a whole number of nanoseconds at every common
        // rate: until GStreamer 1.30, an output drops the first sample of a first block
        // that doesn't (gstaudiobasesink.c, "Clipped start").
        split.set_property("output-buffer-duration", gst::Fraction::new(1, 25));
        let new_segment = AtomicBool::new(false);
        split
            .static_pad("sink")
            .expect("audio splitter input")
            .add_probe(
                gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
                move |_, info| {
                    let event = info.event().map(|event| event.view());
                    if let Some(gst::EventView::Gap(gap)) = event
                        && gap.get().1.is_none()
                    {
                        // The splitter drops a gap without a length and reports it as
                        // failed. playsink sends one on the stream of a video that ends
                        // first, and after a failed one never ends that stream.
                        return gst::PadProbeReturn::Handled;
                    }
                    if matches!(event, Some(gst::EventView::Segment(_))) {
                        new_segment.store(true, Ordering::Relaxed);
                    } else if let Some(buffer) = info.buffer_mut()
                        && new_segment.swap(false, Ordering::Relaxed)
                    {
                        // The splitter otherwise delays a contiguous CUE segment until
                        // its end, leaving what follows clipping to the previous stop.
                        buffer.make_mut().set_flags(gst::BufferFlags::DISCONT);
                    }
                    gst::PadProbeReturn::Ok
                },
            );
        let (transition, transition_curve) = controlled_volume("rufin-transition-gain")?;
        let tempo_bin = make_element("insertbin", "rufin-tempo-bin")?;
        let (loudness, loudness_curve) = controlled_volume("rufin-loudness-normalization")?;
        // A seek moves what is left of a ramp with the stream.
        curve_frontier(&loudness, &loudness_curve, None);
        let loudness = loudness.upcast::<gst::Element>();
        let floating = make_element("capsfilter", "rufin-normalization-floating")?;
        floating.set_property(
            "caps",
            gst::Caps::builder("audio/x-raw")
                .field(
                    "format",
                    if cfg!(target_endian = "little") {
                        "F64LE"
                    } else {
                        "F64BE"
                    },
                )
                .build(),
        );
        let sink = gst::Bin::new();
        let chain = [
            &convert_in,
            &floating,
            &loudness,
            &resample,
            format,
            &split,
            transition.upcast_ref::<gst::Element>(),
            &tempo_bin,
            end,
        ];
        sink.add_many(chain).map_err(|error| error.to_string())?;
        gst::Element::link_many(chain).map_err(|error| error.to_string())?;
        let fade_in_waits = Arc::new(AtomicBool::new(false));
        let transition_frontier = curve_frontier(
            &transition,
            &transition_curve,
            Some(Arc::clone(&fade_in_waits)),
        );
        let tempo = prepare_tempo(settings, playback_rate, None)?;
        apply_tempo(&tempo_bin, None, tempo.as_ref());
        let state = Arc::new(Mutex::new(AudioGraphState {
            settings: settings.clone(),
            loudness: loudness.clone(),
            loudness_curve,
            ramp: None,
            tempo,
            current_loudness,
            tags: gst::TagList::new(),
            pending: None,
        }));
        state.lock().apply_loudness();
        install_loudness_boundary(&convert_in, Arc::clone(&state), queued_loudness)?;
        // A ramp starts with a block, in the thread that hands the gain its blocks: one
        // started between two would leave the block that passed meanwhile at the old gain.
        let ramping = Arc::downgrade(&state);
        loudness.static_pad("sink").expect("gain input").add_probe(
            gst::PadProbeType::BUFFER,
            move |pad, info| {
                const RAMP: gst::ClockTime = gst::ClockTime::from_seconds(3);
                let Some(state) = ramping.upgrade() else {
                    return gst::PadProbeReturn::Remove;
                };
                let mut state = state.lock();
                if let Some(to) = state.ramp
                    && let Some(start) = info.buffer().and_then(|buffer| buffer.pts())
                    && let Some(segment) = pad.sticky_event::<gst::event::Segment>(0)
                    && let Some(segment) = segment.segment().downcast_ref::<gst::ClockTime>()
                    && let Some(start) = segment.to_stream_time(start)
                {
                    let from = state.loudness.property::<f64>("volume");
                    if (from - to).abs() < 0.000_001 {
                        state.apply_loudness();
                        return gst::PadProbeReturn::Ok;
                    }
                    state.ramp = None;
                    state.loudness_curve.unset_all();
                    state.loudness_curve.set(start, from);
                    state.loudness_curve.set(start + RAMP, to);
                    state.loudness.set_control_binding_disabled("volume", false);
                    // At its own level the gain hands blocks on untouched, and would this
                    // one, whose samples already move.
                    if let Some(gain) = state.loudness.downcast_ref::<BaseTransform>() {
                        gain.set_passthrough(false);
                    }
                }
                gst::PadProbeReturn::Ok
            },
        );
        convert_in
            .static_pad("sink")
            .expect("audio converter input")
            .add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |pad, info| {
                if let Some(gst::EventView::Caps(caps)) = info.event().map(|event| event.view()) {
                    // The stream's own format, before its decoder.
                    let lossy = pad
                        .sticky_event::<gst::event::StreamStart>(0)
                        .and_then(|start| start.stream())
                        .and_then(|stream| stream.caps())
                        .is_some_and(|parsed| super::direct::lossy(&parsed));
                    stream_format(&caps.caps_owned(), lossy);
                }
                gst::PadProbeReturn::Ok
            });
        let ghost_sink = gst::GhostPad::with_target(
            &convert_in
                .static_pad("sink")
                .expect("audio converter input"),
        )
        .map_err(|error| error.to_string())?;
        ghost_sink
            .set_active(true)
            .map_err(|error| error.to_string())?;
        sink.add_pad(&ghost_sink)
            .map_err(|error| error.to_string())?;

        Ok(Self {
            input: convert_in,
            tempo_bin,
            sink: sink.upcast(),
            #[cfg(test)]
            end: end.clone(),
            transition,
            transition_curve,
            transition_frontier,
            fade_in_waits,
            state,
        })
    }

    /// The stream that plays was measured while it is heard: its gain moves to what
    /// `loudness` gives over a few seconds, from the stream's next block on.
    pub(super) fn ramp_loudness(&self, loudness: Option<TrackLoudness>) {
        let mut state = self.state.lock();
        state.current_loudness = loudness;
        state.ramp = Some(10_f64.powf(state.loudness_gain() / 20.0).clamp(0.0, 10.0));
    }

    /// The stream plays at its own level again: no transition fade runs on it.
    pub(super) fn clear_transition(&self) {
        self.fade_in_waits.store(false, Ordering::Release);
        self.transition.set_control_binding_disabled("volume", true);
        self.transition_curve.unset_all();
        self.transition.set_property("volume", 1.0);
        self.transition.set_passthrough(true);
    }

    pub(super) fn clear_stream(&mut self) {
        self.transition_frontier.store(0, Ordering::Release);
        self.clear_transition();
        let mut state = self.state.lock();
        state.tags = gst::TagList::new();
        state.current_loudness = None;
    }

    pub(super) fn sink(&self) -> &gst::Element {
        &self.sink
    }

    /// The stream's time at the end of the last block the transition fade took in: where an
    /// overlap that starts now starts.
    pub(super) fn transition_frontier(&self) -> gst::ClockTime {
        gst::ClockTime::from_nseconds(self.transition_frontier.load(Ordering::Acquire))
    }

    /// The level the transition fade has the stream at, where its next change would start.
    pub(super) fn transition_level(&self) -> f64 {
        if self.transition.has_active_control_bindings() {
            ControlSourceExt::value(&self.transition_curve, self.transition_frontier())
                .unwrap_or(1.0)
        } else {
            1.0
        }
    }

    /// The fade a stream starts with: equal power, from silence, over `duration` of the
    /// stream's time from the next sample the fade takes in.
    pub(super) fn fade_in(&self, duration: Duration) {
        let start = gst::ClockTime::from_nseconds(self.transition_frontier.load(Ordering::Acquire));
        let duration = gst::ClockTime::try_from(duration).expect("fade duration");
        self.set_transition(true, start, duration.max(gst::ClockTime::MSECOND), 1.0);
        self.fade_in_waits.store(true, Ordering::Release);
    }

    /// The stream is handed to the output from here on: its fade-in is under way.
    pub(super) fn heard(&self) {
        self.fade_in_waits.store(false, Ordering::Release);
    }

    /// A stream begins to play over this one at `from`, or at the next sample the fade takes
    /// in where that has passed or none is planned, for `overlap` of the stream's time and no
    /// longer than to `end`. This stream fades out at equal power over the last `fade` of
    /// that, from the level it has; no fade leaves it as it is. Returns the stream's time the
    /// overlap starts at and how long it lasts.
    pub(super) fn overlap(
        &self,
        from: Option<gst::ClockTime>,
        overlap: Duration,
        fade: Duration,
        end: Option<gst::ClockTime>,
    ) -> (gst::ClockTime, gst::ClockTime) {
        let frontier = self.transition_frontier();
        let start = from.map_or(frontier, |from| from.max(frontier));
        let overlap = gst::ClockTime::try_from(overlap).expect("overlap duration");
        let lasts = end
            .map_or(overlap, |end| overlap.min(end.saturating_sub(start)))
            .max(gst::ClockTime::MSECOND);
        let fade = gst::ClockTime::try_from(fade)
            .expect("fade duration")
            .min(lasts);
        if !fade.is_zero() {
            self.set_transition(false, start + lasts - fade, fade, self.transition_level());
        }
        (start, lasts)
    }

    /// An equal-power curve from `start` over `duration` of the stream's time: up from
    /// silence, or down from `level`.
    fn set_transition(
        &self,
        fade_in: bool,
        start: gst::ClockTime,
        duration: gst::ClockTime,
        level: f64,
    ) {
        const STEPS: u64 = 16;
        self.transition_curve.unset_all();
        if !fade_in && !start.is_zero() {
            // Until the fade starts the stream keeps the level it has.
            self.transition_curve.set(gst::ClockTime::ZERO, level);
        }
        for step in 0..=STEPS {
            let angle = step as f64 / STEPS as f64 * std::f64::consts::FRAC_PI_2;
            self.transition_curve.set(
                start + duration * step / STEPS,
                if fade_in {
                    angle.sin()
                } else {
                    level * angle.cos()
                },
            );
        }
        self.transition
            .set_control_binding_disabled("volume", false);
        self.transition.set_passthrough(false);
    }

    /// Where the fade-in that waits at the stream's start begins and ends.
    fn waiting_fade_in(&self) -> Option<(gst::ClockTime, gst::ClockTime)> {
        (self.transition.has_active_control_bindings())
            .then(|| self.transition_curve.list_control_points())
            .and_then(|points| Some((points.first()?.timestamp(), points.last()?.timestamp())))
    }

    /// Makes the fade-in that waits at the stream's start last no longer than `duration`: as
    /// long as the overlap it plays in, which the end of the stream before can cut short.
    pub(super) fn fit_fade_in(&self, duration: gst::ClockTime) {
        if let Some((start, end)) = self.waiting_fade_in()
            && end - start > duration
        {
            self.set_transition(true, start, duration.max(gst::ClockTime::MSECOND), 1.0);
        }
    }

    /// Makes the fade-in that waits at the stream's start last `duration`: the plan for the
    /// stream's join changed.
    pub(super) fn retime_fade_in(&self, duration: gst::ClockTime) {
        if let Some((start, end)) = self.waiting_fade_in()
            && end - start != duration
        {
            self.set_transition(true, start, duration.max(gst::ClockTime::MSECOND), 1.0);
        }
    }

    pub(super) fn transition_end(&self) -> Option<gst::ClockTime> {
        self.transition
            .has_active_control_bindings()
            .then(|| {
                self.transition_curve
                    .list_control_points()
                    .last()
                    .map(|point| point.timestamp())
            })
            .flatten()
    }

    pub(super) fn reconfigure(
        &mut self,
        settings: &BackendAudioSettings,
        playback_rate: f64,
    ) -> Result<(), String> {
        let mut state = self.state.lock();
        let available = state
            .tempo
            .clone()
            .or_else(|| state.pending.as_ref().and_then(|(_, tempo)| tempo.clone()));
        let tempo = prepare_tempo(settings, playback_rate, available.as_ref())?;
        if state.pending.is_none()
            && (state.tempo == tempo || self.sink.current_state() < gst::State::Paused)
        {
            apply_tempo(&self.tempo_bin, state.tempo.as_ref(), tempo.as_ref());
            state.settings = settings.clone();
            state.tempo = tempo;
            state.apply_loudness();
            return Ok(());
        }
        let scheduled = state.pending.is_some();
        state.pending = Some((settings.clone(), tempo));
        drop(state);
        if !scheduled {
            let state = Arc::clone(&self.state);
            let root = self.sink.downgrade();
            let bin = self.tempo_bin.clone();
            // Wait for the current push and its queries to finish. An IDLE probe
            // can run while a paused downstream queue still blocks a query.
            self.input
                .static_pad("src")
                .expect("audio converter output")
                .add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, move |pad, _| {
                    let Some(_root) = root.upgrade() else {
                        return gst::PadProbeReturn::Remove;
                    };
                    let mut state = state.lock();
                    let Some((settings, tempo)) = state.pending.take() else {
                        return gst::PadProbeReturn::Remove;
                    };
                    apply_tempo(&bin, state.tempo.as_ref(), tempo.as_ref());
                    state.settings = settings;
                    state.tempo = tempo;
                    state.apply_loudness();
                    pad.mark_reconfigure();
                    gst::PadProbeReturn::Remove
                });
        }
        Ok(())
    }
}

/// What follows the mixer of an output session: the equalizer and effects, the volume, a
/// limiter that keeps what they made within full scale, and the output itself. It gets the
/// sum of the players' streams.
pub(super) struct AudioTail {
    bin: gst::Element,
    pub(super) processing: EffectsBin,
    output: gst::Element,
    gain: BaseTransform,
    gain_curve: controller::InterpolationControlSource,
    /// Where the curve's next change starts: the end of the last buffer its element took in.
    gain_frontier: Arc<AtomicU64>,
    audio_output: Option<String>,
    processing_output: String,
}

impl AudioTail {
    pub(super) fn new(
        output_name: &str,
        settings: &BackendAudioSettings,
    ) -> Result<Self, BackendFailure> {
        let resample = make_element("audioresample", "rufin-output-resample")?;
        // Only runs when the output refuses the session's rate; then at its best filter.
        resample.set_property("quality", 10_i32);
        let convert_out = make_element("audioconvert", "rufin-audio-convert-out")?;
        let output = make_audio_output(settings.audio_output.as_deref(), output_name)?;
        #[cfg(test)]
        configure_test_output(&output);
        let (gain, gain_curve) = controlled_volume("rufin-output-gain")?;
        let processing = EffectsBin::new(&ProcessingConfig::default())?;
        // After the volume, so it only meets what would still clip at the output.
        let limiter = SafetyLimiter::new("rufin-output-limiter");
        let bin = gst::Bin::new();
        let chain = [
            &resample,
            processing.element(),
            gain.upcast_ref::<gst::Element>(),
            limiter.upcast_ref(),
            &convert_out,
            &output,
        ];
        bin.add_many(chain).map_err(|error| error.to_string())?;
        gst::Element::link_many(chain).map_err(|error| error.to_string())?;
        let gain_frontier = curve_frontier(&gain, &gain_curve, None);
        let ghost = gst::GhostPad::with_target(
            &resample.static_pad("sink").expect("output resampler input"),
        )
        .map_err(|error| error.to_string())?;
        ghost.set_active(true).map_err(|error| error.to_string())?;
        bin.add_pad(&ghost).map_err(|error| error.to_string())?;
        Ok(Self {
            bin: bin.upcast(),
            processing,
            output,
            gain,
            gain_curve,
            gain_frontier,
            audio_output: settings.audio_output.clone(),
            processing_output: format!(
                "local:{}",
                settings.audio_output.as_deref().unwrap_or("default")
            ),
        })
    }

    pub(super) fn element(&self) -> &gst::Element {
        &self.bin
    }

    pub(super) fn output(&self) -> &gst::Element {
        &self.output
    }

    /// A session starts over: no stream's sound is left in the effects, and no fade runs.
    pub(super) fn clear(&mut self) {
        if let Err(error) = self.processing.reset() {
            tracing::warn!(%error,"Could not reset audio processing");
        }
        self.gain_frontier.store(0, Ordering::Release);
    }

    pub(super) fn set_output_volume(&self, volume: f64, muted: bool) {
        self.gain.set_control_binding_disabled("volume", true);
        // GstVolume still reads disabled bindings for per-sample gain.
        self.gain_curve.unset_all();
        self.gain.set_property("volume", volume.clamp(0.0, 1.0));
        self.gain.set_property("mute", muted);
        self.gain.set_passthrough(volume == 1.0 && !muted);
    }

    pub(super) fn fade_output(&self, start_volume: Option<f64>, target: f64, duration: Duration) {
        let start = gst::ClockTime::from_nseconds(self.gain_frontier.load(Ordering::Acquire));
        let duration = gst::ClockTime::try_from(duration).expect("fade duration");
        let end = start + duration;
        let volume = start_volume.unwrap_or_else(|| {
            if self.gain.has_active_control_bindings() {
                ControlSourceExt::value(&self.gain_curve, start)
                    .unwrap_or(self.gain.property("volume"))
            } else {
                self.gain.property("volume")
            }
        });
        self.gain_curve.unset_all();
        self.gain_curve.set(start, volume);
        self.gain_curve.set(end, target);
        self.gain.set_control_binding_disabled("volume", false);
        // An envelope can leave unity within this buffer, before the volume
        // property's next change updates the transform's passthrough state.
        self.gain.set_passthrough(false);
    }

    pub(super) fn fade_end(&self) -> Option<gst::ClockTime> {
        self.gain
            .has_active_control_bindings()
            .then(|| {
                self.gain_curve
                    .list_control_points()
                    .last()
                    .map(|point| point.timestamp())
            })
            .flatten()
    }

    fn fade_remaining(&self) -> Duration {
        let start = gst::ClockTime::from_nseconds(self.gain_frontier.load(Ordering::Acquire));
        self.fade_end().map_or(Duration::ZERO, |end| {
            Duration::from_nanos(end.saturating_sub(start).nseconds())
        })
    }

    pub(super) fn retarget_output(&self, target: f64, muted: bool) {
        self.gain.set_property("mute", muted);
        self.fade_output(None, target, self.fade_remaining());
    }

    pub(super) fn uses_output(&self, selected: Option<&str>) -> bool {
        self.audio_output.as_deref() == selected
    }

    pub(super) fn processing_output(&self) -> String {
        self.processing_output.clone()
    }

    pub(super) fn set_processing_output(&mut self, output: &str) {
        self.processing_output = output.into();
    }

    pub(super) fn measurement_pad(&self) -> gst::Pad {
        // This tap follows the mixer and precedes playback volume and output conversion.
        self.gain.static_pad("sink").expect("output gain input")
    }

    pub(super) fn visualizer_pad(&self, ignore_volume: bool) -> Option<gst::Pad> {
        // The gain input also retains samples when the output is muted or the volume is zero.
        if ignore_volume {
            self.gain.static_pad("sink")
        } else {
            self.output.static_pad("sink")
        }
    }
}

fn prepare_tempo(
    settings: &BackendAudioSettings,
    playback_rate: f64,
    available: Option<&gst::Element>,
) -> Result<Option<gst::Element>, String> {
    if (playback_rate - DEFAULT_PLAYBACK_RATE).abs() <= f64::EPSILON {
        return Ok(None);
    }
    let name = if settings.preserve_pitch {
        "rufin-playback-rate"
    } else {
        "rufin-plain-speed"
    };
    match available.filter(|element| element.name() == name) {
        Some(element) => Ok(Some(element.clone())),
        None if settings.preserve_pitch => make_element("scaletempo", name).map(Some),
        None => plain_speed(name).map(Some),
    }
}

/// Plays a stream faster or slower with its pitch following: its samples are said to run at
/// the speed's rate, and a resampler brings them back to the rate they came in. An output
/// did this itself for the one stream it played; the mixer takes every stream at one rate.
fn plain_speed(name: &str) -> Result<gst::Element, String> {
    let failure = |error: gst::glib::BoolError| error.to_string();
    let speed = audio_processing::PlainSpeed::new();
    let resample = make_element("audioresample", &format!("{name}-resample"))?;
    resample.set_property("quality", 10_i32);
    let format = make_element("capsfilter", &format!("{name}-format"))?;
    let bin = gst::Bin::builder().name(name).build();
    let chain = [speed.upcast_ref::<gst::Element>(), &resample, &format];
    bin.add_many(chain).map_err(failure)?;
    gst::Element::link_many(chain).map_err(failure)?;
    let input = speed.static_pad("sink").expect("speed input");
    // What comes out has the format that came in.
    let restored = format.downgrade();
    input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::EventView::Caps(caps)) = info.event().map(|event| event.view())
            && let Some(format) = restored.upgrade()
        {
            format.set_property("caps", caps.caps_owned());
        }
        gst::PadProbeReturn::Ok
    });
    for (name, pad) in [
        ("sink", input),
        ("src", format.static_pad("src").expect("speed output")),
    ] {
        let ghost = gst::GhostPad::builder_with_target(&pad)
            .map_err(failure)?
            .name(name)
            .build();
        ghost.set_active(true).map_err(failure)?;
        bin.add_pad(&ghost).map_err(failure)?;
    }
    Ok(bin.upcast())
}

fn apply_tempo(bin: &gst::Element, before: Option<&gst::Element>, after: Option<&gst::Element>) {
    if before == after {
        return;
    }
    let no_callback = std::ptr::null_mut::<std::ffi::c_void>();
    if let Some(element) = before {
        bin.emit_by_name::<()>("remove", &[element, &no_callback, &no_callback]);
    }
    if let Some(element) = after {
        bin.emit_by_name::<()>("append", &[element, &no_callback, &no_callback]);
    }
}

fn install_loudness_boundary(
    input: &gst::Element,
    state: Arc<Mutex<AudioGraphState>>,
    loudness: SharedQueuedLoudness,
) -> Result<(), String> {
    let input = input
        .static_pad("sink")
        .ok_or_else(|| "audio chain is missing an input pad".to_string())?;
    input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        let Some(event) = info.event() else {
            return gst::PadProbeReturn::Ok;
        };
        match event.view() {
            gst::EventView::StreamStart(_) => {
                let loudness = loudness.lock();
                let mut state = state.lock();
                state.current_loudness = loudness.clone();
                state.tags = gst::TagList::new();
                state.apply_loudness();
            }
            gst::EventView::Tag(tag) => {
                let mut state = state.lock();
                state
                    .tags
                    .make_mut()
                    .insert(tag.tag(), gst::TagMergeMode::Replace);
                state.apply_loudness();
            }
            _ => {}
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

fn apply_loudness_gain(volume: &gst::Element, gain_db: f64) {
    volume.set_property("volume", 10_f64.powf(gain_db / 20.0).clamp(0.0, 10.0));
}

/// The ReplayGain gain a stream's own tags give, at ReplayGain's reference, and its peak.
fn embedded_replaygain(
    tags: &gst::TagListRef,
    scope: LoudnessNormalizationScope,
) -> Option<(f64, Option<f64>)> {
    let value = |name: &str| {
        tags.generic(name)
            .and_then(|value| value.get::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let gain = |album| {
        let (gain_tag, peak_tag, r128_tag) = if album {
            (
                "replaygain-album-gain",
                "replaygain-album-peak",
                "r128-album-gain",
            )
        } else {
            (
                "replaygain-track-gain",
                "replaygain-track-peak",
                "r128-track-gain",
            )
        };
        // Opus R128 gains use a -23 LUFS reference; embedded ReplayGain uses -18.
        if let Some(gain) = value(r128_tag) {
            return Some((gain + 5.0, None));
        }
        let gain = value(gain_tag)?;
        let reference_adjustment = value("replaygain-reference-level")
            .filter(|level| *level > 0.0)
            .map_or(0.0, |level| 89.0 - level);
        let gain = gain + reference_adjustment;
        (-60.0 < gain && gain < 60.0).then(|| (gain, value(peak_tag)))
    };
    let album = scope == LoudnessNormalizationScope::Album;
    gain(album).or_else(|| gain(!album))
}

/// The loudness ReplayGain 2 gains bring a track to.
const REPLAY_GAIN_REFERENCE_LUFS: f64 = -18.0;

/// The loudness the selected normalization brings tracks to; None while it is off.
fn normalization_target(settings: &BackendAudioSettings) -> Option<f64> {
    match settings.loudness_normalization {
        LoudnessNormalization::Off => None,
        LoudnessNormalization::ReplayGain => Some(REPLAY_GAIN_REFERENCE_LUFS),
        LoudnessNormalization::EbuR128 => Some(settings.ebu_r128_target_lufs),
    }
}

/// The gain that brings a track to the selected normalization's target, and the peak that
/// limits it: from the stored measurement, else from the stream's own tags.
fn normalizing_gain(
    settings: &BackendAudioSettings,
    loudness: &TrackLoudness,
    tags: &gst::TagListRef,
) -> Option<(f64, Option<f64>)> {
    selected_loudness(settings, loudness).or_else(|| {
        let target = normalization_target(settings)?;
        let (gain, peak) = embedded_replaygain(tags, settings.loudness_normalization_scope)?;
        Some((target - (REPLAY_GAIN_REFERENCE_LUFS - gain), peak))
    })
}

/// The gain that brings the stored measurement of the selected scope, else of the other one,
/// to the target of the selected normalization. A ReplayGain gain is the loudness
/// `REPLAY_GAIN_REFERENCE_LUFS - gain`; each normalization prefers its own kind of fact.
fn selected_loudness(
    settings: &BackendAudioSettings,
    loudness: &TrackLoudness,
) -> Option<(f64, Option<f64>)> {
    let target = normalization_target(settings)?;
    let (track, album) = (loudness.track.as_deref(), loudness.album.as_deref());
    let measurement = match settings.loudness_normalization_scope {
        LoudnessNormalizationScope::Track => track.or(album),
        LoudnessNormalizationScope::Album => album.or(track),
    }?;
    let replay_gain = measurement.replay_gain_db.map(|gain| {
        (
            REPLAY_GAIN_REFERENCE_LUFS - gain,
            measurement.replay_gain_peak,
        )
    });
    let measured = measurement
        .integrated_lufs
        .map(|lufs| (lufs, measurement.true_peak));
    let (lufs, peak) = match settings.loudness_normalization {
        LoudnessNormalization::ReplayGain => replay_gain.or(measured),
        _ => measured.or(replay_gain),
    }?;
    Some((target - lufs, peak))
}

/// A receiver can decode `format` itself. The stream bypasses every stage that changes
/// samples, so it reaches the output only when those stages would leave decoded audio unchanged.
pub(super) fn passthrough_allowed(
    format: &gst::CapsRef,
    settings: &BackendAudioSettings,
    playback_rate: f64,
    processing: Option<&ProcessingRequest>,
    loudness: Option<&TrackLoudness>,
) -> bool {
    format.structure(0).is_some_and(|format| {
        ["audio/x-ac3", "audio/x-eac3", "audio/x-dts"].contains(&format.name().as_str())
    }) && settings.output_gain() >= 1.0
        && !settings.muted
        && (playback_rate - DEFAULT_PLAYBACK_RATE).abs() <= f64::EPSILON
        && processing.is_none_or(|request| {
            request.config.is_neutral() || request.local_device != settings.audio_output
        })
        && loudness
            .and_then(|loudness| selected_loudness(settings, loudness))
            .is_none_or(|(gain, peak)| clipping_safe_gain_db(gain, peak).abs() < 0.01)
}

fn clipping_safe_gain_db(gain_db: f64, peak: Option<f64>) -> f64 {
    let peak = peak
        .filter(|peak| peak.is_finite() && *peak > 0.0)
        .map_or(1.0, |peak| peak.min(1.0));
    gain_db.min(-20.0 * peak.log10())
}

#[cfg(test)]
pub(super) fn configure_test_output(output: &gst::Element) {
    if output
        .factory()
        .is_some_and(|factory| factory.name() == "fakesink")
    {
        // Keep normal sink preroll: ASYNC_DONE must mean decoded audio is ready,
        // including when a paused session is restored at a nonzero position.
        output.set_property("sync", false);
        return;
    }
    let Some(sink) = output.downcast_ref::<gst_app::AppSink>() else {
        return;
    };
    let mut caps = gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("layout", "interleaved")
        .field("channels", 1_i32)
        .field("rate", 8_000_i32)
        .build();
    // Like a receiver with passthrough enabled.
    caps.merge(gst::Caps::builder("audio/x-eac3").build());
    // Like a receiver behind Android's IEC 61937 track, for AC-3.
    caps.get_mut().expect("new caps").append(
        gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("layout", "interleaved")
            .field("channels", 2_i32)
            .field("rate", 48_000_i32)
            .field(audio_processing::IEC61937_CODEC, "ac3")
            .build(),
    );
    sink.set_caps(Some(&caps));
    sink.set_max_buffers(8);
    sink.set_drop(false);
    sink.set_sync(true);
}

pub fn available_audio_outputs() -> Vec<AudioOutput> {
    if ensure_gstreamer_initialized().is_err() {
        return Vec::new();
    }
    let outputs = OUTPUTS.lock().list();
    outputs_changed();
    outputs
        .into_iter()
        .map(|output| AudioOutput {
            #[cfg(target_os = "linux")]
            holdable: matches!(
                super::linux::alsa::AlsaDevice::for_output(&output.device),
                Some(Ok(_))
            ),
            #[cfg(target_os = "windows")]
            holdable: super::windows::holdable(&output.device),
            #[cfg(target_os = "android")]
            holdable: super::android::holdable(&output.device),
            #[cfg(target_os = "macos")]
            holdable: super::macos::holdable(&output.device),
            #[cfg(not(any(
                target_os = "linux",
                target_os = "windows",
                target_os = "android",
                target_os = "macos"
            )))]
            holdable: false,
            id: output.id,
            name: output.name,
        })
        .collect()
}

/// The output id of the device a provider lists as `node_name`.
pub fn audio_output_device_id(node_name: &str) -> String {
    format!("{AUDIO_OUTPUT_DEVICE_PREFIX}{node_name}")
}

fn audio_output_device_selector(id: &str) -> Option<&str> {
    id.strip_prefix(AUDIO_OUTPUT_DEVICE_PREFIX)
        .filter(|target| !target.is_empty())
}

pub(super) fn audio_output_is_available(selected: &str) -> bool {
    if selected.starts_with(playback::STREAM_OUTPUT_PREFIX) {
        return playback::streams().is_open(selected);
    }
    audio_output_device_selector(selected).is_none()
        || OUTPUTS
            .lock()
            .listed()
            .into_iter()
            .any(|output| output.id == selected)
}

#[derive(Clone)]
struct AudioOutputDevice {
    id: String,
    name: String,
    device: gst::Device,
    /// The device the system plays to while no output is chosen.
    default: bool,
}

/// Where the outputs are listed from: one per process, started with the first listing. It
/// stays started, so the engines hear of a device that leaves or returns.
enum OutputSource {
    #[cfg(target_os = "linux")]
    Pulse(gst::DeviceProvider),
    Monitor(gst::DeviceMonitor),
}

impl OutputSource {
    fn start() -> Option<Self> {
        #[cfg(target_os = "linux")]
        if let Some(provider) = gst::DeviceProviderFactory::find("pulsedeviceprovider")
            .and_then(|factory| factory.get())
        {
            provider.bus().set_sync_handler(output_message);
            let source = Self::Pulse(provider);
            // Without a sound server it never starts, and stopping it then is GStreamer's error.
            if source.started() {
                if !source.devices().is_empty() {
                    return Some(source);
                }
                source.stop();
            }
        }
        let monitor = gst::DeviceMonitor::new();
        let _filter_id = monitor.add_filter(Some("Audio/Sink"), None);
        monitor.bus().set_sync_handler(output_message);
        let source = Self::Monitor(monitor);
        source.started().then_some(source)
    }

    fn started(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::Pulse(provider) => provider.start().is_ok(),
            Self::Monitor(monitor) => monitor.start().is_ok(),
        }
    }

    fn devices(&self) -> Vec<AudioOutputDevice> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Pulse(provider) => collect_audio_output_devices(
                provider
                    .devices()
                    .into_iter()
                    .filter(|device| device.device_class() == "Audio/Sink"),
            ),
            Self::Monitor(monitor) => collect_audio_output_devices(monitor.devices()),
        }
    }

    fn stop(self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Pulse(provider) => {
                provider.stop();
                provider.bus().unset_sync_handler();
            }
            Self::Monitor(monitor) => monitor.stop(),
        }
    }
}

#[derive(Default)]
struct Outputs {
    source: Option<OutputSource>,
}

impl Outputs {
    /// Lists the outputs anew, for someone choosing one: a source without change notices
    /// only finds its devices when it starts.
    fn list(&mut self) -> Vec<AudioOutputDevice> {
        if let Some(source) = self.source.take() {
            source.stop();
        }
        self.listed()
    }

    /// The outputs the source knows of, and on Linux the one Rufin holds: the audio servers
    /// list a held card no longer.
    fn listed(&mut self) -> Vec<AudioOutputDevice> {
        if self.source.is_none() {
            self.source = OutputSource::start();
        }
        let outputs = self
            .source
            .as_ref()
            .map(OutputSource::devices)
            .unwrap_or_default();
        #[cfg(target_os = "linux")]
        let outputs = {
            let mut outputs = outputs;
            if let Some(held) = HELD
                .lock()
                .as_ref()
                .filter(|held| !held.ended.load(Ordering::Acquire))
                && !outputs.iter().any(|output| output.id == held.output.id)
            {
                outputs.push(held.output.clone());
            }
            outputs
        };
        outputs
    }
}

static OUTPUTS: LazyLock<Mutex<Outputs>> = LazyLock::new(Mutex::default);
/// Each live engine's call, by its watch. Kept apart from `OUTPUTS`: a source calls them
/// while it starts, which happens with `OUTPUTS` locked.
static OUTPUT_WATCHERS: Mutex<Vec<(u64, Box<dyn Fn() + Send>)>> = Mutex::new(Vec::new());

fn outputs_changed() {
    for (_, changed) in OUTPUT_WATCHERS.lock().iter() {
        changed();
    }
}

fn output_message(_: &gst::Bus, message: &gst::Message) -> gst::BusSyncReply {
    if matches!(
        message.type_(),
        gst::MessageType::DeviceAdded
            | gst::MessageType::DeviceRemoved
            | gst::MessageType::DeviceChanged
    ) {
        outputs_changed();
    }
    gst::BusSyncReply::Drop
}

/// One engine's watch on the outputs of this device, and what it last saw of them. Dropping
/// it ends the watch.
pub(super) struct OutputWatch {
    id: u64,
    /// The outputs the engine last saw.
    seen: HashSet<String>,
    /// The default device the engine last reported, once it has.
    default: Option<Option<String>>,
}

impl OutputWatch {
    /// Calls `changed` whenever the outputs of this device may have changed.
    pub(super) fn start(changed: impl Fn() + Send + 'static) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        // A stream's consumer comes and goes as a device does.
        static STREAMS_WATCHED: std::sync::Once = std::sync::Once::new();
        STREAMS_WATCHED.call_once(|| playback::streams().watch(outputs_changed));
        let seen = OUTPUTS
            .lock()
            .listed()
            .into_iter()
            .map(|output| output.id)
            .chain(playback::streams().open_ids())
            .collect();
        #[cfg(target_os = "macos")]
        watch_default_output();
        // The first check reports the default device.
        changed();
        OUTPUT_WATCHERS.lock().push((id, Box::new(changed)));
        Self {
            id,
            seen,
            default: None,
        }
    }

    /// What happened to the `selected` output since the engine last asked.
    pub(super) fn change(&mut self, selected: Option<&str>) -> OutputChange {
        let listed = OUTPUTS.lock().listed();
        let default = listed
            .iter()
            .find(|output| output.default)
            .map(|output| output.id.clone());
        let now = listed
            .into_iter()
            .map(|output| output.id)
            .chain(playback::streams().open_ids())
            .collect::<HashSet<_>>();
        let device = selected.filter(|selected| {
            audio_output_device_selector(selected).is_some()
                || selected.starts_with(playback::STREAM_OUTPUT_PREFIX)
        });
        let change = OutputChange {
            lost: device.is_some_and(|device| !now.contains(device)),
            returned: match device {
                Some(device) => now.contains(device) && !self.seen.contains(device),
                None => now.difference(&self.seen).next().is_some(),
            },
            default: (self.default.as_ref() != Some(&default)).then(|| default.clone()),
            reopen: DEFAULT_OUTPUT_STAYS
                && selected.is_none()
                && default.is_some()
                && self.default.as_ref().is_some_and(|last| *last != default),
        };
        self.default = Some(default);
        self.seen = now;
        change
    }
}

impl Drop for OutputWatch {
    fn drop(&mut self) {
        OUTPUT_WATCHERS.lock().retain(|(id, _)| *id != self.id);
    }
}

/// osxaudio's device provider hears of devices that come and go, not of a new default.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn watch_default_output() {
    use objc2_core_audio::{
        AudioObjectAddPropertyListener, AudioObjectID, AudioObjectPropertyAddress,
        kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    };
    use std::{ffi::c_void, ptr::NonNull};

    unsafe extern "C-unwind" fn changed(
        _: AudioObjectID,
        _: u32,
        _: NonNull<AudioObjectPropertyAddress>,
        _: *mut c_void,
    ) -> i32 {
        // The provider tells which device is the default as it lists them.
        OUTPUTS.lock().list();
        outputs_changed();
        0
    }

    static WATCHED: std::sync::Once = std::sync::Once::new();
    WATCHED.call_once(|| {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        // SAFETY: CoreAudio copies the address, and the listener takes no client data.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                kAudioObjectSystemObject as AudioObjectID,
                NonNull::from(&address),
                Some(changed),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            tracing::warn!(status, "Could not watch the default audio output");
        }
    });
}

/// With no device selected, osxaudiosink keeps playing to the default it opened.
const DEFAULT_OUTPUT_STAYS: bool = cfg!(target_os = "macos");

pub(super) struct OutputChange {
    /// The selected device is gone.
    pub lost: bool,
    /// The selected device is there again; with no device selected, a new one is.
    pub returned: bool,
    /// The system's default device, when it is another than last reported.
    pub default: Option<Option<String>>,
    /// The system's default moved to another device that the output has to open anew.
    pub reopen: bool,
}

fn collect_audio_output_devices(
    devices: impl IntoIterator<Item = gst::Device>,
) -> Vec<AudioOutputDevice> {
    // wasapi2 lists a device of its own that follows the system default, as System default
    // does, and names the device it plays to.
    let (followers, devices): (Vec<_>, Vec<_>) = devices.into_iter().partition(|device| {
        device
            .properties()
            .is_some_and(|p| p.get::<bool>("device.default").unwrap_or(false))
    });
    let followed = followers
        .iter()
        .filter_map(|device| device.properties()?.get::<String>("device.actual-id").ok())
        .collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    let mut outputs = devices
        .into_iter()
        .filter_map(|device| {
            let selector = audio_output_device_selector_for(&device)?;
            let id = audio_output_device_id(&selector);
            if !seen.insert(id.clone()) {
                return None;
            }
            Some(AudioOutputDevice {
                id,
                name: device.display_name().to_string(),
                // PulseAudio, PipeWire and CoreAudio mark the default device itself.
                default: followed.contains(&selector)
                    || device
                        .properties()
                        .is_some_and(|p| p.get::<bool>("is-default").unwrap_or(false)),
                device,
            })
        })
        .collect::<Vec<_>>();
    outputs.sort_by_key(|output| output.name.to_lowercase());
    outputs
}

fn audio_output_device_selector_for(device: &gst::Device) -> Option<String> {
    device
        .properties()
        .as_deref()
        .and_then(audio_output_selector_from_properties)
        .or_else(|| audio_output_selector_from_element(device))
}

fn audio_output_selector_from_properties(properties: &gst::StructureRef) -> Option<String> {
    [
        "node.name",
        "unique-id",
        "device.strid",
        "device.id",
        "device.guid",
    ]
    .into_iter()
    .find_map(|name| properties.get::<String>(name).ok())
    .filter(|selector| !selector.trim().is_empty())
}

fn audio_output_selector_from_element(device: &gst::Device) -> Option<String> {
    let output = device.create_element(None).ok()?;
    ["unique-id", "device", "target-object"]
        .into_iter()
        .find_map(|name| {
            output
                .find_property(name)
                .filter(|property| property.value_type() == String::static_type())?;
            output.property::<Option<String>>(name)
        })
        .filter(|selector| !selector.trim().is_empty())
}

#[cfg(test)]
pub(super) static TEST_DIRECT_DEVICE: Mutex<Option<Arc<dyn super::direct::DirectDevice>>> =
    Mutex::new(None);
/// Held by each test that sets the test device, so they run one at a time.
#[cfg(test)]
pub(super) static TEST_DIRECT_DEVICE_USE: Mutex<()> = Mutex::new(());

/// The output Rufin holds, kept from track to track.
struct Held {
    /// The engine that plays to it.
    holder: usize,
    output: AudioOutputDevice,
    device: Arc<dyn super::direct::DirectDevice>,
    /// The card left or another application took it.
    ended: Arc<AtomicBool>,
    /// Another application asks for it while Rufin doesn't play.
    release_requested: Arc<AtomicBool>,
    /// It was held in its full mode.
    full_mode: bool,
}

impl Held {
    /// Whether `holder` holds the output `selected` names, as `full_mode` asks.
    fn is(&self, selected: &str, holder: usize, full_mode: bool) -> bool {
        self.holder == holder
            && self.output.id == selected
            && self.full_mode == full_mode
            && !self.ended.load(Ordering::Acquire)
    }
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

/// Whether `holder` already holds the output `selected` names, as `full_mode` asks.
pub(super) fn holds(selected: Option<&str>, holder: usize, full_mode: bool) -> bool {
    #[cfg(test)]
    if TEST_DIRECT_DEVICE.lock().is_some() {
        return true;
    }
    selected.is_some_and(|selected| {
        HELD.lock()
            .as_ref()
            .is_some_and(|held| held.is(selected, holder, full_mode))
    })
}

/// The output `selected` names, held for Rufin alone. Bit-perfect needs a concrete device.
/// A card taken here is at `gain`, Rufin's level, before anything plays on it.
pub(super) fn direct_device(
    selected: Option<&str>,
    holder: usize,
    full_mode: bool,
    gain: f64,
) -> Result<Arc<dyn super::direct::DirectDevice>, BackendFailure> {
    #[cfg(not(target_os = "linux"))]
    let _ = gain;
    #[cfg(test)]
    if let Some(device) = TEST_DIRECT_DEVICE.lock().clone() {
        return Ok(device);
    }
    let unavailable = |reason: String| BackendFailure::with_kind(FailureKind::Output, reason);
    let selected = selected
        .filter(|selected| audio_output_device_selector(selected).is_some())
        .ok_or_else(|| unavailable("Bit-perfect playback needs a chosen output".into()))?;
    if let Some(held) = HELD
        .lock()
        .as_ref()
        .filter(|held| held.is(selected, holder, full_mode))
    {
        return Ok(Arc::clone(&held.device));
    }
    // One output at a time, and one engine plays to it: the last one goes back first, its
    // thread joined outside the lock. The same output in its other mode is taken on directly.
    let released = HELD.lock().take();
    if let Some(held) = &released
        && held.holder == holder
        && held.output.id == selected
    {
        held.device.hand_over();
    }
    drop(released);
    let output = OUTPUTS
        .lock()
        .listed()
        .into_iter()
        .find(|output| output.id == selected)
        .ok_or_else(|| selected_output_unavailable(selected))?;
    let ended = Arc::new(AtomicBool::new(false));
    let release_requested = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    let device = {
        let (card_ended, requested) = (Arc::clone(&ended), Arc::clone(&release_requested));
        super::linux::HeldCard::acquire(&output.device, gain, move |event| {
            match event {
                super::linux::reserve::HoldEvent::ReleaseRequested => {
                    tracing::info!("Another application asks for the held output");
                    requested.store(true, Ordering::Release);
                }
                ended => {
                    tracing::warn!(?ended, "The held output ended its hold");
                    card_ended.store(true, Ordering::Release);
                }
            }
            outputs_changed();
        })
        .map(|card| Arc::new(card) as Arc<dyn super::direct::DirectDevice>)
    };
    // The exclusive stream is the hold, and another application can't take it.
    #[cfg(target_os = "windows")]
    let device = super::windows::HeldEndpoint::acquire(&output.device)
        .map(|endpoint| Arc::new(endpoint) as Arc<dyn super::direct::DirectDevice>);
    #[cfg(target_os = "android")]
    let device = {
        let usb_ended = Arc::clone(&ended);
        let held = super::android::HeldUsb::acquire(
            &output.device,
            move || {
                tracing::warn!("The held USB output left");
                usb_ended.store(true, Ordering::Release);
                outputs_changed();
            },
            full_mode,
        );
        // A device whose mode can't change here says so in a failure of its own.
        match held {
            Err(super::android::AcquireError::ModeBlocked(reason)) => {
                return Err(BackendFailure::with_kind(FailureKind::ModeBlocked, reason));
            }
            held => held
                .map(|usb| Arc::new(usb) as Arc<dyn super::direct::DirectDevice>)
                .map_err(String::from),
        }
    };
    // Hog mode is the hold, and macOS lets no other application ask for it back.
    #[cfg(target_os = "macos")]
    let device = super::macos::HeldDevice::acquire(&output.device)
        .map(|device| Arc::new(device) as Arc<dyn super::direct::DirectDevice>);
    #[cfg(not(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "android",
        target_os = "macos"
    )))]
    let device = Err(format!("{selected} can't be held for bit-perfect playback"));
    let device = device.map_err(unavailable)?;
    *HELD.lock() = Some(Held {
        holder,
        output,
        device: Arc::clone(&device),
        ended,
        release_requested,
        full_mode,
    });
    Ok(device)
}

/// Whether another application asked for the output `holder` holds, since it last looked.
pub(super) fn take_release_request(holder: usize) -> bool {
    HELD.lock()
        .as_ref()
        .filter(|held| held.holder == holder)
        .is_some_and(|held| held.release_requested.swap(false, Ordering::AcqRel))
}

/// Gives back the output `holder` held, before it opens an output shared: the held card may
/// be that output, or the system default.
pub(super) fn release_direct_device(holder: usize) {
    let mut held = HELD.lock();
    if held.as_ref().is_some_and(|held| held.holder == holder) {
        // The hold's thread is joined outside the lock.
        let released = held.take();
        drop(held);
        let released = released.map(|held| held.output.id.clone());
        // The audio server lists the card again once it has taken it back.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(3)
            && !OUTPUTS
                .lock()
                .listed()
                .iter()
                .any(|output| Some(&output.id) == released.as_ref())
        {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub(super) fn make_audio_output(
    selected: Option<&str>,
    name: &str,
) -> Result<gst::Element, BackendFailure> {
    match selected {
        None => Ok(make_element(default_audio_output_factory(), name)?),
        Some(selected) if selected.starts_with(playback::STREAM_OUTPUT_PREFIX) => {
            super::stream::stream_output(selected, name)
        }
        Some(selected) => {
            if audio_output_device_selector(selected).is_some() {
                let output = OUTPUTS
                    .lock()
                    .listed()
                    .into_iter()
                    .find(|output| output.id == selected)
                    .ok_or_else(|| selected_output_unavailable(selected))?;
                let output = output
                    .device
                    .create_element(Some(name))
                    .map_err(|_| selected_output_unavailable(selected))?;
                // PipeWire then ends the stream when its device leaves, instead of moving it
                // to another one. The stream stays on the device Rufin names: WirePlumber
                // marks one that plays to the system default as following the default, and
                // through 0.5.20 then ends it as a stream whose device is gone.
                if output.find_property("stream-properties").is_some() {
                    output.set_property(
                        "stream-properties",
                        gst::Structure::builder("props")
                            .field("node.dont-fallback", "true")
                            .field("node.dont-move", "true")
                            .build(),
                    );
                }
                return Ok(output);
            }
            if gst::ElementFactory::find(selected).is_none() {
                return Err(selected_output_unavailable(selected));
            }
            make_element(selected, name).map_err(|_| selected_output_unavailable(selected))
        }
    }
}

#[cfg(target_os = "macos")]
fn default_audio_output_factory() -> &'static str {
    "osxaudiosink"
}

#[cfg(not(target_os = "macos"))]
fn default_audio_output_factory() -> &'static str {
    "autoaudiosink"
}

pub(super) fn selected_output_unavailable(selected: &str) -> BackendFailure {
    tracing::warn!(selected, "Selected audio output is unavailable");
    BackendFailure::with_kind(FailureKind::Output, "Selected audio output is unavailable")
}

fn controlled_volume(
    name: &str,
) -> Result<(BaseTransform, controller::InterpolationControlSource), String> {
    let volume = make_element("volume", name)?
        .downcast::<BaseTransform>()
        .expect("volume is an audio transform");
    let curve = controller::InterpolationControlSource::new();
    curve.set_mode(controller::InterpolationMode::Linear);
    let binding = controller::DirectControlBinding::new_absolute(&volume, "volume", &curve);
    volume
        .add_control_binding(&binding)
        .map_err(|error| error.to_string())?;
    binding.set_disabled(true);
    Ok((volume, curve))
}

// A new segment moves the rest of an envelope from the old stream position to the new one.
/// Tracks the end of the last buffer `element` took in, and moves its curve with a new segment.
/// A buffer the element is still processing then lies wholly before a change starting there,
/// and GStreamer's volume keeps its plain volume for a buffer before a curve's first point.
/// A curve that `waits` is a fade nothing was heard of yet: a new segment starts it over
/// where the segment starts, whole.
fn curve_frontier(
    element: &BaseTransform,
    curve: &controller::InterpolationControlSource,
    waits: Option<Arc<AtomicBool>>,
) -> Arc<AtomicU64> {
    let frontier = Arc::new(AtomicU64::new(0));
    let probe_frontier = Arc::clone(&frontier);
    let (weak, curve) = (element.downgrade(), curve.clone());
    element.static_pad("sink").expect("volume input").add_probe(
        gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
        move |pad, info| {
            if let Some(event) = info.event()
                && let gst::EventView::Segment(segment) = event.view()
                && let Some(segment) = segment.segment().downcast_ref::<gst::ClockTime>()
            {
                let previous =
                    gst::ClockTime::from_nseconds(probe_frontier.load(Ordering::Acquire));
                let start = segment
                    .position()
                    .and_then(|position| segment.to_stream_time(position))
                    .unwrap_or(gst::ClockTime::ZERO);
                if weak
                    .upgrade()
                    .is_some_and(|element| element.has_active_control_bindings())
                {
                    let first = curve
                        .list_control_points()
                        .first()
                        .map(|point| point.timestamp())
                        .filter(|_| {
                            waits
                                .as_ref()
                                .is_some_and(|waits| waits.load(Ordering::Acquire))
                        });
                    match first {
                        Some(first) => start_curve_at(&curve, first, start),
                        None => move_curve(&curve, previous, start),
                    }
                }
                probe_frontier.store(start.nseconds(), Ordering::Release);
            }
            if let Some(buffer) = info.buffer()
                && let Some(segment) = pad.sticky_event::<gst::event::Segment>(0)
                && let Some(segment) = segment.segment().downcast_ref::<gst::ClockTime>()
                && let Some(start) = buffer.pts().and_then(|pts| segment.to_stream_time(pts))
            {
                probe_frontier.store(
                    (start + buffer.duration().unwrap_or(gst::ClockTime::ZERO)).nseconds(),
                    Ordering::Release,
                );
            }
            gst::PadProbeReturn::Ok
        },
    );
    frontier
}

/// Moves a whole curve from where it starts to `to`.
fn start_curve_at(
    curve: &controller::InterpolationControlSource,
    from: gst::ClockTime,
    to: gst::ClockTime,
) {
    let points = curve.list_control_points();
    curve.unset_all();
    for point in points.iter() {
        curve.set(point.timestamp() - from + to, point.value());
    }
}

fn move_curve(
    curve: &controller::InterpolationControlSource,
    from: gst::ClockTime,
    to: gst::ClockTime,
) {
    let points = curve.list_control_points();
    let Some(last) = points.last() else {
        return;
    };
    let current = ControlSourceExt::value(curve, from).unwrap_or(last.value());
    curve.unset_all();
    curve.set(to, current);
    for point in points.iter().filter(|point| point.timestamp() > from) {
        curve.set(point.timestamp() - from + to, point.value());
    }
}

fn make_element(factory: &str, name: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(factory)
        .name(name)
        .build()
        .map_err(|error| error.to_string())
}

/// pulsesink frees its process-wide PulseAudio loop when the last sink closes, while a
/// streaming thread can still be querying that sink. One idle sink keeps the loop.
/// Its own client name gives it its own connection: pulsesink never drops a shared one
/// that died, so every later track would reuse it and fail. GStreamer 1.30 holds the loop
/// for each query (`gst_pulsesink_ref_ringbuffer`, not in 1.28.x); this goes once every
/// build Rufin ships has it.
pub(super) fn hold_pulse_loop() {
    static HOLDER: Mutex<Option<gst::Element>> = Mutex::new(None);
    let mut holder = HOLDER.lock();
    if holder.is_some() {
        return;
    }
    let Ok(sink) = gst::ElementFactory::make("pulsesink")
        .property("client-name", "Rufin idle")
        .build()
    else {
        return;
    };
    if sink.set_state(gst::State::Ready).is_ok() {
        *holder = Some(sink);
    }
}

#[cfg(test)]
mod tests {
    use library::LoudnessMeasurement;

    use super::*;

    fn initialize_gstreamer() {
        ensure_gstreamer_initialized().expect("initialize GStreamer");
    }

    fn measurement(integrated_lufs: f64, true_peak: Option<f64>) -> LoudnessMeasurement {
        LoudnessMeasurement {
            integrated_lufs: Some(integrated_lufs),
            true_peak,
            replay_gain_db: None,
            replay_gain_peak: None,
        }
    }

    fn test_stream(loudness: TrackLoudness) -> SharedQueuedLoudness {
        Arc::new(Mutex::new(Some(loudness)))
    }

    fn empty_stream() -> SharedQueuedLoudness {
        test_stream(TrackLoudness::default())
    }

    fn test_graph(
        settings: &BackendAudioSettings,
        playback_rate: f64,
        stream: SharedQueuedLoudness,
    ) -> Result<AudioGraph, BackendFailure> {
        let current_loudness = stream.lock().clone();
        // A player's part ends in the floating-point format its feed takes.
        let format = make_element("capsfilter", "rufin-test-feed-format")?;
        let end = make_audio_output(settings.audio_output.as_deref(), "rufin-test-audio-output")?;
        configure_test_output(&end);
        if let Some(sink) = end.downcast_ref::<gst_app::AppSink>() {
            sink.set_caps(Some(
                &gst::Caps::builder("audio/x-raw")
                    .field("format", "F64LE")
                    .field("layout", "interleaved")
                    .field("channels", 1_i32)
                    .field("rate", 8_000_i32)
                    .build(),
            ));
        }
        AudioGraph::new(
            (&format, &end),
            settings,
            playback_rate,
            current_loudness,
            stream,
            |_, _| {},
        )
    }

    #[test]
    fn large_audio_packets_keep_every_sample_and_the_short_final_block() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            audio_output: Some("appsink".to_string()),
            loudness_normalization: LoudnessNormalization::Off,
            ..BackendAudioSettings::default()
        };
        let graph =
            test_graph(&settings, DEFAULT_PLAYBACK_RATE, empty_stream()).expect("audio graph");
        let sink = graph.end.clone().downcast::<gst_app::AppSink>().unwrap();
        let mut caps = sink.caps().unwrap();
        caps.truncate();
        let source = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([source.upcast_ref(), graph.sink()])
            .unwrap();
        source.link(graph.sink()).unwrap();
        let expected = (0..4_017)
            .flat_map(|index| ((f64::from(index) - 2_000.0) / 8_000.0).to_le_bytes())
            .collect::<Vec<_>>();
        let mut buffer = gst::Buffer::from_slice(expected.clone());
        {
            let buffer = buffer.get_mut().unwrap();
            buffer.set_pts(gst::ClockTime::ZERO);
            buffer.set_duration(gst::ClockTime::from_useconds(502_125));
        }
        pipeline.set_state(gst::State::Playing).unwrap();
        source.push_buffer(buffer).unwrap();
        source.end_of_stream().unwrap();
        let mut actual = Vec::new();
        let mut durations = Vec::new();
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(5)) {
            let buffer = sample.buffer().unwrap();
            assert_eq!(buffer.pts(), Some(durations.iter().copied().sum()));
            durations.push(buffer.duration().unwrap());
            actual.extend_from_slice(buffer.map_readable().unwrap().as_slice());
        }
        let eos = sink.is_eos();
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(eos);
        // Whole nanoseconds, so an output keeps the first sample of the first block.
        assert_eq!(durations.len(), 13);
        assert!(
            durations[..12]
                .iter()
                .all(|d| *d == gst::ClockTime::from_mseconds(40))
        );
        assert_eq!(actual, expected);
        assert_eq!(
            durations.iter().copied().sum::<gst::ClockTime>(),
            gst::ClockTime::from_useconds(502_125)
        );
    }

    #[test]
    fn selected_normalizer_owns_tracks_with_both_fact_families() {
        initialize_gstreamer();
        let loudness = TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: Some(-20.0),
                true_peak: Some(0.8),
                replay_gain_db: Some(2.0),
                replay_gain_peak: Some(0.9),
            })),
            album: None,
        };

        let replay = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::ReplayGain,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            ..BackendAudioSettings::default()
        };
        assert_eq!(
            selected_loudness(&replay, &loudness),
            Some((2.0, Some(0.9)))
        );

        let ebu = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            ebu_r128_target_lufs: -23.0,
            ..BackendAudioSettings::default()
        };
        assert_eq!(selected_loudness(&ebu, &loudness), Some((-3.0, Some(0.8))));
    }

    #[test]
    fn explicit_unavailable_output_does_not_fall_back_to_default() {
        initialize_gstreamer();
        let result = make_audio_output(
            Some("rufin-output-that-does-not-exist"),
            "rufin-test-audio-output",
        );
        assert!(result.is_err_and(|error| error.kind() == FailureKind::Output));
    }

    #[test]
    fn no_output_preference_uses_the_system_default_sink() {
        initialize_gstreamer();
        let expected = default_audio_output_factory();
        assert!(
            gst::ElementFactory::find(expected).is_some(),
            "required system audio output is unavailable: {expected}"
        );
        let output =
            make_audio_output(None, "rufin-test-audio-output").expect("system default output");
        assert_eq!(
            output.factory().map(|factory| factory.name().to_string()),
            Some(expected.to_string())
        );
    }

    #[test]
    fn device_identity_uses_the_platform_provider_property() {
        initialize_gstreamer();
        let cases = [
            ("node.name", "alsa_output.test"),
            ("unique-id", "macos-output-id"),
            ("device.strid", "windows-device-interface"),
            ("device.id", "windows-endpoint-id"),
            ("device.guid", "directsound-device-guid"),
        ];

        for (property, expected) in cases {
            let properties = gst::Structure::builder("audio-device-properties")
                .field(property, expected)
                .build();
            assert_eq!(
                audio_output_selector_from_properties(&properties).as_deref(),
                Some(expected)
            );
        }

        let properties = gst::Structure::builder("audio-device-properties")
            .field("node.name", "alsa_output.persisted")
            .field("device.id", "different-fallback")
            .build();
        assert_eq!(
            audio_output_selector_from_properties(&properties).as_deref(),
            Some("alsa_output.persisted")
        );
    }

    #[test]
    fn loudness_scope_and_ebu_target_update_the_audio_graph() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let stream = Arc::new(Mutex::new(None));
        let mut graph =
            test_graph(&settings, DEFAULT_PLAYBACK_RATE, stream.clone()).expect("audio graph");
        let bin = graph.sink.downcast_ref::<gst::Bin>().unwrap();
        let volume = bin.by_name("rufin-loudness-normalization").unwrap();
        assert_eq!(volume.property::<f64>("volume"), 1.0);
        let measured = TrackLoudness {
            track: Some(Box::new(measurement(-28.0, Some(0.1)))),
            album: Some(Box::new(measurement(-33.0, Some(0.1)))),
        };
        {
            let mut state = graph.state.lock();
            state.current_loudness = Some(measured.clone());
            state.apply_loudness();
        }
        *stream.lock() = Some(measured);
        assert!((volume.property::<f64>("volume") - 10_f64.powf(5.0 / 20.0)).abs() < 0.001);

        let album = BackendAudioSettings {
            loudness_normalization_scope: LoudnessNormalizationScope::Album,
            ..settings.clone()
        };
        graph.reconfigure(&album, DEFAULT_PLAYBACK_RATE).unwrap();
        assert!((volume.property::<f64>("volume") - 10_f64.powf(10.0 / 20.0)).abs() < 0.001);

        let target = BackendAudioSettings {
            ebu_r128_target_lufs: -18.0,
            ..settings
        };
        graph.reconfigure(&target, DEFAULT_PLAYBACK_RATE).unwrap();
    }

    #[test]
    fn preserve_pitch_controls_the_scaletempo_stage() {
        initialize_gstreamer();
        let enabled = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            preserve_pitch: true,
            ..BackendAudioSettings::default()
        };
        let graph = test_graph(&enabled, DEFAULT_PLAYBACK_RATE, empty_stream())
            .expect("normal-speed audio graph");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        assert!(bin.by_name("rufin-playback-rate").is_none());

        let mut graph =
            test_graph(&enabled, 1.25, empty_stream()).expect("pitch-preserving audio graph");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        assert!(bin.by_name("rufin-playback-rate").is_some());

        let disabled = BackendAudioSettings {
            preserve_pitch: false,
            ..enabled
        };
        graph
            .reconfigure(&disabled, 1.25)
            .expect("pitch preservation configuration change");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        assert!(bin.by_name("rufin-playback-rate").is_none());
        assert!(bin.by_name("rufin-plain-speed").is_some());
    }

    #[test]
    fn stored_r128_measurement_uses_the_direct_ebu_normalizer() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Album,
            ebu_r128_target_lufs: -18.0,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let loudness = TrackLoudness {
            track: Some(Box::new(measurement(-21.0, Some(0.4)))),
            album: Some(Box::new(measurement(-23.0, Some(0.8)))),
        };
        let graph = test_graph(&settings, DEFAULT_PLAYBACK_RATE, test_stream(loudness))
            .expect("album normalization graph");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        let volume = bin
            .by_name("rufin-loudness-normalization")
            .expect("direct loudness normalization volume");

        assert_eq!(
            volume.factory().map(|factory| factory.name().to_string()),
            Some("volume".to_string())
        );
        assert!((volume.property::<f64>("volume") - 1.25).abs() < 0.001);
    }

    #[test]
    fn provider_replaygain_uses_direct_gain_and_peak_protection() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::ReplayGain,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let graph = test_graph(
            &settings,
            DEFAULT_PLAYBACK_RATE,
            test_stream(TrackLoudness {
                track: Some(Box::new(LoudnessMeasurement {
                    integrated_lufs: None,
                    true_peak: None,
                    replay_gain_db: Some(6.0),
                    replay_gain_peak: Some(0.8),
                })),
                album: None,
            }),
        )
        .expect("provider ReplayGain graph");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        let volume = bin
            .by_name("rufin-loudness-normalization")
            .expect("direct provider ReplayGain volume");

        assert_eq!(
            volume.factory().map(|factory| factory.name().to_string()),
            Some("volume".to_string())
        );
        assert!((volume.property::<f64>("volume") - 1.25).abs() < 0.001);
    }

    #[test]
    fn stored_r128_gain_reaches_the_direct_normalizer_before_audio() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let graph = test_graph(
            &settings,
            DEFAULT_PLAYBACK_RATE,
            test_stream(TrackLoudness {
                track: Some(Box::new(measurement(-28.0, Some(0.1)))),
                album: None,
            }),
        )
        .expect("normalization graph");
        let observed_gain = observe_direct_gains(&graph, |_| {})[0];
        assert!((observed_gain - 10_f64.powf(5.0 / 20.0)).abs() < 0.001);
    }

    #[test]
    fn preparing_gapless_loudness_does_not_change_the_current_stream() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let stream = test_stream(TrackLoudness {
            track: Some(Box::new(measurement(-28.0, Some(0.1)))),
            album: None,
        });
        let graph = test_graph(&settings, DEFAULT_PLAYBACK_RATE, Arc::clone(&stream))
            .expect("normalization graph");
        let next = TrackLoudness {
            track: Some(Box::new(measurement(-18.0, Some(1.0)))),
            album: None,
        };
        let observed = observe_direct_gains(&graph, move |index| {
            if index == 0 {
                *stream.lock() = Some(next.clone());
            }
        });
        assert!(observed.len() >= 2, "observed gains: {observed:?}");
        let current_gain = 10_f64.powf(5.0 / 20.0);
        assert!(
            observed
                .iter()
                .all(|gain| (*gain - current_gain).abs() < 0.001),
            "gapless preparation changed the current stream: {observed:?}"
        );
    }

    #[test]
    fn stream_start_applies_staged_direct_gain_before_audio() {
        initialize_gstreamer();
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let stream = test_stream(TrackLoudness {
            track: Some(Box::new(measurement(-28.0, Some(0.1)))),
            album: None,
        });
        let graph = test_graph(&settings, DEFAULT_PLAYBACK_RATE, Arc::clone(&stream))
            .expect("normalization graph");
        *stream.lock() = Some(TrackLoudness {
            track: Some(Box::new(measurement(-18.0, Some(1.0)))),
            album: None,
        });
        let observed = observe_direct_gains(&graph, |_| {})[0];
        assert!((observed - 10_f64.powf(-5.0 / 20.0)).abs() < 0.001);
    }

    fn observe_direct_gains(
        graph: &AudioGraph,
        on_buffer: impl Fn(usize) + Send + Sync + 'static,
    ) -> Vec<f64> {
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("num-buffers", 4_i32)
            .build()
            .expect("test audio source");
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([&source, graph.sink()])
            .expect("test normalization pipeline");
        source
            .link(graph.sink())
            .expect("test normalization pipeline link");
        let bin = graph.sink.downcast_ref::<gst::Bin>().expect("audio bin");
        let volume = bin
            .by_name("rufin-loudness-normalization")
            .expect("loudness normalization volume element");
        let observed = Arc::new(Mutex::new(Vec::new()));
        let observed_for_probe = Arc::clone(&observed);
        let volume_for_probe = volume.clone();
        volume
            .static_pad("src")
            .expect("loudness normalization output pad")
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                let index = {
                    let mut observed = observed_for_probe.lock();
                    let index = observed.len();
                    observed.push(volume_for_probe.property::<f64>("volume"));
                    index
                };
                on_buffer(index);
                gst::PadProbeReturn::Ok
            });

        pipeline
            .set_state(gst::State::Playing)
            .expect("start test normalization pipeline");
        let bus = pipeline.bus().expect("test normalization bus");
        loop {
            let message = bus
                .timed_pop(gst::ClockTime::from_seconds(5))
                .expect("test normalization pipeline completion");
            match message.view() {
                gst::MessageView::Eos(..) => break,
                gst::MessageView::Error(error) => panic!("{}", error.error()),
                _ => {}
            }
        }
        pipeline
            .set_state(gst::State::Null)
            .expect("stop test normalization pipeline");
        let values = observed.lock().clone();
        values
    }

    #[test]
    fn switching_stored_and_embedded_gain_preserves_the_first_samples() {
        initialize_gstreamer();
        let loudness = TrackLoudness {
            track: Some(Box::new(LoudnessMeasurement {
                integrated_lufs: None,
                true_peak: None,
                replay_gain_db: Some(-6.020599913279624),
                replay_gain_peak: Some(0.5),
            })),
            album: None,
        };
        let stream = test_stream(loudness.clone());
        let settings = BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::ReplayGain,
            loudness_normalization_scope: LoudnessNormalizationScope::Track,
            audio_output: Some("appsink".into()),
            ..BackendAudioSettings::default()
        };
        let graph = test_graph(&settings, DEFAULT_PLAYBACK_RATE, Arc::clone(&stream)).unwrap();
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("num-buffers", 4_i32)
            .property("samplesperbuffer", 800_i32)
            .property_from_str("wave", "square")
            .property("freq", 100_f64)
            .property("volume", 0.5_f64)
            .build()
            .unwrap();
        let index = std::sync::atomic::AtomicUsize::new(0);
        source
            .static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |pad, _| {
                let index = index.fetch_add(1, Ordering::Relaxed);
                if index > 0 {
                    *stream.lock() = if index == 1 || index == 3 {
                        Some(TrackLoudness::default())
                    } else {
                        Some(loudness.clone())
                    };
                    pad.push_event(
                        gst::event::StreamStart::builder(&format!("gain-{index}"))
                            .group_id(gst::GroupId::next())
                            .build(),
                    );
                }
                if index == 3 {
                    return gst::PadProbeReturn::Ok;
                }
                let mut tags = gst::TagList::new();
                tags.get_mut()
                    .unwrap()
                    .add::<gst::tags::TrackGain>(&-12.041199826559248, gst::TagMergeMode::Replace);
                tags.get_mut()
                    .unwrap()
                    .add::<gst::tags::TrackPeak>(&0.5, gst::TagMergeMode::Replace);
                tags.get_mut()
                    .unwrap()
                    .add::<gst::tags::ReferenceLevel>(&-18.0, gst::TagMergeMode::Replace);
                pad.push_event(gst::event::Tag::new(tags));
                gst::PadProbeReturn::Ok
            });
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&source, graph.sink()]).unwrap();
        let caps = gst::Caps::builder("audio/x-raw")
            .field("rate", 8000_i32)
            .field("channels", 1_i32)
            .build();
        source.link_filtered(graph.sink(), &caps).unwrap();
        let sink = graph.end.clone().downcast::<gst_app::AppSink>().unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let mut samples = Vec::new();
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(5)) {
            let map = sample.buffer().unwrap().map_readable().unwrap();
            samples.extend(
                map.as_slice()
                    .chunks_exact(8)
                    .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap())),
            );
        }
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!(samples.len(), 3200);
        for (block, expected) in samples.chunks_exact(800).zip([0.25, 0.125, 0.25, 0.5]) {
            assert!(
                block
                    .iter()
                    .all(|sample| (sample.abs() - expected).abs() < 0.00001),
                "gain changed within a track: first={}, last={}, expected={expected}",
                block[0],
                block[799]
            );
        }
    }

    #[test]
    fn embedded_gain_respects_scope_reference_levels_and_peak_protection() {
        initialize_gstreamer();
        // Older rgvolume versions mistake negative LUFS references for dBSPL,
        // so the installed plugin is not a portable oracle for these gains.
        let cases: &[(&[(&str, f64)], [f64; 2])] = &[
            (&[], [0.0, 0.0]),
            (&[("replaygain-track-gain", -6.0)], [-6.0, -6.0]),
            (&[("replaygain-album-gain", -4.0)], [-4.0, -4.0]),
            (
                &[
                    ("replaygain-track-gain", -6.0),
                    ("replaygain-album-gain", -4.0),
                ],
                [-6.0, -4.0],
            ),
            (
                &[
                    ("replaygain-track-gain", 6.0),
                    ("replaygain-track-peak", 0.8),
                ],
                [1.938200260161128, 1.938200260161128],
            ),
            (
                &[
                    ("replaygain-track-gain", -3.0),
                    ("replaygain-reference-level", 83.0),
                ],
                [0.0, 0.0],
            ),
            (
                &[
                    ("replaygain-track-gain", -3.0),
                    ("replaygain-reference-level", 83.0),
                    ("replaygain-track-peak", 0.5),
                ],
                [3.0, 3.0],
            ),
            (
                &[
                    ("replaygain-track-gain", -3.0),
                    ("replaygain-reference-level", -18.0),
                ],
                [-3.0, -3.0],
            ),
        ];
        for (case, expected) in cases {
            for (scope, expected) in [
                LoudnessNormalizationScope::Track,
                LoudnessNormalizationScope::Album,
            ]
            .into_iter()
            .zip(expected)
            {
                let mut tags = gst::TagList::new();
                for (name, value) in *case {
                    tags.make_mut()
                        .add_generic(*name, *value, gst::TagMergeMode::Replace)
                        .unwrap();
                }
                let replay = BackendAudioSettings {
                    loudness_normalization: LoudnessNormalization::ReplayGain,
                    loudness_normalization_scope: scope,
                    ..BackendAudioSettings::default()
                };
                let actual = tag_gain(&replay, &tags);
                assert!(
                    (actual - expected).abs() < 0.00001,
                    "{case:?}, {scope:?}: expected {expected}, got {actual}"
                );
            }
        }
    }

    fn tag_gain(settings: &BackendAudioSettings, tags: &gst::TagListRef) -> f64 {
        normalizing_gain(settings, &TrackLoudness::default(), tags)
            .map_or(0.0, |(gain, peak)| clipping_safe_gain_db(gain, peak))
    }

    #[test]
    fn embedded_gain_reaches_the_ebu_r128_target() {
        initialize_gstreamer();
        let mut tags = gst::TagList::new();
        tags.make_mut()
            .add_generic("replaygain-track-gain", -6.0, gst::TagMergeMode::Replace)
            .unwrap();
        tags.make_mut()
            .add_generic("r128-album-gain", -2.0, gst::TagMergeMode::Replace)
            .unwrap();
        let ebu = |target, scope| BackendAudioSettings {
            loudness_normalization: LoudnessNormalization::EbuR128,
            loudness_normalization_scope: scope,
            ebu_r128_target_lufs: target,
            ..BackendAudioSettings::default()
        };
        // -6 dB brings the track to -18 LUFS, so it is at -12: -23 is 11 dB below that.
        assert_eq!(
            tag_gain(&ebu(-23.0, LoudnessNormalizationScope::Track), &tags),
            -11.0
        );
        // An R128 gain brings the album to -23 LUFS, so it is at -21.
        assert_eq!(
            tag_gain(&ebu(-23.0, LoudnessNormalizationScope::Album), &tags),
            -2.0
        );
        assert_eq!(
            tag_gain(&ebu(-26.0, LoudnessNormalizationScope::Album), &tags),
            -5.0
        );
    }
}
