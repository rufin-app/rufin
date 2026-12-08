//! The verbs that take more than one request: they read what plays, a list or a search, and
//! act on what they found, as someone at the app's window would.

use std::time::Duration;

use serde_json::{Value, json};

use super::verbs::{Control, Kind, Search};
use super::{Failure, encoded, failed, get, say, send};

pub(crate) fn run(control: Control) -> Result<(), Failure> {
    match control {
        Control::Favorite(wanted) => {
            let track = current_track()?;
            let favorite = wanted.unwrap_or(track["favorite"] != true);
            let body = json!({ "kind": "track", "uri": track["uri"], "favorite": favorite });
            send("POST", "/api/favorite", Some(body)).map(drop)
        }
        Control::Rate(rating) => {
            let body = json!({ "kind": "track", "uri": current_track()?["uri"], "rating": rating });
            send("POST", "/api/rating", Some(body)).map(drop)
        }
        Control::Queue { json } => {
            let queue = get("/api/queue?limit=100")?;
            if json {
                say(&queue);
                return Ok(());
            }
            let rows = queue["window"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            for row in rows {
                let current = row["position"] == queue["current_index"];
                say(format_args!(
                    "{} {:>3}  {}",
                    if current { '>' } else { ' ' },
                    row["position"].as_u64().unwrap_or_default() + 1,
                    titled(&row["track"])
                ));
            }
            let total = queue["total"].as_u64().unwrap_or_default();
            if total > rows.len() as u64 {
                say(format_args!("{total} tracks in the queue"));
            }
            Ok(())
        }
        Control::ClearQueue => send("DELETE", "/api/queue", None).map(drop),
        Control::Jump(position) => send(
            "POST",
            "/api/queue/activate",
            Some(json!({ "position": position })),
        )
        .map(drop),
        Control::Mix => {
            let played = send("POST", "/api/queue/mix", Some(json!({ "mode": "replace" })))?;
            match played["empty"] == true {
                true => Err(failed("Nothing matches the Mix")),
                false => Ok(()),
            }
        }
        Control::Radio => {
            let body = json!({ "kind": "track", "uri": current_track()?["uri"] });
            send("POST", "/api/queue/radio", Some(body)).map(drop)
        }
        Control::Equalizer(choice) => equalizer(choice),
        Control::Output(choice) => output(choice),
        Control::Lyrics => lyrics(),
        Control::Find { search, kind } => {
            let found = find(&search)?;
            let (rows, route) = match kind {
                Kind::Track => ("tracks", "/api/queue"),
                Kind::Album => ("albums", "/api/queue/album"),
                Kind::Artist => ("artists", "/api/queue/artist"),
            };
            let first = &found[rows][0];
            if first.is_null() {
                return Err(failed(format!("Nothing found for {}", search.text)));
            }
            let body = match kind {
                Kind::Track => json!({ "uris": [first["uri"]], "mode": "replace" }),
                Kind::Album | Kind::Artist => json!({ "id": first["id"], "mode": "replace" }),
            };
            send("POST", route, Some(body))?;
            say(titled(first));
            Ok(())
        }
        Control::Search { search, json } => {
            let found = find(&search)?;
            if json {
                say(&found);
                return Ok(());
            }
            for (rows, kind) in [
                ("tracks", "track "),
                ("albums", "album "),
                ("artists", "artist"),
            ] {
                for row in found[rows]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    say(format_args!("{kind}  {}", titled(row)));
                    // The words of the lyrics that matched.
                    if let Some(parts) = row["lyrics"].as_array() {
                        let words = parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<String>();
                        say(format_args!("        {}", words.trim()));
                    }
                }
            }
            Ok(())
        }
    }
}

/// The track that plays, as the player describes it.
fn current_track() -> Result<Value, Failure> {
    let track = get("/api/playback")?["current"]["track"].take();
    match track["uri"].is_string() {
        true => Ok(track),
        false => Err(failed("Nothing is playing")),
    }
}

/// A row as one line: a track or album with its artist, an artist by name.
fn titled(row: &Value) -> String {
    let title = row["title"]
        .as_str()
        .or(row["name"].as_str())
        .unwrap_or_default();
    match row["artist"].as_str().filter(|artist| !artist.is_empty()) {
        Some(artist) => format!("{artist} - {title}"),
        None => title.to_owned(),
    }
}

fn find(search: &Search) -> Result<Value, Failure> {
    get(&format!(
        "/api/search?q={}{}",
        encoded(search.text.as_bytes(), b""),
        if search.lyrics { "&mode=lyrics" } else { "" }
    ))
}

/// The row of `rows` that `name` names, by its name whatever the case or by its ID.
fn named<'a>(rows: &'a Value, name: &str) -> Option<&'a Value> {
    rows.as_array()?.iter().find(|row| {
        row["id"] == name
            || row["name"]
                .as_str()
                .is_some_and(|listed| listed.to_lowercase() == name.to_lowercase())
    })
}

fn equalizer(choice: Option<String>) -> Result<(), Failure> {
    let editor = get("/api/equalizer")?;
    let edit = |body: Value| {
        let mut body = body;
        body["output"] = editor["output"].clone();
        send("POST", "/api/equalizer", Some(body)).map(drop)
    };
    let switch = |on: bool| {
        edit(json!({ "operation": "preview", "edit": { "Enabled": { "value": on } } }))?;
        edit(json!({ "operation": "commit" }))
    };
    let presets = get("/api/equalizer/presets")?;
    match choice.as_deref() {
        None => {
            say(if editor["enabled"] == true {
                "on"
            } else {
                "off"
            });
            for preset in presets.as_array().map(Vec::as_slice).unwrap_or_default() {
                let current = preset["id"] == editor["preset_id"];
                say(format_args!(
                    "{} {}",
                    if current { '>' } else { ' ' },
                    preset["name"].as_str().unwrap_or_default()
                ));
            }
            Ok(())
        }
        Some("on") => switch(true),
        Some("off") => switch(false),
        Some(name) => {
            let preset = named(&presets, name).ok_or_else(|| {
                failed(format!(
                    "No equalizer preset is named {name}; rufin equalizer lists them"
                ))
            })?;
            edit(json!({ "operation": "select", "preset": preset["id"] }))?;
            // A preset is asked for to be heard.
            match editor["enabled"] == true {
                true => Ok(()),
                false => switch(true),
            }
        }
    }
}

fn output(choice: Option<String>) -> Result<(), Failure> {
    let outputs = get("/api/playback/outputs")?;
    let choose = |device: Value| {
        let body = json!({ "operation": "set", "path": "/playback/audio_output", "value": device });
        send("POST", "/api/preferences", Some(body)).map(drop)
    };
    match choice.as_deref() {
        None => {
            let mark = |current: bool| if current { '>' } else { ' ' };
            say(format_args!(
                "{} default",
                mark(outputs["selected"].is_null())
            ));
            for device in outputs["devices"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                say(format_args!(
                    "{} {}",
                    mark(device["id"] == outputs["selected"]),
                    device["name"].as_str().unwrap_or_default()
                ));
            }
            Ok(())
        }
        Some("default") => choose(Value::Null),
        Some(name) => {
            let device = named(&outputs["devices"], name).ok_or_else(|| {
                failed(format!(
                    "No output is named {name}; rufin output lists them"
                ))
            })?;
            choose(device["id"].clone())
        }
    }
}

fn lyrics() -> Result<(), Failure> {
    current_track()?;
    let mut lyrics = get("/api/lyrics")?;
    if lyrics["state"] == "empty" {
        // Rufin reads lyrics when something shows them.
        send("POST", "/api/lyrics", Some(json!({})))?;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(200));
            lyrics = get("/api/lyrics")?;
            if lyrics["state"] != "loading" {
                break;
            }
        }
    }
    match lyrics["state"].as_str() {
        Some("ready") => {
            let lines = lyrics["document"]["lines"].as_array();
            for line in lines.map(Vec::as_slice).unwrap_or_default() {
                say(line["text"].as_str().unwrap_or_default());
            }
            Ok(())
        }
        Some("instrumental") => {
            say("Instrumental");
            Ok(())
        }
        _ => Err(failed("No lyrics for this track")),
    }
}
