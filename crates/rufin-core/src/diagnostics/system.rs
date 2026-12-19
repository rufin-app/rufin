//! What a shared log says about the system Rufin runs on and how playback is set up. It names
//! no host, address, account, path or device: only kinds, versions, counts and choices.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use library::{AudioQuality, SourceKind};
use playback::{
    LoudnessNormalization, LoudnessNormalizationScope, PlaybackOutput, PlaybackTransitionMode,
    ReceiverCodec, RemoteOutputProtocol, VolumeScale,
};

use crate::runtime::ProductHandles;

/// Where a row's value starts, after its label.
const VALUE_COLUMN: usize = 16;

/// What a client knows of the system it runs on, which the core cannot read for itself.
#[derive(Clone, Debug, Default)]
pub struct Platform {
    /// The system's name and release, where the client is the one that is told it.
    pub os: Option<String>,
    /// The model of the device, where it has one.
    pub device: Option<String>,
    /// The desktop and how it shows windows: `niri, Wayland`.
    pub desktop: Option<String>,
    /// The client's own libraries with their versions.
    pub libraries: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SystemInformation {
    pub groups: Vec<InformationGroup>,
}

#[derive(Clone, Debug)]
pub struct InformationGroup {
    pub title: String,
    pub rows: Vec<InformationRow>,
}

/// A label and its value. A value of several lines has what belongs to the first on the next.
#[derive(Clone, Debug)]
pub struct InformationRow {
    pub label: String,
    pub lines: Vec<String>,
}

impl SystemInformation {
    /// The groups as an export has them, each under its name with the values in one column.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for group in &self.groups {
            if !text.is_empty() {
                text.push('\n');
            }
            let _ = writeln!(text, "{}", group.title.to_uppercase());
            for row in &group.rows {
                let mut label = row.label.as_str();
                for line in &row.lines {
                    let _ = writeln!(text, "  {label:<width$}{line}", width = VALUE_COLUMN - 2);
                    label = "";
                }
            }
        }
        text
    }
}

fn row(label: &str, parts: impl IntoIterator<Item = String>) -> InformationRow {
    InformationRow {
        label: label.to_string(),
        lines: vec![join(parts)],
    }
}

fn join(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().collect::<Vec<_>>().join(", ")
}

fn on(name: &str, enabled: bool) -> String {
    format!("{name} {}", if enabled { "on" } else { "off" })
}

/// The system information of the running Rufin.
pub fn system_information(products: &ProductHandles) -> SystemInformation {
    SystemInformation {
        groups: vec![
            InformationGroup {
                title: "System".to_string(),
                rows: system(&products.diagnostics.platform()),
            },
            InformationGroup {
                title: "Playback".to_string(),
                rows: playback(products),
            },
            InformationGroup {
                title: "Library".to_string(),
                rows: library(products),
            },
        ],
    }
}

fn system(platform: &Platform) -> Vec<InformationRow> {
    let os = platform.os.clone().unwrap_or_else(|| {
        // A Flatpak sees its runtime's release; the host's is what the report is about.
        ["/run/host/os-release", "/etc/os-release"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .and_then(|release| {
                release.lines().find_map(|line| {
                    Some(
                        line.strip_prefix("PRETTY_NAME=")?
                            .trim_matches('"')
                            .to_string(),
                    )
                })
            })
            .or_else(|| glib::os_info("PRETTY_NAME").map(Into::into))
            .unwrap_or_else(|| std::env::consts::OS.to_string())
    });
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .and_then(|release| Some(format!("kernel {}", release.trim().split('-').next()?)));
    let mut rows = vec![row(
        "OS",
        [Some(os), kernel, Some(std::env::consts::ARCH.to_string())]
            .into_iter()
            .flatten(),
    )];
    if let Some(device) = &platform.device {
        rows.push(row("Device", [device.clone()]));
    }
    if let Some(desktop) = &platform.desktop {
        rows.push(row("Desktop", [desktop.clone()]));
    }
    rows.push(row(
        "Libraries",
        std::iter::once(audio_processing::gstreamer_version()).chain(platform.libraries.clone()),
    ));
    rows
}

fn playback(products: &ProductHandles) -> Vec<InformationRow> {
    let settings = products.settings.load().playback.clone();
    let output = match products.playback.playback_output() {
        PlaybackOutput::Stream(stream) => row(
            "Output",
            [match stream.kind {
                playback::StreamKind::Browser => "browser stream",
                playback::StreamKind::Renderer => "UPnP live stream",
            }
            .to_string()],
        ),
        PlaybackOutput::Remote(remote) => row(
            "Output",
            [match remote.protocol {
                RemoteOutputProtocol::Upnp => "UPnP",
                RemoteOutputProtocol::GoogleCast => "Google Cast",
                RemoteOutputProtocol::PlexCompanion => "Plex",
                RemoteOutputProtocol::RufinConnect => "Rufin Connect",
            }
            .to_string()],
        ),
        PlaybackOutput::Local => {
            let mut output = row(
                "Output",
                [
                    match settings.audio_output {
                        Some(_) => "chosen device",
                        None => "system default",
                    }
                    .to_string(),
                    on("bit-perfect", settings.bit_perfect()),
                ],
            );
            if let Some(id) = settings
                .audio_output
                .as_deref()
                .filter(|_| settings.bit_perfect())
            {
                let options = settings.bit_perfect_options(id);
                let rates = options
                    .left_out_rates
                    .iter()
                    .map(|rate| format!("{} kHz", f64::from(*rate) / 1000.0))
                    .collect::<Vec<_>>();
                let codecs = options
                    .receiver_codecs
                    .iter()
                    .map(|codec| match codec {
                        ReceiverCodec::Ac3 => "AC-3",
                        ReceiverCodec::Eac3 => "E-AC-3",
                        ReceiverCodec::Dts => "DTS",
                    })
                    .collect::<Vec<_>>();
                // Each option has its own line: two of them are lists themselves.
                output.lines.extend(
                    [
                        (!rates.is_empty()).then(|| format!("skips {}", rates.join(", "))),
                        Some(format!("lock delay {} ms", options.lock_delay_ms)),
                        (!codecs.is_empty()).then(|| format!("passthrough {}", codecs.join(", "))),
                        options.dop.then(|| "DSD as DoP".to_owned()),
                    ]
                    .into_iter()
                    .flatten(),
                );
            }
            output
        }
    };
    let processing = products.playback.equalizer_view(String::new());
    let balance = (processing.balance * 100.0).round();
    let (volume, muted) = products
        .playback
        .updates
        .current()
        .map_or((settings.volume, settings.muted), |view| {
            (view.controls.volume, view.controls.muted)
        });
    vec![
        output,
        row(
            "Processing",
            [
                on("equalizer", processing.enabled),
                on("crossfeed", processing.crossfeed),
                match balance {
                    balance if balance < 0.0 => format!("balance {} % left", -balance),
                    balance if balance > 0.0 => format!("balance {balance} % right"),
                    _ => "balance centered".to_string(),
                },
                on("mono", processing.mono),
            ],
        ),
        row(
            "Loudness",
            match settings.loudness_normalization {
                LoudnessNormalization::Off => vec!["off".to_string()],
                mode => vec![
                    match mode {
                        LoudnessNormalization::EbuR128 => "EBU R128",
                        _ => "ReplayGain",
                    }
                    .to_string(),
                    match settings.loudness_normalization_scope {
                        LoudnessNormalizationScope::Track => "track",
                        LoudnessNormalizationScope::Album => "album",
                    }
                    .to_string(),
                    format!("{} LUFS", settings.ebu_r128_target_lufs).replace('-', "−"),
                ],
            },
        ),
        row(
            "Transitions",
            [
                Some(match settings.transition_mode {
                    PlaybackTransitionMode::Off => "crossfade off".to_string(),
                    PlaybackTransitionMode::Fixed => {
                        format!("fixed crossfade {} s", settings.crossfade_seconds)
                    }
                    PlaybackTransitionMode::Adaptive => {
                        format!("adaptive crossfade up to {} s", settings.crossfade_seconds)
                    }
                }),
                (settings.transition_mode != PlaybackTransitionMode::Off
                    && settings.skip_same_album_crossfade)
                    .then(|| "not within an album".to_string()),
                (settings.skip_silence_between_tracks)
                    .then(|| "silence skipped between tracks".to_string()),
                Some(on("fade on pause", settings.audio_fade_on_status_change)),
            ]
            .into_iter()
            .flatten(),
        ),
        row(
            "Speed",
            [
                format!("{}×", settings.playback_rate),
                if settings.preserve_pitch {
                    "pitch preserved"
                } else {
                    "pitch follows speed"
                }
                .to_string(),
            ],
        ),
        row(
            "Streaming",
            [
                match settings.stream_quality {
                    AudioQuality::Original => "original quality".to_string(),
                    AudioQuality::Transcoded(encoding) => match encoding.bitrate_kbps {
                        Some(rate) => format!("{} {rate} kbps", encoding.codec.label()),
                        None => encoding.codec.label().to_string(),
                    },
                },
                if settings.stream_cache_enabled {
                    format!("cache {} GB", settings.stream_cache_gigabytes)
                } else {
                    "cache off".to_string()
                },
            ],
        ),
        row(
            "Volume",
            [
                format!("{} %", (volume * 100.0).round()),
                match settings.volume_scale {
                    VolumeScale::Perceptual => "perceptual",
                    VolumeScale::Linear => "linear",
                }
                .to_string(),
                if muted { "muted" } else { "not muted" }.to_string(),
            ],
        ),
        row(
            "Skipping",
            [if settings.skip_unplayable_tracks {
                "unplayable tracks skipped"
            } else {
                "stops at an unplayable track"
            }
            .to_string()],
        ),
    ]
}

fn library(products: &ProductHandles) -> Vec<InformationRow> {
    let stored = products.settings.file().load();
    let mut kinds = BTreeSet::new();
    let mut tracks = 0;
    for source in &stored.sources.configured {
        let kind = match source.configuration.source_kind() {
            Some(SourceKind::Local) => "Local",
            Some(SourceKind::Webdav) => "WebDAV",
            Some(SourceKind::Smb) => "SMB",
            Some(SourceKind::Jellyfin) => "Jellyfin",
            Some(SourceKind::Emby) => "Emby",
            Some(SourceKind::Plex) => "Plex",
            Some(SourceKind::Navidrome) => "Navidrome",
            Some(SourceKind::Subsonic) => "Subsonic",
            Some(SourceKind::Musid) => "Musid",
            Some(SourceKind::Peer) => "Musid Connect",
            None => "other",
        };
        kinds.insert(kind.to_string());
        tracks += products
            .source
            .cached_source_counts(&source.configuration.source_id)
            .map_or(0, |(_albums, tracks)| tracks);
    }
    let connect = products.connect.status();
    let paired = connect
        .devices
        .iter()
        .filter(|device| device.enrolled)
        .count();
    vec![
        row(
            "Sources",
            if kinds.is_empty() {
                vec!["none".to_string()]
            } else {
                kinds.into_iter().collect()
            },
        ),
        row("Tracks", [about(tracks)]),
        row("Store", [library::STORE_VERSION.to_string()]),
        row(
            "Connect",
            if connect.settings.enabled {
                vec![
                    "on".to_string(),
                    format!(
                        "{paired} paired {}",
                        if paired == 1 { "device" } else { "devices" }
                    ),
                ]
            } else {
                vec!["off".to_string()]
            },
        ),
    ]
}

/// A count to two figures, as a report needs it: `about 42,000`.
fn about(count: usize) -> String {
    let mut step = 1;
    while count / step >= 100 {
        step *= 10;
    }
    let rounded = (count + step / 2) / step * step;
    let digits = rounded.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if rounded == count {
        grouped
    } else {
        format!("about {grouped}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_told_to_two_figures() {
        assert_eq!(about(0), "0");
        assert_eq!(about(87), "87");
        assert_eq!(about(4200), "4,200");
        assert_eq!(about(41_873), "about 42,000");
        assert_eq!(about(1_234_567), "about 1,200,000");
    }

    #[test]
    fn groups_read_as_one_column_of_values() {
        let information = SystemInformation {
            groups: vec![InformationGroup {
                title: "Playback".to_string(),
                rows: vec![
                    InformationRow {
                        label: "Output".to_string(),
                        lines: vec![
                            "chosen device, bit-perfect on".to_string(),
                            "lock delay 500 ms".to_string(),
                        ],
                    },
                    row("Speed", ["1×".to_string(), "pitch preserved".to_string()]),
                ],
            }],
        };
        assert_eq!(
            information.text(),
            "PLAYBACK\n  Output        chosen device, bit-perfect on\n                lock delay 500 ms\n  Speed         1×, pitch preserved\n"
        );
    }
}
