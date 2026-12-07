use std::cell::{Cell, RefCell};
use std::time::Instant;

use gtk::glib;
use playback::{CurrentMediaId, PlaybackView, RemoteOutput};
use rufin_core::artwork::ArtworkBinding;

use localization::tr;
use rufin_core::route::Route;
use rufin_core::route::detail_links::{DetailLinks, track_artist_links};
use rufin_core::settings::presentation::now_playing_labels;

#[derive(Default)]
pub struct PlaybackState {
    /// The last session is still being restored, so nothing says the player or queue is empty.
    pub restoring: Cell<bool>,
    pub updating_controls: Cell<bool>,
    pub seek_pointer_active: Cell<bool>,
    pub volume_persist_source: RefCell<Option<glib::SourceId>>,
    /// This host's audio devices, as last listed.
    pub audio_outputs: RefCell<Vec<playback::AudioOutput>>,
    pub audio_output_refresh_running: tokio::sync::watch::Sender<bool>,
    /// What the held output does with the playing stream, for the check beside its switch.
    pub output_check: tokio::sync::watch::Sender<Option<String>>,
    /// The output being set up or checked, for its dialog.
    pub output_setup: tokio::sync::watch::Sender<Option<playback::OutputSetupView>>,
    pub audio_output_refreshed_at: Cell<Option<Instant>>,
    pub remote_output_options: RefCell<Vec<RemoteOutput>>,
}

pub struct NowPlayingPresentation {
    pub current: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artist_links: DetailLinks,
    pub album_links: DetailLinks,
    pub artwork: ArtworkBinding,
    pub meta: Vec<String>,
}

impl NowPlayingPresentation {
    /// What now playing shows; while the last session is `restoring` nothing says it is empty.
    pub fn new(player: Option<&PlaybackView>, restoring: bool) -> Self {
        let current = player.and_then(|player| player.transport.current.as_ref());
        let empty = |text: &str| if restoring { String::new() } else { tr(text) };
        let title = current
            .map(|entry| entry.row.track.metadata.title.clone())
            .unwrap_or_else(|| empty("Nothing playing"));
        let artist = current
            .map(|entry| entry.row.track.metadata.artist.clone())
            .unwrap_or_else(|| empty("Queue a track to begin"));
        let album = current
            .map(|entry| entry.row.track.metadata.album.clone())
            .unwrap_or_default();
        Self {
            current: current.is_some(),
            artist_links: current
                .map(|current| track_artist_links(&current.row.track))
                .unwrap_or_else(|| DetailLinks::text(&artist)),
            album_links: DetailLinks::route(
                &album,
                current.and_then(|current| {
                    // A station's name leads to the Radio page.
                    if current.live.is_some() {
                        return Some(Route::Radio);
                    }
                    current
                        .row
                        .track
                        .links
                        .album_media_uri
                        .clone()
                        .map(Route::AlbumDetail)
                }),
            ),
            artwork: current
                .and_then(|entry| entry.row.track.artwork_binding.as_deref())
                .map(ArtworkBinding::opaque)
                .unwrap_or_default(),
            meta: now_playing_labels(current, None),
            title,
            artist,
            album,
        }
    }
}

pub fn current_playback_track(player: Option<&PlaybackView>) -> Option<library::TrackView> {
    player?
        .transport
        .current
        .as_ref()
        .map(|entry| entry.row.track.clone())
}

pub fn current_playback_track_id(player: Option<&PlaybackView>) -> Option<String> {
    player?
        .transport
        .current
        .as_ref()
        .map(|entry| entry.row.track.media_uri.clone())
}

pub fn current_playback_media_id(player: Option<&PlaybackView>) -> Option<CurrentMediaId> {
    player?
        .transport
        .current
        .as_ref()
        .map(|current| current.id.clone())
}

pub fn playback_window_title(title: Option<&str>, artist: Option<&str>) -> String {
    title
        .into_iter()
        .chain(artist)
        .filter(|part| !part.trim().is_empty())
        .chain(std::iter::once(app_identity::DISPLAY_NAME))
        .collect::<Vec<_>>()
        .join(" · ")
}
