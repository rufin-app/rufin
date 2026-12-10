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
