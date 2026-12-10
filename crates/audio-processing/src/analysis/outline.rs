//! The two facts read from sample magnitudes alone: the track's outline for the seekbar and
//! where its sound starts and ends.

/// How many points a track's outline has, whatever its length.
pub const WAVEFORM_POINTS: usize = 2048;

/// A sample at or above this magnitude is sound: -60 dBFS.
const AUDIBLE: f32 = 0.001;

/// Follows the decoded frames once. The outline keeps at most twice `WAVEFORM_POINTS` buckets
/// while it does not know the length: when they fill, neighbours merge and each bucket covers
/// twice the frames.
pub(super) struct Outline {
    channels: usize,
    buckets: Vec<f32>,
    bucket_frames: u64,
    open: f32,
    open_frames: u64,
    frames: u64,
    audible: Option<(u64, u64)>,
}

impl Outline {
    pub(super) fn new(channels: usize) -> Self {
        Self {
            channels,
            buckets: Vec::with_capacity(2 * WAVEFORM_POINTS),
            bucket_frames: 1,
            open: 0.0,
            open_frames: 0,
            frames: 0,
            audible: None,
        }
    }

    /// Interleaved samples of whole frames.
    pub(super) fn add(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.channels) {
            let level = frame
                .iter()
                .fold(0.0_f32, |level, sample| level.max(sample.abs()));
            if level >= AUDIBLE {
                let first = self.audible.map_or(self.frames, |(first, _)| first);
                self.audible = Some((first, self.frames + 1));
            }
            self.frames += 1;
            self.open = self.open.max(level);
            self.open_frames += 1;
            if self.open_frames == self.bucket_frames {
                self.close_bucket();
            }
        }
    }

    fn close_bucket(&mut self) {
        self.buckets.push(std::mem::take(&mut self.open));
        self.open_frames = 0;
        if self.buckets.len() == 2 * WAVEFORM_POINTS {
            for index in 0..WAVEFORM_POINTS {
                self.buckets[index] = self.buckets[2 * index].max(self.buckets[2 * index + 1]);
            }
            self.buckets.truncate(WAVEFORM_POINTS);
            self.bucket_frames *= 2;
        }
    }

    pub(super) const fn frames(&self) -> u64 {
        self.frames
    }

    /// The first frame with sound and the frame after the last one; None for silence.
    pub(super) const fn audible(&self) -> Option<(u64, u64)> {
        self.audible
    }

    /// The loudest sample of each stretch, 0 to 255 for silence to full scale, evenly spaced
    /// over the track: `WAVEFORM_POINTS` of them, or one a frame for a track shorter than that.
    pub(super) fn peaks(mut self) -> Vec<u8> {
        // The open bucket covers only part of what a whole one does.
        let mut span = self.buckets.len() as f64;
        if self.open_frames > 0 {
            self.buckets.push(self.open);
            span += self.open_frames as f64 / self.bucket_frames as f64;
        }
        let points = WAVEFORM_POINTS.min(self.buckets.len());
        (0..points)
            .map(|point| {
                let at = |point: usize| (point as f64 * span / points as f64) as usize;
                let start = at(point).min(self.buckets.len() - 1);
                let end = if point + 1 == points {
                    self.buckets.len()
                } else {
                    at(point + 1).clamp(start + 1, self.buckets.len())
                };
                let peak = self.buckets[start..end]
                    .iter()
                    .fold(0.0_f32, |peak, bucket| peak.max(*bucket));
                (peak.clamp(0.0, 1.0) * 255.0).round() as u8
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_has_a_fixed_number_of_points_that_keep_their_place_in_the_track() {
        let mut outline = Outline::new(2);
        // Ten times the points and a few more, with one loud frame three quarters in.
        let frames = 10 * WAVEFORM_POINTS + 7;
        let loud = frames * 3 / 4;
        for frame in 0..frames {
            outline.add(&[0.2, if frame == loud { 0.9 } else { 0.1 }]);
        }
        let peaks = outline.peaks();
        assert_eq!(peaks.len(), WAVEFORM_POINTS);
        let at = peaks
            .iter()
            .position(|peak| *peak > 128)
            .expect("the loud frame");
        assert!(
            at.abs_diff(WAVEFORM_POINTS * 3 / 4) <= 2,
            "the loud frame landed on point {at}"
        );
        assert_eq!(
            peaks.iter().filter(|peak| **peak == 51).count(),
            WAVEFORM_POINTS - 1
        );
    }

    #[test]
    fn short_audio_keeps_one_point_a_frame_and_silence_has_no_bounds() {
        let mut outline = Outline::new(2);
        outline.add(&[0.0, 0.0, 0.0, 1.0, 0.2, 0.0, 0.0, 0.0]);
        assert_eq!(outline.audible(), Some((1, 3)));
        assert_eq!(outline.frames(), 4);
        assert_eq!(outline.peaks(), vec![0, 255, 51, 0]);

        let mut silence = Outline::new(2);
        silence.add(&[0.0, 0.0005, -0.0005, 0.0]);
        assert_eq!(silence.audible(), None);
    }
}
