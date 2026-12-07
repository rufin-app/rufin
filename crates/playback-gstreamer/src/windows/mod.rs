//! Playing to a Windows audio endpoint exclusively for bit-perfect output: wasapi2sink's
//! exclusive stream is the hold, and what Rufin reads and sets on the endpoint goes through
//! WASAPI.

mod wasapi;

use gstreamer as gst;
use gstreamer::prelude::*;
pub(super) use playback::{OutputTuple, SampleFormat};

/// An endpoint Rufin plays to exclusively: what it takes, a sink on it, and its level.
#[derive(Debug)]
pub(super) struct HeldEndpoint {
    id: String,
    name: String,
    tuples: Vec<OutputTuple>,
    volume: Option<wasapi::HardwareVolume>,
}

/// The endpoint id of a wasapi2 output, and the formats wasapi2 opens on it exclusively: none
/// while the endpoint refuses exclusive streams, nor before GStreamer 1.28, which has no
/// exclusive mode.
fn endpoint(output: &gst::Device) -> Option<(String, Option<gst::Caps>)> {
    let properties = output.properties()?;
    if properties.get::<&str>("device.api").ok()? != "wasapi2" {
        return None;
    }
    Some((
        properties.get("device.id").ok()?,
        properties.get("device.exclusive-caps").ok(),
    ))
}

/// Whether Rufin can play to `output` exclusively.
pub(super) fn holdable(output: &gst::Device) -> bool {
    endpoint(output).is_some_and(|(id, caps)| {
        caps.is_some() && wasapi::with_endpoint(&id, wasapi::allows_exclusive).unwrap_or(false)
    })
}

impl HeldEndpoint {
    /// Probes `output` for exclusive playback. Only what wasapi2 opens as it is: its closest
    /// format would be converted.
    pub(super) fn acquire(output: &gst::Device) -> Result<Self, String> {
        let name = output.display_name().to_string();
        let unsupported = || format!("{name} can't be played to exclusively");
        let (id, caps) = endpoint(output).ok_or_else(unsupported)?;
        let failed = |error: ::windows::core::Error| format!("{name}: {error}");
        if !wasapi::with_endpoint(&id, wasapi::allows_exclusive).map_err(failed)? {
            return Err(format!(
                "Windows doesn't let applications take exclusive control of {name}: allow it \
                 in the device's properties, under Advanced"
            ));
        }
        let caps = caps.ok_or_else(unsupported)?;
        let mut tuples = wasapi::with_endpoint(&id, wasapi::probe).map_err(failed)?;
        tuples.retain(|tuple| super::direct::tuple_caps(tuple).can_intersect(&caps));
        if tuples.is_empty() {
            return Err(format!("{name} takes no format Rufin can send"));
        }
        let volume =
            wasapi::with_endpoint(&id, wasapi::HardwareVolume::read).unwrap_or_else(|error| {
                tracing::warn!(%error, "The endpoint's volume can't be read");
                None
            });
        Ok(Self {
            id,
            name,
            tuples,
            volume,
        })
    }
}

impl super::direct::DirectDevice for HeldEndpoint {
    fn tuples(&self) -> &[OutputTuple] {
        &self.tuples
    }

    fn make_sink(&self, name: &str) -> Result<gst::Element, playback::BackendFailure> {
        gst::ElementFactory::make("wasapi2sink")
            .name(name)
            .property("device", &self.id)
            .property("exclusive", true)
            .build()
            .map_err(|error| playback::BackendFailure::from(error.to_string()))
    }

    /// wasapi2sink opens a shared stream when the exclusive one fails, and says nothing.
    fn readback(&self) -> Result<Option<OutputTuple>, String> {
        match wasapi::with_endpoint(&self.id, wasapi::held_exclusively) {
            Ok(true) => Ok(None),
            Ok(false) => Err(format!(
                "Windows mixes {} with other sounds instead of giving it to Rufin alone",
                self.name
            )),
            Err(error) => Err(format!(
                "Rufin can't tell whether it has {} alone: {error}",
                self.name
            )),
        }
    }

    fn set_level(&self, gain: f64, muted: bool) -> bool {
        let Some(volume) = self.volume else {
            return false;
        };
        if let Err(error) =
            wasapi::with_endpoint(&self.id, |device| volume.apply(device, gain, muted))
        {
            tracing::warn!(%error, "The endpoint's volume can't be set");
        }
        volume.can_mute()
    }

    fn has_own_volume(&self) -> bool {
        self.volume.is_some()
    }
}

impl Drop for HeldEndpoint {
    /// The endpoint's level is the whole system's: it gets back what it had.
    fn drop(&mut self) {
        if let Some(volume) = self.volume
            && let Err(error) =
                wasapi::with_endpoint(&self.id, |device| volume.apply(device, 1.0, false))
        {
            tracing::warn!(%error, "The endpoint's volume can't be restored");
        }
    }
}
