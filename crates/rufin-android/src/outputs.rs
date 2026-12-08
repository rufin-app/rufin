//! The outputs Rufin can hold for bit-perfect playback: USB audio outputs, which Rufin drives
//! itself, as RufinService lists them. The engine finds them as GStreamer devices; one Android
//! lets Rufin use carries its open connection's descriptor.

use std::sync::{Mutex, OnceLock};

use glib::subclass::prelude::*;
use gstreamer::{self as gst, prelude::*, subclass::prelude::*};

/// A USB audio output as RufinService lists it.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AndroidUsbOutput {
    /// Its identity while it comes and goes: its vendor and product IDs.
    pub id: String,
    pub name: String,
    /// The descriptor of its open connection, once Android lets Rufin use it.
    pub fd: Option<i32>,
}

struct Listing {
    outputs: Vec<AndroidUsbOutput>,
    /// The started provider and the devices it lists.
    started: Option<(
        glib::WeakRef<gst::DeviceProvider>,
        Vec<(AndroidUsbOutput, gst::Device)>,
    )>,
}

static LISTING: Mutex<Listing> = Mutex::new(Listing {
    outputs: Vec::new(),
    started: None,
});

fn listing() -> std::sync::MutexGuard<'static, Listing> {
    LISTING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// RufinService's list of the outputs Rufin can hold, each time it changes.
#[uniffi::export]
pub fn set_audio_outputs(outputs: Vec<AndroidUsbOutput>) {
    listing().outputs = outputs;
    update();
}

/// The outputs RufinService lists, by the engine's ids.
/// How far Android's media volume turns down a USB output, in dB: an output Rufin holds starts
/// that far below its own level.
#[uniffi::export]
pub fn set_usb_media_level(db: f64) {
    playback_gstreamer::set_usb_media_level(db);
}

pub(crate) fn listed() -> Vec<playback::AudioOutput> {
    listing()
        .outputs
        .iter()
        .map(|output| playback::AudioOutput {
            id: playback_gstreamer::audio_output_device_id(&output.id),
            name: output.name.clone(),
            holdable: true,
        })
        .collect()
}

/// The USB output the engine's output `id` names, by the id RufinService lists it with.
#[uniffi::export]
pub fn usb_output_for(id: String) -> Option<String> {
    listing()
        .outputs
        .iter()
        .find(|output| playback_gstreamer::audio_output_device_id(&output.id) == id)
        .map(|output| output.id.clone())
}

/// Lists on the started provider what came and went since it last did.
fn update() {
    let (provider, removed, added) = {
        let mut listing = listing();
        let Listing { outputs, started } = &mut *listing;
        let Some((provider, devices)) = started.as_mut() else {
            return;
        };
        let Some(provider) = provider.upgrade() else {
            return;
        };
        let (kept, removed) = std::mem::take(devices)
            .into_iter()
            .partition::<Vec<_>, _>(|(output, _)| outputs.contains(output));
        *devices = kept;
        let added = outputs
            .iter()
            .filter(|output| !devices.iter().any(|(listed, _)| listed == *output))
            .map(|output| (output.clone(), device(output)))
            .collect::<Vec<_>>();
        devices.extend(added.iter().cloned());
        (provider, removed, added)
    };
    // The monitor hears of each change as it happens: outside the listing's lock.
    for (_, device) in removed {
        provider.device_remove(&device);
    }
    for (_, device) in added {
        provider.device_add(&device);
    }
}

fn device(output: &AndroidUsbOutput) -> gst::Device {
    let mut properties = gst::Structure::builder("android").field("device.id", &output.id);
    if let Some(fd) = output.fd {
        properties = properties.field("usb.fd", fd);
    }
    glib::Object::builder::<Output>()
        .property("display-name", &output.name)
        .property("device-class", "Audio/Sink")
        .property("caps", gst::Caps::new_empty_simple("audio/x-raw"))
        .property("properties", properties.build())
        .build()
        .upcast()
}

pub(crate) fn register() -> Result<(), glib::BoolError> {
    gst::DeviceProvider::register(
        None,
        "rufinandroiddeviceprovider",
        gst::Rank::PRIMARY,
        OutputProvider::static_type(),
    )
}

glib::wrapper! {
    pub struct OutputProvider(ObjectSubclass<imp::OutputProvider>)
        @extends gst::DeviceProvider, gst::Object;
}

glib::wrapper! {
    pub struct Output(ObjectSubclass<imp::Output>) @extends gst::Device, gst::Object;
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct OutputProvider;

    #[glib::object_subclass]
    impl ObjectSubclass for OutputProvider {
        const NAME: &'static str = "RufinAndroidDeviceProvider";
        type Type = super::OutputProvider;
        type ParentType = gst::DeviceProvider;
    }

    impl ObjectImpl for OutputProvider {}
    impl GstObjectImpl for OutputProvider {}
    impl DeviceProviderImpl for OutputProvider {
        fn metadata() -> Option<&'static gst::subclass::DeviceProviderMetadata> {
            static DATA: OnceLock<gst::subclass::DeviceProviderMetadata> = OnceLock::new();
            Some(DATA.get_or_init(|| {
                gst::subclass::DeviceProviderMetadata::new(
                    "Android outputs",
                    "Sink/Audio",
                    "Lists the outputs Rufin can play to bit-perfect",
                    "Rufin contributors",
                )
            }))
        }

        fn probe(&self) -> Vec<gst::Device> {
            listing().outputs.iter().map(device).collect()
        }

        fn start(&self) -> Result<(), gst::LoggableError> {
            listing().started = Some((
                self.obj().upcast_ref::<gst::DeviceProvider>().downgrade(),
                Vec::new(),
            ));
            update();
            Ok(())
        }

        fn stop(&self) {
            listing().started = None;
        }
    }

    #[derive(Default)]
    pub struct Output;

    #[glib::object_subclass]
    impl ObjectSubclass for Output {
        const NAME: &'static str = "RufinAndroidOutput";
        type Type = super::Output;
        type ParentType = gst::Device;
    }

    impl ObjectImpl for Output {}
    impl GstObjectImpl for Output {}
    impl DeviceImpl for Output {
        /// Android's own routing: the engine drives the output itself only while it holds it.
        fn create_element(&self, name: Option<&str>) -> Result<gst::Element, gst::LoggableError> {
            gst::ElementFactory::make("rufinandroidaudiosink")
                .name_if_some(name)
                .build()
                .map_err(|error| gst::loggable_error!(gst::CAT_RUST, "{error}"))
        }
    }
}
