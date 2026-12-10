//! The tempo, estimated by `bpm-key` from a mono excerpt of the decoded audio.

use std::sync::{Mutex, PoisonError};

/// The excerpt starts this far in, past most intros, in audio long enough to have one.
const EXCERPT_START_SECONDS: usize = 30;
/// The estimator holds its whole input and the spectra of it, so it gets this much however
/// long the track is.
const EXCERPT_SECONDS: usize = 120;
/// The mono copy is kept at a whole fraction of the audio's rate, at most this: a tempo reads
/// nothing above half of it, and the estimator's memory grows with the rate.
const HIGHEST_RATE: u32 = 24_000;

pub(super) struct Tempo {
    channels: usize,
    /// Frames averaged into one kept sample.
    step: usize,
    rate: u32,
    sum: f32,
    summed: usize,
    /// The audio's start, up to the excerpt's end.
    mono: Vec<f32>,
}

impl Tempo {
    pub fn new(rate: u32, channels: usize) -> Self {
        let step = rate.div_ceil(HIGHEST_RATE).max(1);
        Self {
            channels,
            step: step as usize,
            rate: rate / step,
            sum: 0.0,
            summed: 0,
            mono: Vec::new(),
        }
    }

    /// Adds interleaved samples.
    pub fn add(&mut self, samples: &[f32]) {
        let end = (EXCERPT_START_SECONDS + EXCERPT_SECONDS) * self.rate as usize;
        if self.mono.len() >= end {
            return;
        }
        let group = self.channels * self.step;
        for sample in samples {
            self.sum += sample;
            self.summed += 1;
            if self.summed == group {
                self.mono.push(self.sum / group as f32);
                (self.sum, self.summed) = (0.0, 0);
            }
        }
        self.mono.truncate(end);
    }

    /// Beats a minute; None for audio the estimator finds no tempo in.
    pub fn finish(self) -> Option<f64> {
        let rate = self.rate as usize;
        // Audio that ends inside the excerpt is estimated whole.
        let excerpt = if self.mono.len() == (EXCERPT_START_SECONDS + EXCERPT_SECONDS) * rate {
            &self.mono[EXCERPT_START_SECONDS * rate..]
        } else {
            &self.mono[..]
        };
        // One estimate at a time: each holds spectra several times its audio.
        static ESTIMATING: Mutex<()> = Mutex::new(());
        let _estimating = ESTIMATING.lock().unwrap_or_else(PoisonError::into_inner);
        let config = bpm_key::Config::builder()
            .only([bpm_key::Analysis::Tempo])
            .build()
            .ok()?;
        let tempo = bpm_key::analyze(excerpt, 1, self.rate, &config)
            .ok()?
            .tempo?;
        (tempo.bpm > 0.0).then_some(f64::from(tempo.bpm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click on every beat over a held chord, stereo.
    fn clicks(rate: u32, seconds: usize, bpm: usize) -> Vec<f32> {
        let beat = rate as usize * 60 / bpm;
        (0..seconds * rate as usize)
            .flat_map(|frame| {
                let time = frame as f32 / rate as f32;
                let chord = (std::f32::consts::TAU * 220.0 * time).sin() * 0.1;
                let click = if frame % beat < rate as usize / 200 {
                    0.8
                } else {
                    0.0
                };
                [chord + click; 2]
            })
            .collect()
    }

    fn tempo_of(rate: u32, audio: &[f32]) -> f64 {
        let mut tempo = Tempo::new(rate, 2);
        // Buffers that end inside a frame group still give whole mono samples.
        for buffer in audio.chunks(4410 * 2 + 2) {
            tempo.add(buffer);
        }
        tempo.finish().expect("tempo")
    }

    #[test]
    fn the_tempo_comes_from_the_stereo_audio() {
        let bpm = tempo_of(44_100, &clicks(44_100, 40, 120));
        assert!((bpm - 120.0).abs() < 2.0, "tempo {bpm}");
    }

    #[test]
    fn long_audio_is_estimated_from_the_excerpt_past_its_intro() {
        // Twenty seconds at one tempo, then four minutes at another.
        let mut audio = clicks(48_000, 20, 90);
        audio.extend(clicks(48_000, 240, 140));
        let mut tempo = Tempo::new(96_000, 2);
        assert_eq!((tempo.step, tempo.rate), (4, 24_000));
        tempo.add(&audio[..8]);
        assert_eq!(tempo.mono.len(), 1);
        let bpm = tempo_of(48_000, &audio);
        assert!((bpm - 140.0).abs() < 3.0, "tempo {bpm}");
    }
}
