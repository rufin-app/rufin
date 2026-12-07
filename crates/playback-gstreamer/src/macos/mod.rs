//! Holding a CoreAudio device for bit-perfect output. Hog mode keeps every other application
//! off it, and Rufin sets the device's rate and bit depth for each stream before osxaudiosink
//! opens it: fed float at the rate the device runs at, osxaudiosink converts nothing.

mod coreaudio;

use gstreamer as gst;
use gstreamer::prelude::*;
use objc2_core_audio::AudioObjectID;
pub(super) use playback::{OutputTuple, SampleFormat};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a playing sink may hold the stream without playing any of it.
const STALL: Duration = Duration::from_secs(3);

/// A device Rufin has to itself: what it takes, sinks on it, and its level.
#[derive(Debug)]
pub(super) struct HeldDevice {
    unique_id: String,
    tuples: Vec<OutputTuple>,
    control: Arc<Control>,
    /// What it ran at when held, put back on release.
    running: coreaudio::Running,
    volume: Option<coreaudio::HardwareVolume>,
}

/// What the device runs at, set as each stream's caps reach a sink on it.
#[derive(Debug)]
struct Control {
    device: AudioObjectID,
    name: String,
    streams: Vec<AudioObjectID>,
    settings: Vec<coreaudio::Setting>,
    /// The tuple of the last stream, and the setting it runs at or why the device doesn't.
    applied: Mutex<Option<(OutputTuple, Result<coreaudio::Setting, String>)>>,
}

/// The CoreAudio device and unique id of an osxaudio output.
fn device(output: &gst::Device) -> Option<(AudioObjectID, String)> {
    output.find_property("device-id")?;
    let device = u32::try_from(output.property::<i32>("device-id")).ok()?;
    let unique_id = output.properties()?.get::<String>("unique-id").ok()?;
    Some((device, unique_id))
}

/// The channels osxaudiosink opens `output` with: the layout the device prefers.
fn layout(output: &gst::Device) -> Option<(u16, Option<u64>)> {
    let caps = output.caps()?;
    let structure = caps
        .iter()
        .find(|structure| structure.name() == "audio/x-raw")?;
    let channels = u16::try_from(structure.get::<i32>("channels").ok()?).ok()?;
    let mask = structure
        .get::<gst::Bitmask>("channel-mask")
        .ok()
        .filter(|_| channels > 2)
        .map(|mask| mask.0);
    Some((channels, mask))
}

/// Whether Rufin can have `output` to itself.
pub(super) fn holdable(output: &gst::Device) -> bool {
    device(output).is_some_and(|(device, _)| {
        coreaudio::hog_settable(device)
            && coreaudio::output_streams(device)
                .and_then(|streams| coreaudio::settings(&streams))
                .is_ok_and(|settings| {
                    settings
                        .iter()
                        .any(|setting| setting.kind.sample_format().is_some())
                })
    })
}

impl HeldDevice {
    /// Takes `output` for Rufin alone and probes it.
    pub(super) fn acquire(output: &gst::Device) -> Result<Self, String> {
        let name = output.display_name().to_string();
        let (device, unique_id) =
            device(output).ok_or_else(|| format!("{name} is not a CoreAudio output"))?;
        let failed = |status: coreaudio::Status| format!("{name}: {status}");
        let streams = coreaudio::output_streams(device).map_err(failed)?;
        let settings = coreaudio::settings(&streams).map_err(failed)?;
        let (channels, channel_mask) =
            layout(output).ok_or_else(|| format!("{name} doesn't say which channels it plays"))?;
        let mut tuples = Vec::<OutputTuple>::new();
        for setting in &settings {
            let Some((format, valid_bits)) = setting.kind.sample_format() else {
                continue;
            };
            let tuple = OutputTuple {
                format,
                valid_bits,
                rate: setting.rate,
                channels,
                channel_mask,
            };
            if !tuples.contains(&tuple) {
                tuples.push(tuple);
            }
        }
        if tuples.is_empty() {
            return Err(format!("{name} takes no format Rufin can send"));
        }
        let running = coreaudio::Running::read(device, &streams).map_err(failed)?;
        // Hog mode before the rate: with another application playing, a device whose rate
        // changed first never started Rufin's stream.
        coreaudio::set_hog(device, true)
            .map_err(|reason| format!("{name} can't be held for Rufin alone: {reason}"))?;
        let volume =
            coreaudio::HardwareVolume::read(device, u32::from(channels)).unwrap_or_else(|status| {
                tracing::warn!(%status, "The held device's volume can't be read");
                None
            });
        tracing::info!(
            device = %name,
            ?tuples,
            ?running,
            has_volume = volume.is_some(),
            "Holding the device"
        );
        Ok(Self {
            unique_id,
            tuples,
            control: Arc::new(Control {
                device,
                name,
                streams,
                settings,
                applied: Mutex::new(None),
            }),
            running,
            volume,
        })
    }
}

impl Control {
    /// Runs the device at what `caps`, a stream's tuple, ask for.
    fn apply(&self, caps: &gst::CapsRef) {
        let applied = self.tuple(caps).map(|(tuple, setting)| {
            let result = setting
                .ok_or_else(|| "it doesn't take that".to_string())
                .and_then(|setting| {
                    coreaudio::run_at(
                        self.device,
                        &self.streams,
                        f64::from(setting.rate),
                        &setting.formats,
                    )
                    .map(|()| setting.clone())
                });
            match &result {
                Ok(setting) => tracing::info!(
                    device = %self.name,
                    ?tuple,
                    kind = ?setting.kind,
                    "The held device runs at the stream's tuple"
                ),
                Err(reason) => tracing::warn!(
                    device = %self.name,
                    ?tuple,
                    %reason,
                    "The held device can't run at the stream's tuple"
                ),
            }
            (tuple, result)
        });
        *super::lock_recover(&self.applied) = applied;
    }

    /// The tuple `caps` carry, and the setting that plays it.
    fn tuple(&self, caps: &gst::CapsRef) -> Option<(OutputTuple, Option<&coreaudio::Setting>)> {
        let structure = caps.structure(0)?;
        let format = structure.get::<&str>("format").ok()?;
        let format = SampleFormat::ALL
            .into_iter()
            .find(|known| known.gst_name() == format)?;
        let rate = u32::try_from(structure.get::<i32>("rate").ok()?).ok()?;
        let channels = u16::try_from(structure.get::<i32>("channels").ok()?).ok()?;
        let setting = self.settings.iter().find(|setting| {
            setting.rate == rate
                && setting
                    .kind
                    .sample_format()
                    .is_some_and(|(taken, _)| taken == format)
        });
        let tuple = OutputTuple {
            format,
            valid_bits: setting
                .and_then(|setting| setting.kind.sample_format())
                .map_or(format.bits(), |(_, bits)| bits),
            rate,
            channels,
            channel_mask: structure
                .get::<gst::Bitmask>("channel-mask")
                .ok()
                .filter(|_| channels > 2)
                .map(|mask| mask.0),
        };
        Some((tuple, setting))
    }
}

impl super::direct::DirectDevice for HeldDevice {
    fn tuples(&self) -> &[OutputTuple] {
        &self.tuples
    }

    fn make_sink(&self, name: &str) -> Result<gst::Element, playback::BackendFailure> {
        let failed =
            |error: gst::glib::BoolError| playback::BackendFailure::from(error.to_string());
        let convert = gst::ElementFactory::make("audioconvert")
            .property_from_str("dithering", "none")
            .property_from_str("noise-shaping", "none")
            .build()
            .map_err(failed)?;
        // CoreAudio takes float from applications; GStreamer's converter makes it exactly.
        let float = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("audio/x-raw")
                    .field("format", "F32LE")
                    .build(),
            )
            .build()
            .map_err(failed)?;
        let sink = gst::ElementFactory::make("osxaudiosink")
            .name(format!("{name}-device"))
            .property("unique-id", &self.unique_id)
            .build()
            .map_err(failed)?;
        let bin = gst::Bin::builder().name(name).build();
        let chain = [&convert, &float, &sink];
        bin.add_many(chain).map_err(failed)?;
        gst::Element::link_many(chain).map_err(failed)?;
        let input = convert.static_pad("sink").expect("converter input");
        bin.add_pad(&gst::GhostPad::with_target(&input).map_err(failed)?)
            .map_err(failed)?;
        // The device takes each stream's rate and depth before the sink opens it for them.
        // A sink outliving the hold sets nothing.
        let control = Arc::downgrade(&self.control);
        input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::EventView::Caps(caps)) = info.event().map(|event| event.view())
                && let Some(control) = control.upgrade()
            {
                control.apply(caps.caps());
            }
            gst::PadProbeReturn::Ok
        });
        watch_start(&sink, self.control.name.clone());
        Ok(bin.upcast())
    }

    /// Whether Rufin still has the device alone, and the rate and depth it runs at.
    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        let control = &self.control;
        let name = &control.name;
        match coreaudio::hog_owner(control.device) {
            Ok(Some(pid)) if pid == coreaudio::own_pid() => {}
            Ok(_) => return Err(format!("{name} is no longer Rufin's alone")),
            Err(status) => {
                return Err(format!(
                    "Rufin can't tell whether it has {name} alone: {status}"
                ));
            }
        }
        let Some((tuple, setting)) = super::lock_recover(&control.applied).clone() else {
            return Ok(None);
        };
        let setting = setting.map_err(|reason| {
            format!(
                "{name} can't play {} Hz in {}: {reason}",
                tuple.rate,
                tuple.format.gst_name()
            )
        })?;
        let running = coreaudio::Running::read(control.device, &control.streams)
            .map_err(|status| format!("Rufin can't read what {name} runs at: {status}"))?;
        if !running.matches(f64::from(setting.rate), &setting.formats) {
            return Err(format!(
                "{name} runs at {} Hz instead of the {} Hz Rufin set",
                running.rate, setting.rate
            ));
        }
        let (format, valid_bits) = running
            .formats
            .first()
            .and_then(coreaudio::Kind::of)
            .and_then(coreaudio::Kind::sample_format)
            .ok_or_else(|| format!("{name} runs in a format Rufin doesn't send"))?;
        Ok(Some(OutputTuple {
            format,
            valid_bits,
            rate: running.rate as u32,
            ..tuple
        }))
    }

    fn set_level(&self, gain: f64, muted: bool) -> bool {
        let Some(volume) = &self.volume else {
            return false;
        };
        if let Err(status) = volume.apply(gain, muted) {
            tracing::warn!(%status, "The held device's volume can't be set");
        }
        volume.can_mute()
    }

    fn has_own_volume(&self) -> bool {
        self.volume.is_some()
    }
}

impl Drop for HeldDevice {
    /// The device gets back its level, then its rate and depth, and only then hog mode, so no
    /// other application plays to it at Rufin's rate.
    fn drop(&mut self) {
        let control = &self.control;
        if let Some(volume) = &self.volume
            && let Err(status) = volume.apply(1.0, false)
        {
            tracing::warn!(%status, "The held device's volume can't be restored");
        }
        if let Err(reason) = coreaudio::run_at(
            control.device,
            &control.streams,
            self.running.rate,
            &self.running.formats,
        ) {
            tracing::warn!(%reason, "The held device's rate and depth can't be restored");
        }
        match coreaudio::set_hog(control.device, false) {
            Ok(()) => tracing::info!(device = %control.name, "Released the held device"),
            Err(reason) => tracing::warn!(%reason, "The held device can't be released"),
        }
    }
}

/// Fails `sink` once it holds samples it doesn't play for a while, instead of hanging: a
/// device can fail to start Rufin's stream, or stop taking it, without a word. Its clock
/// stands still then while the stream waits inside it for room; a sink waiting for more of a
/// stream stands still too, but holds no stream.
fn watch_start(sink: &gst::Element, name: String) {
    let sink = sink.downgrade();
    let watch = move || {
        let mut still: Option<(gst::ClockTime, Instant)> = None;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let Some(sink) = sink.upgrade() else {
                return;
            };
            let Some(clock) = (sink.current_state() == gst::State::Playing)
                .then(|| sink.provide_clock())
                .flatten()
            else {
                still = None;
                continue;
            };
            let now = clock.time();
            match still {
                Some((time, since))
                    if time == now && since.elapsed() >= STALL && holds_stream(&sink) =>
                {
                    gst::element_error!(
                        sink,
                        gst::ResourceError::Write,
                        ("{name} doesn't play what Rufin sends it"),
                        ["The device played nothing in {} s", STALL.as_secs()]
                    );
                    return;
                }
                Some((time, _)) if time == now => {}
                _ => still = Some((now, Instant::now())),
            }
        }
    };
    if let Err(error) = std::thread::Builder::new()
        .name("held-output-watch".into())
        .spawn(watch)
    {
        tracing::warn!(%error, "The held device's start can't be watched");
    }
}

/// Whether the stream waits inside `sink`: an idle probe on the pad pushing into it runs at
/// once while no push is under way, and otherwise once the push returns.
fn holds_stream(sink: &gst::Element) -> bool {
    sink.static_pad("sink")
        .and_then(|pad| pad.peer())
        .is_some_and(|pusher| {
            pusher
                .add_probe(gst::PadProbeType::IDLE, |_, _| gst::PadProbeReturn::Remove)
                .is_some()
        })
}
