use std::sync::Arc;

use playback::CurrentMediaId;

/// A track's outline prepared for one exact current-media publication: the loudest sample of
/// each stretch, 0 to 1, evenly spaced over the track.
///
/// Rufin owns selection, cancellation, and caching. The UI only compares this
/// identity with the current Playback view before choosing the waveform over
/// the ordinary seekbar.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct WaveformProjection {
    pub media_id: Option<CurrentMediaId>,
    pub peaks: Option<Arc<Vec<f64>>>,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl WaveformProjection {
    pub fn media_id(&self) -> Option<CurrentMediaId> {
        self.media_id.clone()
    }
    pub fn amplitudes(&self) -> Vec<f64> {
        self.peaks
            .as_ref()
            .map(|peaks| peaks.to_vec())
            .unwrap_or_default()
    }
}

/// How tall each of a waveform seekbar's `count` bars is over an outline's `amplitudes`, from
/// 0 to 1, so that every client draws the same shape. A bar is the average of the points
/// under it, the tallest bar is full height, and each bar is squared against it: the
/// loudest sample of a stretch sits near full scale through most of a mastered track, and
/// squaring lets its quieter stretches stand apart. Empty for silence and for no bars.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn waveform_bars(amplitudes: Vec<f64>, count: u32) -> Vec<f64> {
    let count = count as usize;
    if count == 0 || amplitudes.is_empty() {
        return Vec::new();
    }
    let mut bars = (0..count)
        .map(|bar| {
            let start = bar * amplitudes.len() / count;
            let end = ((bar + 1) * amplitudes.len() / count)
                .max(start + 1)
                .min(amplitudes.len());
            // With more bars than points, neighbours share one.
            let under = &amplitudes[start..end];
            under.iter().sum::<f64>() / under.len() as f64
        })
        .collect::<Vec<_>>();
    let tallest = bars.iter().copied().fold(0.0_f64, f64::max);
    if tallest <= f64::EPSILON {
        return Vec::new();
    }
    for bar in &mut bars {
        *bar = (*bar / tallest).clamp(0.0, 1.0).powi(2);
    }
    bars
}
