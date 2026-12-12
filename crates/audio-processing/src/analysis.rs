//! One cancellable decode of a prepared stream that measures everything Rufin keeps about its
//! audio: loudness, its cues, the outline for the seekbar, where the sound starts and ends, the
//! AcoustID fingerprint, the decoded length and its tempo.

mod cues;
mod loudness;
mod outline;
mod tempo;

use super::decode::{ContentFailure, DecodeError, DecodePipeline};
use crate::ResolvedStream;
use chromaprint::{Algorithm, Fingerprinter};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_audio as gst_audio;
use std::time::{Duration, Instant};

pub use cues::Cues;
pub use loudness::{AnalyzedLoudness, GatingBlocks, integrated_loudness};
pub use outline::WAVEFORM_POINTS;

/// The version of what `analyze_audio` measures. A higher one decodes every track again.
pub const ANALYSIS_PASS: u32 = 3;
/// What computes the fingerprint: Chromaprint's second algorithm over the first two minutes.
pub const FINGERPRINT_VERSION: &str = "chromaprint-test2-120s-v1";
const FINGERPRINT_SECONDS: u64 = 120;
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFingerprint {
    pub encoded: String,
    pub duration_seconds: u64,
}

/// What one decode found.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioAnalysis {
    /// None when it was not asked for.
    pub loudness: Option<AnalyzedLoudness>,
    /// None for audio whose channels cannot be metered, and for silence.
    pub cues: Option<Cues>,
    /// The loudest sample of each stretch, 0 to 255: `WAVEFORM_POINTS` of them evenly spaced,
    /// or one a frame for audio shorter than that.
    pub waveform: Vec<u8>,
    /// Where the first sound at or above -60 dBFS starts and the last one ends, in
    /// microseconds; None for silence.
    pub audible_micros: Option<(u64, u64)>,
    pub length_micros: u64,
    /// None for audio too short to have one.
    pub fingerprint: Option<AudioFingerprint>,
    /// Beats a minute. None when it was not asked for, and for audio without a tempo the
    /// estimator finds.
    pub bpm: Option<f64>,
}

/// What a decode measures beside what every decode does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measure {
    pub loudness: bool,
    pub tempo: bool,
}

/// Decodes `stream` once and measures it. `Content` means the audio itself cannot be decoded,
/// or decodes to something that cannot be measured; `Stopped` anything else, cancellation
/// included.
pub fn analyze_audio(
    stream: &ResolvedStream,
    measure: Measure,
    cancelled: impl Fn() -> bool,
) -> Result<AudioAnalysis, DecodeError> {
    let pipeline = DecodePipeline::new(
        stream,
        "audio/x-raw,format=F32LE,layout=interleaved ! appsink name=sink sync=false max-buffers=8 drop=false",
    )?;
    let sink = pipeline
        .sink
        .clone()
        .downcast::<gst_app::AppSink>()
        .expect("analysis sample sink");
    let check = |progress: Instant| {
        if cancelled() {
            Err("audio analysis cancelled".to_string())
        } else if progress.elapsed() > STALL_TIMEOUT {
            Err("audio analysis stopped making progress".to_string())
        } else {
            Ok(())
        }
    };
    let mut progress = Instant::now();
    pipeline.start(|| check(progress))?;
    let unmeasurable = |error| DecodeError::Content(ContentFailure::Unsupported, error);
    let mut reducers = None;
    let mut samples = Vec::new();
    while let Some(sample) = pipeline.sample(&sink, || check(progress))? {
        add_sample(&mut reducers, &sample, &mut samples, measure).map_err(unmeasurable)?;
        progress = Instant::now();
    }
    reducers
        .ok_or_else(|| {
            DecodeError::Content(
                ContentFailure::Corrupt,
                "audio stream produced no samples".to_string(),
            )
        })?
        .finish()
        .map_err(unmeasurable)
}

struct Reducers {
    info: gst_audio::AudioInfo,
    loudness: Option<loudness::Loudness>,
    outline: outline::Outline,
    print: Print,
    tempo: Option<tempo::Tempo>,
}

impl Reducers {
    fn new(info: gst_audio::AudioInfo, measure: Measure) -> Result<Self, String> {
        Ok(Self {
            // The meter also finds the cues. Audio it cannot meter has none, and fails only
            // where its loudness was asked for.
            loudness: match loudness::Loudness::new(&info, measure.loudness) {
                Ok(loudness) => Some(loudness),
                Err(error) if measure.loudness => return Err(error),
                Err(_) => None,
            },
            outline: outline::Outline::new(info.channels() as usize),
            print: Print::new(&info),
            tempo: (measure.tempo)
                .then(|| tempo::Tempo::new(info.rate(), info.channels() as usize)),
            info,
        })
    }

    fn finish(self) -> Result<AudioAnalysis, String> {
        let rate = u128::from(self.info.rate());
        let micros = |frames: u64| (u128::from(frames) * 1_000_000 / rate) as u64;
        let length_micros = micros(self.outline.frames());
        let (cues, loudness) = (self.loudness)
            .map(|loudness| loudness.finish(length_micros))
            .transpose()?
            .unzip();
        Ok(AudioAnalysis {
            loudness: loudness.flatten(),
            cues: cues.flatten(),
            audible_micros: self
                .outline
                .audible()
                .map(|(start, end)| (micros(start), micros(end))),
            length_micros,
            fingerprint: self.print.finish(length_micros),
            waveform: self.outline.peaks(),
            bpm: self.tempo.and_then(tempo::Tempo::finish),
        })
    }
}

fn add_sample(
    reducers: &mut Option<Reducers>,
    sample: &gst::Sample,
    samples: &mut Vec<f32>,
    measure: Measure,
) -> Result<(), String> {
    let caps = sample
        .caps()
        .ok_or_else(|| "decoded audio sample is missing its format".to_string())?;
    let info = gst_audio::AudioInfo::from_caps(caps).map_err(|error| error.to_string())?;
    let reducers = match reducers {
        Some(reducers) if reducers.info == info => reducers,
        Some(_) => return Err("decoded audio changed its format".to_string()),
        None => reducers.insert(Reducers::new(info, measure)?),
    };
    let buffer = sample
        .buffer()
        .ok_or_else(|| "decoded audio sample is missing its buffer".to_string())?;
    let map = buffer.map_readable().map_err(|error| error.to_string())?;
    let bytes = map.as_slice();
    if bytes.len() % (4 * reducers.info.channels() as usize) != 0 {
        return Err("decoded audio buffer does not hold whole frames".to_string());
    }
    samples.clear();
    samples.extend(
        bytes
            .chunks_exact(4)
            .map(|sample| f32::from_le_bytes(sample.try_into().expect("four-byte sample"))),
    );
    if let Some(loudness) = &mut reducers.loudness {
        loudness.add(samples)?;
    }
    reducers.outline.add(samples);
    reducers.print.add(samples);
    if let Some(tempo) = &mut reducers.tempo {
        tempo.add(samples);
    }
    Ok(())
}

/// The fingerprint of the first two minutes, cut as GStreamer's Chromaprint element cuts it,
/// so a fingerprint stored from that element stays the one this computes: whole decoded
/// buffers until two minutes are in, and none for audio of three seconds or less. Chromaprint
/// takes 16-bit samples at any rate and channel count.
struct Print {
    /// None for a format Chromaprint does not take, and once a feed failed.
    printer: Option<Fingerprinter>,
    channels: usize,
    rate: u64,
    frames: u64,
    pcm: Vec<i16>,
}

impl Print {
    fn new(info: &gst_audio::AudioInfo) -> Self {
        let mut printer = Fingerprinter::new(Algorithm::Test2);
        let started = u16::try_from(info.channels())
            .ok()
            .and_then(|channels| printer.start(info.rate(), channels).ok());
        Self {
            printer: started.map(|()| printer),
            channels: info.channels() as usize,
            rate: u64::from(info.rate()),
            frames: 0,
            pcm: Vec::new(),
        }
    }

    fn add(&mut self, samples: &[f32]) {
        let full = self.frames / self.rate >= FINGERPRINT_SECONDS;
        let Some(printer) = self.printer.as_mut().filter(|_| !full) else {
            return;
        };
        self.frames += (samples.len() / self.channels) as u64;
        self.pcm.clear();
        self.pcm.extend(
            samples
                .iter()
                .map(|sample| (sample * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16),
        );
        if printer.feed(&self.pcm).is_err() {
            self.printer = None;
        }
    }

    fn finish(self, length_micros: u64) -> Option<AudioFingerprint> {
        let mut printer = self.printer.filter(|_| self.frames / self.rate > 3)?;
        printer.finish().ok()?;
        (!printer.fingerprint().is_empty()).then(|| AudioFingerprint {
            encoded: printer.encode(),
            duration_seconds: (length_micros / 1_000_000).max(1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOUDNESS: Measure = Measure {
        loudness: true,
        tempo: false,
    };
    use std::f32::consts::TAU;
    use std::io::Write;

    /// A 16-bit stereo WAVE of a 1 kHz tone, one second at each of `amplitudes`.
    fn write_wave(path: &std::path::Path, amplitudes: &[f32], rate: u32) {
        let data_len = rate * amplitudes.len() as u32 * 4;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + data_len).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 4).to_le_bytes());
        bytes.extend(4_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data_len.to_le_bytes());
        for amplitude in amplitudes {
            for frame in 0..rate {
                let phase = TAU * 1_000.0 * frame as f32 / rate as f32;
                let sample = (phase.sin() * amplitude * f32::from(i16::MAX)) as i16;
                bytes.extend(sample.to_le_bytes());
                bytes.extend(sample.to_le_bytes());
            }
        }
        std::fs::File::create(path)
            .and_then(|mut file| file.write_all(&bytes))
            .expect("write the fixture");
    }

    fn stream(path: &std::path::Path) -> ResolvedStream {
        ResolvedStream::new(
            gst::glib::filename_to_uri(path, None)
                .expect("fixture URI")
                .as_str(),
        )
    }

    #[test]
    fn one_decode_measures_everything_within_the_stream_window() {
        let directory = tempfile::tempdir().expect("fixture directory");
        let path = directory.path().join("track.wav");
        // Silence, then four seconds of tone, then silence.
        write_wave(&path, &[0.0, 0.5, 0.5, 0.5, 0.5, 0.0, 0.0], 48_000);

        let whole = analyze_audio(&stream(&path), LOUDNESS, || false).expect("analyze the file");
        assert_eq!(whole.length_micros, 7_000_000);
        let (start, end) = whole.audible_micros.expect("sound");
        assert!(start.abs_diff(1_000_000) < 1_000 && end.abs_diff(5_000_000) < 1_000);
        assert_eq!(whole.waveform.len(), WAVEFORM_POINTS);
        assert_eq!(whole.waveform[0], 0);
        assert!(whole.waveform[WAVEFORM_POINTS / 2].abs_diff(128) <= 1);
        // A second of silence is cut from the start, and the track ends with its tone.
        let cues = whole.cues.expect("cues");
        assert!(
            (500_000..1_000_000).contains(&cues.cue_in_micros),
            "{cues:?}"
        );
        assert!(
            (5_000_000..5_400_000).contains(&cues.cue_out_micros),
            "{cues:?}"
        );
        assert_eq!(cues.cross_micros, cues.cue_out_micros);
        let loudness = whole.loudness.expect("loudness");
        assert!(loudness.integrated_lufs.is_some());
        assert!(loudness.true_peak > 0.49 && loudness.true_peak < 0.55);
        let fingerprint = whole.fingerprint.expect("fingerprint");
        assert_eq!(fingerprint.duration_seconds, 7);
        assert!(fingerprint.encoded.starts_with("AQAA"));

        // A CUE track of the file is only its window, and loudness is measured when asked.
        let window = analyze_audio(
            &stream(&path).with_window(5_000, 6_000),
            Measure::default(),
            || false,
        )
        .expect("analyze the window");
        assert_eq!(window.length_micros, 1_000_000);
        assert_eq!(window.audible_micros, None);
        assert_eq!(window.loudness, None);
        assert_eq!(window.cues, None);
        assert!(window.waveform.iter().all(|peak| *peak == 0));
    }

    #[test]
    fn a_videos_picture_is_never_decoded() {
        crate::ensure_gstreamer_initialized().expect("initialize GStreamer");
        let directory = tempfile::tempdir().expect("fixture directory");
        let path = directory.path().join("video.mkv");
        let written = gst::parse::launch(
            "matroskamux name=mux ! filesink name=file \
             videotestsrc num-buffers=60 ! video/x-raw,width=64,height=48,framerate=30/1 ! jpegenc ! mux. \
             audiotestsrc num-buffers=88 samplesperbuffer=1024 ! audio/x-raw,rate=44100,channels=2 ! mux.",
        )
        .expect("fixture pipeline");
        // Set apart from the launch line, which reads a Windows path's separators as escapes.
        (written.downcast_ref::<gst::Bin>())
            .and_then(|bin| bin.by_name("file"))
            .expect("fixture file sink")
            .set_property("location", path.to_str().expect("fixture path"));
        written
            .set_state(gst::State::Playing)
            .expect("write the fixture");
        let bus = written.bus().expect("fixture bus");
        let done = bus.timed_pop_filtered(
            gst::ClockTime::from_seconds(30),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        assert!(
            matches!(
                done.as_ref().map(|message| message.view()),
                Some(gst::MessageView::Eos(_))
            ),
            "the fixture was not written: {done:?}"
        );
        written
            .set_state(gst::State::Null)
            .expect("close the fixture");

        let pipeline = DecodePipeline::new(
            &stream(&path),
            "audio/x-raw,format=F32LE,layout=interleaved ! appsink name=sink sync=false",
        )
        .expect("decode pipeline");
        let sink = (pipeline.sink.clone())
            .downcast::<gst_app::AppSink>()
            .expect("sample sink");
        pipeline.start(|| Ok(())).expect("start decoding");
        let mut frames = 0;
        while let Some(sample) = pipeline.sample(&sink, || Ok(())).expect("decode") {
            frames += sample.buffer().expect("buffer").size() / 8;
        }
        assert_eq!(frames, 88 * 1024);
        let plugged = (pipeline.pipeline.downcast_ref::<gst::Bin>())
            .expect("pipeline")
            .iterate_recurse()
            .into_iter()
            .filter_map(|element| element.ok()?.factory())
            .map(|factory| factory.klass().to_string())
            .collect::<Vec<_>>();
        // The picture's decoder would be a codec that is not an audio one.
        assert!(
            plugged
                .iter()
                .all(|klass| !klass.starts_with("Codec/Decoder") || klass.contains("Audio")),
            "the picture was decoded: {plugged:?}"
        );
        assert!(plugged.iter().any(|klass| klass.contains("Demux")));
    }

    #[test]
    fn analysis_stops_when_cancelled_and_tells_broken_audio_apart() {
        let cancelled = analyze_audio(
            &ResolvedStream::new("file:///not-opened.wav"),
            LOUDNESS,
            || true,
        )
        .expect_err("cancelled analysis");
        assert!(
            matches!(cancelled, DecodeError::Stopped(_)),
            "{cancelled:?}"
        );

        let directory = tempfile::tempdir().expect("fixture directory");
        let path = directory.path().join("noise.flac");
        std::fs::write(&path, b"fLaC and nothing a decoder can read").expect("write the fixture");
        let broken = analyze_audio(&stream(&path), LOUDNESS, || false).expect_err("broken audio");
        assert!(matches!(broken, DecodeError::Content(..)), "{broken:?}");
    }
}
