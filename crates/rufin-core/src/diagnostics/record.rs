//! One record of the log: how the file keeps it, and how it reads in a terminal or an export.
//!
//! The file keeps a record as `time`, `level`, `origin`, `message` and `fields` with a tab between
//! them. A message of several lines goes on, each further line after a tab of its own, so a line
//! that starts without one starts a record.

use std::fmt::Write as _;
use std::sync::Mutex;

use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use super::DiagnosticLevel;

/// Where a session's first and last records are from.
pub(super) const SESSION: &str = "rufin::session";
/// What a session's last record says.
pub(super) const STOPPED: &str = "stopped";

/// Where the message starts in a row: under it go a record's further lines.
const ROW_INDENT: usize = 21;
const ORIGIN_WIDTH: usize = 26;

pub(super) struct Parsed<'a> {
    pub time: OffsetDateTime,
    pub level: DiagnosticLevel,
    pub origin: &'a str,
    pub message: String,
    pub fields: &'a str,
}

impl Parsed<'_> {
    pub(super) fn starts_session(&self) -> bool {
        self.origin == SESSION && self.message != STOPPED
    }

    pub(super) fn stops_session(&self) -> bool {
        self.origin == SESSION && self.message == STOPPED
    }
}

impl DiagnosticLevel {
    fn stored(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    /// Warnings and errors are in capitals, so they stand out in plain text.
    fn shown(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warning => "WARN",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// The local time now. The offset is looked up once a minute.
pub(super) fn now() -> OffsetDateTime {
    static OFFSET: Mutex<(i64, i32)> = Mutex::new((i64::MIN, 0));
    let now = OffsetDateTime::now_utc();
    let minute = now.unix_timestamp().div_euclid(60);
    let seconds = {
        let mut offset = OFFSET.lock().unwrap_or_else(|p| p.into_inner());
        if offset.0 != minute {
            *offset = (minute, local_offset_seconds(now.unix_timestamp()));
        }
        offset.1
    };
    now.to_offset(UtcOffset::from_whole_seconds(seconds).unwrap_or(UtcOffset::UTC))
}

#[cfg(not(target_os = "android"))]
fn local_offset_seconds(unix: i64) -> i32 {
    glib::DateTime::from_unix_local(unix).map_or(0, |local| local.utc_offset().as_seconds() as i32)
}

/// Android keeps its time zone where GLib does not look; its C library knows it.
#[cfg(target_os = "android")]
#[allow(
    unsafe_code,
    reason = "the C library's local time has no safe binding here"
)]
fn local_offset_seconds(unix: i64) -> i32 {
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: `localtime_r` writes only the `tm` it is given, which is read once it says it
    // filled it.
    unsafe {
        if libc::localtime_r(&(unix as libc::time_t), local.as_mut_ptr()).is_null() {
            return 0;
        }
        local.assume_init().tm_gmtoff as i32
    }
}

/// A record as the file keeps it.
pub(super) fn line(
    time: OffsetDateTime,
    level: DiagnosticLevel,
    origin: &str,
    message: &str,
    fields: &str,
) -> String {
    let offset = time.offset();
    let mut line = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}{:02}:{:02}\t{}\t",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
        time.millisecond(),
        if offset.is_negative() { '-' } else { '+' },
        offset.whole_hours().unsigned_abs(),
        offset.minutes_past_hour().unsigned_abs(),
        level.stored(),
    );
    let plain = |text: &str| text.replace(['\t', '\r'], " ");
    line.push_str(&plain(origin).replace('\n', " "));
    line.push('\t');
    line.push_str(&plain(message.trim_end()).replace('\n', "\n\t"));
    line.push('\t');
    line.push_str(&plain(fields).replace('\n', " "));
    line.push('\n');
    line
}

/// The record a kept line holds; `None` for text that is not a record of this format.
pub(super) fn parse(text: &str) -> Option<Parsed<'_>> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let mut parts = text.splitn(4, '\t');
    let time = OffsetDateTime::parse(parts.next()?, &Rfc3339).ok()?;
    let level = match parts.next()? {
        "error" => DiagnosticLevel::Error,
        "warn" => DiagnosticLevel::Warning,
        "info" => DiagnosticLevel::Info,
        "debug" => DiagnosticLevel::Debug,
        "trace" => DiagnosticLevel::Trace,
        _ => return None,
    };
    let origin = parts.next()?;
    let (message, fields) = parts.next()?.rsplit_once('\t')?;
    Some(Parsed {
        time,
        level,
        origin,
        message: message.replace("\n\t", "\n"),
        fields,
    })
}

/// The records of kept text, each with the lines it goes on for.
#[expect(
    clippy::string_slice,
    reason = "a record ends after an ASCII line break"
)]
pub(super) fn records(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut end = 0;
        loop {
            end += rest[end..]
                .find('\n')
                .map_or(rest.len() - end, |line| line + 1);
            if end >= rest.len() || !rest[end..].starts_with('\t') {
                break;
            }
        }
        let (record, after) = rest.split_at(end);
        rest = after;
        Some(record)
    })
}

/// A record as a row: the time, the level, where it is from, the message and its values, and
/// the message's further lines under it.
pub(super) fn row(out: &mut String, record: &Parsed<'_>, ansi: bool) {
    let time = record.time;
    let mut lines = record.message.split('\n');
    // A terminal shows what went wrong in colour and the detail dimmed.
    let (colour, plain) = match record.level {
        _ if !ansi => ("", ""),
        DiagnosticLevel::Error => ("\u{1b}[31m", "\u{1b}[0m"),
        DiagnosticLevel::Warning => ("\u{1b}[33m", "\u{1b}[0m"),
        DiagnosticLevel::Info => ("", ""),
        DiagnosticLevel::Debug | DiagnosticLevel::Trace => ("\u{1b}[2m", "\u{1b}[0m"),
    };
    let _ = write!(
        out,
        "{:02}:{:02}:{:02}.{:03}  {colour}{:<5}{plain}  {:<ORIGIN_WIDTH$}  {}",
        time.hour(),
        time.minute(),
        time.second(),
        time.millisecond(),
        record.level.shown(),
        record.origin,
        lines.next().unwrap_or_default(),
    );
    if !record.fields.is_empty() {
        out.push_str("  ");
        out.push_str(record.fields);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\n');
    for line in lines {
        let _ = writeln!(out, "{:ROW_INDENT$}{line}", "");
    }
}

/// A day and time as a heading names it: `Mon 7 Dec 2026, 21:10`.
pub(super) fn day_and_time(time: OffsetDateTime) -> String {
    let weekday = time.weekday().to_string();
    let month = time.month().to_string();
    format!(
        "{} {} {} {}, {:02}:{:02}",
        weekday.get(..3).unwrap_or(&weekday),
        time.day(),
        month.get(..3).unwrap_or(&month),
        time.year(),
        time.hour(),
        time.minute()
    )
}

/// An offset as a heading names it: `UTC+03:00`.
pub(super) fn offset_name(offset: UtcOffset) -> String {
    format!(
        "UTC{}{:02}:{:02}",
        if offset.is_negative() { '-' } else { '+' },
        offset.whole_hours().unsigned_abs(),
        offset.minutes_past_hour().unsigned_abs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_of_several_lines_reads_back_as_it_was_logged() {
        let time = OffsetDateTime::from_unix_timestamp(1_796_780_646)
            .unwrap()
            .to_offset(UtcOffset::from_hms(3, 0, 0).unwrap());
        let kept = [
            line(
                time,
                DiagnosticLevel::Error,
                "rufin::panic",
                "first\nsecond\tline\n",
                "run=3",
            ),
            line(time, DiagnosticLevel::Info, "ui", "next", ""),
            "text from an earlier release\n".to_string(),
        ]
        .concat();
        let records: Vec<_> = records(&kept).collect();
        assert_eq!(records.len(), 3);
        let first = parse(records[0]).unwrap();
        assert_eq!(first.time, time);
        assert_eq!(first.level, DiagnosticLevel::Error);
        assert_eq!(first.origin, "rufin::panic");
        assert_eq!(first.message, "first\nsecond line");
        assert_eq!(first.fields, "run=3");
        assert_eq!(parse(records[1]).unwrap().message, "next");
        assert!(parse(records[2]).is_none());
        let mut shown = String::new();
        row(&mut shown, &first, false);
        assert_eq!(
            shown,
            format!(
                "{:02}:{:02}:{:02}.000  ERROR  rufin::panic                first  run=3\n{:21}second line\n",
                time.hour(),
                time.minute(),
                time.second(),
                ""
            )
        );
    }
}
