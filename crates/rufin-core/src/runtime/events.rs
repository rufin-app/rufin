use std::sync::Arc;

use async_channel::Receiver;

use super::{ReleaseUpdate, SourceEvent, WaveformProjection};

pub struct ProductReceivers {
    pub source: Receiver<SourceEvent>,
    /// The change feed, followed from before the startup selection goes out.
    pub changes: Arc<crate::source::feed::Changes>,
    pub downloads: Receiver<crate::downloads::DownloadEvent>,
    pub waveform: Receiver<WaveformProjection>,
    pub lyrics: Receiver<crate::lyrics::LyricsEvent>,
    pub release_updates: Receiver<ReleaseUpdate>,
}
