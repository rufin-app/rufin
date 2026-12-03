//! External album artwork discovery.

use library::AlbumCover;
use reqwest::Url;
use serde_json::Value;

use crate::http::{client, download, fetch_optional_json};
use crate::musicbrainz::{search_album_release_group_ids, search_album_release_ids};
use crate::{CoverProvider, LookupPolicy};

const RELEASE_URL: &str = "https://coverartarchive.org/release";
const RELEASE_GROUP_URL: &str = "https://coverartarchive.org/release-group";

/// Finds cover bytes for an ordinary Rufin artwork binding.
///
/// The album's MusicBrainz IDs are asked first, so a known album identity cannot be replaced
/// by an approximate result; then a MusicBrainz search, when the policy has it.
/// A missing size requests the original image.
pub fn lookup_album_cover(
    album: &AlbumCover,
    size: Option<u32>,
    policy: &LookupPolicy,
) -> Result<Option<Vec<u8>>, String> {
    let client = client()?;
    let mut failures = Vec::new();
    for (root, id) in [
        (RELEASE_GROUP_URL, album.release_group_id()),
        (RELEASE_URL, album.release_id()),
    ] {
        if let Some(id) = id {
            match download(client, &cover_art_url(root, id, size), "album cover") {
                Ok(Some(bytes)) => return Ok(Some(bytes)),
                Ok(None) => {}
                Err(error) => failures.push(error),
            }
        }
    }
    let Some((artist, title)) = album.text() else {
        return missing_or_errors(failures);
    };
    if !searches_musicbrainz(policy) {
        return missing_or_errors(failures);
    }
    for (search, root) in [
        (
            search_album_release_group_ids as fn(&str, &str) -> Result<Vec<String>, String>,
            RELEASE_GROUP_URL,
        ),
        (search_album_release_ids, RELEASE_URL),
    ] {
        match search(artist, title) {
            Ok(ids) => {
                if let Some(bytes) = download_identities(client, root, ids, size, &mut failures) {
                    return Ok(Some(bytes));
                }
            }
            Err(error) => failures.push(error),
        }
    }
    missing_or_errors(failures)
}

fn searches_musicbrainz(policy: &LookupPolicy) -> bool {
    policy.covers.contains(&CoverProvider::MusicBrainz)
}

/// How many ways MusicBrainz is asked for one song's cover.
const SONG_SEARCHES: usize = 3;

/// What MusicBrainz is asked for a song's cover: the credit and title as they are given
/// first, then each artist the credit names and the title without its version. A stream
/// credits a song to all its artists at once, or to a character and its voice, where
/// MusicBrainz lists it under one of them. None when the policy leaves MusicBrainz out.
fn song_searches(policy: &LookupPolicy, artist: &str, title: &str) -> Vec<(String, String)> {
    if !searches_musicbrainz(policy) {
        return Vec::new();
    }
    let mut artists = vec![artist.trim().to_owned()];
    artists.extend(names::credit_artists(artist));
    let mut titles = vec![title.trim().to_owned(), names::base_title(title).to_owned()];
    for alternates in [&mut artists, &mut titles] {
        let mut keys = Vec::new();
        alternates.retain(|name| {
            let key = names::name_key(name);
            !keys.contains(&key) && {
                keys.push(key);
                true
            }
        });
    }
    let mut pairs = (0..artists.len())
        .flat_map(|artist| (0..titles.len()).map(move |title| (artist, title)))
        .collect::<Vec<_>>();
    pairs.sort_by_key(|(artist, title)| (artist + title, *title));
    pairs
        .iter()
        .take(SONG_SEARCHES)
        .map(|(artist, title)| (artists[*artist].clone(), titles[*title].clone()))
        .collect()
}

/// Finds the cover of a song by its artist and title, for a song a radio stream announced:
/// MusicBrainz names the releases the recording is on and the Cover Art Archive has their
/// fronts.
pub fn lookup_song_cover(
    artist: &str,
    title: &str,
    size: Option<u32>,
    policy: &LookupPolicy,
) -> Result<Option<Vec<u8>>, String> {
    let client = client()?;
    let mut failures = Vec::new();
    for (artist, title) in song_searches(policy, artist, title) {
        match crate::musicbrainz::search_song_release_ids(&artist, &title) {
            Ok((groups, releases)) => {
                for (root, ids) in [(RELEASE_GROUP_URL, groups), (RELEASE_URL, releases)] {
                    if let Some(bytes) = download_identities(client, root, ids, size, &mut failures)
                    {
                        return Ok(Some(bytes));
                    }
                }
            }
            Err(error) => failures.push(error),
        }
    }
    missing_or_errors(failures)
}

/// Finds a public cover URL for Discord, which cannot use Rufin's cached bytes: the album's
/// Cover Art Archive listing.
pub fn public_album_cover_url(album: &AlbumCover) -> Result<Option<String>, String> {
    let mut failures = Vec::new();
    for (root, id) in [
        (RELEASE_GROUP_URL, album.release_group_id()),
        (RELEASE_URL, album.release_id()),
    ] {
        let Some(id) = id else {
            continue;
        };
        match listed_front_url(root, id) {
            Ok(Some(url)) => return Ok(Some(url)),
            Ok(None) => {}
            Err(error) => failures.push(error),
        }
    }
    missing_or_errors(failures)
}

/// The address of the front cover the Cover Art Archive lists for a release or release group.
fn listed_front_url(root: &str, id: &str) -> Result<Option<String>, String> {
    let url = Url::parse(&format!("{root}/{id}")).map_err(|error| error.to_string())?;
    Ok(
        fetch_optional_json(client()?, url, "Cover Art Archive listing")?.and_then(|listing| {
            listing
                .get("images")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|image| image.get("front").and_then(Value::as_bool) == Some(true))
                .find_map(|image| {
                    image
                        .pointer("/thumbnails/250")
                        .or_else(|| image.get("image"))
                        .and_then(Value::as_str)
                        .filter(|url| !url.is_empty())
                        .map(str::to_string)
                })
        }),
    )
}

/// Finds a public cover URL for a song a radio stream announced, as `lookup_song_cover` finds
/// its bytes: Discord shows the cover Rufin shows.
pub fn public_song_cover_url(
    artist: &str,
    title: &str,
    policy: &LookupPolicy,
) -> Result<Option<String>, String> {
    let mut failures = Vec::new();
    for (artist, title) in song_searches(policy, artist, title) {
        match crate::musicbrainz::search_song_release_ids(&artist, &title) {
            Ok((groups, releases)) => {
                for (root, ids) in [(RELEASE_GROUP_URL, groups), (RELEASE_URL, releases)] {
                    for id in ids {
                        match listed_front_url(root, &id) {
                            Ok(Some(url)) => return Ok(Some(url)),
                            Ok(None) => {}
                            Err(error) => failures.push(error),
                        }
                    }
                }
            }
            Err(error) => failures.push(error),
        }
    }
    missing_or_errors(failures)
}

fn download_identities(
    client: &reqwest::blocking::Client,
    root: &str,
    ids: Vec<String>,
    size: Option<u32>,
    failures: &mut Vec<String>,
) -> Option<Vec<u8>> {
    for id in ids {
        let Some(id) = AlbumCover::usable_mbid(&id) else {
            continue;
        };
        match download(client, &cover_art_url(root, id, size), "album cover") {
            Ok(Some(bytes)) => return Some(bytes),
            Ok(None) => {}
            Err(error) => failures.push(error),
        }
    }
    None
}

fn cover_art_url(root: &str, id: &str, size: Option<u32>) -> String {
    let suffix = match size {
        Some(size) if size <= 250 => "front-250",
        Some(size) if size <= 500 => "front-500",
        Some(size) if size <= 1200 => "front-1200",
        _ => "front",
    };
    format!("{root}/{id}/{suffix}")
}

fn missing_or_errors<T>(failures: Vec<String>) -> Result<Option<T>, String> {
    if failures.is_empty() {
        Ok(None)
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_urls_preserve_requested_sizes_and_provider_availability() {
        let album = AlbumCover::new("Artist", "Album", None, None).expect("album cover");
        assert_eq!(public_album_cover_url(&album), Ok(None));
        for (size, suffix) in [
            (Some(96), "front-250"),
            (Some(250), "front-250"),
            (Some(251), "front-500"),
            (Some(500), "front-500"),
            (Some(512), "front-1200"),
            (Some(1024), "front-1200"),
            (Some(1200), "front-1200"),
            (Some(1201), "front"),
            (Some(2048), "front"),
            (None, "front"),
        ] {
            assert_eq!(
                cover_art_url(RELEASE_URL, "release", size),
                format!("{RELEASE_URL}/release/{suffix}")
            );
            let url = crate::images::artist_image_url("File:Artist portrait.jpg", size).unwrap();
            let params = url
                .query_pairs()
                .collect::<std::collections::BTreeMap<_, _>>();
            assert_eq!(params["titles"], "File:Artist portrait.jpg");
            assert_eq!(
                params.get("iiurlwidth").map(|value| value.as_ref()),
                size.map(|size| size.to_string()).as_deref()
            );
        }
    }
}
