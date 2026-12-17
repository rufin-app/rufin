//! The contract between Rufin's playback decisions and the engines that carry them out: the
//! `PlaybackBackend` trait with its commands and events, output facts, playback settings, and
//! the transport, controls and output views clients draw. It runs nothing itself; the queue and
//! its decisions are in `rufin-core`, the engines in `playback-gstreamer` and `playback-cast`.

#[cfg(feature = "bindings")]
uniffi::setup_scaffolding!();

mod backend;
mod listening;
mod output;
mod settings;
mod stream;
mod updates;
mod view;

pub use backend::*;
pub use library::{QueueProvenance, QueueRepeatMode, QueueRow, TrackReference};
pub use listening::*;
pub use output::*;
pub use settings::*;
pub use stream::*;
pub use updates::*;
pub use view::*;
