//! Rufin's log. Everything logged becomes one record, with secrets, addresses and paths taken
//! out, and goes to the terminal, to memory for the clients' Logs views, and to a file. The
//! file grows by appending and drops its older half when it is full; each run of the app is a session in it,
//! from a record that names the build to one that says it stopped.

use std::backtrace::Backtrace;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry};

mod record;
mod redact;
#[cfg(not(target_os = "android"))]
mod stderr;
mod store;
pub mod system;

use record::SESSION;
use redact::{sanitize_field, sanitize_free_text, summarize_path};
use store::Store;
pub use system::{Platform, SystemInformation};

/// What GLib and the libraries that log through it say.
const NATIVE: &str = "rufin::native";
const PANIC: &str = "rufin::panic";
/// The crates of this workspace, by what their log targets start with.
const OWN_TARGETS: [&str; 15] = [
    "artwork",
    "audio_processing",
    "desktop_integration",
    "library",
    "localization",
    "lyrics",
    "metadata_lookup",
    "names",
    "playback",
    "process_memory",
    "rufin",
    "secrets",
    "sources",
    "ui",
    "web",
];
const CRASH_REPORT_MAX_BYTES: usize = 64 * 1024;
/// How many different library messages are counted before the counts start over.
const NATIVE_MESSAGES: usize = 1024;

type FilterHandle = reload::Handle<EnvFilter, Registry>;

/// Which client of Rufin the process is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    Gtk,
    Headless,
    Android,
}

impl Client {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gtk => "GTK",
            Self::Headless => "Headless",
            Self::Android => "Android",
        }
    }
}

/// The build that runs: its release, the commit it was made from, and how it was packaged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: &'static str,
    /// The commit's short hash; empty when the build was not told.
    pub commit: String,
    /// How many commits after the release the build is.
    pub ahead: u32,
    /// The source had changes that no commit holds.
    pub modified: bool,
    pub channel: &'static str,
    pub package: String,
    pub client: Client,
}

impl Build {
    /// The build of a version, a `git describe --long --dirty` and a package name, the last
    /// two empty when the build was not told.
    pub fn new(version: &'static str, describe: &str, package: &str, client: Client) -> Self {
        let (describe, modified) = match describe.trim().strip_suffix("-dirty") {
            Some(describe) => (describe, true),
            None => (describe.trim(), false),
        };
        let (ahead, commit) = match describe.rsplit_once("-g") {
            Some((release, commit)) => (
                release
                    .rsplit_once('-')
                    .and_then(|(_, ahead)| ahead.parse().ok())
                    .unwrap_or(0),
                commit,
            ),
            None => (0, describe),
        };
        Self {
            version,
            commit: commit.to_string(),
            ahead,
            modified,
            channel: app_identity::CHANNEL,
            package: if package.trim().is_empty() {
                "source build".to_string()
            } else {
                package.trim().to_string()
            },
            client,
        }
    }

    /// The release and where it is from: `0.21.0 +37 (067a19f, modified)`.
    pub fn version_line(&self) -> String {
        let mut line = self.version.to_string();
        // A Nightly version already counts the commits after the release.
        if self.ahead > 0 && self.version == env!("CARGO_PKG_VERSION") {
            line.push_str(&format!(" +{}", self.ahead));
        }
        if !self.commit.is_empty() {
            line.push_str(&format!(
                " ({}{})",
                self.commit,
                if self.modified { ", modified" } else { "" }
            ));
        }
        line
    }

    /// The build as one line: `Rufin 0.21.0 (067a19f), Stable, Flatpak`.
    pub fn line(&self) -> String {
        format!(
            "Rufin {}, {}, {}",
            self.version_line(),
            self.channel,
            self.package
        )
    }
}

/// Ends the session's log when the process is done: the file gets its last record.
pub struct LogGuard {
    store: Arc<Store>,
    #[cfg(not(target_os = "android"))]
    _stderr: stderr::Guard,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        self.store.close();
    }
}

/// Where a record goes once it is one.
struct Sinks {
    store: Arc<Store>,
    #[cfg(not(target_os = "android"))]
    stderr: stderr::Writer,
    #[cfg(not(target_os = "android"))]
    ansi: bool,
    debug: AtomicBool,
    /// How often each library message came, by its hash.
    native: Mutex<HashMap<u64, u32>>,
}

impl Sinks {
    fn emit(&self, level: DiagnosticLevel, origin: &str, message: &str, fields: &str) {
        let time = record::now();
        #[cfg(not(target_os = "android"))]
        {
            let mut row = String::new();
            record::row(
                &mut row,
                &record::Parsed {
                    time,
                    level,
                    origin,
                    message: message.trim_end().to_string(),
                    fields,
                },
                self.ansi,
            );
            self.stderr.enqueue(row.into_bytes());
        }
        #[cfg(target_os = "android")]
        logcat(level, origin, message, fields);
        self.store
            .append(record::line(time, level, origin, message, fields));
    }

    /// A report of what ends the process. The file has it before this returns.
    fn crash(&self, origin: &str, report: &str) {
        self.store.open();
        self.emit(DiagnosticLevel::Error, origin, report, "");
        self.store.flush();
    }

    /// The count of a library message that came again, for the times worth a record: the
    /// first, the second, the fourth and on, doubling.
    fn native_times(&self, domain: &str, message: &str) -> Option<u32> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (domain, message).hash(&mut hasher);
        let mut counts = self.native.lock().unwrap_or_else(|p| p.into_inner());
        if counts.len() >= NATIVE_MESSAGES {
            counts.clear();
        }
        let times = counts.entry(hasher.finish()).or_insert(0);
        *times += 1;
        times.is_power_of_two().then_some(*times)
    }
}

#[cfg(target_os = "android")]
#[allow(
    unsafe_code,
    reason = "Android's log has no safe binding in this workspace"
)]
fn logcat(level: DiagnosticLevel, origin: &str, message: &str, fields: &str) {
    use std::ffi::{CString, c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    let priority = match level {
        DiagnosticLevel::Error => 6,
        DiagnosticLevel::Warning => 5,
        DiagnosticLevel::Info => 4,
        DiagnosticLevel::Debug => 3,
        DiagnosticLevel::Trace => 2,
    };
    let text = format!("{origin}: {message} {fields}").replace('\0', " ");
    let Ok(text) = CString::new(text.trim_end()) else {
        return;
    };
    // SAFETY: Both strings are NUL-terminated and outlive the call, which copies them.
    unsafe {
        __android_log_write(priority, c"Rufin".as_ptr(), text.as_ptr());
    }
}

pub struct Diagnostics {
    sinks: Arc<Sinks>,
    filter: FilterHandle,
    build: Build,
    platform: OnceLock<Platform>,
}

impl Diagnostics {
    /// Starts the log of a process. `debug` is the saved choice of detailed logging.
    pub fn install(state_dir: PathBuf, build: Build, debug: bool) -> (Arc<Self>, LogGuard) {
        let store = Store::new(state_dir.join("logs"), build.client != Client::Android);
        let debug = debug || startup_debug_enabled();
        let (filter_layer, filter) = reload::Layer::new(startup_filter(debug));
        #[cfg(not(target_os = "android"))]
        let (stderr, stderr_guard) = stderr::Writer::new(std::io::stderr());
        let sinks = Arc::new(Sinks {
            store: Arc::clone(&store),
            #[cfg(not(target_os = "android"))]
            stderr,
            #[cfg(not(target_os = "android"))]
            ansi: std::io::IsTerminal::is_terminal(&std::io::stderr()),
            debug: AtomicBool::new(debug),
            native: Mutex::default(),
        });
        sinks.emit(
            DiagnosticLevel::Info,
            SESSION,
            &build.line(),
            &format!("client={}", build.client.name()),
        );
        Registry::default()
            .with(filter_layer)
            .with(Capture {
                sinks: Arc::clone(&sinks),
            })
            .try_init()
            .expect("install Rufin diagnostics subscriber");
        let crashed = Arc::clone(&sinks);
        std::panic::set_hook(Box::new(move |panic| {
            crashed.crash(PANIC, &panic_report(panic));
        }));
        install_glib_log_capture(Arc::clone(&sinks));
        (
            Arc::new(Self {
                sinks,
                filter,
                build,
                platform: OnceLock::new(),
            }),
            LogGuard {
                store,
                #[cfg(not(target_os = "android"))]
                _stderr: stderr_guard,
            },
        )
    }

    /// Starts writing the log to its file. The process that runs the profile calls this; a
    /// launch that hands over to a running Rufin never does, and leaves its file alone.
    pub fn own_profile(&self) {
        self.sinks.store.open();
    }

    pub fn build(&self) -> &Build {
        &self.build
    }

    /// What a shared log starts with when it has the system information, for a client to show
    /// before it is shared: the build, then the system, playback and library.
    pub fn system_text(products: &crate::runtime::ProductHandles) -> String {
        format!(
            "{}\n\n{}",
            products.diagnostics.build.line(),
            system::system_information(products).text().trim_end()
        )
    }

    /// What the client knows of the system it runs on, told once its toolkit can say: a
    /// desktop's libraries answer only after the interface has started.
    pub fn describe_platform(&self, platform: Platform) {
        let _ = self.platform.set(platform);
    }

    pub(crate) fn platform(&self) -> Platform {
        self.platform.get().cloned().unwrap_or_default()
    }

    pub fn debug_enabled(&self) -> bool {
        self.sinks.debug.load(Ordering::Relaxed)
    }

    /// Turns detailed logging on or off, now and for the sessions after this one.
    pub fn set_debug_logging(
        &self,
        settings: &crate::SettingsHandle,
        enabled: bool,
    ) -> Result<(), String> {
        self.filter
            .reload(profile_filter(enabled))
            .map_err(|error| format!("could not change debug logging: {error}"))?;
        self.sinks.debug.store(enabled, Ordering::Relaxed);
        tracing::info!(debug = enabled, "diagnostic logging changed");
        settings.update_preferences(|ui| {
            ui.debug_logging = enabled;
            Ok(())
        })
    }

    pub fn updates(&self, cursor: u64) -> DiagnosticUpdate {
        self.sinks.store.updates(cursor)
    }

    /// A record from a client's own code, which does not log through `tracing`. `false` for a
    /// detailed one while detailed logging is off: it is not kept.
    pub fn record(&self, level: DiagnosticLevel, origin: &str, message: &str) -> bool {
        if matches!(level, DiagnosticLevel::Debug | DiagnosticLevel::Trace) && !self.debug_enabled()
        {
            return false;
        }
        self.sinks
            .emit(level, origin, &sanitize_free_text(message), "");
        true
    }

    /// A client's report of what ends the process.
    pub fn crash(&self, origin: &str, report: &str) {
        let mut report = sanitize_free_text(report);
        report.truncate(report.floor_char_boundary(CRASH_REPORT_MAX_BYTES));
        self.sinks.crash(origin, &report);
    }

    /// The log as text to share: the build, the system information when it is given, then this
    /// session and what is kept of the one before it. `newest` is how many bytes of records a
    /// client can take, such as a clipboard that holds less than the log: the newest that fit.
    pub fn export(&self, system: Option<&SystemInformation>, newest: Option<usize>) -> String {
        use std::fmt::Write as _;

        let records = self.sinks.store.records();
        let mut room = newest.unwrap_or(usize::MAX);
        let left_out = records
            .iter()
            .rposition(|(text, _)| {
                let fits = text.len() <= room;
                room = room.saturating_sub(text.len());
                !fits
            })
            .map_or(0, |last| last + 1);
        let build = self.build.line();
        let now = record::now();
        let sessions = records
            .iter()
            .filter(|(text, _)| record::parse(text).is_some_and(|record| record.starts_session()))
            .count()
            .max(1);
        let mut text = format!(
            "{build}\nExported {} ({}), {sessions} {}\n",
            record::day_and_time(now),
            record::offset_name(now.offset()),
            if sessions == 1 { "session" } else { "sessions" },
        );
        if let Some(system) = system {
            text.push('\n');
            text.push_str(&system.text());
        }
        if left_out > 0 {
            text.push_str("\n(earlier entries are left out: a saved log has all of them)\n\n");
        }
        for (kept, cut_short) in &records[left_out..] {
            let Some(record) = record::parse(kept) else {
                text.push_str(kept);
                continue;
            };
            if !record.starts_session() {
                record::row(&mut text, &record, false);
                continue;
            }
            let mut heading = format!("──── {}", record::day_and_time(record.time));
            if !record.message.is_empty() && record.message != build {
                let _ = write!(heading, "  {}", record.message);
            }
            if *cut_short {
                heading.push_str("  (ended without shutdown)");
            }
            heading.push(' ');
            while heading.chars().count() < 80 {
                heading.push('─');
            }
            let _ = write!(text, "\n{heading}\n\n");
        }
        text
    }
}

fn install_glib_log_capture(sinks: Arc<Sinks>) {
    use glib::translate::IntoGlib as _;

    // Older supported GLib versions expose the fatal mask only through this setter.
    let fatal = glib::log_set_always_fatal(glib::LogLevels::LEVEL_ERROR);
    glib::log_set_always_fatal(fatal);
    let record = move |domain: Option<&str>, level: glib::LogLevel, message: &str| {
        record_glib_log(&sinks, domain, level, message);
        if fatal.bits() & level.into_glib() != 0 {
            sinks.store.flush();
        }
    };
    glib::log_set_default_handler(record.clone());
    glib::log_set_writer_func(move |level, fields| {
        let field = |key| {
            fields
                .iter()
                .find(|field| field.key() == key)
                .and_then(glib::LogField::value_str)
        };
        record(
            field("GLIB_DOMAIN"),
            level,
            field("MESSAGE").unwrap_or_default(),
        );
        if fatal.bits() & level.into_glib() != 0 {
            std::process::abort();
        }
        glib::LogWriterOutput::Handled
    });
}

/// A library's message as a record. What a library calls a message or information is detail to
/// Rufin, and one that repeats is recorded at its first, second, fourth time and on, doubling.
fn record_glib_log(sinks: &Sinks, domain: Option<&str>, level: glib::LogLevel, message: &str) {
    let domain = domain.unwrap_or("GLib");
    let Some(times) = sinks.native_times(domain, message) else {
        return;
    };
    match level {
        glib::LogLevel::Error | glib::LogLevel::Critical => {
            tracing::error!(target: NATIVE, domain, times, "{message}")
        }
        glib::LogLevel::Warning => tracing::warn!(target: NATIVE, domain, times, "{message}"),
        glib::LogLevel::Message | glib::LogLevel::Info => {
            tracing::debug!(target: NATIVE, domain, times, "{message}")
        }
        glib::LogLevel::Debug => tracing::trace!(target: NATIVE, domain, times, "{message}"),
    }
}

fn startup_debug_enabled() -> bool {
    std::env::var("RUST_LOG").is_ok_and(|value| value.trim().eq_ignore_ascii_case("debug"))
}

fn startup_filter(debug_enabled: bool) -> EnvFilter {
    let Some(custom) = std::env::var("RUST_LOG")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .filter(|value| !value.trim().eq_ignore_ascii_case("debug"))
    else {
        return profile_filter(debug_enabled);
    };
    EnvFilter::try_new(custom).unwrap_or_else(|_| profile_filter(debug_enabled))
}

/// Rufin's own crates log what they did, or every detail with debug logging on; the libraries
/// under them log only what went wrong.
fn profile_filter(debug_enabled: bool) -> EnvFilter {
    let level = if debug_enabled { "debug" } else { "info" };
    let mut directives = String::from("warn");
    for target in OWN_TARGETS {
        directives.push_str(&format!(",{target}={level}"));
    }
    directives.push_str(",rufin_core::downloads=warn,lofty=error");
    EnvFilter::new(directives)
}

/// The log's entries after a cursor. `start` is where the kept log begins: entries a client holds
/// from before it are gone.
#[derive(serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DiagnosticUpdate {
    pub end: u64,
    pub start: u64,
    pub entries: Vec<DiagnosticEntry>,
}

/// One record of the log. Text that is not a record, such as what an earlier release logged, has
/// no level: it is all in `message`.
#[derive(serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DiagnosticEntry {
    pub position: u64,
    pub time_millis: u64,
    pub level: Option<DiagnosticLevel>,
    pub origin: String,
    pub message: String,
    pub fields: String,
    /// The entry starts a session: a client shows it as the heading of the entries after it.
    pub session: Option<DiagnosticSession>,
}

#[derive(serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DiagnosticSession {
    /// The build that ran, as [`Build::line`] gives it; empty when the log no longer has it.
    pub build: String,
    /// The session ended without shutting down: it crashed, was killed or lost power.
    pub cut_short: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum DiagnosticLevel {
    Error,
    Warning,
    Info,
    Debug,
    Trace,
}

/// Makes every event a record: its target, the spans it is in, the message, its values and then
/// the spans' values.
struct Capture {
    sinks: Arc<Sinks>,
}

/// A span's fields as text, kept on the span for the events inside it.
struct SpanFields(String);

impl<S> Layer<S> for Capture
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_new_span(
        &self,
        attributes: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        context: Context<'_, S>,
    ) {
        let mut visitor = EntryVisitor::default();
        attributes.record(&mut visitor);
        if let Some(span) = context.span(id) {
            span.extensions_mut().insert(SpanFields(visitor.fields));
        }
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        context: Context<'_, S>,
    ) {
        let Some(span) = context.span(id) else {
            return;
        };
        let mut extensions = span.extensions_mut();
        if let Some(SpanFields(fields)) = extensions.get_mut::<SpanFields>() {
            let mut visitor = EntryVisitor {
                fields: std::mem::take(fields),
                ..EntryVisitor::default()
            };
            values.record(&mut visitor);
            *fields = visitor.fields;
        }
    }

    fn on_event(&self, event: &tracing::Event<'_>, context: Context<'_, S>) {
        let metadata = event.metadata();
        let mut visitor = EntryVisitor {
            native: metadata.target() == NATIVE,
            ..EntryVisitor::default()
        };
        event.record(&mut visitor);
        let mut spans = String::new();
        if let Some(scope) = context.event_scope(event) {
            for span in scope.from_root() {
                if !spans.is_empty() {
                    spans.push(':');
                }
                spans.push_str(span.name());
                if let Some(SpanFields(fields)) = span.extensions().get::<SpanFields>()
                    && !fields.is_empty()
                {
                    if !visitor.fields.is_empty() {
                        visitor.fields.push(' ');
                    }
                    visitor.fields.push_str(fields);
                }
            }
        }
        let message = if spans.is_empty() {
            visitor.message
        } else {
            format!("[{spans}] {}", visitor.message)
        };
        let level = match *metadata.level() {
            tracing::Level::ERROR => DiagnosticLevel::Error,
            tracing::Level::WARN => DiagnosticLevel::Warning,
            tracing::Level::INFO => DiagnosticLevel::Info,
            tracing::Level::DEBUG => DiagnosticLevel::Debug,
            tracing::Level::TRACE => DiagnosticLevel::Trace,
        };
        let origin = if visitor.native {
            format!("native::{}", visitor.domain)
        } else {
            metadata.target().to_string()
        };
        self.sinks.emit(level, &origin, &message, &visitor.fields);
    }
}

/// An event's message and its other fields as `name=value`, each with secrets and paths taken out.
#[derive(Default)]
struct EntryVisitor {
    message: String,
    fields: String,
    /// The event is a library's: its domain names where it is from, and its count reads `×4`.
    native: bool,
    domain: String,
}

impl EntryVisitor {
    fn record_value(&mut self, field: &Field, value: String) {
        let name = field.name();
        let value = sanitize_field(name, &value);
        let field = match (name, self.native) {
            ("message", _) => {
                self.message = value;
                return;
            }
            ("domain", true) => {
                self.domain = value;
                return;
            }
            ("times", true) if value == "1" => return,
            ("times", true) => format!("×{value}"),
            _ => format!("{name}={value}"),
        };
        if !self.fields.is_empty() {
            self.fields.push(' ');
        }
        self.fields.push_str(&field);
    }
}

impl Visit for EntryVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_value(field, value.to_string());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.record_value(field, value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.record_value(field, format!("{value:?}"));
    }
}

/// A panic as a record's message: where it was, what it said, and how it got there.
fn panic_report(panic: &std::panic::PanicHookInfo<'_>) -> String {
    let thread = std::thread::current();
    let location = panic.location().map_or_else(
        || "an unknown place".to_string(),
        |location| {
            format!(
                "{}:{}:{}",
                summarize_path(location.file()),
                location.line(),
                location.column()
            )
        },
    );
    let message = panic
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    let mut report = sanitize_free_text(&format!(
        "thread {} panicked at {location}\n{message}\n{:?}",
        thread.name().unwrap_or("unnamed"),
        Backtrace::force_capture()
    ));
    report.truncate(report.floor_char_boundary(CRASH_REPORT_MAX_BYTES));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sinks(directory: &std::path::Path) -> Arc<Sinks> {
        Arc::new(Sinks {
            store: Store::new(directory.to_path_buf(), true),
            #[cfg(not(target_os = "android"))]
            stderr: stderr::Writer::new(std::io::sink()).0,
            #[cfg(not(target_os = "android"))]
            ansi: false,
            debug: AtomicBool::new(true),
            native: Mutex::default(),
        })
    }

    #[test]
    fn a_build_names_its_release_commit_and_package() {
        let release = Build::new(
            env!("CARGO_PKG_VERSION"),
            "v0.21.0-0-g067a19f",
            "Flatpak",
            Client::Gtk,
        );
        assert_eq!(
            release.line(),
            format!(
                "Rufin {} (067a19f), {}, Flatpak",
                env!("CARGO_PKG_VERSION"),
                app_identity::CHANNEL
            )
        );
        let development = Build::new(
            env!("CARGO_PKG_VERSION"),
            "v0.21.0-37-g067a19f-dirty\n",
            "",
            Client::Gtk,
        );
        assert_eq!(
            development.version_line(),
            format!("{} +37 (067a19f, modified)", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(development.package, "source build");
        assert_eq!(
            Build::new(env!("CARGO_PKG_VERSION"), "", "", Client::Headless).version_line(),
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(
            Build::new("0.21.0.37", "v0.21.0-37-g067a19f", "", Client::Gtk).version_line(),
            "0.21.0.37 (067a19f)"
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn stalled_stderr_does_not_block_the_log_or_shutdown() {
        use std::sync::mpsc;
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().to_path_buf(), true);
        store.open();
        let (reader, pipe) = std::io::pipe().unwrap();
        let (stderr, guard) = stderr::Writer::new(pipe);
        let sinks = Arc::new(Sinks {
            store: Arc::clone(&store),
            stderr,
            ansi: false,
            debug: AtomicBool::new(false),
            native: Mutex::default(),
        });
        let subscriber = Registry::default().with(Capture { sinks });
        let (finished, completion) = mpsc::channel();
        let closing = Arc::clone(&store);
        let producer = std::thread::spawn(move || {
            tracing::subscriber::with_default(subscriber, || {
                // Exceed the real pipe and stderr queue capacities without a reader.
                let message = "x".repeat(64 * 1024);
                for _ in 0..256 {
                    tracing::warn!("{message}");
                }
                tracing::error!("local log still available");
            });
            closing.close();
            drop(guard);
            finished.send(()).unwrap();
        });
        let result = completion.recv_timeout(Duration::from_secs(5));
        // Release the worker even if the assertion fails; don't leak a blocked writer.
        drop(reader);
        producer.join().unwrap();
        result.expect("stderr blocked the logging caller or shutdown");
        assert!(store.text().contains("local log still available"));
        assert!(
            std::fs::read_to_string(directory.path().join("rufin.log"))
                .unwrap()
                .contains("local log still available")
        );
    }

    #[test]
    fn records_keep_requests_private_and_leave_out_what_libraries_detail() {
        let directory = tempfile::tempdir().unwrap();
        let sinks = sinks(directory.path());
        let subscriber = Registry::default()
            .with(profile_filter(true))
            .with(Capture {
                sinks: Arc::clone(&sinks),
            });

        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!(target: "h2::codec", "transport frame");
            tracing::debug!(target: "ui::shell::shell::route", route = "Home", "navigate");
            tracing::debug!(target: "web", "request served");
            tracing::debug!(
                target: "sources",
                url = "https://private.test/Users/abc/Views?api_key=secret",
                username = "someone",
                "source URL"
            );
            tracing::debug!(
                target: "metadata_lookup",
                public_url = "https://coverartarchive.org/release/abc/front?size=250&token=secret",
                "public request"
            );
            let _span = tracing::debug_span!("upnp_poll", run = 3).entered();
            tracing::info!(target: "playback_cast::upnp", state = "PLAYING", "state changed");
        });

        let entries = sinks.store.updates(0).entries;
        let entry = |message: &str| {
            entries
                .iter()
                .find(|entry| entry.message == message)
                .unwrap_or_else(|| panic!("no entry says {message}"))
        };
        let navigate = entry("navigate");
        assert_eq!(navigate.level, Some(DiagnosticLevel::Debug));
        assert_eq!(navigate.origin, "ui::shell::shell::route");
        assert_eq!(navigate.fields, "route=Home");
        assert_eq!(entry("request served").origin, "web");
        assert_eq!(
            entry("source URL").fields,
            "url=https://<server>/Users/abc/Views?keys=api_key username=<user>"
        );
        assert_eq!(
            entry("public request").fields,
            "public_url=https://coverartarchive.org/release/abc/front?keys=size,token"
        );
        assert_eq!(
            entry("[upnp_poll] state changed").fields,
            "state=PLAYING run=3"
        );
        let text = sinks.store.text();
        assert!(!text.contains("transport frame"));
        assert!(!text.contains("private.test"));
        assert!(!text.contains("secret"));
        assert!(!text.contains("someone"));
    }

    #[test]
    fn a_library_message_that_repeats_is_recorded_as_its_count_doubles() {
        let directory = tempfile::tempdir().unwrap();
        let sinks = sinks(directory.path());
        let subscriber = Registry::default().with(Capture {
            sinks: Arc::clone(&sinks),
        });
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..5 {
                record_glib_log(
                    &sinks,
                    Some("Gdk"),
                    glib::LogLevel::Warning,
                    "swapchain is stale",
                );
            }
            record_glib_log(
                &sinks,
                Some("Gdk"),
                glib::LogLevel::Message,
                "loader message",
            );
        });
        let entries = sinks.store.updates(0).entries;
        let shown: Vec<_> = entries
            .iter()
            .map(|entry| (entry.origin.as_str(), entry.level, entry.fields.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("native::Gdk", Some(DiagnosticLevel::Warning), ""),
                ("native::Gdk", Some(DiagnosticLevel::Warning), "×2"),
                ("native::Gdk", Some(DiagnosticLevel::Warning), "×4"),
                ("native::Gdk", Some(DiagnosticLevel::Debug), ""),
            ]
        );
    }

    #[test]
    fn an_export_has_the_build_and_each_session_under_its_heading() {
        let directory = tempfile::tempdir().unwrap();
        let build = Build::new(
            env!("CARGO_PKG_VERSION"),
            "v0.21.0-0-g067a19f",
            "Flatpak",
            Client::Gtk,
        );
        let earlier = Store::new(directory.path().to_path_buf(), true);
        earlier.append(record::line(
            record::now(),
            DiagnosticLevel::Info,
            SESSION,
            "Rufin 0.20.0, Stable, Flatpak",
            "client=GTK",
        ));
        earlier.open();
        earlier.append(record::line(
            record::now(),
            DiagnosticLevel::Warning,
            "playback_gstreamer::engine",
            "output stalled",
            "run=14",
        ));
        earlier.flush();

        let sinks = sinks(directory.path());
        sinks.emit(DiagnosticLevel::Info, SESSION, &build.line(), "client=GTK");
        sinks.emit(DiagnosticLevel::Info, "rufin", "ready", "");
        let (filter, handle) = reload::Layer::<EnvFilter, Registry>::new(profile_filter(false));
        drop(filter);
        let diagnostics = Diagnostics {
            sinks,
            filter: handle,
            build,
            platform: OnceLock::new(),
        };
        let export = diagnostics.export(None, None);
        let mut lines = export.lines();
        assert_eq!(lines.next(), Some(diagnostics.build.line().as_str()));
        assert!(lines.next().unwrap().ends_with("2 sessions"));
        let headings: Vec<_> = export
            .lines()
            .filter(|line| line.starts_with("────"))
            .collect();
        assert_eq!(headings.len(), 2);
        assert!(headings[0].contains("  Rufin 0.20.0, Stable, Flatpak  (ended without shutdown) "));
        assert!(!headings[1].contains("Rufin"));
        assert!(export.contains("WARN   playback_gstreamer::engine  output stalled  run=14\n"));
        assert!(export.contains("info   rufin                       ready\n"));
        earlier.close();
    }
}
