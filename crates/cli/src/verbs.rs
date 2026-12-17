use serde_json::{Value, json};

/// One command of `rufin` for a running Rufin.
pub struct Verb {
    pub name: &'static str,
    pub arguments: &'static str,
    pub does: &'static str,
}

pub const VERBS: &[Verb] = &[
    Verb {
        name: "play",
        arguments: "[[--album|--artist|--lyrics] SEARCH]",
        does: "Play, or play the first track, album or artist a search finds",
    },
    Verb {
        name: "pause",
        arguments: "",
        does: "Pause",
    },
    Verb {
        name: "toggle",
        arguments: "",
        does: "Play or pause",
    },
    Verb {
        name: "stop",
        arguments: "",
        does: "Stop",
    },
    Verb {
        name: "next",
        arguments: "",
        does: "Skip to the next track",
    },
    Verb {
        name: "previous",
        arguments: "",
        does: "Go back a track",
    },
    Verb {
        name: "seek",
        arguments: "TIME|+SECONDS|-SECONDS",
        does: "Go to a position such as 1:30, or forward or back from here",
    },
    Verb {
        name: "volume",
        arguments: "PERCENT|+PERCENT|-PERCENT",
        does: "Set the volume, or raise or lower it",
    },
    Verb {
        name: "mute",
        arguments: "on|off|toggle",
        does: "Mute or unmute",
    },
    Verb {
        name: "shuffle",
        arguments: "on|off|toggle",
        does: "Turn shuffle on or off",
    },
    Verb {
        name: "repeat",
        arguments: "off|one|all|cycle",
        does: "Choose what repeats",
    },
    Verb {
        name: "auto-dj",
        arguments: "on|off|toggle",
        does: "Turn Auto DJ on or off",
    },
    Verb {
        name: "sleep",
        arguments: "MINUTES|off",
        does: "Pause after so many minutes",
    },
    Verb {
        name: "favorite",
        arguments: "on|off|toggle",
        does: "Favorite the current track",
    },
    Verb {
        name: "rate",
        arguments: "STARS",
        does: "Rate the current track from 0.5 to 5 stars; 0 takes the rating away",
    },
    Verb {
        name: "queue",
        arguments: "[clear|--json]",
        does: "Show the queue, or clear it",
    },
    Verb {
        name: "jump",
        arguments: "ROW",
        does: "Play a row of the queue, numbered as `rufin queue` lists it",
    },
    Verb {
        name: "mix",
        arguments: "",
        does: "Play a Mix as it was last set",
    },
    Verb {
        name: "radio",
        arguments: "",
        does: "Play radio from the current track",
    },
    Verb {
        name: "equalizer",
        arguments: "[PRESET|on|off]",
        does: "List the equalizer's presets, switch to one, or turn it on or off",
    },
    Verb {
        name: "output",
        arguments: "[NAME|default]",
        does: "List the audio outputs, or switch to one",
    },
    Verb {
        name: "lyrics",
        arguments: "",
        does: "Show the current track's lyrics",
    },
    Verb {
        name: "search",
        arguments: "[--lyrics] [--json] SEARCH",
        does: "List the tracks, albums and artists a search finds",
    },
    Verb {
        name: "status",
        arguments: "[--json]",
        does: "Show what plays",
    },
    Verb {
        name: "api",
        arguments: "METHOD PATH [JSON]",
        does: "Call a route of the HTTP API; `rufin api GET /api` lists them",
    },
];

pub(crate) fn find(name: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|verb| verb.name == name)
}

/// What `rufin --help` prints.
pub fn usage() -> String {
    let width = VERBS
        .iter()
        .map(|verb| verb.name.len() + verb.arguments.len() + 1)
        .max()
        .unwrap_or_default();
    let mut text = String::from(
        "Usage:
  rufin [FILE_OR_URI ...]
  rufin COMMAND [ARGUMENTS]
  rufin --headless [--listen [ADDRESS:PORT]] [--] [FILE_OR_URI ...]
  rufin-controller [--listen [ADDRESS:PORT]] [--] [FILE_OR_URI ...]

Files and addresses replace the queue, in the Rufin that is running when there is one. M3U,
PLS and XSPF playlists are read. A file named like a command opens as ./NAME.

Commands, for the Rufin that is running:
",
    );
    for verb in VERBS {
        let command = format!("{} {}", verb.name, verb.arguments);
        text.push_str(&format!("  rufin {command:width$}  {}\n", verb.does));
    }
    text.push_str(
        "
Options:
  --headless               Run without a window; it comes first, and Ctrl+C stops it
  --listen [ADDRESS:PORT]  With --headless, serve the web UI and the HTTP API, on
                           127.0.0.1:1717 by default. Clients send the profile's
                           access token, printed at start, or RUFIN_API_TOKEN",
    );
    text
}

/// What a verb asks of the running Rufin.
pub(crate) enum Call {
    /// A playback command, answered once the player has handled it.
    Playback {
        action: &'static str,
        body: Option<Value>,
    },
    Status {
        json: bool,
    },
    Api {
        method: String,
        path: String,
        body: Option<String>,
    },
    Control(Control),
}

/// A verb that reads what plays, a list or a search before it acts.
pub(crate) enum Control {
    /// Whether the current track is a favorite; `None` turns it the other way.
    Favorite(Option<bool>),
    /// The current track's rating in half stars, or none.
    Rate(Option<u8>),
    Queue {
        json: bool,
    },
    ClearQueue,
    /// The queue position to play, counted from zero.
    Jump(u64),
    Mix,
    Radio,
    /// A preset's name, `on` or `off`; `None` lists the presets.
    Equalizer(Option<String>),
    /// An output's name or `default`; `None` lists the outputs.
    Output(Option<String>),
    Lyrics,
    /// Plays the first result of a search.
    Find {
        search: Search,
        kind: Kind,
    },
    Search {
        search: Search,
        json: bool,
    },
}

/// What to search for: titles and names, or with `lyrics` the words of tracks.
pub(crate) struct Search {
    pub(crate) text: String,
    pub(crate) lyrics: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Track,
    Album,
    Artist,
}

pub(crate) fn call(verb: &Verb, arguments: &[String]) -> Result<Call, String> {
    let usage = || format!("Usage: rufin {} {}", verb.name, verb.arguments);
    let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    let playback = |action, body| Ok(Call::Playback { action, body });
    let control = |control| Ok(Call::Control(control));
    match (verb.name, arguments.as_slice()) {
        ("play", []) => playback("play", None),
        ("play", words) => {
            let (flags, text) = flagged(words);
            let kind = match flags.as_slice() {
                [] | ["--lyrics"] => Kind::Track,
                ["--album"] => Kind::Album,
                ["--artist"] => Kind::Artist,
                _ => return Err(usage()),
            };
            let lyrics = flags == ["--lyrics"];
            let search = Search {
                text: text.ok_or_else(usage)?,
                lyrics,
            };
            control(Control::Find { search, kind })
        }
        ("search", words) => {
            let (flags, text) = flagged(words);
            if flags
                .iter()
                .any(|flag| !matches!(*flag, "--lyrics" | "--json"))
            {
                return Err(usage());
            }
            control(Control::Search {
                search: Search {
                    text: text.ok_or_else(usage)?,
                    lyrics: flags.contains(&"--lyrics"),
                },
                json: flags.contains(&"--json"),
            })
        }
        ("pause", []) => playback("pause", None),
        ("toggle", []) => playback("play-pause", None),
        ("stop", []) => playback("stop", None),
        ("next", []) => playback("next", None),
        ("previous", []) => playback("previous", None),
        ("seek", [position]) => {
            let (relative, time) = signed(position);
            let millis = seconds(time).ok_or_else(usage)?;
            playback(
                "seek",
                Some(match relative {
                    Some(sign) => json!({ "offset_ms": sign * millis }),
                    None => json!({ "position_ms": millis }),
                }),
            )
        }
        ("volume", [level]) => {
            let (relative, percent) = signed(level);
            let percent = percent
                .strip_suffix('%')
                .unwrap_or(percent)
                .parse::<f64>()
                .ok()
                .filter(|percent| (0.0..=100.0).contains(percent))
                .ok_or_else(usage)?;
            playback(
                "volume",
                Some(match relative {
                    Some(sign) => json!({ "change": sign as f64 * percent / 100.0 }),
                    None => json!({ "volume": percent / 100.0 }),
                }),
            )
        }
        ("mute", ["on"]) => playback("mute", Some(json!({ "muted": true }))),
        ("mute", ["off"]) => playback("mute", Some(json!({ "muted": false }))),
        ("shuffle", ["on"]) => playback("shuffle", Some(json!({ "enabled": true }))),
        ("shuffle", ["off"]) => playback("shuffle", Some(json!({ "enabled": false }))),
        ("mute" | "shuffle", ["toggle"]) => playback(
            if verb.name == "mute" {
                "mute"
            } else {
                "shuffle"
            },
            Some(json!({ "toggle": true })),
        ),
        ("repeat", [mode @ ("off" | "one" | "all" | "cycle")]) => {
            playback("repeat", Some(json!({ "mode": mode })))
        }
        ("auto-dj", ["on"]) => playback("auto-dj", Some(json!({ "enabled": true }))),
        ("auto-dj", ["off"]) => playback("auto-dj", Some(json!({ "enabled": false }))),
        ("auto-dj", ["toggle"]) => playback("auto-dj", Some(json!({}))),
        ("sleep", ["off"]) => playback("sleep-timer", Some(json!({ "action": "off" }))),
        ("sleep", [minutes]) => {
            let minutes = minutes
                .parse::<u32>()
                .ok()
                .filter(|minutes| *minutes > 0)
                .ok_or_else(usage)?;
            playback(
                "sleep-timer",
                Some(json!({ "action": "start", "kind": "minutes", "value": minutes })),
            )
        }
        ("favorite", ["on"]) => control(Control::Favorite(Some(true))),
        ("favorite", ["off"]) => control(Control::Favorite(Some(false))),
        ("favorite", ["toggle"]) => control(Control::Favorite(None)),
        ("rate", [stars]) => {
            let halves = stars
                .parse::<f64>()
                .ok()
                .map(|stars| stars * 2.0)
                .filter(|halves| (0.0..=10.0).contains(halves) && halves.fract() == 0.0)
                .ok_or_else(usage)?;
            control(Control::Rate((halves > 0.0).then_some(halves as u8)))
        }
        ("queue", []) => control(Control::Queue { json: false }),
        ("queue", ["--json"]) => control(Control::Queue { json: true }),
        ("queue", ["clear"]) => control(Control::ClearQueue),
        ("jump", [row]) => row
            .parse::<u64>()
            .ok()
            .and_then(|row| row.checked_sub(1))
            .map(|row| Call::Control(Control::Jump(row)))
            .ok_or_else(usage),
        ("mix", []) => control(Control::Mix),
        ("radio", []) => control(Control::Radio),
        ("lyrics", []) => control(Control::Lyrics),
        ("equalizer", words) => control(Control::Equalizer(named(words))),
        ("output", words) => control(Control::Output(named(words))),
        ("status", []) => Ok(Call::Status { json: false }),
        ("status", ["--json"]) => Ok(Call::Status { json: true }),
        ("api", [method, path]) | ("api", [method, path, _]) if path.starts_with('/') => {
            Ok(Call::Api {
                method: method.to_uppercase(),
                path: (*path).to_owned(),
                body: arguments.get(2).map(|body| (*body).to_owned()),
            })
        }
        _ => Err(usage()),
    }
}

/// A name as it was typed, with or without quotes around its words.
fn named(words: &[&str]) -> Option<String> {
    (!words.is_empty()).then(|| words.join(" "))
}

/// The `--` options among the words, and the rest as one text.
fn flagged<'a>(words: &[&'a str]) -> (Vec<&'a str>, Option<String>) {
    let (flags, text): (Vec<_>, Vec<_>) = words.iter().partition(|word| word.starts_with("--"));
    (flags, named(&text))
}

/// A leading `+` or `-` makes the value a move from the current one.
fn signed(text: &str) -> (Option<i64>, &str) {
    match text.split_at_checked(1) {
        Some(("+", rest)) => (Some(1), rest),
        Some(("-", rest)) => (Some(-1), rest),
        _ => (None, text),
    }
}

/// `90`, `1:30`, `1:02:03` or `12.5` as milliseconds.
fn seconds(text: &str) -> Option<i64> {
    let mut parts = text.split(':').rev();
    let seconds = parts.next()?.parse::<f64>().ok()?;
    let mut total = seconds;
    for (unit, part) in [60.0, 3600.0].into_iter().zip(parts.by_ref()) {
        total += unit * f64::from(part.parse::<u32>().ok()?);
    }
    (parts.next().is_none() && seconds >= 0.0 && total.is_finite())
        .then(|| (total * 1000.0).round() as i64)
}
