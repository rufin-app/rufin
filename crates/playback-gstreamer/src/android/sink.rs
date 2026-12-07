//! The sink of a held USB output. A thread keeps the device's isochronous endpoint fed with
//! packets the size its clock asks for, carrying each stream's samples as they are, and
//! silence when none wait, so the device stays locked through gaps and pauses.

use super::uac::{Endpoint, Stream, Sync};
use super::usbfs::{IsoUrb, URB_PACKETS, is_urb};
use super::{UsbAudio, frame_bytes};
use gstreamer as gst;
use gstreamer::glib;
use gstreamer::subclass::prelude::*;
use gstreamer_audio as audio;
use gstreamer_audio::subclass::prelude::*;
use playback::{OutputTuple, SampleFormat};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Transfers queued at once, each this long: enough to ride out a busy moment, little enough
/// that a pause silences the device soon.
const URBS: usize = 8;
const URB_MS: u32 = 4;
const FEEDBACK_URBS: usize = 4;
/// Audio waiting for the thread, at most.
const QUEUE_MS: u32 = 40;
/// Silence when the stream starts again after silence alone, at least: the time devices take
/// to lock to a stream. A session's start waits in the pipeline instead.
pub(super) const LOCK_MS: u32 = 50;
/// Silence alone this long stops the stream; audio starts it again.
const IDLE: Duration = Duration::from_secs(10);
/// Transfers failing whole in a row before the output counts as lost.
const FAILURES: u32 = 50;

glib::wrapper! {
    pub(super) struct UsbSink(ObjectSubclass<imp::UsbSink>)
        @extends audio::AudioSink, audio::AudioBaseSink, audio::gst_base::BaseSink, gst::Element, gst::Object;
}

impl UsbSink {
    pub(super) fn new(name: &str, device: Arc<UsbAudio>) -> Self {
        let sink = glib::Object::builder::<Self>()
            .property("name", name)
            .build();
        let _ = sink.imp().device.set(Arc::downgrade(&device));
        sink
    }
}

/// How many frames the next packet carries.
#[derive(Clone, Debug)]
enum Schedule {
    /// The rate divided among the packets exactly: synchronous and adaptive endpoints.
    Exact { rate: u32, packets: u32, carry: u32 },
    /// The device's feedback, in frames per packet as 16.16 fixed point.
    Feedback { frames: u64, carry: u64 },
}

impl Schedule {
    fn next(&mut self) -> u32 {
        match self {
            Self::Exact {
                rate,
                packets,
                carry,
            } => {
                *carry += *rate;
                let frames = *carry / *packets;
                *carry %= *packets;
                frames
            }
            Self::Feedback { frames, carry } => {
                *carry += *frames;
                let whole = *carry >> 16;
                *carry &= 0xffff;
                whole as u32
            }
        }
    }
}

/// Reads an asynchronous device's feedback as 16.16 frames per data packet. Full speed
/// reports 10.14 frames per frame and high speed 16.16 per microframe, but devices use other
/// scales too: the first value fixes the scale against the nominal rate, as Linux does, and
/// values far from it are misreads, not the device's clock.
#[derive(Debug)]
struct FeedbackReader {
    nominal: u64,
    shift: Option<i32>,
    rejected: u32,
}

impl FeedbackReader {
    fn new(nominal: u64) -> Self {
        Self {
            nominal,
            shift: None,
            rejected: 0,
        }
    }

    fn read(&mut self, packet: &[u8]) -> Option<u64> {
        let raw = match packet.len() {
            3 => u64::from(u32::from_le_bytes([packet[0], packet[1], packet[2], 0])),
            4.. => u64::from(u32::from_le_bytes(packet[..4].try_into().ok()?)),
            _ => return None,
        };
        if raw == 0 {
            return None;
        }
        let scaled = |shift: i32| {
            if shift >= 0 {
                raw << shift
            } else {
                raw >> -shift
            }
        };
        let nominal = self.nominal;
        let shift = match self.shift {
            Some(shift) => shift,
            None => {
                let shift = (-8..=8)
                    .filter(|shift| (nominal * 3 / 4..=nominal * 3 / 2).contains(&scaled(*shift)))
                    .min_by_key(|shift| scaled(*shift).abs_diff(nominal))?;
                *self.shift.insert(shift)
            }
        };
        let value = scaled(shift);
        if value.abs_diff(nominal) <= nominal / 50 {
            self.rejected = 0;
            return Some(value);
        }
        // Many misreads in a row: the scale was wrong.
        self.rejected += 1;
        if self.rejected >= 16 {
            self.shift = None;
            self.rejected = 0;
        }
        None
    }
}

/// What the stream did, for the debug log.
#[derive(Debug, Default)]
struct Counts {
    transfers: u64,
    audio_frames: u64,
    packet_errors: u64,
    /// Audio ran out while it flowed, and silence filled in.
    underruns: u64,
    /// The stream stopped after silence alone and started again.
    restarts: u64,
    feedback_low: Option<u64>,
    feedback_high: Option<u64>,
    /// The loudest sample sent, as a fraction of full scale: silence from Rufin shows as 0.
    peak: f64,
}

/// What a stream sent since its last report, which comes every few seconds while it runs: it
/// places silence that starts within a track, and tells Rufin's silence from the device's.
#[derive(Debug)]
struct Report {
    since: Instant,
    transfers: u64,
    audio_frames: u64,
    underruns: u64,
    peak: f64,
}

impl Report {
    const EVERY: Duration = Duration::from_secs(5);

    fn new() -> Self {
        Self {
            since: Instant::now(),
            transfers: 0,
            audio_frames: 0,
            underruns: 0,
            peak: 0.0,
        }
    }
}

/// The loudest sample in `data` of `format`, as a fraction of full scale.
fn loudest(data: &[u8], format: SampleFormat) -> f64 {
    let (bytes, scale) = match format {
        SampleFormat::S16 => (2, f64::from(i16::MAX)),
        SampleFormat::S24Packed => (3, f64::from(1 << 23)),
        SampleFormat::S24 => (4, f64::from(1 << 23)),
        SampleFormat::S32 => (4, f64::from(i32::MAX)),
    };
    data.chunks_exact(bytes)
        .map(|sample| {
            let value = match format {
                SampleFormat::S16 => i32::from(i16::from_le_bytes([sample[0], sample[1]])),
                // Sign-extended from 24 bits, packed or in 32.
                SampleFormat::S24Packed | SampleFormat::S24 => {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
                }
                SampleFormat::S32 => {
                    i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]])
                }
            };
            f64::from(value.unsigned_abs()) / scale
        })
        .fold(0.0, f64::max)
}

/// A level in decibels below full scale, or silence.
fn dbfs(level: f64) -> String {
    if level > 0.0 {
        format!("{:.1} dBFS", 20.0 * level.log10())
    } else {
        "silence".to_owned()
    }
}

/// What the sink and its thread share.
#[derive(Debug, Default)]
struct Queue {
    audio: VecDeque<u8>,
    /// Frames in queued transfers, silence too: the device plays them before what waits.
    in_flight: u32,
    /// The pipeline paused: what waits stays for when it plays again.
    paused: bool,
    /// The sink dropped what waited: running out next isn't an underrun.
    flushed: bool,
    error: Option<String>,
    stop: bool,
}

#[derive(Debug, Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Debug)]
struct Feedback {
    endpoint: Endpoint,
    urbs: Vec<Box<IsoUrb>>,
    queued: usize,
    reader: FeedbackReader,
}

/// The thread that feeds the endpoint.
struct Streamer {
    device: Arc<UsbAudio>,
    shared: Arc<Shared>,
    tuple: OutputTuple,
    endpoint: Endpoint,
    frame: usize,
    packets_per_urb: usize,
    schedule: Schedule,
    urbs: Vec<Box<IsoUrb>>,
    /// Data transfers the kernel holds.
    queued: Vec<usize>,
    feedback: Option<Feedback>,
    lock_frames: u32,
    silence_left: u32,
    running: bool,
    flowing: bool,
    idle_since: Option<Instant>,
    failures: u32,
    counts: Counts,
    report: Report,
}

impl Streamer {
    fn new(
        device: Arc<UsbAudio>,
        shared: Arc<Shared>,
        stream: &Stream,
        tuple: OutputTuple,
    ) -> Self {
        let packets_per_second = device.packets_per_second(stream);
        let packets_per_urb = ((packets_per_second * URB_MS / 1000) as usize).clamp(1, URB_PACKETS);
        let nominal = (u64::from(tuple.rate) << 16) / u64::from(packets_per_second);
        let feedback = stream
            .feedback
            .filter(|_| stream.endpoint.sync == Sync::Async)
            .map(|endpoint| Feedback {
                endpoint,
                urbs: (0..FEEDBACK_URBS)
                    .map(|_| IsoUrb::new(endpoint.address, endpoint.max_packet as usize))
                    .collect(),
                queued: 0,
                reader: FeedbackReader::new(nominal),
            });
        let schedule = if feedback.is_some() {
            Schedule::Feedback {
                frames: nominal,
                carry: 0,
            }
        } else {
            Schedule::Exact {
                rate: tuple.rate,
                packets: packets_per_second,
                carry: 0,
            }
        };
        let lock_frames = stream.lock_delay_ms.max(LOCK_MS) * tuple.rate / 1000;
        let bytes = stream.endpoint.max_packet as usize * packets_per_urb;
        Self {
            shared,
            tuple,
            endpoint: stream.endpoint,
            frame: frame_bytes(stream) as usize,
            packets_per_urb,
            schedule,
            urbs: (0..URBS)
                .map(|_| IsoUrb::new(stream.endpoint.address, bytes))
                .collect(),
            queued: Vec::new(),
            feedback,
            lock_frames,
            silence_left: 0,
            running: true,
            flowing: false,
            idle_since: None,
            failures: 0,
            counts: Counts::default(),
            report: Report::new(),
            device,
        }
    }

    /// Says what the stream sent since the last report, every few seconds while it runs.
    fn report(&mut self) {
        if self.report.since.elapsed() < Report::EVERY {
            return;
        }
        tracing::debug!(
            output = self.device.name,
            rate = self.tuple.rate,
            transfers = self.report.transfers,
            audio_frames = self.report.audio_frames,
            underruns = self.report.underruns,
            loudest = dbfs(self.report.peak),
            "The USB output's stream plays"
        );
        self.report = Report::new();
    }

    fn run(mut self) {
        // Audio threads run ahead of the rest, as Android's own do.
        #[allow(unsafe_code)]
        if unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, -19) } != 0 {
            tracing::debug!(error = %std::io::Error::last_os_error(), "Couldn't raise the USB output thread's priority");
        }
        let result = self.serve();
        self.stop();
        tracing::debug!(
            output = self.device.name,
            tuple = ?self.tuple,
            counts = ?self.counts,
            result = ?result,
            "Stopped the USB output's stream"
        );
        let mut queue = crate::lock_recover(&self.shared.queue);
        queue.in_flight = 0;
        if let Err(error) = result {
            queue.error = Some(error);
        }
        self.shared.changed.notify_all();
    }

    /// The error's text; a device that left ends the hold.
    fn fail(&self, error: std::io::Error) -> String {
        self.device.left(&error);
        error.to_string()
    }

    fn serve(&mut self) -> Result<(), String> {
        loop {
            self.reap()?;
            {
                let queue = crate::lock_recover(&self.shared.queue);
                if queue.stop {
                    return Ok(());
                }
                if !queue.audio.is_empty() {
                    self.idle_since = None;
                    if !self.running {
                        self.running = true;
                        self.silence_left = self.lock_frames;
                        self.counts.restarts += 1;
                    }
                } else if self.running && queue.in_flight == 0 {
                    let since = *self.idle_since.get_or_insert_with(Instant::now);
                    self.running = since.elapsed() < IDLE;
                }
            }
            while self.running && self.submit()? {}
            self.report();
            if let Err(error) = self.device.file.wait(if self.running { 100 } else { 50 }) {
                return Err(self.fail(error));
            }
        }
    }

    /// Takes in completed transfers; an error once the device left or stopped taking them.
    fn reap(&mut self) -> Result<(), String> {
        loop {
            let address = match self.device.file.reap() {
                Ok(Some(address)) => address,
                Ok(None) => break,
                Err(error) => return Err(self.fail(error)),
            };
            if let Some(position) = self
                .queued
                .iter()
                .position(|index| is_urb(&self.urbs[*index], address))
            {
                let urb = &self.urbs[self.queued.swap_remove(position)];
                let (frames, errors, status) = (urb.frames, urb.error_count(), urb.status());
                crate::lock_recover(&self.shared.queue).in_flight -= frames;
                if let Err(error) = gone(status) {
                    return Err(self.fail(error));
                }
                self.counts.packet_errors += errors.max(0) as u64;
                if status != 0 || errors >= self.packets_per_urb as i32 {
                    self.failures += 1;
                    if self.failures >= FAILURES {
                        return Err(format!("The USB output stopped taking audio ({status})"));
                    }
                } else {
                    self.failures = 0;
                }
                continue;
            }
            let Some(feedback) = self.feedback.as_mut() else {
                continue;
            };
            let Some(index) = feedback.urbs.iter().position(|urb| is_urb(urb, address)) else {
                continue;
            };
            feedback.queued -= 1;
            if let Err(error) = gone(feedback.urbs[index].status()) {
                self.device.left(&error);
                return Err(error.to_string());
            }
            let values = feedback.urbs[index]
                .completed()
                .filter(|(packet, _)| packet.status == 0)
                .map(|(_, data)| data.to_vec())
                .collect::<Vec<_>>();
            for data in values {
                let Some(value) = feedback.reader.read(&data) else {
                    continue;
                };
                if let Schedule::Feedback { frames, .. } = &mut self.schedule {
                    *frames = value;
                }
                let counts = &mut self.counts;
                counts.feedback_low = Some(counts.feedback_low.map_or(value, |low| low.min(value)));
                counts.feedback_high =
                    Some(counts.feedback_high.map_or(value, |high| high.max(value)));
            }
            // Feedback keeps coming while the stream runs.
            if self.running {
                let urb = &mut feedback.urbs[index];
                urb.prepare(&[feedback.endpoint.max_packet]);
                if let Err(error) = self.device.file.submit(urb) {
                    self.device.left(&error);
                    return Err(error.to_string());
                }
                feedback.queued += 1;
            }
        }
        Ok(())
    }

    /// Queues the next transfer when one is free: silence first after a start, then the
    /// audio that waits, then silence for the rest; whether it did.
    fn submit(&mut self) -> Result<bool, String> {
        let Some(index) = (0..self.urbs.len()).find(|index| !self.queued.contains(index)) else {
            return Ok(false);
        };
        if let Some(feedback) = self.feedback.as_mut()
            && feedback.queued == 0
        {
            for urb in &mut feedback.urbs {
                urb.prepare(&[feedback.endpoint.max_packet]);
                if let Err(error) = self.device.file.submit(urb) {
                    self.device.left(&error);
                    return Err(error.to_string());
                }
                feedback.queued += 1;
            }
        }
        let most = self.endpoint.max_packet as usize / self.frame;
        let frame = self.frame as u32;
        let lengths = (0..self.packets_per_urb)
            .map(|_| (self.schedule.next() as usize).min(most) as u32 * frame)
            .collect::<Vec<_>>();
        let urb = &mut self.urbs[index];
        let data = urb.prepare(&lengths);
        let total = data.len();
        let silence = (self.silence_left as usize * self.frame).min(total);
        data[..silence].fill(0);
        self.silence_left -= (silence / self.frame) as u32;
        let mut queue = crate::lock_recover(&self.shared.queue);
        if std::mem::take(&mut queue.flushed) || queue.paused {
            self.flowing = false;
        }
        let waiting = if queue.paused { 0 } else { queue.audio.len() };
        let audio = waiting.min(total - silence) / self.frame * self.frame;
        for (target, sample) in data[silence..silence + audio]
            .iter_mut()
            .zip(queue.audio.drain(..audio))
        {
            *target = sample;
        }
        data[silence + audio..].fill(0);
        let peak = loudest(&data[silence..silence + audio], self.tuple.format);
        self.counts.peak = self.counts.peak.max(peak);
        self.report.peak = self.report.peak.max(peak);
        if silence + audio < total && self.silence_left == 0 {
            if self.flowing {
                self.counts.underruns += 1;
                self.report.underruns += 1;
            }
            self.flowing = false;
        } else if audio > 0 {
            self.flowing = true;
        }
        urb.frames = (total / self.frame) as u32;
        queue.in_flight += urb.frames;
        drop(queue);
        self.shared.changed.notify_all();
        if let Err(error) = self.device.file.submit(urb) {
            return Err(self.fail(error));
        }
        self.queued.push(index);
        self.counts.transfers += 1;
        self.counts.audio_frames += (audio / self.frame) as u64;
        self.report.transfers += 1;
        self.report.audio_frames += (audio / self.frame) as u64;
        Ok(true)
    }

    /// Cancels every queued transfer and waits for them to come back.
    fn stop(&mut self) {
        for index in &self.queued {
            self.device.file.discard(&mut self.urbs[*index]);
        }
        if let Some(feedback) = self.feedback.as_mut() {
            for urb in &mut feedback.urbs {
                self.device.file.discard(urb);
            }
        }
        self.running = false;
        for _ in 0..100 {
            let feedback = self.feedback.as_ref().map_or(0, |feedback| feedback.queued);
            if self.queued.is_empty() && feedback == 0 {
                break;
            }
            if self.reap().is_err() || self.device.file.wait(10).is_err() {
                break;
            }
        }
    }
}

/// An error for a transfer that completed because the device left.
fn gone(status: i32) -> std::io::Result<()> {
    if status == -libc::ENODEV || status == -libc::ESHUTDOWN {
        Err(std::io::Error::from_raw_os_error(-status))
    } else {
        Ok(())
    }
}

fn sample_format(format: audio::AudioFormat) -> Option<SampleFormat> {
    match format {
        audio::AudioFormat::S16le => Some(SampleFormat::S16),
        audio::AudioFormat::S24le => Some(SampleFormat::S24Packed),
        audio::AudioFormat::S32le => Some(SampleFormat::S32),
        _ => None,
    }
}

/// A started stream: its thread and what the sink hands it.
struct Running {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
    stream: Stream,
    frame: usize,
    capacity: usize,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub(in crate::android) struct UsbSink {
        /// The hold the sink plays to; its streaming thread keeps it while it runs. GStreamer
        /// keeps a sink it no longer plays to for a while, which must not keep the hold: the
        /// device goes back to Android as Rufin lets go, before another hold takes it.
        pub(super) device: OnceLock<std::sync::Weak<UsbAudio>>,
        running: Mutex<Option<Running>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for UsbSink {
        const NAME: &'static str = "RufinUsbAudioSink";
        type Type = super::UsbSink;
        type ParentType = audio::AudioSink;

        /// Pausing keeps what waits, which these AudioSink hooks missing from the Rust trait
        /// allow; without them a pause drops it.
        #[allow(unsafe_code)]
        fn class_init(class: &mut Self::Class) {
            let class = (class as *mut Self::Class).cast::<audio::ffi::GstAudioSinkClass>();
            unsafe {
                (*class).pause = Some(super::pause);
                (*class).resume = Some(super::resume);
            }
        }
    }

    impl ObjectImpl for UsbSink {}
    impl GstObjectImpl for UsbSink {}

    impl ElementImpl for UsbSink {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static DATA: OnceLock<gst::subclass::ElementMetadata> = OnceLock::new();
            Some(DATA.get_or_init(|| {
                gst::subclass::ElementMetadata::new(
                    "USB audio output",
                    "Sink/Audio",
                    "Plays to a USB audio device Rufin holds",
                    "Rufin contributors",
                )
            }))
        }

        fn pad_templates() -> &'static [gst::PadTemplate] {
            static PADS: OnceLock<Vec<gst::PadTemplate>> = OnceLock::new();
            PADS.get_or_init(|| {
                let caps = audio::AudioCapsBuilder::new_interleaved()
                    .format_list([
                        audio::AudioFormat::S16le,
                        audio::AudioFormat::S24le,
                        audio::AudioFormat::S32le,
                    ])
                    .build();
                vec![
                    gst::PadTemplate::new(
                        "sink",
                        gst::PadDirection::Sink,
                        gst::PadPresence::Always,
                        &caps,
                    )
                    .unwrap(),
                ]
            })
        }
    }

    impl BaseSinkImpl for UsbSink {
        /// Exactly the tuples the device plays.
        fn caps(&self, filter: Option<&gst::Caps>) -> Option<gst::Caps> {
            let caps = self.device().map_or_else(gst::Caps::new_empty, |device| {
                device
                    .tuples()
                    .iter()
                    .map(crate::direct::tuple_caps)
                    .collect::<gst::Caps>()
            });
            Some(match filter {
                Some(filter) => filter.intersect_with_mode(&caps, gst::CapsIntersectMode::First),
                None => caps,
            })
        }
    }

    impl AudioBaseSinkImpl for UsbSink {}

    impl AudioSinkImpl for UsbSink {
        fn prepare(&self, spec: &mut audio::AudioRingBufferSpec) -> Result<(), gst::LoggableError> {
            let device = self.device().ok_or_else(|| {
                gst::loggable_error!(gst::CAT_RUST, "Rufin let go of the USB output")
            })?;
            let info = spec.audio_info();
            let tuple = sample_format(info.format())
                .and_then(|format| {
                    device.tuples().into_iter().find(|tuple| {
                        tuple.format == format
                            && tuple.rate == info.rate()
                            && u32::from(tuple.channels) == info.channels()
                    })
                })
                .ok_or_else(|| {
                    gst::loggable_error!(gst::CAT_RUST, "The USB output doesn't play {info:?}")
                })?;
            let stream = device
                .stream_for(&tuple)
                .ok_or_else(|| {
                    gst::loggable_error!(
                        gst::CAT_RUST,
                        "The USB output has no stream for {tuple:?}"
                    )
                })?
                .clone();
            if let Err(error) = device.start(&stream, tuple.rate) {
                device.left(&error);
                device.stop(&stream);
                return Err(gst::loggable_error!(
                    gst::CAT_RUST,
                    "Couldn't start the USB output: {error}"
                ));
            }
            *crate::lock_recover(&device.active) = Some(tuple);
            let shared = Arc::new(Shared::default());
            let streamer = Streamer::new(Arc::clone(&device), Arc::clone(&shared), &stream, tuple);
            let frame = streamer.frame;
            let thread = std::thread::Builder::new()
                .name("usb-audio".into())
                .spawn(move || streamer.run())
                .map_err(|error| gst::loggable_error!(gst::CAT_RUST, "{error}"))?;
            *crate::lock_recover(&self.running) = Some(Running {
                shared,
                thread,
                stream,
                frame,
                capacity: (tuple.rate * QUEUE_MS / 1000) as usize * frame,
            });
            Ok(())
        }

        fn unprepare(&self) -> Result<(), gst::LoggableError> {
            // Taken before the thread ends, which keeps the hold while it runs.
            let device = self.device();
            if let Some(running) = crate::lock_recover(&self.running).take() {
                crate::lock_recover(&running.shared.queue).stop = true;
                running.shared.changed.notify_all();
                let _ = running.thread.join();
                if let Some(device) = &device {
                    device.stop(&running.stream);
                }
            }
            if let Some(device) = &device {
                *crate::lock_recover(&device.active) = None;
            }
            Ok(())
        }

        fn write(&self, data: &[u8]) -> Result<i32, gst::LoggableError> {
            let (shared, capacity) = {
                let running = crate::lock_recover(&self.running);
                let running = running.as_ref().ok_or_else(|| {
                    gst::loggable_error!(gst::CAT_RUST, "The USB output isn't started")
                })?;
                (Arc::clone(&running.shared), running.capacity)
            };
            let mut queue = crate::lock_recover(&shared.queue);
            loop {
                if let Some(error) = queue.error.clone() {
                    gst::element_error!(
                        self.obj(),
                        gst::ResourceError::Write,
                        ("Could not play this track"),
                        ["{error}"]
                    );
                    return Err(gst::loggable_error!(gst::CAT_RUST, "{error}"));
                }
                if queue.stop {
                    return Ok(0);
                }
                // Paused, the thread takes nothing: the write returns so the pipeline can pause.
                if queue.paused
                    || queue.audio.is_empty()
                    || queue.audio.len() + data.len() <= capacity
                {
                    queue.audio.extend(data);
                    return Ok(data.len() as i32);
                }
                queue = shared
                    .changed
                    .wait_timeout(queue, Duration::from_millis(200))
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0;
            }
        }

        fn delay(&self) -> u32 {
            let running = crate::lock_recover(&self.running);
            let Some(running) = running.as_ref() else {
                return 0;
            };
            let queue = crate::lock_recover(&running.shared.queue);
            (queue.audio.len() / running.frame) as u32 + queue.in_flight
        }

        /// Drops what waits; the device plays silence until audio comes again.
        fn reset(&self) {
            if let Some(running) = crate::lock_recover(&self.running).as_ref() {
                let mut queue = crate::lock_recover(&running.shared.queue);
                queue.audio.clear();
                queue.flushed = true;
                running.shared.changed.notify_all();
            }
        }
    }

    impl UsbSink {
        pub(super) fn set_paused(&self, paused: bool) {
            if let Some(running) = crate::lock_recover(&self.running).as_ref() {
                crate::lock_recover(&running.shared.queue).paused = paused;
                running.shared.changed.notify_all();
            }
        }

        fn device(&self) -> Option<Arc<UsbAudio>> {
            self.device.get()?.upgrade()
        }
    }
}

#[allow(unsafe_code)]
unsafe extern "C" fn pause(sink: *mut audio::ffi::GstAudioSink) {
    let instance = unsafe { &*sink.cast::<<imp::UsbSink as ObjectSubclass>::Instance>() };
    instance.imp().set_paused(true);
}

#[allow(unsafe_code)]
unsafe extern "C" fn resume(sink: *mut audio::ffi::GstAudioSink) {
    let instance = unsafe { &*sink.cast::<<imp::UsbSink as ObjectSubclass>::Instance>() };
    instance.imp().set_paused(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divides_a_rate_among_packets_exactly() {
        let mut schedule = Schedule::Exact {
            rate: 44_100,
            packets: 1000,
            carry: 0,
        };
        let frames = (0..10).map(|_| schedule.next()).collect::<Vec<_>>();
        assert_eq!(frames.iter().sum::<u32>(), 441);
        assert_eq!(frames.iter().filter(|frames| **frames == 45).count(), 1);
        assert!(frames.iter().all(|frames| (44..=45).contains(frames)));
    }

    #[test]
    fn reads_feedback_at_each_speed_and_scale() {
        // Full speed, 44.1 kHz: 10.14 frames per frame in three bytes.
        let nominal = (44_100u64 << 16) / 1000;
        let mut reader = FeedbackReader::new(nominal);
        let value = reader.read(&722_534u32.to_le_bytes()[..3]).unwrap();
        assert!(value.abs_diff(nominal) < 8);
        // A clock a little fast is the device's.
        assert!(reader.read(&722_900u32.to_le_bytes()[..3]).is_some());
        // A frame more is a misread.
        assert_eq!(
            reader.read(&(722_534u32 + (1 << 14)).to_le_bytes()[..3]),
            None
        );

        // High speed, 48 kHz every microframe: 16.16, and 10.14 from devices that send it.
        let nominal = (48_000u64 << 16) / 8000;
        assert_eq!(
            FeedbackReader::new(nominal).read(&393_216u32.to_le_bytes()),
            Some(nominal)
        );
        assert_eq!(
            FeedbackReader::new(nominal).read(&98_304u32.to_le_bytes()),
            Some(nominal)
        );
        assert_eq!(FeedbackReader::new(nominal).read(&[0, 0, 0, 0]), None);
    }
}
