//! EBU R128 loudness of one decode, the gating blocks an album's loudness is combined from, and
//! the audio's cues, which are read from its loudness over time.
//!
//! The `ebur128` crate weighs the audio and gives each 400 ms gating block's loudness, the true
//! peak and the loudness range. The blocks are counted here by tenth of a LU, as its histogram
//! mode counts them, so they can be stored: integrated loudness, of one track or of an album's
//! tracks together, is the two-stage gate over those counts.

use super::cues::{Cues, autocue};
use ebur128::{Channel, EbuR128, Mode, energy_to_loudness};
use gstreamer_audio as gst_audio;

/// The quietest block that counts, in LUFS: the absolute gate.
const FLOOR: f64 = -70.0;
/// Tenths of a LU from the floor up to +5 LUFS.
const BINS: usize = 750;
const BLOCKS_VERSION: u8 = 1;
/// What a reading without sound counts as, in LUFS: about the lowest the meter autocue reads
/// from gives.
const SILENCE: f64 = -120.0;

/// How many gating blocks of some audio fell in each tenth of a LU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatingBlocks(Vec<u32>);

impl Default for GatingBlocks {
    fn default() -> Self {
        Self(vec![0; BINS])
    }
}

impl GatingBlocks {
    fn count(&mut self, lufs: f64) {
        if lufs >= FLOOR {
            let bin = (((lufs - FLOOR) * 10.0) as usize).min(BINS - 1);
            self.0[bin] = self.0[bin].saturating_add(1);
        }
    }

    /// The stored form: a version, then each occupied bin as its distance from the one before
    /// and its count, both as variable-length integers.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![BLOCKS_VERSION];
        let mut previous = 0;
        for (bin, count) in self.0.iter().enumerate().filter(|(_, count)| **count > 0) {
            write_varint(&mut bytes, (bin - previous) as u32);
            write_varint(&mut bytes, *count);
            previous = bin;
        }
        bytes
    }

    /// None for bytes this version did not write.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&BLOCKS_VERSION, mut rest) = bytes.split_first()? else {
            return None;
        };
        let mut blocks = Self::default();
        let mut bin = 0_usize;
        while !rest.is_empty() {
            bin += read_varint(&mut rest)? as usize;
            *blocks.0.get_mut(bin)? = read_varint(&mut rest)?;
        }
        Some(blocks)
    }
}

/// The integrated loudness of these blocks together, in LUFS: of one track, or of an album's
/// tracks. None when nothing in them passes the absolute gate.
pub fn integrated_loudness<'a>(members: impl IntoIterator<Item = &'a GatingBlocks>) -> Option<f64> {
    let mut total = vec![0_u64; BINS];
    for member in members {
        for (sum, count) in total.iter_mut().zip(&member.0) {
            *sum += u64::from(*count);
        }
    }
    let energy = |bin: usize| 10.0_f64.powf((FLOOR + (bin as f64 + 0.5) / 10.0 + 0.691) / 10.0);
    let gated = |from: f64| {
        total
            .iter()
            .enumerate()
            .filter(|(bin, count)| **count > 0 && energy(*bin) >= from)
            .fold((0_u64, 0.0), |(blocks, sum), (bin, count)| {
                (blocks + count, sum + *count as f64 * energy(bin))
            })
    };
    let (blocks, sum) = gated(0.0);
    if blocks == 0 {
        return None;
    }
    // The relative gate sits 10 LU under the mean of what passed the absolute one.
    let (blocks, sum) = gated(sum / blocks as f64 / 10.0);
    (blocks > 0).then(|| energy_to_loudness(sum / blocks as f64))
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnalyzedLoudness {
    pub integrated_lufs: Option<f64>,
    pub true_peak: f64,
    /// Loudness range in LU; None when nothing passed the gate.
    pub range: Option<f64>,
    pub blocks: GatingBlocks,
}

/// Meters one decode. The cues are always found; the loudness of the whole is given, with its
/// true peak and range, only when asked for.
pub(super) struct Loudness {
    meter: EbuR128,
    /// Samples in 100 ms: the step between gating blocks, and between the readings the cues
    /// are found from.
    step: usize,
    held: Vec<f32>,
    steps: u32,
    blocks: GatingBlocks,
    /// The loudness of the last 400 ms after each step, in LUFS.
    momentary: Vec<f64>,
    whole: bool,
}

impl Loudness {
    pub(super) fn new(info: &gst_audio::AudioInfo, whole: bool) -> Result<Self, String> {
        let error = |error: ebur128::Error| error.to_string();
        let mode = if whole {
            Mode::M | Mode::LRA | Mode::TRUE_PEAK | Mode::HISTOGRAM
        } else {
            Mode::M
        };
        let mut meter = EbuR128::new(info.channels(), info.rate(), mode).map_err(error)?;
        let positions = info
            .positions()
            .ok_or_else(|| "decoded audio has no usable channel positions".to_string())?;
        let channel_map = positions
            .iter()
            .copied()
            .map(ebur128_channel)
            .collect::<Result<Vec<_>, _>>()?;
        meter.set_channel_map(&channel_map).map_err(error)?;
        Ok(Self {
            meter,
            step: (info.rate() as usize + 5) / 10 * info.channels() as usize,
            held: Vec::new(),
            steps: 0,
            blocks: GatingBlocks::default(),
            momentary: Vec::new(),
            whole,
        })
    }

    /// Interleaved samples of whole frames. The meter is fed one step at a time, so that after
    /// each step its last 400 ms are one gating block.
    pub(super) fn add(&mut self, mut samples: &[f32]) -> Result<(), String> {
        while !samples.is_empty() {
            if self.held.is_empty() && samples.len() >= self.step {
                let (step, rest) = samples.split_at(self.step);
                samples = rest;
                self.feed(step)?;
                continue;
            }
            let take = (self.step - self.held.len()).min(samples.len());
            self.held.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.held.len() == self.step {
                let step = std::mem::take(&mut self.held);
                self.feed(&step)?;
                self.held = step;
                self.held.clear();
            }
        }
        Ok(())
    }

    fn feed(&mut self, step: &[f32]) -> Result<(), String> {
        self.meter
            .add_frames_f32(step)
            .map_err(|error| error.to_string())?;
        self.steps += 1;
        let momentary = (self.meter.loudness_momentary()).map_err(|error| error.to_string())?;
        self.momentary.push(momentary.max(SILENCE));
        if self.steps >= 4 {
            self.blocks.count(momentary);
        }
        Ok(())
    }

    /// The cues of audio `length_micros` long, None for audio with no loudness, and the
    /// loudness of the whole where it was asked for.
    pub(super) fn finish(
        mut self,
        length_micros: u64,
    ) -> Result<(Option<Cues>, Option<AnalyzedLoudness>), String> {
        let error = |error: ebur128::Error| error.to_string();
        // What is left is under one step: it reaches the peak and is the last reading, and
        // no further block.
        self.meter.add_frames_f32(&self.held).map_err(error)?;
        if !self.held.is_empty() {
            (self.momentary).push(self.meter.loudness_momentary().map_err(error)?.max(SILENCE));
        }
        let integrated_lufs = integrated_loudness([&self.blocks]);
        let cues = integrated_lufs.map(|lufs| autocue(&self.momentary, lufs, length_micros));
        if !self.whole {
            return Ok((cues, None));
        }
        let blocks = self.blocks;
        let mut true_peak = 0.0_f64;
        for channel in 0..self.meter.channels() {
            true_peak = true_peak.max(self.meter.true_peak(channel).map_err(error)?);
        }
        let range = self.meter.loudness_range().map_err(error)?;
        let whole = AnalyzedLoudness {
            integrated_lufs,
            true_peak,
            range: integrated_lufs.and(range.is_finite().then_some(range)),
            blocks,
        };
        Ok((cues, Some(whole)))
    }
}

fn write_varint(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn read_varint(bytes: &mut &[u8]) -> Option<u32> {
    let mut value = 0_u32;
    for shift in (0..35).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u32::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn ebur128_channel(position: gst_audio::AudioChannelPosition) -> Result<Channel, String> {
    use gst_audio::AudioChannelPosition as Gst;
    Ok(match position {
        Gst::Mono => Channel::Center,
        Gst::FrontLeft => Channel::Left,
        Gst::FrontRight => Channel::Right,
        Gst::FrontCenter => Channel::Center,
        Gst::Lfe1 | Gst::Lfe2 => Channel::Unused,
        Gst::RearLeft => Channel::Mp135,
        Gst::RearRight => Channel::Mm135,
        Gst::FrontLeftOfCenter => Channel::MpSC,
        Gst::FrontRightOfCenter => Channel::MmSC,
        Gst::RearCenter => Channel::Mp180,
        Gst::SideLeft => Channel::Mp090,
        Gst::SideRight => Channel::Mm090,
        Gst::TopFrontLeft => Channel::Up030,
        Gst::TopFrontRight => Channel::Um030,
        Gst::TopFrontCenter => Channel::Up000,
        Gst::TopCenter => Channel::Tp000,
        Gst::TopRearLeft => Channel::Up135,
        Gst::TopRearRight => Channel::Um135,
        Gst::TopSideLeft => Channel::Up090,
        Gst::TopSideRight => Channel::Um090,
        Gst::TopRearCenter => Channel::Up180,
        Gst::BottomFrontCenter => Channel::Bp000,
        Gst::BottomFrontLeft => Channel::Bp045,
        Gst::BottomFrontRight => Channel::Bm045,
        Gst::WideLeft => Channel::Mp060,
        Gst::WideRight => Channel::Mm060,
        Gst::SurroundLeft => Channel::LeftSurround,
        Gst::SurroundRight => Channel::RightSurround,
        Gst::TopSurroundLeft => Channel::Up110,
        Gst::TopSurroundRight => Channel::Um110,
        _ => return Err(format!("unsupported audio channel position {position:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATE: u32 = 48_000;

    /// A stereo tone that is `seconds` long at each of `amplitudes` in turn.
    fn tone(amplitudes: &[f32], seconds: u32) -> Vec<f32> {
        amplitudes
            .iter()
            .flat_map(|amplitude| {
                (0..RATE * seconds).flat_map(move |frame| {
                    let sample = (TAU * 1_000.0 * frame as f32 / RATE as f32).sin() * amplitude;
                    [sample, sample]
                })
            })
            .collect()
    }

    fn info() -> gst_audio::AudioInfo {
        gst_audio::AudioInfo::builder(gst_audio::AudioFormat::F32le, RATE, 2)
            .build()
            .expect("stereo format")
    }

    fn measure(samples: &[f32]) -> AnalyzedLoudness {
        let mut loudness = Loudness::new(&info(), true).expect("loudness meter");
        // Uneven pieces, as a decoder hands them over.
        for piece in samples.chunks(2 * 1_777) {
            loudness.add(piece).expect("measure");
        }
        (loudness.finish(0).expect("loudness").1).expect("the loudness of the whole")
    }

    /// What the crate's own gate says for the same audio.
    fn reference(tracks: &[&[f32]]) -> f64 {
        let meters = tracks
            .iter()
            .map(|samples| {
                let mut meter = EbuR128::new(2, RATE, Mode::I).expect("reference meter");
                meter.add_frames_f32(samples).expect("reference");
                meter
            })
            .collect::<Vec<_>>();
        EbuR128::loudness_global_multiple(meters.iter()).expect("reference loudness")
    }

    #[test]
    fn stored_blocks_give_the_loudness_of_a_track_and_of_an_album() {
        crate::ensure_gstreamer_initialized().expect("initialize GStreamer");
        // A track with a quiet stretch the relative gate drops, and a louder one.
        let quiet = tone(&[0.05, 0.001, 0.05], 3);
        let loud = tone(&[0.5], 4);
        let (first, second) = (measure(&quiet), measure(&loud));

        let lufs = first.integrated_lufs.expect("track loudness");
        assert!((lufs - reference(&[&quiet])).abs() < 0.1, "track at {lufs}");
        assert!(first.true_peak > 0.049 && first.true_peak < 0.06);
        assert!(first.range.is_some());

        let stored = [&first, &second]
            .map(|track| GatingBlocks::decode(&track.blocks.encode()).expect("stored blocks"));
        assert_eq!(stored[0], first.blocks);
        let album = integrated_loudness(&stored).expect("album loudness");
        assert!(
            (album - reference(&[&quiet, &loud])).abs() < 0.1,
            "album at {album}"
        );
    }

    #[test]
    fn audio_under_the_gate_has_a_peak_and_no_loudness() {
        crate::ensure_gstreamer_initialized().expect("initialize GStreamer");
        let silence = measure(&tone(&[0.0001], 2));
        assert_eq!(silence.integrated_lufs, None);
        assert_eq!(silence.range, None);
        assert!(silence.true_peak > 0.0);
        assert_eq!(integrated_loudness([&silence.blocks]), None);
        // Shorter than one gating block.
        let short = measure(&tone(&[0.8], 1)[..2 * 4_800]);
        assert_eq!(short.integrated_lufs, None);
        assert!(short.true_peak > 0.5);
        assert_eq!(GatingBlocks::decode(&[9, 1, 1]), None);
    }
}
