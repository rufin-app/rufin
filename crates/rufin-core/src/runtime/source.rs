//! User intent and presentation for configured music sources.
//!
//! Provider configuration and lifecycle policy stay in Rufin and Sources. UI
//! sees only form values, settings-derived summaries, and one operation state.

use std::path::PathBuf;

#[cfg(feature = "bindings")]
uniffi::custom_type!(PathBuf, String, {
    remote,
    lower: |path| path.to_string_lossy().into_owned(),
    try_lift: |path| Ok(PathBuf::from(path)),
});
use std::sync::Arc;

use sources::{CredentialPreset, SourceId, SourceProgress, SourceProgressStage};

/// What a source's folder pairs hold, as the paths the server reports say.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LocalAccessStatus {
    /// The tracks whose path the server reports.
    pub total_track_count: usize,
    /// The tracks some pair holds.
    pub matched_track_count: usize,
    /// Each pair asked about, in its order.
    pub pairs: Vec<LocalFolderPairStatus>,
    /// The server folders to offer: the folder the paths share, then the folders it branches
    /// into when there are few.
    pub server_folders: Vec<ServerFolder>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LocalFolderPairStatus {
    /// The tracks this pair holds: those under its server folder and no longer one.
    pub track_count: usize,
    /// The first of them, as the server reports it.
    pub sample_source_path: Option<String>,
    /// Where that track would be: a path, or under a document tree the path inside it.
    pub sample_local_path: Option<String>,
    /// Whether the local folder is there and holds something.
    pub reachable: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ServerFolder {
    /// The folder as the server reports paths; empty takes each path as it is reported.
    pub path: String,
    pub track_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct SourceSummary {
    pub id: SourceId,
    pub kind: String,
    pub name: String,
    pub half_stars_enabled: bool,
    /// Whether a playlist can belong to this source, so the owner choice shows; file and peer
    /// sources make Rufin playlists.
    pub owns_playlists: bool,
    pub supports_playlist_public: bool,
    /// Whether a new playlist on it can be a smart playlist its server keeps.
    pub smart_playlists: bool,
    /// Rufin reads the files itself: albums come from tags and plays from Rufin's listens.
    pub file_library: bool,
    /// Whether lyrics can be kept beside the music files: a Local source, or a Navidrome or
    /// Subsonic server with a folder mapping.
    pub stores_lyrics_locally: bool,
    /// Whether its server last failed to connect and has not answered since. Tracks with a
    /// copy on this device still play.
    pub unreachable: bool,
}

/// The words of the setting that writes tags into files as they change, and of the button
/// that writes what Rufin already holds, with the question a client asks before that.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct TagWritesTexts {
    pub title: String,
    /// Names how many ratings still wait to be written, while any do.
    pub subtitle: String,
    /// Names the tip that says what the switch writes.
    pub tip_label: String,
    pub tip: String,
    pub stored_title: String,
    pub heading: String,
    pub body: String,
    pub confirm: String,
}

/// The setting's words with `waiting` ratings still to write. Every client asks before it
/// writes the stored values.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn tag_writes_texts(waiting: u64) -> TagWritesTexts {
    use localization::{tr, trn_with};
    TagWritesTexts {
        title: tr("Automatically write tags to files"),
        subtitle: if waiting > 0 {
            trn_with(
                "{count} rating is waiting to be written",
                "{count} ratings are waiting to be written",
                waiting,
                &[("count", &waiting.to_string())],
            )
        } else {
            tr("Values are written as they change")
        },
        tip_label: tr("About writing tags to files"),
        tip: [
            tr(
                "Ratings you change and the loudness and tempo Rufin measures are written to their files. Only values a source supports are written",
            ),
            tr(
                "While this is on nothing else is needed: “Write stored values” is only for what Rufin held before",
            ),
        ]
        .join("\n\n"),
        stored_title: tr("Write stored values"),
        heading: tr("Write Stored Values to Files?"),
        body: tr(
            "This will write the ratings and the measured loudness and tempo Rufin holds into your files. A tempo a file already states is kept. Only values a source supports are written.",
        ),
        confirm: tr("Write to Files"),
    }
}

/// What the row that writes the stored values says under its title: what it writes, or how
/// its last run on this device ended.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn stored_tags_subtitle(last_run: Option<crate::settings::StoredTagsRun>) -> String {
    use localization::{tr, tr_with};
    let ended = last_run.and_then(|run| {
        let at = crate::local_time::at(run.ended_unix_seconds)?;
        Some((run.completed, at.format("%-e %b, %R").ok()?.to_string()))
    });
    match ended {
        Some((true, date)) => tr_with("Last run completed on {date}", &[("date", &date)]),
        Some((false, date)) => tr_with("Last run on {date} did not finish", &[("date", &date)]),
        None => tr("Write the ratings and the measured loudness and tempo Rufin already holds"),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LocalFolder {
    /// Where the folder is read: under a sandbox, the path of its folder grant; a document
    /// folder's tree.
    pub path: String,
    /// The folder's own name.
    pub name: String,
    /// The folder on the host, which is the one the user chose; a document folder as the
    /// device names its storage ("SD card/Music").
    pub location: String,
    /// What the folder's files are listed under: the Folders page's id of it.
    pub root: String,
    /// It could not be read when it was last looked at.
    pub unavailable: bool,
    /// The system's file watch limit keeps it from being watched: its changes are found by
    /// the hourly walk.
    pub unwatched: bool,
}

/// An excluded folder as the clients name it: one under a document folder by where that
/// folder is and its path in it, any other as it was entered.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn excluded_folder_title(folders: Vec<LocalFolder>, excluded: String) -> String {
    folders
        .iter()
        .find_map(|folder| {
            let inside = excluded.strip_prefix(&folder.root)?;
            (folder.root.contains("://")).then(|| format!("{}/{inside}", folder.location))
        })
        .unwrap_or(excluded)
}

/// One pair of a source's folder mapping: the server's files under `server_folder` are under
/// `local_folder` on this device.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LocalFolderPair {
    /// A folder as the server reports paths. Empty takes each path as the server reports it.
    #[serde(default)]
    pub server_folder: String,
    /// A folder, or a document tree URI.
    pub local_folder: String,
    /// Under a document tree, the folder inside it, which a mapping saved with a local prefix
    /// keeps; a folder chosen anew has none.
    #[serde(default)]
    pub subfolder: String,
}

impl LocalFolderPair {
    pub(crate) fn library(&self) -> library::FolderPair {
        library::FolderPair {
            server_folder: self.server_folder.clone(),
            local_folder: self.local_folder.clone(),
            subfolder: self.subfolder.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct SourceLocalAccessSummary {
    pub source_id: SourceId,
    pub pairs: Vec<LocalFolderPair>,
    pub selected_music_folder_name: Option<String>,
    pub album_count: usize,
    pub track_count: usize,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ConfiguredSources {
    pub sources: Vec<SourceSummary>,
    pub selected_source_id: Option<SourceId>,
    /// How many ratings still wait to be written to files.
    pub ratings_waiting: u64,
    /// How the last run that wrote the stored values into the files ended.
    pub stored_tags_run: Option<crate::settings::StoredTagsRun>,
    pub local_folders: Vec<LocalFolder>,
    pub local_excluded_folders: Vec<PathBuf>,
    pub local_access: Vec<SourceLocalAccessSummary>,
    pub document_roots: Vec<sources::DocumentRoot>,
    /// What the offline row shows for the selected source.
    pub offline: OfflineState,
}

/// What the offline row shows: whether pages keep to what plays on this device, why, and the
/// words for it.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OfflineState {
    /// The switch: pages show only what plays here.
    pub on: bool,
    pub cause: OfflineCause,
    /// What the row says under its title, or nothing.
    pub subtitle: String,
    /// The row's title where it has no second line, as a menu item.
    pub label: String,
    /// What an empty page says while pages show only what plays here, or nothing while they
    /// show everything.
    pub empty: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum OfflineCause {
    /// Online.
    #[default]
    None,
    /// The person turned offline on: nothing leaves the device.
    Manual,
    /// The person turned offline off and the server is being asked.
    Checking,
    /// The server didn't answer and pages narrow by themselves.
    Unreachable,
    /// The server doesn't answer and the person shows the library whole.
    ShowingAll,
}

/// Whether the track a URI names, or the given or selected source, rates in half stars.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn source_half_stars_enabled(
    sources: ConfiguredSources,
    media_uri: String,
    source_id: Option<String>,
) -> bool {
    sources.half_stars_enabled(&media_uri, source_id.as_deref())
}

/// Whether lyrics search offers to keep server lyrics: automatic lyrics downloads are off, the
/// offer was not dismissed and a source keeps lyrics on a server.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn shows_lyrics_cache_prompt(
    application: crate::settings::ApplicationPreferences,
    sources: Vec<SourceSummary>,
) -> bool {
    !application.download_lyrics_automatically
        && !application.lyrics_cache_prompt_dismissed
        && sources.iter().any(|source| {
            library::SourceKind::parse(&source.kind) != Some(library::SourceKind::Local)
        })
}

/// Whether the choice between a server's recommendations and Rufin's is shown: a configured
/// source is a server that recommends.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn shows_server_recommendations(sources: Vec<SourceSummary>) -> bool {
    sources.iter().any(|source| {
        library::SourceKind::parse(&source.kind).is_some_and(library::SourceKind::recommends)
    })
}

impl ConfiguredSources {
    pub fn half_stars_enabled(&self, media_uri: &str, source_id: Option<&str>) -> bool {
        let uri_source = library::source_entity_parts(media_uri).map(|(source, _, _)| source);
        let source_id = source_id
            .or_else(|| uri_source.as_ref().map(SourceId::as_str))
            .or_else(|| self.selected_source_id.as_ref().map(SourceId::as_str));
        self.sources
            .iter()
            .find(|source| Some(source.id.as_str()) == source_id)
            .is_some_and(|source| source.half_stars_enabled)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct EditableSource {
    pub integration: bool,
    pub plex_settings: Option<sources::PlexSettingsInput>,
    pub file_settings: Option<sources::FileSourceSettings>,
    pub source: SourceSummary,
    pub credentials: CredentialPreset,
    pub emby_connect: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum SourceOperation {
    Idle,
    Adding {
        progress: SourceProgress,
    },
    Switching {
        target: SourceId,
        progress: SourceProgress,
    },
    Refreshing {
        source_id: SourceId,
        progress: SourceProgress,
    },
    Downloading {
        source_id: SourceId,
        progress: SourceProgress,
    },
    Failed {
        source_id: Option<SourceId>,
        message: String,
        add_form: bool,
    },
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SourceOperation {
    /// Whether the selected library is being replaced: pages that list a source wait for it.
    pub fn blocks_library(&self) -> bool {
        matches!(self, Self::Adding { .. } | Self::Switching { .. })
    }
}

pub fn source_progress_text(progress: &SourceProgress) -> String {
    let stage = match progress.stage {
        SourceProgressStage::Connecting => {
            return localization::tr("Connecting to music server...");
        }
        SourceProgressStage::Finalizing => return localization::tr("Preparing library..."),
        SourceProgressStage::Albums => localization::tr("Fetching albums"),
        SourceProgressStage::Tracks => localization::tr("Scanning tracks"),
        SourceProgressStage::Artists => localization::tr("Fetching artists"),
        SourceProgressStage::Genres => localization::tr("Fetching genres"),
        SourceProgressStage::Playlists => localization::tr("Fetching playlists"),
        SourceProgressStage::Home => localization::tr("Fetching Home"),
        SourceProgressStage::Artwork => localization::tr("Fetching artwork"),
        SourceProgressStage::Lyrics => localization::tr("Fetching lyrics"),
    };
    let completed = progress.completed.to_string();
    match progress.total {
        Some(total) if total > 0 => localization::tr_with(
            "{stage}: {completed} / {total}",
            &[
                ("stage", &stage),
                ("completed", &completed),
                ("total", &total.to_string()),
            ],
        ),
        // A walk that has only removed rows so far has counted nothing to show.
        _ if progress.completed == 0 => stage,
        _ => localization::tr_with(
            "{stage}: {completed}",
            &[("stage", &stage), ("completed", &completed)],
        ),
    }
}

pub fn source_download_text(progress: &SourceProgress) -> String {
    let message = match progress.stage {
        SourceProgressStage::Artwork => {
            localization::msgid("Downloading artwork... {count} checked")
        }
        SourceProgressStage::Lyrics => localization::msgid("Downloading lyrics... {count} checked"),
        _ => return source_progress_text(progress),
    };
    localization::tr_with(message, &[("count", &progress.completed.to_string())])
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn source_operation_text(operation: &SourceOperation) -> Option<String> {
    match operation {
        SourceOperation::Idle => None,
        SourceOperation::Downloading { progress, .. } => Some(source_download_text(progress)),
        SourceOperation::Adding { progress } | SourceOperation::Refreshing { progress, .. } => {
            Some(source_progress_text(progress))
        }
        SourceOperation::Switching { .. } => Some(localization::tr("Switching library...")),
        SourceOperation::Failed { message, .. } => Some(message.clone()),
    }
}

pub use sources::{DiscoveredServer, DiscoveryProvider};

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum DiscoveryStatus {
    Idle,
    Searching,
    Empty,
    Found(u64),
    Failed(String),
}

/// A server that answered on the local network, with the source kind that adds it.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct FoundServer {
    pub kind: String,
    pub name: String,
    pub address: String,
}

/// The user's music folder, and whether this process can read it. A sandbox knows the path
/// without having the folder, and the system's folder dialog then grants it.
pub fn music_folder() -> Option<(std::path::PathBuf, bool)> {
    // XDG_MUSIC_DIR names it outright, as a container's image does for its music volume.
    let named = std::env::var_os("XDG_MUSIC_DIR")
        .filter(|folder| !folder.is_empty())
        .map(std::path::PathBuf::from);
    let folder = match named {
        Some(folder) => folder,
        None => {
            let user_dirs = directories::UserDirs::new()?;
            user_dirs
                .audio_dir()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| user_dirs.home_dir().join("Music"))
        }
    };
    let readable = std::fs::read_dir(&folder).is_ok();
    Some((folder, readable))
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DiscoveryUpdate {
    pub provider: DiscoveryProvider,
    pub servers: Vec<DiscoveredServer>,
    pub status: DiscoveryStatus,
}

#[derive(serde::Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum SourceLoginEvent {
    Code {
        code: String,
        url: String,
    },
    OpenBrowser(String),
    Servers(Vec<sources::EmbyConnectServer>),
    #[serde(rename = "authorized")]
    Jellyfin(sources::JellyfinQuickConnectLogin),
    #[serde(rename = "authorized")]
    Plex(Box<sources::PlexLogin>),
    #[serde(rename = "authorized")]
    Files {
        settings: sources::FileSourceSettings,
        credentials: sources::FileCredentials,
    },
}

#[derive(serde::Deserialize)]
#[serde(tag = "method", content = "data", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum EmbyConnectLoginMethod {
    Password { username: String, password: String },
    Pin,
}

#[derive(serde::Deserialize)]
#[serde(tag = "method", content = "data", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum PlexLoginMethod {
    Browser,
    Password {
        username: String,
        password: String,
        verification_code: Option<String>,
    },
}

#[derive(Clone, Copy)]
pub enum PlaylistExport {
    Playlist(library::PlaylistKey),
    Smart(library::SmartPlaylistKey),
}

pub type SourceHandle = Arc<crate::source::SourceOwner>;

#[cfg(test)]
mod tests {
    use super::*;

    fn progress() -> SourceProgress {
        SourceProgress {
            stage: SourceProgressStage::Connecting,
            completed: 0,
            total: None,
        }
    }

    #[test]
    fn adding_and_switching_gate_the_selected_library() {
        assert!(
            SourceOperation::Adding {
                progress: progress()
            }
            .blocks_library()
        );
        assert!(
            SourceOperation::Switching {
                target: SourceId::new("target"),
                progress: progress(),
            }
            .blocks_library()
        );
        assert!(
            !SourceOperation::Refreshing {
                source_id: SourceId::new("selected"),
                progress: progress(),
            }
            .blocks_library()
        );
    }
}

/// The lines under a source's name in the source list: its provider and address, account and
/// music folder, then its cache and local file mapping. A Local source counts its folders.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn source_row_subtitle(
    source: SourceSummary,
    access: Option<SourceLocalAccessSummary>,
    credentials: Option<CredentialPreset>,
    status: Option<LocalAccessStatus>,
    local_folder_count: u64,
) -> String {
    use localization::{tr, tr_with, trn_with};
    let line = |parts: [String; 2]| {
        parts
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" - ")
    };
    let cache = access.as_ref().map_or_else(String::new, |access| {
        format!(
            "{}: {}, {}",
            tr("Cached"),
            localization::album_count_text(access.album_count as u64),
            localization::track_count_text(access.track_count as u64)
        )
    });
    let lines = if source.kind == "local" {
        let count = local_folder_count.to_string();
        [
            tr_with("Configured items: {count}", &[("count", &count)]),
            String::new(),
            cache,
        ]
    } else {
        let mapping = match (
            access.as_ref().filter(|access| !access.pairs.is_empty()),
            status,
        ) {
            (None, _) => tr("No local file mapping"),
            (Some(_), Some(status)) if status.total_track_count > 0 => {
                let matched = status.matched_track_count.to_string();
                let total = status.total_track_count.to_string();
                trn_with(
                    "Local file mapping: {matched} of {total} server path matches",
                    "Local file mapping: {matched} of {total} server paths match",
                    status.total_track_count as u64,
                    &[("matched", &matched), ("total", &total)],
                )
            }
            (Some(_), _) => tr("Local playback saved"),
        };
        let provider = source_kind_title(&source.kind).map_or_else(|| source.kind.clone(), tr);
        let (address, user) = credentials.map_or_else(Default::default, |credentials| {
            let user = Some(credentials.username)
                .filter(|username| !username.trim().is_empty())
                .map(|username| format!("{}: {username}", tr("User")))
                .unwrap_or_default();
            (credentials.server_url, user)
        });
        let folder = access
            .and_then(|access| access.selected_music_folder_name)
            .unwrap_or_else(|| tr("All Music"));
        [
            line([provider, address]),
            line([user, format!("{}: {folder}", tr("Music Folder"))]),
            line([cache, mapping]),
        ]
    };
    lines
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn source_kind_title(kind: &str) -> Option<&'static str> {
    use library::SourceKind;
    Some(match SourceKind::parse(kind)? {
        SourceKind::Jellyfin => localization::msgid("Jellyfin"),
        SourceKind::Emby => localization::msgid("Emby"),
        SourceKind::Plex => localization::msgid("Plex"),
        SourceKind::Navidrome => localization::msgid("Navidrome"),
        SourceKind::Subsonic => localization::msgid("OpenSubsonic"),
        SourceKind::Local => localization::msgid("Local"),
        SourceKind::Webdav => localization::msgid("WebDAV"),
        SourceKind::Smb => localization::msgid("SMB / Samba"),
        SourceKind::Peer => localization::msgid("Rufin Connect"),
        SourceKind::Plugin | SourceKind::Service => localization::msgid("Plugin"),
    })
}

pub fn source_kind_icon_name(kind: &str) -> Option<&'static str> {
    use library::SourceKind;
    Some(match SourceKind::parse(kind)? {
        SourceKind::Jellyfin => "app.rufin.rufin.source.jellyfin",
        SourceKind::Emby => "app.rufin.rufin.source.emby",
        SourceKind::Plex => "app.rufin.rufin.source.plex",
        SourceKind::Navidrome => "app.rufin.rufin.source.navidrome",
        SourceKind::Subsonic => "app.rufin.rufin.source.opensubsonic",
        SourceKind::Local => "app.rufin.rufin-symbolic",
        SourceKind::Webdav => "app.rufin.rufin.source.webdav",
        SourceKind::Smb => "app.rufin.rufin.source.smb",
        SourceKind::Peer => "rufin-phonelink-symbolic",
        SourceKind::Plugin | SourceKind::Service => "rufin-insert-object-symbolic",
    })
}
