//! The Rust side of the Android client: the UniFFI exports Kotlin calls, the host that starts
//! the shared runtime inside the app, and Android integrations such as the media session,
//! document access and network state. Behavior belongs in `rufin-core`; this crate exposes it to
//! Kotlin. The Kotlin bindings are generated during the Android build.

#[cfg(target_os = "android")]
mod browse;
#[cfg(target_os = "android")]
mod discovery;
#[cfg(target_os = "android")]
mod documents;
#[cfg(target_os = "android")]
mod host;
#[cfg(target_os = "android")]
mod library;
#[cfg(target_os = "android")]
mod library_events;
#[cfg(target_os = "android")]
mod media_session;
#[cfg(target_os = "android")]
mod more;
#[cfg(target_os = "android")]
mod network;
#[cfg(target_os = "android")]
mod outputs;
#[cfg(target_os = "android")]
mod player;
#[cfg(target_os = "android")]
mod playlists;
#[cfg(target_os = "android")]
mod preferences;
#[cfg(target_os = "android")]
mod radio;
#[cfg(target_os = "android")]
mod storage;
#[cfg(target_os = "android")]
mod video;

uniffi::setup_scaffolding!();
#[cfg(target_os = "android")]
mod audio;
