//! AutoEQ's recommended headphone profiles: the list, its search and a profile's filters.

use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RESULTS: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results";
/// The list is read again from AutoEQ after a week.
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const CACHE_FILE: &str = "autoeq-headphones.md";
/// Output names too generic to identify a headphone.
const GENERIC: &[&str] = &[
    "headphones",
    "headphone",
    "headset",
    "earphones",
    "earbuds",
    "speaker",
    "speakers",
];

#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AutoEqHeadphone {
    pub name: String,
    /// Who measured it.
    pub source: String,
    /// Its folder under AutoEQ's results, as AutoEQ links it.
    pub path: String,
}

struct Entry {
    headphone: AutoEqHeadphone,
    key: String,
}

static LIST: Mutex<Option<Arc<Vec<Entry>>>> = Mutex::new(None);

fn key(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let (name, link) = line.strip_prefix("- [")?.split_once("](./")?;
            let path = link.strip_suffix(')')?;
            let source = percent_encoding::percent_decode_str(path.split('/').next()?)
                .decode_utf8()
                .ok()?
                .into_owned();
            Some(Entry {
                key: key(name),
                headphone: AutoEqHeadphone {
                    name: name.to_string(),
                    source,
                    path: path.to_string(),
                },
            })
        })
        .collect()
}

/// AutoEQ's file at `url`; nothing goes online in private mode.
async fn fetch(url: &str, private: bool) -> Result<String, String> {
    if private {
        return Err(localization::tr("Private mode is on"));
    }
    let response = crate::stations::client()?
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Could not reach AutoEQ: {error}"))?;
    response
        .text()
        .await
        .map_err(|error| format!("Could not reach AutoEQ: {error}"))
}

/// The list, read once per run from a week-old copy at most; AutoEQ's own copy otherwise,
/// and the old one when AutoEQ cannot be reached or private mode is on.
async fn list(private: bool) -> Result<Arc<Vec<Entry>>, String> {
    if let Some(list) = LIST.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(list);
    }
    let file = crate::paths::project_cache_dir().map(|cache| cache.join(CACHE_FILE));
    let cached = file.as_ref().and_then(|file| {
        let age = std::fs::metadata(file)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        Some((std::fs::read_to_string(file).ok()?, age < FRESH_FOR))
    });
    let text = match cached {
        Some((text, true)) => text,
        cached => match fetch(&format!("{RESULTS}/README.md"), private).await {
            Ok(text) => {
                if let Some(file) = &file {
                    let _ = std::fs::create_dir_all(file.parent().unwrap_or(file));
                    let _ = std::fs::write(file, &text);
                }
                text
            }
            Err(error) => cached.map(|(text, _)| text).ok_or(error)?,
        },
    };
    let list = Arc::new(parse(&text));
    if list.is_empty() {
        return Err("AutoEQ's headphone list could not be read".into());
    }
    *LIST.lock().unwrap_or_else(|e| e.into_inner()) = Some(list.clone());
    Ok(list)
}

/// Headphones whose names hold every word of `query`, closest names first.
pub(super) async fn search(query: &str, private: bool) -> Result<Vec<AutoEqHeadphone>, String> {
    let list = list(private).await?;
    let words: Vec<_> = query
        .split_whitespace()
        .map(key)
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let mut found: Vec<_> = list
        .iter()
        .filter(|entry| words.iter().all(|word| entry.key.contains(word.as_str())))
        .collect();
    let whole = words.concat();
    found.sort_by_key(|entry| (!entry.key.starts_with(&whole), entry.key.len()));
    Ok(found
        .into_iter()
        .take(50)
        .map(|entry| entry.headphone.clone())
        .collect())
}

/// Whether AutoEQ has a headphone named like the output `name`.
pub(super) async fn knows(name: &str, private: bool) -> Result<bool, String> {
    let name = key(name);
    if name.len() < 4 || GENERIC.contains(&name.as_str()) {
        return Ok(false);
    }
    Ok(list(private)
        .await?
        .iter()
        .any(|entry| entry.key.contains(&name)))
}

/// The headphone's profile as an Equalizer APO file.
pub(super) async fn profile(headphone: &AutoEqHeadphone, private: bool) -> Result<String, String> {
    let folder = headphone.path.rsplit('/').next().unwrap_or_default();
    fetch(
        &format!("{RESULTS}/{}/{folder}%20ParametricEQ.txt", headphone.path),
        private,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_autoeq_links_with_brackets_in_names() {
        let list = parse(
            "# Recommended Results\n\
             - [Apple AirPods Pro](./crinacle/711%20in-ear/Apple%20AirPods%20Pro)\n\
             - [1MORE Aero (ANC Off)](./Super%20Review/in-ear/1MORE%20Aero%20(ANC%20Off))\n",
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].headphone.name, "1MORE Aero (ANC Off)");
        assert_eq!(list[1].headphone.source, "Super Review");
        assert_eq!(
            list[1].headphone.path,
            "Super%20Review/in-ear/1MORE%20Aero%20(ANC%20Off)"
        );
        assert_eq!(list[0].key, "appleairpodspro");
    }
}
