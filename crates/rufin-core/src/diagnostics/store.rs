//! The log's records: the recent ones in memory for a client to show, and all of them in a file
//! that grows by appending and is cut back to its newer half when it is full.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use super::record::{self, SESSION, STOPPED};
use super::redact::sanitize_free_text;
use super::{DiagnosticEntry, DiagnosticLevel, DiagnosticSession, DiagnosticUpdate};

pub(super) const BUFFER_MAX_BYTES: usize = 2 * 1024 * 1024;
/// The file is cut back to its newer half when it would grow past this.
const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
const LOG_FILE: &str = "rufin.log";
/// The logs of earlier launches that releases up to 0.21 kept beside the log.
const RELEASED_LOG_FILES: [&str; 2] = ["rufin.log.2", "rufin.log.1"];
/// How much of the session before this one a start reads back.
const PREVIOUS_SESSION_MAX_BYTES: u64 = 1024 * 1024;
/// Crash reports releases up to 0.21 kept beside the log.
const RELEASED_PANIC_FILES: [&str; 3] =
    ["rufin-panic.log.2", "rufin-panic.log.1", "rufin-panic.log"];
const FLUSH_WAIT: Duration = Duration::from_secs(2);

pub(super) struct Store {
    log_dir: PathBuf,
    ring: Mutex<Ring>,
    ready: Condvar,
    drained: Condvar,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[derive(Default)]
struct Ring {
    /// Each record's length, and whether it starts a session that ended without shutting down.
    records: VecDeque<(usize, bool)>,
    // Keep history together instead of retaining allocations from playback and decode workers.
    bytes: VecDeque<u8>,
    start: u64,
    written: u64,
    writing: bool,
    closed: bool,
}

impl Store {
    /// The log of `log_dir`, holding what the session before this one last logged. Nothing is
    /// written until [`Store::open`].
    pub(super) fn new(log_dir: PathBuf, sessions_shut_down: bool) -> Arc<Self> {
        let mut ring = Ring::default();
        let previous = previous_session(&log_dir);
        let cut_short = sessions_shut_down
            && previous
                .last()
                .and_then(|last| record::parse(last))
                .is_some_and(|last| !last.stops_session());
        for (index, text) in previous.into_iter().enumerate() {
            ring.append(text, index == 0 && cut_short);
        }
        ring.written = ring.end();
        Arc::new(Self {
            log_dir,
            ring: Mutex::new(ring),
            ready: Condvar::new(),
            drained: Condvar::new(),
            writer: Mutex::new(None),
        })
    }

    fn ring(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn append(&self, text: String) {
        let mut ring = self.ring();
        if !ring.closed {
            ring.append(text, false);
            self.ready.notify_one();
        }
    }

    /// Starts writing the log to its file, from the first record this session logged. Only the
    /// process that owns the profile does: a second launch hands over to it and leaves.
    pub(super) fn open(self: &Arc<Self>) {
        let mut writer = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        if writer.is_some() {
            return;
        }
        {
            let mut ring = self.ring();
            if ring.closed {
                return;
            }
            ring.writing = true;
            for report in released_crash_reports(&self.log_dir) {
                ring.append(report, false);
            }
            for name in RELEASED_LOG_FILES {
                let _ = fs::remove_file(self.log_dir.join(name));
            }
        }
        let store = Arc::clone(self);
        *writer = Some(
            std::thread::Builder::new()
                .name("diagnostic-file".into())
                .spawn(move || store.run())
                .expect("start diagnostic file writer"),
        );
    }

    /// Waits for the file to hold what is logged, for a process that is about to end.
    pub(super) fn flush(&self) {
        let mut ring = self.ring();
        let deadline = std::time::Instant::now() + FLUSH_WAIT;
        while ring.writing && ring.written < ring.end() {
            let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return;
            };
            ring = self
                .drained
                .wait_timeout(ring, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Ends the session: its last record is written and the file is closed.
    pub(super) fn close(&self) {
        {
            let mut ring = self.ring();
            if ring.writing {
                ring.append(
                    record::line(record::now(), DiagnosticLevel::Info, SESSION, STOPPED, ""),
                    false,
                );
            }
            ring.closed = true;
        }
        self.ready.notify_all();
        let writer = self.writer.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
    }

    pub(super) fn updates(&self, cursor: u64) -> DiagnosticUpdate {
        self.ring().updates(cursor)
    }

    /// The records in memory as the file keeps them, oldest first, each with whether it starts
    /// a session that ended without shutting down.
    pub(super) fn records(&self) -> Vec<(String, bool)> {
        let ring = self.ring();
        let text = ring.text(0);
        record::records(&text)
            .zip(&ring.records)
            .map(|(text, (_, cut_short))| (text.to_string(), *cut_short))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> String {
        self.ring().text(0)
    }

    fn run(&self) {
        let mut file = match LogFile::open(&self.log_dir) {
            Ok(file) => Some(file),
            Err(error) => {
                self.unavailable(&error);
                None
            }
        };
        loop {
            let (text, end) = {
                let mut ring = self.ring();
                while ring.written == ring.end() && !ring.closed {
                    ring = self.ready.wait(ring).unwrap_or_else(|p| p.into_inner());
                }
                if ring.written == ring.end() {
                    ring.writing = false;
                    self.drained.notify_all();
                    return;
                }
                if ring.written < ring.start {
                    ring.append(
                        record::line(
                            record::now(),
                            DiagnosticLevel::Warning,
                            "rufin::diagnostics",
                            "older records were left out while the file writer was busy",
                            "",
                        ),
                        false,
                    );
                }
                (ring.text(ring.written), ring.end())
            };
            if let Some(log) = &mut file
                && let Err(error) =
                    record::records(&text).try_for_each(|record| log.append(record.as_bytes()))
            {
                file = None;
                self.unavailable(&error);
            }
            self.ring().written = end;
            self.drained.notify_all();
        }
    }

    fn unavailable(&self, error: &io::Error) {
        self.ring().append(
            record::line(
                record::now(),
                DiagnosticLevel::Warning,
                "rufin::diagnostics",
                &sanitize_free_text(&format!("the log file is unavailable: {error}")),
                "",
            ),
            false,
        );
    }
}

impl Ring {
    #[expect(
        clippy::string_slice,
        reason = "the buffer boundary is advanced to a UTF-8 character boundary before slicing"
    )]
    fn append(&mut self, mut text: String, cut_short: bool) {
        if text.len() > BUFFER_MAX_BYTES {
            let mut start = text.len() - BUFFER_MAX_BYTES;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text = text[start..].to_string();
        }
        while self.bytes.len() + text.len() > BUFFER_MAX_BYTES {
            let Some((bytes, _)) = self.records.pop_front() else {
                break;
            };
            self.bytes.drain(..bytes);
            self.start += bytes as u64;
        }
        self.bytes.extend(text.bytes());
        self.records.push_back((text.len(), cut_short));
    }

    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    /// The log's text from a cursor, as the log file holds it.
    fn text(&self, cursor: u64) -> String {
        let skip = cursor
            .saturating_sub(self.start)
            .min(self.bytes.len() as u64) as usize;
        String::from_utf8(self.bytes.range(skip..).copied().collect())
            .expect("diagnostic cursors end at UTF-8 boundaries")
    }

    fn updates(&self, cursor: u64) -> DiagnosticUpdate {
        let mut entries = Vec::new();
        let mut offset = 0;
        for (bytes, cut_short) in &self.records {
            let position = self.start + offset as u64;
            let record = offset..offset + bytes;
            offset = record.end;
            if position < cursor {
                continue;
            }
            let text = String::from_utf8(self.bytes.range(record).copied().collect())
                .expect("diagnostic records end at UTF-8 boundaries");
            entries.push(match record::parse(&text) {
                Some(parsed) => DiagnosticEntry {
                    position,
                    time_millis: (parsed.time.unix_timestamp_nanos() / 1_000_000).max(0) as u64,
                    level: Some(parsed.level),
                    origin: parsed.origin.to_string(),
                    session: parsed.starts_session().then(|| DiagnosticSession {
                        build: parsed.message.clone(),
                        cut_short: *cut_short,
                    }),
                    fields: parsed.fields.to_string(),
                    message: parsed.message,
                },
                None => DiagnosticEntry {
                    position,
                    time_millis: 0,
                    level: None,
                    origin: String::new(),
                    message: text.trim_end().to_string(),
                    fields: String::new(),
                    session: None,
                },
            });
        }
        DiagnosticUpdate {
            end: self.end(),
            start: self.start,
            entries,
        }
    }
}

/// What the session before this one last logged, from its first record where the file still
/// has it within reach.
fn previous_session(log_dir: &Path) -> Vec<String> {
    let text = tail(&log_dir.join(LOG_FILE), PREVIOUS_SESSION_MAX_BYTES);
    let records: Vec<&str> = record::records(&text).collect();
    let first = records
        .iter()
        .rposition(|text| record::parse(text).is_some_and(|record| record.starts_session()))
        .unwrap_or(0);
    let mut session: Vec<String> = records[first..]
        .iter()
        .map(|text| (*text).to_string())
        .collect();
    // A session longer than what is read back still gets a heading, at its first record here.
    if let Some(time) = session
        .first()
        .and_then(|text| record::parse(text))
        .filter(|record| !record.starts_session())
        .map(|record| record.time)
    {
        session.insert(
            0,
            record::line(time, DiagnosticLevel::Info, SESSION, "", ""),
        );
    }
    session
}

/// The end of a file as whole records. A file that cannot be read has none.
#[expect(
    clippy::string_slice,
    reason = "the text is cut after an ASCII line break"
)]
fn tail(path: &Path, bytes: u64) -> String {
    let read = || -> io::Result<(Vec<u8>, bool)> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let from = length.saturating_sub(bytes);
        file.seek(SeekFrom::Start(from))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        Ok((tail, from > 0))
    };
    let Ok((tail, cut)) = read() else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&tail);
    if !cut {
        return text.into_owned();
    }
    // What is left of the record the cut went through is not a record.
    let mut rest = &text[..];
    loop {
        let Some(line) = rest.find('\n') else {
            return String::new();
        };
        rest = &rest[line + 1..];
        if !rest.starts_with('\t') {
            return rest.to_string();
        }
    }
}

/// The crash reports an earlier release left beside the log, as records; their files are removed.
fn released_crash_reports(log_dir: &Path) -> Vec<String> {
    let mut records = Vec::new();
    for name in RELEASED_PANIC_FILES {
        let path = log_dir.join(name);
        let Ok(report) = fs::read_to_string(&path) else {
            continue;
        };
        records.push(record::line(
            record::now(),
            DiagnosticLevel::Error,
            "rufin::panic",
            &format!(
                "crash report of an earlier release\n{}",
                sanitize_free_text(&report)
            ),
            "",
        ));
        let _ = fs::remove_file(path);
    }
    records
}

struct LogFile {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
}

impl LogFile {
    fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let path = directory.join(LOG_FILE);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            bytes: file.metadata()?.len(),
            file: Some(file),
            path,
        })
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write as _;

        if bytes.is_empty() {
            return Ok(());
        }
        if self.bytes > 0 && self.bytes.saturating_add(bytes.len() as u64) > LOG_MAX_BYTES {
            self.file = None;
            let newer = tail(&self.path, LOG_MAX_BYTES / 2);
            // The newer half takes the file's place in one step: a crash here leaves one of the two.
            let half = self.path.with_extension("log.half");
            fs::write(&half, &newer)?;
            fs::rename(&half, &self.path)?;
            self.file = Some(OpenOptions::new().append(true).open(&self.path)?);
            self.bytes = newer.len() as u64;
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("log file is unavailable"));
        };
        file.write_all(bytes)?;
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logged(text: &str) -> String {
        record::line(record::now(), DiagnosticLevel::Info, "test", text, "")
    }

    fn kept(directory: &Path) -> String {
        fs::read_to_string(directory.join(LOG_FILE)).unwrap_or_default()
    }

    #[test]
    fn the_one_file_keeps_sessions_in_order_and_drops_its_older_half_when_full() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("rufin.log.1"), "an earlier launch").unwrap();
        for session in 0..5 {
            let store = Store::new(directory.path().to_path_buf(), true);
            store.append(record::line(
                record::now(),
                DiagnosticLevel::Info,
                SESSION,
                &format!("Rufin {session}"),
                "",
            ));
            store.open();
            std::thread::scope(|scope| {
                for producer in 0..4 {
                    let store = Arc::clone(&store);
                    scope.spawn(move || {
                        for index in 0..64 {
                            store.append(logged(&format!(
                                "{producer}:{index}:{}",
                                "x".repeat(4096)
                            )));
                        }
                    });
                }
            });
            store.close();
            // What memory holds last is what the file holds last.
            let text = store.text();
            assert!(kept(directory.path()).ends_with(text.get(text.len() - 64 * 1024..).unwrap()));
        }
        let kept = kept(directory.path());
        assert!(kept.len() as u64 <= LOG_MAX_BYTES);
        let sessions: Vec<_> = record::records(&kept)
            .filter_map(record::parse)
            .filter(|record| record.origin == SESSION)
            .map(|record| record.message)
            .collect();
        // The first sessions went with the older half; the rest are whole and in order.
        assert!(!sessions.contains(&"Rufin 0".to_string()));
        assert!(sessions.ends_with(&[
            "Rufin 3".to_string(),
            STOPPED.to_string(),
            "Rufin 4".to_string(),
            STOPPED.to_string()
        ]));
        let files: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(files, [LOG_FILE]);
    }

    #[test]
    fn a_second_launch_leaves_the_file_alone_and_a_cut_session_is_told() {
        let directory = tempfile::tempdir().unwrap();
        let first = Store::new(directory.path().to_path_buf(), true);
        first.append(record::line(
            record::now(),
            DiagnosticLevel::Info,
            SESSION,
            "Rufin 1",
            "",
        ));
        first.open();
        first.append(logged("playing"));
        first.flush();
        let before = kept(directory.path());

        // A launch that hands over to the running app logs without opening the file.
        let second = Store::new(directory.path().to_path_buf(), true);
        second.append(logged("handed over"));
        second.close();
        assert_eq!(kept(directory.path()), before);

        // The first never shut down: the next start shows its records under a heading that says so.
        let next = Store::new(directory.path().to_path_buf(), true);
        let entries = next.updates(0).entries;
        assert_eq!(entries.len(), 2);
        let session = entries[0].session.as_ref().unwrap();
        assert_eq!(session.build, "Rufin 1");
        assert!(session.cut_short);
        assert_eq!(entries[1].message, "playing");
        first.close();
        let after = Store::new(directory.path().to_path_buf(), true);
        assert!(
            !after.updates(0).entries[0]
                .session
                .as_ref()
                .unwrap()
                .cut_short
        );
    }

    #[test]
    fn a_file_that_cannot_be_written_is_told_in_the_log() {
        let directory = tempfile::tempdir().unwrap();
        // A directory where the file belongs fails on every platform.
        fs::create_dir(directory.path().join(LOG_FILE)).unwrap();
        let store = Store::new(directory.path().to_path_buf(), true);
        store.open();
        store.append(logged("still shown"));
        store.close();
        let text = store.text();
        assert!(text.contains("still shown"));
        assert!(text.contains("the log file is unavailable"));
    }

    #[test]
    fn memory_keeps_a_bounded_tail() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().to_path_buf(), true);
        store.append(logged(&"猫".repeat(BUFFER_MAX_BYTES / 3)));
        let first = store.updates(0);
        store.append(logged("tail"));
        let update = store.updates(first.end);
        assert_eq!(update.entries.len(), 1);
        assert_eq!(update.entries[0].message, "tail");
        assert_eq!(update.start, first.end);
        assert!(store.ring().bytes.len() <= BUFFER_MAX_BYTES);
    }

    #[test]
    fn crash_reports_of_an_earlier_release_become_records() {
        let directory = tempfile::tempdir().unwrap();
        let report = directory.path().join("rufin-panic.log.1");
        fs::write(&report, "panic at /home/example/Rufin/src/main.rs:20").unwrap();
        let store = Store::new(directory.path().to_path_buf(), true);
        store.open();
        store.close();
        let kept = kept(directory.path());
        assert!(kept.contains("crash report of an earlier release"));
        assert!(kept.contains("<local>/main.rs:20"));
        assert!(!report.exists());
    }
}
