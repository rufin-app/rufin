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
    bursts: Option<alsa::BurstDevice>,
    /// Dropped before the hold, so the audio server gets its level back with the card.
    volume: std::sync::Mutex<Option<alsa::HardwareVolume>>,
    hold: reserve::Hold,
}

impl HeldCard {
    /// Takes the card of `output` from the audio servers and probes it.
    pub(super) fn acquire(
        output: &gst::Device,
        events: impl Fn(reserve::HoldEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let device = alsa::AlsaDevice::for_output(output)
            .ok_or("This output is not a sound card Rufin can hold")?
            .map_err(|error| error.to_string())?;
        let hold = reserve::Hold::acquire(&device, events)?;
        let tuples = alsa::probe(&device).map_err(|error| error.to_string())?;
        if tuples.is_empty() {
            return Err(format!("{} takes no format Rufin can send", device.name));
        }
        let bursts = alsa::burst_device(&device);
        tracing::info!(
            device = device.pcm_name(),
            ?tuples,
            ?bursts,
            "Probed the held card"
        );
        // HDMI has no level of its own: a card's level beside it is its analog outputs'.
        let volume = if bursts.as_ref().is_some_and(|bursts| bursts.hdmi) {
            None
        } else {
            alsa::HardwareVolume::open(&device).unwrap_or_else(|error| {
                tracing::warn!(%error, "The held card's volume can't be read");
                None
            })
        };
        Ok(Self {
            device,
            tuples,
            bursts,
            volume: std::sync::Mutex::new(volume),
            hold,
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

    fn has_own_volume(&self) -> bool {
        self.volume
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    fn decodes(&self, codec: playback::ReceiverCodec, rate: u32) -> Option<bool> {
        match &self.bursts {
            Some(bursts) if bursts.hdmi => {
                let code = match codec {
                    playback::ReceiverCodec::Ac3 => 2,
                    playback::ReceiverCodec::Dts => 7,
                    playback::ReceiverCodec::Eac3 => 10,
                };
                alsa::display_decodes(&self.device, code, rate)
            }
            // S/PDIF can't tell: its user says.
            Some(_) => None,
            None => Some(false),
        }
    }

    fn make_burst_sink(
        &self,
        name: &str,
        rate: u32,
    ) -> Result<gst::Element, playback::BackendFailure> {
        let bursts = self
            .bursts
            .as_ref()
            .ok_or("This output takes no compressed audio")?;
        gst::ElementFactory::make("alsasink")
            .name(name)
            .property("device", bursts.pcm_name(rate))
            .build()
            .map_err(|error| playback::BackendFailure::from(error.to_string()))
    }

    fn set_playing(&self, playing: bool) {
        self.hold.set_state(if playing {
            reserve::HoldState::Playing
        } else {
            reserve::HoldState::Paused
        });
    }
}
