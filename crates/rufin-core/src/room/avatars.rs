//! The avatars listeners pick for themselves in rooms: Rufin's sets, from `resources/avatars/`.
//! A room carries only an avatar's name, `set/avatar`; every member draws it from its own copy,
//! and one it does not have shows the listener's initials.
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Mutex, OnceLock},
};

use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};

#[derive(rust_embed::RustEmbed)]
#[folder = "../../resources/avatars/"]
struct Files;

/// One set of avatars, as the picker shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomAvatarSet {
    pub id: String,
    pub title: String,
    /// Who made it and under which licence, from its `set.toml`, as About credits it.
    pub credit: String,
    /// Where it comes from.
    pub source: String,
    /// Its avatars by their names in a room, `set/avatar`.
    pub avatars: Vec<String>,
}

/// The longest avatar name a room carries.
const NAME: usize = 64;

/// Whether `avatar` is shaped as an avatar's name: a room passes on such names, known here or
/// not, and nothing else.
pub(crate) fn named(avatar: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && (part.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    avatar.len() <= NAME
        && avatar
            .split_once('/')
            .is_some_and(|(set, name)| part(set) && part(name))
}

/// The avatar's file: its bytes and whether they are SVG.
fn file(avatar: &str) -> Option<(rust_embed::EmbeddedFile, bool)> {
    if !named(avatar) {
        return None;
    }
    (Files::get(&format!("{avatar}.svg")).map(|file| (file, true)))
        .or_else(|| Files::get(&format!("{avatar}.png")).map(|file| (file, false)))
        .or_else(|| Files::get(&format!("{avatar}.jpg")).map(|file| (file, false)))
}

/// Rufin's sets in the order of their names, each avatar in its set by name.
pub fn sets() -> &'static [RoomAvatarSet] {
    static SETS: OnceLock<Vec<RoomAvatarSet>> = OnceLock::new();
    SETS.get_or_init(|| {
        let mut sets = BTreeMap::<String, Vec<String>>::new();
        for path in Files::iter() {
            let Some((set, file)) = path.split_once('/') else {
                continue;
            };
            let Some(name) = file
                .strip_suffix(".svg")
                .or_else(|| file.strip_suffix(".png"))
                .or_else(|| file.strip_suffix(".jpg"))
            else {
                continue;
            };
            let avatar = format!("{set}/{name}");
            if named(&avatar) {
                sets.entry(set.to_owned()).or_default().push(avatar);
            }
        }
        (sets.into_iter())
            .map(|(id, mut avatars)| {
                avatars.sort();
                let about = Files::get(&format!("{id}/set.toml"))
                    .and_then(|file| String::from_utf8(file.data.into_owned()).ok())
                    .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
                    .unwrap_or_default();
                let field = |key: &str| about.get(key).and_then(|value| value.as_str());
                let title = field("title").unwrap_or(&id).to_owned();
                let credit = match (field("creator"), field("license")) {
                    (Some(creator), Some(license)) => format!("{title}: {creator} ({license})"),
                    _ => title.clone(),
                };
                let source = field("source").unwrap_or_default().to_owned();
                RoomAvatarSet {
                    id,
                    title,
                    credit,
                    source,
                    avatars,
                }
            })
            .collect()
    })
}

/// The avatar as an image `size` pixels square, or nothing for one Rufin does not have: an SVG
/// drawn as a PNG, a PNG or JPEG as it is.
pub fn image(avatar: &str, size: u32) -> Option<Vec<u8>> {
    static DRAWN: OnceLock<Mutex<HashMap<(String, u32), Vec<u8>>>> = OnceLock::new();
    let drawn = DRAWN.get_or_init(Mutex::default);
    let key = (avatar.to_owned(), size.clamp(16, 512));
    if let Some(png) = drawn.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return Some(png.clone());
    }
    let (file, svg) = file(avatar)?;
    let png = match svg {
        false => file.data.into_owned(),
        true => {
            let tree = usvg::Tree::from_data(&file.data, &usvg::Options::default()).ok()?;
            let size = key.1;
            let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
            let drawn = tree.size();
            let scale = size as f32 / drawn.width().max(drawn.height());
            let transform = tiny_skia::Transform::from_scale(scale, scale);
            resvg::render(&tree, transform, &mut pixmap.as_mut());
            pixmap.encode_png().ok()?
        }
    };
    drawn
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, png.clone());
    Some(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_avatar_draws_and_names_outside_the_sets_are_refused() {
        assert!(
            sets()
                .iter()
                .any(|set| set.id == "lorelei" && set.title == "Lorelei")
        );
        for avatar in sets().iter().flat_map(|set| &set.avatars) {
            let png = image(avatar, 64).unwrap_or_else(|| panic!("{avatar} does not draw"));
            let decodable = png.starts_with(b"\x89PNG") || png.starts_with(b"\xff\xd8\xff");
            assert!(decodable, "{avatar} is neither PNG nor JPEG");
        }
        assert!(named("pandas/bamboo"));
        for odd in [
            "",
            "lorelei",
            "../secrets",
            "lorelei/../x",
            "Lorelei/amber",
            "a/b/c",
        ] {
            assert!(!named(odd), "{odd:?} passed as an avatar's name");
        }
        assert!(image("pandas/bamboo", 64).is_none());
    }
}
