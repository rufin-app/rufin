//! musid-dli's aggregated providers as a Rufin source.
//!
//! musid is a provider-agnostic music library: one `ProviderRegistry` fans a
//! search out across every registered service (NetEase, QQ Music, KuGou,
//! KuWo, Migu, Bilibili, YouTube Music, Apple Music, Jamendo, 5sing, Qianqian,
//! JOOX), resolves tracks into playable HTTP streams with their required
//! request headers, fetches word-timed and multi-layer lyrics, resolves share
//! links, expands album and artist collections, and manages persistent QR /
//! cookie sessions.

use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use futures_util::stream::{FuturesUnordered, StreamExt};
use image::{DynamicImage, GrayImage, ImageFormat, Luma};
use md5_digest::{Digest, Md5};
use musid_dli::cache::{NegativeCache, NegativeTtlPolicy, StreamCache};
use musid_dli::lyrics_cache::{LyricsCache, LyricsCacheConfig};
use musid_dli::matcher::rank_alternatives;
use musid_dli::provider::{
    AuthenticationProvider, ChartProvider, CollectionProvider, LinkResolver, LoginStatus,
    PlaylistProvider, QrLoginStatus, ResolvedLink,
};
use musid_dli::resolve::{ResolvePipeline, resolve_candidates_cached};
use musid_dli::search::AggregationOptions;
use musid_dli::session::{ProviderSession, SessionStore};
use musid_dli::{
    AudioFormat, FileSessionStore, LyricDocument, ProviderRegistry, ResolveOptions, SearchQuery,
    StreamInfo, StreamQuality, Track, TrackId,
};
use qrcode::{Color, QrCode};

use crate::{
    MusidSettingsInput, SourceCollection, SourceEditResult, SourceError, SourceProgress,
    SourceProgressStage, SourceResult,
};

/// How long one provider may take before an aggregation or detail fetch moves on.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(12);

/// How long one provider may take to resolve a stream.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(20);

/// The same for a track another service holds: the first attempt already waited.
const FALLBACK_RESOLVE_TIMEOUT: Duration = Duration::from_secs(8);

/// All the steps of one stream resolution together: the provider, a custom script, the search
/// for the same track elsewhere and its candidates.
const RESOLVE_BUDGET: Duration = Duration::from_secs(45);

/// All the steps of one lyrics request together.
const LYRICS_BUDGET: Duration = Duration::from_secs(45);

/// How often a sync of the charts looks whether it was cancelled while a service answers.
const CANCEL_POLL: Duration = Duration::from_millis(250);

const YOUTUBE_MUSIC: &str = "youtube-music";
/// How long what a probe of YouTube found stands: ten minutes when it answered, so one search
/// in that time pays for it; two minutes when it did not, so a proxy switched on is noticed.
const YOUTUBE_REACH_ANSWERED: Duration = Duration::from_secs(600);
const YOUTUBE_REACH_SILENT: Duration = Duration::from_secs(120);
const YOUTUBE_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const YOUTUBE_PROBE_URL: &str = "https://www.youtube.com/";

/// Whether YouTube answers from this machine.
///
/// The YouTube Music client of `musid-dli` fetches a visitor ID before its first request and
/// panics when that fails, and a release build aborts on a panic: on a network where YouTube is
/// blocked, one search would take the app down. So the client is asked nothing while YouTube
/// stays silent; what the last probe found stands for a while.
async fn youtube_reachable() -> bool {
    static REACH: Mutex<Option<(bool, std::time::Instant)>> = Mutex::new(None);
    let now = std::time::Instant::now();
    if let Some((reachable, at)) = *REACH.lock() {
        let stands = if reachable {
            YOUTUBE_REACH_ANSWERED
        } else {
            YOUTUBE_REACH_SILENT
        };
        if at.elapsed() < stands {
            return reachable;
        }
    }
    let Ok(client) = reqwest::Client::builder()
        .connect_timeout(YOUTUBE_PROBE_TIMEOUT)
        .timeout(YOUTUBE_PROBE_TIMEOUT)
        .build()
    else {
        // Nothing here can tell: the client is left to speak for itself.
        return true;
    };
    // Any answer counts, a refusal too: only a host that cannot be reached is silent.
    let reachable = client.get(YOUTUBE_PROBE_URL).send().await.is_ok();
    *REACH.lock() = Some((reachable, now));
    reachable
}

/// How many of a service's charts the catalog takes on each daily refresh.
const CHARTS_PER_PROVIDER: usize = 4;

/// How many entries of one chart the catalog takes.
const TRACKS_PER_CHART: usize = 30;

/// How many public hot/recommended playlists per discovery service each refresh syncs.
const HOT_PLAYLISTS_PER_PROVIDER: usize = 3;

/// How many entries of a public hot playlist each refresh takes.
const TRACKS_PER_HOT_PLAYLIST: usize = 40;

/// How many personal playlists of a signed-in account each refresh syncs.
const USER_PLAYLISTS_PER_PROVIDER: usize = 15;

/// How many entries of a signed-in user playlist each refresh takes.
const TRACKS_PER_USER_PLAYLIST: usize = 100;

/// Per-provider page size for aggregated keyword searches.
const SEARCH_PROVIDER_PAGE_SIZE: u32 = 20;

/// Minimum match score (0..=100) required for cross-provider stream or lyrics fallback.
const CROSS_PROVIDER_MIN_SCORE: u8 = 70;

/// Maximum tracks retained in the bounded sidecar store so provider-specific
/// `Track.extra` fields (`SQFileHash`, `contentId`, `stream_url`, `songId`,
/// `strMediaMid`, `cid`, …) survive between search/chart admission and later
/// playback or lyrics requests without unbounded memory growth.
const MAX_CACHED_TRACKS: usize = 16_384;

/// Compiled-in provider descriptors in UI presentation order.
struct ProviderSpec {
    id: &'static str,
    name: &'static str,
    short: &'static str,
    qr_login: bool,
    wechat_qr_login: bool,
    cookie_login: bool,
    charts: bool,
    playlists: bool,
}

const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "netease",
        name: "NetEase Cloud Music",
        short: "NetEase",
        qr_login: true,
        wechat_qr_login: false,
        cookie_login: true,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "qqmusic",
        name: "QQ Music",
        short: "QQ Music",
        qr_login: true,
        wechat_qr_login: true,
        cookie_login: true,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "kugou",
        name: "KuGou Music",
        short: "KuGou",
        qr_login: true,
        wechat_qr_login: false,
        cookie_login: true,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "kuwo",
        name: "KuWo Music",
        short: "KuWo",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "migu",
        name: "Migu Music",
        short: "Migu",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "bilibili",
        name: "Bilibili",
        short: "Bilibili",
        qr_login: true,
        wechat_qr_login: false,
        cookie_login: true,
        charts: true,
        playlists: true,
    },
    ProviderSpec {
        id: "youtube-music",
        name: "YouTube Music",
        short: "YouTube",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: false,
    },
    ProviderSpec {
        id: "apple",
        name: "Apple Music",
        short: "Apple",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: true,
    },
    ProviderSpec {
        id: "jamendo",
        name: "Jamendo",
        short: "Jamendo",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: true,
    },
    ProviderSpec {
        id: "fivesing",
        name: "5sing",
        short: "5sing",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: true,
    },
    ProviderSpec {
        id: "qianqian",
        name: "Qianqian Music",
        short: "Qianqian",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: true,
    },
    ProviderSpec {
        id: "joox",
        name: "JOOX",
        short: "JOOX",
        qr_login: false,
        wechat_qr_login: false,
        cookie_login: false,
        charts: false,
        playlists: true,
    },
];

/// Static metadata for one compiled-in musid provider.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidProviderInfo {
    pub id: String,
    pub name: String,
    pub supports_qr_login: bool,
    pub supports_wechat_qr_login: bool,
    pub supports_cookie_login: bool,
    pub supports_charts: bool,
    pub supports_playlists: bool,
}

/// Account login state of a musid provider.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum MusidLoginState {
    LoggedOut,
    LoggedIn {
        user_id: Option<String>,
        display_name: Option<String>,
    },
    Expired,
}

/// Provider metadata paired with its live session status.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidProviderStatus {
    pub info: MusidProviderInfo,
    pub login: MusidLoginState,
}

/// An active QR login challenge ready to render as PNG bytes in the UI.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidQrSession {
    pub provider_id: String,
    pub key: String,
    pub url: String,
    pub png_bytes: Vec<u8>,
    pub expires_in: u64,
}

/// Outcome of polling an active QR login challenge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum MusidQrPollState {
    Waiting,
    Scanned,
    Success,
    Expired,
    Failed,
}

/// One QR login poll response.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidQrPoll {
    pub state: MusidQrPollState,
    pub message: String,
    pub user_name: Option<String>,
}

/// Summary of one platform leaderboard / chart (`排行榜`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidChartSummary {
    pub provider_id: String,
    pub chart_id: String,
    pub title: String,
    pub description: Option<String>,
    pub updated_description: Option<String>,
}

/// One playlist category tag returned by a platform (`歌单分类`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidPlaylistCategoryInfo {
    pub id: String,
    pub name: String,
    pub group: Option<String>,
    pub hot: bool,
}

/// Summary of one public / recommended / searched playlist (`歌单广场`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidPlaylistSummary {
    pub provider_id: String,
    pub playlist_id: String,
    pub title: String,
    pub description: Option<String>,
    pub artwork_url: Option<String>,
    pub artwork_binding: Option<Vec<u8>>,
    pub track_count: Option<u32>,
    pub play_count: Option<u64>,
    pub creator: Option<String>,
}

/// One track row inside a browsed chart or playlist, already admitted into the Catalog.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidBrowseTrack {
    pub rank: u32,
    pub media_uri: String,
    pub object_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_millis: i64,
    pub artwork_binding: Option<Vec<u8>>,
    pub format_badge: String,
}

/// Lists all providers compiled into this build of musid.
pub fn musid_providers() -> Vec<MusidProviderInfo> {
    PROVIDERS.iter().map(provider_info).collect()
}

fn provider_info(spec: &ProviderSpec) -> MusidProviderInfo {
    MusidProviderInfo {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        supports_qr_login: spec.qr_login,
        supports_wechat_qr_login: spec.wechat_qr_login,
        supports_cookie_login: spec.cookie_login,
        supports_charts: spec.charts,
        supports_playlists: spec.playlists,
    }
}

fn provider_short_name(provider_id: &str) -> &str {
    PROVIDERS
        .iter()
        .find(|spec| spec.id == provider_id)
        .map_or(provider_id, |spec| spec.short)
}

/// Process-wide shared musid runtime state: persistent sessions, auth registry,
/// YouTube Music storage directory, bounded track sidecar store, LX custom JS sources,
/// and stream/lyrics caches.
struct SharedRuntime {
    sessions: SessionStore,
    file_sessions: Option<Arc<FileSessionStore>>,
    auth_registry: Arc<ProviderRegistry>,
    qqmusic: musid_dli::source_qqmusic::QqMusicProvider,
    tracks: Arc<TrackStore>,
    lx_sources: Arc<crate::musid_lx::LxSourceManager>,
    stream_cache: Arc<StreamCache>,
    negative_cache: Arc<NegativeCache>,
    lyrics_cache: Arc<LyricsCache>,
    youtube_dir: Option<PathBuf>,
}

impl SharedRuntime {
    fn invalidate_provider_caches(&self, provider_id: &str) {
        self.negative_cache.clear_provider(provider_id);
        self.clear_answers();
    }

    fn invalidate_all_caches(&self) {
        for spec in PROVIDERS {
            self.negative_cache.clear_provider(spec.id);
        }
        self.clear_answers();
    }

    /// Forgets what the services answered: lyrics were fetched under an account or through a
    /// script, and both have changed.
    fn clear_answers(&self) {
        self.lyrics_cache.clear();
        self.stream_cache.clear();
    }
}

fn shared_runtime() -> &'static SharedRuntime {
    static RUNTIME: OnceLock<SharedRuntime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let folders = app_identity::folders();
        let sessions = SessionStore::default();
        let file_sessions = folders
            .and_then(|folders| {
                FileSessionStore::open(folders.data.join("musid").join("sessions")).ok()
            })
            .map(Arc::new);
        if let Some(store) = &file_sessions {
            for spec in PROVIDERS {
                match store.load(spec.id) {
                    Ok(Some(session)) => {
                        let _ = sessions.set(spec.id, session);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(
                            provider = spec.id,
                            %error,
                            "could not load stored musid session"
                        );
                    }
                }
            }
        }
        let youtube_dir = folders.map(|folders| folders.data.join("musid").join("youtube-music"));
        let tracks_path = folders.map(|folders| folders.cache.join("musid").join("tracks.json"));
        let tracks = Arc::new(TrackStore::open(tracks_path));
        let lx_sources = Arc::new(crate::musid_lx::LxSourceManager::open(
            folders.map(|f| f.data.clone()),
            folders.map(|f| f.cache.clone()),
        ));
        // Providers such as QQ Music, NetEase, and KuWo omit `expires_at_unix` on CDN URLs, so
        // keep the default positive TTL bounded to 180s (3 min) to avoid stale 403 links after
        // pausing while still deduplicating concurrent playback + waveform + loudness reads.
        let stream_cache = Arc::new(StreamCache::new(Duration::from_secs(180), 1024));
        let negative_cache = Arc::new(NegativeCache::new(NegativeTtlPolicy::standard(), 1024));
        let lyrics_cache = Arc::new(LyricsCache::new(LyricsCacheConfig::default()));
        let qqmusic =
            musid_dli::source_qqmusic::QqMusicProvider::new().with_session_store(sessions.clone());
        let auth_registry = build_registry(&sessions, youtube_dir.as_deref(), &[]);
        SharedRuntime {
            sessions,
            file_sessions,
            auth_registry,
            qqmusic,
            tracks,
            lx_sources,
            stream_cache,
            negative_cache,
            lyrics_cache,
            youtube_dir,
        }
    })
}

/// Live login statuses for every compiled-in musid provider.
pub async fn musid_provider_statuses() -> Vec<MusidProviderStatus> {
    let runtime = shared_runtime();
    provider_statuses_in(&runtime.auth_registry).await
}

async fn provider_statuses_in(registry: &ProviderRegistry) -> Vec<MusidProviderStatus> {
    let mut out = Vec::with_capacity(PROVIDERS.len());
    for spec in PROVIDERS {
        let login = match registry.authentication_provider(spec.id) {
            Some(provider) => match provider.login_status().await {
                Ok(LoginStatus::LoggedIn {
                    user_id,
                    display_name,
                }) => MusidLoginState::LoggedIn {
                    user_id,
                    display_name,
                },
                Ok(LoginStatus::Expired) => MusidLoginState::Expired,
                Ok(LoginStatus::LoggedOut) | Err(_) => MusidLoginState::LoggedOut,
            },
            None => MusidLoginState::LoggedOut,
        };
        out.push(MusidProviderStatus {
            info: provider_info(spec),
            login,
        });
    }
    out
}

/// Starts a QR login session for `provider_id`, returning PNG image bytes ready
/// for display in GTK or mobile clients.
pub async fn musid_start_qr_login(provider_id: &str) -> SourceResult<MusidQrSession> {
    let runtime = shared_runtime();
    start_qr_login_in(&runtime.auth_registry, provider_id).await
}

/// Starts a WeChat QR login session for providers that offer a secondary WeChat
/// OAuth scan channel (currently QQ Music).
pub async fn musid_start_wechat_qr_login(provider_id: &str) -> SourceResult<MusidQrSession> {
    if provider_id != "qqmusic" {
        return Err(SourceError::InvalidRequest(
            "Provider does not support WeChat QR login",
        ));
    }
    let runtime = shared_runtime();
    let session = runtime
        .qqmusic
        .create_wechat_login()
        .await
        .map_err(|error| SourceError::Auth(error.to_string()))?;
    let png_bytes = qr_image_bytes(session.image_png.as_deref(), &session.url)?;
    Ok(MusidQrSession {
        provider_id: provider_id.to_owned(),
        key: session.key,
        url: session.url,
        png_bytes,
        expires_in: session.expires_in,
    })
}

async fn start_qr_login_in(
    registry: &ProviderRegistry,
    provider_id: &str,
) -> SourceResult<MusidQrSession> {
    let provider =
        registry
            .qr_authentication_provider(provider_id)
            .ok_or(SourceError::InvalidRequest(
                "Provider does not support QR login",
            ))?;
    let session = provider
        .create_qr_login()
        .await
        .map_err(|error| SourceError::Auth(error.to_string()))?;
    let png_bytes = qr_image_bytes(session.image_png.as_deref(), &session.url)?;
    Ok(MusidQrSession {
        provider_id: provider_id.to_owned(),
        key: session.key,
        url: session.url,
        png_bytes,
        expires_in: session.expires_in,
    })
}

/// Polls an active QR login session and persists the resulting session when
/// authentication succeeds.
pub async fn musid_poll_qr_login(provider_id: &str, key: &str) -> SourceResult<MusidQrPoll> {
    let runtime = shared_runtime();
    let poll = poll_qr_login_in(
        &runtime.auth_registry,
        &runtime.sessions,
        runtime.file_sessions.clone(),
        provider_id,
        key,
    )
    .await?;
    if poll.state == MusidQrPollState::Success {
        runtime.invalidate_provider_caches(provider_id);
    }
    Ok(poll)
}

async fn poll_qr_login_in(
    registry: &ProviderRegistry,
    sessions: &SessionStore,
    file_sessions: Option<Arc<FileSessionStore>>,
    provider_id: &str,
    key: &str,
) -> SourceResult<MusidQrPoll> {
    let provider =
        registry
            .qr_authentication_provider(provider_id)
            .ok_or(SourceError::InvalidRequest(
                "Provider does not support QR login",
            ))?;
    let poll = provider
        .poll_qr_login(key)
        .await
        .map_err(|error| SourceError::Auth(error.to_string()))?;
    let state = match poll.status {
        QrLoginStatus::Waiting
        | QrLoginStatus::NetworkError
        | QrLoginStatus::ServerError
        | QrLoginStatus::RiskControl => MusidQrPollState::Waiting,
        QrLoginStatus::Scanned => MusidQrPollState::Scanned,
        QrLoginStatus::Success => {
            if let (Some(store), Some(session)) = (file_sessions, sessions.get(provider_id)) {
                let id = provider_id.to_owned();
                let saved = tokio::task::spawn_blocking(move || store.save(&id, &session)).await;
                match saved {
                    Ok(Err(error)) => tracing::warn!(
                        provider = provider_id,
                        %error,
                        "could not persist musid QR session"
                    ),
                    Err(error) => tracing::warn!(
                        provider = provider_id,
                        %error,
                        "musid QR session persistence worker panicked"
                    ),
                    Ok(Ok(())) => {}
                }
            }
            MusidQrPollState::Success
        }
        QrLoginStatus::Expired | QrLoginStatus::InvalidSession => MusidQrPollState::Expired,
        QrLoginStatus::Failed => MusidQrPollState::Failed,
    };
    let user_name = poll.user_name();
    Ok(MusidQrPoll {
        state,
        message: poll.message,
        user_name,
    })
}

/// Imports a browser `Cookie` header string (or `key=value; ...` pairs) for
/// `provider_id` and persists it to disk.
pub fn musid_set_cookies(provider_id: &str, raw_cookies: &str) -> SourceResult<()> {
    let runtime = shared_runtime();
    let saved = set_cookies_in(
        &runtime.sessions,
        runtime.file_sessions.as_deref(),
        provider_id,
        raw_cookies,
    );
    // The session in memory or on disk may have changed whichever way saving went.
    runtime.invalidate_provider_caches(provider_id);
    saved
}

fn set_cookies_in(
    sessions: &SessionStore,
    file_sessions: Option<&FileSessionStore>,
    provider_id: &str,
    raw_cookies: &str,
) -> SourceResult<()> {
    if !PROVIDERS
        .iter()
        .any(|spec| spec.id == provider_id && spec.cookie_login)
    {
        return Err(SourceError::InvalidRequest(
            "Provider does not accept cookie login",
        ));
    }
    let mut cookies = parse_cookie_header(raw_cookies);
    if cookies.is_empty() {
        return Err(SourceError::Auth(
            "Cookie string contains no key=value pairs".into(),
        ));
    }
    if provider_id == "kugou" && !cookies.contains_key("KUGOU_API_MID") {
        cookies.insert("KUGOU_API_MID".to_owned(), stable_id(raw_cookies));
    }
    let user_id = infer_cookie_user_id(provider_id, &cookies);
    let session = ProviderSession {
        cookies,
        tokens: BTreeMap::new(),
        user_id,
        display_name: None,
        ..Default::default()
    };
    // The file first: a session the disk refused is not one the next start can use.
    if let Some(store) = file_sessions {
        store
            .save(provider_id, &session)
            .map_err(|error| SourceError::Other(error.to_string()))?;
    }
    sessions
        .set(provider_id, session)
        .map_err(|error| SourceError::Auth(error.to_string()))?;
    Ok(())
}

/// Signs out of `provider_id` and removes its persisted session file.
pub async fn musid_logout(provider_id: &str) -> SourceResult<()> {
    let runtime = shared_runtime();
    let signed_out = logout_in(
        &runtime.auth_registry,
        &runtime.sessions,
        runtime.file_sessions.clone(),
        provider_id,
    )
    .await;
    // The session in memory is cleared before its file is; what was cached under it is stale.
    runtime.invalidate_provider_caches(provider_id);
    signed_out
}

/// Snapshot of configured LX Music custom JS audio sources and runtime capabilities.
pub fn musid_lx_state() -> crate::musid_lx::MusidLxState {
    shared_runtime().lx_sources.state()
}

/// Updates whether LX custom sources are tried before built-in providers during playback.
pub fn musid_lx_set_prefer(prefer_lx: bool) -> crate::musid_lx::MusidLxState {
    let runtime = shared_runtime();
    let state = runtime.lx_sources.set_prefer_lx(prefer_lx);
    runtime.invalidate_all_caches();
    state
}

/// Imports a local `.js` LX Music custom source file.
pub async fn musid_lx_import_file(path: &Path) -> SourceResult<crate::musid_lx::MusidLxScriptInfo> {
    let runtime = shared_runtime();
    let info = runtime.lx_sources.import_file(path).await?;
    runtime.invalidate_all_caches();
    Ok(info)
}

/// Downloads and imports an LX Music custom source from an `http(s)://` URL. For the app's own
/// user, so the script may be hosted on their network.
pub async fn musid_lx_import_url(url: &str) -> SourceResult<crate::musid_lx::MusidLxScriptInfo> {
    let runtime = shared_runtime();
    let info = runtime
        .lx_sources
        .import_url_or_path(url, crate::musid_lx::Importer::User)
        .await?;
    runtime.invalidate_all_caches();
    Ok(info)
}

/// `musid_lx_import_url` for a client of the web controller: the script's host must be off
/// this machine and its local network, so a client cannot make Musid fetch from them.
pub async fn musid_lx_import_url_public(
    url: &str,
) -> SourceResult<crate::musid_lx::MusidLxScriptInfo> {
    let runtime = shared_runtime();
    let info = runtime
        .lx_sources
        .import_url_or_path(url, crate::musid_lx::Importer::RemoteClient)
        .await?;
    runtime.invalidate_all_caches();
    Ok(info)
}

/// Imports an LX Music custom source from inline script content (e.g. Web UI file upload).
pub async fn musid_lx_import_script(
    origin: &str,
    code: &str,
) -> SourceResult<crate::musid_lx::MusidLxScriptInfo> {
    let runtime = shared_runtime();
    let info = runtime
        .lx_sources
        .install_script(origin.to_owned(), code.to_owned())
        .await?;
    runtime.invalidate_all_caches();
    Ok(info)
}

/// Imports any existing LX custom source scripts configured in `~/.config/voicefox`.
pub async fn musid_lx_import_voicefox() -> SourceResult<Vec<crate::musid_lx::MusidLxScriptInfo>> {
    let runtime = shared_runtime();
    let imported = runtime.lx_sources.import_from_voicefox().await?;
    runtime.invalidate_all_caches();
    Ok(imported)
}

/// Enables or disables one configured LX custom source script.
pub fn musid_lx_set_enabled(
    script_id: &str,
    enabled: bool,
) -> SourceResult<crate::musid_lx::MusidLxState> {
    let runtime = shared_runtime();
    let state = runtime.lx_sources.set_enabled(script_id, enabled)?;
    runtime.invalidate_all_caches();
    Ok(state)
}

/// Moves one configured LX custom source script earlier (`delta < 0`) or later (`delta > 0`).
pub fn musid_lx_move(script_id: &str, delta: i32) -> SourceResult<crate::musid_lx::MusidLxState> {
    let runtime = shared_runtime();
    let state = runtime.lx_sources.move_script(script_id, delta)?;
    runtime.invalidate_all_caches();
    Ok(state)
}

/// Reloads and re-initializes one configured LX custom source script.
pub async fn musid_lx_reload(script_id: &str) -> SourceResult<crate::musid_lx::MusidLxScriptInfo> {
    let runtime = shared_runtime();
    let info = runtime.lx_sources.reload_script(script_id).await?;
    runtime.invalidate_all_caches();
    Ok(info)
}

/// Removes one configured LX custom source script and stops its Node sandbox process.
pub fn musid_lx_remove(script_id: &str) -> SourceResult<crate::musid_lx::MusidLxState> {
    let runtime = shared_runtime();
    let state = runtime.lx_sources.remove_script(script_id)?;
    runtime.invalidate_all_caches();
    Ok(state)
}

/// Lists all leaderboards / charts published by `provider_id`.
pub async fn musid_list_charts(provider_id: &str) -> SourceResult<Vec<MusidChartSummary>> {
    let runtime = shared_runtime();
    let provider = runtime
        .auth_registry
        .chart_provider(provider_id)
        .cloned()
        .ok_or(SourceError::InvalidRequest(
            "Provider does not publish charts",
        ))?;
    let charts = tokio::time::timeout(SEARCH_TIMEOUT, provider.charts())
        .await
        .map_err(|_| SourceError::Network("Chart listing timed out".into()))?
        .map_err(|error| SourceError::Network(error.to_string()))?;
    Ok(charts
        .into_iter()
        .map(|chart| MusidChartSummary {
            provider_id: provider_id.to_owned(),
            chart_id: chart.id.id,
            title: chart.title,
            description: chart.description,
            updated_description: chart.updated_description,
        })
        .collect())
}

/// Lists playlist categories published by `provider_id`.
pub async fn musid_playlist_categories(
    provider_id: &str,
) -> SourceResult<Vec<MusidPlaylistCategoryInfo>> {
    let runtime = shared_runtime();
    let Some(provider) = runtime
        .auth_registry
        .playlist_provider(provider_id)
        .cloned()
    else {
        return Ok(Vec::new());
    };
    let categories = match tokio::time::timeout(SEARCH_TIMEOUT, provider.categories()).await {
        Ok(Ok(list)) => list,
        Ok(Err(_)) | Err(_) => return Ok(Vec::new()),
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cat in categories {
        let name = cat.name.trim();
        if name.is_empty() || !seen.insert(name.to_owned()) {
            continue;
        }
        out.push(MusidPlaylistCategoryInfo {
            id: if cat.id.trim().is_empty() {
                name.to_owned()
            } else {
                cat.id
            },
            name: name.to_owned(),
            group: cat.group,
            hot: cat.hot,
        });
    }
    Ok(out)
}

/// Browses hot/category playlists or searches playlists by keyword on `provider_id`.
pub async fn musid_browse_playlists(
    provider_id: &str,
    category: &str,
    keyword: &str,
    page: u32,
    page_size: u32,
) -> SourceResult<Vec<MusidPlaylistSummary>> {
    let runtime = shared_runtime();
    let provider = runtime
        .auth_registry
        .playlist_provider(provider_id)
        .cloned()
        .ok_or(SourceError::InvalidRequest(
            "Provider does not publish playlists",
        ))?;
    let page = page.max(1);
    let page_size = page_size.clamp(1, 60);
    let kw = keyword.trim();
    let cat = category.trim();

    let playlists = if !kw.is_empty() {
        match tokio::time::timeout(SEARCH_TIMEOUT, provider.search_playlists(kw, page)).await {
            Ok(Ok(found)) => found,
            Ok(Err(
                musid_dli::Error::Unsupported(_) | musid_dli::Error::UnsupportedOperation { .. },
            )) => {
                let fallback =
                    tokio::time::timeout(SEARCH_TIMEOUT, provider.playlists("", page, page_size))
                        .await
                        .map_err(|_| SourceError::Network("Playlist request timed out".into()))?
                        .map_err(|e| SourceError::Network(e.to_string()))?;
                let needle = kw.to_lowercase();
                fallback
                    .into_iter()
                    .filter(|p| p.title.to_lowercase().contains(&needle))
                    .collect()
            }
            Ok(Err(err)) => return Err(SourceError::Network(err.to_string())),
            Err(_) => return Err(SourceError::Network("Playlist search timed out".into())),
        }
    } else {
        tokio::time::timeout(SEARCH_TIMEOUT, provider.playlists(cat, page, page_size))
            .await
            .map_err(|_| SourceError::Network("Playlist listing timed out".into()))?
            .map_err(|err| SourceError::Network(err.to_string()))?
    };

    Ok(playlists
        .into_iter()
        .map(|pl| {
            let binding = artwork_binding(pl.artwork_url.as_deref());
            MusidPlaylistSummary {
                provider_id: provider_id.to_owned(),
                playlist_id: pl.id.id,
                title: pl.title,
                description: pl.description.filter(|d| !d.trim().is_empty()),
                artwork_url: pl.artwork_url,
                artwork_binding: binding,
                track_count: pl.track_count,
                play_count: pl.play_count,
                creator: pl.creator.filter(|c| !c.trim().is_empty()),
            }
        })
        .collect())
}

async fn logout_in(
    registry: &ProviderRegistry,
    sessions: &SessionStore,
    file_sessions: Option<Arc<FileSessionStore>>,
    provider_id: &str,
) -> SourceResult<()> {
    if let Some(provider) = registry.authentication_provider(provider_id) {
        let _ = provider.logout().await;
    }
    sessions.clear(provider_id);
    if let Some(store) = file_sessions {
        let id = provider_id.to_owned();
        tokio::task::spawn_blocking(move || store.clear(&id))
            .await
            .map_err(|error| SourceError::Other(error.to_string()))?
            .map_err(|error| SourceError::Other(error.to_string()))?;
    }
    Ok(())
}

fn parse_cookie_header(raw: &str) -> BTreeMap<String, String> {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix("Cookie:")
        .or_else(|| trimmed.strip_prefix("cookie:"))
        .unwrap_or(trimmed);
    let mut map = BTreeMap::new();
    for segment in body.split([';', '\n', '\r']) {
        let Some((name, value)) = segment.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim().trim_matches('"');
        if !name.is_empty() && !value.is_empty() {
            map.insert(name.to_owned(), value.to_owned());
        }
    }
    map
}

fn infer_cookie_user_id(provider_id: &str, cookies: &BTreeMap<String, String>) -> Option<String> {
    let keys: &[&str] = match provider_id {
        "kugou" => &["userid", "KugooID", "uid"],
        "qqmusic" => &["uin", "wxuin", "p_uin"],
        "bilibili" => &["DedeUserID"],
        "netease" => &["__uid", "uid"],
        _ => &[],
    };
    keys.iter()
        .find_map(|key| cookies.get(*key))
        .map(|value| value.trim_start_matches('o').trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn qr_image_bytes(image_base64: Option<&str>, content_url: &str) -> SourceResult<Vec<u8>> {
    if let Some(encoded) = image_base64.map(str::trim).filter(|s| !s.is_empty()) {
        return base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|error| SourceError::Auth(format!("invalid QR image payload: {error}")));
    }
    if let Some(rest) = content_url.strip_prefix("data:image/")
        && let Some((_, encoded)) = rest.split_once(";base64,")
    {
        return base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|error| SourceError::Auth(format!("invalid QR data URI: {error}")));
    }
    render_qr_png(content_url)
}

fn render_qr_png(text: &str) -> SourceResult<Vec<u8>> {
    const SCALE: u32 = 8;
    const BORDER: u32 = 4;
    let code = QrCode::new(text.as_bytes())
        .map_err(|error| SourceError::Auth(format!("could not encode QR code: {error}")))?;
    let width = code.width() as u32;
    let colors = code.to_colors();
    let side = (width + BORDER * 2) * SCALE;
    let mut image = GrayImage::from_pixel(side, side, Luma([255u8]));
    for (index, color) in colors.into_iter().enumerate() {
        if color != Color::Dark {
            continue;
        }
        let x = (index as u32 % width + BORDER) * SCALE;
        let y = (index as u32 / width + BORDER) * SCALE;
        for dy in 0..SCALE {
            for dx in 0..SCALE {
                image.put_pixel(x + dx, y + dy, Luma([0u8]));
            }
        }
    }
    let mut png = Vec::new();
    DynamicImage::ImageLuma8(image)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|error| SourceError::Other(format!("could not encode QR PNG: {error}")))?;
    Ok(png)
}

/// Bounded sidecar store preserving full `musid_dli::Track` records (notably
/// `extra` hashes/resource IDs and `available_qualities`) across search, chart
/// sync, collection expansion, and restarts.
#[derive(Default)]
struct TrackCache {
    order: VecDeque<String>,
    entries: HashMap<String, Track>,
}

impl TrackCache {
    fn insert(&mut self, key: String, track: Track) {
        if let std::collections::hash_map::Entry::Occupied(mut occupied) =
            self.entries.entry(key.clone())
        {
            occupied.insert(track);
            return;
        }
        while self.entries.len() >= MAX_CACHED_TRACKS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, track);
    }
}

pub(crate) struct TrackStore {
    cache: Mutex<TrackCache>,
    path: Option<PathBuf>,
    generation: AtomicU64,
    flushed: AtomicU64,
    flushing: AtomicBool,
}

impl TrackStore {
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            cache: Mutex::new(TrackCache::default()),
            path: None,
            generation: AtomicU64::new(0),
            flushed: AtomicU64::new(0),
            flushing: AtomicBool::new(false),
        }
    }

    fn open(path: Option<PathBuf>) -> Self {
        let mut cache = TrackCache::default();
        if let Some(ref file) = path
            && let Ok(bytes) = std::fs::read(file)
            && let Ok(stored) = serde_json::from_slice::<Vec<Track>>(&bytes)
        {
            for track in stored {
                cache.insert(object_id_of(&track.id), track);
            }
        }
        Self {
            cache: Mutex::new(cache),
            path,
            generation: AtomicU64::new(0),
            flushed: AtomicU64::new(0),
            flushing: AtomicBool::new(false),
        }
    }

    /// Records `tracks` immediately in memory and schedules a single coalesced
    /// background `spawn_blocking` disk flush so Tokio worker threads never
    /// block on JSON serialization or atomic tempfile persistence.
    fn record_many(self: &Arc<Self>, tracks: &[Track]) {
        if tracks.is_empty() {
            return;
        }
        {
            let mut guard = self.cache.lock();
            for track in tracks {
                guard.insert(object_id_of(&track.id), track.clone());
            }
        }
        if self.path.is_none() {
            return;
        }
        self.generation.fetch_add(1, Ordering::Release);
        if self.flushing.swap(true, Ordering::AcqRel) {
            return;
        }
        let store = Arc::clone(self);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            drop(handle.spawn_blocking(move || store.flush_loop()));
        } else {
            store.flush_loop();
        }
    }

    fn flush_loop(&self) {
        let Some(ref path) = self.path else {
            self.flushing.store(false, Ordering::Release);
            return;
        };
        loop {
            let target = self.generation.load(Ordering::Acquire);
            if self.flushed.load(Ordering::Relaxed) >= target {
                self.flushing.store(false, Ordering::Release);
                if self.generation.load(Ordering::Acquire) > target
                    && !self.flushing.swap(true, Ordering::AcqRel)
                {
                    continue;
                }
                break;
            }
            let snapshot = {
                let guard = self.cache.lock();
                guard
                    .order
                    .iter()
                    .filter_map(|key| guard.entries.get(key).cloned())
                    .collect::<Vec<_>>()
            };
            if let Err(error) = persist_tracks(path, &snapshot) {
                tracing::warn!(
                    %error,
                    path = %path.display(),
                    "could not write the musid track store"
                );
                // The next recorded tracks start a flush of their own.
                self.flushing.store(false, Ordering::Release);
                break;
            }
            self.flushed.store(target, Ordering::Release);
        }
    }

    fn lookup(&self, object_id: &str, playable: Option<&library::Playable>) -> SourceResult<Track> {
        if let Some(found) = self.cache.lock().entries.get(object_id).cloned() {
            return Ok(found);
        }
        let mut track = track_of(object_id)?;
        if let Some(playable) = playable {
            if !playable.names.title.is_empty() {
                track.title.clone_from(&playable.names.title);
            }
            if !playable.names.album_artist.is_empty() {
                track.artists = playable
                    .names
                    .album_artist
                    .split(" / ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            if !playable.names.album.is_empty() {
                track.album = Some(playable.names.album.clone());
            }
            if playable.duration_millis > 0 {
                track.duration = Some(Duration::from_millis(playable.duration_millis));
            }
        }
        Ok(track)
    }
}

/// Writes the store next to itself and moves it into place, so a reader never sees half of it.
fn persist_tracks(path: &Path, tracks: &[Track]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| std::io::Error::other("the track store has no folder"))?;
    std::fs::create_dir_all(parent)?;
    let bytes =
        serde_json::to_vec(tracks).map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.persist(path).map_err(|persist| persist.error)?;
    Ok(())
}

/// One chart, user playlist, or imported playlist as a shelf the Catalog can hold.
pub(crate) struct ChartShelf {
    pub(crate) object_id: String,
    pub(crate) name: String,
    pub(crate) entries: Vec<library::PlaylistEntryObservation>,
    pub(crate) artwork: Option<Vec<u8>>,
}

/// What one service answered for its charts.
pub(crate) struct ChartChunk {
    tracks: Vec<Track>,
    shelf: ChartShelf,
}

/// One sync's charts: the batch to admit, the shelves to write, and whether
/// every service answered without errors.
pub(crate) struct Charts {
    pub(crate) batch: library::CatalogBatch,
    pub(crate) shelves: Vec<ChartShelf>,
    pub(crate) listed: bool,
}

/// One live-search page: catalog entities, optional imported playlist shelves
/// (when the user pastes a playlist share URL), and per-kind `more` flags.
#[derive(Default)]
pub(crate) struct LiveSearchResult {
    pub(crate) batch: library::CatalogBatch,
    pub(crate) shelves: Vec<ChartShelf>,
    pub(crate) more: [bool; 3],
}

/// Builds the default registry with all compiled-in providers enabled and no
/// filesystem backing (suitable for stateless callers and unit tests).
#[cfg(test)]
pub(crate) fn registry() -> Arc<ProviderRegistry> {
    build_registry(&SessionStore::default(), None, &[])
}

fn build_registry(
    sessions: &SessionStore,
    youtube_dir: Option<&Path>,
    disabled_providers: &[String],
) -> Arc<ProviderRegistry> {
    let mut registry = ProviderRegistry::new();

    musid_dli::source_netease::NeteaseProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_qqmusic::QqMusicProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_kugou::KugouProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_kuwo::KuwoProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_migu::MiguProvider::new().register(&mut registry);
    musid_dli::source_bilibili::BilibiliProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_jamendo::JamendoProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_apple::AppleMusicProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_fivesing::FivesingProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);
    musid_dli::source_qianqian::QianqianProvider::new().register(&mut registry);
    musid_dli::source_joox::JooxProvider::new()
        .with_session_store(sessions.clone())
        .register(&mut registry);

    if let Some(dir) = youtube_dir {
        match musid_dli::source_youtube_music::RustyPipeProvider::new(dir) {
            Ok(youtube) => {
                let provider = Arc::new(youtube);
                registry.register_search(Arc::clone(&provider) as Arc<dyn musid_dli::TrackSearch>);
                registry.register_stream_resolver(provider as Arc<dyn musid_dli::StreamResolver>);
            }
            Err(error) => {
                tracing::warn!(%error, "could not initialize YouTube Music provider");
            }
        }
    }

    // Disabling a provider removes it from discovery (search, charts,
    // playlists, links) while keeping stream/lyrics slots active so tracks
    // already saved in the Catalog or Queue remain playable.
    for disabled in disabled_providers {
        let id = disabled.trim();
        registry.unregister_search(id);
        registry.unregister_chart(id);
        registry.unregister_playlist(id);
        registry.unregister_link_resolver(id);
    }

    Arc::new(registry)
}

/// A musid source: the provider registry, bounded track sidecar store, LX custom sources, and caches.
pub(crate) struct MusidSource {
    registry: Arc<ProviderRegistry>,
    /// The same registry without YouTube Music, when this one has it: what a search asks while
    /// YouTube cannot be reached (see [`Self::search_registry`]).
    registry_without_youtube: Option<Arc<ProviderRegistry>>,
    tracks: Arc<TrackStore>,
    lx_sources: Option<Arc<crate::musid_lx::LxSourceManager>>,
    stream_cache: Arc<StreamCache>,
    negative_cache: Arc<NegativeCache>,
    lyrics_cache: Arc<LyricsCache>,
}

impl MusidSource {
    #[cfg(test)]
    pub(crate) fn new(registry: Arc<ProviderRegistry>) -> Self {
        Self {
            registry,
            registry_without_youtube: None,
            tracks: Arc::new(TrackStore::in_memory()),
            lx_sources: None,
            stream_cache: Arc::new(StreamCache::new(Duration::from_secs(900), 256)),
            negative_cache: Arc::new(NegativeCache::new(NegativeTtlPolicy::standard(), 256)),
            lyrics_cache: Arc::new(LyricsCache::new(LyricsCacheConfig::default())),
        }
    }

    fn with_shared(
        registry: Arc<ProviderRegistry>,
        registry_without_youtube: Option<Arc<ProviderRegistry>>,
        tracks: Arc<TrackStore>,
        stream_cache: Arc<StreamCache>,
        negative_cache: Arc<NegativeCache>,
        lyrics_cache: Arc<LyricsCache>,
    ) -> Self {
        Self {
            registry,
            registry_without_youtube,
            tracks,
            lx_sources: None,
            stream_cache,
            negative_cache,
            lyrics_cache,
        }
    }

    fn with_lx_sources(mut self, lx_sources: Arc<crate::musid_lx::LxSourceManager>) -> Self {
        self.lx_sources = Some(lx_sources);
        self
    }

    /// Keyword search across every enabled provider, plus direct URL / share
    /// link resolution when `query` carries an `http://` or `https://` link.
    ///
    /// In Rufin's search contract, `offsets[kind] == None` means that entity
    /// kind was not requested, `Some(0)` requests page 1, and `Some(N)`
    /// requests subsequent pages starting at `N`.
    pub(crate) async fn live_search(
        &self,
        source_id: &str,
        query: &str,
        offsets: [Option<usize>; 3],
    ) -> SourceResult<LiveSearchResult> {
        let trimmed = query.trim();
        if trimmed.is_empty() || offsets.iter().all(Option::is_none) {
            return Ok(LiveSearchResult::default());
        }

        let track_offset = offsets[0];
        let first_page = offsets.iter().all(|offset| offset.unwrap_or(0) == 0);
        if first_page
            && let Some(url) = extract_http_url(trimmed)
            && let Some(resolved) = self.resolve_shared_link(source_id, url).await
        {
            return Ok(resolved);
        }

        // Only tracks paginate across remote pages; album and artist rows are
        // derived from track batches on the pages where tracks are requested.
        if track_offset.is_none() && !first_page {
            return Ok(LiveSearchResult::default());
        }
        let offset = track_offset.unwrap_or(0);
        let page = (offset / library::SEARCH_PAGE) as u32 + 1;
        let search_query = SearchQuery {
            keyword: trimmed.to_owned(),
            page,
            page_size: SEARCH_PROVIDER_PAGE_SIZE,
        };
        let options = AggregationOptions {
            timeout: SEARCH_TIMEOUT,
            deduplicate: true,
            max_pages: 1,
            ..Default::default()
        };
        let registry = self.search_registry().await;
        let found =
            musid_dli::search::aggregate_search_typed(registry.as_ref(), &search_query, &options)
                .await;
        for failure in &found.failures {
            tracing::debug!(
                provider = %failure.provider,
                message = %failure.message,
                "a musid provider answered a search with an error"
            );
        }
        self.tracks.record_many(&found.tracks);
        let has_more_tracks = track_offset.is_some() && !found.tracks.is_empty();
        let mut batch = batch_of(source_id, found.tracks);
        if offsets[1].is_none() {
            batch.albums.clear();
        }
        if offsets[2].is_none() {
            batch.artists.clear();
        }
        Ok(LiveSearchResult {
            batch,
            shelves: Vec::new(),
            more: [has_more_tracks, false, false],
        })
    }

    /// The registry a search asks: this source's own, or the one without YouTube Music while
    /// YouTube cannot be reached from this machine (see [`youtube_reachable`]).
    async fn search_registry(&self) -> Arc<ProviderRegistry> {
        self.registry_for_reach(youtube_reachable().await)
    }

    /// `search_registry` once it is known whether YouTube answers.
    fn registry_for_reach(&self, youtube_reachable: bool) -> Arc<ProviderRegistry> {
        match &self.registry_without_youtube {
            Some(without) if !youtube_reachable => Arc::clone(without),
            _ => Arc::clone(&self.registry),
        }
    }

    async fn resolve_shared_link(&self, source_id: &str, url: &str) -> Option<LiveSearchResult> {
        // A YouTube link is left alone while YouTube cannot be reached: resolving it would ask
        // the client that panics there.
        let without_youtube = !youtube_reachable().await;
        let resolvers: Vec<Arc<dyn LinkResolver>> = self
            .registry
            .provider_ids()
            .into_iter()
            .filter(|id| !(without_youtube && id == YOUTUBE_MUSIC))
            .filter_map(|id| self.registry.link_provider(&id).cloned())
            .collect();
        if resolvers.is_empty() {
            return None;
        }
        let mut jobs = FuturesUnordered::new();
        for resolver in resolvers {
            let link = url.to_owned();
            jobs.push(async move {
                tokio::time::timeout(SEARCH_TIMEOUT, resolver.resolve_link(&link))
                    .await
                    .ok()
                    .and_then(Result::ok)
            });
        }
        let mut resolved_link = None;
        while let Some(candidate) = jobs.next().await {
            if candidate.is_some() {
                resolved_link = candidate;
                break;
            }
        }
        let resolved_link = resolved_link?;
        match resolved_link {
            ResolvedLink::Track(track) => {
                self.tracks.record_many(std::slice::from_ref(&track));
                Some(LiveSearchResult {
                    batch: batch_of(source_id, vec![track]),
                    shelves: Vec::new(),
                    more: [false; 3],
                })
            }
            ResolvedLink::Album(album) => {
                let provider_id = album.id.provider.clone();
                let album_id = album.id.id.clone();
                let tracks = match self.registry.album_provider(&provider_id) {
                    Some(provider) => {
                        tokio::time::timeout(SEARCH_TIMEOUT, provider.album_tracks(&album_id))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default()
                    }
                    None => Vec::new(),
                };
                self.tracks.record_many(&tracks);
                let batch =
                    album_batch_of(source_id, Some(&album), &provider_id, &album_id, tracks);
                Some(LiveSearchResult {
                    batch,
                    shelves: Vec::new(),
                    more: [false; 3],
                })
            }
            ResolvedLink::Artist(artist) => {
                let provider_id = artist.id.provider.clone();
                let artist_id = artist.id.id.clone();
                let tracks = match self.registry.artist_provider(&provider_id) {
                    Some(provider) => {
                        tokio::time::timeout(SEARCH_TIMEOUT, provider.artist_top_tracks(&artist_id))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default()
                    }
                    None => Vec::new(),
                };
                self.tracks.record_many(&tracks);
                let mut batch = batch_of(source_id, tracks);
                let credit = library::ArtistCredit {
                    object_id: artist_object_id_of(&artist.name),
                    name: artist.name.clone(),
                    sort_text: Some(artist.name.to_lowercase()),
                    musicbrainz_artist_id: None,
                };
                if batch
                    .artists
                    .iter()
                    .all(|existing| existing.object_id != credit.object_id)
                {
                    let mut obs = artist_observation(credit);
                    obs.artwork_binding = artwork_binding(artist.artwork_url.as_deref());
                    batch.artists.push(obs);
                }
                Some(LiveSearchResult {
                    batch,
                    shelves: Vec::new(),
                    more: [false; 3],
                })
            }
            ResolvedLink::Playlist(playlist) => {
                let provider_id = playlist.id.provider.clone();
                let playlist_id = playlist.id.id.clone();
                // A link resolves with whatever page the service answers first, which for
                // some is the first of several; the collection reads the whole playlist.
                let tracks = match self.registry.collection_provider(&provider_id) {
                    Some(provider) => {
                        match tokio::time::timeout(
                            SEARCH_TIMEOUT,
                            provider.playlist_tracks(&playlist_id),
                        )
                        .await
                        {
                            Ok(Ok(list)) if !list.is_empty() => list,
                            _ => playlist.tracks,
                        }
                    }
                    None => playlist.tracks,
                };
                if tracks.is_empty() {
                    return None;
                }
                self.tracks.record_many(&tracks);
                let object_id = format!("Playlist:{provider_id}:{playlist_id}");
                let name = format!("{} · {}", provider_short_name(&provider_id), playlist.title);
                let mut seen = HashSet::new();
                let mut entries = Vec::with_capacity(tracks.len());
                for track in &tracks {
                    let track_object_id = object_id_of(&track.id);
                    if seen.insert(track_object_id.clone()) {
                        entries.push(library::PlaylistEntryObservation {
                            object_id: track_object_id.clone(),
                            track_id: track_object_id,
                        });
                    }
                }
                let artwork = artwork_binding(playlist.artwork_url.as_deref());
                let mut batch = batch_of(source_id, tracks);
                batch.playlists.push(library::PlaylistObservation {
                    object_id: object_id.clone(),
                    name: name.clone(),
                    sort_text: name.to_lowercase(),
                    writable: Some(false),
                    metadata_writable: Some(false),
                    artwork_binding: artwork.clone(),
                });
                Some(LiveSearchResult {
                    batch,
                    shelves: vec![ChartShelf {
                        object_id,
                        name,
                        entries,
                        artwork,
                    }],
                    more: [false; 3],
                })
            }
        }
    }

    /// Expands a partial album or artist collection when opened in Rufin's UI.
    pub(crate) async fn acquire_collection(
        &self,
        observation: &mut library::Observation<'_>,
        collection: &SourceCollection,
        cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> SourceResult<()> {
        if cancelled() {
            return Err(SourceError::Cancelled);
        }
        let source_id = observation.source_id;
        match collection {
            SourceCollection::Album(album_object_id) => {
                let Some((provider_id, raw_album_id)) = album_object_id.split_once(" Album:")
                else {
                    return Ok(());
                };
                let Some(provider) = self.registry.album_provider(provider_id).cloned() else {
                    return Ok(());
                };
                let (album_meta, tracks_res) = tokio::join!(
                    tokio::time::timeout(SEARCH_TIMEOUT, provider.album(raw_album_id)),
                    tokio::time::timeout(SEARCH_TIMEOUT, provider.album_tracks(raw_album_id)),
                );
                if cancelled() {
                    return Err(SourceError::Cancelled);
                }
                let album = album_meta.ok().and_then(Result::ok);
                let tracks = match tracks_res {
                    Ok(Ok(tracks)) => tracks,
                    // The service has no such album any more: what it said of it is all there is.
                    Ok(Err(error)) if !error.is_retryable() => Vec::new(),
                    Ok(Err(error)) => return Err(SourceError::Network(error.to_string())),
                    Err(_) => {
                        return Err(SourceError::Network(
                            "Album tracks request timed out".into(),
                        ));
                    }
                };
                if album.is_none() && tracks.is_empty() {
                    return Ok(());
                }
                self.tracks.record_many(&tracks);
                let batch =
                    album_batch_of(source_id, album.as_ref(), provider_id, raw_album_id, tracks);
                observation.apply_catalog(&batch, true).await?;
                Ok(())
            }
            SourceCollection::Artist(artist_object_id) => {
                let source = library::SourceId::new(source_id);
                let uri = library::source_entity_uri(&source, "artist", artist_object_id);
                let Some(artist_view) = observation
                    .catalog
                    .artist(&uri, false, false, &library::ReadCancellation::new())
                    .await?
                else {
                    return Ok(());
                };
                let artist_name = artist_view.row.name.trim().to_owned();
                if artist_name.is_empty() {
                    return Ok(());
                }
                let options = AggregationOptions {
                    timeout: SEARCH_TIMEOUT,
                    deduplicate: true,
                    max_pages: 1,
                    ..Default::default()
                };
                let query = SearchQuery {
                    keyword: artist_name.clone(),
                    page: 1,
                    page_size: SEARCH_PROVIDER_PAGE_SIZE,
                };
                let registry = self.search_registry().await;
                let found =
                    musid_dli::search::aggregate_search_typed(registry.as_ref(), &query, &options)
                        .await;
                if cancelled() {
                    return Err(SourceError::Cancelled);
                }
                let matching: Vec<Track> = found
                    .tracks
                    .into_iter()
                    .filter(|track| {
                        credits_of(&track.artists)
                            .iter()
                            .any(|credit| credit.name.eq_ignore_ascii_case(&artist_name))
                    })
                    .collect();
                if matching.is_empty() {
                    // A service that answered with an error may answer the next time; the
                    // caller keeps the artist partial instead of completing it empty.
                    if let Some(failure) = found.failures.first() {
                        return Err(SourceError::Network(format!(
                            "{}: {}",
                            failure.provider, failure.message
                        )));
                    }
                    return Ok(());
                }
                self.tracks.record_many(&matching);
                let batch = batch_of(source_id, matching);
                observation.apply_catalog(&batch, true).await?;
                Ok(())
            }
        }
    }

    /// The tracks every chart-bearing service and every signed-in account's
    /// personal playlists publish, as one batch.
    pub(crate) async fn charts(
        &self,
        source_id: &str,
        progress: &(dyn Fn(SourceProgress) + Send + Sync),
        cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> SourceResult<Charts> {
        let provider_ids = self.registry.provider_ids();
        let chart_providers: Vec<Arc<dyn ChartProvider>> = provider_ids
            .iter()
            .filter_map(|id| self.registry.chart_provider(id).cloned())
            .collect();
        let user_playlist_providers: Vec<(
            Arc<dyn AuthenticationProvider>,
            Arc<dyn PlaylistProvider>,
            Arc<dyn CollectionProvider>,
        )> = provider_ids
            .iter()
            .filter_map(|id| {
                Some((
                    self.registry.authentication_provider(id)?.clone(),
                    self.registry.playlist_provider(id)?.clone(),
                    self.registry.collection_provider(id)?.clone(),
                ))
            })
            .collect();
        let hot_playlist_providers: Vec<(Arc<dyn PlaylistProvider>, Arc<dyn CollectionProvider>)> =
            ["netease", "qqmusic", "kugou", "kuwo", "migu", "bilibili"]
                .into_iter()
                .filter(|id| self.registry.search_provider(id).is_some())
                .filter_map(|id| {
                    Some((
                        self.registry.playlist_provider(id)?.clone(),
                        self.registry.collection_provider(id)?.clone(),
                    ))
                })
                .collect();
        let total_jobs =
            chart_providers.len() + hot_playlist_providers.len() + user_playlist_providers.len();
        progress(SourceProgress {
            stage: SourceProgressStage::Connecting,
            completed: 0,
            total: Some(total_jobs),
        });
        let mut jobs: FuturesUnordered<
            std::pin::Pin<Box<dyn std::future::Future<Output = (Vec<ChartChunk>, bool)> + Send>>,
        > = FuturesUnordered::new();
        for provider in chart_providers {
            jobs.push(Box::pin(chart_shelves_of(provider)));
        }
        for (playlists, collections) in hot_playlist_providers {
            jobs.push(Box::pin(hot_playlist_shelves_of(playlists, collections)));
        }
        for (auth, playlists, collections) in user_playlist_providers {
            jobs.push(Box::pin(user_playlist_shelves_of(
                auth,
                playlists,
                collections,
            )));
        }
        let mut tracks = Vec::new();
        let mut shelves = Vec::new();
        let mut listed = true;
        let mut answered = 0usize;
        let mut done = 0;
        loop {
            let found = tokio::select! {
                found = jobs.next() => found,
                _ = tokio::time::sleep(CANCEL_POLL) => {
                    if cancelled() {
                        return Err(SourceError::Cancelled);
                    }
                    continue;
                }
            };
            let Some((chunks, whole)) = found else {
                break;
            };
            listed &= whole;
            if !chunks.is_empty() {
                answered += 1;
            }
            for chunk in chunks {
                tracks.extend(chunk.tracks);
                shelves.push(chunk.shelf);
            }
            done += 1;
            progress(SourceProgress {
                stage: SourceProgressStage::Tracks,
                completed: done,
                total: Some(done + jobs.len()),
            });
        }
        progress(SourceProgress {
            stage: SourceProgressStage::Finalizing,
            completed: 1,
            total: Some(1),
        });
        self.tracks.record_many(&tracks);
        let mut batch = batch_of(source_id, tracks);
        batch.playlists = shelves
            .iter()
            .map(|shelf| library::PlaylistObservation {
                object_id: shelf.object_id.clone(),
                name: shelf.name.clone(),
                sort_text: shelf.name.to_lowercase(),
                writable: Some(false),
                metadata_writable: Some(false),
                artwork_binding: shelf.artwork.clone(),
            })
            .collect();
        Ok(Charts {
            batch,
            shelves,
            listed: listed && answered > 0,
        })
    }

    /// Re-reads the playlists a share link or a saved chart brought in
    /// (`Playlist:{provider}:{id}` and `Playlist:{provider}_chart:{chart}`), so a daily
    /// `complete_source_observation` keeps them listed. A service that fails to answer leaves
    /// its shelf listed as it was; one that no longer has the playlist lets it be retired.
    pub(crate) async fn refresh_imported_playlists(
        &self,
        source_id: &str,
        existing_object_ids: &[String],
        charts: &mut Charts,
    ) {
        for object_id in existing_object_ids {
            let Some(rest) = object_id.strip_prefix("Playlist:") else {
                continue;
            };
            let Some((provider_id, playlist_id)) = rest.split_once(':') else {
                continue;
            };
            let refetched = if let Some(owner) = provider_id.strip_suffix("_chart") {
                // A chart the user saved is kept under `{owner}_chart`, which names no
                // collection: it is read from the chart again.
                match self.registry.chart_provider(owner).cloned() {
                    Some(provider) => saved_chart_tracks(provider, playlist_id).await,
                    None => continue,
                }
            } else {
                match self.registry.collection_provider(provider_id).cloned() {
                    Some(provider) => saved_playlist_tracks(provider, playlist_id).await,
                    None => continue,
                }
            };
            let RefetchedPlaylist {
                tracks,
                title,
                artwork_url,
            } = match refetched {
                Ok(Some(found)) => found,
                // The service no longer lists it: completion retires the shelf.
                Ok(None) => continue,
                Err(error) => {
                    charts.listed = false;
                    tracing::debug!(
                        playlist = %object_id,
                        %error,
                        "a musid provider did not answer for a saved playlist"
                    );
                    continue;
                }
            };
            self.tracks.record_many(&tracks);
            let mut seen = HashSet::new();
            let mut entries = Vec::with_capacity(tracks.len());
            for track in &tracks {
                let track_object_id = object_id_of(&track.id);
                if seen.insert(track_object_id.clone()) {
                    entries.push(library::PlaylistEntryObservation {
                        object_id: track_object_id.clone(),
                        track_id: track_object_id,
                    });
                }
            }
            let owner = provider_id.strip_suffix("_chart").unwrap_or(provider_id);
            let name = format!("{} · {}", provider_short_name(owner), title.trim());
            let artwork =
                artwork_binding(artwork_url.as_deref()).or_else(|| first_artwork_of(&tracks));
            let extra = batch_of(source_id, tracks);
            for album in extra.albums {
                if charts
                    .batch
                    .albums
                    .iter()
                    .all(|existing| existing.object_id != album.object_id)
                {
                    charts.batch.albums.push(album);
                }
            }
            for artist in extra.artists {
                if charts
                    .batch
                    .artists
                    .iter()
                    .all(|existing| existing.object_id != artist.object_id)
                {
                    charts.batch.artists.push(artist);
                }
            }
            for track in extra.tracks {
                if charts
                    .batch
                    .tracks
                    .iter()
                    .all(|existing| existing.object_id != track.object_id)
                {
                    charts.batch.tracks.push(track);
                }
            }
            charts.batch.playlists.push(library::PlaylistObservation {
                object_id: object_id.clone(),
                name: name.clone(),
                sort_text: name.to_lowercase(),
                writable: Some(false),
                metadata_writable: Some(false),
                artwork_binding: artwork.clone(),
            });
            charts.shelves.push(ChartShelf {
                object_id: object_id.clone(),
                name,
                entries,
                artwork,
            });
        }
    }

    /// Fetches all entries of one leaderboard / chart (`chart_id`) on `provider_id`, records
    /// them into `TrackStore`, and builds a `CatalogBatch` (plus an optional `ChartShelf` when
    /// the user chose to save the chart as a library playlist).
    pub(crate) async fn fetch_chart_tracks_batch(
        &self,
        source_id: &str,
        provider_id: &str,
        chart_id: &str,
        save_title: Option<&str>,
    ) -> SourceResult<(
        library::CatalogBatch,
        Option<ChartShelf>,
        Vec<MusidBrowseTrack>,
    )> {
        let runtime = shared_runtime();
        let provider = self
            .registry
            .chart_provider(provider_id)
            .or_else(|| runtime.auth_registry.chart_provider(provider_id))
            .cloned()
            .ok_or(SourceError::InvalidRequest(
                "Provider does not publish charts",
            ))?;
        let entries = tokio::time::timeout(SEARCH_TIMEOUT, provider.chart_tracks(chart_id))
            .await
            .map_err(|_| SourceError::Network("Chart tracks request timed out".into()))?
            .map_err(|err| SourceError::Network(err.to_string()))?;
        let mut seen = HashSet::new();
        let mut tracks = Vec::with_capacity(entries.len());
        let mut ranks = Vec::with_capacity(entries.len());
        for (idx, entry) in entries.into_iter().enumerate() {
            let obj_id = object_id_of(&entry.track.id);
            if seen.insert(obj_id) {
                ranks.push(if entry.rank > 0 {
                    entry.rank
                } else {
                    (idx + 1) as u32
                });
                tracks.push(entry.track);
            }
        }
        self.tracks.record_many(&tracks);
        let rows = browse_tracks_of(source_id, &tracks, Some(&ranks));
        let first_artwork = tracks
            .iter()
            .find_map(|t| artwork_binding(t.artwork_url.as_deref()));
        let mut batch = batch_of(source_id, tracks);
        let shelf = save_title.map(|title| {
            let object_id = format!("Playlist:{provider_id}_chart:{chart_id}");
            let name = format!("{} · {}", provider_short_name(provider_id), title.trim());
            let entries = rows
                .iter()
                .map(|r| library::PlaylistEntryObservation {
                    object_id: r.object_id.clone(),
                    track_id: r.object_id.clone(),
                })
                .collect();
            batch.playlists.push(library::PlaylistObservation {
                object_id: object_id.clone(),
                name: name.clone(),
                sort_text: name.to_lowercase(),
                writable: Some(false),
                metadata_writable: Some(false),
                artwork_binding: first_artwork.clone(),
            });
            ChartShelf {
                object_id,
                name,
                entries,
                artwork: first_artwork,
            }
        });
        Ok((batch, shelf, rows))
    }

    /// Fetches all tracks of one public playlist (`playlist_id`) on `provider_id`, records
    /// them into `TrackStore`, and builds a `CatalogBatch` (plus an optional `ChartShelf` when
    /// saving the playlist into the user's Library Playlists).
    pub(crate) async fn fetch_playlist_tracks_batch(
        &self,
        source_id: &str,
        provider_id: &str,
        playlist_id: &str,
        save_meta: Option<(&str, Option<&str>)>,
    ) -> SourceResult<(
        library::CatalogBatch,
        Option<ChartShelf>,
        Vec<MusidBrowseTrack>,
    )> {
        let runtime = shared_runtime();
        let provider = self
            .registry
            .collection_provider(provider_id)
            .or_else(|| runtime.auth_registry.collection_provider(provider_id))
            .cloned()
            .ok_or(SourceError::InvalidRequest(
                "Provider does not publish playlists",
            ))?;

        let mut tracks =
            match tokio::time::timeout(SEARCH_TIMEOUT, provider.playlist_tracks(playlist_id)).await
            {
                Ok(Ok(list)) => list,
                // A service that cannot say why it failed may answer next time: the caller sees it.
                Ok(Err(error)) if error.is_retryable() => {
                    return Err(SourceError::Network(error.to_string()));
                }
                Ok(Err(_)) => Vec::new(),
                Err(_) => {
                    return Err(SourceError::Network(
                        "Playlist tracks request timed out".into(),
                    ));
                }
            };
        let mut fetched_cover = None;
        let mut fetched_title = None;
        if tracks.is_empty() {
            let pl = tokio::time::timeout(SEARCH_TIMEOUT, provider.playlist(playlist_id))
                .await
                .map_err(|_| SourceError::Network("Playlist detail request timed out".into()))?
                .map_err(|err| SourceError::Network(err.to_string()))?;
            fetched_cover = pl.artwork_url;
            fetched_title = Some(pl.title);
            tracks = pl.tracks;
        }

        let mut seen = HashSet::new();
        tracks.retain(|t| seen.insert(object_id_of(&t.id)));
        self.tracks.record_many(&tracks);
        let rows = browse_tracks_of(source_id, &tracks, None);
        let first_artwork = tracks
            .iter()
            .find_map(|t| artwork_binding(t.artwork_url.as_deref()));
        let mut batch = batch_of(source_id, tracks);
        let shelf = save_meta
            .filter(|_| !rows.is_empty())
            .map(|(title, cover_url)| {
                let object_id = format!("Playlist:{provider_id}:{playlist_id}");
                let clean_title = if title.trim().is_empty() {
                    fetched_title.as_deref().unwrap_or(playlist_id)
                } else {
                    title.trim()
                };
                let name = format!("{} · {clean_title}", provider_short_name(provider_id));
                let artwork = artwork_binding(cover_url.or(fetched_cover.as_deref()))
                    .or_else(|| first_artwork.clone());
                let entries = rows
                    .iter()
                    .map(|r| library::PlaylistEntryObservation {
                        object_id: r.object_id.clone(),
                        track_id: r.object_id.clone(),
                    })
                    .collect();
                batch.playlists.push(library::PlaylistObservation {
                    object_id: object_id.clone(),
                    name: name.clone(),
                    sort_text: name.to_lowercase(),
                    writable: Some(false),
                    metadata_writable: Some(false),
                    artwork_binding: artwork.clone(),
                });
                ChartShelf {
                    object_id,
                    name,
                    entries,
                    artwork,
                }
            });
        Ok((batch, shelf, rows))
    }

    /// Searches enabled providers for clean studio equivalents of `target`
    /// (`score >= min_score` and no asymmetric live/remix/cover/instrumental
    /// version token) for cross-source stream unblock and lyrics fallback.
    async fn cross_provider_alternatives(&self, target: &Track, min_score: u8) -> Vec<Track> {
        let title = target.title.trim();
        if title.is_empty() {
            return Vec::new();
        }
        let keyword = match target
            .artists
            .first()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
        {
            Some(artist) => format!("{title} {artist}"),
            None => title.to_owned(),
        };
        let query = SearchQuery {
            keyword,
            page: 1,
            page_size: 10,
        };
        let options = AggregationOptions {
            timeout: SEARCH_TIMEOUT,
            deduplicate: false,
            max_pages: 1,
            ..Default::default()
        };
        let registry = self.search_registry().await;
        let found =
            musid_dli::search::aggregate_search_typed(registry.as_ref(), &query, &options).await;
        if found.tracks.is_empty() {
            return Vec::new();
        }
        // Only the matches a stream or lyrics request may play are kept, for the request that
        // plays one of them later; the rest of the page would push tracks a page still shows
        // out of the bounded store.
        let matches: Vec<Track> = rank_alternatives(target, &found.tracks, min_score)
            .into_iter()
            .filter(|candidate| !candidate.flags.version_token_mismatch)
            .map(|candidate| candidate.track)
            .collect();
        self.tracks.record_many(&matches);
        matches
    }

    /// Resolves a musid track into an HTTP stream with all required CDN headers,
    /// using `StreamCache` + `NegativeCache` + `ProviderHealthMonitor` and
    /// transparently falling back across matched cross-provider equivalents
    /// when the primary track is VIP-locked, geo-blocked, or a 30s preview.
    pub(crate) async fn resolve_stream(
        &self,
        track_object_id: &str,
        playable: Option<&library::Playable>,
        quality: crate::AudioQuality,
    ) -> SourceResult<audio_processing::ResolvedStream> {
        tokio::time::timeout(
            RESOLVE_BUDGET,
            self.resolve_stream_within(track_object_id, playable, quality),
        )
        .await
        .map_err(|_| SourceError::Network("Stream resolution timed out".into()))?
    }

    async fn resolve_stream_within(
        &self,
        track_object_id: &str,
        playable: Option<&library::Playable>,
        quality: crate::AudioQuality,
    ) -> SourceResult<audio_processing::ResolvedStream> {
        let track = self.tracks.lookup(track_object_id, playable)?;
        // A YouTube track has no stream where YouTube cannot be reached, and asking for one
        // would take the app down (see `youtube_reachable`).
        if track.id.provider == YOUTUBE_MUSIC && !youtube_reachable().await {
            return Err(SourceError::Network(
                "YouTube Music cannot be reached from this network".into(),
            ));
        }
        let options = ResolveOptions {
            quality: musid_quality(quality),
        };
        if let Some(cached) = self.stream_cache.get(&track.id, options.quality)
            && !is_truncated_preview(&track, &cached)
        {
            return Ok(resolved_stream_of(cached));
        }

        let prefer_lx = self
            .lx_sources
            .as_ref()
            .is_some_and(|lx| lx.prefer_lx() && lx.has_enabled_scripts_for(&track.id.provider));
        if prefer_lx
            && let Some(ref lx) = self.lx_sources
            && let Some(lx_stream) = lx.resolve_stream(&track, lx_quality(quality)).await
            && !is_truncated_preview(&track, &lx_stream)
        {
            self.stream_cache
                .insert(track.id.clone(), options.quality, lx_stream.clone());
            return Ok(resolved_stream_of(lx_stream));
        }

        let pipeline = ResolvePipeline {
            health: Some(self.registry.health_monitor()),
            cache: Some(&self.stream_cache),
            negative: Some(&self.negative_cache),
        };
        let primary = resolve_candidates_cached(
            self.registry.as_ref(),
            pipeline,
            std::slice::from_ref(&track),
            &options,
            RESOLVE_TIMEOUT,
        )
        .await;

        let stream = match primary {
            Ok(stream) if !is_truncated_preview(&track, &stream) => stream,
            Ok(preview_stream) => {
                if !prefer_lx
                    && let Some(ref lx) = self.lx_sources
                    && let Some(lx_stream) = lx.resolve_stream(&track, lx_quality(quality)).await
                    && !is_truncated_preview(&track, &lx_stream)
                {
                    self.stream_cache
                        .insert(track.id.clone(), options.quality, lx_stream.clone());
                    return Ok(resolved_stream_of(lx_stream));
                }
                let fallbacks: Vec<Track> = self
                    .cross_provider_alternatives(&track, CROSS_PROVIDER_MIN_SCORE)
                    .await
                    .into_iter()
                    .filter(|alt| alt.id.provider != "apple")
                    .take(5)
                    .collect();
                if fallbacks.is_empty() {
                    preview_stream
                } else {
                    match resolve_candidates_cached(
                        self.registry.as_ref(),
                        pipeline,
                        &fallbacks,
                        &options,
                        FALLBACK_RESOLVE_TIMEOUT,
                    )
                    .await
                    {
                        Ok(full_stream) if !is_truncated_preview(&track, &full_stream) => {
                            full_stream
                        }
                        _ => preview_stream,
                    }
                }
            }
            Err(primary_failures) => {
                if !prefer_lx
                    && let Some(ref lx) = self.lx_sources
                    && let Some(lx_stream) = lx.resolve_stream(&track, lx_quality(quality)).await
                    && !is_truncated_preview(&track, &lx_stream)
                {
                    self.stream_cache
                        .insert(track.id.clone(), options.quality, lx_stream.clone());
                    return Ok(resolved_stream_of(lx_stream));
                }
                let fallbacks: Vec<Track> = self
                    .cross_provider_alternatives(&track, CROSS_PROVIDER_MIN_SCORE)
                    .await
                    .into_iter()
                    .filter(|alt| alt.id.provider != "apple")
                    .take(5)
                    .collect();
                if fallbacks.is_empty() {
                    return Err(resolve_failure(&primary_failures));
                }
                resolve_candidates_cached(
                    self.registry.as_ref(),
                    pipeline,
                    &fallbacks,
                    &options,
                    FALLBACK_RESOLVE_TIMEOUT,
                )
                .await
                .map_err(|_| resolve_failure(&primary_failures))?
            }
        };

        Ok(resolved_stream_of(stream))
    }

    /// Fetches structured lyrics (word-by-word karaoke cues, translation, and
    /// romanization) for a musid track, with `LyricsCache` memoization and
    /// cross-provider karaoke fallback for lyric-less streams (e.g. Bilibili,
    /// YouTube Music, Jamendo).
    pub(crate) async fn lyrics(
        &self,
        catalog: &library::Catalog,
        media_uri: &str,
        track_object_id: &str,
    ) -> SourceResult<Option<lyrics::LyricsBundle>> {
        tokio::time::timeout(
            LYRICS_BUDGET,
            self.lyrics_within(catalog, media_uri, track_object_id),
        )
        .await
        .map_err(|_| SourceError::Network("Lyrics request timed out".into()))?
    }

    async fn lyrics_within(
        &self,
        catalog: &library::Catalog,
        media_uri: &str,
        track_object_id: &str,
    ) -> SourceResult<Option<lyrics::LyricsBundle>> {
        let playable = catalog.playable_by_uri(media_uri).await?;
        let track = self.tracks.lookup(track_object_id, playable.as_ref())?;
        if let Some(cached) = self
            .lyrics_cache
            .document_get(&track.id.provider, &track.id.id)
        {
            return Ok(cached.and_then(lyrics_bundle_of));
        }

        // As for a stream: lyrics of a YouTube track are not asked for where YouTube is silent.
        if track.id.provider == YOUTUBE_MUSIC && !youtube_reachable().await {
            return Err(SourceError::Network(
                "YouTube Music cannot be reached from this network".into(),
            ));
        }
        let mut saw_transient_error = false;
        let mut depends_on_account = false;
        if let Some(provider) = self.registry.lyrics_provider(&track.id.provider) {
            match tokio::time::timeout(SEARCH_TIMEOUT, provider.lyrics(&track)).await {
                Ok(Ok(Some(document))) if has_nonempty_lyrics(&document) => {
                    self.lyrics_cache.document_put(
                        &track.id.provider,
                        &track.id.id,
                        Some(&document),
                    );
                    return Ok(lyrics_bundle_of(document));
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    saw_transient_error |= error.is_retryable();
                    depends_on_account |= needs_account(&error);
                    tracing::debug!(
                        provider = %track.id.provider,
                        %error,
                        "a musid provider answered a lyrics request with an error"
                    );
                }
                Err(_) => {
                    saw_transient_error = true;
                }
            }
        }

        if let Some(ref lx) = self.lx_sources
            && let Some(document) = lx.resolve_lyrics(&track).await
            && has_nonempty_lyrics(&document)
        {
            self.lyrics_cache
                .document_put(&track.id.provider, &track.id.id, Some(&document));
            return Ok(lyrics_bundle_of(document));
        }

        // Cross-provider fallback: match equivalent tracks on providers with a
        // registered lyrics slot (preferring rich word-timed/translated sources).
        let mut alternatives: Vec<Track> = self
            .cross_provider_alternatives(&track, CROSS_PROVIDER_MIN_SCORE)
            .await
            .into_iter()
            .filter(|alt| self.registry.lyrics_provider(&alt.id.provider).is_some())
            .collect();
        alternatives.sort_by_key(|alt| lyrics_provider_rank(&alt.id.provider));

        for candidate in alternatives.into_iter().take(3) {
            let Some(provider) = self.registry.lyrics_provider(&candidate.id.provider) else {
                continue;
            };
            match tokio::time::timeout(SEARCH_TIMEOUT, provider.lyrics(&candidate)).await {
                Ok(Ok(Some(document))) if has_nonempty_lyrics(&document) => {
                    self.lyrics_cache.document_put(
                        &track.id.provider,
                        &track.id.id,
                        Some(&document),
                    );
                    return Ok(lyrics_bundle_of(document));
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    saw_transient_error |= error.is_retryable();
                    depends_on_account |= needs_account(&error);
                }
                Err(_) => {
                    saw_transient_error = true;
                }
            }
        }

        if !saw_transient_error && !depends_on_account {
            self.lyrics_cache
                .document_put(&track.id.provider, &track.id.id, None);
        }
        Ok(None)
    }
}

fn is_truncated_preview(track: &Track, stream: &StreamInfo) -> bool {
    track
        .duration
        .is_some_and(|full| full > Duration::from_secs(45))
        && stream
            .duration
            .is_some_and(|served| served <= Duration::from_secs(35))
}

fn has_nonempty_lyrics(document: &LyricDocument) -> bool {
    !document.lines.is_empty() || !document.original.trim().is_empty()
}

fn lyrics_provider_rank(provider_id: &str) -> u8 {
    match provider_id {
        "netease" | "qqmusic" | "kugou" => 0,
        "kuwo" | "migu" => 1,
        _ => 2,
    }
}

/// Converts a `musid_dli::LyricDocument` into Rufin's multi-document
/// `lyrics::LyricsBundle`, preserving word-level karaoke timing (KRC / MRC /
/// lrcx / YRC), line or document-level translations, and romanizations.
fn lyrics_bundle_of(mut document: LyricDocument) -> Option<lyrics::LyricsBundle> {
    let translation_doc = document
        .translation
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| musid_dli::lyrics::parse_document(text).ok());
    let romanization_doc = document
        .romanization
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| musid_dli::lyrics::parse_document(text).ok());
    if translation_doc.is_some() || romanization_doc.is_some() {
        document.materialize_layers(
            translation_doc.as_ref(),
            romanization_doc.as_ref(),
            musid_dli::lyrics::LAYER_ALIGNMENT_TOLERANCE_MS,
        );
    }

    if document.lines.is_empty() {
        return lyrics::lyrics_from_edited_text(&document.original).map(|mut bundle| {
            bundle.origin = lyrics::LyricsOrigin::Native;
            bundle
        });
    }

    let mut original_lines = Vec::with_capacity(document.lines.len());
    let mut translations_by_lang: BTreeMap<String, Vec<lyrics::LyricsLine>> = BTreeMap::new();
    let mut pronunciation_lines = Vec::new();

    for line in &document.lines {
        let mut cue_lines = Vec::new();
        let mut built_cue_text = String::new();
        if !line.words.is_empty() {
            let mut cues = Vec::with_capacity(line.words.len());
            for word in &line.words {
                if word.text.is_empty() {
                    continue;
                }
                let byte_start = built_cue_text.len();
                built_cue_text.push_str(&word.text);
                let byte_end_exclusive = built_cue_text.len();
                let end_millis =
                    (word.duration_ms > 0).then(|| word.start_ms.saturating_add(word.duration_ms));
                cues.push(lyrics::LyricsCue {
                    text: word.text.clone(),
                    start_millis: word.start_ms,
                    end_millis,
                    byte_start,
                    byte_end_exclusive,
                });
            }
            if !cues.is_empty() {
                let end_millis = line
                    .end_ms
                    .or_else(|| cues.iter().filter_map(|cue| cue.end_millis).max());
                cue_lines.push(lyrics::LyricsCueLine {
                    text: built_cue_text.clone(),
                    start_millis: Some(line.start_ms),
                    end_millis,
                    agent_id: None,
                    cues,
                });
            }
        }
        let text = if line.text.trim().is_empty() {
            built_cue_text
        } else {
            line.text.clone()
        };
        if text.trim().is_empty() && cue_lines.is_empty() {
            continue;
        }
        original_lines.push(lyrics::LyricsLine {
            text,
            start_millis: Some(line.start_ms),
            end_millis: line.end_ms,
            cue_lines,
        });

        for (lang_key, translated) in &line.translations {
            let translated = translated.trim();
            if translated.is_empty() {
                continue;
            }
            let normalized_lang = normalize_translation_lang(lang_key);
            translations_by_lang
                .entry(normalized_lang)
                .or_default()
                .push(lyrics::LyricsLine {
                    text: translated.to_owned(),
                    start_millis: Some(line.start_ms),
                    end_millis: line.end_ms,
                    cue_lines: Vec::new(),
                });
        }

        if let Some(roma) = line
            .romanization
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pronunciation_lines.push(lyrics::LyricsLine {
                text: roma.to_owned(),
                start_millis: Some(line.start_ms),
                end_millis: line.end_ms,
                cue_lines: Vec::new(),
            });
        }
    }

    if original_lines.is_empty() {
        return None;
    }

    let mut documents = Vec::new();
    let mut original_doc = lyrics::LyricsDocument {
        role: lyrics::LyricsRole::Original,
        language: None,
        offset_millis: 0,
        length_millis: None,
        label: None,
        subtitle_file: None,
        lines: original_lines,
        agents: Vec::new(),
    };
    original_doc.normalize_timing_and_language();
    documents.push(original_doc);

    if translations_by_lang.is_empty()
        && let Some(raw_translation) = document
            .translation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && let Some(parsed) = lyrics::lyrics_from_edited_text(raw_translation)
    {
        for mut doc in parsed.documents().iter().cloned() {
            doc.role = lyrics::LyricsRole::Translation;
            if doc.language.is_none() {
                doc.language = Some("zh".to_owned());
            }
            doc.normalize_timing_and_language();
            documents.push(doc);
        }
    } else {
        for (lang, lines) in translations_by_lang {
            if lines.is_empty() {
                continue;
            }
            let mut trans_doc = lyrics::LyricsDocument {
                role: lyrics::LyricsRole::Translation,
                language: Some(lang),
                offset_millis: 0,
                length_millis: None,
                label: None,
                subtitle_file: None,
                lines,
                agents: Vec::new(),
            };
            trans_doc.normalize_timing_and_language();
            documents.push(trans_doc);
        }
    }

    if pronunciation_lines.is_empty()
        && let Some(raw_roma) = document
            .romanization
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && let Some(parsed) = lyrics::lyrics_from_edited_text(raw_roma)
    {
        for mut doc in parsed.documents().iter().cloned() {
            doc.role = lyrics::LyricsRole::Pronunciation;
            doc.language = None;
            doc.normalize_timing_and_language();
            documents.push(doc);
        }
    } else if !pronunciation_lines.is_empty() {
        let mut roma_doc = lyrics::LyricsDocument {
            role: lyrics::LyricsRole::Pronunciation,
            language: None,
            offset_millis: 0,
            length_millis: None,
            label: None,
            subtitle_file: None,
            lines: pronunciation_lines,
            agents: Vec::new(),
        };
        roma_doc.normalize_timing_and_language();
        documents.push(roma_doc);
    }

    lyrics::lyrics_with_displayable_content(lyrics::LyricsBundle::from_documents(
        lyrics::LyricsOrigin::Native,
        documents,
    ))
}

fn normalize_translation_lang(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed == musid_dli::UNSPECIFIED_LANGUAGE
    {
        "zh".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extract_http_url(input: &str) -> Option<&str> {
    let start = input.find("https://").or_else(|| input.find("http://"))?;
    let tail = input.get(start..)?;
    let end = tail
        .find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | '>' | ']' | '"' | '\'' | '）'))
        .unwrap_or(tail.len());
    tail.get(..end).filter(|url| url.len() > "https://".len())
}

/// Canonical upstream web page URL for a musid entity (`track`, `album`, `playlist`).
pub(crate) fn detail_web_url(kind: &str, object_id: &str) -> Option<String> {
    match kind {
        "track" => {
            let (provider, id) = object_id.split_once(':')?;
            if id.is_empty() {
                return None;
            }
            Some(match provider {
                "netease" => format!("https://music.163.com/#/song?id={id}"),
                "qqmusic" => format!("https://y.qq.com/n/ryqq/songDetail/{id}"),
                "kugou" => format!("https://www.kugou.com/song/#hash={id}"),
                "kuwo" => format!("https://www.kuwo.cn/play_detail/{id}"),
                "migu" => format!("https://music.migu.cn/v3/music/song/{id}"),
                "bilibili" => format!("https://www.bilibili.com/video/{id}"),
                "youtube-music" => format!("https://music.youtube.com/watch?v={id}"),
                "jamendo" => format!("https://www.jamendo.com/track/{id}"),
                "apple" => format!("https://music.apple.com/song/{id}"),
                "fivesing" => {
                    let (song_id, kind) = id.split_once(':').unwrap_or((id, "yc"));
                    format!("https://5sing.kugou.com/{kind}/{song_id}.html")
                }
                "qianqian" => format!("https://music.91q.com/song/{id}"),
                "joox" => format!("https://www.joox.com/intl/single/{id}"),
                _ => return None,
            })
        }
        "album" => {
            let (provider, id) = object_id.split_once(" Album:")?;
            if id.is_empty() {
                return None;
            }
            Some(match provider {
                "netease" => format!("https://music.163.com/#/album?id={id}"),
                "qqmusic" => format!("https://y.qq.com/n/ryqq/albumDetail/{id}"),
                "kugou" => format!("https://www.kugou.com/yy/album/single/{id}.html"),
                "kuwo" => format!("https://www.kuwo.cn/album_detail/{id}"),
                "migu" => format!("https://music.migu.cn/v3/music/album/{id}"),
                "jamendo" => format!("https://www.jamendo.com/album/{id}"),
                "apple" => format!("https://music.apple.com/album/{id}"),
                "qianqian" => format!("https://music.91q.com/album/{id}"),
                _ => return None,
            })
        }
        "playlist" => {
            let rest = object_id
                .strip_prefix("UserPlaylist:")
                .or_else(|| object_id.strip_prefix("HotPlaylist:"))
                .or_else(|| object_id.strip_prefix("Playlist:"))
                .or_else(|| object_id.strip_prefix("Chart:"))?;
            let (provider, id) = rest.split_once(':')?;
            if id.is_empty() {
                return None;
            }
            Some(match provider {
                "netease" => format!("https://music.163.com/#/playlist?id={id}"),
                "qqmusic" => format!("https://y.qq.com/n/ryqq/playlist/{id}"),
                "kugou" => format!("https://www.kugou.com/yy/special/single/{id}.html"),
                "kuwo" => format!("https://www.kuwo.cn/playlist_detail/{id}"),
                "migu" => format!("https://music.migu.cn/v3/music/playlist/{id}"),
                "bilibili" => format!("https://www.bilibili.com/medialist/detail/ml{id}"),
                "jamendo" => format!("https://www.jamendo.com/playlist/{id}"),
                "apple" => format!("https://music.apple.com/playlist/{id}"),
                _ => return None,
            })
        }
        _ => None,
    }
}

/// One service's charts, each kept apart as its own shelf.
async fn chart_shelves_of(provider: Arc<dyn ChartProvider>) -> (Vec<ChartChunk>, bool) {
    let name = provider.id().to_owned();
    let display = provider.name().to_owned();
    let charts = match tokio::time::timeout(SEARCH_TIMEOUT, provider.charts()).await {
        Ok(Ok(charts)) => charts,
        Ok(Err(error)) => {
            tracing::debug!(
                provider = %name,
                %error,
                "a musid provider answered a chart list with an error"
            );
            return (Vec::new(), false);
        }
        Err(_) => {
            tracing::debug!(
                provider = %name,
                "a musid provider did not answer a chart list in time"
            );
            return (Vec::new(), false);
        }
    };
    let mut chunks = Vec::new();
    let mut whole = true;
    for chart in charts.into_iter().take(CHARTS_PER_PROVIDER) {
        match tokio::time::timeout(SEARCH_TIMEOUT, provider.chart_tracks(&chart.id.id)).await {
            Ok(Ok(entries)) => {
                let entries = entries
                    .into_iter()
                    .take(TRACKS_PER_CHART)
                    .collect::<Vec<_>>();
                if entries.is_empty() {
                    continue;
                }
                let object_id = format!("Chart:{name}:{}", chart.id.id);
                let mut seen = HashSet::new();
                let mut shelf_entries = Vec::with_capacity(entries.len());
                let mut tracks = Vec::with_capacity(entries.len());
                for entry in entries {
                    let track_object_id = object_id_of(&entry.track.id);
                    if !seen.insert(track_object_id.clone()) {
                        continue;
                    }
                    shelf_entries.push(library::PlaylistEntryObservation {
                        object_id: track_object_id.clone(),
                        track_id: track_object_id,
                    });
                    tracks.push(entry.track);
                }
                if shelf_entries.is_empty() {
                    continue;
                }
                let artwork = first_artwork_of(&tracks);
                chunks.push(ChartChunk {
                    tracks,
                    shelf: ChartShelf {
                        object_id,
                        name: format!("{display} · {}", chart.title),
                        entries: shelf_entries,
                        artwork,
                    },
                });
            }
            Ok(Err(error)) => {
                whole = false;
                tracing::debug!(
                    provider = %name,
                    chart = %chart.title,
                    %error,
                    "a musid provider answered a chart with an error"
                );
            }
            Err(_) => {
                whole = false;
                tracing::debug!(
                    provider = %name,
                    chart = %chart.title,
                    "a musid provider did not answer a chart in time"
                );
            }
        }
    }
    (chunks, whole)
}

/// Public hot/recommended playlists (`PlaylistProvider::playlists("", 1, N)`),
/// synced as `HotPlaylist:{provider}:{id}` shelves with cover artwork alongside charts.
/// Reports `whole = false` while the service fails, so the shelves it listed before stay
/// listed until it answers again.
async fn hot_playlist_shelves_of(
    playlists: Arc<dyn PlaylistProvider>,
    collections: Arc<dyn CollectionProvider>,
) -> (Vec<ChartChunk>, bool) {
    let provider_id = playlists.id().to_owned();
    let short = provider_short_name(&provider_id).to_owned();
    let list = match tokio::time::timeout(
        SEARCH_TIMEOUT,
        playlists.playlists("", 1, HOT_PLAYLISTS_PER_PROVIDER as u32),
    )
    .await
    {
        Ok(Ok(list)) => list,
        Ok(Err(error)) if !error.is_retryable() => return (Vec::new(), true),
        Ok(Err(error)) => {
            tracing::debug!(
                provider = %provider_id,
                %error,
                "a musid provider answered a hot playlist list with an error"
            );
            return (Vec::new(), false);
        }
        Err(_) => {
            tracing::debug!(
                provider = %provider_id,
                "a musid provider did not answer a hot playlist list in time"
            );
            return (Vec::new(), false);
        }
    };
    let mut chunks = Vec::new();
    let mut whole = true;
    for playlist in list.into_iter().take(HOT_PLAYLISTS_PER_PROVIDER) {
        let fetched = if !playlist.tracks.is_empty() {
            Ok(playlist.tracks)
        } else {
            match tokio::time::timeout(SEARCH_TIMEOUT, collections.playlist_tracks(&playlist.id.id))
                .await
            {
                Ok(res) => res,
                Err(_) => {
                    whole = false;
                    continue;
                }
            }
        };
        let raw_tracks = match fetched {
            Ok(tracks) => tracks,
            // A playlist the service no longer holds is left out; one it failed to read keeps
            // the shelves the service listed before.
            Err(error) => {
                whole &= !error.is_retryable();
                continue;
            }
        };
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        let mut tracks = Vec::new();
        for track in raw_tracks.into_iter().take(TRACKS_PER_HOT_PLAYLIST) {
            let track_object_id = object_id_of(&track.id);
            if seen.insert(track_object_id.clone()) {
                entries.push(library::PlaylistEntryObservation {
                    object_id: track_object_id.clone(),
                    track_id: track_object_id,
                });
                tracks.push(track);
            }
        }
        if entries.is_empty() {
            continue;
        }
        let artwork =
            artwork_binding(playlist.artwork_url.as_deref()).or_else(|| first_artwork_of(&tracks));
        chunks.push(ChartChunk {
            tracks,
            shelf: ChartShelf {
                object_id: format!("HotPlaylist:{provider_id}:{}", playlist.id.id),
                name: format!("{short} · {}", playlist.title),
                entries,
                artwork,
            },
        });
    }
    (chunks, whole)
}

/// A saved playlist as its service holds it now.
struct RefetchedPlaylist {
    tracks: Vec<Track>,
    title: String,
    artwork_url: Option<String>,
}

/// The playlist `playlist_id` as `provider` holds it now; None when the service no longer
/// has it. A failed or slow answer is an error, so that its shelf stays as it was.
async fn saved_playlist_tracks(
    provider: Arc<dyn CollectionProvider>,
    playlist_id: &str,
) -> SourceResult<Option<RefetchedPlaylist>> {
    let playlist = match tokio::time::timeout(SEARCH_TIMEOUT, provider.playlist(playlist_id)).await
    {
        Ok(Ok(playlist)) => playlist,
        Ok(Err(error)) if is_gone(&error) => return Ok(None),
        Ok(Err(error)) => return Err(SourceError::Network(error.to_string())),
        Err(_) => {
            return Err(SourceError::Network(
                "Playlist detail request timed out".into(),
            ));
        }
    };
    let mut tracks = playlist.tracks;
    if tracks.is_empty() {
        tracks = match tokio::time::timeout(SEARCH_TIMEOUT, provider.playlist_tracks(playlist_id))
            .await
        {
            Ok(Ok(list)) => list,
            Ok(Err(error)) if is_gone(&error) => return Ok(None),
            Ok(Err(error)) => return Err(SourceError::Network(error.to_string())),
            Err(_) => {
                return Err(SourceError::Network(
                    "Playlist tracks request timed out".into(),
                ));
            }
        };
    }
    Ok(Some(RefetchedPlaylist {
        tracks,
        title: playlist.title,
        artwork_url: playlist.artwork_url,
    }))
}

/// The chart `chart_id` as `provider` lists it now, with its tracks; None when the chart is
/// no longer among the service's charts.
async fn saved_chart_tracks(
    provider: Arc<dyn ChartProvider>,
    chart_id: &str,
) -> SourceResult<Option<RefetchedPlaylist>> {
    let listed = match tokio::time::timeout(SEARCH_TIMEOUT, provider.charts()).await {
        Ok(Ok(listed)) => listed,
        Ok(Err(error)) if is_gone(&error) => return Ok(None),
        Ok(Err(error)) => return Err(SourceError::Network(error.to_string())),
        Err(_) => {
            return Err(SourceError::Network("Charts request timed out".into()));
        }
    };
    let Some(chart) = listed.into_iter().find(|chart| chart.id.id == chart_id) else {
        return Ok(None);
    };
    let entries = match tokio::time::timeout(SEARCH_TIMEOUT, provider.chart_tracks(chart_id)).await
    {
        Ok(Ok(entries)) => entries,
        Ok(Err(error)) if is_gone(&error) => return Ok(None),
        Ok(Err(error)) => return Err(SourceError::Network(error.to_string())),
        Err(_) => {
            return Err(SourceError::Network(
                "Chart tracks request timed out".into(),
            ));
        }
    };
    Ok(Some(RefetchedPlaylist {
        tracks: entries.into_iter().map(|entry| entry.track).collect(),
        title: chart.title,
        artwork_url: None,
    }))
}

/// Whether a service's answer means a saved playlist is gone for good, so that nothing lists
/// it again; any other answer may change, and its shelf stays as it is.
fn is_gone(error: &musid_dli::Error) -> bool {
    use musid_dli::ErrorCategory as Category;
    matches!(
        error.category(),
        Category::NotFound
            | Category::ExpiredResource
            | Category::Unsupported
            | Category::UnsupportedOperation
            | Category::CopyrightRestricted
            | Category::RegionRestricted
    )
}

/// The cover of the first track of a page that has one.
fn first_artwork_of(tracks: &[Track]) -> Option<Vec<u8>> {
    tracks
        .iter()
        .find_map(|t| artwork_binding(t.artwork_url.as_deref()))
}

/// Whether an answer about a track depends on the account that is signed in, so that it is
/// not remembered as "this track has no lyrics".
fn needs_account(error: &musid_dli::Error) -> bool {
    use musid_dli::ErrorCategory as Category;
    matches!(
        error.category(),
        Category::AuthenticationRequired
            | Category::AuthenticationFailed
            | Category::SessionExpired
            | Category::VipRequired
            | Category::PermissionDenied
    )
}

/// What a custom script is asked for. A script names the tiers it holds, and several have a
/// Hi-Res one above lossless: the original quality asks for that.
fn lx_quality(quality: crate::AudioQuality) -> StreamQuality {
    match quality {
        crate::AudioQuality::Original => StreamQuality::HiRes,
        other => musid_quality(other),
    }
}

fn browse_tracks_of(
    source_id: &str,
    tracks: &[Track],
    ranks: Option<&[u32]>,
) -> Vec<MusidBrowseTrack> {
    let source = library::SourceId::new(source_id);
    tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let object_id = object_id_of(&track.id);
            let media_uri = library::source_entity_uri(&source, "track", &object_id);
            let rank = ranks
                .and_then(|r| r.get(index).copied())
                .unwrap_or((index + 1) as u32);
            MusidBrowseTrack {
                rank,
                media_uri,
                object_id,
                title: track.title.clone(),
                artist: track.artists.join(" / "),
                album: track.album.clone().unwrap_or_default(),
                duration_millis: track
                    .duration
                    .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64),
                artwork_binding: artwork_binding(track.artwork_url.as_deref()),
                format_badge: track_source_format(track),
            }
        })
        .collect()
}

/// One signed-in account's personal/favorited playlists (`user_playlists`),
/// synced as `UserPlaylist:{provider}:{id}` shelves alongside public charts.
async fn user_playlist_shelves_of(
    auth: Arc<dyn AuthenticationProvider>,
    playlists: Arc<dyn PlaylistProvider>,
    collections: Arc<dyn CollectionProvider>,
) -> (Vec<ChartChunk>, bool) {
    let provider_id = playlists.id().to_owned();
    let short = provider_short_name(&provider_id).to_owned();
    match tokio::time::timeout(SEARCH_TIMEOUT, auth.login_status()).await {
        Ok(Ok(LoginStatus::LoggedIn { .. })) => {}
        Ok(Ok(_)) => return (Vec::new(), true),
        Ok(Err(_)) | Err(_) => return (Vec::new(), false),
    }
    let list = match tokio::time::timeout(
        SEARCH_TIMEOUT,
        playlists.user_playlists(1, USER_PLAYLISTS_PER_PROVIDER as u32),
    )
    .await
    {
        Ok(Ok(list)) => list,
        Ok(Err(
            musid_dli::Error::Unsupported(_) | musid_dli::Error::UnsupportedOperation { .. },
        )) => {
            return (Vec::new(), true);
        }
        Ok(Err(error)) => {
            tracing::debug!(
                provider = %provider_id,
                %error,
                "a signed-in musid provider answered user_playlists with an error"
            );
            return (Vec::new(), false);
        }
        Err(_) => return (Vec::new(), false),
    };
    let mut chunks = Vec::new();
    let mut whole = true;
    for playlist in list.into_iter().take(USER_PLAYLISTS_PER_PROVIDER) {
        let fetched = if !playlist.tracks.is_empty() {
            Ok(playlist.tracks)
        } else {
            match tokio::time::timeout(SEARCH_TIMEOUT, collections.playlist_tracks(&playlist.id.id))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(musid_dli::Error::Timeout),
            }
        };
        match fetched {
            Ok(entries) => {
                let mut seen = HashSet::new();
                let mut shelf_entries = Vec::new();
                let mut tracks = Vec::new();
                for track in entries.into_iter().take(TRACKS_PER_USER_PLAYLIST) {
                    let track_object_id = object_id_of(&track.id);
                    if seen.insert(track_object_id.clone()) {
                        shelf_entries.push(library::PlaylistEntryObservation {
                            object_id: track_object_id.clone(),
                            track_id: track_object_id,
                        });
                        tracks.push(track);
                    }
                }
                if shelf_entries.is_empty() {
                    continue;
                }
                chunks.push(ChartChunk {
                    tracks,
                    shelf: ChartShelf {
                        object_id: format!("UserPlaylist:{provider_id}:{}", playlist.id.id),
                        name: format!("{short} ★ {}", playlist.title),
                        entries: shelf_entries,
                        artwork: artwork_binding(playlist.artwork_url.as_deref()),
                    },
                });
            }
            Err(error) => {
                whole = false;
                tracing::debug!(
                    provider = %provider_id,
                    playlist = %playlist.title,
                    %error,
                    "a signed-in musid provider answered playlist_tracks with an error"
                );
            }
        }
    }
    (chunks, whole)
}

fn album_batch_of(
    source_id: &str,
    album: Option<&musid_dli::Album>,
    provider_id: &str,
    raw_album_id: &str,
    tracks: Vec<Track>,
) -> library::CatalogBatch {
    let source = library::SourceId::new(source_id);
    let album_object_id = format!("{provider_id} Album:{raw_album_id}");
    let mut batch = library::CatalogBatch::default();
    let album_artwork = album
        .and_then(|a| artwork_binding(a.artwork_url.as_deref()))
        .or_else(|| {
            tracks
                .iter()
                .find_map(|t| artwork_binding(t.artwork_url.as_deref()))
        });
    let album_title = album
        .map(|a| a.title.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            tracks
                .iter()
                .find_map(|t| t.album.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "Unknown Album".to_owned());
    let album_artists_names: Vec<String> = album
        .filter(|a| !a.artists.is_empty())
        .map(|a| a.artists.clone())
        .or_else(|| tracks.first().map(|t| t.artists.clone()))
        .unwrap_or_default();

    batch.albums.push(album_observation(
        &album_object_id,
        &album_title,
        &album_artists_names,
        album_artwork.clone(),
    ));
    for credit in credits_of(&album_artists_names) {
        if batch
            .artists
            .iter()
            .all(|artist| artist.object_id != credit.object_id)
        {
            batch.artists.push(artist_observation(credit));
        }
    }

    let mut seen = HashSet::new();
    for (index, mut track) in tracks.into_iter().enumerate() {
        let object_id = object_id_of(&track.id);
        if !seen.insert(object_id.clone()) {
            continue;
        }
        if track.album.as_deref().map_or(true, |s| s.trim().is_empty()) {
            track.album = Some(album_title.clone());
        }
        for credit in credits_of(&track.artists) {
            if batch
                .artists
                .iter()
                .all(|artist| artist.object_id != credit.object_id)
            {
                batch.artists.push(artist_observation(credit));
            }
        }
        let artwork =
            artwork_binding(track.artwork_url.as_deref()).or_else(|| album_artwork.clone());
        let mut obs = observation(
            &source,
            &track,
            object_id,
            Some(album_object_id.clone()),
            artwork,
        );
        obs.metadata.disc_number = 1;
        obs.metadata.track_number = (index + 1) as i64;
        batch.tracks.push(obs);
    }
    batch
}

/// One list of musid tracks as the Catalog takes it: tracks, albums, and artists.
fn batch_of(source_id: &str, tracks: Vec<Track>) -> library::CatalogBatch {
    let source = library::SourceId::new(source_id);
    let mut batch = library::CatalogBatch::default();
    let mut seen = HashSet::new();
    for track in tracks {
        let object_id = object_id_of(&track.id);
        if !seen.insert(object_id.clone()) {
            continue;
        }
        let artwork = artwork_binding(track.artwork_url.as_deref());
        let album = track
            .album
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let album_object_id = album.map(|name| album_object_id_of(&track, name));
        if let (Some(name), Some(object)) = (album, album_object_id.as_deref())
            && batch.albums.iter().all(|album| album.object_id != object)
        {
            batch.albums.push(album_observation(
                object,
                name,
                &track.artists,
                artwork.clone(),
            ));
        }
        for credit in credits_of(&track.artists) {
            if batch
                .artists
                .iter()
                .all(|artist| artist.object_id != credit.object_id)
            {
                batch.artists.push(artist_observation(credit));
            }
        }
        batch.tracks.push(observation(
            &source,
            &track,
            object_id,
            album_object_id,
            artwork,
        ));
    }
    batch
}

fn track_source_format(track: &Track) -> String {
    let provider = provider_short_name(&track.id.provider);
    let best_tier = track
        .sorted_qualities()
        .into_iter()
        .rev()
        .find(|q| *q != StreamQuality::Unknown);
    let tier_label = match best_tier {
        Some(StreamQuality::HiRes) => Some("Hi-Res"),
        Some(StreamQuality::Lossless) => Some("FLAC"),
        Some(StreamQuality::High) => Some("HQ"),
        Some(StreamQuality::Standard) => Some("MP3"),
        Some(StreamQuality::Low) => Some("LQ"),
        Some(StreamQuality::Unknown) | None => {
            match track.extra.get("stream_format").map(String::as_str) {
                Some("Flac") => Some("FLAC"),
                Some("Ogg") => Some("OGG"),
                _ => None,
            }
        }
    };
    match tier_label {
        Some(tier) => format!("{provider} · {tier}"),
        None => provider.to_owned(),
    }
}

fn observation(
    source: &library::SourceId,
    track: &Track,
    object_id: String,
    album_object_id: Option<String>,
    artwork: Option<Vec<u8>>,
) -> library::TrackObservation {
    let media_uri = library::source_entity_uri(source, "track", &object_id);
    library::TrackObservation {
        object_id,
        media_uri: Some(media_uri),
        album_object_id,
        metadata: library::TrackMetadata {
            sort_text: track.title.to_lowercase(),
            title: track.title.clone(),
            artist: track.artists.join(" / "),
            album: track
                .album
                .clone()
                .unwrap_or_else(|| "Unknown Album".to_owned()),
            duration_millis: track
                .duration
                .map_or(0, |duration| duration.as_millis() as i64),
            source_format: Some(track_source_format(track)),
            artists: credits_of(&track.artists),
            ..Default::default()
        },
        artwork_binding: artwork,
        ..Default::default()
    }
}

fn album_observation(
    object_id: &str,
    title: &str,
    artists: &[String],
    artwork: Option<Vec<u8>>,
) -> library::AlbumObservation {
    library::AlbumObservation {
        object_id: object_id.to_owned(),
        metadata: library::AlbumMetadata {
            title: title.to_owned(),
            artist: artists.join(" / "),
            sort_text: title.to_lowercase(),
            album_artists: credits_of(artists),
            ..Default::default()
        },
        artwork_binding: artwork,
        ..Default::default()
    }
}

fn artist_observation(credit: library::ArtistCredit) -> library::ArtistObservation {
    library::ArtistObservation {
        object_id: credit.object_id.clone(),
        metadata: library::ArtistMetadata {
            name: credit.name,
            sort_text: credit.sort_text,
            musicbrainz_artist_id: credit.musicbrainz_artist_id,
        },
        ..Default::default()
    }
}

fn credits_of(artists: &[String]) -> Vec<library::ArtistCredit> {
    let mut credits: Vec<library::ArtistCredit> = Vec::new();
    for raw in artists {
        // A bare slash separates names as the Chinese services write them ("周杰伦/费玉清");
        // elsewhere it can be part of a name, as AC/DC.
        let separators: &[char] = if raw.chars().any(is_cjk) {
            &['/', '、']
        } else {
            &['、']
        };
        for name in raw
            .split(separators)
            .flat_map(|part| part.split(" / "))
            .map(str::trim)
        {
            if name.is_empty() {
                continue;
            }
            let object_id = artist_object_id_of(name);
            if credits.iter().any(|credit| credit.object_id == object_id) {
                continue;
            }
            credits.push(library::ArtistCredit {
                object_id,
                name: name.to_owned(),
                sort_text: Some(name.to_lowercase()),
                musicbrainz_artist_id: None,
            });
        }
    }
    credits
}

fn is_cjk(character: char) -> bool {
    matches!(character as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

fn album_object_id_of(track: &Track, name: &str) -> String {
    match track.album_id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => format!("{} Album:{id}", track.id.provider),
        _ => format!(
            "Album:{}",
            stable_id(&format!("{name}\u{0}{}", track.artists.join("\u{0}")))
        ),
    }
}

fn artist_object_id_of(name: &str) -> String {
    format!("Artist:{}", stable_id(name))
}

fn stable_id(value: &str) -> String {
    format!("{:032x}", u128::from_be_bytes(Md5::digest(value).into()))
}

fn artwork_binding(url: Option<&str>) -> Option<Vec<u8>> {
    let url = url?.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    serde_json::to_vec(&[library::ArtworkCandidate::new(
        library::ArtworkImage::Url {
            url: url.to_owned(),
        },
        None,
    )])
    .ok()
}

fn object_id_of(id: &TrackId) -> String {
    format!("{}:{}", id.provider, id.id)
}

fn track_of(object_id: &str) -> SourceResult<Track> {
    let (provider, id) = object_id.split_once(':').ok_or(SourceError::NotFound)?;
    Ok(Track {
        id: TrackId::new(provider, id),
        title: String::new(),
        artists: Vec::new(),
        album: None,
        album_id: None,
        duration: None,
        artwork_url: None,
        isrc: None,
        available_qualities: Vec::new(),
        audio: None,
        extra: Default::default(),
    })
}

fn musid_quality(quality: crate::AudioQuality) -> StreamQuality {
    match quality {
        crate::AudioQuality::Original => StreamQuality::Lossless,
        crate::AudioQuality::Transcoded(encoding) => match encoding.bitrate_kbps {
            Some(kbps) if kbps >= 900 => StreamQuality::Lossless,
            Some(kbps) if kbps >= 256 => StreamQuality::High,
            Some(kbps) if kbps >= 128 => StreamQuality::Standard,
            Some(_) => StreamQuality::Low,
            None => StreamQuality::High,
        },
    }
}

fn resolve_failure(failures: &[musid_dli::resolve::ResolveFailure]) -> SourceError {
    let Some(last) = failures.last() else {
        return SourceError::NotFound;
    };
    SourceError::Other(format!("{}: {}", last.provider, last.message))
}

fn content_type(format: AudioFormat) -> Option<String> {
    Some(
        match format {
            AudioFormat::Mp3 => "audio/mpeg",
            AudioFormat::Flac => "audio/flac",
            AudioFormat::Aac | AudioFormat::M4a => "audio/mp4",
            AudioFormat::Ogg | AudioFormat::Opus => "audio/ogg",
            AudioFormat::Wav => "audio/wav",
            AudioFormat::Unknown => return None,
        }
        .to_string(),
    )
}

/// The `kind` a musid source is stored under.
pub(crate) const KIND: &str = "musid";

/// The name a musid source is given when the user does not name it.
const DEFAULT_NAME: &str = "musid";

/// Stored configuration of a musid source. `disabled_providers` defaults to
/// empty so existing v1 payloads load without migration.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
struct MusidSourceConfig {
    version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disabled_providers: Vec<String>,
}

const SOURCE_CONFIG_VERSION: u32 = 1;

fn normalize_disabled_providers(disabled: &[String]) -> Vec<String> {
    let mut list: Vec<String> = disabled
        .iter()
        .map(|id| id.trim())
        .filter(|id| PROVIDERS.iter().any(|spec| spec.id == *id))
        .map(str::to_owned)
        .collect();
    list.sort();
    list.dedup();
    list
}

impl MusidSourceConfig {
    fn new(disabled_providers: &[String]) -> Self {
        Self {
            version: SOURCE_CONFIG_VERSION,
            disabled_providers: normalize_disabled_providers(disabled_providers),
        }
    }

    fn into_payload(self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    fn from_configuration(stored: &crate::SourceConfiguration) -> SourceResult<Self> {
        if stored.kind != KIND {
            return Err(SourceError::InvalidConfig(format!(
                "expected {KIND}, found {}",
                stored.kind
            )));
        }
        let mut payload: MusidSourceConfig = crate::config::decode_provider_payload(stored)?;
        crate::config::require_payload_version(payload.version, SOURCE_CONFIG_VERSION)?;
        payload.disabled_providers = normalize_disabled_providers(&payload.disabled_providers);
        Ok(payload)
    }
}

pub(crate) fn settings_from_configuration(
    stored: &crate::SourceConfiguration,
) -> SourceResult<MusidSettingsInput> {
    let config = MusidSourceConfig::from_configuration(stored)?;
    Ok(MusidSettingsInput {
        disabled_providers: config.disabled_providers,
    })
}

/// Summary text of enabled platforms for a configured musid source row.
pub fn musid_enabled_summary(configuration: &crate::SourceConfiguration) -> Option<String> {
    let config = MusidSourceConfig::from_configuration(configuration).ok()?;
    let total = PROVIDERS.len();
    let enabled = total.saturating_sub(config.disabled_providers.len());
    Some(format!("{enabled} / {total} services enabled"))
}

/// Connects a new musid source with the given optional name and provider filter.
pub(crate) fn connect(
    source_id: crate::SourceId,
    name: Option<String>,
    settings: MusidSettingsInput,
) -> SourceResult<crate::ConnectedSource> {
    let config = MusidSourceConfig::new(&settings.disabled_providers);
    let source = build_runtime_source(&config.disabled_providers);
    let configuration = crate::config::encode_provider_payload(
        source_id,
        KIND,
        name.map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_NAME.to_owned()),
        config.into_payload(),
    );
    Ok(crate::ConnectedSource::musid_with(configuration, source))
}

/// Edits a stored musid source's name and enabled providers.
pub(crate) fn edit(
    current: crate::SourceConfiguration,
    name: String,
    settings: MusidSettingsInput,
) -> SourceResult<SourceEditResult> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SourceError::InvalidConfig("A source needs a name".into()));
    }
    let existing = MusidSourceConfig::from_configuration(&current)?;
    let next_config = MusidSourceConfig::new(&settings.disabled_providers);
    let name_changed = trimmed != current.name;
    let providers_changed = next_config.disabled_providers != existing.disabled_providers;
    if !name_changed && !providers_changed {
        return Ok(SourceEditResult::Unchanged);
    }
    let configuration = crate::config::encode_provider_payload(
        current.source_id,
        KIND,
        trimmed.to_owned(),
        next_config.clone().into_payload(),
    );
    if !providers_changed {
        return Ok(SourceEditResult::ConfigurationOnly(configuration));
    }
    let source = build_runtime_source(&next_config.disabled_providers);
    Ok(SourceEditResult::Connected(Box::new(
        crate::ConnectedSource::musid_with(configuration, source),
    )))
}

/// Opens a stored musid source using the shared persistent session and track stores.
pub(crate) fn open(configuration: &crate::SourceConfiguration) -> SourceResult<MusidSource> {
    let config = MusidSourceConfig::from_configuration(configuration)?;
    Ok(build_runtime_source(&config.disabled_providers))
}

fn resolved_stream_of(stream: StreamInfo) -> audio_processing::ResolvedStream {
    let mut resolved = audio_processing::ResolvedStream::new(stream.url);
    if !stream.headers.is_empty() {
        resolved = resolved.with_headers(stream.headers);
    }
    if let Some(content_type) = content_type(stream.format) {
        resolved = resolved.with_content_type(Some(content_type));
    }
    resolved
}

fn build_runtime_source(disabled_providers: &[String]) -> MusidSource {
    let runtime = shared_runtime();
    let registry = build_registry(
        &runtime.sessions,
        runtime.youtube_dir.as_deref(),
        disabled_providers,
    );
    // Only a registry that has YouTube Music needs one without it.
    let keeps_youtube = !disabled_providers.iter().any(|id| id == YOUTUBE_MUSIC);
    let registry_without_youtube = runtime
        .youtube_dir
        .as_ref()
        .filter(|_| keeps_youtube)
        .map(|_| build_registry(&runtime.sessions, None, disabled_providers));
    MusidSource::with_shared(
        registry,
        registry_without_youtube,
        Arc::clone(&runtime.tracks),
        Arc::clone(&runtime.stream_cache),
        Arc::clone(&runtime.negative_cache),
        Arc::clone(&runtime.lyrics_cache),
    )
    .with_lx_sources(Arc::clone(&runtime.lx_sources))
}

#[cfg(test)]
mod probe {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn types_are_send_and_sync() {
        assert_send_sync::<MusidSource>();
        assert_send_sync::<crate::Source>();
        assert_send_sync::<library::Catalog>();
        assert_send_sync::<ProviderRegistry>();
        assert_send_sync::<musid_dli::Error>();
        assert_send_sync::<musid_dli::search::AggregatedSearch>();
        assert_send_sync::<musid_dli::search::ProviderSearchError>();
    }
}

#[cfg(test)]
mod send_regression {
    use super::*;

    fn is_send<F: std::future::Future + Send>(_future: F) {}

    #[test]
    fn aggregate_search_future_is_send() {
        let registry = registry();
        let query = SearchQuery::new("probe");
        let options = AggregationOptions::default();
        is_send(musid_dli::search::aggregate_search_typed(
            registry.as_ref(),
            &query,
            &options,
        ));
    }

    #[test]
    fn source_search_future_is_send() {
        let source = MusidSource::new(registry());
        is_send(source.live_search("probe", "q", [Some(0); 3]));
    }
}

#[cfg(test)]
mod live {
    use playback::StreamRequest;
    use std::sync::atomic::AtomicBool;

    #[tokio::test]
    #[ignore = "reaches the public services musid searches"]
    async fn searching_returns_tracks_and_one_of_them_resolves() {
        let connected = crate::Source::connect(
            crate::SourceId::new("musid:live:probe"),
            crate::SourceSetup::Musid {
                name: Some("probe".to_owned()),
                settings: Default::default(),
            },
            "",
        )
        .await
        .expect("connect");
        let (configuration, source, _credential) = connected.into_parts();
        assert_eq!(configuration.kind, crate::musid::KIND);

        let directory = tempfile::tempdir().expect("tempdir");
        let catalog = library::Catalog::open(directory.path().join("library.sqlite3"))
            .await
            .expect("catalog");
        catalog
            .reconcile_source(
                &configuration.source_id,
                &configuration.kind,
                &configuration.name,
            )
            .await
            .expect("reconcile");

        let page = source
            .live_search(&catalog, "周杰伦 晴天", [Some(0); 3], None)
            .await
            .expect("live search offered")
            .expect("search");
        let tracks = page.keys[0].clone();
        assert!(!tracks.is_empty(), "musid returned no tracks");

        let keys: Vec<library::TrackKey> = tracks
            .iter()
            .copied()
            .map(library::TrackKey::from_raw)
            .collect();
        let playables = catalog.playables(&keys).await.expect("playables");
        assert_eq!(playables.len(), keys.len(), "not every hit materialised");
        assert!(
            playables[0].media_uri.starts_with("rufin:source/track/"),
            "a hit materialised into {}",
            playables[0].media_uri
        );
        source
            .acquire_catalog(
                &catalog,
                &|_| {},
                std::sync::Arc::new(AtomicBool::new(false)),
                crate::Refresh::Resync,
            )
            .await
            .expect("charts");
        assert!(
            catalog
                .cached_source(configuration.source_id.as_str())
                .expect("source row")
                .catalog_complete,
            "the charts are a whole listing, so the source should count as synced"
        );
        let objects = catalog
            .source_track_ids(&configuration.source_id)
            .await
            .expect("indexed objects");
        assert!(
            objects.len() > playables.len(),
            "the charts wrote nothing the walk had not already admitted"
        );
        let source_key = catalog
            .cached_source(configuration.source_id.as_str())
            .expect("source row")
            .source;
        let home = catalog
            .home_page(
                source_key,
                None,
                0,
                0,
                &[library::HomeBlockKind::NewlyAdded],
                &[],
                &library::ReadCancellation::new(),
            )
            .await
            .expect("home");
        assert!(
            !home.newly_added.albums.is_empty(),
            "no album reached Home: the charts wrote tracks without their albums"
        );

        let playable = playables.first().expect("a playable track among the hits");
        let stream = source
            .stream(
                playable,
                StreamRequest::original(playable.media_uri.clone()),
            )
            .await
            .expect("resolve");
        assert!(
            stream.uri().starts_with("http"),
            "resolved {}",
            stream.uri()
        );
    }
}

#[cfg(test)]
mod charts {
    use super::*;

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use musid_dli::provider::MusicProvider;
    use musid_dli::{Chart, ChartEntry, StreamQuality};

    const PUBLISHES: usize = 0;
    const FAILS: usize = 1;
    const RETIRED: usize = 2;

    struct FakeCharts {
        id: String,
        name: String,
        mode: Arc<AtomicUsize>,
        charts: Vec<(
            &'static str,
            Vec<(&'static str, &'static str, &'static str)>,
        )>,
    }

    impl FakeCharts {
        fn new(
            id: &str,
            name: &str,
            charts: Vec<(
                &'static str,
                Vec<(&'static str, &'static str, &'static str)>,
            )>,
        ) -> Self {
            Self {
                id: id.to_owned(),
                name: name.to_owned(),
                mode: Arc::new(AtomicUsize::new(PUBLISHES)),
                charts,
            }
        }

        fn mode(&self) -> Arc<AtomicUsize> {
            self.mode.clone()
        }
    }

    impl MusicProvider for FakeCharts {
        fn id(&self) -> &str {
            &self.id
        }

        fn name(&self) -> &str {
            &self.name
        }
    }

    #[async_trait::async_trait]
    impl ChartProvider for FakeCharts {
        async fn charts(&self) -> Result<Vec<Chart>, musid_dli::Error> {
            match self.mode.load(Ordering::SeqCst) {
                FAILS => Err(musid_dli::Error::Timeout),
                RETIRED => Ok(Vec::new()),
                _ => Ok(self
                    .charts
                    .iter()
                    .map(|(title, _)| Chart {
                        id: TrackId::new(&self.id, *title),
                        title: (*title).to_owned(),
                        description: None,
                        updated_description: None,
                    })
                    .collect()),
            }
        }

        async fn chart_tracks(&self, id: &str) -> Result<Vec<ChartEntry>, musid_dli::Error> {
            let Some((_, entries)) = self.charts.iter().find(|(title, _)| *title == id) else {
                return Err(musid_dli::Error::NotFound);
            };
            Ok(entries
                .iter()
                .enumerate()
                .map(|(rank, (track_id, title, album))| ChartEntry {
                    rank: rank as u32,
                    track: Track {
                        id: TrackId::new(&self.id, *track_id),
                        title: (*title).to_owned(),
                        artists: vec![format!("{} band", self.name)],
                        album: Some((*album).to_owned()),
                        album_id: None,
                        duration: Some(Duration::from_secs(200)),
                        artwork_url: None,
                        isrc: None,
                        available_qualities: Vec::<StreamQuality>::new(),
                        audio: None,
                        extra: BTreeMap::new(),
                    },
                })
                .collect())
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        catalog: library::Catalog,
        source_id: library::SourceId,
        source: crate::Source,
    }

    async fn fixture(providers: Vec<Arc<dyn ChartProvider>>) -> Fixture {
        let mut registry = ProviderRegistry::new();
        for provider in providers {
            registry
                .try_register_chart(provider)
                .expect("a fake service registers in the chart slot");
        }
        let source_id = library::SourceId::new("musid:test:charts");
        let source = crate::Source::new(
            crate::SourceId::new(source_id.as_str()),
            crate::Implementation::Musid(MusidSource::new(Arc::new(registry))),
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let catalog = library::Catalog::open(directory.path().join("library.sqlite3"))
            .await
            .expect("catalog");
        catalog
            .reconcile_source(&source_id, KIND, "musid")
            .await
            .expect("reconcile");
        Fixture {
            _directory: directory,
            catalog,
            source_id,
            source,
        }
    }

    async fn sync(fixture: &Fixture) {
        fixture
            .source
            .acquire_catalog(
                &fixture.catalog,
                &|_| {},
                Arc::new(AtomicBool::new(false)),
                crate::Refresh::Resync,
            )
            .await
            .expect("charts sync");
    }

    async fn shelves(fixture: &Fixture) -> Vec<String> {
        let source = fixture
            .catalog
            .source_key(&fixture.source_id)
            .expect("source row");
        fixture
            .catalog
            .source_playlist_object_ids(source, &library::ReadCancellation::new())
            .await
            .expect("listed playlists")
    }

    async fn shelf_entries(fixture: &Fixture, object_id: &str) -> Vec<String> {
        let source = fixture
            .catalog
            .source_key(&fixture.source_id)
            .expect("source row");
        let key = crate::playlist_key(&fixture.catalog, source, object_id)
            .await
            .expect("the shelf has a key");
        fixture
            .catalog
            .playlist_entry_uri_page(key, 0)
            .await
            .expect("entries")
            .into_iter()
            .map(|(_, uri)| uri)
            .collect()
    }

    fn uri_of(fixture: &Fixture, object_id: &str) -> String {
        library::source_entity_uri(&fixture.source_id, "track", object_id)
    }

    async fn artists_listed(fixture: &Fixture) -> Vec<String> {
        let source = fixture
            .catalog
            .source_key(&fixture.source_id)
            .expect("source row");
        let read = library::ListRead::new(
            library::ListKind::Artists {
                album_artist: false,
            },
            Some(source),
            library::LibraryField::Title,
        );
        let mut names: Vec<String> = crate::listed(&fixture.catalog, library::Read::List(read))
            .await
            .into_iter()
            .filter_map(|row| match row {
                library::Row::Artist(row) => Some(row.name),
                _ => None,
            })
            .collect();
        names.sort();
        names
    }

    async fn albums_listed(fixture: &Fixture) -> Vec<String> {
        let source = fixture
            .catalog
            .source_key(&fixture.source_id)
            .expect("source row");
        let read = library::ListRead::new(
            library::ListKind::Albums,
            Some(source),
            library::LibraryField::Title,
        );
        let mut titles: Vec<String> = crate::listed(&fixture.catalog, library::Read::List(read))
            .await
            .into_iter()
            .filter_map(|row| match row {
                library::Row::Album(row) => Some(row.title),
                _ => None,
            })
            .collect();
        titles.sort();
        titles
    }

    async fn newly_added(fixture: &Fixture) -> library::HomeSectionRows {
        let source = fixture
            .catalog
            .source_key(&fixture.source_id)
            .expect("source row");
        fixture
            .catalog
            .home_page(
                source,
                None,
                0,
                0,
                &[library::HomeBlockKind::NewlyAdded],
                &[],
                &library::ReadCancellation::new(),
            )
            .await
            .expect("home")
            .newly_added
    }

    #[tokio::test]
    async fn a_chart_becomes_a_listed_shelf_with_its_rank() {
        let service = Arc::new(FakeCharts::new(
            "fake",
            "Fake",
            vec![(
                "top",
                vec![("t1", "First", "Album"), ("t2", "Second", "Album")],
            )],
        ));
        let fixture = fixture(vec![service]).await;
        sync(&fixture).await;

        assert_eq!(shelves(&fixture).await, vec!["Chart:fake:top"]);
        assert_eq!(
            shelf_entries(&fixture, "Chart:fake:top").await,
            vec![uri_of(&fixture, "fake:t1"), uri_of(&fixture, "fake:t2")]
        );
        assert!(
            fixture
                .catalog
                .cached_source(fixture.source_id.as_str())
                .expect("source row")
                .catalog_complete,
            "a whole chart listing is a completed sync"
        );
        let tracks = fixture
            .catalog
            .source_track_ids(&fixture.source_id)
            .await
            .expect("indexed tracks");
        assert_eq!(tracks.len(), 2, "every charted track materialised");

        let added = newly_added(&fixture).await;
        let albums: Vec<&str> = added
            .albums
            .iter()
            .map(|album| album.album.title.as_str())
            .collect();
        assert_eq!(
            albums,
            vec!["Album"],
            "Home's newest albums lost the chart's album: the charts wrote tracks without their album"
        );
        assert_eq!(
            albums_listed(&fixture).await,
            vec!["Album"],
            "the Albums view does not show the chart's album under the name the chart gave it"
        );
        assert_eq!(
            artists_listed(&fixture).await,
            vec!["Fake band".to_owned()],
            "the Artists view lost the chart's credit: the charts wrote tracks without their artist"
        );
    }

    #[tokio::test]
    async fn a_service_that_fails_does_not_retire_its_shelf() {
        let keeps = Arc::new(FakeCharts::new(
            "keeps",
            "Keeps",
            vec![("top", vec![("k1", "Kept", "Album")])],
        ));
        let flaky = Arc::new(FakeCharts::new(
            "flaky",
            "Flaky",
            vec![("top", vec![("f1", "Fragile", "Album")])],
        ));
        let flaky_mode = flaky.mode();
        let fixture = fixture(vec![keeps, flaky]).await;
        sync(&fixture).await;
        assert_eq!(
            shelves(&fixture).await,
            vec!["Chart:flaky:top", "Chart:keeps:top"]
        );

        flaky_mode.store(FAILS, Ordering::SeqCst);
        sync(&fixture).await;
        assert_eq!(
            shelves(&fixture).await,
            vec!["Chart:flaky:top", "Chart:keeps:top"],
            "a failed chart list is not evidence the shelf was retired"
        );
    }

    #[tokio::test]
    async fn a_chart_the_service_stops_listing_is_retired() {
        let keeps = Arc::new(FakeCharts::new(
            "keeps",
            "Keeps",
            vec![("top", vec![("k1", "Kept", "Album")])],
        ));
        let retiring = Arc::new(FakeCharts::new(
            "retiring",
            "Retiring",
            vec![("top", vec![("r1", "Leaving", "Album")])],
        ));
        let retiring_mode = retiring.mode();
        let fixture = fixture(vec![keeps, retiring]).await;
        sync(&fixture).await;
        assert_eq!(
            shelves(&fixture).await,
            vec!["Chart:keeps:top", "Chart:retiring:top"]
        );

        retiring_mode.store(RETIRED, Ordering::SeqCst);
        sync(&fixture).await;
        assert_eq!(
            shelves(&fixture).await,
            vec!["Chart:keeps:top"],
            "a chart the service stopped publishing is hidden"
        );
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use musid_dli::models::{Album, LyricFormat, LyricLine, LyricWord, Playlist, StreamInfo};
    use musid_dli::provider::{
        AlbumProvider, CollectionProvider, LyricsProvider, MusicProvider, SearchPage,
        StreamResolver, TrackSearch,
    };
    use playback::StreamRequest;

    struct FakeFullProvider;

    impl MusicProvider for FakeFullProvider {
        fn id(&self) -> &str {
            "kugou"
        }
        fn name(&self) -> &str {
            "KuGou Music"
        }
    }

    #[async_trait::async_trait]
    impl TrackSearch for FakeFullProvider {
        async fn search(&self, query: &SearchQuery) -> Result<SearchPage, musid_dli::Error> {
            if query.page > 2 {
                return Ok(SearchPage::default());
            }
            let suffix = query.page;
            let mut extra = BTreeMap::new();
            extra.insert("SQFileHash".to_owned(), format!("HASH_P{suffix}"));
            extra.insert("songId".to_owned(), format!("900{suffix}"));
            Ok(SearchPage {
                items: vec![Track {
                    id: TrackId::new("kugou", format!("song-{suffix}")),
                    title: format!("{} #{suffix}", query.keyword),
                    artists: vec!["Jay Chou".to_owned()],
                    album: Some("Fantasy".to_owned()),
                    album_id: Some("alb-1".to_owned()),
                    duration: Some(Duration::from_secs(245)),
                    artwork_url: Some("https://cdn.example.test/cover.jpg".to_owned()),
                    isrc: None,
                    available_qualities: vec![StreamQuality::Lossless],
                    audio: None,
                    extra,
                }],
                total: Some(2),
                has_more: query.page < 2,
            })
        }
    }

    #[async_trait::async_trait]
    impl StreamResolver for FakeFullProvider {
        async fn resolve(
            &self,
            track: &Track,
            _options: &ResolveOptions,
        ) -> Result<StreamInfo, musid_dli::Error> {
            // Simulates KuGou/Migu/Jamendo requiring `track.extra` to survive Catalog round-trips.
            let hash = track
                .extra
                .get("SQFileHash")
                .ok_or(musid_dli::Error::NotFound)?;
            Ok(StreamInfo {
                url: format!("https://stream.example.test/{hash}.flac"),
                quality: StreamQuality::Lossless,
                format: AudioFormat::Flac,
                duration: track.duration,
                expires_at_unix: None,
                content_length: None,
                checksum: None,
                checksum_algorithm: None,
                headers: vec![("Referer".to_owned(), "https://www.kugou.com/".to_owned())],
                fallback_urls: Vec::new(),
                fallback_endpoints: Vec::new(),
                index_range: None,
                init_range: None,
                max_chunk_size: None,
                size_is_advisory: false,
            })
        }
    }

    #[async_trait::async_trait]
    impl LyricsProvider for FakeFullProvider {
        async fn lyrics(&self, track: &Track) -> Result<Option<LyricDocument>, musid_dli::Error> {
            let _song_id = track
                .extra
                .get("songId")
                .ok_or_else(|| musid_dli::Error::InvalidInput("missing songId".into()))?;
            let mut translations = BTreeMap::new();
            translations.insert("zh".to_owned(), "故事的小黄花".to_owned());
            Ok(Some(LyricDocument {
                format: LyricFormat::Krc,
                original: String::new(),
                translation: None,
                romanization: None,
                lines: vec![LyricLine {
                    start_ms: 1_000,
                    end_ms: Some(3_000),
                    text: "Gu shi de xiao huang hua".to_owned(),
                    translations,
                    romanization: Some("gu shi".to_owned()),
                    words: vec![
                        LyricWord {
                            text: "Gu ".to_owned(),
                            start_ms: 1_000,
                            duration_ms: 500,
                        },
                        LyricWord {
                            text: "shi".to_owned(),
                            start_ms: 1_500,
                            duration_ms: 600,
                        },
                    ],
                }],
            }))
        }
    }

    #[async_trait::async_trait]
    impl AlbumProvider for FakeFullProvider {
        async fn album(&self, id: &str) -> Result<Album, musid_dli::Error> {
            Ok(Album {
                id: TrackId::new("kugou", id),
                title: "Fantasy".to_owned(),
                artists: vec!["Jay Chou".to_owned()],
                artwork_url: Some("https://cdn.example.test/fantasy.jpg".to_owned()),
                track_count: Some(2),
            })
        }

        async fn album_tracks(&self, _id: &str) -> Result<Vec<Track>, musid_dli::Error> {
            let mk = |n: u32, title: &str| {
                let mut extra = BTreeMap::new();
                extra.insert("SQFileHash".to_owned(), format!("ALB_HASH_{n}"));
                extra.insert("songId".to_owned(), format!("80{n}"));
                Track {
                    id: TrackId::new("kugou", format!("alb-track-{n}")),
                    title: title.to_owned(),
                    artists: vec!["Jay Chou".to_owned()],
                    album: Some("Fantasy".to_owned()),
                    album_id: Some("alb-1".to_owned()),
                    duration: Some(Duration::from_secs(210)),
                    artwork_url: None,
                    isrc: None,
                    available_qualities: vec![StreamQuality::Lossless],
                    audio: None,
                    extra,
                }
            };
            Ok(vec![mk(1, "Love Before BC"), mk(2, "Simple Love")])
        }
    }

    #[async_trait::async_trait]
    impl LinkResolver for FakeFullProvider {
        async fn resolve_link(&self, url: &str) -> Result<ResolvedLink, musid_dli::Error> {
            if url.contains("/playlist/pl-77") {
                Ok(ResolvedLink::Playlist(Playlist {
                    id: TrackId::new("kugou", "pl-77"),
                    title: "Mandopop Classics".to_owned(),
                    description: None,
                    artwork_url: Some("https://cdn.example.test/pl.jpg".to_owned()),
                    track_count: Some(1),
                    tracks: Vec::new(),
                    creator: None,
                    play_count: None,
                    link: None,
                    extra: BTreeMap::new(),
                }))
            } else {
                Err(musid_dli::Error::NotFound)
            }
        }
    }

    #[async_trait::async_trait]
    impl CollectionProvider for FakeFullProvider {
        async fn playlist(&self, id: &str) -> Result<Playlist, musid_dli::Error> {
            Ok(Playlist {
                id: TrackId::new("kugou", id),
                title: "Mandopop Classics".to_owned(),
                description: None,
                artwork_url: None,
                track_count: Some(1),
                tracks: Vec::new(),
                creator: None,
                play_count: None,
                link: None,
                extra: BTreeMap::new(),
            })
        }

        async fn playlist_tracks(&self, _id: &str) -> Result<Vec<Track>, musid_dli::Error> {
            let mut extra = BTreeMap::new();
            extra.insert("SQFileHash".to_owned(), "PL_HASH_1".to_owned());
            extra.insert("songId".to_owned(), "701".to_owned());
            Ok(vec![Track {
                id: TrackId::new("kugou", "pl-track-1"),
                title: "Sunny Day".to_owned(),
                artists: vec!["Jay Chou".to_owned()],
                album: Some("Ye Hui Mei".to_owned()),
                album_id: Some("alb-2".to_owned()),
                duration: Some(Duration::from_secs(269)),
                artwork_url: None,
                isrc: None,
                available_qualities: vec![StreamQuality::Lossless],
                audio: None,
                extra,
            }])
        }
    }

    #[tokio::test]
    async fn gui_search_with_zero_offsets_paginates_preserves_extra_resolves_lyrics_and_expands_album()
     {
        let provider = Arc::new(FakeFullProvider);
        let mut reg = ProviderRegistry::new();
        reg.register_search(Arc::clone(&provider) as Arc<dyn TrackSearch>);
        reg.register_stream_resolver(Arc::clone(&provider) as Arc<dyn StreamResolver>);
        reg.register_lyrics(Arc::clone(&provider) as Arc<dyn LyricsProvider>);
        reg.register_album(Arc::clone(&provider) as Arc<dyn AlbumProvider>);
        reg.register_link_resolver(Arc::clone(&provider) as Arc<dyn LinkResolver>);
        reg.register_collection(provider as Arc<dyn CollectionProvider>);

        let source_id = library::SourceId::new("musid:test:full");
        let source = crate::Source::new(
            crate::SourceId::new(source_id.as_str()),
            crate::Implementation::Musid(MusidSource::new(Arc::new(reg))),
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let catalog = library::Catalog::open(dir.path().join("library.sqlite3"))
            .await
            .expect("catalog");
        catalog
            .reconcile_source(&source_id, KIND, "musid")
            .await
            .expect("reconcile");

        // 1. GUI page-1 search uses `[Some(0); 3]` (which previously returned 0 results!).
        let page1 = source
            .live_search(&catalog, "Sunny", [Some(0); 3], None)
            .await
            .expect("live search offered")
            .expect("page 1");
        assert_eq!(page1.keys[0].len(), 1, "page 1 returned track");
        assert_eq!(page1.more, [true, false, false], "tracks report next page");

        // 2. Page-2 pagination uses `[Some(library::SEARCH_PAGE), None, None]`.
        let page2 = source
            .live_search(
                &catalog,
                "Sunny",
                [Some(library::SEARCH_PAGE), None, None],
                None,
            )
            .await
            .expect("live search offered")
            .expect("page 2");
        assert_eq!(page2.keys[0].len(), 1, "page 2 returned second track");

        // 3. TrackStore preserved `Track.extra` (`SQFileHash`, `songId`) for stream & karaoke lyrics!
        let track_uri = library::source_entity_uri(&source_id, "track", "kugou:song-1");
        let playable = crate::playable(&catalog, &track_uri).await;
        assert_eq!(playable.format.as_deref(), Some("KuGou · FLAC"));
        let stream = source
            .stream(&playable, StreamRequest::original(track_uri.clone()))
            .await
            .expect("stream resolves via extra hash");
        assert_eq!(stream.uri(), "https://stream.example.test/HASH_P1.flac");
        assert_eq!(
            stream.headers(),
            &[("Referer".to_owned(), "https://www.kugou.com/".to_owned())]
        );

        let bundle = source
            .cached_lyrics(&catalog, &track_uri)
            .await
            .expect("lyrics call")
            .expect("lyrics bundle");
        assert_eq!(
            bundle.documents().len(),
            3,
            "original + translation + pronunciation"
        );
        assert!(
            bundle.documents()[0].has_word_timing(),
            "KRC syllable timing mapped into LyricsCue"
        );
        let prefs = lyrics::UserPreferences {
            translations: lyrics::LyricsTranslations::Below,
            preferred_translation_language: "zh-CN".to_owned(),
            ..Default::default()
        };
        assert!(
            bundle
                .translation_for(&bundle.documents()[0], &prefs)
                .is_some(),
            "Chinese translation matches zh-CN preference"
        );
        assert!(
            bundle.pronunciation_for(&bundle.documents()[0]).is_some(),
            "Romanization attaches to original document"
        );

        // 4. Opening the partial album completes its full tracklist with track numbers.
        let album_uri = library::source_entity_uri(&source_id, "album", "kugou Album:alb-1");
        source
            .complete_collection(&catalog, &album_uri)
            .await
            .expect("complete album");
        let track1_uri = library::source_entity_uri(&source_id, "track", "kugou:alb-track-1");
        let track2_uri = library::source_entity_uri(&source_id, "track", "kugou:alb-track-2");
        assert_eq!(crate::playable(&catalog, &track1_uri).await.names.number, 1);
        assert_eq!(crate::playable(&catalog, &track2_uri).await.names.number, 2);

        // 5. Pasting a share text containing a playlist URL imports it as a listed playlist shelf!
        let shared = source
            .live_search(
                &catalog,
                "分享歌单 https://www.kugou.com/playlist/pl-77 快来看看",
                [Some(0); 3],
                None,
            )
            .await
            .expect("live search offered")
            .expect("share link search");
        assert_eq!(shared.keys[0].len(), 1);
        let source_key = catalog.source_key(&source_id).expect("source key");
        let playlists = catalog
            .source_playlist_object_ids(source_key, &library::ReadCancellation::new())
            .await
            .expect("playlists");
        assert!(playlists.contains(&"Playlist:kugou:pl-77".to_owned()));
    }

    #[test]
    fn qr_png_cookie_parsing_config_and_web_urls_work() {
        let png = render_qr_png("https://music.163.com/login?codekey=abc").expect("qr png");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        let sessions = SessionStore::default();
        set_cookies_in(
            &sessions,
            None,
            "kugou",
            "Cookie: token=tok123; userid=4242",
        )
        .expect("set kugou cookies");
        let stored = sessions.get("kugou").expect("kugou session");
        assert_eq!(stored.user_id.as_deref(), Some("4242"));
        assert!(stored.cookies.contains_key("KUGOU_API_MID"));

        assert_eq!(
            detail_web_url("track", "netease:186016").as_deref(),
            Some("https://music.163.com/#/song?id=186016")
        );
        assert_eq!(
            detail_web_url("album", "qqmusic Album:001").as_deref(),
            Some("https://y.qq.com/n/ryqq/albumDetail/001")
        );
        assert_eq!(
            detail_web_url("playlist", "Playlist:netease:999").as_deref(),
            Some("https://music.163.com/#/playlist?id=999")
        );
        assert_eq!(
            detail_web_url("playlist", "UserPlaylist:bilibili:42").as_deref(),
            Some("https://www.bilibili.com/medialist/detail/ml42")
        );
    }

    struct DeadOrLyriclessProvider {
        id: &'static str,
        name: &'static str,
        logged_in: Arc<AtomicBool>,
    }

    impl MusicProvider for DeadOrLyriclessProvider {
        fn id(&self) -> &str {
            self.id
        }
        fn name(&self) -> &str {
            self.name
        }
    }

    #[async_trait::async_trait]
    impl TrackSearch for DeadOrLyriclessProvider {
        async fn search(&self, query: &SearchQuery) -> Result<SearchPage, musid_dli::Error> {
            Ok(SearchPage {
                items: vec![
                    Track {
                        id: TrackId::new(self.id, "vip-1"),
                        title: query
                            .keyword
                            .split_whitespace()
                            .next()
                            .unwrap_or("Sunny")
                            .to_owned(),
                        artists: vec!["Jay Chou".to_owned()],
                        album: Some("Fantasy".to_owned()),
                        album_id: None,
                        duration: Some(Duration::from_secs(245)),
                        artwork_url: None,
                        isrc: None,
                        available_qualities: vec![StreamQuality::High],
                        audio: None,
                        extra: BTreeMap::new(),
                    },
                    // Live version should be rejected by version_token_mismatch!
                    Track {
                        id: TrackId::new(self.id, "live-trap"),
                        title: "Sunny (Live)".to_owned(),
                        artists: vec!["Jay Chou".to_owned()],
                        album: Some("Live Tour".to_owned()),
                        album_id: None,
                        duration: Some(Duration::from_secs(245)),
                        artwork_url: None,
                        isrc: None,
                        available_qualities: vec![StreamQuality::High],
                        audio: None,
                        extra: BTreeMap::new(),
                    },
                ],
                total: Some(2),
                has_more: false,
            })
        }
    }

    #[async_trait::async_trait]
    impl StreamResolver for DeadOrLyriclessProvider {
        async fn resolve(
            &self,
            track: &Track,
            _options: &ResolveOptions,
        ) -> Result<StreamInfo, musid_dli::Error> {
            if track.id.id == "live-trap" {
                panic!("a Live version must never be picked as a studio stream fallback");
            }
            Err(musid_dli::Error::AuthenticationRequired {
                provider: Some(self.id.to_owned()),
                detail: None,
            })
        }
    }

    #[async_trait::async_trait]
    impl AuthenticationProvider for DeadOrLyriclessProvider {
        async fn login_status(&self) -> Result<LoginStatus, musid_dli::Error> {
            if self.logged_in.load(Ordering::SeqCst) {
                Ok(LoginStatus::LoggedIn {
                    user_id: Some("u1".to_owned()),
                    display_name: Some("Tester".to_owned()),
                })
            } else {
                Ok(LoginStatus::LoggedOut)
            }
        }
        async fn logout(&self) -> Result<(), musid_dli::Error> {
            self.logged_in.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl PlaylistProvider for DeadOrLyriclessProvider {
        async fn categories(&self) -> Result<Vec<musid_dli::PlaylistCategory>, musid_dli::Error> {
            Ok(Vec::new())
        }
        async fn playlists(
            &self,
            _category: &str,
            _page: u32,
            _page_size: u32,
        ) -> Result<Vec<Playlist>, musid_dli::Error> {
            Ok(Vec::new())
        }
        async fn search_playlists(
            &self,
            _keyword: &str,
            _page: u32,
        ) -> Result<Vec<Playlist>, musid_dli::Error> {
            Ok(Vec::new())
        }
        async fn user_playlists(
            &self,
            _page: u32,
            _page_size: u32,
        ) -> Result<Vec<Playlist>, musid_dli::Error> {
            Ok(vec![Playlist {
                id: TrackId::new(self.id, "my-favs"),
                title: "My Favorites".to_owned(),
                description: None,
                artwork_url: Some("https://cdn.example.test/favs.jpg".to_owned()),
                track_count: Some(1),
                tracks: vec![Track {
                    id: TrackId::new(self.id, "vip-1"),
                    title: "Sunny".to_owned(),
                    artists: vec!["Jay Chou".to_owned()],
                    album: Some("Fantasy".to_owned()),
                    album_id: None,
                    duration: Some(Duration::from_secs(245)),
                    artwork_url: None,
                    isrc: None,
                    available_qualities: vec![StreamQuality::High],
                    audio: None,
                    extra: BTreeMap::new(),
                }],
                creator: Some("Tester".to_owned()),
                play_count: None,
                link: None,
                extra: BTreeMap::new(),
            }])
        }
    }

    #[async_trait::async_trait]
    impl CollectionProvider for DeadOrLyriclessProvider {
        async fn playlist(&self, id: &str) -> Result<Playlist, musid_dli::Error> {
            Err(musid_dli::Error::Unsupported(id.to_owned()))
        }
    }

    struct CleanMatchHelper;

    impl MusicProvider for CleanMatchHelper {
        fn id(&self) -> &str {
            "kugou"
        }
        fn name(&self) -> &str {
            "KuGou Music"
        }
    }

    #[async_trait::async_trait]
    impl TrackSearch for CleanMatchHelper {
        async fn search(&self, _query: &SearchQuery) -> Result<SearchPage, musid_dli::Error> {
            let mut extra = BTreeMap::new();
            extra.insert("SQFileHash".to_owned(), "FALLBACK_FLAC_HASH".to_owned());
            extra.insert("songId".to_owned(), "999".to_owned());
            Ok(SearchPage {
                items: vec![Track {
                    id: TrackId::new("kugou", "clean-1"),
                    title: "Sunny".to_owned(),
                    artists: vec!["Jay Chou".to_owned()],
                    album: Some("Fantasy".to_owned()),
                    album_id: None,
                    duration: Some(Duration::from_secs(245)),
                    artwork_url: None,
                    isrc: None,
                    available_qualities: vec![StreamQuality::Lossless],
                    audio: None,
                    extra,
                }],
                total: Some(1),
                has_more: false,
            })
        }
    }

    #[tokio::test]
    async fn cross_provider_unblock_lyrics_fallback_user_playlists_and_async_track_store_work() {
        let logged_in = Arc::new(AtomicBool::new(true));
        let bilibili = Arc::new(DeadOrLyriclessProvider {
            id: "bilibili",
            name: "Bilibili",
            logged_in: Arc::clone(&logged_in),
        });
        let kugou_search = Arc::new(CleanMatchHelper);
        let kugou_full = Arc::new(FakeFullProvider);

        let mut reg = ProviderRegistry::new();
        reg.register_search(Arc::clone(&bilibili) as Arc<dyn TrackSearch>);
        reg.register_stream_resolver(Arc::clone(&bilibili) as Arc<dyn StreamResolver>);
        reg.register_authentication(Arc::clone(&bilibili) as Arc<dyn AuthenticationProvider>);
        reg.register_playlist(Arc::clone(&bilibili) as Arc<dyn PlaylistProvider>);
        reg.register_collection(bilibili as Arc<dyn CollectionProvider>);

        reg.register_search(kugou_search as Arc<dyn TrackSearch>);
        reg.register_stream_resolver(Arc::clone(&kugou_full) as Arc<dyn StreamResolver>);
        reg.register_lyrics(kugou_full as Arc<dyn LyricsProvider>);

        let dir = tempfile::tempdir().expect("tempdir");
        let tracks_file = dir.path().join("tracks.json");
        let track_store = Arc::new(TrackStore::open(Some(tracks_file.clone())));
        let musid = MusidSource::with_shared(
            Arc::new(reg),
            None,
            Arc::clone(&track_store),
            Arc::new(StreamCache::new(Duration::from_secs(900), 128)),
            Arc::new(NegativeCache::new(NegativeTtlPolicy::standard(), 128)),
            Arc::new(LyricsCache::new(LyricsCacheConfig::default())),
        );
        let source_id = library::SourceId::new("musid:test:fallback");
        let source = crate::Source::new(
            crate::SourceId::new(source_id.as_str()),
            crate::Implementation::Musid(musid),
        );
        let catalog = library::Catalog::open(dir.path().join("library.sqlite3"))
            .await
            .expect("catalog");
        catalog
            .reconcile_source(&source_id, KIND, "musid")
            .await
            .expect("reconcile");

        // 1. Signed-in account syncs personal playlists (`UserPlaylist:bilibili:my-favs`).
        source
            .acquire_catalog(
                &catalog,
                &|_| {},
                Arc::new(AtomicBool::new(false)),
                crate::Refresh::Resync,
            )
            .await
            .expect("sync with user playlists");
        let source_key = catalog.source_key(&source_id).expect("source key");
        let shelves = catalog
            .source_playlist_object_ids(source_key, &library::ReadCancellation::new())
            .await
            .expect("shelves");
        assert_eq!(shelves, vec!["UserPlaylist:bilibili:my-favs"]);

        // 2. Playing `bilibili:vip-1` (which returns AuthenticationRequired on bilibili and has no
        // lyrics provider on bilibili) transparently unblocks via KuGou FLAC stream AND fetches
        // KuGou word-timed karaoke + Chinese translated lyrics!
        let vip_uri = library::source_entity_uri(&source_id, "track", "bilibili:vip-1");
        let playable = crate::playable(&catalog, &vip_uri).await;
        let resolved = source
            .stream(&playable, StreamRequest::original(vip_uri.clone()))
            .await
            .expect("cross-provider stream unblock");
        assert_eq!(
            resolved.uri(),
            "https://stream.example.test/FALLBACK_FLAC_HASH.flac"
        );

        let lyrics = source
            .cached_lyrics(&catalog, &vip_uri)
            .await
            .expect("cross-provider lyrics call")
            .expect("cross-provider karaoke bundle");
        assert!(lyrics.documents()[0].has_word_timing());
        assert_eq!(lyrics.documents().len(), 3);

        // 3. Background spawn_blocking TrackStore flushed tracks.json to disk cleanly.
        for _ in 0..50 {
            if tracks_file.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let reopened = TrackStore::open(Some(tracks_file));
        let restored = reopened
            .lookup("kugou:clean-1", None)
            .expect("restored track");
        assert_eq!(
            restored.extra.get("SQFileHash").map(String::as_str),
            Some("FALLBACK_FLAC_HASH")
        );
    }
}

#[cfg(test)]
mod youtube_reach {
    use super::*;

    #[test]
    fn a_search_leaves_youtube_music_out_while_youtube_is_silent() {
        let own = registry();
        let without = registry();
        // A source without YouTube Music asks its own registry whatever YouTube does.
        let source = MusidSource::new(Arc::clone(&own));
        assert!(Arc::ptr_eq(&source.registry_for_reach(false), &own));

        let source = MusidSource {
            registry_without_youtube: Some(Arc::clone(&without)),
            ..MusidSource::new(Arc::clone(&own))
        };
        assert!(
            Arc::ptr_eq(&source.registry_for_reach(true), &own),
            "a YouTube that answers is asked"
        );
        assert!(
            Arc::ptr_eq(&source.registry_for_reach(false), &without),
            "a YouTube that is silent is left out"
        );
    }
}
