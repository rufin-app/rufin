//! Playing bit-perfect to a USB audio output on Android: Rufin drives the device itself, as
//! Android's own mixer resamples and mixes whatever reaches it. RufinService lists each USB
//! audio output, with the descriptor of its connection once Android lets Rufin use it. Holding
//! it takes its audio interfaces from the kernel; Android keeps the output registered without
//! hearing of it, so other sounds meant for it go unheard until Rufin gives it back.

mod quirks;
mod sink;
mod uac;
mod usbfs;

use gstreamer as gst;
use gstreamer::prelude::*;
use playback::{BackendFailure, OutputTuple};
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uac::{Entity, Function, Stream, Version};
use usbfs::UsbFile;

/// Every output the Android device provider lists is a USB audio output Rufin can drive.
pub(super) fn holdable(_: &gst::Device) -> bool {
    true
}

/// The rates Rufin offers from a device's ranges.
const RATES: [u32; 13] = [
    8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000,
    352_800, 384_000,
];

/// Class requests: to an interface or entity, and to an endpoint.
const SET: u8 = 0x21;
const GET: u8 = 0xa1;
const SET_ENDPOINT: u8 = 0x22;
const GET_ENDPOINT: u8 = 0xa2;
/// USB Audio Class 2 requests; Class 1 sets with CUR as well.
const CUR: u8 = 0x01;
const RANGE: u8 = 0x02;
/// USB Audio Class 1 requests.
const GET_CUR: u8 = 0x81;
const GET_MIN: u8 = 0x82;
/// Controls.
const SAMPLING_FREQUENCY: u16 = 0x01;
const CLOCK_SELECTOR: u16 = 0x01;
const MUTE: u16 = 0x01;
const VOLUME: u16 = 0x02;
/// USB Audio Class 3's power domain control, and a basic profile's playback domain.
const POWER_DOMAIN: u16 = 0x02;
const BADD_PLAYBACK_DOMAIN: u8 = 10;

/// A USB output Rufin plays to bit-perfect.
#[derive(Debug)]
pub(super) struct HeldUsb {
    device: Arc<UsbAudio>,
    tuples: Vec<OutputTuple>,
}

/// Why an output couldn't be held: a device whose mode can't change on this phone says so apart.
pub(super) enum AcquireError {
    Failed(String),
    ModeBlocked(String),
}

impl From<String> for AcquireError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<AcquireError> for String {
    fn from(error: AcquireError) -> Self {
        match error {
            AcquireError::Failed(reason) | AcquireError::ModeBlocked(reason) => reason,
        }
    }
}

impl HeldUsb {
    /// Holds the output, in its full mode where `full_mode` asks for it; `ended` runs once it
    /// leaves.
    pub(super) fn acquire(
        output: &gst::Device,
        ended: impl Fn() + Send + Sync + 'static,
        full_mode: bool,
    ) -> Result<Self, AcquireError> {
        let name = output.display_name().to_string();
        let fd = output
            .properties()
            .and_then(|properties| properties.get::<i32>("usb.fd").ok())
            .ok_or_else(|| format!("Android hasn't let Rufin use {name}"))?;
        // RufinService keeps its connection open while the output stays; the hold shares its
        // file, claims and all.
        #[allow(unsafe_code)]
        let fd = unsafe { BorrowedFd::borrow_raw(fd) }
            .try_clone_to_owned()
            .map_err(|error| format!("Couldn't open {name}: {error}"))?;
        let device = UsbAudio::hold(fd, name.clone(), Box::new(ended), full_mode).map_err(|error| {
            if error.get_ref().is_some_and(|error| error.is::<ModeBlocked>()) {
                AcquireError::ModeBlocked(format!(
                    "This phone doesn't let {name} change mode: replug it, and Rufin plays it as Android sets it up"
                ))
            } else {
                AcquireError::Failed(format!("Couldn't hold {name}: {error}"))
            }
        })?;
        let tuples = device.tuples();
        if tuples.is_empty() {
            return Err(format!("{name} offers no format Rufin plays").into());
        }
        tracing::info!(output = name, ?tuples, "Holding the USB output");
        Ok(Self {
            device: Arc::new(device),
            tuples,
        })
    }
}

impl super::direct::DirectDevice for HeldUsb {
    fn tuples(&self) -> &[OutputTuple] {
        &self.tuples
    }

    fn make_sink(&self, name: &str) -> Result<gst::Element, BackendFailure> {
        Ok(sink::UsbSink::new(name, Arc::clone(&self.device)).upcast())
    }

    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        self.device.readback()
    }

    fn full_mode(&self) -> Option<bool> {
        self.device.full_mode
    }

    fn hand_over(&self) {
        self.device.handed_over.store(true, Ordering::Release);
    }

    fn set_level(&self, gain: f64, muted: bool) -> bool {
        self.device.set_level(gain, muted)
    }

    fn has_own_volume(&self) -> bool {
        self.device
            .volume
            .as_ref()
            .is_some_and(|volume| !volume.channels.is_empty())
    }

    /// The longest its descriptors say it takes to lock, at least the default.
    fn lock_delay(&self) -> Duration {
        let device = (self.device.playable.iter())
            .map(|playable| playable.stream.lock_delay_ms)
            .max()
            .unwrap_or(0);
        Duration::from_millis(device.into()).max(Duration::from_millis(sink::LOCK_MS.into()))
    }
}

/// One alternate setting and the rates it plays at.
#[derive(Debug)]
struct Playable {
    stream: Stream,
    rates: Vec<u32>,
}

/// How far Android's media volume turns down what it plays to a USB output, in dB, as the app
/// last read it. The device's own level is its power-on one, often its loudest, so an output
/// Rufin holds starts that far below it: as loud as Android played it.
static MEDIA_LEVEL: AtomicU64 = AtomicU64::new(0);

/// Android's media volume for a USB output, in dB; never above 0.
pub fn set_usb_media_level(db: f64) {
    MEDIA_LEVEL.store(db.min(0.0).to_bits(), Ordering::Relaxed);
}

/// A feature unit's volume, held at the level the device had less Android's media volume then:
/// Rufin's volume scales down from there, and the level and mute go back when Rufin gives the
/// device back.
#[derive(Debug)]
struct Volume {
    unit: u8,
    /// Android's media volume when held, in dB.
    media: f64,
    /// Each channel with a volume control: its number, its level when held, and its lowest,
    /// in 1/256 dB.
    channels: Vec<(u8, i16, i16)>,
    /// The channel with a mute control, and its state when held.
    mute: Option<(u8, bool)>,
}

/// The device as Rufin holds it.
pub(super) struct UsbAudio {
    file: UsbFile,
    name: String,
    quirks: quirks::Quirks,
    high_speed: bool,
    function: Function,
    /// The interfaces Rufin took from their kernel driver, given back with the device.
    claimed: Vec<u8>,
    /// The configuration Android plays the device in, put back with it.
    original: u8,
    /// Whether it plays in its full mode, where it has a basic one beside it.
    full_mode: Option<bool>,
    playable: Vec<Playable>,
    volume: Option<Volume>,
    /// The tuple the sink last set the device to.
    active: Mutex<Option<OutputTuple>>,
    /// Runs once the device leaves.
    ended: std::sync::Once,
    on_end: Box<dyn Fn() + Send + Sync>,
    /// The next hold takes the device on from this one: it doesn't go back to Android.
    handed_over: AtomicBool,
}

impl std::fmt::Debug for UsbAudio {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UsbAudio")
            .field("name", &self.name)
            .field("function", &self.function.configuration)
            .finish_non_exhaustive()
    }
}

impl UsbAudio {
    /// Holds the device in the configuration Android chose, or in its full mode where it has a
    /// basic one beside it and `full_mode` asks for it.
    fn hold(
        fd: OwnedFd,
        name: String,
        on_end: Box<dyn Fn() + Send + Sync>,
        full_mode: bool,
    ) -> io::Result<Self> {
        let file = UsbFile::new(fd);
        let descriptors = file.descriptors()?;
        let vendor = u16::from_le_bytes([descriptors[8], descriptors[9]]);
        let product = u16::from_le_bytes([descriptors[10], descriptors[11]]);
        let high_speed = file.high_speed()?;
        let functions = uac::parse(&descriptors, high_speed);
        let mut configuration = file.configuration()?;
        // Android's kernel takes a device's basic profile (USB Audio Class 3) where it has one,
        // which plays 48 kHz alone; its full mode is a configuration of version 2 or 1.
        let basic = functions
            .iter()
            .find(|function| function.version == Version::Badd)
            .map(|function| function.configuration);
        let full = functions
            .iter()
            .find(|function| function.version == Version::Uac2)
            .or_else(|| {
                functions
                    .iter()
                    .find(|function| function.version == Version::Uac1)
            })
            .map(|function| function.configuration);
        let original = basic.unwrap_or(configuration);
        let wanted = match (basic, full) {
            (Some(basic), Some(full)) => {
                if full_mode {
                    full
                } else {
                    basic
                }
            }
            _ => configuration,
        };
        if wanted != configuration {
            // Leaving the basic profile, its playback power domain wakes first.
            let wake = (basic == Some(configuration))
                .then(|| {
                    functions
                        .iter()
                        .find(|function| function.version == Version::Badd)
                })
                .flatten()
                .map(|function| function.control);
            switch_configuration(&file, &descriptors, configuration, wanted, wake)?;
            tracing::info!(
                output = name,
                from = configuration,
                to = wanted,
                "Set the USB output's configuration"
            );
            configuration = wanted;
        }
        let quirks = quirks::of(vendor, product);
        tracing::debug!(
            output = name,
            id = format!("{vendor:04x}:{product:04x}"),
            configuration,
            high_speed,
            ?quirks,
            ?functions,
            "Read the USB output's descriptors"
        );
        let function = functions
            .into_iter()
            .find(|function| function.configuration == configuration)
            .ok_or_else(|| {
                io::Error::other("Android plays it in a way Rufin doesn't (USB Audio Class 3)")
            })?;
        let mut device = Self {
            file,
            name,
            quirks,
            high_speed,
            function,
            claimed: Vec::new(),
            original,
            full_mode: basic.and(full).map(|full| configuration == full),
            playable: Vec::new(),
            volume: None,
            active: Mutex::new(None),
            ended: std::sync::Once::new(),
            on_end,
            handed_over: AtomicBool::new(false),
        };
        // The audio interfaces alone: the rest, such as a headset's buttons, keep working.
        for interface in audio_interfaces(&device.function) {
            if let Err(error) = device.file.disconnect_claim(interface) {
                // Some kernels never let anyone use the interfaces a later configuration brings.
                if configuration != device.original {
                    let _ = switch_configuration(
                        &device.file,
                        &descriptors,
                        configuration,
                        device.original,
                        None,
                    );
                    device.ended.call_once(|| {});
                    return Err(io::Error::other(ModeBlocked(error)));
                }
                return Err(error);
            }
            device.claimed.push(interface);
        }
        device.playable = device.probe();
        device.volume = if quirks.no_volume {
            None
        } else {
            device.hold_volume()
        };
        tracing::debug!(
            output = device.name,
            playable = ?device.playable,
            volume = ?device.volume,
            "Probed the USB output"
        );
        Ok(device)
    }

    /// Each alternate setting with the rates its clock offers and its endpoint carries.
    fn probe(&self) -> Vec<Playable> {
        self.function
            .streams
            .iter()
            .filter_map(|stream| {
                let offered = match self.function.version {
                    Version::Badd => stream.rates.clone(),
                    Version::Uac1 => match stream.rate_range {
                        Some((low, high)) => in_range(low, high, 1),
                        None => stream.rates.clone(),
                    },
                    // A clock without ranges is left to its readback.
                    Version::Uac2 => self.clock_rates(stream).unwrap_or_else(|error| {
                        tracing::debug!(output = self.name, %error, "Couldn't read the USB output's rates");
                        vec![44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000]
                    }),
                };
                let rates = offered
                    .into_iter()
                    .filter(|rate| fits(stream, *rate, self.packets_per_second(stream)))
                    .collect::<Vec<_>>();
                (!rates.is_empty()).then(|| Playable {
                    stream: stream.clone(),
                    rates,
                })
            })
            .collect()
    }

    pub(super) fn tuples(&self) -> Vec<OutputTuple> {
        let mut tuples = Vec::new();
        for playable in &self.playable {
            for rate in &playable.rates {
                let tuple = OutputTuple {
                    format: playable.stream.format,
                    valid_bits: playable.stream.valid_bits,
                    rate: *rate,
                    channels: playable.stream.channels,
                    channel_mask: playable.stream.channel_mask,
                };
                if !tuples.contains(&tuple) {
                    tuples.push(tuple);
                }
            }
        }
        tuples
    }

    /// Packets per second on the stream's endpoint: every frame at full speed, every 1 to 8
    /// microframes at high speed.
    fn packets_per_second(&self, stream: &Stream) -> u32 {
        match (self.high_speed, stream.endpoint.interval) {
            (false, _) => 1000,
            (true, interval @ 1..=4) => 8000 >> (interval - 1),
            (true, _) => 8000,
        }
    }

    /// The clock source the stream's terminal runs on, through selectors as they are set.
    fn clock(&self, stream: &Stream) -> io::Result<(u8, bool)> {
        let Some(Entity::InputTerminal { clock }) = self.function.entity(stream.terminal) else {
            return Err(io::Error::other("its stream has no clocked terminal"));
        };
        let mut id = *clock;
        for _ in 0..8 {
            match self.function.entity(id) {
                Some(Entity::ClockSource { programmable }) => return Ok((id, *programmable)),
                Some(Entity::ClockMultiplier { source }) => id = *source,
                Some(Entity::ClockSelector { sources }) if sources.len() == 1 => id = sources[0],
                Some(Entity::ClockSelector { sources }) => {
                    let mut selected = [0u8; 1];
                    self.request(GET, CUR, CLOCK_SELECTOR << 8, id, &mut selected)?;
                    id = *sources
                        .get(usize::from(selected[0]).saturating_sub(1))
                        .ok_or_else(|| io::Error::other("its clock selector names no clock"))?;
                }
                _ => break,
            }
        }
        Err(io::Error::other("its stream has no clock source"))
    }

    /// The rates a USB Audio Class 2 clock offers, from its ranges; a clock the device sets
    /// offers only the rate it runs at.
    fn clock_rates(&self, stream: &Stream) -> io::Result<Vec<u32>> {
        let (clock, programmable) = self.clock(stream)?;
        if !programmable {
            let mut value = [0u8; 4];
            self.request(GET, CUR, SAMPLING_FREQUENCY << 8, clock, &mut value)?;
            return Ok(vec![u32::from_le_bytes(value)]);
        }
        let mut count = [0u8; 2];
        self.request(GET, RANGE, SAMPLING_FREQUENCY << 8, clock, &mut count)?;
        let count = usize::from(u16::from_le_bytes(count)).min(64);
        let mut ranges = vec![0u8; 2 + count * 12];
        let read = self.request(GET, RANGE, SAMPLING_FREQUENCY << 8, clock, &mut ranges)?;
        let mut rates = Vec::new();
        for range in ranges[2..read.max(2)].chunks_exact(12) {
            let value = |at: usize| u32::from_le_bytes(range[at..at + 4].try_into().unwrap());
            let (low, high, step) = (value(0), value(4), value(8));
            match (low, high) {
                _ if high < low || low > i32::MAX as u32 => {}
                _ if low == high || step == 0 => rates.push(low),
                _ => rates.extend(in_range(low, high, step)),
            }
        }
        rates.sort_unstable();
        rates.dedup();
        Ok(rates)
    }

    /// Sets the device to play `stream` at `rate`, the way Linux does: the stream idle, then
    /// a USB Audio Class 2 clock's rate, then the stream's setting, where Class 1 takes its
    /// rate. The rate is asked every time: some devices fall back to another while idle.
    fn start(&self, stream: &Stream, rate: u32) -> io::Result<()> {
        self.set_power(true)?;
        self.set_interface(stream.interface, 0)?;
        let after = self.function.version == Version::Uac1 || self.quirks.interface_first;
        if !after {
            self.set_rate(stream, rate)?;
        }
        self.set_interface(stream.interface, stream.alternate)?;
        if after {
            self.set_rate(stream, rate)?;
        }
        if self.quirks.no_rate_readback {
            return Ok(());
        }
        // A wrong rate fails the stream; a device that doesn't say plays on.
        match self.current_rate(stream) {
            Ok(Some(current)) if current != rate && current != 0 => Err(io::Error::other(format!(
                "it runs at {current} Hz instead of {rate} Hz"
            ))),
            result => {
                tracing::debug!(output = self.name, rate, readback = ?result, "Set the USB output's stream");
                Ok(())
            }
        }
    }

    /// Ends the hold for good once the device left: the next stream takes it anew.
    pub(super) fn left(&self, error: &io::Error) -> bool {
        let gone = matches!(error.raw_os_error(), Some(libc::ENODEV | libc::ESHUTDOWN));
        if gone {
            self.ended.call_once(|| (self.on_end)());
        }
        gone
    }

    /// Leaves the stream idle, its power domain resting.
    fn stop(&self, stream: &Stream) {
        let _ = self.file.set_interface(stream.interface, 0);
        if let Err(error) = self.set_power(false) {
            tracing::debug!(output = self.name, %error, "Couldn't rest the USB output");
        }
    }

    /// Wakes a basic profile's playback power domain, or lets it rest, as Linux does around
    /// each stream: a resting device takes the audio and plays nothing.
    fn set_power(&self, on: bool) -> io::Result<()> {
        if self.function.version != Version::Badd {
            return Ok(());
        }
        let from = power_domain(&self.file, self.function.control, on)?;
        self.control_delay();
        tracing::debug!(
            output = self.name,
            from,
            to = u8::from(!on),
            "Set the USB output's power"
        );
        Ok(())
    }

    /// Sets the interface's alternate setting, again a few times while the device protests.
    fn set_interface(&self, interface: u8, alternate: u8) -> io::Result<()> {
        let mut wait = 5;
        loop {
            match self.file.set_interface(interface, alternate) {
                Err(error) if error.raw_os_error() == Some(libc::EPROTO) && wait <= 80 => {
                    std::thread::sleep(Duration::from_millis(wait));
                    wait *= 2;
                }
                result => {
                    if self.quirks.interface_delay {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    return result;
                }
            }
        }
    }

    fn set_rate(&self, stream: &Stream, rate: u32) -> io::Result<()> {
        // A device that swaps the 44.1 kHz and 48 kHz families gets the other's rate.
        let asked = match (self.quirks.partner_rate, rate % 4000 == 0) {
            (false, _) => rate,
            (true, true) => rate / 160 * 147,
            (true, false) => rate / 147 * 160,
        };
        let mut value = asked.to_le_bytes();
        match self.function.version {
            Version::Uac1 if stream.rate_control => {
                self.file.control(
                    SET_ENDPOINT,
                    CUR,
                    SAMPLING_FREQUENCY << 8,
                    u16::from(stream.endpoint.address),
                    &mut value[..3],
                )?;
                self.control_delay();
            }
            // A basic profile runs at 48 kHz alone.
            Version::Uac1 | Version::Badd => {}
            Version::Uac2 => {
                let (clock, programmable) = self.clock(stream)?;
                if programmable {
                    self.request(SET, CUR, SAMPLING_FREQUENCY << 8, clock, &mut value)?;
                }
            }
        }
        Ok(())
    }

    /// The rate the device runs at, where it says.
    fn current_rate(&self, stream: &Stream) -> io::Result<Option<u32>> {
        let mut value = [0u8; 4];
        match self.function.version {
            Version::Uac1 if stream.rate_control => {
                self.file.control(
                    GET_ENDPOINT,
                    GET_CUR,
                    SAMPLING_FREQUENCY << 8,
                    u16::from(stream.endpoint.address),
                    &mut value[..3],
                )?;
                self.control_delay();
            }
            Version::Uac1 | Version::Badd => return Ok(None),
            Version::Uac2 => {
                let (clock, _) = self.clock(stream)?;
                self.request(GET, CUR, SAMPLING_FREQUENCY << 8, clock, &mut value)?;
            }
        }
        let rate = u32::from_le_bytes(value);
        Ok((rate != 0).then_some(rate))
    }

    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        let Some(tuple) = *super::lock_recover(&self.active) else {
            return Ok(None);
        };
        if self.quirks.no_rate_readback {
            return Ok(None);
        }
        let stream = self
            .stream_for(&tuple)
            .ok_or_else(|| format!("{} has no stream for {tuple:?}", self.name))?;
        match self.current_rate(stream) {
            Ok(Some(rate)) if rate == tuple.rate => Ok(Some(tuple)),
            Ok(Some(rate)) => Err(format!(
                "{} runs at {rate} Hz instead of {} Hz",
                self.name, tuple.rate
            )),
            Ok(None) => Ok(None),
            Err(error) => {
                tracing::debug!(output = self.name, %error, "Couldn't read the USB output's rate");
                Ok(None)
            }
        }
    }

    /// The setting that plays `tuple`; of several, the one that keeps time without feedback
    /// and carries the most.
    fn stream_for(&self, tuple: &OutputTuple) -> Option<&Stream> {
        self.playable
            .iter()
            .filter(|playable| {
                playable.stream.format == tuple.format
                    && playable.stream.valid_bits == tuple.valid_bits
                    && playable.stream.channels == tuple.channels
                    && playable.rates.contains(&tuple.rate)
            })
            .map(|playable| &playable.stream)
            .max_by_key(|stream| {
                (
                    stream.endpoint.sync != uac::Sync::Async,
                    stream.endpoint.max_packet,
                )
            })
    }

    /// A request to an entity of the audio control interface.
    fn request(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        entity: u8,
        data: &mut [u8],
    ) -> io::Result<usize> {
        let index = u16::from(entity) << 8 | u16::from(self.function.control);
        let result = self.file.control(request_type, request, value, index, data);
        self.control_delay();
        result
    }

    fn control_delay(&self) {
        if self.quirks.control_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.quirks.control_delay_ms));
        }
    }

    /// A channel's level and its lowest, in 1/256 dB. USB Audio Class 2 reads its ranges in
    /// two steps: some devices refuse a longer request than the ranges they have.
    fn levels(&self, unit: u8, channel: u8) -> io::Result<(i16, i16)> {
        let control = VOLUME << 8 | u16::from(channel);
        let mut current = [0u8; 2];
        let mut lowest = [0u8; 2];
        match self.function.version {
            Version::Uac1 => {
                self.request(GET, GET_CUR, control, unit, &mut current)?;
                self.request(GET, GET_MIN, control, unit, &mut lowest)?;
            }
            Version::Uac2 | Version::Badd => {
                self.request(GET, CUR, control, unit, &mut current)?;
                let mut count = [0u8; 2];
                self.request(GET, RANGE, control, unit, &mut count)?;
                let count = usize::from(u16::from_le_bytes(count)).clamp(1, 16);
                let mut ranges = vec![0u8; 2 + count * 6];
                let read = self.request(GET, RANGE, control, unit, &mut ranges)?;
                let low = ranges[2..read.max(2)]
                    .chunks_exact(6)
                    .map(|range| i16::from_le_bytes([range[0], range[1]]))
                    .min()
                    .ok_or_else(|| io::Error::other("its volume has no range"))?;
                lowest = low.to_le_bytes();
            }
        }
        Ok((i16::from_le_bytes(current), i16::from_le_bytes(lowest)))
    }

    fn hold_volume(&self) -> Option<Volume> {
        let terminal = self.playable.first()?.stream.terminal;
        let (unit, controls) = self.function.feature_unit(terminal)?;
        let channels = controls
            .iter()
            .enumerate()
            .filter(|(_, (_, volume))| *volume)
            .filter_map(|(channel, _)| {
                let channel = channel as u8;
                let (current, lowest) = self
                    .levels(unit, channel)
                    .inspect_err(|error| {
                        tracing::debug!(output = self.name, channel, %error, "Couldn't read the USB output's volume")
                    })
                    .ok()?;
                // A range of small positive steps isn't in decibels, and a channel already
                // at its lowest can't go lower.
                (lowest < 0 && current > lowest).then_some((channel, current, lowest))
            })
            .collect::<Vec<_>>();
        let mute = controls
            .iter()
            .position(|(mute, _)| *mute)
            .and_then(|channel| {
                let mut value = [0u8; 1];
                let request = match self.function.version {
                    Version::Uac1 => GET_CUR,
                    Version::Uac2 | Version::Badd => CUR,
                };
                self.request(GET, request, MUTE << 8 | channel as u16, unit, &mut value)
                    .ok()?;
                Some((channel as u8, value[0] != 0))
            });
        (!channels.is_empty() || mute.is_some()).then_some(Volume {
            unit,
            media: f64::from_bits(MEDIA_LEVEL.load(Ordering::Relaxed)),
            channels,
            mute,
        })
    }

    /// Sets each volume channel `gain` below its held level, and the mute; whether the
    /// device mutes itself.
    fn set_level(&self, gain: f64, muted: bool) -> bool {
        let Some(volume) = &self.volume else {
            return false;
        };
        let offset = if gain > 0.0 {
            ((20.0 * gain.min(1.0).log10() + volume.media) * 256.0).floor()
        } else {
            f64::NEG_INFINITY
        };
        for (channel, held, lowest) in &volume.channels {
            let level = (f64::from(*held) + offset).max(f64::from(*lowest)) as i16;
            self.set_volume(volume.unit, *channel, level);
        }
        match volume.mute {
            Some((channel, _)) => {
                self.set_mute(volume.unit, channel, muted);
                true
            }
            None => false,
        }
    }

    fn set_volume(&self, unit: u8, channel: u8, level: i16) {
        let mut value = level.to_le_bytes();
        if let Err(error) =
            self.request(SET, CUR, VOLUME << 8 | u16::from(channel), unit, &mut value)
        {
            tracing::debug!(output = self.name, channel, %error, "Couldn't set the USB output's volume");
        }
    }

    fn set_mute(&self, unit: u8, channel: u8, muted: bool) {
        let mut value = [u8::from(muted)];
        if let Err(error) = self.request(SET, CUR, MUTE << 8 | u16::from(channel), unit, &mut value)
        {
            tracing::debug!(output = self.name, channel, %error, "Couldn't set the USB output's mute");
        }
    }
}

/// The audio control interface and each streaming interface, once each.
fn audio_interfaces(function: &Function) -> Vec<u8> {
    let mut interfaces = vec![function.control];
    for stream in &function.streams {
        if !interfaces.contains(&stream.interface) {
            interfaces.push(stream.interface);
        }
    }
    interfaces
}

/// The rates Rufin offers within a range, at its steps.
fn in_range(low: u32, high: u32, step: u32) -> Vec<u32> {
    RATES
        .into_iter()
        .filter(|rate| (low..=high).contains(rate) && (rate - low) % step.max(1) == 0)
        .collect()
}

/// The bytes of one frame of `stream`.
fn frame_bytes(stream: &Stream) -> u32 {
    let sample = match stream.format {
        playback::SampleFormat::S16 => 2,
        playback::SampleFormat::S24Packed => 3,
        playback::SampleFormat::S24 | playback::SampleFormat::S32 => 4,
    };
    u32::from(stream.channels) * sample
}

/// Whether the endpoint carries `rate`: a packet takes its share of frames rounded up, and
/// one more where the device's feedback may ask for it.
fn fits(stream: &Stream, rate: u32, packets_per_second: u32) -> bool {
    let frames =
        rate.div_ceil(packets_per_second) + u32::from(stream.endpoint.sync == uac::Sync::Async);
    frames * frame_bytes(stream) <= stream.endpoint.max_packet
}

/// The kernel left the interfaces a configuration switch brought unusable: only replugging the
/// device brings it back.
#[derive(Debug)]
pub(super) struct ModeBlocked(io::Error);

impl std::fmt::Display for ModeBlocked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "its new configuration can't be used: {}", self.0)
    }
}

impl std::error::Error for ModeBlocked {}

/// Sets the device's configuration: no driver may have any interface of the current one, and
/// the kernel binds its drivers to the new one's at once. `wake` is the control interface of a
/// basic profile being left: the device keeps its playback power domain's state across the
/// switch, and a full mode entered from a resting domain plays nothing, while Android rests it
/// soon after each stream of its own.
fn switch_configuration(
    file: &UsbFile,
    descriptors: &[u8],
    from: u8,
    to: u8,
    wake: Option<u8>,
) -> io::Result<()> {
    for interface in uac::interfaces(descriptors, from) {
        let _ = file.release(interface);
        file.disconnect_driver(interface)?;
    }
    if let Some(control) = wake {
        match power_domain(file, control, true) {
            Ok(from) => tracing::debug!(from, "Woke the USB output's playback"),
            Err(error) => tracing::debug!(%error, "Couldn't wake the USB output's playback"),
        }
        // A claimed interface keeps the configuration as it is.
        let _ = file.release(control);
    }
    file.set_configuration(to)
}

/// Wakes a basic profile's playback power domain, or lets it rest, through its control
/// interface; the state it had.
fn power_domain(file: &UsbFile, control: u8, on: bool) -> io::Result<u8> {
    let index = u16::from(BADD_PLAYBACK_DOMAIN) << 8 | u16::from(control);
    let mut current = [0u8; 1];
    file.control(GET, CUR, POWER_DOMAIN << 8, index, &mut current)?;
    let state = u8::from(!on);
    if current[0] != state {
        file.control(SET, CUR, POWER_DOMAIN << 8, index, &mut [state])?;
        if on {
            // The profile's recovery times from D1 and from D2.
            let wait = if current[0] >= 2 { 300 } else { 30 };
            std::thread::sleep(Duration::from_millis(wait));
        }
    }
    Ok(current[0])
}

impl Drop for UsbAudio {
    /// Gives the device back as Android had it: the level and mute, the streaming interfaces
    /// idle, and the audio interfaces back to their kernel driver. The control interface's
    /// driver takes the streaming ones itself.
    fn drop(&mut self) {
        // A device that left comes back to Android's driver as it connects again.
        if self.ended.is_completed() {
            return;
        }
        if let Some(volume) = &self.volume {
            for (channel, held, _) in &volume.channels {
                self.set_volume(volume.unit, *channel, *held);
            }
            if let Some((channel, muted)) = volume.mute {
                self.set_mute(volume.unit, channel, muted);
            }
        }
        for stream in &self.function.streams {
            if self.claimed.contains(&stream.interface) {
                let _ = self.file.set_interface(stream.interface, 0);
            }
        }
        for interface in &self.claimed {
            let _ = self.file.release(*interface);
        }
        // The next hold sets the configuration it plays in at once: Android never sees the
        // device in between.
        if self.handed_over.load(Ordering::Acquire) {
            tracing::info!(output = self.name, "Handed the USB output on");
            return;
        }
        // Android's configuration comes back; its drivers bind to it themselves.
        let result = if self.function.configuration != self.original {
            self.file.descriptors().and_then(|descriptors| {
                switch_configuration(
                    &self.file,
                    &descriptors,
                    self.function.configuration,
                    self.original,
                    None,
                )
            })
        } else {
            self.claimed.iter().try_for_each(|interface| {
                match self.file.connect_driver(*interface) {
                    Err(error) if error.raw_os_error() == Some(libc::EBUSY) => Ok(()),
                    result => result,
                }
            })
        };
        match result {
            Ok(()) => tracing::info!(output = self.name, "Gave the USB output back to Android"),
            Err(error) => {
                tracing::warn!(output = self.name, %error, "Couldn't give the USB output back to Android")
            }
        }
    }
}
