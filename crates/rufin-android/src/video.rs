//! The picture of what plays: each player's GL sink, and the one that draws into the
//! surface Kotlin holds.

use std::sync::{Arc, Mutex, OnceLock};

use gstreamer::{self as gst, prelude::*};
use gstreamer_gl::prelude::*;
use jni::{Env, objects::JObject};

#[allow(unsafe_code)]
#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(
        env: *mut std::ffi::c_void,
        surface: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn ANativeWindow_release(window: *mut std::ffi::c_void);
}

#[derive(Default)]
struct State {
    /// Kotlin's surface as an `ANativeWindow`, held until another replaces it; 0 is none.
    window: usize,
    /// The sink of the player whose picture shows.
    shown: Option<gst::Element>,
    /// The sink that draws into the window. Every other sink draws nowhere.
    drawing: Option<gst::Element>,
}

#[derive(Default)]
pub(crate) struct Pictures(Mutex<State>);

static PICTURES: OnceLock<Arc<Pictures>> = OnceLock::new();

pub(crate) fn host() -> Arc<Pictures> {
    Arc::clone(PICTURES.get_or_init(Arc::default))
}

impl Pictures {
    /// Gives the window to the shown sink once the sink that drew into it has let it go: a
    /// window takes one drawer at a time.
    #[allow(unsafe_code)]
    fn hand_over(state: &mut State) {
        let next = state.shown.clone().filter(|_| state.window != 0);
        if state.drawing == next {
            return;
        }
        if let Some(sink) = state.drawing.take()
            && let Some(overlay) = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
        {
            // SAFETY: no window is a handle a sink accepts at any time.
            unsafe { overlay.set_window_handle(0) };
            overlay.expose();
            // The sink lets go on its GL thread, which runs this after that.
            if let Some(context) = sink.property::<Option<gstreamer_gl::GLContext>>("context") {
                context.thread_add(|_| {});
            }
        }
        if let Some(sink) = next {
            if let Some(overlay) = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>() {
                // SAFETY: the window is a live `ANativeWindow` this module holds a reference
                // of until every sink has let it go.
                unsafe { overlay.set_window_handle(state.window) };
            }
            state.drawing = Some(sink);
        }
    }
}

impl playback_gstreamer::PictureHost for Pictures {
    fn sink(&self) -> Result<gst::Element, String> {
        gst::ElementFactory::make("glimagesink")
            // A phone's upright video says so in a tag.
            .property_from_str("rotate-method", "automatic")
            .build()
            .map_err(|error| error.to_string())
    }

    fn show(&self, sink: Option<&gst::Element>) {
        let mut state = self.0.lock().unwrap_or_else(|state| state.into_inner());
        state.shown = sink.cloned();
        Self::hand_over(&mut state);
    }
}

#[allow(
    deprecated,
    reason = "jni 0.22.4 generates AtomicBool::fetch_update calls"
)]
const _: jni::NativeMethod = jni::native_method! {
    java_type = "app.rufin.rufin.NativeHost",
    extern fn set_picture_surface(surface: android.view.Surface) -> void,
};

/// The surface pictures draw into from now on.
#[allow(unsafe_code)]
fn set_picture_surface<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    surface: JObject<'local>,
) -> jni::errors::Result<()> {
    if surface.is_null() {
        return Ok(());
    }
    // SAFETY: both are valid for this call, and the window is released when another replaces it.
    let window = unsafe {
        ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw().cast()) as usize
    };
    let pictures = host();
    let mut state = pictures.0.lock().unwrap_or_else(|state| state.into_inner());
    let previous = std::mem::replace(&mut state.window, 0);
    Pictures::hand_over(&mut state);
    if previous != 0 {
        // SAFETY: the reference `ANativeWindow_fromSurface` gave, which no sink uses now.
        unsafe { ANativeWindow_release(previous as *mut std::ffi::c_void) };
    }
    state.window = window;
    Pictures::hand_over(&mut state);
    Ok(())
}

#[allow(
    deprecated,
    reason = "jni 0.22.4 generates AtomicBool::fetch_update calls"
)]
const _: jni::NativeMethod = jni::native_method! {
    java_type = "app.rufin.rufin.NativeHost",
    extern fn redraw_picture() -> void,
};

/// Draws the picture again, at the size the surface has now: a paused video draws no frame
/// of its own.
fn redraw_picture<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<()> {
    let drawing = host()
        .0
        .lock()
        .unwrap_or_else(|state| state.into_inner())
        .drawing
        .clone();
    // A playing video draws its next frame at the surface's size by itself. Drawing here
    // holds the main thread, where its decoder hears of each frame it gave out.
    if let Some(overlay) = drawing
        .as_ref()
        .filter(|sink| sink.current_state() != gst::State::Playing)
        .and_then(|sink| sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>())
    {
        overlay.expose();
    }
    Ok(())
}
