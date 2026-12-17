use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};

use crate::media_session::AndroidPlaybackSubscription;
use gstreamer::{self as gst, prelude::*};
use jni::{Env, JavaVM, objects::JObject};
use rufin_core::{
    app,
    diagnostics::{
        Build, Client, DiagnosticLevel, DiagnosticUpdate, Diagnostics, LogGuard, Platform,
    },
    paths::Paths,
    runtime::{DiagnosticsHandle, ProductHandles},
};

// Diagnostics installs process-wide tracing and GLib handlers. A service may restart, and
// Android ends the process without notice, so the log's guard is never dropped.
static DIAGNOSTICS: OnceLock<(DiagnosticsHandle, LogGuard)> = OnceLock::new();

/// What Android tells the app about the device.
#[derive(uniffi::Record)]
pub struct AndroidSystem {
    /// The Android release and its API level.
    pub os: String,
    /// The device's maker and model.
    pub device: String,
}

/// Records what the app's Kotlin code logs. `false` when the log does not keep it, before it
/// has started or a detailed message while detailed logging is off: the caller then writes to
/// Android's log itself.
#[uniffi::export]
pub fn log(level: DiagnosticLevel, origin: String, message: String) -> bool {
    DIAGNOSTICS.get().is_some_and(|(diagnostics, _)| {
        diagnostics.record(level, &format!("android::{origin}"), &message)
    })
}

/// Records an exception nothing caught, before it ends the process.
#[uniffi::export]
pub fn crash(report: String) {
    if let Some((diagnostics, _)) = DIAGNOSTICS.get() {
        diagnostics.crash("android::crash", &report);
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AndroidError {
    #[error("{reason}")]
    Failure { reason: String },
}

pub(crate) fn error(value: impl ToString) -> AndroidError {
    AndroidError::Failure {
        reason: value.to_string(),
    }
}

#[allow(
    deprecated,
    reason = "jni 0.22.4 generates AtomicBool::fetch_update calls"
)]
const _: jni::NativeMethod = jni::native_method! {
    java_type = "app.rufin.rufin.NativeHost",
    extern fn configure_gstreamer() -> void,
};

fn configure_gstreamer<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<()> {
    gst::init().or_else(|error| env.throw(error.to_string()))?;
    crate::audio::register(env)?;
    crate::outputs::register().or_else(|error| env.throw(error.to_string()))?;
    // Use the bundled primary audio decoders before Android's MediaCodec adapters.
    for decoder in gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_AUDIO,
        gst::Rank::PRIMARY,
    ) {
        if decoder.plugin_name().as_deref() != Some("androidmedia") {
            decoder.set_rank(decoder.rank() + 2);
        }
    }
    Ok(())
}

#[allow(
    deprecated,
    reason = "jni 0.22.4 generates AtomicBool::fetch_update calls"
)]
const _: jni::NativeMethod = jni::native_method! {
    java_type = "app.rufin.rufin.NativeHost",
    extern fn initialize(context: android.content.Context, documents: app.rufin.rufin.platform.AndroidDocuments) -> void,
};

fn initialize<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    context: JObject<'local>,
    documents: JObject<'local>,
) -> jni::errors::Result<()> {
    secrets::android::initialize(env, &context)?;
    crate::discovery::initialize(env, &context)?;
    crate::documents::initialize(env, &documents)?;
    crate::network::initialize(env, &context)?;
    let process = env.new_global_ref(&context)?;
    rustls_platform_verifier::android::init_with_env(env, context)?;
    // netdev, which iroh lists network interfaces with, reads the context through ndk-context.
    #[allow(unsafe_code)]
    // SAFETY: Kotlin initializes once per process, and the global reference stays alive.
    unsafe {
        ndk_context::initialize_android_context(
            JavaVM::singleton()?.get_raw().cast(),
            process.into_raw().cast(),
        );
    }
    Ok(())
}

/// Where the browser controller finds a language other than the device's: the app's packaged
/// `<id>.po`, read when a browser first asks for that language.
#[uniffi::export(callback_interface)]
pub trait AndroidCatalogSource: Send + Sync {
    fn catalog(&self, id: String) -> Option<String>;
}

#[uniffi::export]
pub fn set_catalog_source(source: Box<dyn AndroidCatalogSource>) {
    localization::set_catalog_source(move |id| source.catalog(id.to_string()));
}

#[uniffi::export]
pub fn install_catalogs(
    catalogs: Vec<String>,
) -> Result<std::collections::HashMap<String, String>, AndroidError> {
    localization::install_catalogs(&catalogs.iter().map(String::as_str).collect::<Vec<_>>())
        .map_err(error)
}

/// What the About page says about Rufin, and where its links lead.
#[derive(uniffi::Record)]
pub struct AndroidAbout {
    pub website: String,
    pub issues: String,
    pub donate: String,
    pub translate: String,
    pub chat: String,
    pub developers: Vec<String>,
    pub translators: String,
    pub icon: String,
    /// Each avatar set's credit line.
    pub avatars: Vec<String>,
    pub copyright: String,
    pub license: String,
    pub trademarks: String,
}

#[uniffi::export]
pub fn about() -> AndroidAbout {
    use rufin_core::about;

    AndroidAbout {
        website: about::WEBSITE.into(),
        issues: about::ISSUES.into(),
        donate: about::DONATE.into(),
        translate: about::TRANSLATE.into(),
        chat: about::CHAT.into(),
        developers: about::DEVELOPERS
            .iter()
            .map(|name| name.to_string())
            .collect(),
        translators: localization::TRANSLATOR_CREDITS.into(),
        icon: format!("{} <{}>", about::ICON_CREDIT, about::ICON_EMAIL),
        avatars: (rufin_core::room::avatar_sets().iter())
            .map(|set| set.credit.clone())
            .collect(),
        copyright: about::COPYRIGHT.into(),
        license: about::LICENSE.into(),
        trademarks: about::TRADEMARKS.into(),
    }
}

#[uniffi::export]
pub fn album_count_text(count: u64) -> String {
    localization::album_count_text(count)
}

#[uniffi::export]
pub fn track_count_text(count: u64) -> String {
    localization::track_count_text(count)
}

#[uniffi::export]
pub fn video_count_text(count: u64) -> String {
    localization::video_count_text(count)
}

/// How many remote folders of a kind there are, as Integrations lists them.
#[uniffi::export]
pub fn folder_count_text(count: u64) -> String {
    localization::folder_count_text(count)
}

#[uniffi::export]
pub fn seek_preview_matches_position(target_millis: u64, position_millis: u64) -> bool {
    rufin_core::playback::seek_preview_matches_position(target_millis, position_millis)
}

fn android_paths(files_dir: String, cache_dir: String) -> Paths {
    let files = std::path::PathBuf::from(files_dir);
    Paths {
        config: files.join("config"),
        data: files.join("data"),
        state: files.join("state"),
        cache: cache_dir.into(),
    }
}

/// The Android service retains this object independently of screen navigation.
#[derive(uniffi::Object)]
pub struct AndroidRuntime {
    pub(crate) products: ProductHandles,
    player: Arc<crate::player::AndroidPlayer>,
    preferences: Arc<crate::preferences::AndroidPreferences>,
    more: Arc<crate::more::AndroidMore>,
    controller_owner: Arc<web::Controller>,
    release_events: async_channel::Receiver<rufin_core::runtime::ReleaseUpdate>,
    library_events: Arc<crate::library_events::AndroidLibraryEvents>,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    paths: Paths,
}

#[uniffi::export]
impl AndroidRuntime {
    #[uniffi::constructor]
    pub fn new(
        files_dir: String,
        cache_dir: String,
        system: AndroidSystem,
    ) -> Result<Arc<Self>, AndroidError> {
        let paths = android_paths(files_dir, cache_dir);
        let settings = app::startup_settings(&paths);
        let theme_directory = paths.config_dir().join("themes");
        let (diagnostics, _) = DIAGNOSTICS.get_or_init(|| {
            let installed = Diagnostics::install(
                paths.state_dir(),
                Build::new(
                    build_info::VERSION,
                    build_info::DESCRIBE,
                    build_info::PACKAGE,
                    Client::Android,
                ),
                settings.load().ui.debug_logging,
            );
            installed.0.describe_platform(Platform {
                os: Some(system.os),
                device: Some(system.device),
                ..Platform::default()
            });
            installed
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("rufin-async")
            .build()
            .map_err(error)?;
        let inputs = runtime
            .block_on(app::runtime_inputs(
                Arc::clone(diagnostics),
                false,
                settings,
                paths.clone(),
                |processing| {
                    playback_gstreamer::start_backend(processing, Some(crate::video::host()))
                },
                playback_gstreamer::available_audio_outputs,
            ))
            .map_err(error)?;
        let player = Arc::new(crate::player::AndroidPlayer::new(
            &inputs.products,
            inputs.receivers.lyrics,
            inputs.receivers.waveform,
        ));
        let preferences = Arc::new(crate::preferences::AndroidPreferences::new(
            &inputs.products,
            theme_directory,
        ));
        let more = Arc::new(crate::more::AndroidMore::new(&inputs.products));
        let controller_owner = Arc::new(web::Controller::new(inputs.products.clone()));
        let library_events = Arc::new(crate::library_events::AndroidLibraryEvents::new(
            inputs.receivers.source,
            inputs.products.settings.persistence_errors(),
        ));
        Ok(Arc::new(Self {
            products: inputs.products,
            player,
            preferences,
            more,
            controller_owner,
            release_events: inputs.receivers.release_updates,
            library_events,
            runtime: Mutex::new(Some(runtime)),
            paths,
        }))
    }

    pub fn debug_logging(&self) -> bool {
        self.products.diagnostics.debug_enabled()
    }

    pub fn set_debug_logging(&self, enabled: bool) -> Result<(), AndroidError> {
        (self.products.diagnostics)
            .set_debug_logging(&self.products.settings, enabled)
            .map_err(error)
    }

    /// The version as the About page shows it: the release, and the commit of a build past it.
    pub fn build_version(&self) -> String {
        self.products.diagnostics.build().version_line()
    }

    /// What a shared log starts with when it has the system information.
    pub fn system_information(&self) -> String {
        Diagnostics::system_text(&self.products)
    }

    /// The log as text to share, with the system information when `system` asks for it.
    /// `newest_bytes` keeps it to the newest entries of that size, for the clipboard.
    pub fn diagnostic_log(&self, system: bool, newest_bytes: Option<u64>) -> String {
        let system =
            system.then(|| rufin_core::diagnostics::system::system_information(&self.products));
        (self.products.diagnostics)
            .export(system.as_ref(), newest_bytes.map(|bytes| bytes as usize))
    }

    pub fn diagnostic_updates(&self, cursor: u64) -> DiagnosticUpdate {
        self.products.diagnostics.updates(cursor)
    }
    pub fn more(&self) -> Arc<crate::more::AndroidMore> {
        self.more.clone()
    }

    pub fn controller(&self) -> Arc<web::Controller> {
        self.controller_owner.clone()
    }

    pub fn connect(&self) -> Arc<rufin_core::connect::ConnectOwner> {
        self.products.connect.clone()
    }

    pub fn room(&self) -> Arc<rufin_core::room::RoomOwner> {
        self.products.room.clone()
    }

    pub fn library(&self) -> Arc<crate::library::AndroidLibrary> {
        Arc::new(crate::library::AndroidLibrary::new(&self.products))
    }

    pub fn library_events(&self) -> Arc<crate::library_events::AndroidLibraryEvents> {
        self.library_events.clone()
    }

    pub fn player(&self) -> Arc<crate::player::AndroidPlayer> {
        Arc::clone(&self.player)
    }

    pub fn preferences(&self) -> Arc<crate::preferences::AndroidPreferences> {
        Arc::clone(&self.preferences)
    }

    pub fn source(&self) -> Arc<rufin_core::source::SourceOwner> {
        self.products.source.clone()
    }
    pub fn storage(self: Arc<Self>) -> Arc<crate::storage::AndroidStorage> {
        Arc::new(crate::storage::AndroidStorage::new(self))
    }

    pub fn downloads(&self) -> Arc<rufin_core::downloads::Downloads> {
        Arc::new(self.products.downloads.clone())
    }

    pub fn has_document_root(&self, uri: String) -> Result<bool, AndroidError> {
        self.products
            .source
            .document_roots()
            .map(|roots| roots.iter().any(|root| root.uri == uri))
            .map_err(error)
    }

    /// Whether a setting still uses the document tree `uri`: a document root, a download
    /// directory or the backup destination. Its grant goes only when none does.
    pub fn uses_document(&self, uri: String) -> Result<bool, AndroidError> {
        let settings = self.products.settings.load();
        Ok(self.has_document_root(uri.clone())?
            || settings.downloads.iter().any(|downloads| {
                matches!(
                    &downloads.directory,
                    Some(rufin_core::downloads::DownloadDirectory::Document { uri: used }) if *used == uri
                )
            })
            || settings.application.backup.destination_uri.as_deref() == Some(uri.as_str()))
    }

    pub fn backups(&self) -> std::sync::Arc<rufin_core::backup::BackupOwner> {
        self.products.backup.clone()
    }

    /// Adds the document tree `uri` to the Local source and answers the trees it replaced.
    pub async fn add_document_root(&self, uri: String) -> Result<Vec<String>, AndroidError> {
        let root = self
            .products
            .runtime
            .spawn_blocking(move || sources::document_root(&uri))
            .await
            .map_err(error)?
            .map_err(error)?;
        self.products
            .source
            .add_document_roots(vec![root])
            .recv()
            .await
            .map_err(error)?
            .map(|replaced| replaced.into_iter().map(|root| root.uri).collect())
            .map_err(error)
    }

    /// Takes the folder `path`, as the Local folder list names it, out of the Local source.
    pub async fn remove_local_folder(&self, path: String) -> Result<(), AndroidError> {
        self.products
            .source
            .remove_local_folder(path)
            .recv()
            .await
            .map_err(error)?
            .map_err(error)
    }

    /// Leaves the folder at document `uri`, inside a library folder, out of the Local source.
    pub async fn exclude_document_folder(&self, uri: String) -> Result<(), AndroidError> {
        self.products
            .source
            .exclude_document_folder(uri)
            .recv()
            .await
            .map_err(error)?
            .map_err(error)
    }

    /// Saves the folders the Local source leaves out.
    pub async fn set_local_excluded_folders(
        &self,
        folders: Vec<String>,
    ) -> Result<(), AndroidError> {
        self.products
            .source
            .set_local_excluded_folders(folders.into_iter().map(Into::into).collect())
            .recv()
            .await
            .map_err(error)?
            .map_err(error)
    }

    pub fn subscribe_playback(&self) -> Arc<AndroidPlaybackSubscription> {
        Arc::new(AndroidPlaybackSubscription::new(&self.products))
    }

    pub fn subscribe_network(&self) -> Arc<crate::network::AndroidNetworkSubscription> {
        Arc::new(crate::network::AndroidNetworkSubscription::new(
            self.products.connect.subscribe(),
        ))
    }

    pub async fn open_uris(&self, uris: Vec<String>) -> Result<(), AndroidError> {
        let queue = self.products.playback.clone();
        let catalog = self.products.library.clone();
        let local = self.products.settings.local_configuration();
        self.products
            .runtime
            .spawn(async move {
                rufin_core::open::arguments(
                    queue,
                    &catalog,
                    local.as_ref(),
                    uris.into_iter().map(Into::into).collect(),
                )
                .await
            })
            .await
            .map_err(error)?
            .map_err(error)
    }

    pub fn settings(&self) -> rufin_core::SettingsHandle {
        self.products.settings.clone()
    }
    pub fn scrobbling(&self) -> rufin_core::runtime::ScrobblingHandle {
        self.products.scrobbling.clone()
    }
    pub fn release_updates(&self) -> rufin_core::runtime::ReleaseUpdateHandle {
        self.products.release_updates.clone()
    }
    pub fn release_events(&self) -> Arc<rufin_core::runtime::release_update::ReleaseSubscription> {
        rufin_core::runtime::release_update::ReleaseSubscription::new(
            self.products.release_updates.initial_history(),
            self.release_events.clone(),
        )
    }
    pub fn playback_owner(&self) -> Arc<rufin_core::playback::PlaybackOwner> {
        self.products.playback.clone()
    }
    pub fn lyrics_owner(&self) -> Arc<rufin_core::lyrics::LyricsHandle> {
        Arc::new(self.products.lyrics.clone())
    }
    pub fn radio(&self) -> Arc<crate::radio::AndroidRadio> {
        Arc::new(crate::radio::AndroidRadio::new(&self.products))
    }
}

impl AndroidRuntime {
    pub(crate) fn reset_storage(
        &self,
        kind: rufin_core::settings::StorageReset,
    ) -> Result<(), AndroidError> {
        let request = self.products.prepare_storage_reset(kind).map_err(error)?;
        self.controller_owner.stop();
        let runtime = self
            .runtime
            .lock()
            .take()
            .ok_or_else(|| error("Rufin is shutting down"))?;
        let closed = self.products.shutdown(true);
        // File workers must finish before the reset can remove their output.
        drop(runtime);
        closed.map_err(error)?;
        request.apply(&self.paths).map_err(error)
    }
}

impl Drop for AndroidRuntime {
    fn drop(&mut self) {
        self.controller_owner.stop();
        if let Err(error) = self.products.shutdown(false) {
            tracing::warn!(%error, "could not finish saving settings");
        }
        if let Some(runtime) = self.runtime.get_mut().take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(1));
        }
    }
}

/// The Actions panel's Rufin Connect card: how many paired devices it lists.
#[uniffi::export]
pub fn connect_device_count_text(count: u64) -> String {
    localization::trn_with(
        "{count} device",
        "{count} devices",
        count,
        &[("count", &count.to_string())],
    )
}
