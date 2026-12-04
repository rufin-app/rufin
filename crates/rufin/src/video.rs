//! The sinks the players render a video's picture into, and the one the window draws.

use std::sync::{Arc, Mutex, Once};

use gstreamer as gst;
use gstreamer::prelude::*;
use gtk::{gdk, glib};

/// Each player's sink as the player holds it and the GTK sink inside, which has the picture.
#[derive(Default)]
struct Sinks(Mutex<Vec<(gst::Element, gst::Element)>>);

impl playback_gstreamer::PictureHost for Sinks {
    fn sink(&self) -> Result<gst::Element, String> {
        static REGISTER: Once = Once::new();
        REGISTER.call_once(|| {
            if let Err(error) = gstgtk4::plugin_register_static() {
                tracing::warn!(%error, "Could not register the GTK video sink");
            }
        });
        let picture = gst::ElementFactory::make("gtk4paintablesink")
            .build()
            .map_err(|error| error.to_string())?;
        // GTK draws the decoder's own textures when it has a GL context to share. The sink
        // hands its picture out on the main thread only.
        let (answer, shared) = std::sync::mpsc::channel();
        let asked = picture.clone();
        glib::MainContext::default().invoke(move || {
            let _ = answer.send(
                asked
                    .property::<gdk::Paintable>("paintable")
                    .property::<Option<gdk::GLContext>>("gl-context")
                    .is_some(),
            );
        });
        let shared = shared.recv().unwrap_or(false);
        let sink = shared
            .then(|| {
                gst::ElementFactory::make("glsinkbin")
                    .property("sink", &picture)
                    .build()
                    .ok()
            })
            .flatten()
            .unwrap_or_else(|| picture.clone());
        let mut sinks = self.0.lock().unwrap_or_else(|sinks| sinks.into_inner());
        sinks.push((sink.clone(), picture));
        Ok(sink)
    }

    fn show(&self, sink: Option<&gst::Element>) {
        let picture = sink.and_then(|sink| {
            let sinks = self.0.lock().unwrap_or_else(|sinks| sinks.into_inner());
            sinks
                .iter()
                .find(|(player, _)| player == sink)
                .map(|(_, picture)| picture.clone())
        });
        glib::MainContext::default().invoke(move || {
            ui::show_picture(
                picture.map(|picture| picture.property::<gdk::Paintable>("paintable")),
            );
        });
    }
}

/// What the playback backend renders pictures into.
pub(crate) fn picture_host() -> Arc<dyn playback_gstreamer::PictureHost> {
    Arc::new(Sinks::default())
}
