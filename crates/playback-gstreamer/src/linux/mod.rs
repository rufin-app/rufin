//! Holding an ALSA card for bit-perfect output: its reservation against the desktop audio
//! servers, and what Rufin reads and sets on the card through ALSA.

pub mod alsa;
pub mod reserve;

use gstreamer as gst;
pub(super) use playback::{OutputTuple, SampleFormat};

/// A card Rufin holds for direct output: its reservation, what it takes, and a sink on it.
pub(super) struct HeldCard {
    device: alsa::AlsaDevice,
    tuples: Vec<OutputTuple>,
    /// Dropped before the hold, so the audio server gets its level back with the card.
    volume: std::sync::Mutex<Option<alsa::HardwareVolume>>,
    _hold: reserve::Hold,
}

impl HeldCard {
    /// Takes the card of `output` from the audio servers and probes it.
    pub(super) fn acquire(
        output: &gst::Device,
        ended: impl Fn(reserve::HoldEnd) + Send + 'static,
    ) -> Result<Self, String> {
        let device = alsa::AlsaDevice::for_output(output)
            .ok_or("This output is not a sound card Rufin can hold")?
            .map_err(|error| error.to_string())?;
        let hold = reserve::Hold::acquire(&device, ended)?;
        let tuples = alsa::probe(&device).map_err(|error| error.to_string())?;
        if tuples.is_empty() {
            return Err(format!("{} takes no format Rufin can send", device.name));
        }
        let volume = alsa::HardwareVolume::open(&device).unwrap_or_else(|error| {
            tracing::warn!(%error, "The held card's volume can't be read");
            None
        });
        Ok(Self {
            device,
            tuples,
            volume: std::sync::Mutex::new(volume),
            _hold: hold,
        })
    }
}

impl std::fmt::Debug for HeldCard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HeldCard")
            .field("device", &self.device)
            .field("tuples", &self.tuples)
            .finish_non_exhaustive()
    }
}

impl super::direct::DirectDevice for HeldCard {
    fn tuples(&self) -> &[OutputTuple] {
        &self.tuples
    }

    fn make_sink(&self, name: &str) -> Result<gst::Element, playback::BackendFailure> {
        gst::ElementFactory::make("alsasink")
            .name(name)
            .property("device", self.device.pcm_name())
            .build()
            .map_err(|error| playback::BackendFailure::from(error.to_string()))
    }

    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        Ok(alsa::readback(&self.device).ok().flatten())
    }

    fn set_level(&self, gain: f64, muted: bool) -> bool {
        let volume = self.volume.lock().unwrap_or_else(|p| p.into_inner());
        let Some(volume) = volume.as_ref() else {
            return false;
        };
        let muted_by_card = volume.can_mute();
        let result = volume.set_gain(gain).and_then(|()| {
            if muted_by_card {
                volume.set_muted(muted)
            } else {
                Ok(())
            }
        });
        if let Err(error) = result {
            tracing::warn!(%error, "The held card's volume can't be set");
        }
        muted_by_card
    }
}
