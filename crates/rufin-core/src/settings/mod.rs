//! Everything a person chooses and Rufin remembers between runs: the settings as they are
//! stored (`StoredSettings`) with their defaults, the handle that reads and saves them, and the
//! words clients show for them (`presentation`). Each setting field says what it does; `file`
//! lists every one a person chooses under its name in `rufin.toml`.

mod activity;
pub(crate) mod file;
mod player;
mod preferences;
pub use app::{
    AnalysisForm, AppearancePreferences, ApplicationPreferences, PlayerDisplayPreferences,
    StartQueue, StartRestore,
};
pub(crate) use player::BIT_PERFECT_PROCESSING_OFF;
pub use player::{
    AnalysisTexts, BitPerfectChoice, PlaybackRows, PlayerPreferenceOptions, PlayerPreferences,
    SettingsError, TransitionTexts, analysis_texts, bit_perfect_choice, playback_rows,
    transition_texts,
};
pub use preferences::{CommittedPreferences, PreferenceSubscription};
pub use rufin_connect::IrohRelay;
pub mod app;
pub mod context_menu;
pub mod layout;
mod library_lists;
pub mod presentation;
pub mod quick_mix;
pub mod right_panel;
pub mod shortcuts;
mod storage_reset;
pub(crate) use storage_reset::device_secrets;
pub use storage_reset::{StorageReset, StorageResetRequest};
mod sections;
pub use sections::SettingsSection;
mod secret_storage;
pub use secret_storage::{KeyringSecretStore, SecretStorageMode};
pub mod sidebar;
pub mod visualizer;
mod web_controller;
pub use web_controller::{ControllerSessionRecord, ControllerSettings, ControllerSignIn};

pub use app::{
    ExternalSiteLinkSettings, HomeBlockKind, HomeSectionKind, MixGenreSelection, MixSettings,
    Settings, SettingsHandle, default_home_blocks,
};
pub use context_menu::{ContextMenuItem, ContextMenuItemSettings, ContextMenuSettings};
pub use layout::{
    AccentPreference, DEFAULT_LEFT_SIDEBAR_WIDTH, DEFAULT_RIGHT_SIDEBAR_WIDTH,
    DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, LayoutProfile, LayoutSettings, LeftSidebarMode,
    LibraryField, LibraryLayout, LibraryListKey, LibraryListSettings, LibraryListSettingsEntry,
    MAX_LEFT_SIDEBAR_WIDTH, MAX_NARROW_LAYOUT_THRESHOLD, MAX_RESTORED_WINDOW_HEIGHT,
    MAX_RESTORED_WINDOW_WIDTH, MAX_RIGHT_SIDEBAR_WIDTH, MAX_TABLE_COLUMN_WIDTH,
    MIN_LEFT_SIDEBAR_WIDTH, MIN_NARROW_LAYOUT_THRESHOLD, MIN_RIGHT_SIDEBAR_WIDTH,
    MIN_TABLE_COLUMN_WIDTH, PaneStyle, RightSidebarMode, ThemePreference,
    available_detail_track_fields, available_grid_fields, available_row_fields,
    available_sort_fields, default_library_list_settings, library_column_sort,
    sanitized_window_size,
};
pub use sidebar::{
    HomeBlockOptions, HomeBlockRow, HomeSettings, MAX_HOME_BLOCK_ITEMS, MAX_HOME_BLOCK_ROWS,
    SearchSectionRow, SidebarPin, SidebarRouteItem, SidebarRouteItemSettings, SidebarSettings,
};

use parking_lot::Mutex;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};

use crate::scrobbling::Settings as ScrobblingSettings;
use app::Settings as UiSettings;
use playback::AudioQuality;
use secrets::{
    CachedSecretStore, ConfigSecretStore, SecretKey, SecretStore, SwitchableSecretStore,
};
use serde::{Deserialize, Serialize};
use sources::{SourceConfiguration, SourceId};
use tracing::warn;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Credential {
    Sealed {
        encrypted: String,
        #[serde(skip)]
        session: bool,
    },
    Legacy(String),
}

impl Credential {
    #[cfg(test)]
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self::Legacy(value.into())
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Sealed { encrypted, .. } => encrypted,
            Self::Legacy(reference) => reference,
        }
    }

    fn session(&self) -> bool {
        matches!(self, Self::Sealed { session: true, .. })
    }
}

pub(crate) fn fresh_source_id() -> Result<sources::SourceId, String> {
    random_identity("rufin-source-").map(sources::SourceId::new)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ConfiguredSource {
    #[serde(flatten)]
    pub(crate) configuration: SourceConfiguration,
    #[serde(
        default,
        alias = "credential_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) credential: Option<Credential>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) music_folder_id: Option<String>,
    /// Where the source's files are on this device, as folder pairs.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "saved_folder_pairs"
    )]
    pub(crate) local_access: Vec<crate::runtime::source::LocalFolderPair>,
}

/// The folder pairs of a source's mapping. A mapping saved before pairs, one folder with a
/// server and a local prefix, is the one pair it stands for.
fn saved_folder_pairs<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<crate::runtime::source::LocalFolderPair>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Pairs(Vec<crate::runtime::source::LocalFolderPair>),
        Rule {
            root_path: PathBuf,
            server_prefix: Option<String>,
            local_prefix: Option<String>,
        },
    }
    Ok(match Option::<Saved>::deserialize(deserializer)? {
        None => Vec::new(),
        Some(Saved::Pairs(pairs)) => pairs,
        Some(Saved::Rule {
            root_path,
            server_prefix,
            local_prefix,
        }) => {
            let pair = library::legacy_pair(
                &root_path.to_string_lossy(),
                server_prefix.as_deref(),
                local_prefix.as_deref(),
            );
            vec![crate::runtime::source::LocalFolderPair {
                server_folder: pair.server_folder,
                local_folder: pair.local_folder,
                subfolder: pair.subfolder,
            }]
        }
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SourceSettings {
    #[serde(default)]
    pub(crate) configured: Vec<ConfiguredSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) integrations: Vec<ConfiguredSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) selected_source_id: Option<SourceId>,
    /// How the tracks the Store holds of file sources group: whether by folder, and whether
    /// featured artists stand apart. None is the grouping of settings that never chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file_grouping: Option<[bool; 2]>,
    /// How the last run of "Write stored values" on this device ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stored_tags_run: Option<StoredTagsRun>,
}

/// A run that wrote the values Rufin holds into the files: when it ended, and whether it got
/// through all of them.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct StoredTagsRun {
    pub ended_unix_seconds: i64,
    pub completed: bool,
}

impl SourceSettings {
    pub(crate) fn connections(&self) -> impl Iterator<Item = &ConfiguredSource> {
        self.configured.iter().chain(&self.integrations)
    }
    pub(crate) fn connections_mut(&mut self) -> impl Iterator<Item = &mut ConfiguredSource> {
        self.configured.iter_mut().chain(&mut self.integrations)
    }
}

/// A room whose link lasts: its invite, the key it is hosted under, and what its host decided.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct KeptRoom {
    pub(crate) invite: String,
    pub(crate) key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) banned: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) control: bool,
    /// The room opens whenever Rufin starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) start: bool,
    /// The host handed the room to a member, who may host its link now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) handed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StoredSettings {
    #[serde(flatten)]
    pub ui: UiSettings,
    #[serde(default)]
    pub(crate) equalizer: crate::playback::EqualizerPreferences,
    #[serde(default)]
    pub(crate) scrobbling: ScrobblingSettings,
    #[serde(default)]
    pub(crate) scrobbling_secrets_present: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) scrobbling_credentials: std::collections::BTreeMap<String, Credential>,
    #[serde(default)]
    pub(crate) sources: SourceSettings,
    #[serde(default)]
    pub(crate) plugins: crate::plugins::PluginSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) iroh_relay: Option<rufin_connect::IrohRelay>,
    /// What the listener is called in rooms.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) room_name: String,
    /// What this device's key in each room is drawn from: the same in a room it comes back
    /// to, unrelated between rooms.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) room_identity: String,
    /// The avatar the listener picked for rooms, `set/avatar`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) room_avatar: String,
    /// The room this device opens again whenever it starts, at the same link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kept_room: Option<KeptRoom>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) secret_scope_id: String,
    #[serde(default)]
    pub(crate) jellyfin_device_id: String,
    #[serde(default)]
    visualizer_preset_bar_counts_updated: bool,
    /// The Home blocks this settings file has offered; one it has not is added on load.
    #[serde(default = "home_blocks_before_quick_mix")]
    home_blocks_known: Vec<library::HomeBlockKind>,
    /// Rises when a restore replaces the credentials kept outside the settings, so the feed
    /// tells it.
    #[serde(skip)]
    pub secrets_revision: u64,
    /// Rises when the web controller's token is replaced or the secret store switches, so the
    /// controller starts again with its token.
    #[serde(skip)]
    pub web_controller_token_revision: u64,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            ui: UiSettings::default(),
            equalizer: Default::default(),
            scrobbling: ScrobblingSettings::default(),
            scrobbling_secrets_present: false,
            scrobbling_credentials: Default::default(),
            sources: SourceSettings::default(),
            plugins: Default::default(),
            iroh_relay: None,
            room_name: String::new(),
            room_identity: String::new(),
            room_avatar: String::new(),
            kept_room: None,
            secret_scope_id: String::new(),
            jellyfin_device_id: String::new(),
            visualizer_preset_bar_counts_updated: true,
            home_blocks_known: library::HomeBlockKind::all().to_vec(),
            secrets_revision: 0,
            web_controller_token_revision: 0,
        }
    }
}

/// The Home blocks settings files offered before they recorded which ones they had.
fn home_blocks_before_quick_mix() -> Vec<library::HomeBlockKind> {
    library::HomeBlockKind::all()
        .into_iter()
        .filter(|kind| *kind != library::HomeBlockKind::QuickMix)
        .collect()
}

impl StoredSettings {
    /// Whether artwork and lyrics download automatically.
    pub(crate) fn automatic_downloads(&self) -> (bool, bool) {
        (
            self.ui.application.download_artwork_automatically,
            self.ui.application.download_lyrics_automatically,
        )
    }

    pub(crate) fn migrate_defaults(&mut self) {
        self.scrobbling.sanitize();
        if !self.visualizer_preset_bar_counts_updated {
            self.ui.visualizer.migrate_preset_bar_counts();
            self.visualizer_preset_bar_counts_updated = true;
        }
        self.ui.visualizer.migrate_named_presets();
        app::migrate_library_lists(&mut self.ui.library_lists);
        self.add_new_home_blocks();
        self.ui.sanitize();
        self.settle_server_recommendations();
    }

    /// EBU R128 and the seekbar waveform measured tracks before analysis had to be turned on:
    /// a file from before then that has either goes on measuring as tracks play. Returns
    /// whether that changed it.
    fn upgrade_analysis_form(&mut self) -> bool {
        let measured = self.ui.playback.loudness_normalization
            == playback::LoudnessNormalization::EbuR128
            || self.ui.player_display.seekbar_waveform_enabled;
        let application = &mut self.ui.application;
        let upgrade = measured && application.analysis_form == app::AnalysisForm::Off;
        if upgrade {
            application.analysis_form = app::AnalysisForm::AsYouPlay;
        }
        upgrade
    }

    /// A Home block added since this file was saved shows, in its default place among the
    /// shown ones; one the user removed stays removed.
    fn add_new_home_blocks(&mut self) {
        let all = library::HomeBlockKind::all();
        let blocks = &mut self.ui.application.home_blocks;
        for (place, kind) in all.iter().enumerate() {
            if self.home_blocks_known.contains(kind) {
                continue;
            }
            self.home_blocks_known.push(*kind);
            if blocks.contains(kind) {
                continue;
            }
            let at = blocks
                .iter()
                .rposition(|shown| all[..place].contains(shown))
                .map_or(0, |index| index + 1);
            blocks.insert(at, *kind);
        }
    }

    /// Server recommendations take half the picks once a Navidrome or Plex server, whose picks
    /// are good, is configured. Once set, the choice is the user's.
    fn settle_server_recommendations(&mut self) {
        let application = &mut self.ui.application;
        if application.server_recommendation_share.is_some() {
            return;
        }
        let recommends = self.sources.configured.iter().any(|source| {
            matches!(
                library::SourceKind::parse(&source.configuration.kind),
                Some(library::SourceKind::Navidrome | library::SourceKind::Plex)
            )
        });
        application.server_recommendation_share = recommends.then_some(50);
    }

    /// Whether `other` names the same scrobbling accounts and secrets; the switches may
    /// differ.
    pub(crate) fn same_scrobbling_accounts(&self, other: &Self) -> bool {
        self.scrobbling.same_accounts(&other.scrobbling)
            && other.scrobbling_credentials == self.scrobbling_credentials
            && other.scrobbling_secrets_present == self.scrobbling_secrets_present
            && other.ui.lastfm_api_key == self.ui.lastfm_api_key
            && other.secret_scope_id == self.secret_scope_id
            && other.secrets_revision == self.secrets_revision
    }

    pub(crate) fn scrobbling_runtime_settings(&self) -> ScrobblingSettings {
        let mut settings = self.scrobbling.clone();
        settings.lastfm.api_key = self.ui.lastfm_api_key.clone();
        settings
    }
}

/// Runs `pass` with the previous and the committed settings on every change while its owner
/// lives, as `features::follow` does for the Catalog's changes.
pub(crate) fn follow<T, Pass, Done>(
    runtime: &tokio::runtime::Handle,
    settings: &SettingsFile,
    owner: std::sync::Weak<T>,
    mut pass: Pass,
) -> tokio::task::AbortHandle
where
    T: Send + Sync + 'static,
    Pass: FnMut(Arc<T>, &StoredSettings, &StoredSettings) -> Done + Send + 'static,
    Done: std::future::Future<Output = ()> + Send,
{
    let mut committed = settings.changes();
    let mut previous = Arc::clone(&committed.borrow_and_update());
    runtime
        .spawn(async move {
            while committed.changed().await.is_ok() {
                let current = Arc::clone(&committed.borrow_and_update());
                let Some(owner) = owner.upgrade() else {
                    return;
                };
                pass(owner, &previous, &current).await;
                previous = current;
            }
        })
        .abort_handle()
}

#[derive(Clone)]
pub struct SettingsFile {
    /// The committed settings and every change, whichever writer made it: the one settings
    /// feed.
    committed: tokio::sync::watch::Sender<Arc<StoredSettings>>,
    path: Option<PathBuf>,
    config_dir: PathBuf,
    /// Held while a writer turns the committed settings into the next.
    writing: Arc<Mutex<()>>,
    persistence: Arc<Mutex<StoredSettings>>,
    edits: Arc<OnceLock<Result<mpsc::SyncSender<Self>, String>>>,
    persistence_error: tokio::sync::watch::Sender<Option<String>>,
    metered: Arc<std::sync::atomic::AtomicBool>,
    on_battery: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) secret_storage_fallbacks: (
        async_channel::Sender<KeyringSecretStore>,
        async_channel::Receiver<KeyringSecretStore>,
    ),
}

impl SettingsFile {
    /// The committed settings, now and after every change.
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<Arc<StoredSettings>> {
        self.committed.subscribe()
    }

    pub(crate) fn config_dir(&self) -> &Path {
        &self.config_dir
    }
    pub(crate) fn open(path: PathBuf) -> Result<Self, String> {
        let (mut value, mut changed) = read_startup_settings(&path)?;
        // A first start, and the first after a `settings.json`, writes the two files.
        changed |= !path.is_file();
        let read = value.clone();
        value.migrate_defaults();
        changed |= value != read;
        for recent in &mut value.ui.recent_search_results {
            if let Some(binding) = &mut recent.artwork_binding {
                let normalized = library::normalize_artwork_binding(binding)
                    .map_err(|error| error.to_string())?;
                if *binding != normalized {
                    *binding = normalized;
                    changed = true;
                }
            }
        }
        if value.jellyfin_device_id.trim().is_empty() {
            match random_identity("rufin-") {
                Ok(identity) => {
                    value.jellyfin_device_id = identity;
                    changed = true;
                }
                Err(error) => warn!(%error, "could not create a Jellyfin device identity"),
            }
        }
        if changed {
            if let Err(error) = write_settings(&path, None, &value) {
                warn!(%error, "could not save startup settings");
            }
        }
        Ok(Self {
            committed: tokio::sync::watch::channel(Arc::new(value.clone())).0,
            config_dir: path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            path: Some(path),
            writing: Arc::default(),
            persistence: Arc::new(Mutex::new(value)),
            edits: Arc::new(OnceLock::new()),
            persistence_error: tokio::sync::watch::channel(None).0,
            metered: Arc::default(),
            on_battery: Arc::default(),
            secret_storage_fallbacks: async_channel::unbounded(),
        })
    }

    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self::memory_at(PathBuf::from("."))
    }

    pub(crate) fn memory_at(config_dir: PathBuf) -> Self {
        let mut value = StoredSettings::default();
        value.migrate_defaults();
        value.jellyfin_device_id = random_identity("rufin-").unwrap_or_default();
        Self {
            path: None,
            committed: tokio::sync::watch::channel(Arc::new(value.clone())).0,
            config_dir,
            writing: Arc::default(),
            persistence: Arc::new(Mutex::new(value)),
            edits: Arc::new(OnceLock::new()),
            persistence_error: tokio::sync::watch::channel(None).0,
            metered: Arc::default(),
            on_battery: Arc::default(),
            secret_storage_fallbacks: async_channel::unbounded(),
        }
    }

    /// The committed settings.
    pub fn load(&self) -> Arc<StoredSettings> {
        self.committed.borrow().clone()
    }

    /// The committed settings as a reader holds them, without a copy.
    pub(crate) fn committed(&self) -> Committed {
        Committed(self.load())
    }

    pub(crate) fn equalizer_preset(
        &self,
        id: &str,
    ) -> Option<crate::playback::equalizer::SavedPreset> {
        self.committed
            .borrow()
            .equalizer
            .presets
            .iter()
            .find(|p| p.id == id)
            .cloned()
    }

    /// The quality streams are asked for on the network as it is now.
    pub(crate) fn stream_quality(&self) -> AudioQuality {
        self.committed.borrow().ui.stream_quality(self.metered())
    }

    /// Whether the device's network is metered, as mobile data is.
    pub(crate) fn metered(&self) -> bool {
        self.metered.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_metered(&self, metered: bool) {
        self.metered
            .store(metered, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the device runs on battery; only Android says so.
    pub(crate) fn on_battery(&self) -> bool {
        self.on_battery.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_on_battery(&self, on_battery: bool) {
        self.on_battery
            .store(on_battery, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn local_configuration(&self) -> Option<SourceConfiguration> {
        self.committed
            .borrow()
            .sources
            .configured
            .iter()
            .find(|source| source.configuration.is_local())
            .map(|source| source.configuration.clone())
    }

    /// Apply preferences immediately. The shared writer reports durable failures separately.
    pub(crate) fn edit<T>(
        &self,
        operation: impl FnOnce(&mut StoredSettings) -> Result<T, String>,
    ) -> Result<T, String> {
        let writer = if self.path.is_some() {
            Some(
                self.edits
                    .get_or_init(|| {
                        let (sender, receiver) = mpsc::sync_channel::<Self>(1);
                        std::thread::Builder::new()
                            .name("rufin-settings".into())
                            .spawn(move || {
                                while let Ok(file) = receiver.recv() {
                                    if let Err(error) = file.flush() {
                                        warn!(%error, "could not save settings");
                                    }
                                }
                            })
                            .map_err(|error| error.to_string())?;
                        Ok(sender)
                    })
                    .as_ref()
                    .map_err(Clone::clone)?,
            )
        } else {
            None
        };
        let _writing = self.writing.lock();
        let current = self.load();
        let mut next = StoredSettings::clone(&current);
        let output = operation(&mut next)?;
        next.prepare()?;
        if next != *current {
            // The writer saves what is committed, so it hears of the edit after it.
            self.committed.send_replace(Arc::new(next));
            if let Some(writer) = writer {
                match writer.try_send(self.clone()) {
                    Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        return Err("Settings writer stopped".into());
                    }
                }
            }
        }
        Ok(output)
    }

    /// Commits an edit once it is saved, or returns the error. The edit sees the committed
    /// settings and nothing commits between it and its publication.
    pub(crate) fn update<T>(
        &self,
        operation: impl FnOnce(&mut StoredSettings) -> Result<T, String>,
    ) -> Result<T, String> {
        let _writing = self.writing.lock();
        let current = self.load();
        let mut next = StoredSettings::clone(&current);
        let output = operation(&mut next)?;
        next.prepare()?;
        {
            let mut saved = self.persistence.lock();
            if next != *saved {
                self.persist(&saved, &next)?;
                *saved = next.clone();
            }
        }
        if next != *current {
            self.committed.send_replace(Arc::new(next));
        }
        Ok(output)
    }

    pub(crate) fn flush(&self) -> Result<(), String> {
        let mut saved = self.persistence.lock();
        let result = (|| {
            let next = self.load();
            if *next != *saved {
                self.persist(&saved, &next)?;
                *saved = StoredSettings::clone(&next);
            }
            Ok(())
        })();
        self.persistence_error
            .send_replace(result.as_ref().err().cloned());
        result
    }

    fn persist(&self, saved: &StoredSettings, value: &StoredSettings) -> Result<(), String> {
        self.path
            .as_ref()
            .map_or(Ok(()), |path| write_settings(path, Some(saved), value))
    }
}

impl StoredSettings {
    fn prepare(&mut self) -> Result<(), String> {
        self.ui.sanitize();
        self.settle_server_recommendations();
        let backup = &mut self.ui.application.backup;
        if backup.enabled
            && backup.schedule.frequency == crate::backup::format::BackupFrequency::Off
        {
            backup.schedule.frequency = crate::backup::format::BackupFrequency::Daily;
        }
        if backup.schedule.frequency != crate::backup::format::BackupFrequency::Off
            && backup.schedule.schedule_id.is_empty()
        {
            backup.schedule.schedule_id = random_identity("schedule-")?;
        }
        backup.schedule.retention = 2;
        backup.schedule.hour = backup.schedule.hour.min(23);
        backup.schedule.weekday = backup.schedule.weekday.min(6);
        Ok(())
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
#[derive(Clone)]
pub struct SettingsOwner {
    file: SettingsFile,
    secrets: Arc<SwitchableSecretStore>,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn iroh_relay(&self) -> rufin_connect::IrohRelay {
        self.file.load().iroh_relay.clone().unwrap_or_default()
    }

    pub fn set_iroh_relay(&self, relay: rufin_connect::IrohRelay) -> Result<(), SettingsError> {
        relay.validate().map_err(crate::string_error)?;
        self.file
            .update(|stored| {
                stored.iroh_relay = Some(relay);
                Ok(())
            })
            .map_err(Into::into)
    }
}

impl SettingsOwner {
    pub(crate) fn import_connect_relay(&self, url: String) -> Result<bool, String> {
        self.file.update(|stored| {
            stored.iroh_relay.get_or_insert(IrohRelay::Custom { url });
            Ok(())
        })?;
        Ok(self.file.path.is_some())
    }

    pub fn local_configuration(&self) -> Option<sources::SourceConfiguration> {
        self.file.local_configuration()
    }

    pub(crate) fn new(file: SettingsFile, secrets: Arc<SwitchableSecretStore>) -> Arc<Self> {
        Arc::new(Self { file, secrets })
    }

    pub(crate) fn file(&self) -> &SettingsFile {
        &self.file
    }

    pub(crate) fn secrets(&self) -> &Arc<SwitchableSecretStore> {
        &self.secrets
    }

    /// Writes restored settings. `credentials_changed` says the secrets they name were
    /// replaced, which the feed tells by a new `secrets_revision`. The revisions count on
    /// whatever the restore puts in their place.
    pub(crate) fn restore(
        &self,
        restore: impl FnOnce(&mut StoredSettings) -> Result<(), String>,
        credentials_changed: bool,
    ) -> Result<(), String> {
        self.file.update(|stored| {
            let revisions = (
                stored.secrets_revision,
                stored.web_controller_token_revision,
            );
            restore(stored)?;
            stored.secrets_revision = revisions.0 + u64::from(credentials_changed);
            stored.web_controller_token_revision = revisions.1;
            Ok(())
        })
    }
}

impl SettingsFile {
    /// Tells the feed that the web controller's token was replaced.
    pub(crate) fn web_controller_token_replaced(&self) -> Result<(), String> {
        self.edit(|stored| {
            stored.web_controller_token_revision += 1;
            Ok(())
        })
    }
}

impl SettingsOwner {
    pub fn persistence_errors(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.file.persistence_error.subscribe()
    }

    /// Finish pending preference saves before shutdown or export.
    pub fn flush(&self) -> Result<(), String> {
        self.file.flush()
    }

    /// The committed settings, now and after every change, whichever writer made it.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<Arc<StoredSettings>> {
        self.file.changes()
    }

    /// The committed settings, shared rather than copied.
    pub fn load(&self) -> Committed {
        self.file.committed()
    }

    pub fn visualizer_render_settings(&self) -> (u32, visualizer::VisualizerAppearance) {
        let stored = self.file.load();
        (
            stored.ui.visualizer.fps_limit,
            stored.ui.visualizer.appearance.clone(),
        )
    }

    pub fn set_pinned(&self, pin: SidebarPin, pinned: bool) -> Result<bool, String> {
        self.file
            .update(|stored| Ok(stored.ui.sidebar.set_pinned(pin, pinned)))
    }

    pub fn save_view(&self, saved: SidebarPin) -> Result<bool, String> {
        self.file
            .update(|stored| Ok(stored.ui.sidebar.save_view(saved)))
    }

    pub fn pin_first(&self, pin: SidebarPin) -> Result<bool, String> {
        self.file
            .update(|stored| Ok(stored.ui.sidebar.pin_first(pin)))
    }

    pub fn set_route_visible(&self, item: SidebarRouteItem, visible: bool) -> Result<bool, String> {
        self.file
            .update(|stored| Ok(stored.ui.sidebar.set_route_visible(item, visible)))
    }

    pub fn move_route(&self, item: SidebarRouteItem, delta: isize) -> Result<bool, String> {
        self.file
            .update(|stored| Ok(stored.ui.sidebar.move_route(item, delta)))
    }

    pub fn remember_search_result(&self, result: app::RecentSearchResult) -> Result<bool, String> {
        if self.file.load().ui.recent_search_results.first() == Some(&result) {
            return Ok(false);
        }
        self.file
            .update(|stored| Ok(stored.ui.remember_search_result(result)))
    }

    pub fn remove_search_result(
        &self,
        kind: app::RecentSearchKind,
        media_uri: &str,
    ) -> Result<bool, String> {
        self.file.update(|stored| {
            let previous = stored.ui.recent_search_results.len();
            stored
                .ui
                .recent_search_results
                .retain(|result| result.kind != kind || result.media_uri != media_uri);
            Ok(previous != stored.ui.recent_search_results.len())
        })
    }

    pub fn clear_search_results(&self) -> Result<bool, String> {
        self.file.update(|stored| {
            let changed = !stored.ui.recent_search_results.is_empty();
            stored.ui.recent_search_results.clear();
            Ok(changed)
        })
    }

    pub fn reorder_pin(&self, moved: &SidebarPin, target: &SidebarPin) -> Result<bool, String> {
        self.file.update(|stored| {
            let Some(after) = stored.ui.sidebar.pin_drop_after(moved, target) else {
                return Ok(false);
            };
            Ok(stored.ui.sidebar.reorder_pin(moved, target, after))
        })
    }

    /// Apply an edit now; durable failures are published through `persistence_errors`.
    pub fn update_preferences(
        &self,
        edit: impl FnOnce(&mut UiSettings) -> Result<(), String>,
    ) -> Result<(), String> {
        self.file.edit(move |stored| edit(&mut stored.ui))
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    /// The Home blocks as the block editor lists them.
    pub fn home_block_rows(&self) -> Vec<sidebar::HomeBlockRow> {
        let stored = self.file.load();
        let application = &stored.ui.application;
        sidebar::home_block_rows(&application.home_blocks, &application.home)
    }

    /// The size of Home's cards and rows.
    pub fn set_home_size(&self, size: layout::DisplaySize) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                let home = &mut stored.ui.application.home;
                Ok(std::mem::replace(&mut home.size, size) != size)
            })
            .map_err(Into::into)
    }

    /// Gives Home and every list `size`; a page changed afterwards keeps its own.
    pub fn set_page_size(&self, size: layout::DisplaySize) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                let ui = &mut stored.ui;
                let mut changed = std::mem::replace(&mut ui.application.home.size, size) != size;
                for key in LibraryListKey::all() {
                    let mut list = ui.library_list(key);
                    if list.display.size == size {
                        continue;
                    }
                    list.display.size = size;
                    changed = true;
                    match ui.library_lists.iter_mut().find(|entry| entry.key == key) {
                        Some(entry) => entry.settings = list,
                        None => ui.library_lists.push(LibraryListSettingsEntry {
                            key,
                            settings: list,
                        }),
                    }
                }
                Ok(changed)
            })
            .map_err(Into::into)
    }

    /// The space between Home's cards and columns.
    pub fn set_home_spacing(&self, spacing: layout::DisplaySpacing) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                let home = &mut stored.ui.application.home;
                Ok(std::mem::replace(&mut home.spacing, spacing) != spacing)
            })
            .map_err(Into::into)
    }

    /// How many items a Home block lists.
    pub fn set_home_block_items(
        &self,
        block: library::HomeBlockKind,
        items: u8,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                let home = &mut stored.ui.application.home;
                Ok(home.edit_block(block, |options| options.items = items))
            })
            .map_err(Into::into)
    }

    /// The rows a Home block's columns stack; unset shows tracks as two rows and albums as cards.
    pub fn set_home_block_rows(
        &self,
        block: library::HomeBlockKind,
        rows: Option<u8>,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                let home = &mut stored.ui.application.home;
                Ok(home.edit_block(block, |options| options.rows = rows))
            })
            .map_err(Into::into)
    }

    pub fn set_home_block_visible(
        &self,
        block: library::HomeBlockKind,
        visible: bool,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::set_shown(
                    &mut stored.ui.application.home_blocks,
                    &library::HomeBlockKind::all(),
                    block,
                    visible,
                ))
            })
            .map_err(Into::into)
    }

    pub fn move_home_block(
        &self,
        block: library::HomeBlockKind,
        delta: i32,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::move_shown(
                    &mut stored.ui.application.home_blocks,
                    block,
                    delta as isize,
                ))
            })
            .map_err(Into::into)
    }

    pub fn reorder_home_block(
        &self,
        source: library::HomeBlockKind,
        target: library::HomeBlockKind,
        after: bool,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::reorder_shown(
                    &mut stored.ui.application.home_blocks,
                    source,
                    target,
                    after,
                ))
            })
            .map_err(Into::into)
    }

    /// Search's sections as the section editor lists them.
    pub fn search_section_rows(&self) -> Vec<sidebar::SearchSectionRow> {
        sidebar::search_section_rows(&self.file.load().ui.application.search_sections)
    }

    pub fn set_search_section_visible(
        &self,
        section: library::SearchSection,
        visible: bool,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::set_shown(
                    &mut stored.ui.application.search_sections,
                    &library::SearchSection::ALL,
                    section,
                    visible,
                ))
            })
            .map_err(Into::into)
    }

    pub fn move_search_section(
        &self,
        section: library::SearchSection,
        delta: i32,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::move_shown(
                    &mut stored.ui.application.search_sections,
                    section,
                    delta as isize,
                ))
            })
            .map_err(Into::into)
    }

    pub fn reorder_search_section(
        &self,
        source: library::SearchSection,
        target: library::SearchSection,
        after: bool,
    ) -> Result<bool, SettingsError> {
        self.file
            .update(|stored| {
                Ok(sidebar::reorder_shown(
                    &mut stored.ui.application.search_sections,
                    source,
                    target,
                    after,
                ))
            })
            .map_err(Into::into)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_download_location(
        &self,
        source_id: SourceId,
        location: Option<crate::downloads::DownloadDirectory>,
    ) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.set_download_location(source_id, location);
            Ok(())
        })
        .map_err(Into::into)
    }
}

impl SettingsOwner {}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_download_quality(
        &self,
        source_id: SourceId,
        quality: sources::AudioQuality,
    ) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.set_download_quality(source_id, quality);
            Ok(())
        })
        .map_err(Into::into)
    }
}

pub(crate) fn platform_secret_store(file: &SettingsFile) -> Arc<dyn SecretStore> {
    let settings = file.load();
    let config_dir = file.config_dir();
    match settings.ui.application.secret_storage_mode {
        SecretStorageMode::ConfigFile => Arc::new(CachedSecretStore::new(Arc::new(
            ConfigSecretStore::with_scope(
                config_dir.join("secrets.json"),
                settings.secret_scope_id.clone(),
            ),
        ))),
        SecretStorageMode::SystemKeyring => {
            Arc::new(secret_storage::KeyringSecretStore::new(file.clone()))
        }
    }
}

fn system_keyring_secret_store(scope_id: &str) -> Arc<dyn SecretStore> {
    match secrets::SystemKeyringStore::new(scope_id.to_string()) {
        Ok(store) => Arc::new(store),
        Err(error) => Arc::new(secrets::UnavailableSecretStore::new(error.to_string())),
    }
}

pub(crate) fn provider_secret_key(reference: &Credential) -> SecretKey {
    SecretKey::provider_token(reference.as_str())
}

pub(crate) fn backup_password_key() -> SecretKey {
    SecretKey::namespaced("backup", "password", "Rufin scheduled backup password")
}

pub(crate) fn backup_password_store(
    settings: &StoredSettings,
    config_dir: &Path,
) -> Arc<dyn SecretStore> {
    match settings.ui.application.secret_storage_mode {
        SecretStorageMode::ConfigFile => Arc::new(ConfigSecretStore::with_scope(
            config_dir.join("backup-password.json"),
            settings.secret_scope_id.clone(),
        )),
        SecretStorageMode::SystemKeyring => system_keyring_secret_store(&settings.secret_scope_id),
    }
}

fn settings_encryption_key() -> SecretKey {
    SecretKey::namespaced(
        "settings",
        "encryption-key",
        "Rufin settings encryption key",
    )
}

/// An age key Rufin keeps. New keys are post-quantum; an X25519 key made before age deprecated
/// it still opens what was sealed to it.
#[derive(Clone)]
pub(crate) enum AgeKey {
    PostQuantum(age::pq::Identity),
    X25519(age::x25519::Identity),
}

impl AgeKey {
    pub(crate) fn generate() -> Self {
        Self::PostQuantum(age::pq::Identity::generate())
    }

    fn is_post_quantum(&self) -> bool {
        matches!(self, Self::PostQuantum(_))
    }

    pub(crate) fn text(&self) -> String {
        use age::secrecy::ExposeSecret as _;
        match self {
            Self::PostQuantum(key) => key.to_string().expose_secret().to_owned(),
            Self::X25519(key) => key.to_string().expose_secret().to_owned(),
        }
    }

    pub(crate) fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let recipient: Box<dyn age::Recipient> = match self {
            Self::PostQuantum(key) => Box::new(key.to_public()),
            Self::X25519(key) => Box::new(key.to_public()),
        };
        let mut output = age::Encryptor::with_recipients(std::iter::once(recipient.as_ref()))
            .map_err(|error| error.to_string())?
            .wrap_output(Vec::new())
            .map_err(|error| error.to_string())?;
        output.write_all(bytes).map_err(|error| error.to_string())?;
        output.finish().map_err(|error| error.to_string())
    }

    /// Opens what was sealed to any of `keys`.
    pub(crate) fn open(keys: &[AgeKey], bytes: &[u8]) -> Result<Vec<u8>, String> {
        use std::io::Read as _;
        let mut input = age::Decryptor::new(bytes)
            .map_err(|error| error.to_string())?
            .decrypt(keys.iter().map(|key| match key {
                Self::PostQuantum(key) => key as &dyn age::Identity,
                Self::X25519(key) => key as &dyn age::Identity,
            }))
            .map_err(|error| error.to_string())?;
        let mut plain = Vec::new();
        input
            .read_to_end(&mut plain)
            .map_err(|error| error.to_string())?;
        Ok(plain)
    }
}

impl std::str::FromStr for AgeKey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.starts_with("AGE-SECRET-KEY-PQ-") {
            text.parse().map(Self::PostQuantum)
        } else {
            text.parse().map(Self::X25519)
        }
        .map_err(|error: &str| error.to_string())
    }
}

/// Whether `encrypted` was sealed to an X25519 key.
fn sealed_to_x25519(encrypted: &str) -> bool {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(encrypted)
        .ok()
        .and_then(|bytes| {
            age::Decryptor::new(bytes.as_slice())
                .ok()?
                .has_recipient_stanza_tag("X25519")
        })
        .unwrap_or(false)
}

fn load_settings_key(secrets: &dyn SecretStore) -> Result<Option<Vec<AgeKey>>, String> {
    secrets
        .load_secret(&settings_encryption_key())
        .map_err(|error| error.to_string())?
        .map(|value| value.lines().map(str::parse).collect())
        .transpose()
}

fn save_settings_key(secrets: &dyn SecretStore, keys: &[AgeKey]) -> Result<(), String> {
    let text = keys.iter().map(AgeKey::text).collect::<Vec<_>>().join("\n");
    secrets
        .save_secret(&settings_encryption_key(), &text)
        .map_err(|error| error.to_string())
}

/// The settings key: the post-quantum key credentials are sealed to first, then the X25519 key
/// older credentials were sealed to. That key is never dropped: a copy of the settings written
/// before they were resealed, a backup or another process can bring them back.
fn settings_key(secrets: &dyn SecretStore, create: bool) -> Result<Vec<AgeKey>, String> {
    match load_settings_key(secrets)? {
        Some(keys) if !create || keys.first().is_some_and(AgeKey::is_post_quantum) => {
            return Ok(keys);
        }
        None if !create => return Err("Saved credentials are locked or unavailable".into()),
        _ => {}
    }
    static CREATION: Mutex<()> = Mutex::new(());
    let _creation = CREATION.lock();
    let mut keys = load_settings_key(secrets)?.unwrap_or_default();
    if !keys.first().is_some_and(AgeKey::is_post_quantum) {
        keys.insert(0, AgeKey::generate());
        save_settings_key(secrets, &keys)?;
    }
    Ok(keys)
}

fn seal_secret(secrets: &dyn SecretStore, value: &str) -> Result<String, String> {
    use base64::Engine as _;
    let keys = settings_key(secrets, true)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(keys[0].seal(value.as_bytes())?))
}

pub(crate) fn seal_credential(
    secrets: &dyn SecretStore,
    value: &str,
) -> Result<Credential, String> {
    Ok(Credential::Sealed {
        encrypted: seal_secret(secrets, value)?,
        session: !secrets.is_persistent(),
    })
}

pub(crate) fn load_provider_secret(
    secrets: &dyn SecretStore,
    credential: &Credential,
) -> Result<Option<String>, String> {
    use base64::Engine as _;
    let Credential::Sealed { encrypted, .. } = credential else {
        return secrets
            .load_secret(&provider_secret_key(credential))
            .map_err(|error| error.to_string());
    };
    let keys = settings_key(secrets, false)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encrypted)
        .map_err(|error| error.to_string())?;
    String::from_utf8(AgeKey::open(&keys, &bytes)?)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn scrobbling_secrets_present(settings: &ScrobblingSettings) -> bool {
    crate::scrobbling::secret_descriptors(settings)
        .iter()
        .any(|descriptor| !descriptor.value(settings).trim().is_empty())
}

pub(crate) fn scrobbling_secret_key(descriptor: &crate::scrobbling::SecretDescriptor) -> SecretKey {
    SecretKey::namespaced(
        descriptor.namespace(),
        &descriptor.kind(),
        descriptor.label(),
    )
}

pub(crate) fn read_scrobbling(
    stored: &StoredSettings,
    secrets: &dyn SecretStore,
) -> Result<ScrobblingSettings, String> {
    let mut settings = stored.scrobbling_runtime_settings();
    for descriptor in crate::scrobbling::secret_descriptors(&settings) {
        if let Some(credential) = stored.scrobbling_credentials.get(&descriptor.kind()) {
            let value = load_provider_secret(secrets, credential)?.unwrap_or_default();
            descriptor.set(&mut settings, value);
        } else if stored.scrobbling_secrets_present && descriptor.value(&settings).is_empty() {
            let value = secrets
                .load_secret(&scrobbling_secret_key(&descriptor))
                .map_err(|error| error.to_string())?
                .unwrap_or_default();
            descriptor.set(&mut settings, value);
        }
    }
    settings.sanitize();
    Ok(settings)
}

pub(crate) fn store_scrobbling(
    stored: &mut StoredSettings,
    secrets: &dyn SecretStore,
    input: &ScrobblingSettings,
) -> Result<(), String> {
    let mut input = input.clone();
    input.sanitize();
    let descriptors = crate::scrobbling::secret_descriptors(&input);
    // The secrets of servers that are gone go with them.
    stored.scrobbling_credentials.retain(|kind, _| {
        descriptors
            .iter()
            .any(|descriptor| descriptor.kind() == *kind)
    });
    for descriptor in descriptors {
        let kind = descriptor.kind();
        let value = descriptor.value(&input);
        if value.is_empty() {
            stored.scrobbling_credentials.remove(&kind);
        } else if stored
            .scrobbling_credentials
            .get(&kind)
            .and_then(|credential| load_provider_secret(secrets, credential).ok().flatten())
            .as_deref()
            != Some(value)
        {
            // A saved credential that no longer opens is replaced like any other.
            let credential = seal_credential(secrets, value)?;
            stored.scrobbling_credentials.insert(kind, credential);
        }
        descriptor.set(&mut input, String::new());
    }
    stored.ui.lastfm_api_key = input.lastfm.api_key.clone();
    input.lastfm.api_key.clear();
    stored.scrobbling = input;
    stored.scrobbling_secrets_present = false;
    Ok(())
}

pub(crate) fn persist_scrobbling_settings(
    file: &SettingsFile,
    secrets: &Arc<SwitchableSecretStore>,
    input: &ScrobblingSettings,
    scope: &str,
) -> Result<(), String> {
    let mut prepared = StoredSettings::clone(&file.load());
    store_scrobbling(&mut prepared, secrets.as_ref(), input)?;
    file.update(|stored| {
        if stored.secret_scope_id != scope {
            return Err("credential storage was reset".into());
        }
        // Switches commit through their own edit, which may have landed meanwhile.
        let mut scrobbling = prepared.scrobbling;
        let kept = &stored.scrobbling;
        for (account, kept) in [
            (&mut scrobbling.lastfm, &kept.lastfm),
            (&mut scrobbling.librefm, &kept.librefm),
        ] {
            account.enabled = kept.enabled;
            account.now_playing_enabled = kept.now_playing_enabled;
        }
        scrobbling.listenbrainz.enabled = kept.listenbrainz.enabled;
        scrobbling.listenbrainz.now_playing_enabled = kept.listenbrainz.now_playing_enabled;
        for server in &mut scrobbling.servers {
            if let Some(kept) = kept.server(&server.id) {
                server.enabled = kept.enabled;
                server.now_playing_enabled = kept.now_playing_enabled;
            }
        }
        stored.scrobbling = scrobbling;
        stored.scrobbling_credentials = prepared.scrobbling_credentials;
        stored.scrobbling_secrets_present = false;
        stored.ui.lastfm_api_key = prepared.ui.lastfm_api_key;
        Ok(())
    })
}

pub(crate) fn load_scrobbling_settings(
    file: &SettingsFile,
    secrets: &Arc<SwitchableSecretStore>,
) -> ScrobblingSettings {
    let current = file.load();
    match read_scrobbling(&current, secrets.as_ref()) {
        Ok(settings) => {
            if current.scrobbling_secrets_present || scrobbling_secrets_present(&current.scrobbling)
            {
                let mut migrated = StoredSettings::clone(&current);
                if let Err(error) = store_scrobbling(&mut migrated, secrets.as_ref(), &settings)
                    .and_then(|()| {
                        file.update(|stored| {
                            if stored.scrobbling == current.scrobbling
                                && stored.scrobbling_credentials == current.scrobbling_credentials
                            {
                                stored.scrobbling_credentials = migrated.scrobbling_credentials;
                                stored.scrobbling = migrated.scrobbling;
                                stored.scrobbling_secrets_present = false;
                            }
                            Ok(())
                        })
                    })
                {
                    warn!(%error, "could not migrate saved scrobbling credentials");
                }
            }
            settings
        }
        Err(error) => {
            warn!(%error, "could not load saved scrobbling credentials");
            current.scrobbling_runtime_settings()
        }
    }
}

/// Reseals credentials sealed to the settings key's X25519 key under its post-quantum key.
fn reseal_credentials(file: &SettingsFile, secrets: &dyn SecretStore) -> Result<(), String> {
    let Some(keys) = load_settings_key(secrets)? else {
        return Ok(());
    };
    if keys.iter().all(AgeKey::is_post_quantum) {
        return Ok(());
    }
    let mut resealed = std::collections::BTreeMap::new();
    let stored = file.load();
    let sealed = stored
        .sources
        .connections()
        .filter_map(|source| source.credential.as_ref())
        .chain(stored.scrobbling_credentials.values());
    for credential in sealed {
        let Credential::Sealed { encrypted, .. } = credential else {
            continue;
        };
        if !sealed_to_x25519(encrypted) || resealed.contains_key(encrypted) {
            continue;
        }
        // A credential that no longer opens is asked for again, as before.
        let next = match load_provider_secret(secrets, credential) {
            Ok(value) => Some(seal_secret(secrets, &value.unwrap_or_default())?),
            Err(error) => {
                warn!(%error, "could not open a saved credential to reseal it");
                None
            }
        };
        resealed.insert(encrypted.clone(), next);
    }
    file.update(|stored| {
        let sealed = stored
            .sources
            .connections_mut()
            .filter_map(|source| source.credential.as_mut())
            .chain(stored.scrobbling_credentials.values_mut());
        for credential in sealed {
            if let Credential::Sealed { encrypted, .. } = credential
                && let Some(Some(next)) = resealed.get(encrypted.as_str())
            {
                *encrypted = next.clone();
            }
        }
        Ok(())
    })
}

/// Seals credentials saved before they were sealed, and reseals those sealed to an X25519 key.
pub(crate) fn migrate_credentials(
    file: &SettingsFile,
    secrets: &dyn SecretStore,
) -> Result<(), String> {
    reseal_credentials(file, secrets)?;
    let mut replacements = std::collections::BTreeMap::new();
    for source in file.load().sources.connections() {
        if let Some(Credential::Legacy(reference)) = &source.credential {
            if !replacements.contains_key(reference) {
                let value = secrets
                    .load_secret(&SecretKey::provider_token(reference))
                    .map_err(|error| error.to_string())?;
                let credential = value
                    .as_deref()
                    .map(|value| seal_credential(secrets, value))
                    .transpose()?;
                replacements.insert(reference.clone(), credential);
            }
        }
    }
    if replacements.is_empty() {
        return Ok(());
    }
    file.update(|stored| {
        for source in stored.sources.connections_mut() {
            if let Some(Credential::Legacy(reference)) = &source.credential {
                if let Some(credential) = replacements.get(reference) {
                    source.credential = credential.clone();
                }
            }
        }
        Ok(())
    })?;
    if secrets.is_persistent() {
        for reference in replacements.keys() {
            if let Err(error) = secrets.delete_secret(&SecretKey::provider_token(reference)) {
                warn!(%error, "could not remove migrated source credential");
            }
        }
    }
    Ok(())
}

pub(crate) fn random_identity(prefix: &str) -> Result<String, String> {
    use std::fmt::Write as _;

    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    let mut value = String::with_capacity(prefix.len() + bytes.len() * 2);
    value.push_str(prefix);
    for byte in bytes {
        write!(&mut value, "{byte:02x}").map_err(|error| error.to_string())?;
    }
    Ok(value)
}
fn replace_setting(
    root: &mut serde_json::Value,
    path: &[String],
    value: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let (key, parents) = path.split_last().unwrap();
    let parent = parents.iter().fold(root, |parent, key| &mut parent[key]);
    let fields = parent.as_object_mut().unwrap();
    match value {
        Some(value) => fields.insert(key.clone(), value),
        None => fields.remove(key),
    }
}

fn recover_setting(
    accepted: &mut serde_json::Value,
    path: Vec<String>,
    value: &serde_json::Value,
    unsupported: &mut Vec<Vec<String>>,
) {
    let previous = replace_setting(accepted, &path, Some(value.clone()));
    if serde_json::from_value::<StoredSettings>(accepted.clone()).is_ok() {
        return;
    }
    let recover_children = previous.as_ref().is_some_and(serde_json::Value::is_object);
    replace_setting(accepted, &path, previous);
    if recover_children && let Some(fields) = value.as_object() {
        for (key, value) in fields {
            let mut child = path.clone();
            child.push(key.clone());
            recover_setting(accepted, child, value, unsupported);
        }
    } else {
        unsupported.push(path);
    }
}

/// Where Mix kept its settings while it was Play random.
const LEGACY_MIX_KEY: &str = "random_play";
/// The switch that showed lyrics translations in place of the lyrics, before they could also
/// show under each line.
const LEGACY_TRANSLATIONS_KEY: &str = "prefer_translations";
/// The switch the server share replaced: on played Rufin's picks alone, off the server's first.
const LEGACY_SERVER_RECOMMENDATIONS_KEY: &str = "override_server_recommendations";
/// The switches that wrote ratings, and measured loudness, into files before one switch
/// wrote every tag: the app's, and the one among the playback settings.
const LEGACY_TAG_WRITES: [&str; 2] = ["write_ratings", "write_ebu_r128_tags"];
/// The cover provider Last.fm was, before its API took a paid subscription. A saved list
/// keeps it in the file and loses it on every read.
const LEGACY_LASTFM_COVERS: &str = "lastfm";

/// Takes out the half star and rating write switches each source had before they were the
/// app's, and turns the app's switch on when this device's choice was on for a source; a
/// switch the app already has stays. Returns whether a source had one.
fn lift_source_ratings(settings: &mut serde_json::Value) -> bool {
    let mut lifted = false;
    let mut on = [false; 2];
    let configured = settings
        .get_mut("sources")
        .and_then(|sources| sources.get_mut("configured"))
        .and_then(serde_json::Value::as_array_mut);
    for source in configured.into_iter().flatten() {
        let Some(fields) = source.as_object_mut() else {
            continue;
        };
        // A peer's switch was its owner's choice, which its owner lifts and shares.
        let own_half_stars = fields
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .and_then(library::SourceKind::parse)
            .is_some_and(|kind| {
                kind != library::SourceKind::Peer && kind.offers_half_star_setting()
            });
        if let Some(half_stars) = fields.remove("enable_half_stars") {
            lifted = true;
            on[0] |= own_half_stars && half_stars.as_bool() == Some(true);
        }
        if let Some(write) = fields.remove("write_ratings") {
            lifted = true;
            on[1] |= write.as_bool() == Some(true);
        }
    }
    if let Some(fields) = settings.as_object_mut() {
        for (key, on) in ["half_stars", "write_ratings"].into_iter().zip(on) {
            if on && !fields.contains_key(key) {
                fields.insert(key.into(), serde_json::Value::Bool(true));
            }
        }
    }
    lifted
}

/// Takes out the two switches that each wrote one kind of tag, and turns the one switch on
/// when the one for ratings was; the one for loudness is not carried over, and a switch the
/// file already has stays. Returns whether the file had one.
fn lift_tag_writes(settings: &mut serde_json::Value) -> bool {
    let Some(fields) = settings.as_object_mut() else {
        return false;
    };
    let [ratings, loudness] = LEGACY_TAG_WRITES;
    let ratings = fields.remove(ratings);
    let loudness = fields
        .get_mut("playback")
        .and_then(serde_json::Value::as_object_mut)
        .and_then(|playback| playback.remove(loudness));
    if ratings.as_ref().and_then(serde_json::Value::as_bool) == Some(true)
        && !fields.contains_key("write_tags")
    {
        fields.insert("write_tags".into(), true.into());
    }
    ratings.is_some() || loudness.is_some()
}

pub(crate) fn decode_settings(
    raw: &serde_json::Value,
) -> Result<(StoredSettings, Vec<Vec<String>>), String> {
    let mut migrated = raw.clone();
    lift_source_ratings(&mut migrated);
    if migrated.get("equalizer").is_none()
        && let Some(legacy) = raw.get("playback").and_then(|p| p.get("equalizer"))
    {
        migrated["equalizer"] =
            serde_json::to_value(crate::playback::EqualizerPreferences::from_legacy(legacy))
                .map_err(|e| e.to_string())?;
    }
    // Mix kept its settings under the name it had before.
    if let Some(fields) = migrated.as_object_mut()
        && !fields.contains_key("mix")
        && let Some(legacy) = fields.remove(LEGACY_MIX_KEY)
    {
        fields.insert("mix".into(), legacy);
    }
    if let Some(fields) = migrated.as_object_mut()
        && let Some(legacy) = fields.remove(LEGACY_TRANSLATIONS_KEY)
        && !fields.contains_key("translations")
    {
        let choice = if legacy.as_bool() == Some(true) {
            lyrics::LyricsTranslations::Instead
        } else {
            lyrics::LyricsTranslations::Off
        };
        fields.insert(
            "translations".into(),
            serde_json::to_value(choice).map_err(|e| e.to_string())?,
        );
    }
    if let Some(fields) = migrated.as_object_mut()
        && let Some(legacy) = fields.remove(LEGACY_SERVER_RECOMMENDATIONS_KEY)
        && let Some(overrides) = legacy.as_bool()
        && fields
            .get("server_recommendation_share")
            .is_none_or(serde_json::Value::is_null)
    {
        let share = if overrides { 0 } else { 100 };
        fields.insert("server_recommendation_share".into(), share.into());
    }
    lift_tag_writes(&mut migrated);
    // The fullscreen player kept one view beside the cover before its panes could show together.
    if let Some(pane) = migrated.get_mut("fullscreen_pane")
        && pane.get("view").is_some()
        && pane.get("lyrics").is_none()
    {
        *pane = serde_json::to_value(app::FullscreenPaneSettings::from_legacy(pane))
            .map_err(|e| e.to_string())?;
    }
    if let Some(providers) = migrated
        .get_mut("cover_providers")
        .and_then(serde_json::Value::as_array_mut)
    {
        providers.retain(|provider| provider != LEGACY_LASTFM_COVERS);
    }
    let raw = &migrated;
    if let Ok(stored) = serde_json::from_value::<StoredSettings>(raw.clone()) {
        stored.equalizer.validate()?;
        return Ok((stored, Vec::new()));
    }
    let fields = raw.as_object().ok_or("settings must be a JSON object")?;
    let mut accepted =
        serde_json::to_value(StoredSettings::default()).map_err(|error| error.to_string())?;
    let mut unsupported = Vec::new();
    for (key, value) in fields {
        recover_setting(&mut accepted, vec![key.clone()], value, &mut unsupported);
    }
    serde_json::from_value(accepted)
        .map(|stored| (stored, unsupported))
        .map_err(|error| error.to_string())
}

fn read_startup_settings(path: &Path) -> Result<(StoredSettings, bool), String> {
    let Some(raw) = file::read(path)? else {
        return Ok((StoredSettings::default(), false));
    };
    let (mut stored, unsupported) = decode_settings(&raw)?;
    if !unsupported.is_empty() {
        warn!(?unsupported, path = %path.display(),
            "using defaults for incompatible preferences; saved values remain intact");
    }
    // Only a file that never held the form is from before it.
    let chose_form = raw.get("analysis_form").is_none() && stored.upgrade_analysis_form();
    let migrated = chose_form
        || raw.get(LEGACY_MIX_KEY).is_some()
        || raw.get(LEGACY_TRANSLATIONS_KEY).is_some()
        || raw.get(LEGACY_SERVER_RECOMMENDATIONS_KEY).is_some()
        || lift_source_ratings(&mut raw.clone())
        || lift_tag_writes(&mut raw.clone())
        || raw.get("equalizer").is_none()
            && raw
                .get("playback")
                .and_then(|p| p.get("equalizer"))
                .is_some();
    Ok((stored, migrated))
}

// Apply typed changes without dropping fields this version does not understand.
// Arrays are whole preferences: replacing their contents is an explicit change.
fn merge_settings(
    saved: &mut serde_json::Value,
    previous: &serde_json::Value,
    next: &serde_json::Value,
) {
    if previous == next {
        return;
    }
    if let (Some(saved), Some(previous), Some(next)) = (
        saved.as_object_mut(),
        previous.as_object(),
        next.as_object(),
    ) {
        for key in previous.keys() {
            if !next.contains_key(key) {
                saved.remove(key);
            }
        }
        for (key, value) in next {
            match (saved.get_mut(key), previous.get(key)) {
                (Some(saved), Some(previous)) => merge_settings(saved, previous, value),
                _ => {
                    saved.insert(key.clone(), value.clone());
                }
            }
        }
    } else {
        *saved = next.clone();
    }
}

fn persistent_settings(value: &StoredSettings) -> StoredSettings {
    let mut persistent = value.clone();
    for source in persistent.sources.connections_mut() {
        if source.credential.as_ref().is_some_and(Credential::session) {
            source.credential = None;
        }
    }
    persistent
        .scrobbling_credentials
        .retain(|_, credential| !credential.session());
    persistent
}

/// Saves `value` over what the files hold, changing only what differs from `saved`, the
/// settings as Rufin last saved them: a key edited in the files by hand since then stays as
/// it was written and takes effect at the next start. With no `saved`, at startup, what
/// differs from the files themselves is changed.
pub(crate) fn write_settings(
    path: &Path,
    saved: Option<&StoredSettings>,
    value: &StoredSettings,
) -> Result<(), String> {
    let next =
        serde_json::to_value(persistent_settings(value)).map_err(|error| error.to_string())?;
    let mut merged = match file::read(path)? {
        None => next,
        Some(mut kept) => {
            let before = match saved {
                Some(saved) => serde_json::to_value(persistent_settings(saved))
                    .map_err(|error| error.to_string())?,
                None => {
                    let (mut previous, unsupported) = decode_settings(&kept)?;
                    let mut before =
                        serde_json::to_value(&previous).map_err(|error| error.to_string())?;
                    if !unsupported.is_empty() {
                        previous.migrate_defaults();
                        let defaults =
                            serde_json::to_value(&previous).map_err(|error| error.to_string())?;
                        // Sanitizing a runtime default must not overwrite an unsupported saved
                        // value.
                        for path in unsupported {
                            let default = path
                                .iter()
                                .try_fold(&defaults, |parent, key| parent.get(key));
                            replace_setting(&mut before, &path, default.cloned());
                        }
                    }
                    before
                }
            };
            merge_settings(&mut kept, &before, &next);
            kept
        }
    };
    // The decoded legacy value can compare equal before and after migration.
    // Install its new key even when the ordinary merge has no changed fields.
    if let Some(fields) = merged.as_object_mut()
        && fields.remove(LEGACY_MIX_KEY).is_some()
        && !fields.contains_key("mix")
    {
        fields.insert(
            "mix".into(),
            serde_json::to_value(&value.ui.mix).map_err(|e| e.to_string())?,
        );
    }
    if let Some(fields) = merged.as_object_mut()
        && fields.remove(LEGACY_TRANSLATIONS_KEY).is_some()
    {
        fields.insert(
            "translations".into(),
            serde_json::to_value(value.ui.lyrics.preferences.translations)
                .map_err(|e| e.to_string())?,
        );
    }
    if let Some(fields) = merged.as_object_mut()
        && fields.remove(LEGACY_SERVER_RECOMMENDATIONS_KEY).is_some()
    {
        fields.insert(
            "server_recommendation_share".into(),
            serde_json::to_value(value.ui.application.server_recommendation_share)
                .map_err(|e| e.to_string())?,
        );
    }
    lift_source_ratings(&mut merged);
    if lift_tag_writes(&mut merged) {
        merged["write_tags"] = value.ui.application.write_tags.into();
    }
    if merged.get("equalizer").is_none() {
        merged["equalizer"] = serde_json::to_value(&value.equalizer).map_err(|e| e.to_string())?;
    }
    if let Some(playback) = merged
        .get_mut("playback")
        .and_then(serde_json::Value::as_object_mut)
    {
        playback.remove("equalizer");
    }
    file::write(path, &merged)
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    temporary.persist(path).map_err(|error| error.to_string())?;
    if let Err(error) = sync_settings_directory(parent) {
        warn!(%error,path=%path.display(),"could not sync the settings directory after saving");
    }
    Ok(())
}
#[cfg(unix)]
fn sync_settings_directory(parent: &Path) -> std::io::Result<()> {
    fs::File::open(parent).and_then(|directory| directory.sync_all())
}
#[cfg(not(unix))]
fn sync_settings_directory(_parent: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrets::{SecretError, SecretResult};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn fullscreen_pane_saved_as_one_view_opens_its_panes() {
        let mut raw = serde_json::to_value(StoredSettings::default()).unwrap();
        for (view, under, lyrics, queue) in [
            ("lyrics", false, true, false),
            ("queue", false, false, true),
            ("queue", true, true, true),
            ("related", false, false, false),
            ("equalizer", false, false, false),
        ] {
            raw["fullscreen_pane"] =
                serde_json::json!({"view": view, "view_only": true, "lyrics_under_shown": under});
            let pane = decode_settings(&raw).unwrap().0.ui.fullscreen_pane;
            assert_eq!((pane.lyrics, pane.queue), (lyrics, queue), "{view}");
        }
    }

    #[test]
    fn pending_settings_update_leaves_committed_values_readable_and_serializes_writers() {
        use std::sync::mpsc;
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        let file = SettingsFile {
            path: Some(path.clone()),
            ..SettingsFile::memory_at(directory.path().to_path_buf())
        };
        let initial = file.load();
        let (entered, pending) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let writer_file = file.clone();
        let writer = std::thread::spawn(move || {
            writer_file.update(|stored| {
                stored.ui.shuffle_enabled = true;
                entered.send(()).unwrap();
                resume.recv().unwrap();
                Ok(())
            })
        });
        pending.recv().unwrap();
        let (read, result) = mpsc::channel();
        let reader_file = file.clone();
        let reader = std::thread::spawn(move || read.send(reader_file.load()).unwrap());
        let observed = result.recv_timeout(Duration::from_secs(5));
        // A writer that starts meanwhile sees the pending one's result; so does an edit.
        let next_file = file.clone();
        let next_writer = std::thread::spawn(move || {
            next_file.update(|stored| {
                let previous_shuffle = stored.ui.shuffle_enabled;
                stored.ui.application.private_mode = true;
                Ok(previous_shuffle)
            })
        });
        let edit_file = file.clone();
        let editor = std::thread::spawn(move || {
            edit_file.edit(|stored| {
                stored.ui.window_width = Some(1234);
                stored.ui.window_height = Some(800);
                Ok(stored.ui.shuffle_enabled)
            })
        });
        // Always release the writer, including when a blocked reader times out.
        release.send(()).unwrap();
        writer.join().unwrap().unwrap();
        reader.join().unwrap();
        assert!(next_writer.join().unwrap().unwrap());
        assert!(editor.join().unwrap().unwrap());
        let edited_width = file.load().ui.window_width;
        assert_eq!(observed.unwrap(), initial);
        assert_eq!(edited_width, Some(1234));
        let committed = file.load();
        assert!(committed.ui.shuffle_enabled);
        assert!(committed.ui.application.private_mode);
        assert_eq!(committed.ui.window_width, Some(1234));
        file.flush().unwrap();
        assert_eq!(read_startup_settings(&path).unwrap().0, *file.load());
    }

    #[test]
    fn a_save_keeps_a_choice_edited_by_hand_while_running() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        let file = SettingsFile::open(path.clone()).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("refill_count = 5"));
        fs::write(
            &path,
            written.replace("refill_count = 5", "refill_count = 9"),
        )
        .unwrap();
        file.update(|stored| {
            stored.ui.application.private_mode = true;
            Ok(())
        })
        .unwrap();
        file.flush().unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("refill_count = 9"));
        assert!(saved.contains("private_mode = true"));
        // The running app keeps its own value; the edit takes effect at the next start.
        assert_eq!(file.load().ui.application.auto_dj_refill_count, 5);
        let reopened = SettingsFile::open(path.clone()).unwrap().load();
        assert_eq!(reopened.ui.application.auto_dj_refill_count, 9);
        assert!(reopened.ui.application.private_mode);
        // A change in the app to the edited key is the later word.
        file.update(|stored| {
            stored.ui.application.auto_dj_refill_count = 7;
            Ok(())
        })
        .unwrap();
        file.flush().unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("refill_count = 7")
        );
    }

    #[test]
    fn settings_from_before_the_two_files_are_converted_with_mix_under_its_name() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("settings.json"),
            r#"{"random_play":{"albums":true,"limit":50,"album_limit":10,"played_filter":"Played"},"shuffle_enabled":true,"later":{"kept":true}}"#,
        )
        .unwrap();
        let path = directory.path().join("rufin.toml");
        let opened = SettingsFile::open(path.clone()).unwrap().load();
        assert!(opened.ui.mix.albums);
        assert!(opened.ui.shuffle_enabled);
        assert!(!directory.path().join("settings.json").exists());
        assert!(directory.path().join("settings.json.bak").exists());
        let choices = fs::read_to_string(&path).unwrap();
        assert!(choices.contains("[mix]\nalbums = true"));
        let state = fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(!state.contains("random_play") && !choices.contains("random_play"));
        // What this version does not know stays saved.
        assert!(state.contains("\"later\""));
        assert_eq!(*SettingsFile::open(path).unwrap().load(), *opened);
    }

    #[test]
    fn the_translations_switch_becomes_the_choice_and_leaves_the_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        fs::write(&path, "[lyrics]\nprefer_translations = true\n").unwrap();
        let opened = SettingsFile::open(path.clone()).unwrap().load();
        assert_eq!(
            opened.ui.lyrics.preferences.translations,
            lyrics::LyricsTranslations::Instead
        );
        let choices = fs::read_to_string(&path).unwrap();
        assert!(!choices.contains("prefer_translations"));
        assert!(choices.contains("translations = \"instead\""));
    }

    #[test]
    fn the_server_recommendations_switch_becomes_the_share_and_leaves_the_file() {
        for (overrides, share) in [(true, 0), (false, 100)] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("rufin.toml");
            fs::write(
                &path,
                format!("[auto_dj]\noverride_server_recommendations = {overrides}\n"),
            )
            .unwrap();
            let opened = SettingsFile::open(path.clone()).unwrap().load();
            assert_eq!(opened.ui.server_recommendation_share(), share);
            let choices = fs::read_to_string(&path).unwrap();
            assert!(!choices.contains("override_server_recommendations"));
            assert!(choices.contains(&format!("server_share = {share}")));
        }
    }

    #[test]
    fn a_mapping_saved_as_one_folder_reads_as_its_pair_and_saves_as_pairs() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        fs::write(&path, "").unwrap();
        fs::write(
            directory.path().join("state.json"),
            r#"{"sources":{"configured":[
                {"source_id":"jellyfin","kind":"jellyfin","name":"","provider_payload":"{}",
                 "local_access":{"root_path":"/mnt/drive","server_prefix":"/media/music","local_prefix":"Music"}}
            ]}}"#,
        )
        .unwrap();
        let file = SettingsFile::open(path.clone()).unwrap();
        let pair = crate::runtime::source::LocalFolderPair {
            server_folder: "/media/music".into(),
            local_folder: "/mnt/drive/Music".into(),
            subfolder: String::new(),
        };
        assert_eq!(
            file.load().sources.configured[0].local_access,
            std::slice::from_ref(&pair)
        );
        file.update(|stored| {
            stored.sources.configured[0]
                .local_access
                .push(Default::default());
            Ok(())
        })
        .unwrap();
        drop(file);
        let reopened = SettingsFile::open(path).unwrap().load();
        assert_eq!(
            reopened.sources.configured[0].local_access,
            [pair, Default::default()]
        );
    }

    #[test]
    fn source_rating_switches_become_the_apps_and_leave_the_sources() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        fs::write(&path, "").unwrap();
        fs::write(
            directory.path().join("state.json"),
            r#"{"sources":{"configured":[
                {"source_id":"local","kind":"local","name":"Local","provider_payload":"{}","write_ratings":true},
                {"source_id":"peer","kind":"peer","name":"Phone","provider_payload":"{\"device\":\"phone\"}","enable_half_stars":true}
            ]}}"#,
        )
        .unwrap();
        let opened = SettingsFile::open(path.clone()).unwrap().load();
        // The switch that wrote ratings is the one that writes every tag now.
        assert!(opened.ui.application.write_tags);
        // A peer's switch was its owner's choice.
        assert!(!opened.ui.application.half_stars);
        let choices = fs::read_to_string(&path).unwrap();
        assert!(choices.contains("write_tags = true") && !choices.contains("write_ratings"));
        let state = fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(!state.contains("enable_half_stars") && !state.contains("write_ratings"));
        assert_eq!(*SettingsFile::open(path).unwrap().load(), *opened);
    }

    #[test]
    fn the_loudness_tag_switch_goes_and_ebu_r128_goes_on_measuring_as_tracks_play() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        fs::write(
            &path,
            "[playback]\nloudness_normalization = \"EbuR128\"\nwrite_ebu_r128_tags = true\n",
        )
        .unwrap();
        let opened = SettingsFile::open(path.clone()).unwrap().load();
        // The switch that wrote loudness tags is not carried over.
        assert!(!opened.ui.application.write_tags);
        // EBU R128 measured tracks, and goes on doing so as they play.
        assert_eq!(
            opened.ui.application.analysis_form,
            app::AnalysisForm::AsYouPlay
        );
        let choices = fs::read_to_string(&path).unwrap();
        assert!(choices.contains("write_tags = false") && !choices.contains("write_ebu_r128_tags"));
        assert!(choices.contains("form = \"AsYouPlay\""));
        assert_eq!(*SettingsFile::open(path).unwrap().load(), *opened);

        // Analysis stays off for whoever used nothing that measures, and a form turned off
        // by hand is no upgrade.
        let fresh = directory.path().join("fresh").join("rufin.toml");
        fs::create_dir_all(fresh.parent().unwrap()).unwrap();
        let opened = SettingsFile::open(fresh.clone()).unwrap().load();
        assert_eq!(opened.ui.application.analysis_form, app::AnalysisForm::Off);
        fs::write(
            &fresh,
            "[playback]\nloudness_normalization = \"EbuR128\"\n[analysis]\nform = \"Off\"\n",
        )
        .unwrap();
        let opened = SettingsFile::open(fresh).unwrap().load();
        assert_eq!(opened.ui.application.analysis_form, app::AnalysisForm::Off);
        assert!(!opened.ui.application.write_tags);
    }

    #[test]
    fn failed_settings_save_does_not_publish_and_later_saves_succeed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        // A directory at the target path makes the atomic replacement fail.
        fs::create_dir(&path).unwrap();
        let file = SettingsFile {
            path: Some(path.clone()),
            ..SettingsFile::memory_at(directory.path().to_path_buf())
        };
        let initial = file.load();
        let changes = file.changes();
        assert!(
            file.update(|stored| {
                stored.ui.web_controller.enabled = !stored.ui.web_controller.enabled;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(file.load(), initial);
        assert!(!changes.has_changed().unwrap());

        fs::remove_dir(&path).unwrap();
        file.update(|stored| {
            stored.ui.web_controller.enabled = !stored.ui.web_controller.enabled;
            Ok(())
        })
        .unwrap();
        let committed = file.load();
        assert_ne!(committed.ui.web_controller, initial.ui.web_controller);
        assert!(changes.has_changed().unwrap());
        assert_eq!(*changes.borrow(), committed);
        assert_eq!(read_startup_settings(&path).unwrap().0, *committed);
    }

    #[derive(Default)]
    struct CountingSecretStore {
        loads: AtomicUsize,
        saves: AtomicUsize,
        deletes: AtomicUsize,
    }

    impl SecretStore for CountingSecretStore {
        fn save_secret(&self, _key: &SecretKey, _secret: &str) -> SecretResult<()> {
            self.saves.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn load_secret(&self, _key: &SecretKey) -> SecretResult<Option<String>> {
            self.loads.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }

        fn delete_secret(&self, _key: &SecretKey) -> SecretResult<()> {
            self.deletes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    fn counting_secrets() -> (Arc<CountingSecretStore>, Arc<SwitchableSecretStore>) {
        let store = Arc::new(CountingSecretStore::default());
        let backend: Arc<dyn SecretStore> = store.clone();
        (store, Arc::new(SwitchableSecretStore::new(backend)))
    }

    #[test]
    fn backup_schedule_identity_and_private_settings_survive_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rufin.toml");
        let file = SettingsFile {
            path: Some(path.clone()),
            ..SettingsFile::memory_at(directory.path().to_path_buf())
        };
        assert!(!file.load().ui.application.backup.enabled);
        file.update(|stored| {
            stored.ui.application.backup.schedule.frequency =
                crate::backup::format::BackupFrequency::Daily;
            Ok(())
        })
        .unwrap();
        let identity = file
            .load()
            .ui
            .application
            .backup
            .schedule
            .schedule_id
            .clone();
        assert!(!identity.is_empty());
        file.update(|stored| {
            stored.ui.application.backup.contents.saved_logins = true;
            stored.ui.application.backup.schedule.retention = 0;
            Ok(())
        })
        .unwrap();
        let restored = read_startup_settings(&path).unwrap().0;
        assert_eq!(
            restored.ui.application.backup.schedule.schedule_id,
            identity
        );
        assert_eq!(restored.ui.application.backup.schedule.retention, 2);
        assert!(restored.ui.application.backup.contents.saved_logins);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // The choices and the state beside them.
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
        let secrets = directory.path().join("secrets.json");
        fs::write(&secrets, b"old").unwrap();
        write_private(&secrets, br#"{"restored": "secret"}"#).unwrap();
        assert_eq!(fs::read(&secrets).unwrap(), br#"{"restored": "secret"}"#);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&secrets).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn fresh_scrobbling_settings_do_not_open_secret_storage() {
        let file = SettingsFile::memory();
        let (store, secrets) = counting_secrets();

        let settings = load_scrobbling_settings(&file, &secrets);
        persist_scrobbling_settings(&file, &secrets, &settings, &file.load().secret_scope_id)
            .expect("persist non-secret scrobbling setting");

        assert_eq!(store.loads.load(Ordering::Relaxed), 0);
        assert_eq!(store.saves.load(Ordering::Relaxed), 0);
        assert_eq!(store.deletes.load(Ordering::Relaxed), 0);
        assert!(!file.load().scrobbling_secrets_present);
    }

    #[test]
    fn scrobbling_secret_is_entered_again_after_the_key_is_lost() {
        let memory_secrets = || {
            let store: Arc<dyn SecretStore> = Arc::new(secrets::MemorySecretStore::new());
            Arc::new(SwitchableSecretStore::new(store))
        };
        let file = SettingsFile::memory();
        let secrets = memory_secrets();
        let scope = file.load().secret_scope_id.clone();
        let mut settings = load_scrobbling_settings(&file, &secrets);
        settings.listenbrainz.user_token = "old".to_string();
        persist_scrobbling_settings(&file, &secrets, &settings, &scope).expect("persist");

        let secrets = memory_secrets();
        let mut settings = load_scrobbling_settings(&file, &secrets);
        assert!(settings.listenbrainz.user_token.is_empty());
        settings.listenbrainz.user_token = "new".to_string();
        persist_scrobbling_settings(&file, &secrets, &settings, &scope).expect("enter again");

        assert_eq!(
            load_scrobbling_settings(&file, &secrets)
                .listenbrainz
                .user_token,
            "new"
        );
    }

    #[test]
    fn credentials_sealed_to_an_x25519_key_are_resealed_post_quantum() {
        use base64::Engine as _;
        let file = SettingsFile::memory();
        let secrets = secrets::MemorySecretStore::new();
        let legacy: AgeKey =
            "AGE-SECRET-KEY-1GQ9778VQXMMJVE8SK7J6VT8UJ4HDQAJUVSFCWCM02D8GEWQ72PVQ2Y5J33"
                .parse()
                .unwrap();
        save_settings_key(&secrets, std::slice::from_ref(&legacy)).unwrap();
        let sealed = Credential::Sealed {
            encrypted: base64::engine::general_purpose::STANDARD
                .encode(legacy.seal(b"token").unwrap()),
            session: false,
        };
        file.update(|stored| {
            stored
                .scrobbling_credentials
                .insert("listenbrainz".into(), sealed.clone());
            Ok(())
        })
        .unwrap();

        migrate_credentials(&file, &secrets).unwrap();

        let keys = load_settings_key(&secrets).unwrap().unwrap();
        assert!(keys.len() == 2 && keys[0].is_post_quantum());
        // A copy of the settings from before the migration still opens.
        assert_eq!(
            load_provider_secret(&secrets, &sealed).unwrap().as_deref(),
            Some("token")
        );
        let credential = file.load().scrobbling_credentials["listenbrainz"].clone();
        assert!(!sealed_to_x25519(credential.as_str()));
        assert_eq!(
            load_provider_secret(&secrets, &credential)
                .unwrap()
                .as_deref(),
            Some("token")
        );
    }

    #[test]
    fn first_scrobbling_secret_write_skips_a_redundant_delete() {
        let file = SettingsFile::memory();
        let (store, secrets) = counting_secrets();
        let mut settings = load_scrobbling_settings(&file, &secrets);
        settings.listenbrainz.user_token = "token".to_string();

        persist_scrobbling_settings(&file, &secrets, &settings, &file.load().secret_scope_id)
            .expect("persist first scrobbling secret");

        assert_eq!(store.loads.load(Ordering::Relaxed), 2);
        assert_eq!(store.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(store.saves.load(Ordering::Relaxed), 1);
        assert!(!file.load().scrobbling_secrets_present);
        assert!(
            file.load()
                .scrobbling_credentials
                .contains_key("listenbrainz-token")
        );
        assert!(file.load().scrobbling.listenbrainz.user_token.is_empty());
    }

    #[test]
    fn legacy_secret_state_records_an_empty_probe() {
        let file = SettingsFile::memory();
        file.update(|stored| {
            stored.scrobbling_secrets_present = true;
            Ok(())
        })
        .expect("mark legacy secret state");
        let (store, secrets) = counting_secrets();

        load_scrobbling_settings(&file, &secrets);

        assert_eq!(
            store.loads.load(Ordering::Relaxed),
            crate::scrobbling::secret_descriptors(&Default::default()).len()
        );
        assert!(!file.load().scrobbling_secrets_present);
    }

    #[test]
    fn unavailable_legacy_secret_state_remains_conservative() {
        struct Unavailable;

        impl SecretStore for Unavailable {
            fn save_secret(&self, _key: &SecretKey, _secret: &str) -> SecretResult<()> {
                unreachable!()
            }

            fn load_secret(&self, _key: &SecretKey) -> SecretResult<Option<String>> {
                Err(SecretError::Backend("unavailable".to_string()))
            }

            fn delete_secret(&self, _key: &SecretKey) -> SecretResult<()> {
                unreachable!()
            }
        }

        let file = SettingsFile::memory();
        file.update(|stored| {
            stored.scrobbling_secrets_present = true;
            Ok(())
        })
        .expect("mark legacy secret state");
        let backend: Arc<dyn SecretStore> = Arc::new(Unavailable);
        let secrets = Arc::new(SwitchableSecretStore::new(backend));

        load_scrobbling_settings(&file, &secrets);

        assert!(file.load().scrobbling_secrets_present);
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn download_settings(
        &self,
        source_id: SourceId,
    ) -> crate::downloads::SourceDownloadSettings {
        self.load().download_settings(&source_id)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn suppress_fetched_lyrics(&self, media_uri: String) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.lyrics.suppress_auto_lyrics(&media_uri);
            Ok(())
        })
        .map_err(Into::into)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_theme_accent(&self, theme: String, accent: String) -> Result<(), SettingsError> {
        self.update_preferences(move |ui| {
            ui.appearance.theme_preference = ThemePreference::Named(theme.clone());
            ui.appearance.theme_accents.insert(theme, accent);
            Ok(())
        })
        .map_err(Into::into)
    }
}

/// The committed settings a reader holds: the shared value, read as the UI settings.
#[derive(Clone)]
pub struct Committed(Arc<StoredSettings>);

impl std::ops::Deref for Committed {
    type Target = UiSettings;

    fn deref(&self) -> &UiSettings {
        &self.0.ui
    }
}
