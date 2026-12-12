//! The device's own clock time.
//!
//! GLib finds the device's zone everywhere but on Android, which keeps it where GLib does not
//! look and leaves GLib's local zone at UTC. There the C library tells how far the clocks are
//! from UTC, and the time is built in a zone of that offset.

/// `unix_seconds` as the device's clocks show it.
pub fn at(unix_seconds: i64) -> Option<glib::DateTime> {
    #[cfg(not(target_os = "android"))]
    {
        glib::DateTime::from_unix_local(unix_seconds).ok()
    }
    #[cfg(target_os = "android")]
    {
        let instant = time::OffsetDateTime::from_unix_timestamp(unix_seconds).ok()?;
        let offset = time::UtcOffset::local_offset_at(instant).ok()?;
        glib::DateTime::from_unix_utc(unix_seconds)
            .ok()?
            .to_timezone(&glib::TimeZone::from_offset(offset.whole_seconds()))
            .ok()
    }
}

/// What the device's clocks show now.
pub fn now() -> Option<glib::DateTime> {
    at(time::OffsetDateTime::now_utc().unix_timestamp())
}

/// How many seconds the device's clocks are ahead of UTC at `unix_seconds`.
pub fn offset_seconds(unix_seconds: i64) -> i32 {
    at(unix_seconds).map_or(0, |local| local.utc_offset().as_seconds() as i32)
}
