//! Plugins in Rufin: the ones it has, where they come from, what it hands each of them, and
//! how a place asks them.

mod calls;
mod drive;
mod export;
mod files;
mod form;
mod helpers;
mod jobs;
mod library_calls;
mod lyrics;
mod output;
mod providers;
mod proxy;
mod requests;
mod scrobbler;
mod search;
mod service;
mod sign_in;
mod sockets;
mod store;
pub(crate) mod tables;
mod timers;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use localization::{msgid, tr, tr_with};
use parking_lot::{Mutex, RwLock};
use plugins::{Calls, Instance, Limits, Manifest, Place};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

pub use self::form::{
    PluginAnswer, PluginChoice, PluginField, PluginFieldGroup, PluginFieldKind, PluginListEntry,
    PluginPair, PluginValue,
};
pub use self::jobs::{PluginJob, PluginNotices};
pub(crate) use self::providers::ListedStation;
pub use self::providers::ProviderRow;
pub use self::search::PluginFound;
pub use self::sign_in::{
    PluginAccount, PluginFieldError, PluginFormValue, PluginSignIn, PluginSignInStep,
};
pub(crate) use self::store::REPOSITORY_CATALOG;
use self::store::{AddedSource, ListedFile, Offer, Read};
use self::store::{REPOSITORY, REPOSITORY_ENTRIES};
use crate::settings::{Credential, SettingsFile};
use secrets::SwitchableSecretStore;

/// How long after Rufin starts the sources are first read, and how often after that.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What the settings keep of plugins.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PluginSettings {
    /// The plugins the person switched off or on again, by id. Any other is on.
    #[serde(default)]
    pub(crate) on: BTreeMap<String, bool>,
    /// Whether this device runs plugins. The person allows it here, on each device.
    #[serde(default)]
    pub(crate) allowed: bool,
    /// The sources the person added.
    #[serde(default)]
    pub(crate) sources: Vec<AddedSource>,
    /// Whether installed plugins are kept current from their sources without asking. It is
    /// on until the person switches it off.
    #[serde(default = "updates_automatically")]
    pub(crate) update_automatically: bool,
    /// The plugins the person installed, by id, with the source each came from.
    #[serde(default)]
    pub(crate) installed: BTreeMap<String, String>,
    /// What the person set in each plugin's fields, by plugin and by field.
    #[serde(default)]
    pub(crate) values: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// The secrets among them, sealed.
    #[serde(default)]
    pub(crate) secrets: BTreeMap<String, BTreeMap<String, Credential>>,
}

fn updates_automatically() -> bool {
    true
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            on: BTreeMap::new(),
            allowed: false,
            sources: Vec::new(),
            update_automatically: updates_automatically(),
            installed: BTreeMap::new(),
            values: BTreeMap::new(),
            secrets: BTreeMap::new(),
        }
    }
}

/// What paired devices share of plugins: which are installed and from where, their switches,
/// the sources, and what the person set in their fields. Whether plugins may run stays each
/// device's own.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct SharedPlugins {
    on: BTreeMap<String, bool>,
    installed: BTreeMap<String, String>,
    sources: Vec<AddedSource>,
    #[serde(default)]
    values: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// The secrets the person typed, by plugin and field, as one text: Connect seals the part
    /// of a record that goes by this name.
    #[serde(default)]
    secret: Option<String>,
}

impl PluginSettings {
    /// The secrets as they are typed, read from where each is sealed.
    pub(crate) fn typed_secrets(
        &self,
        secrets: &dyn secrets::SecretStore,
    ) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
        let mut typed = BTreeMap::new();
        for (plugin, sealed) in &self.secrets {
            let mut fields = BTreeMap::new();
            for (key, credential) in sealed {
                if let Some(secret) = crate::settings::load_provider_secret(secrets, credential)? {
                    fields.insert(key.clone(), secret);
                }
            }
            if !fields.is_empty() {
                typed.insert(plugin.clone(), fields);
            }
        }
        Ok(typed)
    }

    pub(crate) fn shared(
        &self,
        secrets: &dyn secrets::SecretStore,
    ) -> Result<SharedPlugins, String> {
        let typed = self.typed_secrets(secrets)?;
        Ok(SharedPlugins {
            on: self.on.clone(),
            installed: self.installed.clone(),
            sources: self.sources.clone(),
            values: self.values.clone(),
            secret: (!typed.is_empty())
                .then(|| serde_json::to_string(&typed).map_err(crate::string_error))
                .transpose()?,
        })
    }

    /// What changes whenever `shared` would, without opening a secret.
    pub(crate) fn shared_marks(&self) -> impl Serialize + '_ {
        (
            &self.on,
            &self.installed,
            &self.sources,
            &self.values,
            &self.secrets,
        )
    }

    /// The sources there are, each with whether it is on: Rufin's plugin repository, which has
    /// no switch, then the added ones.
    fn sources(&self) -> Vec<(String, bool)> {
        std::iter::once((REPOSITORY.to_owned(), true))
            .chain(
                self.sources
                    .iter()
                    .map(|source| (source.address.clone(), source.on)),
            )
            .collect()
    }
}

/// Where a plugin's one instance stands.
enum Run {
    /// Not started: nothing has asked it yet, or it was switched off.
    Idle,
    Started(Arc<Instance>),
    /// It cannot run, and why: its script does not start, as when its first run hits a limit.
    Stopped(String),
}

pub(crate) struct Plugin {
    pub(crate) manifest: Manifest,
    /// The source it came from; empty for one put in the plugins folder by hand.
    source: String,
    /// Its files, by which a newer one at its source is told.
    files: Vec<ListedFile>,
    script: Script,
    settings: SettingsFile,
    secrets: Arc<SwitchableSecretStore>,
    run: Mutex<Run>,
    /// The Plugins page's revision, which rises when it stops.
    revision: tokio::sync::watch::Sender<u64>,
    /// What it keeps for itself between runs, on this device.
    storage: Arc<calls::Storage>,
    /// Where files Rufin makes for it are kept until they are placed in a folder.
    work: PathBuf,
    library: Library,
    playback: Playback,
    /// Where its own work runs, once Rufin started.
    runtime: Runtime,
    /// How often it was started anew, so that an answer to an earlier run is told apart.
    starts: std::sync::atomic::AtomicU64,
    /// What the script answered for its page, by field: none while it is asked.
    fetched: Mutex<std::collections::HashMap<String, Option<serde_json::Value>>>,
    jobs: Mutex<Vec<PluginJob>>,
    /// When a job's progress last had the page drawn again.
    progress_shown: Mutex<Option<std::time::Instant>>,
    /// The next number a job or a connection takes.
    next_job: std::sync::atomic::AtomicU64,
    sockets: sockets::Sockets,
    /// The sign-in that is under way.
    sign_in: Mutex<Option<Arc<PluginSignIn>>>,
    notices: tokio::sync::broadcast::Sender<String>,
}

/// Rufin's runtime, once it started.
type Runtime = Arc<std::sync::OnceLock<tokio::runtime::Handle>>;
/// The library a plugin's calls read, once Rufin opened it.
type Library = Arc<std::sync::OnceLock<std::sync::Weak<crate::source::SourceOwner>>>;
/// Playback as a plugin's calls reach it, once Rufin started it.
type Playback = Arc<std::sync::OnceLock<std::sync::Weak<crate::playback::PlaybackOwner>>>;

impl Plugin {
    fn new(
        manifest: Manifest,
        source: String,
        files: Vec<ListedFile>,
        script: Script,
        settings: SettingsFile,
        secrets: Arc<SwitchableSecretStore>,
        revision: tokio::sync::watch::Sender<u64>,
        kept: &Path,
        library: Library,
        playback: Playback,
        runtime: Runtime,
        notices: tokio::sync::broadcast::Sender<String>,
    ) -> Arc<Self> {
        let storage = calls::Storage::new(kept.join(format!("{}.json", manifest.id)));
        let work = kept
            .with_file_name("plugin-work")
            .join(manifest.id.as_str());
        Arc::new(Self {
            manifest,
            source,
            files,
            script,
            settings,
            secrets,
            run: Mutex::new(Run::Idle),
            revision,
            storage,
            work,
            library,
            playback,
            runtime,
            starts: std::sync::atomic::AtomicU64::new(0),
            fetched: Mutex::default(),
            jobs: Mutex::default(),
            progress_shown: Mutex::default(),
            next_job: std::sync::atomic::AtomicU64::new(1),
            sockets: sockets::Sockets::default(),
            sign_in: Mutex::default(),
            notices,
        })
    }

    /// Stops it: it does not run again until it is restarted, and its row says why.
    fn stop(&self, run: &mut Run, why: String) {
        *run = Run::Stopped(why);
        self.revision.send_modify(|revision| *revision += 1);
    }

    fn id(&self) -> &str {
        self.manifest.id.as_str()
    }

    /// A text of its own in the language in use, where the plugin brings it: the language of
    /// the request at hand, else the one Rufin runs in; its region's words first, then the
    /// language's.
    pub(crate) fn words(&self, text: &str) -> String {
        if self.script.words.is_empty() {
            return text.to_owned();
        }
        let language = localization::current_language()
            .map(|language| language.tag())
            .or_else(|| {
                localization::process_language(&self.settings.load().ui.appearance.language)
            })
            .unwrap_or_default()
            .replace('_', "-")
            .to_lowercase();
        let base = language.split('-').next().unwrap_or_default();
        [language.as_str(), base]
            .iter()
            .find_map(|language| self.script.words.get(*language)?.get(text))
            .cloned()
            .unwrap_or_else(|| text.to_owned())
    }

    /// Whether its switch is on: it is there because the person installed it, so it is on
    /// until they switch it off.
    fn switched_on(&self) -> bool {
        self.settings
            .load()
            .plugins
            .on
            .get(self.id())
            .copied()
            .unwrap_or(true)
    }

    /// Whether it runs: its switch is on, and plugins are allowed here.
    pub(crate) fn on(&self) -> bool {
        self.switched_on() && self.settings.load().plugins.allowed
    }

    /// Its one instance, started when something first asks it.
    fn instance(self: &Arc<Self>) -> Result<Arc<Instance>, String> {
        let mut run = self.run.lock();
        match &*run {
            Run::Started(instance) => Ok(Arc::clone(instance)),
            Run::Stopped(why) => Err(why.clone()),
            Run::Idle => match self.start() {
                Ok(instance) => {
                    let instance = Arc::new(instance);
                    *run = Run::Started(Arc::clone(&instance));
                    Ok(instance)
                }
                Err(error) => {
                    warn!(plugin=%self.manifest.id, %error, "a plugin did not start");
                    self.stop(&mut run, error.clone());
                    Err(error)
                }
            },
        }
    }

    fn start(self: &Arc<Self>) -> Result<Instance, String> {
        Instance::start(
            &self.script.main,
            self.id(),
            self.calls()?,
            Limits::default(),
        )
        .map_err(|error| error.to_string())
    }

    /// What its script reaches as `rufin.<group>.<name>`, with its other files.
    fn calls(self: &Arc<Self>) -> Result<Calls, String> {
        let requests = Arc::new(requests::Requests::new(
            self.manifest.access.clone(),
            self.own_servers(),
            self.settings.clone(),
        )?);
        let mut calls = Calls::default();
        let fetching = Arc::clone(&requests);
        calls.add_bytes("http", "request", move |argument, body| {
            let requests = Arc::clone(&fetching);
            async move { requests.request(argument, body).await }
        });
        let fetching = Arc::clone(&requests);
        let plugin = Arc::downgrade(self);
        calls.add("http", "fetch", move |argument| {
            let (requests, plugin) = (Arc::clone(&requests), plugin.upgrade());
            async move {
                let plugin = plugin.ok_or("The plugin is gone")?;
                requests.fetch(&plugin, argument).await
            }
        });
        calls::add(&mut calls, self.id(), &self.storage);
        files::add(&mut calls, self);
        export::add(&mut calls, self, &fetching);
        library_calls::add(&mut calls, self);
        helpers::add(&mut calls, self);
        jobs::add(&mut calls, self);
        sockets::add(&mut calls, self, &fetching);
        sign_in::add(&mut calls, self);
        let plugin = Arc::downgrade(self);
        calls.add("settings", "get", move |key| {
            let plugin = plugin.upgrade();
            async move {
                let key = key.as_str().ok_or("A setting is read by its key")?;
                Ok(plugin
                    .and_then(|plugin| plugin.value(key))
                    .unwrap_or(serde_json::Value::Null))
            }
        });
        for (name, source) in &self.script.others {
            calls.file(name.clone(), source.clone());
        }
        Ok(calls)
    }

    /// Calls one of its functions.
    pub(crate) async fn call<Argument, T>(
        self: &Arc<Self>,
        function: &str,
        argument: &Argument,
    ) -> Result<T, String>
    where
        Argument: Serialize + Sync + ?Sized,
        T: DeserializeOwned,
    {
        let instance = self.instance()?;
        let first = self.next_job.load(std::sync::atomic::Ordering::Relaxed);
        let result = instance.call(function, argument).await;
        // A job is the progress of the call that started it: it ends with that call, however
        // the call ended.
        self.end_jobs(first);
        result.map_err(|error| {
            warn!(plugin=%self.manifest.id, function, %error, "a plugin did not answer");
            // Where in the script it was raised is for the log; the person reads what it says.
            let text = error.to_string();
            let said = text
                .strip_prefix(self.id())
                .and_then(|rest| rest.strip_prefix(':'))
                .and_then(|rest| rest.split_once(": "))
                .filter(|(line, _)| line.bytes().all(|byte| byte.is_ascii_digit()))
                .map(|(_, said)| said.to_owned());
            said.unwrap_or(text)
        })
    }

    /// Ends its instance. The next call starts a new one.
    fn reset(&self) {
        *self.run.lock() = Run::Idle;
        // What an earlier run answered is not the next one's. A job stays until the call that
        // started it ends, which a new start does not cut short.
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.fetched.lock().clear();
        // Its connections close with it; one in use just now closes when that ends.
        if let Ok(mut sockets) = self.sockets.try_lock() {
            sockets.clear();
        }
    }
}

/// A newer version of a plugin that its source offers.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginUpdate {
    pub version: String,
    /// What it may reach that the installed one may not, a line each. An update that asks for
    /// more waits for the person.
    pub asks: Vec<String>,
}

/// A plugin as the Plugins page lists it.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginRow {
    pub id: String,
    pub name: String,
    pub version: String,
    /// One line about it.
    pub summary: String,
    /// What it is and how to use it, in paragraphs of plain text; empty where it says nothing
    /// more.
    pub description: String,
    /// Its page on the web.
    pub homepage: Option<String>,
    /// Where its code is, the address of a git repository.
    pub repository: Option<String>,
    /// Who wrote it and where it came from, as a sentence.
    pub from: String,
    /// The tag beside its name in a list: the source it came from, when that is not Rufin's
    /// plugin repository.
    pub tag: Option<String>,
    /// What it is about, as its manifest tags it: the ones Rufin knows.
    pub tags: Vec<PluginTag>,
    /// Its switch.
    pub on: bool,
    /// Whether it may run here. None may until plugins are allowed on this device: it shows
    /// faded, as set but not in use.
    pub allowed: bool,
    /// Whether its files are on this device. One installed on a paired device is fetched once
    /// plugins are allowed here and its source is read.
    pub here: bool,
    /// Why it stopped, when it did: it runs again once restarted.
    pub stopped: Option<String>,
    pub update: Option<PluginUpdate>,
    /// What it adds to Rufin, a line each.
    pub adds: Vec<String>,
    /// What it may reach, a line each.
    pub access: Vec<String>,
    /// Its account, when it signs in to a service: the row above its settings.
    pub account: Option<PluginAccount>,
    /// Its settings, as its own page draws them: the fields in their groups.
    pub settings: Vec<PluginFieldGroup>,
    /// What it needs from the person, shown in place of its summary: it stopped, it waits to
    /// be allowed, or its update asks for more.
    pub attention: Option<String>,
    /// What to know of its source, shown in place of its summary when nothing needs the
    /// person: the source no longer offers it, or offers a version for a newer Rufin.
    pub notice: Option<String>,
    /// Whether it came from a folder source, as a plugin being written does: its page offers
    /// Submit, which `submission` answers.
    pub submits: bool,
}

/// What Submit shows for a plugin from a folder source: what listing it in Rufin's plugin
/// repository takes, the same on every client.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginSubmission {
    pub heading: String,
    pub paragraphs: Vec<String>,
    /// The entry to put in place of the listed one, shown to copy, for a plugin listed already.
    pub entry: Option<String>,
    /// The page Open opens: a new entry already written, or the listed one to edit. None while
    /// something keeps it from being listed, which the paragraphs say.
    pub link: Option<String>,
}

/// A tag of a plugin, as chips filter the list by it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginTag {
    pub id: String,
    /// Its name in the person's language.
    pub name: String,
}

/// A scrobbler a plugin adds, as Integrations lists it under Scrobbling. It opens the plugin's
/// own page.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginScrobblerRow {
    /// The plugin's id.
    pub id: String,
    pub name: String,
    /// What its row says beside its name.
    pub status: String,
    /// Whether listens go to it now: it is on and its sign-in works.
    pub sending: bool,
}

/// A source as the Plugins page lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginSourceRow {
    /// `rufin` for Rufin's plugin repository, or the address the person added.
    pub id: String,
    pub name: String,
    /// The line under its name; Rufin's plugin repository has none.
    pub subtitle: Option<String>,
    pub on: bool,
    /// Whether the person added it: it has a switch and can be removed. Rufin's plugin
    /// repository has neither.
    pub added: bool,
    /// Why it could not be read, when it last was.
    pub failure: Option<String>,
}

/// A plugin a source offers, listed after the installed ones.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginOfferRow {
    /// The source that offers it.
    pub source: String,
    /// Who wrote it and where it comes from, as a sentence: what installing it asks first.
    pub from: String,
    /// The tag beside its name in the list, as a plugin's row has it.
    pub tag: Option<String>,
    /// What it is about, as a plugin's row has it.
    pub tags: Vec<PluginTag>,
    /// Why it cannot be installed here, when it is written for a newer Rufin: shown in place
    /// of its summary, and its switch does not turn on.
    pub needs: Option<String>,
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    /// What it is and how to use it, as a plugin's row has it.
    pub description: String,
    /// Its page on the web.
    pub homepage: Option<String>,
    /// Where its code is, the address of a git repository.
    pub repository: Option<String>,
    pub adds: Vec<String>,
    pub access: Vec<String>,
}

/// What the Plugins page shows.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PluginsPage {
    /// Whether this device runs plugins.
    pub allowed: bool,
    /// How many plugins wait for that: the page says so, and offers to allow them.
    pub waiting: u32,
    /// Whether installed plugins are kept current without asking.
    pub update_automatically: bool,
    pub sources: Vec<PluginSourceRow>,
    /// The installed plugins: the ones that are on first, the ones that need something first
    /// among them, then by name.
    pub plugins: Vec<PluginRow>,
    /// What the sources that are on offer, as they were last read, of plugins not installed
    /// here: by name. They follow the installed ones.
    pub offered: Vec<PluginOfferRow>,
    /// The tags the listed plugins have, a chip each, in Rufin's order of them.
    pub tags: Vec<PluginTag>,
}

/// What the dialog that allows plugins on this device says, the same on every client.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AllowPluginsText {
    pub heading: String,
    pub paragraphs: Vec<String>,
    /// The box to tick before Allow can be pressed.
    pub understood: String,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn allow_plugins_text() -> AllowPluginsText {
    let mut paragraphs = vec![tr(
        "Plugins are programs written by other people. Rufin shows what each one may reach before you install it, but it cannot vouch for what they do.",
    )];
    if build_info::PACKAGE == "F-Droid" {
        paragraphs.push(tr(
            "This Rufin came from F-Droid. Plugins are downloaded from elsewhere, so they bypass F-Droid's checks.",
        ));
    }
    AllowPluginsText {
        heading: tr("Allow Plugins?"),
        paragraphs,
        understood: tr("I understand the risks"),
    }
}

/// What adding to a place is called where a plugin's additions are listed.
fn place_title(place: Place) -> &'static str {
    match place {
        Place::StationSearch => msgid("Station search in Add Station"),
        Place::Lyrics => msgid("Lyrics provider"),
        Place::NowPlaying => msgid("Is told what plays"),
        Place::Listens => msgid("Is told what you listened to"),
        Place::Scrobbler => msgid("Scrobbler"),
        Place::Search => msgid("Results in Search"),
        Place::SimilarArtists => msgid("Similar artists for Radio and Auto DJ"),
        Place::Covers => msgid("Album covers"),
        Place::Stations => msgid("Stations on the Radio page"),
        Place::Source => msgid("A source in Add Source"),
        Place::Service => msgid("A music service in Add Source"),
        Place::Output => msgid("Outputs to play on"),
        Place::ArtistImages => msgid("Artist images"),
        Place::TagLookup => msgid("Tag lookup in the metadata review"),
        Place::Favorites => msgid("Is told of favorites and ratings"),
        Place::Library => msgid("Is told when the library changes"),
        Place::Downloads => msgid("Is told of downloads"),
    }
}

fn adds_lines(manifest: &Manifest) -> Vec<String> {
    manifest
        .adds
        .iter()
        .map(|place| tr(place_title(*place)))
        .chain(
            manifest
                .links
                .iter()
                .map(|link| tr_with("Links to {site}", &[("site", &link.site)])),
        )
        .chain(
            manifest
                .actions
                .iter()
                .map(|action| tr_with("Menu action: {title}", &[("title", &action.title)])),
        )
        .collect()
}

/// A source's name as its rows and tags show it.
fn source_name(source: &str) -> String {
    match source {
        REPOSITORY => tr("Rufin's plugin repository"),
        "" => tr("Added by hand"),
        address => address
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches("index.json")
            .trim_end_matches('/')
            .to_owned(),
    }
}

/// Where a plugin came from, as its page says it.
fn from_line(manifest: Option<&Manifest>, source: &str) -> String {
    from_words(
        manifest.and_then(|manifest| manifest.author.as_deref()),
        source,
    )
}

/// Who wrote a plugin and where it comes from, as a sentence.
fn from_words(author: Option<&str>, source: &str) -> String {
    let source = source_name(source);
    match author {
        Some(author) => tr_with(
            "By {author}, from {source}.",
            &[("author", author), ("source", &source)],
        ),
        None => tr_with("From {source}.", &[("source", &source)]),
    }
}

/// The tags of a manifest that Rufin knows, named, in Rufin's order of them.
fn tags_of(tags: &[String]) -> Vec<PluginTag> {
    let mut known: Vec<PluginTag> = (tags.iter())
        .filter_map(|tag| {
            Some(PluginTag {
                id: tag.clone(),
                name: plugins::tag_name(tag)?,
            })
        })
        .collect();
    known.sort_by_cached_key(|tag| plugins::tag_order(&tag.id));
    known
}

/// The tag a plugin from this source carries in a list, unless it is Rufin's plugin repository:
/// the source's name, a folder's by its own name.
fn source_tag(source: &str) -> Option<String> {
    if source == REPOSITORY {
        return None;
    }
    let folder = (!source.is_empty() && store::is_folder(source))
        .then(|| Path::new(source).file_name())
        .flatten();
    Some(folder.map_or_else(
        || source_name(source),
        |name| name.to_string_lossy().into_owned(),
    ))
}

/// A station directory a plugin adds: its `station_search` answers with the stations.
struct Directory(Arc<Plugin>);

impl crate::stations::StationDirectory for Directory {
    fn name(&self) -> &str {
        &self.0.manifest.name
    }

    fn search<'a>(
        &'a self,
        query: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<Vec<crate::stations::DirectoryStation>, String>>
    {
        Box::pin(self.0.call(Place::StationSearch.function(), query))
    }
}

pub struct PluginOwner {
    settings: SettingsFile,
    secrets: Arc<SwitchableSecretStore>,
    /// Where the catalog of Rufin's plugin repository is read from.
    repository: String,
    /// Where installed plugins are kept, each in a folder named by its id.
    folder: PathBuf,
    /// Where each plugin's own storage is kept, beside that folder: an update replaces a
    /// plugin's files and leaves what it stored.
    kept: PathBuf,
    /// The installed ones.
    plugins: RwLock<Vec<Arc<Plugin>>>,
    /// What each source offered when it was last read, or why it could not be read.
    offered: Mutex<BTreeMap<String, Result<Read, String>>>,
    /// One install, update, removal or reading of the sources at a time.
    changing: tokio::sync::Mutex<()>,
    /// Rises whenever what the Plugins page shows changed.
    revision: tokio::sync::watch::Sender<u64>,
    /// Where its own work runs, once Rufin started it.
    runtime: Runtime,
    notices: tokio::sync::broadcast::Sender<String>,
    /// The scrobbler, whose queue the scrobblers plugins add are accounts of.
    scrobbler: std::sync::OnceLock<std::sync::Weak<crate::scrobbling::Scrobbler>>,
    library: Library,
    playback: Playback,
    /// Rufin's clock, once it runs, and the plugin timers on it.
    scheduler: std::sync::OnceLock<Arc<crate::schedule::Scheduler>>,
    timers: Mutex<Vec<Arc<dyn crate::schedule::Scheduled>>>,
    /// What plugins found for the query Search last asked for.
    found: Mutex<search::Found>,
    /// The folder sources that are on, watched: a change in one reads it again.
    watched: Mutex<Watched>,
}

#[derive(Default)]
struct Watched {
    /// Each source watched, with the folder it reads.
    folders: Vec<(String, String)>,
    watcher: Option<notify::RecommendedWatcher>,
    /// Takes the folder that changed, once Rufin started.
    changes: Option<tokio::sync::mpsc::Sender<String>>,
}

impl PluginOwner {
    /// The plugins installed in `folder`.
    pub fn new(
        settings: SettingsFile,
        secrets: Arc<SwitchableSecretStore>,
        folder: &Path,
        repository: &str,
    ) -> Arc<Self> {
        let installed_from = settings.load().plugins.installed.clone();
        let revision = tokio::sync::watch::Sender::new(0);
        let kept = folder.with_file_name("plugin-data");
        let library = Library::default();
        let playback = Playback::default();
        let runtime = Runtime::default();
        let notices = tokio::sync::broadcast::Sender::new(16);
        let mut plugins: Vec<Arc<Plugin>> = Vec::new();
        for plugin_folder in installed_folders(folder) {
            let (manifest, files, script) = match installed(&plugin_folder) {
                Ok(read) => read,
                Err(error) => {
                    warn!(folder=%plugin_folder.display(), %error, "an installed plugin cannot be used");
                    continue;
                }
            };
            if plugins
                .iter()
                .any(|plugin| plugin.manifest.id == manifest.id)
            {
                warn!(plugin=%manifest.id, "a plugin in the plugins folder has an id that is taken; it is left out");
                continue;
            }
            let source = installed_from
                .get(manifest.id.as_str())
                .cloned()
                .unwrap_or_default();
            plugins.push(Plugin::new(
                manifest,
                source,
                files,
                script,
                settings.clone(),
                Arc::clone(&secrets),
                revision.clone(),
                &kept,
                Arc::clone(&library),
                Arc::clone(&playback),
                Arc::clone(&runtime),
                notices.clone(),
            ));
        }
        Arc::new(Self {
            settings,
            secrets,
            repository: repository.to_owned(),
            folder: folder.to_owned(),
            kept,
            plugins: RwLock::new(plugins),
            offered: Mutex::default(),
            changing: tokio::sync::Mutex::new(()),
            revision,
            runtime,
            notices,
            scrobbler: std::sync::OnceLock::new(),
            library,
            playback,
            scheduler: std::sync::OnceLock::new(),
            timers: Mutex::default(),
            found: Mutex::default(),
            watched: Mutex::default(),
        })
    }

    /// Hands it Rufin's runtime, which its plugins' own work runs on.
    pub(crate) fn start(self: &Arc<Self>, runtime: &tokio::runtime::Handle) {
        let _ = self.runtime.set(runtime.clone());
        let (changes, mut changed) = tokio::sync::mpsc::channel(16);
        self.watched.lock().changes = Some(changes);
        let owner = Arc::downgrade(self);
        runtime.spawn(async move {
            while let Some(folder) = changed.recv().await {
                // An editor or a checkout writes several files in a row.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mut folders = vec![folder];
                while let Ok(folder) = changed.try_recv() {
                    if !folders.contains(&folder) {
                        folders.push(folder);
                    }
                }
                let Some(owner) = owner.upgrade() else {
                    return;
                };
                // A folder removed and made again, as a checkout does, lost its watch.
                owner.watched.lock().folders.clear();
                owner.watch_folders();
                for folder in folders {
                    owner.read_folder(&folder).await;
                }
            }
        });
        self.watch_folders();
    }

    /// Watches the folder sources that are on while plugins are allowed, when they are not
    /// the ones watched already.
    fn watch_folders(&self) {
        use notify::Watcher as _;
        let stored = self.settings.load();
        let folders: Vec<(String, String)> = (stored.plugins.sources().into_iter())
            .filter(|(source, on)| *on && stored.plugins.allowed && self.from_folder(source))
            .map(|(source, _)| {
                let folder = self.address(&source).to_owned();
                (source, folder)
            })
            .collect();
        let mut watched = self.watched.lock();
        let Some(changes) = watched.changes.clone() else {
            return;
        };
        if watched.folders == folders {
            return;
        }
        watched.watcher = None;
        watched.folders.clone_from(&folders);
        if folders.is_empty() {
            return;
        }
        // Events name a folder by its real path, which on macOS is /private/var for /var. The
        // parent is resolved: the folder itself may be gone while it is made again.
        let named: Vec<(String, [std::path::PathBuf; 2])> = (folders.iter())
            .map(|(source, folder)| {
                let folder = Path::new(folder);
                let real = (folder.parent())
                    .and_then(|parent| std::fs::canonicalize(parent).ok())
                    .zip(folder.file_name())
                    .map_or_else(|| folder.to_owned(), |(parent, name)| parent.join(name));
                (source.clone(), [folder.to_owned(), real])
            })
            .collect();
        let created = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Some(event) = event.ok().filter(|event| !event.kind.is_access()) else {
                return;
            };
            for (source, names) in &named {
                let inside =
                    |path: &std::path::PathBuf| names.iter().any(|name| path.starts_with(name));
                if event.paths.iter().any(inside) {
                    let _ = changes.try_send(source.clone());
                }
            }
        });
        match created {
            Ok(mut watcher) => {
                for (_, folder) in &folders {
                    let folder = Path::new(folder);
                    // Its parent tells when the folder itself is made again.
                    if let Some(parent) = folder.parent() {
                        let _ = watcher.watch(parent, notify::RecursiveMode::NonRecursive);
                    }
                    if let Err(error) = watcher.watch(folder, notify::RecursiveMode::Recursive) {
                        warn!(folder = %folder.display(), %error, "a plugin folder is not watched");
                    }
                }
                watched.watcher = Some(watcher);
            }
            Err(error) => warn!(%error, "plugin folders are not watched"),
        }
    }

    /// Reads a folder source again after its files changed, and puts its changed plugins in
    /// place.
    async fn read_folder(&self, source: &str) {
        let stored = self.settings.load();
        let on = (stored.plugins.sources().into_iter()).any(|(added, on)| on && added == source);
        if !on || !stored.plugins.allowed || stored.ui.no_third_parties() {
            return;
        }
        let _changing = self.changing.lock().await;
        let Ok(client) = store::client() else {
            return;
        };
        let read = store::offers(&client, self.address(source)).await;
        self.offered.lock().insert(source.to_owned(), read);
        self.keep_current(&client, false, Some(source)).await;
        self.changed();
    }

    /// Whether `source` reads a folder of this device: one the person added by its path, or
    /// Rufin's plugin repository when its catalog is a folder, as in tests.
    fn from_folder(&self, source: &str) -> bool {
        !source.is_empty() && store::is_folder(self.address(source))
    }

    /// Rises whenever what the Plugins page shows changed: by what the person did on any
    /// client, when a source was read, and when a plugin was updated.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.revision.subscribe()
    }

    fn changed(&self) {
        // What the plugins found was found by the ones there were, and their timers were
        // theirs.
        self.found.lock().clear();
        self.set_timers();
        self.watch_folders();
        self.revision.send_modify(|revision| *revision += 1);
    }

    /// The plugins that are on and add to `place`.
    fn adding(&self, place: Place) -> Vec<Arc<Plugin>> {
        self.plugins
            .read()
            .iter()
            .filter(|plugin| plugin.manifest.adds.contains(&place) && plugin.on())
            .cloned()
            .collect()
    }

    /// Names the scrobbler whose queue the scrobblers plugins add are accounts of.
    /// Hands it the library its plugins' calls read.
    pub(crate) fn opened(&self, library: std::sync::Weak<crate::source::SourceOwner>) {
        let _ = self.library.set(library);
    }

    /// Tells plugins what the library's change feed says, from now on: favorites and ratings,
    /// the library changing, downloads.
    pub(crate) fn listen(self: &Arc<Self>, library: &Arc<crate::source::SourceOwner>) {
        let Some(runtime) = self.runtime.get() else {
            return;
        };
        let (owner, changes) = (Arc::downgrade(self), library.changes());
        runtime.spawn(async move {
            while let Some(changed) = changes.next().await {
                let Some(owner) = owner.upgrade() else {
                    return;
                };
                for item in &changed.items {
                    let (kind, id) = match &item.target {
                        library::FavoriteTarget::Track(id) => ("track", id),
                        library::FavoriteTarget::Album(id) => ("album", id),
                        library::FavoriteTarget::Artist(id) => ("artist", id),
                    };
                    // Kept from 0 to 100; plugins rate in half stars, from 1 to 10.
                    let rating = (item.rating.filter(|rating| *rating > 0))
                        .map(|rating| (rating / 10).clamp(1, 10));
                    owner.tell(
                        Place::Favorites,
                        serde_json::json!({
                            "kind": kind, "id": id,
                            "favorite": item.favorite, "rating": rating,
                        }),
                    );
                }
                if changed.all || !changed.sources.is_empty() {
                    owner.tell(Place::Library, serde_json::Value::Null);
                }
                for download in &changed.downloads {
                    owner.tell(
                        Place::Downloads,
                        serde_json::json!({"id": download.uri, "downloaded": download.downloaded}),
                    );
                }
            }
        });
    }

    /// Hands it playback, which its plugins' calls see and control, and hands playback the
    /// renderers its plugins drive, which the output pickers list.
    pub(crate) fn plays(self: &Arc<Self>, playback: &Arc<crate::playback::PlaybackOwner>) {
        let _ = self.playback.set(Arc::downgrade(playback));
        let plugins = Arc::downgrade(self);
        playback.set_added_outputs(Arc::new(move || {
            plugins
                .upgrade()
                .map(|plugins| plugins.added_outputs())
                .unwrap_or_default()
        }));
    }

    pub(crate) fn follow(&self, scrobbler: &Arc<crate::scrobbling::Scrobbler>) {
        let _ = self.scrobbler.set(Arc::downgrade(scrobbler));
    }

    /// The scrobblers plugins add, as Integrations lists them under Scrobbling, by name.
    pub fn scrobbler_rows(&self) -> Vec<PluginScrobblerRow> {
        let scrobbler = self.scrobbler.get().and_then(std::sync::Weak::upgrade);
        let mut rows: Vec<PluginScrobblerRow> = self
            .plugins
            .read()
            .iter()
            .filter(|plugin| plugin.manifest.adds.contains(&Place::Scrobbler))
            .map(|plugin| {
                let sending = plugin.on();
                let held = scrobbler
                    .as_ref()
                    .is_some_and(|scrobbler| scrobbler.waits_for_sign_in(plugin.id()));
                PluginScrobblerRow {
                    id: plugin.id().to_owned(),
                    name: plugin.manifest.name.clone(),
                    status: if !sending {
                        tr("Off")
                    } else if held {
                        tr("Its sign-in stopped working: check its settings")
                    } else {
                        tr("Plugin")
                    },
                    sending: sending && !held,
                }
            })
            .collect();
        rows.sort_by_cached_key(|row| row.name.to_lowercase());
        rows
    }

    /// The scrobblers plugins add, one account each, a switched-off plugin's included: its
    /// listens wait as a switched-off account's do.
    pub(crate) fn scrobblers(&self) -> Vec<crate::scrobbling::DeliveryTarget> {
        let Some(runtime) = self.runtime.get() else {
            return Vec::new();
        };
        self.plugins
            .read()
            .iter()
            .filter(|plugin| plugin.manifest.adds.contains(&Place::Scrobbler))
            .map(|plugin| {
                crate::scrobbling::DeliveryTarget::added(
                    plugin.id(),
                    plugin.on(),
                    Arc::new(scrobbler::Added::new(Arc::clone(plugin), runtime.clone())),
                )
            })
            .collect()
    }

    /// The station directories plugins that are on add.
    pub(crate) fn station_directories(&self) -> Vec<Arc<dyn crate::stations::StationDirectory>> {
        self.adding(Place::StationSearch)
            .into_iter()
            .map(|plugin| Arc::new(Directory(plugin)) as Arc<dyn crate::stations::StationDirectory>)
            .collect()
    }

    fn plugin(&self, id: &str) -> Result<Arc<Plugin>, String> {
        self.plugins
            .read()
            .iter()
            .find(|plugin| plugin.id() == id)
            .cloned()
            .ok_or_else(|| tr_with("There is no plugin {id}", &[("id", id)]))
    }

    /// The newer version a plugin's source offers, when it was read and has one: other files
    /// than the plugin has, under a version that is not older. A folder's plugin follows its
    /// folder, whatever version it says.
    fn update_for(&self, plugin: &Plugin) -> Option<(Offer, PluginUpdate)> {
        let offered = self.offered.lock();
        let offer = offered
            .get(&plugin.source)?
            .as_ref()
            .ok()?
            .offers
            .iter()
            .find(|offer| offer.manifest.id == plugin.manifest.id)?;
        let newer = (self.from_folder(&plugin.source)
            || store::version_key(&offer.manifest.version)
                >= store::version_key(&plugin.manifest.version))
            && store::contents(&offer.files) != store::contents(&plugin.files);
        newer.then(|| {
            (
                offer.clone(),
                PluginUpdate {
                    version: offer.manifest.version.clone(),
                    asks: plugin.manifest.asks_more(&offer.manifest),
                },
            )
        })
    }

    /// What to know of an installed plugin's source, as it was last read: it no longer lists
    /// the plugin, or lists a version of it for a newer Rufin. A plugin put in the folder by
    /// hand has no source to know of.
    fn notice(&self, plugin: &Plugin) -> Option<String> {
        let offered = self.offered.lock();
        let read = offered.get(&plugin.source)?.as_ref().ok()?;
        if !read.lists(plugin.id()) {
            return Some(tr_with(
                "No longer offered by {source}. It keeps working and gets no updates.",
                &[("source", &source_name(&plugin.source))],
            ));
        }
        let newer = (read.newer.iter()).find(|glance| glance.id == plugin.manifest.id)?;
        (store::version_key(&newer.version) > store::version_key(&plugin.manifest.version)).then(
            || {
                tr_with(
                    "Version {version} needs a newer Rufin.",
                    &[("version", &newer.version)],
                )
            },
        )
    }

    /// What the Plugins page shows.
    pub fn page(&self) -> PluginsPage {
        let stored = self.settings.load();
        let allowed = stored.plugins.allowed;
        let loaded = self.plugins.read().clone();
        let mut plugins: Vec<PluginRow> = loaded
            .iter()
            .map(|plugin| {
                let manifest = &plugin.manifest;
                let stopped = match &*plugin.run.lock() {
                    Run::Stopped(why) => Some(why.clone()),
                    Run::Idle | Run::Started(_) => None,
                };
                let update = self.update_for(plugin).map(|(_, update)| update);
                let attention = if !allowed {
                    Some(tr("Allow plugins to use it on this device"))
                } else if let Some(why) = &stopped {
                    Some(tr_with("Stopped: {why}", &[("why", why)]))
                } else if update
                    .as_ref()
                    .is_some_and(|update| !update.asks.is_empty())
                {
                    Some(tr("Its update asks for more access"))
                } else {
                    None
                };
                PluginRow {
                    id: manifest.id.to_string(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    summary: plugin.words(&manifest.summary),
                    description: plugin.words(&manifest.description),
                    homepage: manifest.homepage.clone(),
                    repository: manifest.repository.clone(),
                    from: from_line(Some(manifest), &plugin.source),
                    tag: source_tag(&plugin.source),
                    tags: tags_of(&manifest.tags),
                    notice: self.notice(plugin),
                    submits: self.from_folder(&plugin.source),
                    on: plugin.switched_on(),
                    allowed,
                    here: true,
                    stopped,
                    update,
                    adds: adds_lines(manifest),
                    access: manifest.access_lines(),
                    account: plugin.account(),
                    settings: plugin.form(),
                    attention,
                }
            })
            .collect();
        // Installed on a paired device, and not fetched here yet.
        for (id, source) in &stored.plugins.installed {
            if loaded.iter().any(|plugin| plugin.id() == id) {
                continue;
            }
            let offer = self.offered.lock().get(source).and_then(|read| {
                read.as_ref()
                    .ok()?
                    .offers
                    .iter()
                    .find(|offer| offer.manifest.id.as_str() == id)
                    .cloned()
            });
            let manifest = offer.as_ref().map(|offer| &offer.manifest);
            plugins.push(PluginRow {
                id: id.clone(),
                name: manifest.map_or_else(|| id.clone(), |manifest| manifest.name.clone()),
                version: manifest.map_or_else(String::new, |manifest| manifest.version.clone()),
                summary: manifest.map_or_else(String::new, |manifest| manifest.summary.clone()),
                description: manifest
                    .map_or_else(String::new, |manifest| manifest.description.clone()),
                homepage: manifest.and_then(|manifest| manifest.homepage.clone()),
                repository: manifest.and_then(|manifest| manifest.repository.clone()),
                from: from_line(manifest, source),
                tag: source_tag(source),
                tags: manifest
                    .map(|manifest| tags_of(&manifest.tags))
                    .unwrap_or_default(),
                notice: None,
                submits: false,
                on: stored.plugins.on.get(id).copied().unwrap_or(true),
                allowed,
                here: false,
                stopped: None,
                update: None,
                adds: manifest.map(adds_lines).unwrap_or_default(),
                access: manifest.map_or_else(
                    || vec![tr("Not known until its source is read")],
                    Manifest::access_lines,
                ),
                account: None,
                settings: Vec::new(),
                attention: Some(if allowed {
                    tr("Not on this device yet")
                } else {
                    tr("Allow plugins to use it on this device")
                }),
            });
        }
        plugins
            .sort_by_cached_key(|row| (!row.on, row.attention.is_none(), row.name.to_lowercase()));
        let offered = self.offered_rows();
        let failures = self.offered.lock();
        let sources = stored
            .plugins
            .sources()
            .into_iter()
            .map(|(id, on)| PluginSourceRow {
                name: source_name(&id),
                subtitle: (id != REPOSITORY).then(|| tr("Added by you")),
                on,
                added: id != REPOSITORY,
                failure: failures
                    .get(&id)
                    .and_then(|offers| offers.as_ref().err().cloned())
                    .filter(|_| on),
                id,
            })
            .collect();
        let mut tags: Vec<PluginTag> = Vec::new();
        for tag in (plugins.iter().flat_map(|row| &row.tags))
            .chain(offered.iter().flat_map(|row| &row.tags))
        {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        tags.sort_by_cached_key(|tag| plugins::tag_order(&tag.id));
        PluginsPage {
            allowed,
            waiting: plugins.iter().filter(|row| !row.allowed).count() as u32,
            update_automatically: stored.plugins.update_automatically,
            sources,
            plugins,
            offered,
            tags,
        }
    }

    /// What the sources that are on offer, as they were last read, of plugins not installed
    /// here, by name. An id installed from one source is that plugin; others' offers of it are
    /// left out.
    fn offered_rows(&self) -> Vec<PluginOfferRow> {
        let stored = self.settings.load();
        let loaded = self.plugins.read().clone();
        let offered = self.offered.lock();
        let installed = |id: &str| loaded.iter().any(|plugin| plugin.id() == id);
        let mut rows: Vec<PluginOfferRow> = Vec::new();
        for (source, on) in stored.plugins.sources() {
            let Some(Ok(read)) = offered.get(&source).filter(|_| on) else {
                continue;
            };
            for offer in (read.offers.iter()).filter(|offer| !installed(offer.manifest.id.as_str()))
            {
                let manifest = &offer.manifest;
                rows.push(PluginOfferRow {
                    from: from_line(Some(manifest), &source),
                    tag: source_tag(&source),
                    tags: tags_of(&manifest.tags),
                    needs: None,
                    id: manifest.id.to_string(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    summary: manifest.summary.clone(),
                    description: manifest.description.clone(),
                    homepage: manifest.homepage.clone(),
                    repository: manifest.repository.clone(),
                    adds: adds_lines(manifest),
                    access: manifest.access_lines(),
                    source: source.clone(),
                });
            }
            for glance in (read.newer.iter()).filter(|glance| !installed(glance.id.as_str())) {
                rows.push(PluginOfferRow {
                    from: from_words(glance.author.as_deref(), &source),
                    tag: source_tag(&source),
                    tags: tags_of(&glance.tags),
                    needs: Some(tr("Needs a newer Rufin")),
                    id: glance.id.to_string(),
                    name: glance.name.clone(),
                    version: glance.version.clone(),
                    summary: glance.summary.clone(),
                    description: glance.description.clone(),
                    homepage: glance.homepage.clone(),
                    repository: glance.repository.clone(),
                    adds: Vec::new(),
                    access: Vec::new(),
                    source: source.clone(),
                });
            }
        }
        rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.source.clone()));
        rows
    }

    /// The sites plugins that are on link albums, artists and tracks to.
    pub(crate) fn sites(&self) -> Vec<crate::detail_links::Site> {
        self.plugins
            .read()
            .iter()
            .filter(|plugin| plugin.on())
            .flat_map(|plugin| {
                plugin
                    .manifest
                    .links
                    .iter()
                    .map(|link| crate::detail_links::Site {
                        title: tr_with("Open on {site}", &[("site", &link.site)]),
                        icon_name: "rufin-external-link-symbolic".to_owned(),
                        pages: link
                            .on
                            .iter()
                            .map(|kind| (*kind, link.url.clone()))
                            .collect(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The actions the plugins that are on add to the menu of a row of this kind.
    pub(crate) fn row_actions(&self, kind: plugins::RowKind) -> Vec<crate::menu::PluginAction> {
        self.plugins
            .read()
            .iter()
            .filter(|plugin| plugin.on())
            .flat_map(|plugin| {
                plugin
                    .manifest
                    .actions
                    .iter()
                    .filter(move |action| action.on.contains(&kind))
                    .map(|action| crate::menu::PluginAction {
                        plugin: plugin.id().to_owned(),
                        function: action.function.clone(),
                        title: plugin.words(&action.title),
                    })
            })
            .collect()
    }

    /// Runs an action a plugin added to a row's menu, on that row. What it answers is for the
    /// client it was chosen on.
    pub async fn act(
        &self,
        plugin: &str,
        function: &str,
        mut row: serde_json::Value,
    ) -> Result<PluginAnswer, String> {
        let plugin = self.plugin(plugin)?;
        let declared = plugin
            .manifest
            .actions
            .iter()
            .any(|action| action.function == function);
        if !declared || !plugin.on() {
            return Err(tr("This plugin has no such action"));
        }
        if let Some(own) = self.service_id(plugin.id(), &row) {
            row["service_id"] = serde_json::json!(own);
        }
        Ok(PluginAnswer::of(plugin.call(function, &row).await?))
    }

    /// The id the plugin's own music service gave the row, when the row is one of its.
    fn service_id(&self, plugin: &str, row: &serde_json::Value) -> Option<String> {
        let (source, _, object) = library::source_entity_parts(row["id"].as_str()?)?;
        let configuration = self.library.get()?.upgrade()?.configuration(&source)?;
        let own = configuration.source_kind() == Some(library::SourceKind::Service)
            && configuration.plugin().as_deref() == Some(plugin);
        own.then(|| Some(sources::service_item(&object)?.1.to_owned()))
            .flatten()
    }

    /// Tells every plugin that is on and listens at `place` what happened. Nothing waits for
    /// them: they are told on Rufin's runtime, and what one answers is not used.
    fn tell(&self, place: Place, what: serde_json::Value) {
        let Some(runtime) = self.runtime.get() else {
            return;
        };
        for plugin in self.adding(place) {
            let what = what.clone();
            runtime.spawn(async move {
                // A failure is in the log, where `call` writes it.
                let _ = plugin
                    .call::<_, serde_json::Value>(place.function(), &what)
                    .await;
            });
        }
    }

    /// Starts a stopped plugin again.
    pub fn restart(&self, id: &str) -> Result<(), String> {
        self.plugin(id)?.reset();
        self.changed();
        Ok(())
    }

    /// Switches a plugin on or off. One switched off stops running. A provider it adds joins
    /// its provider order when the plugin is switched on, unless it has a place there already,
    /// and one that searches brings the Plugins section into Search.
    pub fn set_on(&self, id: &str, on: bool) -> Result<(), String> {
        let plugin = self.plugin(id)?;
        let lyrics = on && plugin.manifest.adds.contains(&Place::Lyrics);
        let searches = on && plugin.manifest.adds.contains(&Place::Search);
        let covers = on && plugin.manifest.adds.contains(&Place::Covers);
        let portraits = on && plugin.manifest.adds.contains(&Place::ArtistImages);
        self.settings.edit(|stored| {
            stored.plugins.on.insert(id.to_owned(), on);
            let order = &mut stored.ui.lyrics.preferences.external_lyrics_providers;
            if lyrics && !order.iter().any(|provider| provider == id) {
                order.push(id.to_owned());
            }
            // A plugin's covers and artist images are asked after the ones there are.
            let application = &mut stored.ui.application;
            for (adds, order) in [
                (covers, &mut application.cover_providers),
                (portraits, &mut application.artist_image_providers),
            ] {
                if adds && !order.iter().any(|provider| provider == id) {
                    order.push(id.to_owned());
                }
            }
            // Search shows what it finds, after the sections it shows already.
            let sections = &mut stored.ui.application.search_sections;
            if searches && !sections.contains(&library::SearchSection::Plugins) {
                sections.push(library::SearchSection::Plugins);
            }
            Ok(())
        })?;
        plugin.reset();
        self.changed();
        Ok(())
    }

    /// Allows plugins on this device, or stops allowing them: they stop running.
    pub fn set_allowed(self: &Arc<Self>, allowed: bool) -> Result<(), String> {
        self.settings.edit(|stored| {
            stored.plugins.allowed = allowed;
            Ok(())
        })?;
        for plugin in self.plugins.read().iter() {
            plugin.reset();
        }
        self.changed();
        if allowed {
            self.fetch_missing();
        }
        Ok(())
    }

    /// Reads the sources now when a plugin a paired device installed is not on this one.
    fn fetch_missing(self: &Arc<Self>) {
        let stored = self.settings.load();
        let missing = stored
            .plugins
            .installed
            .keys()
            .any(|id| self.plugin(id).is_err());
        if missing
            && stored.plugins.allowed
            && let Some(runtime) = self.runtime.get()
        {
            let owner = Arc::clone(self);
            runtime.spawn(async move {
                if let Err(error) = owner.refresh().await {
                    info!(%error, "the plugin sources were not read");
                }
            });
        }
    }

    pub fn set_update_automatically(&self, on: bool) -> Result<(), String> {
        self.settings.edit(|stored| {
            stored.plugins.update_automatically = on;
            Ok(())
        })?;
        self.changed();
        Ok(())
    }

    /// Whether a source may be used: plugins are allowed here.
    fn require_allowed(&self) -> Result<(), String> {
        if self.settings.load().plugins.allowed {
            Ok(())
        } else {
            Err(tr("Plugins are not allowed on this device"))
        }
    }

    /// Switches a source on or off. One that is off offers nothing and updates nothing; what
    /// was installed from it stays.
    pub fn set_source_on(&self, source: &str, on: bool) -> Result<(), String> {
        self.settings.edit(|stored| {
            match source {
                address => {
                    stored
                        .plugins
                        .sources
                        .iter_mut()
                        .find(|added| added.address == address)
                        .ok_or_else(|| tr("There is no such source"))?
                        .on = on;
                }
            }
            Ok(())
        })?;
        self.changed();
        Ok(())
    }

    /// Adds a source by the address of its catalog, or by the path of a folder of plugins on
    /// this device. It is read first: one that does not read is not added.
    pub async fn add_source(&self, address: &str) -> Result<(), String> {
        let address = address.trim();
        if address.is_empty() || address == REPOSITORY {
            return Err(tr("Enter the address of a plugin source"));
        }
        self.require_allowed()?;
        if let Some(reason) = self.settings.load().ui.blocked_online() {
            return Err(reason);
        }
        let offers = store::offers(&store::client()?, address).await?;
        self.settings.edit(|stored| {
            if stored
                .plugins
                .sources
                .iter()
                .any(|added| added.address == address)
            {
                return Err(tr("This source is added already"));
            }
            stored.plugins.sources.push(AddedSource {
                address: address.to_owned(),
                on: true,
            });
            Ok(())
        })?;
        self.offered.lock().insert(address.to_owned(), Ok(offers));
        self.changed();
        Ok(())
    }

    /// Removes a source the person added. What was installed from it stays.
    pub fn remove_source(&self, address: &str) -> Result<(), String> {
        self.settings.edit(|stored| {
            stored
                .plugins
                .sources
                .retain(|added| added.address != address);
            Ok(())
        })?;
        self.offered.lock().remove(address);
        self.changed();
        Ok(())
    }

    /// Reads the sources that are on, so the Plugins page lists what they offer also while
    /// plugins are not allowed here. Once they are, it then fetches what a paired device
    /// installed and this one lacks, and updates what the person keeps current automatically.
    /// Returns once all of it is done; a source that does not read says so in its row.
    pub async fn refresh(&self) -> Result<(), String> {
        let stored = self.settings.load();
        if let Some(reason) = stored.ui.blocked_online() {
            return Err(reason);
        }
        let _changing = self.changing.lock().await;
        let client = store::client()?;
        let sources: Vec<String> = stored
            .plugins
            .sources()
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(source, _)| source)
            .collect();
        let read =
            join_all((sources.iter()).map(|source| store::offers(&client, self.address(source))))
                .await;
        {
            // A source added or switched off while these were read keeps what it has: only the
            // sources read here are replaced, and one no longer on is dropped.
            let on: Vec<String> = (self.settings.load().plugins.sources().into_iter())
                .filter(|(_, on)| *on)
                .map(|(source, _)| source)
                .collect();
            let mut offered = self.offered.lock();
            offered.retain(|source, _| on.contains(source) && !sources.contains(source));
            for (source, offers) in sources.into_iter().zip(read) {
                if let Err(error) = &offers {
                    info!(source=%source_name(&source), %error, "a plugin source was not read");
                }
                offered.insert(source, offers);
            }
        }
        // Nothing is fetched until plugins are allowed here.
        if !stored.plugins.allowed {
            self.changed();
            return Ok(());
        }
        // What a paired device installed.
        for (id, source) in &stored.plugins.installed {
            if self.plugin(id).is_ok() {
                continue;
            }
            let offer = self.offer(source, id);
            if let Ok(offer) = offer
                && let Err(error) = self.put(&client, source, &offer).await
            {
                warn!(plugin=%id, %error, "a plugin installed on a paired device was not fetched");
            }
        }
        self.keep_current(&client, stored.plugins.update_automatically, None)
            .await;
        self.changed();
        Ok(())
    }

    /// Puts in place the newer versions no one needs to accept: a folder's plugin whenever its
    /// files changed, as whoever edits that folder is the person, and when `automatically`,
    /// any other update that asks for nothing more. `from` keeps it to one source's plugins.
    async fn keep_current(
        &self,
        client: &reqwest::Client,
        automatically: bool,
        from: Option<&str>,
    ) {
        let loaded = self.plugins.read().clone();
        for plugin in loaded {
            if from.is_some_and(|source| source != plugin.source) {
                continue;
            }
            let Some((offer, update)) = self.update_for(&plugin) else {
                continue;
            };
            if !self.from_folder(&plugin.source) && !(automatically && update.asks.is_empty()) {
                continue;
            }
            match self.put(client, &plugin.source, &offer).await {
                Ok(()) => {
                    info!(plugin=%plugin.manifest.id, version=%update.version, "updated a plugin")
                }
                Err(error) => warn!(plugin=%plugin.manifest.id, %error, "a plugin was not updated"),
            }
        }
    }

    /// Where the catalog of `source` is read from.
    fn address<'a>(&'a self, source: &'a str) -> &'a str {
        if source == REPOSITORY {
            &self.repository
        } else {
            source
        }
    }

    /// What `source` offers under `id`, as it was last read.
    fn offer(&self, source: &str, id: &str) -> Result<Offer, String> {
        self.offered
            .lock()
            .get(source)
            .and_then(|read| read.as_ref().ok())
            .and_then(|read| (read.offers.iter()).find(|offer| offer.manifest.id.as_str() == id))
            .cloned()
            .ok_or_else(|| tr("Its source does not offer this plugin"))
    }

    /// Fetches an offered plugin and puts it in place of the one of its id, if there is one.
    async fn put(
        &self,
        client: &reqwest::Client,
        source: &str,
        offer: &Offer,
    ) -> Result<(), String> {
        let files = store::fetch(client, offer).await?;
        let folder = self.folder.join(offer.manifest.id.as_str());
        let written = folder.clone();
        tokio::task::spawn_blocking(move || store::write(&written, &files))
            .await
            .map_err(crate::string_error)??;
        let (manifest, files, script) = installed(&folder)?;
        let plugin = Plugin::new(
            manifest,
            source.to_owned(),
            files,
            script,
            self.settings.clone(),
            Arc::clone(&self.secrets),
            self.revision.clone(),
            &self.kept,
            Arc::clone(&self.library),
            Arc::clone(&self.playback),
            Arc::clone(&self.runtime),
            self.notices.clone(),
        );
        let mut plugins = self.plugins.write();
        match plugins
            .iter()
            .position(|loaded| loaded.manifest.id == plugin.manifest.id)
        {
            Some(index) => {
                plugins[index].reset();
                plugins[index] = plugin;
            }
            None => plugins.push(plugin),
        }
        Ok(())
    }

    /// Installs a plugin a source offers, and switches it on.
    pub async fn install(&self, source: &str, id: &str) -> Result<(), String> {
        self.require_allowed()?;
        let _changing = self.changing.lock().await;
        let offer = self.offer(source, id)?;
        // An id is one plugin: one of the same id from another source is not replaced by it.
        if let Ok(installed) = self.plugin(id)
            && installed.source != source
        {
            return Err(tr_with(
                "{name} is installed from {source} already. Remove it first.",
                &[
                    ("name", &installed.manifest.name),
                    ("source", &source_name(&installed.source)),
                ],
            ));
        }
        self.put(&store::client()?, source, &offer).await?;
        self.settings.edit(|stored| {
            stored
                .plugins
                .installed
                .insert(id.to_owned(), source.to_owned());
            Ok(())
        })?;
        self.set_on(id, true)
    }

    /// What Submit shows for a plugin installed from a folder source: the page of Rufin's plugin
    /// repository that lists it at the commit its folder has checked out, or updates its entry to
    /// that commit when it is listed already, or what keeps it from being listed.
    pub fn submission(&self, id: &str) -> Result<PluginSubmission, String> {
        let plugin = self.plugin(id)?;
        let manifest = &plugin.manifest;
        let folder = Some(&plugin.source)
            .filter(|source| self.from_folder(source))
            .and_then(|source| store::plugin_folder(Path::new(self.address(source)), id))
            .ok_or_else(|| tr("Only a plugin from a folder source is submitted"))?;
        let heading = tr_with("Submit {name}", &[("name", &manifest.name)]);
        let mut problems = manifest.listing_problems();
        if !holds_license(&folder) {
            problems.push(tr("its folder holds no license file"));
        }
        if let Some(listed) = self.listed_elsewhere(manifest) {
            problems.push(tr_with(
                "the id {id} is listed already, from {repository}",
                &[("id", manifest.id.as_str()), ("repository", &listed)],
            ));
        }
        if !problems.is_empty() {
            let mut paragraphs = vec![tr("Rufin's plugin repository cannot list it yet:")];
            paragraphs.extend(problems);
            return Ok(PluginSubmission {
                heading,
                paragraphs,
                entry: None,
                link: None,
            });
        }
        let commit = store::checked_out(&folder)?;
        let repository =
            (manifest.repository.as_deref().unwrap_or_default()).trim_end_matches(".git");
        let entry = format!("repository = \"{repository}\"\ncommit = \"{commit}\"\n");
        let listed = self
            .offered
            .lock()
            .get(REPOSITORY)
            .and_then(|read| read.as_ref().ok().map(|read| read.lists(id)))
            .unwrap_or(false);
        let short: String = commit.chars().take(12).collect();
        let pushed = tr(
            "Commit and push your changes first: the entry names the commit its folder has checked out.",
        );
        let query =
            |text: &str| url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
        Ok(if listed {
            PluginSubmission {
                heading,
                paragraphs: vec![
                    tr("Ready to submit."),
                    tr_with(
                        "Its entry opens to be edited: put this in it, for commit {commit}, then press Propose changes and Create pull request.",
                        &[("commit", &short)],
                    ),
                    pushed,
                ],
                link: Some(format!("{REPOSITORY_ENTRIES}/edit/main/plugins/{id}.toml")),
                entry: Some(entry),
            }
        } else {
            PluginSubmission {
                heading,
                paragraphs: vec![
                    tr("Ready to submit."),
                    tr_with(
                        "Rufin's plugin repository opens with an entry for it at commit {commit}: press Propose new file, then Create pull request.",
                        &[("commit", &short)],
                    ),
                    pushed,
                ],
                link: Some(format!(
                    "{REPOSITORY_ENTRIES}/new/main?filename={}&value={}",
                    query(&format!("plugins/{id}.toml")),
                    query(&entry)
                )),
                entry: None,
            }
        })
    }

    /// The repository Rufin's plugin repository lists a plugin of the same id from, as it was
    /// last read, when that is another repository than the one `manifest` names.
    fn listed_elsewhere(&self, manifest: &Manifest) -> Option<String> {
        let plain = |repository: &str| {
            repository
                .trim_end_matches('/')
                .trim_end_matches(".git")
                .to_lowercase()
        };
        let own = plain(manifest.repository.as_deref().unwrap_or_default());
        let offered = self.offered.lock();
        let read = offered.get(REPOSITORY)?.as_ref().ok()?;
        let listed = (read.offers.iter())
            .filter(|offer| offer.manifest.id == manifest.id)
            .map(|offer| offer.manifest.repository.clone())
            .chain(
                (read.newer.iter())
                    .filter(|glance| glance.id == manifest.id)
                    .map(|glance| glance.repository.clone()),
            )
            .next()?
            .unwrap_or_default();
        (plain(&listed) != own).then_some(listed)
    }

    /// Replaces a plugin with the newer version its source offers.
    pub async fn update(&self, id: &str) -> Result<(), String> {
        let _changing = self.changing.lock().await;
        let plugin = self.plugin(id)?;
        let (offer, _) = self
            .update_for(&plugin)
            .ok_or_else(|| tr("Its source offers nothing newer"))?;
        self.put(&store::client()?, &plugin.source, &offer).await?;
        self.changed();
        Ok(())
    }

    /// Takes what a paired device shares of plugins. A plugin removed there is removed here,
    /// and one installed there is fetched here once the sources are read, which starts now.
    pub(crate) fn receive(self: &Arc<Self>, shared: SharedPlugins) -> Result<(), String> {
        let stored = self.settings.load();
        if stored.plugins.shared(self.secrets.as_ref())? == shared {
            return Ok(());
        }
        // A secret that is the same here keeps the seal it has.
        let typed: BTreeMap<String, BTreeMap<String, String>> = shared
            .secret
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(crate::string_error)?
            .unwrap_or_default();
        let sealed = if stored.plugins.typed_secrets(self.secrets.as_ref())? == typed {
            stored.plugins.secrets.clone()
        } else {
            let mut sealed = BTreeMap::new();
            for (plugin, fields) in &typed {
                let mut credentials = BTreeMap::new();
                for (key, secret) in fields {
                    credentials.insert(
                        key.clone(),
                        crate::settings::seal_credential(self.secrets.as_ref(), secret)?,
                    );
                }
                sealed.insert(plugin.clone(), credentials);
            }
            sealed
        };
        let installed = shared.installed.clone();
        self.settings.edit(|stored| {
            stored.plugins.on = shared.on;
            stored.plugins.installed = shared.installed;
            stored.plugins.sources = shared.sources;
            stored.plugins.values = shared.values;
            stored.plugins.secrets = sealed;
            Ok(())
        })?;
        let mut gone = Vec::new();
        self.plugins.write().retain(|plugin| {
            // One put in the folder by hand came from no source, and stays.
            let stays = plugin.source.is_empty() || installed.contains_key(plugin.id());
            if !stays {
                plugin.reset();
                gone.push(self.folder.join(plugin.id()));
            }
            stays
        });
        for folder in gone {
            if let Err(error) = std::fs::remove_dir_all(&folder) {
                warn!(folder=%folder.display(), %error, "a removed plugin's files stay");
            }
        }
        // What a plugin was set to may have changed: each starts again with what it has now.
        for plugin in self.plugins.read().iter() {
            plugin.reset();
        }
        self.fetch_missing();
        self.changed();
        Ok(())
    }

    /// Removes an installed plugin: its files, its switch and its place among the installed.
    pub async fn remove(&self, id: &str) -> Result<(), String> {
        let _changing = self.changing.lock().await;
        if let Ok(plugin) = self.plugin(id) {
            plugin.reset();
            plugin.storage.clear();
            let _ = std::fs::remove_dir_all(&plugin.work);
            self.plugins.write().retain(|loaded| loaded.id() != id);
            let folder = self.folder.join(id);
            tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&folder) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            })
            .await
            .map_err(crate::string_error)?
            .map_err(crate::string_error)?;
        }
        self.settings.edit(|stored| {
            stored.plugins.installed.remove(id);
            stored.plugins.on.remove(id);
            stored.plugins.values.remove(id);
            stored.plugins.secrets.remove(id);
            Ok(())
        })?;
        self.changed();
        Ok(())
    }
}

/// Whether a plugin's folder holds its license, as Rufin's plugin repository asks: a file named
/// LICENSE, LICENCE or COPYING, with or without an ending, or a LICENSES folder.
fn holds_license(folder: &Path) -> bool {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let path = entry.path();
            (path.is_dir() && name == "licenses")
                || (path.is_file()
                    && ["license", "licence", "copying"].iter().any(|stem| {
                        name.strip_prefix(stem)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
                    }))
        })
}

/// The folders of installed plugins under `folder`, each named by its plugin's id.
fn installed_folders(folder: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
        })
        .collect();
    folders.sort();
    folders
}

/// An installed plugin, which must sit in the folder its id names.
fn installed(folder: &Path) -> Result<(Manifest, Vec<ListedFile>, Script), String> {
    let text = |name: &str| {
        std::fs::read_to_string(folder.join(name)).map_err(|error| format!("{name}: {error}"))
    };
    let manifest = Manifest::parse(&text("plugin.toml")?).map_err(|error| error.to_string())?;
    if !folder.ends_with(manifest.id.as_str()) {
        return Err(format!("it holds the plugin {}", manifest.id));
    }
    let mut files = Vec::new();
    store::list_files(folder, folder, &mut files)?;
    // Its other script files, by the name `require` takes: the path without `.luau`.
    let others = (files.iter())
        .filter_map(|file| file.name.strip_suffix(".luau"))
        .filter(|name| *name != "main")
        .map(|name| Ok((name.to_owned(), text(&format!("{name}.luau"))?)))
        .collect::<Result<_, String>>()?;
    // A file that does not read is one language less, not a plugin less.
    let words = (files.iter())
        .filter_map(|file| {
            let language = file.name.strip_prefix("locales/")?.strip_suffix(".json")?;
            let words = serde_json::from_str(&text(&file.name).ok()?).ok()?;
            Some((language.replace('_', "-").to_lowercase(), words))
        })
        .collect();
    let main = text("main.luau")?;
    Ok((
        manifest,
        files,
        Script {
            main,
            others,
            words,
        },
    ))
}

/// A plugin's script: the file Rufin runs, and the ones that file loads; with the plugin's own
/// words in other languages.
struct Script {
    main: String,
    others: Vec<(String, String)>,
    /// By language, as its `locales/<language>.json` files give them: the English text as the
    /// manifest or the script writes it, and what it reads as there.
    words: BTreeMap<String, BTreeMap<String, String>>,
}

/// Plugins hear what plays and what was listened to as every listener does.
impl crate::playback::PlayListener for PluginOwner {
    /// Tells plugins what plays now; no track when nothing does.
    fn now_playing(&self, track: Option<&library::TrackMetadata>) {
        let playing = track.map(|track| tables::track(None, track));
        self.tell(
            Place::NowPlaying,
            playing.unwrap_or(serde_json::Value::Null),
        );
    }

    /// Tells plugins of a listen Rufin recorded.
    fn listened(&self, listen: &library::ListenWrite) {
        self.tell(
            Place::Listens,
            serde_json::json!({
                "title": listen.title,
                "artist": listen.artist,
                "album": listen.album,
                "duration": listen.duration_millis as f64 / 1000.0,
                "track_number": listen.track_number,
                "year": listen.year,
                "started_at": listen.started_at,
                "listened": listen.listened_millis as f64 / 1000.0,
                "skipped": listen.skipped,
                "musicbrainz_recording_id": listen.musicbrainz_recording_id,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets() -> Arc<SwitchableSecretStore> {
        Arc::new(SwitchableSecretStore::new(Arc::new(
            secrets::MemorySecretStore::new(),
        )))
    }

    fn owner(directory: &Path) -> Arc<PluginOwner> {
        // Rufin's plugin repository is a folder here, so that nothing is asked of the network.
        let repository = directory.join("repository");
        std::fs::create_dir_all(&repository).unwrap();
        PluginOwner::new(
            SettingsFile::memory_at(directory.to_owned()),
            secrets(),
            &directory.join("plugins"),
            &repository.to_string_lossy(),
        )
    }

    /// A folder of plugins as a source, as whoever writes one uses it.
    fn source(directory: &Path, version: &str, sites: &str) -> String {
        let folder = directory.join("source/words");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            format!(
                "id = \"words\"\nname = \"Words\"\nversion = \"{version}\"\nlevel = 1\n\n\
                 [[adds]]\nplace = \"lyrics\"\n\n[access]\ninternet = [{sites}]\n"
            ),
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            "return { lyrics_search = function() return {} end }",
        )
        .unwrap();
        directory.join("source").to_string_lossy().into_owned()
    }

    /// What `rufin.d.luau`, the definitions plugin authors' editors read, declares: group and
    /// name of each call in its `declare rufin` block.
    fn declared() -> Vec<(String, String)> {
        // Read by lines, which a checkout may end with CRLF.
        let mut lines = include_str!("../../../../rufin.d.luau").lines();
        assert!(
            lines.any(|line| line == "declare rufin: {"),
            "rufin.d.luau declares rufin"
        );
        let mut group = "";
        let mut declared = Vec::new();
        for line in lines.take_while(|line| *line != "}") {
            let name = |indent: &str| {
                let rest = line.strip_prefix(indent)?;
                let name = rest.split(':').next()?;
                (!rest.starts_with(' ') && !rest.starts_with("--")).then_some(name)
            };
            if let Some(name) = name("    ") {
                group = name;
            } else if let Some(name) = name("        ") {
                declared.push((group.to_owned(), name.to_owned()));
            }
        }
        declared
    }

    #[tokio::test]
    async fn submit_says_what_keeps_a_plugin_from_being_listed() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        // Rufin's plugin repository lists `words` from someone else's repository.
        let listed = directory.path().join("repository/words");
        std::fs::create_dir_all(&listed).unwrap();
        std::fs::write(
            listed.join("plugin.toml"),
            "id = \"words\"\nname = \"Words\"\nversion = \"1.0.0\"\nlevel = 1\n\
             repository = \"https://example.org/someone/rufin-plugin-words\"\n",
        )
        .unwrap();
        std::fs::write(listed.join("main.luau"), "return {}").unwrap();
        let address = source(directory.path(), "1.0.0", "");
        let folder = directory.path().join("source/words");
        let manifest = std::fs::read_to_string(folder.join("plugin.toml")).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            manifest.replace(
                "level = 1\n",
                "level = 1\nauthor = \"me\"\nlicense = \"MIT\"\n\
                 repository = \"https://example.org/me/rufin-plugin-words\"\n",
            ),
        )
        .unwrap();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.refresh().await.unwrap();
        owner.install(&address, "words").await.unwrap();

        let problems = owner.submission("words").unwrap();
        assert!(problems.link.is_none());
        let said = problems.paragraphs.join("\n");
        assert!(said.contains("no license file"), "{said}");
        assert!(said.contains("someone/rufin-plugin-words"), "{said}");
    }

    #[tokio::test]
    async fn every_call_a_plugin_has_is_declared_for_its_authors() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let address = source(directory.path(), "1.0.0", "");
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "words").await.unwrap();
        let calls = owner.plugin("words").unwrap().calls().unwrap();
        let declared = declared();
        let missing: Vec<String> = (calls.names())
            .filter(|(group, name)| !declared.contains(&((*group).to_owned(), (*name).to_owned())))
            .map(|(group, name)| format!("{group}.{name}"))
            .collect();
        assert!(missing.is_empty(), "rufin.d.luau lacks {missing:?}");
    }

    #[tokio::test]
    async fn a_plugin_is_installed_updated_and_removed_from_its_source() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let address = source(directory.path(), "1.0.0", "\"example.org\"");

        // No source is used until plugins are allowed here.
        assert!(owner.add_source(&address).await.is_err());
        owner.set_allowed(true).unwrap();
        owner.set_update_automatically(true).unwrap();
        owner.add_source(&address).await.unwrap();
        assert_eq!(owner.page().offered.len(), 1);

        owner.install(&address, "words").await.unwrap();
        // Installed, it is listed as installed and no longer as offered.
        assert!(owner.page().offered.is_empty());
        let row = |owner: &PluginOwner| {
            owner
                .page()
                .plugins
                .into_iter()
                .find(|row| row.id == "words")
        };
        let installed = row(&owner).unwrap();
        assert!(installed.on && installed.here);
        assert_eq!(installed.version, "1.0.0");
        assert!(directory.path().join("plugins/words/main.luau").is_file());
        // Its provider joined the order.
        assert!(
            owner
                .lyrics_provider_rows()
                .iter()
                .any(|row| row.id == "words")
        );

        // A newer version that reaches no more is taken when the sources are read.
        source(directory.path(), "1.1.0", "\"example.org\"");
        owner.refresh().await.unwrap();
        assert_eq!(row(&owner).unwrap().version, "1.1.0");

        // A folder's plugin follows its folder, even when it asks for more: whoever edits the
        // folder is the person.
        source(
            directory.path(),
            "1.2.0",
            "\"example.org\", \"example.com\"",
        );
        owner.refresh().await.unwrap();
        let followed = row(&owner).unwrap();
        assert_eq!(followed.version, "1.2.0");
        assert!(followed.update.is_none());

        // It is there again after a restart, from the same source.
        let again = PluginOwner::new(
            owner.settings.clone(),
            secrets(),
            &directory.path().join("plugins"),
            &owner.repository,
        );
        assert_eq!(row(&again).unwrap().version, "1.2.0");

        owner.remove("words").await.unwrap();
        assert!(row(&owner).is_none());
        assert!(!directory.path().join("plugins/words").exists());
    }

    /// A folder source's plugin follows its files as they change, also after the folder was
    /// removed and made again, as a checkout of another branch does.
    #[tokio::test]
    async fn a_folder_plugin_follows_its_folder_when_it_is_made_again() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        let address = source(directory.path(), "1.0.0", "");
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "words").await.unwrap();
        let reaches = |version: &'static str| {
            let owner = Arc::clone(&owner);
            async move {
                for _ in 0..100 {
                    if (owner.page().plugins.iter())
                        .any(|row| row.id == "words" && row.version == version)
                    {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                false
            }
        };
        std::fs::remove_dir_all(directory.path().join("source")).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        source(directory.path(), "1.1.0", "");
        assert!(reaches("1.1.0").await, "the folder made again was not read");
        source(directory.path(), "1.2.0", "");
        assert!(
            reaches("1.2.0").await,
            "the folder made again is not watched"
        );
    }

    #[tokio::test]
    async fn a_paired_device_gets_what_was_installed_and_loses_what_was_removed() {
        let directory = tempfile::tempdir().unwrap();
        let (here, there) = (
            directory.path().join("here"),
            directory.path().join("there"),
        );
        let address = source(directory.path(), "1.0.0", "\"example.org\"");
        let first = owner(&here);
        first.set_allowed(true).unwrap();
        first.add_source(&address).await.unwrap();
        first.install(&address, "words").await.unwrap();

        let second = owner(&there);
        second.start(&tokio::runtime::Handle::current());
        let row = |owner: &PluginOwner| {
            owner
                .page()
                .plugins
                .into_iter()
                .find(|row| row.id == "words")
        };
        // Until plugins are allowed there, it shows as set and is not fetched.
        let shared = |owner: &PluginOwner| {
            owner
                .settings
                .load()
                .plugins
                .shared(owner.secrets.as_ref())
                .unwrap()
        };
        second.receive(shared(&first)).unwrap();
        let waiting = row(&second).unwrap();
        assert!(waiting.on && !waiting.here && !waiting.allowed);
        second.refresh().await.unwrap();
        assert!(!row(&second).unwrap().here);

        second.set_allowed(true).unwrap();
        second.refresh().await.unwrap();
        let fetched = row(&second).unwrap();
        assert!(fetched.here && fetched.allowed && fetched.attention.is_none());
        assert!(there.join("plugins/words/main.luau").is_file());

        first.remove("words").await.unwrap();
        second.receive(shared(&first)).unwrap();
        assert!(row(&second).is_none());
        assert!(!there.join("plugins/words").exists());
    }

    #[tokio::test]
    async fn a_plugins_settings_are_drawn_set_and_read_by_its_script() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let folder = directory.path().join("source/server");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            r#"
id = "server"
name = "Server"
version = "1.0.0"
level = 1

[[setting]]
key = "address"
kind = "server-address"
label = "Server"
group = "Account"

[[setting]]
key = "token"
kind = "secret"
label = "Token"
group = "Account"

[[setting]]
key = "quality"
kind = "choice"
label = "Quality"
choices = [{ value = "low", label = "Low" }, { value = "high", label = "High" }]

[[setting]]
key = "bitrate"
kind = "number"
label = "Bitrate"
min = 64
max = 320
default = 128
when = { key = "quality", is = "low" }

[[setting]]
key = "check"
kind = "button"
label = "Check"
action = "check"
"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                check = function()
                    return rufin.settings.get("address") .. " " .. tostring(rufin.settings.get("token"))
                        .. " " .. rufin.settings.get("quality") .. " " .. rufin.settings.get("bitrate")
                end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "server").await.unwrap();

        let titles = |owner: &PluginOwner| -> Vec<(String, Vec<String>)> {
            owner
                .form("server")
                .unwrap()
                .into_iter()
                .map(|group| {
                    (
                        group.title,
                        group.fields.into_iter().map(|field| field.key).collect(),
                    )
                })
                .collect()
        };
        assert_eq!(
            titles(&owner),
            [
                (
                    "Account".to_owned(),
                    vec!["address".to_owned(), "token".to_owned()]
                ),
                (
                    String::new(),
                    vec![
                        "quality".to_owned(),
                        "bitrate".to_owned(),
                        "check".to_owned()
                    ]
                ),
            ]
        );
        // It may reach the server the person enters, and says so.
        let row = owner
            .page()
            .plugins
            .into_iter()
            .find(|row| row.id == "server")
            .unwrap();
        assert_eq!(
            row.access,
            ["Internet: the server address you enter".to_owned()]
        );

        let text = |text: &str| PluginValue::Text { text: text.into() };
        owner
            .set_value("server", "address", text("http://192.168.1.20:4533/"))
            .unwrap();
        owner.set_value("server", "token", text("s3cret")).unwrap();
        assert!(
            owner
                .set_value("server", "address", text("not an address"))
                .is_err()
        );
        assert!(
            owner
                .set_value("server", "quality", text("medium"))
                .is_err()
        );
        owner
            .set_value("server", "bitrate", PluginValue::Number { value: 999.0 })
            .unwrap();
        // A number is kept within its range.
        let bitrate = |owner: &PluginOwner| owner.plugin("server").unwrap().value("bitrate");
        assert_eq!(bitrate(&owner), Some(serde_json::json!(320.0)));
        owner
            .set_value("server", "bitrate", PluginValue::Number { value: 999.0 })
            .unwrap();
        assert_eq!(
            owner
                .press("server", "check")
                .await
                .unwrap()
                .notice
                .as_deref(),
            Some("http://192.168.1.20:4533 s3cret low 320")
        );
        // The secret is sealed where it is kept, and a client is told only that it is set.
        let stored = owner.settings.load();
        assert!(!format!("{:?}", stored.plugins).contains("s3cret"));
        let token = owner.form("server").unwrap()[0].fields[1].clone();
        assert_eq!(token.kind, PluginFieldKind::Secret { set: true });
        assert_eq!(
            owner.plugin("server").unwrap().own_servers(),
            ["192.168.1.20".to_owned()]
        );

        // A field that depends on another shows only while that one holds its value.
        owner.set_value("server", "quality", text("high")).unwrap();
        assert_eq!(
            titles(&owner)[1].1,
            ["quality".to_owned(), "check".to_owned()]
        );

        // What the person typed reaches a paired device, the secret sealed there anew.
        let there = self::owner(&directory.path().join("there"));
        there
            .receive(
                owner
                    .settings
                    .load()
                    .plugins
                    .shared(owner.secrets.as_ref())
                    .unwrap(),
            )
            .unwrap();
        let received = there.settings.load();
        assert_eq!(
            received.plugins.values["server"]["address"],
            "http://192.168.1.20:4533"
        );
        assert!(!format!("{:?}", received.plugins).contains("s3cret"));
        assert_eq!(
            received
                .plugins
                .typed_secrets(there.secrets.as_ref())
                .unwrap()["server"]["token"],
            "s3cret"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugin_works_with_files_in_the_folder_the_person_picked() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let folder = directory.path().join("source/keeper");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            r#"
id = "keeper"
name = "Keeper"
version = "1.0.0"
level = 1

[[setting]]
key = "server"
kind = "server-address"
label = "Server"

[[setting]]
key = "music"
kind = "folder"
label = "Folder"

[[setting]]
key = "note"
kind = "file"
label = "Note"

[[setting]]
key = "keep"
kind = "button"
label = "Keep"
action = "keep"

[[setting]]
key = "leave"
kind = "button"
label = "Leave"
action = "leave"

[[setting]]
key = "convert"
kind = "button"
label = "Convert"
action = "convert"
"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"local music = function(path) return { at = "music", path = path } end
            return {
                keep = function()
                    rufin.files.write(music("a/one.bin"), string.char(0, 255, 7))
                    rufin.files.make_folder(music("empty"))
                    -- A picked file is read and written by its setting's key alone.
                    rufin.files.write({ at = "note" }, rufin.files.read({ at = "note" }) .. "!")
                    assert(rufin.files.read({ at = "note" }) == "hello!")
                    assert(not pcall(rufin.files.read, { at = "note", path = "inside" }))
                    local got = rufin.http.fetch({
                        url = rufin.settings.get("server") .. "/song", at = "music", path = "a/song.bin",
                    })
                    local missing = rufin.http.fetch({
                        url = rufin.settings.get("server") .. "/none", at = "music", path = "a/none.bin",
                    })
                    local long = rufin.http.fetch({
                        url = rufin.settings.get("server") .. "/long", at = "music", path = "long.bin", chunk = 2,
                    })
                    assert(long.size == 10 and rufin.files.read(music("long.bin")) == "0123456789")
                    rufin.files.remove(music("long.bin"))
                    local names = {}
                    for _, entry in rufin.files.list(music("a")) do
                        table.insert(names, entry.name .. ":" .. tostring(entry.size))
                    end
                    local top = {}
                    for _, entry in rufin.files.list(music("")) do
                        table.insert(top, entry.name .. ":" .. tostring(entry.folder))
                    end
                    return table.concat(names, " ") .. " | " .. table.concat(top, " ") .. " | "
                        .. table.concat({ string.byte(rufin.files.read(music("a/one.bin")), 1, -1) }, ",")
                        .. " | " .. got.status .. " " .. got.size .. " " .. missing.status .. " " .. missing.size
                end,
                convert = function()
                    local made = rufin.audio.export({
                        file = music("tone.wav"), at = "music", path = "old/tone.mp3",
                        format = "mp3", bitrate = 128, constant = true, sample_rate = 44100,
                    })
                    return tostring(made.size == rufin.files.list(music("old"))[1].size)
                end,
                leave = function()
                    rufin.files.remove(music("a"))
                    return tostring(pcall(rufin.files.read, music("../outside")))
                end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "keeper").await.unwrap();

        // Until a folder is picked the calls say so.
        assert!(
            owner
                .press("keeper", "keep")
                .await
                .unwrap_err()
                .contains("No folder is picked yet")
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = vec![0; 2048];
                let read = stream.read(&mut asked).await.unwrap_or_default();
                let asked = &asked[..read];
                let asked = String::from_utf8_lossy(asked).into_owned();
                // A file of ten bytes, served two at a time to whoever asks for a range.
                if let Some(from) = (asked.starts_with("GET /long "))
                    .then(|| asked.split("ange: bytes=").nth(1))
                    .flatten()
                    .and_then(|range| range.split('-').next()?.parse::<usize>().ok())
                {
                    let part = &b"0123456789"[from..(from + 2).min(10)];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\ncontent-range: bytes {from}-{}/10\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n",
                        from + part.len() - 1,
                        part.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(part).await;
                    continue;
                }
                let answer: &[u8] = if asked.starts_with("GET /song ") {
                    b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nmusic"
                } else {
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 4\r\nconnection: close\r\n\r\nnone"
                };
                let _ = stream.write_all(answer).await;
            }
        });
        let picked = directory.path().join("picked");
        std::fs::create_dir_all(&picked).unwrap();
        let text = |text: &str| PluginValue::Text { text: text.into() };
        owner.set_value("keeper", "server", text(&server)).unwrap();
        owner
            .set_value("keeper", "music", text(&picked.to_string_lossy()))
            .unwrap();
        let note = directory.path().join("note.txt");
        std::fs::write(&note, "hello").unwrap();
        owner
            .set_value("keeper", "note", text(&note.to_string_lossy()))
            .unwrap();
        assert_eq!(
            owner
                .press("keeper", "keep")
                .await
                .unwrap()
                .notice
                .as_deref(),
            Some("one.bin:3 song.bin:5 | a:true empty:true | 0,255,7 | 200 5 404 0")
        );
        assert_eq!(std::fs::read(picked.join("a/song.bin")).unwrap(), b"music");
        // An answer that is no success leaves no file.
        assert!(!picked.join("a/none.bin").exists());

        // Rufin encodes a file of the folder into it: a second of silence as MP3 frames.
        let mut wave = b"RIFF".to_vec();
        let samples = vec![0_u8; 96_000];
        wave.extend(36_u32.wrapping_add(samples.len() as u32).to_le_bytes());
        wave.extend(b"WAVEfmt ");
        for field in [16_u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
            wave.extend(field.to_le_bytes());
        }
        wave.extend(b"data");
        wave.extend((samples.len() as u32).to_le_bytes());
        wave.extend(samples);
        std::fs::write(picked.join("tone.wav"), wave).unwrap();
        assert_eq!(
            owner
                .press("keeper", "convert")
                .await
                .unwrap()
                .notice
                .as_deref(),
            Some("true")
        );
        let encoded = std::fs::read(picked.join("old/tone.mp3")).unwrap();
        assert_eq!((encoded[0], encoded[1] & 0xFE), (0xFF, 0xFA));

        // A path leads only into the folder.
        let left = owner
            .press("keeper", "leave")
            .await
            .unwrap()
            .notice
            .unwrap();
        assert!(left.starts_with("false"), "{left}");
        assert!(!picked.join("a").exists());
        assert!(picked.join("empty").is_dir());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_plugin_finds_joins_a_search_after_it_was_asked() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        let folder = directory.path().join("source/finder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"finder\"\nname = \"Finder\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[adds]]\nplace = \"search\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                search = function(query)
                    return {
                        { title = query .. " one", subtitle = "First", duration = 61.5, mine = 7,
                          actions = { { title = "Say", call = "say" } } },
                        { title = query .. " two" },
                        { subtitle = "no title" },
                    }
                end,
                say = function(row) return row.title .. " " .. row.mine end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "finder").await.unwrap();
        // A plugin that searches brings its section into Search.
        assert!(
            (owner.settings.load().ui.application.search_sections)
                .contains(&library::SearchSection::Plugins)
        );

        // The library's results never wait: the first read has none of the plugin's.
        assert_eq!(owner.found("jazz"), []);
        let mut found = Vec::new();
        for _ in 0..200 {
            found = owner.found("jazz");
            if !found.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let titles: Vec<_> = found.iter().map(|row| row.title.as_str()).collect();
        // A row without a title is no result.
        assert_eq!(titles, ["jazz one", "jazz two"]);
        assert_eq!(found[0].from, "Finder");
        assert_eq!(found[0].duration_millis, Some(61_500));
        // An action runs on the row as the plugin answered it, its own fields included.
        let action = &found[0].actions[0];
        assert_eq!(
            owner
                .run_found(&action.plugin, &action.function, &found[0].row)
                .await
                .unwrap()
                .notice
                .as_deref(),
            Some("jazz one 7")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_has_the_helpers_luau_lacks() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let folder = directory.path().join("source/helped");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"helped\"\nname = \"Helped\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[setting]]\nkey = \"go\"\nkind = \"button\"\nlabel = \"Go\"\naction = \"go\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                go = function()
                    local out = {}
                    local found = rufin.text.find({ pattern = [[(?P<min>\d+):(\d+)]], text = "at 03:27 and 10:01" })
                    table.insert(out, found.match .. " " .. found.groups.min .. " " .. found.groups["2"] .. " " .. found.start)
                    table.insert(out, tostring(#rufin.text.find_all({ pattern = [[\d+:\d+]], text = "at 03:27 and 10:01" })))
                    table.insert(out, rufin.text.replace({ pattern = [[(\w+)@(\w+)]], text = "ada@home", with = "$2 $1" }))
                    table.insert(out, tostring(rufin.text.find({ pattern = "x", text = "abc" })))

                    local packed = rufin.zlib.deflate(string.rep("la", 500))
                    table.insert(out, tostring(#packed < 100) .. " " .. #rufin.zlib.inflate(packed))
                    table.insert(out, rufin.zlib.gunzip(rufin.zlib.gzip("gz")) .. rufin.zlib.inflate({ raw = true }, rufin.zlib.deflate({ raw = true }, "raw")))

                    local feed = rufin.xml.parse('<feed lang="en"><entry id="7">One<b>bold</b></entry><entry id="8"/></feed>')
                    table.insert(out, feed.name .. " " .. feed.attributes.lang .. " " .. #feed.children .. " "
                        .. feed.children[1].attributes.id .. " " .. feed.children[1].text .. " " .. feed.children[1].children[1].text)

                    local lines = rufin.html.select({ html = '<div class="lyrics"><p>One<br>Two</p><p data-x="1">Three</p></div><p>Out</p>', select = "div.lyrics p" })
                    table.insert(out, #lines .. " " .. lines[1].text .. " " .. lines[2].attributes["data-x"] .. " " .. lines[1].html)

                    -- NIST SP 800-38A, CBC-AES128 block one, and the same key in ECB.
                    local key = "K34VFiiu0qar9xWICc9PPA=="
                    local plain = rufin.text.from_base64("a8G+4i5An5bpPX4Rc5MXKg==")
                    local sealed = rufin.aes.encrypt({ key_base64 = key, iv_base64 = "AAECAwQFBgcICQoLDA0ODw==" }, plain)
                    table.insert(out, rufin.text.base64(string.sub(sealed, 1, 16)))
                    table.insert(out, tostring(rufin.aes.decrypt({ key_base64 = key, iv_base64 = "AAECAwQFBgcICQoLDA0ODw==" }, sealed) == plain))
                    local block = rufin.aes.encrypt({ mode = "ecb", key = "0123456789abcdef" }, "sixteen byte msg")
                    table.insert(out, #block .. " " .. rufin.aes.decrypt({ mode = "ecb", key = "0123456789abcdef" }, block))
                    local counted = { mode = "ctr", key_base64 = key, iv_base64 = "8PHy8/T19vf4+fr7/P3+/w==" }
                    local two = rufin.text.from_base64("a8G+4i5An5bpPX4Rc5MXKq4tilceA6ycnrdvrEWvjlE=")
                    local streamed = rufin.aes.encrypt(counted, two)
                    counted.offset = 20
                    table.insert(out, rufin.text.base64(streamed) .. " " .. tostring(rufin.aes.decrypt(counted, string.sub(streamed, 21)) == string.sub(two, 21)))
                    table.insert(out, rufin.hash.sha256(string.char(0, 255)) .. " " .. rufin.hash.md5("abc"))

                    local at = rufin.time.parse("2006-01-02T15:04:05Z")
                    local parts = rufin.time.parts({ at = at })
                    table.insert(out, at .. " " .. rufin.time.format({ at = at }) .. " " .. rufin.time.format({ at = at, format = "[day].[month].[year]" })
                        .. " " .. parts.year .. " " .. parts.weekday .. " " .. rufin.time.parse("Mon, 02 Jan 2006 15:04:05 +0000") .. " " .. rufin.time.parse("2006-01-02"))
                    return table.concat(out, " | ")
                end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "helped").await.unwrap();
        assert_eq!(
            owner.press("helped", "go").await.unwrap().notice.as_deref(),
            Some(
                "03:27 03 27 4 | 2 | home ada | nil | true 1000 | gzraw | feed en 2 7 One bold | \
                 2 OneTwo 1 One<br>Two | dkmrrIEZskbO6Y6bEukZfQ== | true | 32 sixteen byte msg | \
                 h01hkbYg4yYb72hkmQ22zpgG9mt5cP3/hhcYe7n//f8= true | \
                 06eb7d6a69ee19e5fbdf749018d3d2abfa04bcbd1365db312eb86dc7169389b8 \
                 900150983cd24fb0d6963f7d28e17f72 | \
                 1136214245 2006-01-02T15:04:05Z 02.01.2006 2006 1 1136214245 1136160000"
            )
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugins_timer_runs_on_the_clock_and_once_for_what_is_owed() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        let folder = directory.path().join("source/timed");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"timed\"\nname = \"Timed\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[timer]]\nfunction = \"tick\"\nevery = 3600\n\n\
             [[timer]]\nfunction = \"nightly\"\ndaily = \"03:30\"\n\n\
             [[setting]]\nkey = \"ran\"\nkind = \"button\"\nlabel = \"Ran\"\naction = \"ran\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"local function count(name)
                return function(told)
                    assert(type(told.due) == "number")
                    rufin.storage.set({ key = name, value = (rufin.storage.get(name) or 0) + 1 })
                end
            end
            return {
                tick = count("ticks"),
                nightly = count("nights"),
                ran = function() return tostring(rufin.storage.get("ticks")) .. " " .. tostring(rufin.storage.get("nights")) end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        let scheduler = Arc::new(crate::schedule::Scheduler::default());
        owner.schedule(&scheduler);
        // Installed after the clock was handed over: its timers join it.
        owner.install(&address, "timed").await.unwrap();
        scheduler.start(&tokio::runtime::Handle::current());

        let ran =
            || async { (owner.press("timed", "ran").await.unwrap().notice).unwrap_or_default() };
        let mut seen = String::new();
        for _ in 0..200 {
            seen = ran().await;
            if seen == "1 1" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // Neither ever ran: both are owed once, the daily one for its last time gone by.
        assert_eq!(seen, "1 1");
        // A second clock, as after a restart, owes nothing more: when each ran was kept.
        let again = Arc::new(crate::schedule::Scheduler::default());
        again.replace(|_| true, owner.timers.lock().clone());
        again.start(&tokio::runtime::Handle::current());
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(ran().await, "1 1");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_keeps_a_connection_open_to_a_server_the_person_entered() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let folder = directory.path().join("source/wired");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"wired\"\nname = \"Wired\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[setting]]\nkey = \"server\"\nkind = \"server-address\"\nlabel = \"Server\"\n\n\
             [[setting]]\nkey = \"go\"\nkind = \"button\"\nlabel = \"Go\"\naction = \"go\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                go = function()
                    local line = rufin.socket.open({ url = rufin.settings.get("server") })
                    local greeting = rufin.socket.receive({ id = line, line = true })
                    rufin.socket.send({ id = line, text = "status\n" })
                    local answer = rufin.socket.receive({ id = line, line = true })
                    local quiet = rufin.socket.receive({ id = line, timeout = 0.2 })
                    rufin.socket.send({ id = line, text = "close\n" })
                    local ended = rufin.socket.receive({ id = line })
                    rufin.socket.close(line)
                    local refused = pcall(rufin.socket.open, { url = "tcp://192.0.2.1:6600" })
                    return greeting .. answer .. tostring(quiet) .. " " .. tostring(ended) .. " " .. tostring(refused)
                end,
            }"#,
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("tcp://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = tokio::io::BufStream::new(stream);
            stream.write_all(b"OK MPD 0.24\n").await.unwrap();
            stream.flush().await.unwrap();
            let mut asked = String::new();
            while stream.read_line(&mut asked).await.unwrap_or(0) > 0 {
                if asked.trim() == "close" {
                    return;
                }
                stream.write_all(b"state: play\n").await.unwrap();
                stream.flush().await.unwrap();
                asked.clear();
            }
        });
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "wired").await.unwrap();
        owner
            .set_value(
                "wired",
                "server",
                PluginValue::Text {
                    text: server.clone(),
                },
            )
            .unwrap();
        // A line each way, a wait that passes, the other side closing, and an address the
        // person did not enter.
        assert_eq!(
            owner.press("wired", "go").await.unwrap().notice.as_deref(),
            Some("OK MPD 0.24\nstate: play\nfalse nil false")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_in_runs_step_by_step_and_keeps_what_it_earned() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        let folder = directory.path().join("source/account");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"account\"\nname = \"Account\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [sign_in]\nfunction = \"sign_in\"\nout = \"sign_out\"\nstatus = \"who\"\n\n\
             [[setting]]\nkey = \"who\"\nkind = \"button\"\nlabel = \"Who\"\naction = \"who\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                sign_in = function()
                    local errors
                    while true do
                        local typed = rufin.sign_in.form({
                            title = "Sign in", errors = errors,
                            fields = {
                                { key = "name", kind = "text", label = "Name" },
                                { key = "password", kind = "secret", label = "Password" },
                                { key = "minutes", kind = "number", label = "Minutes", min = 1, max = 60, default = 5 },
                            },
                        })
                        if not typed then error("Stopped") end
                        if typed.password == "right" then
                            rufin.sign_in.code({ code = "WDJB-MJHT", url = "https://example.org/device", text = "Type this code" })
                            while not rufin.sign_in.stopped() and not rufin.storage.get("approved") do
                                rufin.time.sleep(0.02)
                            end
                            rufin.secrets.set({ key = "token", value = "t0ken-" .. typed.name .. "-" .. typed.minutes })
                            return
                        end
                        errors = { password = "That is not the password" }
                    end
                end,
                approve = function() rufin.storage.set({ key = "approved", value = true }) end,
                sign_out = function() rufin.secrets.set({ key = "token" }) end,
                who = function() return rufin.secrets.get("token") end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "account").await.unwrap();

        let text = |key: &str, text: &str| PluginFormValue {
            key: key.into(),
            value: PluginValue::Text { text: text.into() },
        };
        let session = owner.sign_in("account").unwrap();
        let PluginSignInStep::Form {
            title,
            fields,
            errors,
            ..
        } = session.next().await
        else {
            panic!("a form shows first");
        };
        assert_eq!(
            (title.as_str(), fields.len(), errors.len()),
            ("Sign in", 3, 0)
        );

        // What the script turns down comes back on its field.
        session.answer(vec![text("name", "ada"), text("password", "wrong")]);
        let step = loop {
            match session.next().await {
                PluginSignInStep::Working => {}
                step => break step,
            }
        };
        let PluginSignInStep::Form { errors, fields, .. } = step else {
            panic!("the form shows again");
        };
        assert_eq!(errors[0].key, "password");
        assert_eq!(errors[0].text, "That is not the password");
        // What was typed shows again, but a secret.
        assert!(matches!(&fields[0].kind, PluginFieldKind::Text { text, .. } if text == "ada"));
        assert_eq!(fields[1].kind, PluginFieldKind::Secret { set: false });

        session.answer(vec![text("name", "ada"), text("password", "right")]);
        let step = loop {
            match session.next().await {
                PluginSignInStep::Working => {}
                step => break step,
            }
        };
        assert_eq!(
            step,
            PluginSignInStep::Code {
                code: "WDJB-MJHT".into(),
                url: "https://example.org/device".into(),
                text: "Type this code".into(),
            }
        );
        // The script waits there; what it waits for happens, and it ends signed in.
        owner
            .plugin("account")
            .unwrap()
            .storage
            .set("approved", serde_json::json!(true))
            .unwrap();
        assert_eq!(session.next().await, PluginSignInStep::Done { error: None });
        let who = || async { owner.press("account", "who").await.unwrap().notice };
        assert_eq!(who().await.as_deref(), Some("t0ken-ada-5"));
        // What it earned is sealed where it is kept.
        assert!(!format!("{:?}", owner.settings.load().plugins).contains("t0ken"));
        owner.sign_out("account").await.unwrap();
        assert_eq!(who().await, None);

        // Stopping a sign-in turns its form down, and the script ends it.
        let session = owner.sign_in("account").unwrap();
        assert!(matches!(
            session.next().await,
            PluginSignInStep::Form { .. }
        ));
        session.cancel();
        let ended = loop {
            match session.next().await {
                PluginSignInStep::Done { error } => break error,
                _ => {}
            }
        };
        // The person stopped it: what the script raised then is not shown.
        assert_eq!(ended, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugins_covers_are_asked_in_the_provider_order() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        let folder = directory.path().join("source/covers");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"covers\"\nname = \"Covers\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[adds]]\nplace = \"covers\"\n\n[[adds]]\nplace = \"artist-images\"\n\n\
             [[setting]]\nkey = \"server\"\nkind = \"server-address\"\nlabel = \"Server\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"return {
                cover = function(asked)
                    if asked.kind == "album" and asked.album == "Known" then
                        return { url = rufin.settings.get("server") .. "/cover.png" }
                    end
                    if asked.kind == "song" then return { url = "https://example.org/elsewhere.png" } end
                    return nil
                end,
                artist_image = function(asked)
                    return { url = rufin.settings.get("server") .. "/missing.png" }
                end,
            }"#,
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = vec![0; 2048];
                let read = stream.read(&mut asked).await.unwrap_or_default();
                let answer: &[u8] = if asked[..read].starts_with(b"GET /cover.png ") {
                    b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nconnection: close\r\n\r\nPNG!"
                } else {
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                };
                let _ = stream.write_all(answer).await;
            }
        });
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "covers").await.unwrap();
        owner
            .set_value(
                "covers",
                "server",
                PluginValue::Text {
                    text: server.clone(),
                },
            )
            .unwrap();
        // Switched on, it joins both orders after Rufin's own, and the settings list it.
        let stored = owner.settings.load();
        assert_eq!(
            stored.ui.application.cover_providers,
            ["musicbrainz", "covers"]
        );
        assert_eq!(
            stored.ui.application.artist_image_providers,
            ["fanart", "commons", "covers"]
        );
        let rows: Vec<_> = (owner.cover_provider_rows().into_iter())
            .map(|row| (row.id, row.title))
            .collect();
        assert_eq!(
            rows,
            [
                ("musicbrainz".to_owned(), "MusicBrainz".to_owned()),
                ("covers".to_owned(), "Covers".to_owned())
            ]
        );

        // Asked as the artwork owner asks, off the runtime's threads, with only the plugin
        // in the order.
        let policy = metadata_lookup::LookupPolicy {
            covers: vec!["covers".into()],
            artist_images: vec!["covers".into()],
            fanart_api_key: String::new(),
        };
        let looked = Arc::clone(&owner);
        let (known, unknown, song, artist) = tokio::task::spawn_blocking(move || {
            let added = |id: &str| looked.pictures(id);
            let album = |title: &str| library::AlbumCover::new("Ada", title, None, None).unwrap();
            (
                metadata_lookup::lookup_album_cover(&album("Known"), Some(96), &policy, &added),
                metadata_lookup::lookup_album_cover(&album("Other"), Some(96), &policy, &added),
                metadata_lookup::lookup_song_cover("Ada", "Song", None, &policy, &added),
                metadata_lookup::lookup_artist_image("Ada", None, None, &policy, &added),
            )
        })
        .await
        .unwrap();
        assert_eq!(known, Ok(Some(b"PNG!".to_vec())));
        assert_eq!(unknown, Ok(None));
        // An address the plugin may not reach is not fetched for it.
        assert!(song.unwrap_err().contains("may not reach example.org"));
        // Nothing at the address is no picture, and no failure.
        assert_eq!(artist, Ok(None));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugins_drive_reads_ranges_from_its_address_or_its_script() {
        use futures_util::TryStreamExt;
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        // A file of 2.5 MiB, larger than one read the script answers, on a server that sends
        // the asked range, and one that ignores it and sends it all.
        let file: Arc<Vec<u8>> = Arc::new((0..2_621_440u32).map(|at| (at % 251) as u8).collect());
        let mut servers = Vec::new();
        for ranges in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            servers.push(format!("http://{}", listener.local_addr().unwrap()));
            let file = Arc::clone(&file);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                while let Ok((mut stream, _)) = listener.accept().await {
                    let file = Arc::clone(&file);
                    tokio::spawn(async move {
                        let mut asked = vec![0; 4096];
                        let read = stream.read(&mut asked).await.unwrap_or_default();
                        let asked = String::from_utf8_lossy(&asked[..read]).to_lowercase();
                        let range = (asked.lines())
                            .find_map(|line| line.strip_prefix("range: bytes="))
                            .and_then(|range| range.trim().split_once('-'))
                            .map(|(start, end)| {
                                (
                                    start.parse::<usize>().unwrap(),
                                    end.parse::<usize>().unwrap() + 1,
                                )
                            })
                            .filter(|_| ranges);
                        let (status, body) = match range {
                            Some((start, end)) => {
                                ("206 Partial Content", &file[start..end.min(file.len())])
                            }
                            None => ("200 OK", &file[..]),
                        };
                        let head = format!(
                            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    });
                }
            });
        }
        let folder = directory.path().join("source/drive");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"drive\"\nname = \"Drive\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[adds]]\nplace = \"source\"\n\n\
             [[setting]]\nkey = \"server\"\nkind = \"server-address\"\nlabel = \"Server\"\n\n\
             [[setting]]\nkey = \"script\"\nkind = \"toggle\"\nlabel = \"Script\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"local asked = { describe = 0, file = 0 }
            local drive = {
                list = function(path) return { { name = "song.flac", size = 2621440 } } end,
                describe = function(path)
                    -- How often it was asked, as the size of a made-up entry.
                    if path == "asked" then return { name = "asked", size = asked.describe * 1000 + asked.file } end
                    asked.describe += 1
                    if path == "song.flac" then return { name = "song.flac", size = 2621440 } end
                    return nil
                end,
                file = function(path)
                    asked.file += 1
                    return { url = rufin.settings.get("server") .. "/" .. path }
                end,
            }
            if rufin.settings.get("script") then
                drive.read = function(asked)
                    local answer = rufin.http.request({
                        url = rufin.settings.get("server") .. "/" .. asked.path,
                        headers = { range = "bytes=" .. asked.offset .. "-" .. (asked.offset + asked.length - 1) },
                    })
                    return answer.body
                end
            end
            return drive"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "drive").await.unwrap();
        assert_eq!(owner.drive_rows()[0].id, "drive");
        let (start, end) = (1_000_000u64, 2_400_000u64);
        for (server, script) in [(0, false), (1, false), (0, true)] {
            owner
                .set_value(
                    "drive",
                    "server",
                    PluginValue::Text {
                        text: servers[server].clone(),
                    },
                )
                .unwrap();
            owner
                .set_value("drive", "script", PluginValue::Toggle { on: script })
                .unwrap();
            let drive = owner.drive("drive").unwrap();
            assert_eq!(drive.list("").await.unwrap()[0].name, "song.flac");
            assert!(matches!(
                drive.describe("missing").await,
                Err(sources::SourceError::NotFound)
            ));
            let read: Vec<bytes::Bytes> = drive
                .read("song.flac", start, end)
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            let read = read.concat();
            assert_eq!(
                read.len(),
                (end - start) as usize,
                "server {server}, script {script}"
            );
            assert!(
                read == file[start as usize..end as usize],
                "server {server}, script {script}"
            );
        }
        // What it said of a file is used again for a while: a listed file is not described,
        // and a second read does not ask for its address again.
        owner
            .set_value("drive", "script", PluginValue::Toggle { on: false })
            .unwrap();
        let drive = owner.drive("drive").unwrap();
        drive.list("").await.unwrap();
        assert_eq!(
            drive.describe("song.flac").await.unwrap().size,
            Some(2_621_440)
        );
        for _ in 0..2 {
            let read: Vec<bytes::Bytes> = (drive.read("song.flac", 0, 10).await.unwrap())
                .try_collect()
                .await
                .unwrap();
            assert!(read.concat() == file[..10]);
        }
        // No description, one address.
        assert_eq!(drive.describe("asked").await.unwrap().size, Some(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugins_drive_uploads_in_pieces_and_says_what_changed() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        // A server that keeps what each piece sends at the offset it is asked for, answers the
        // next offset, and is told when the upload is done.
        let received = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        let finished = Arc::new(parking_lot::Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let (keeping, telling) = (Arc::clone(&received), Arc::clone(&finished));
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                let (keeping, telling) = (Arc::clone(&keeping), Arc::clone(&telling));
                tokio::spawn(async move {
                    let mut read = Vec::new();
                    let mut chunk = vec![0; 65536];
                    let (head, mut body) = loop {
                        let count = stream.read(&mut chunk).await.unwrap();
                        read.extend_from_slice(&chunk[..count]);
                        if let Some(end) = read.windows(4).position(|window| window == b"\r\n\r\n")
                        {
                            break (
                                String::from_utf8_lossy(&read[..end]).to_lowercase(),
                                read[end + 4..].to_vec(),
                            );
                        }
                    };
                    let length = (head.lines())
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .map_or(0, |length| length.trim().parse::<usize>().unwrap());
                    while body.len() < length {
                        let count = stream.read(&mut chunk).await.unwrap();
                        body.extend_from_slice(&chunk[..count]);
                    }
                    let target = head
                        .lines()
                        .next()
                        .unwrap()
                        .split(' ')
                        .nth(1)
                        .unwrap()
                        .to_owned();
                    let answer = if let Some(offset) = target.strip_prefix("/part?offset=") {
                        let offset: usize = offset.parse().unwrap();
                        let mut kept = keeping.lock();
                        assert_eq!(kept.len(), offset, "pieces arrive in order");
                        kept.extend_from_slice(&body);
                        format!("{{\"next\":{}}}", kept.len())
                    } else {
                        *telling.lock() = target;
                        "{}".to_owned()
                    };
                    let reply = format!(
                        "HTTP/1.1 {} OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        if target_is_last(&answer) { 200 } else { 308 },
                        answer.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        fn target_is_last(answer: &str) -> bool {
            answer == "{}"
        }
        let folder = directory.path().join("source/drive");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"drive\"\nname = \"Drive\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[adds]]\nplace = \"source\"\n\n\
             [[setting]]\nkey = \"server\"\nkind = \"server-address\"\nlabel = \"Server\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"local server = function() return rufin.settings.get("server") end
            return {
                list = function() return {} end,
                describe = function() return nil end,
                file = function() error("no reads") end,
                upload = function(asked) return { parts = 1048576, state = { pieces = 0, path = asked.path } } end,
                upload_part = function(asked)
                    -- Each piece after the first is sent where the one before said to go on.
                    if asked.offset > 0 then
                        local said = rufin.json.decode(asked.answer.body)
                        assert(said.next == asked.offset and asked.answer.status == 308)
                    end
                    return { url = server() .. "/part?offset=" .. asked.offset, method = "POST",
                             state = { pieces = asked.state.pieces + 1, path = asked.state.path } }
                end,
                upload_done = function(asked)
                    rufin.http.request({ url = server() .. "/done/" .. asked.state.pieces .. "/" .. asked.size, method = "POST" })
                end,
                changes = function(asked)
                    if asked.cursor == nil then return { cursor = 7 } end
                    return { cursor = "after-" .. asked.cursor, paths = { "/Music/new.flac/", "" }, reset = asked.cursor == "stale" }
                end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "drive").await.unwrap();
        owner
            .set_value("drive", "server", PluginValue::Text { text: server })
            .unwrap();
        let file: Vec<u8> = (0..2_621_440u32).map(|at| (at % 241) as u8).collect();
        let written = directory.path().join("song.flac");
        std::fs::write(&written, &file).unwrap();
        let drive = owner.drive("drive").unwrap();
        drive.write("Music/song.flac", &written).await.unwrap();
        assert!(*received.lock() == file);
        assert_eq!(*finished.lock(), "/done/3/2621440");
        // Its feed of changes: a cursor of any value is kept as text, paths without their
        // slashes.
        assert!(drive.follows());
        assert_eq!(drive.position().await.unwrap(), "7");
        let found = drive.changes("7").await.unwrap();
        assert_eq!(
            (found.cursor.as_str(), found.paths, found.reset),
            ("after-7", vec!["Music/new.flac".to_owned()], false)
        );
        assert!(drive.changes("stale").await.unwrap().reset);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_drive_holds_connects_sync_folder() {
        use std::collections::BTreeMap;
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        owner.start(&tokio::runtime::Handle::current());
        // A drive server: its files and folders, by path.
        let files: Arc<parking_lot::Mutex<BTreeMap<String, Option<Vec<u8>>>>> = Arc::default();
        files.lock().insert(String::new(), None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let held = Arc::clone(&files);
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                let held = Arc::clone(&held);
                tokio::spawn(async move {
                    let mut read = Vec::new();
                    let mut chunk = vec![0; 65536];
                    let (head, mut body) = loop {
                        let count = stream.read(&mut chunk).await.unwrap();
                        read.extend_from_slice(&chunk[..count]);
                        if let Some(end) = read.windows(4).position(|window| window == b"\r\n\r\n")
                        {
                            break (
                                String::from_utf8_lossy(&read[..end]).into_owned(),
                                read[end + 4..].to_vec(),
                            );
                        }
                    };
                    let length = (head.to_lowercase().lines())
                        .find_map(|line| line.strip_prefix("content-length: ").map(str::to_owned))
                        .map_or(0, |length| length.trim().parse::<usize>().unwrap());
                    while body.len() < length {
                        let count = stream.read(&mut chunk).await.unwrap();
                        body.extend_from_slice(&chunk[..count]);
                    }
                    let mut first = head.lines().next().unwrap().split(' ');
                    let (method, target) = (
                        first.next().unwrap().to_owned(),
                        first.next().unwrap().to_owned(),
                    );
                    let url = url::Url::parse(&format!("http://drive{target}")).unwrap();
                    let path = (url.query_pairs())
                        .find(|(name, _)| name == "path")
                        .map(|(_, path)| path.into_owned())
                        .unwrap_or_else(|| {
                            percent_encoding::percent_decode_str(
                                url.path().trim_start_matches("/files/"),
                            )
                            .decode_utf8()
                            .unwrap()
                            .into_owned()
                        });
                    let entry = |path: &str, kept: &Option<Vec<u8>>| {
                        serde_json::json!({
                            "name": path.rsplit('/').next().unwrap(), "folder": kept.is_none(),
                            "size": kept.as_ref().map(Vec::len), "revision": kept.as_ref().map(Vec::len),
                        })
                    };
                    let (status, answer): (&str, Vec<u8>) = {
                        let mut kept = held.lock();
                        match (method.as_str(), url.path()) {
                            ("GET", "/list") => match kept.get(&path) {
                                Some(None) => {
                                    let prefix = if path.is_empty() {
                                        String::new()
                                    } else {
                                        format!("{path}/")
                                    };
                                    let listed: Vec<_> = (kept.iter())
                                        .filter(|(at, _)| {
                                            at.strip_prefix(&prefix).is_some_and(|name| {
                                                !name.is_empty() && !name.contains('/')
                                            })
                                        })
                                        .map(|(at, file)| entry(at, file))
                                        .collect();
                                    ("200 OK", serde_json::to_vec(&listed).unwrap())
                                }
                                _ => ("200 OK", b"null".to_vec()),
                            },
                            ("GET", "/describe") => match kept.get(&path) {
                                Some(file) => {
                                    ("200 OK", serde_json::to_vec(&entry(&path, file)).unwrap())
                                }
                                None => ("200 OK", b"null".to_vec()),
                            },
                            ("POST", "/folders") => {
                                kept.insert(path, None);
                                ("200 OK", b"{}".to_vec())
                            }
                            ("PUT", _) => {
                                let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                                if kept.get(parent) != Some(&None) {
                                    ("409 Conflict", b"{}".to_vec())
                                } else {
                                    kept.insert(path, Some(body));
                                    ("200 OK", b"{}".to_vec())
                                }
                            }
                            ("GET", _) => match kept.get(&path) {
                                Some(Some(bytes)) => ("200 OK", bytes.clone()),
                                _ => ("404 Not Found", Vec::new()),
                            },
                            _ => ("400 Bad Request", Vec::new()),
                        }
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        answer.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                    let _ = stream.write_all(&answer).await;
                });
            }
        });
        let folder = directory.path().join("source/drive");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            "id = \"drive\"\nname = \"Drive\"\nversion = \"1.0.0\"\nlevel = 1\n\n\
             [[adds]]\nplace = \"source\"\n\n\
             [[setting]]\nkey = \"server\"\nkind = \"server-address\"\nlabel = \"Server\"\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("main.luau"),
            r#"local function server() return rufin.settings.get("server") end
            local function ask(what, path)
                return rufin.json.decode(rufin.http.request({ url = server() .. "/" .. what, query = { path = path } }).body)
            end
            local function address(path) return server() .. "/files/" .. rufin.text.url_encode(path) end
            return {
                list = function(path) return ask("list", path) end,
                describe = function(path) return ask("describe", path) end,
                file = function(path) return { url = address(path) } end,
                upload = function(asked) return { url = address(asked.path), method = "PUT" } end,
                make_folder = function(path)
                    rufin.http.request({ url = server() .. "/folders", method = "POST", query = { path = path } })
                end,
            }"#,
        )
        .unwrap();
        let address = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        owner.set_allowed(true).unwrap();
        owner.add_source(&address).await.unwrap();
        owner.install(&address, "drive").await.unwrap();
        owner
            .set_value("drive", "server", PluginValue::Text { text: server })
            .unwrap();
        let drives: Arc<dyn sources::PluginSources> =
            Arc::new(crate::source::PluginSources(Arc::downgrade(&owner)));
        let setup = sources::SourceSetup::Plugin {
            plugin: "drive".into(),
            name: "Drive".into(),
        };
        let id = sources::SourceId::new("drive-connection");
        let (_, source, _) = sources::Source::connect(id, setup, "", Some(drives))
            .await
            .unwrap()
            .into_parts();
        let connection = source.file_connection().unwrap();
        // As Connect's sync folder reads and writes it: a device's folder that is not there yet
        // holds nothing, a segment written makes its folders, and reads back.
        let segments = "Rufin Connect/profile/device";
        assert!(
            connection
                .list_folder_files(segments, ".rcs")
                .await
                .unwrap()
                .is_empty()
        );
        let written = directory.path().join("segment");
        std::fs::write(&written, b"sealed rows").unwrap();
        let name = format!("{segments}/000000000001-000000000002.rcs");
        connection.write_file(&name, &written).await.unwrap();
        let listed = connection
            .list_folder_files(segments, ".rcs")
            .await
            .unwrap();
        assert_eq!(
            listed,
            vec![("000000000001-000000000002.rcs".to_owned(), name.clone())]
        );
        let back = directory.path().join("back");
        assert!(connection.copy_file(&name, &back).await.unwrap().is_some());
        assert_eq!(std::fs::read(&back).unwrap(), b"sealed rows");
        assert!(files.lock().contains_key("Rufin Connect/profile"));
    }
}
