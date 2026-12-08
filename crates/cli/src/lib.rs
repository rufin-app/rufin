//! The `rufin` command line for a Rufin that is already running: the verbs it takes, where the
//! running Rufin listens for them, and the client that sends one and reports the answer. It
//! links nothing of the app, so the Windows installer ships it as a console program of its own
//! (`src/main.rs`).

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use serde_json::{Value, json};

mod client;
mod controls;
mod endpoint;
mod verbs;

pub use endpoint::endpoint;
pub use verbs::{VERBS, Verb, usage};

const FAILED: u8 = 1;
const MISUSED: u8 = 2;

/// Carries out a command line meant for a running Rufin and says how the process ends: a
/// verb, or files for the Rufin that runs to open. `None` leaves the arguments to the app's
/// own start.
pub fn run(arguments: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let arguments = arguments.collect::<Vec<_>>();
    let first = arguments.first()?;
    let verb = first.to_str().and_then(verbs::find);
    if verb.is_none()
        && arguments
            .iter()
            .any(|argument| argument.as_encoded_bytes().starts_with(b"-"))
    {
        return None;
    }
    let result = match verb {
        Some(verb) => command(verb, &arguments[1..]).map(Some),
        None => open(&arguments),
    };
    match result {
        Ok(None) => None,
        Ok(Some(())) => Some(ExitCode::SUCCESS),
        Err((code, message)) => {
            let _ = writeln!(io::stderr().lock(), "{message}");
            Some(ExitCode::from(code))
        }
    }
}

type Failure = (u8, String);

fn failed(error: impl std::fmt::Display) -> Failure {
    (FAILED, error.to_string())
}

fn running() -> Result<Box<dyn client::Connection>, Failure> {
    client::connect()
        .map_err(|error| failed(format!("Could not reach Rufin: {error}")))?
        .ok_or_else(|| failed("Rufin is not running"))
}

fn command(verb: &Verb, arguments: &[OsString]) -> Result<(), Failure> {
    let arguments = arguments
        .iter()
        .map(|argument| argument.to_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| (MISUSED, "Arguments must be text".to_owned()))?;
    let call = verbs::call(verb, &arguments).map_err(|usage| (MISUSED, usage))?;
    match call {
        verbs::Call::Playback { action, body } => {
            let body = body.map(|body| body.to_string());
            let path = format!("/api/playback/{action}?wait=true");
            let (status, answer) = exchange("POST", &path, body.as_deref())?;
            succeeded(status, &answer)
        }
        verbs::Call::Status { json } => {
            let (status, answer) = exchange("GET", "/api/playback", None)?;
            succeeded(status, &answer)?;
            let mut out = io::stdout().lock();
            let _ = if json {
                writeln!(out, "{}", String::from_utf8_lossy(&answer))
            } else {
                writeln!(
                    out,
                    "{}",
                    status_line(&serde_json::from_slice(&answer).unwrap_or(Value::Null))
                )
            };
            Ok(())
        }
        verbs::Call::Api { method, path, body } => {
            let (status, mut answer) =
                client::request(running()?, &method, &path, body.as_deref()).map_err(failed)?;
            if (200..300).contains(&status) {
                // An events route sends for as long as it is followed.
                io::copy(&mut answer, &mut io::stdout().lock()).map_err(failed)?;
                Ok(())
            } else {
                let mut error = String::new();
                let _ = answer.read_to_string(&mut error);
                Err(failed(if error.is_empty() {
                    format!("Rufin answered {status}")
                } else {
                    error
                }))
            }
        }
        verbs::Call::Control(control) => controls::run(control),
    }
}

/// Hands files and addresses to the running Rufin; `None` when none runs to take them.
fn open(arguments: &[OsString]) -> Result<Option<()>, Failure> {
    let files = arguments
        .iter()
        .map(|argument| {
            // A mistyped command would otherwise start Rufin to open a file that is not there.
            location(argument).ok_or_else(|| {
                let name = argument.to_string_lossy();
                let message = format!("rufin: no command or file named {name}; see rufin --help");
                (MISUSED, message)
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some(connection) = client::connect().map_err(failed)? else {
        return Ok(None);
    };
    // The desktop's permission to raise a window, which it gave to this process.
    let activation = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|token| !token.is_empty()));
    let body = json!({ "files": files, "activation": activation }).to_string();
    let (status, mut answer) =
        client::request(connection, "POST", "/api/open", Some(&body)).map_err(failed)?;
    let mut read = Vec::new();
    answer.read_to_end(&mut read).map_err(failed)?;
    succeeded(status, &read).map(Some)
}

/// Reads a route's answer.
fn get(path: &str) -> Result<Value, Failure> {
    send("GET", path, None)
}

/// Calls a route and returns what it answers, or its error.
fn send(method: &str, path: &str, body: Option<Value>) -> Result<Value, Failure> {
    let body = body.map(|body| body.to_string());
    let (status, answer) = exchange(method, path, body.as_deref())?;
    succeeded(status, &answer)?;
    Ok(serde_json::from_slice(&answer).unwrap_or(Value::Null))
}

fn say(line: impl std::fmt::Display) {
    let _ = writeln!(io::stdout().lock(), "{line}");
}

fn exchange(method: &str, path: &str, body: Option<&str>) -> Result<(u16, Vec<u8>), Failure> {
    let (status, mut answer) = client::request(running()?, method, path, body).map_err(failed)?;
    let mut read = Vec::new();
    answer.read_to_end(&mut read).map_err(failed)?;
    Ok((status, read))
}

fn succeeded(status: u16, answer: &[u8]) -> Result<(), Failure> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let message = serde_json::from_slice::<Value>(answer)
        .ok()
        .and_then(|answer| answer["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("Rufin answered {status}"));
    Err(failed(message))
}

/// An argument as the address the running Rufin opens: it has another working folder, and a
/// path is text only as an address. `None` for a path where nothing is.
fn location(argument: &OsString) -> Option<String> {
    let path = std::path::Path::new(argument);
    if !path.is_absolute()
        && let Some(text) = argument.to_str()
        && let Some((scheme, _)) = text.split_once(':')
        && scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|part| part.is_ascii_alphanumeric() || "+-.".contains(part))
    {
        return Some(text.to_owned());
    }
    let path = std::path::absolute(path)
        .ok()
        .filter(|path| path.exists())?;
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(windows)]
    let bytes = format!("/{}", path.to_str()?.replace('\\', "/")).into_bytes();
    Some(format!("file://{}", encoded(&bytes, b"/:")))
}

/// Text as a part of an address: every byte but letters, digits, `-._~` and those in `kept`
/// is written as its code.
fn encoded(bytes: &[u8], kept: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(byte) || kept.contains(byte) {
            text.push(char::from(*byte));
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

fn status_line(playback: &Value) -> String {
    let Some(state) = playback["state"].as_str() else {
        return "stopped".to_owned();
    };
    let mut line = state.to_owned();
    let track = &playback["current"]["track"];
    if let Some(title) = track["title"].as_str() {
        let clock = |millis: &Value| {
            let seconds = millis.as_u64().unwrap_or_default() / 1000;
            format!("{}:{:02}", seconds / 60, seconds % 60)
        };
        line.push_str(&format!(
            "  {} / {}  ",
            clock(&playback["position_ms"]),
            clock(&playback["duration_ms"])
        ));
        if let Some(artist) = track["artist"].as_str().filter(|artist| !artist.is_empty()) {
            line.push_str(&format!("{artist} - "));
        }
        line.push_str(title);
    }
    let on = |flag: &Value| {
        if flag.as_bool() == Some(true) {
            "on"
        } else {
            "off"
        }
    };
    line.push_str(&format!(
        "  (volume {}%{}, shuffle {}, repeat {}, auto-dj {})",
        (playback["volume"].as_f64().unwrap_or_default() * 100.0).round(),
        if playback["muted"].as_bool() == Some(true) {
            " muted"
        } else {
            ""
        },
        on(&playback["shuffle"]),
        playback["repeat"].as_str().unwrap_or("off"),
        on(&playback["auto_dj"]),
    ));
    line
}
