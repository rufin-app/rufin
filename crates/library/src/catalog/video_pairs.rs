//! A track's paired video: the one that plays in the track's place while videos play. A scan
//! pairs a track with the video beside it that is named after it, as Plex names a track's
//! video, a server pairs the ones it holds as pairs, and the user pairs any track with any
//! video.

use std::collections::{BTreeMap, BTreeSet};

use super::merge::Touched;
use super::records::Track;
use super::snapshot::{DELETED, INDEXED, VIDEO, VIDEO_PAIR};
use super::write::{Scope, Write};
use crate::{Catalog, LibraryResult, ReadCancellation, SourceKey, TrackKey, TrackView};

/// Who paired a track with its video.
pub(crate) const SCAN: &str = "scan";
pub(crate) const SERVER: &str = "server";
pub(crate) const USER: &str = "user";
/// A scan's or a server's pair the user took away, which stays away.
pub(crate) const REMOVED: &str = "removed";

/// The artist a scan gives a file that names none.
const UNKNOWN_ARTIST: &str = "Unknown Artist";

/// Videos named this way belong to their artist, not to a track.
const ARTIST_VIDEOS: [&str; 4] = ["-live", "-concert", "-interview", "-behindthescenes"];

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// The video each track of a folder is paired with by name: `tracks` and `videos` are file
/// names, and the pairs are their indexes. A video belongs to the track whose whole file
/// name its own starts with, the longest such name; of a track's videos, the one named as
/// the track wins, then any other, then a lyrics video.
pub(crate) fn named_pairs(tracks: &[&str], videos: &[&str]) -> Vec<(usize, usize)> {
    let mut pairs = BTreeMap::<usize, (u8, usize)>::new();
    for (video, name) in videos.iter().enumerate() {
        let name = stem(name);
        let owner = tracks
            .iter()
            .enumerate()
            .filter_map(|(track, file)| {
                let rest = name.strip_prefix(stem(file))?;
                (rest.is_empty() || rest.starts_with([' ', '-', '(', '['])).then_some((track, rest))
            })
            .max_by_key(|(track, _)| stem(tracks[*track]).len());
        let Some((track, rest)) = owner else {
            continue;
        };
        let kind = rest.to_ascii_lowercase();
        if ARTIST_VIDEOS.iter().any(|artist| kind.ends_with(artist)) {
            continue;
        }
        let rank = match kind.as_str() {
            "" => 0,
            kind if kind.ends_with("-lyrics") => 2,
            _ => 1,
        };
        let better = pairs.get(&track).is_none_or(|(best, other)| {
            (rank, videos[video].len(), videos[video])
                < (*best, videos[*other].len(), videos[*other])
        });
        if better {
            pairs.insert(track, (rank, video));
        }
    }
    pairs
        .into_iter()
        .map(|(track, (_, video))| (track, video))
        .collect()
}

/// Pairs the tracks of `folders`, each a root and a directory in it, with the videos beside
/// them. A video paired this way is not listed by itself; one whose pair is gone is listed
/// again. Pairs the user made or took away stay as they are.
pub(super) async fn pair_folders(
    write: &mut Write<'_>,
    source: SourceKey,
    folders: &BTreeSet<(String, String)>,
    touched: &mut Touched,
) -> LibraryResult<()> {
    let (mut hide, mut list) = (Vec::new(), Vec::new());
    for (root, directory) in folders {
        let prefix = if directory.is_empty() {
            String::new()
        } else {
            format!("{directory}/")
        };
        let files: Vec<(i64, String)> = sqlx::query_as(
            "SELECT track.track_key,file.relative_path FROM files file
                JOIN track_details details ON details.source_path=file.path AND details.cue_path IS NULL
                JOIN tracks track ON track.track_key=details.track_key AND track.source_key=?1
                WHERE file.source_key=?1 AND file.root=?2 AND file.kind='media'
                    AND substr(file.relative_path,1,length(?3))=?3
                    AND instr(substr(file.relative_path,length(?3)+1),'/')=0
                ORDER BY file.relative_path",
        )
        .bind(source)
        .bind(root)
        .bind(&prefix)
        .fetch_all(write.connection().await?)
        .await?;
        let keys = files.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        write.read_keys::<Track>(&keys).await?;
        let mut entries = Vec::new();
        for (key, path) in &files {
            if let (Some(track), Some(name)) =
                (write.get::<Track>(*key).await?, path.strip_prefix(&prefix))
            {
                entries.push((track, name));
            }
        }
        let (videos, tracks): (Vec<_>, Vec<_>) =
            entries.iter().partition(|(track, _)| track.facts.video);
        let pairs = named_pairs(
            &tracks.iter().map(|(_, name)| *name).collect::<Vec<_>>(),
            &videos.iter().map(|(_, name)| *name).collect::<Vec<_>>(),
        )
        .into_iter()
        .collect::<BTreeMap<_, _>>();
        for (index, (track, _)) in tracks.iter().enumerate() {
            let scanned = track.video_origin.as_deref() == Some(SCAN);
            if track.video_origin.is_some() && !scanned {
                continue;
            }
            let video = pairs.get(&index).map(|video| videos[*video].0.uri.clone());
            if track.video_uri == video {
                continue;
            }
            // The video the track had by name stands by itself again.
            list.extend(
                videos
                    .iter()
                    .filter(|(video, _)| Some(&video.uri) == track.video_uri.as_ref())
                    .map(|(video, _)| video.key.raw()),
            );
            let mut track = track.clone();
            track.video_origin = video.as_ref().map(|_| SCAN.to_owned());
            track.video_uri = video;
            touched.tracks.insert(track.key.raw());
            write.put(track);
        }
        // A video without an artist of its own is its folder's: the one every track there
        // names.
        let mut artists = tracks.iter().map(|(track, _)| &track.facts.artist);
        let folder_artist = artists
            .next()
            .filter(|artist| artist.as_str() != UNKNOWN_ARTIST)
            .filter(|artist| artists.all(|other| other == *artist));
        if let Some((named, _)) = tracks.first().filter(|_| folder_artist.is_some()) {
            let named_key = named.key.raw();
            for (video, _) in &videos {
                let details: Option<(String, Option<String>, bool)> = sqlx::query_as(
                    "SELECT json(video.metadata),json_extract(named.metadata,'$.artists'),
                            coalesce(json_extract(video.metadata,'$.folder_artist'),0)
                        FROM track_details video,track_details named
                        WHERE video.track_key=?1 AND named.track_key=?2",
                )
                .bind(video.key.raw())
                .bind(named_key)
                .fetch_optional(write.connection().await?)
                .await?;
                let Some((details, credits, folders)) = details else {
                    continue;
                };
                if (video.facts.artist != UNKNOWN_ARTIST && !folders)
                    || video.facts.artist == named.facts.artist
                {
                    continue;
                }
                let mut details: serde_json::Value = serde_json::from_str(&details)?;
                details["artists"] = match credits {
                    Some(credits) => serde_json::from_str(&credits)?,
                    None => serde_json::Value::Null,
                };
                details["folder_artist"] = true.into();
                let mut video = video.clone();
                video.facts.artist.clone_from(&named.facts.artist);
                video.artists.clone_from(&named.artists);
                video.writes.metadata = Some(details);
                touched.tracks.insert(video.key.raw());
                write.put(video);
            }
        }
        hide.extend(
            pairs
                .iter()
                .filter(|(track, _)| {
                    let origin = tracks[**track].0.video_origin.as_deref();
                    origin.is_none() || origin == Some(SCAN)
                })
                .map(|(_, video)| videos[*video].0.key.raw()),
        );
    }
    list.retain(|key| !hide.contains(key));
    super::files::write_track_membership(write, &hide, false, touched).await?;
    super::files::write_track_membership(write, &list, true, touched).await?;
    Ok(())
}

impl crate::Observation<'_> {
    /// The videos a server holds for its tracks: each pair is a track's object id and its
    /// video's, or none for a track the server has no video for. Pairs the user made or took
    /// away stay as they are.
    pub async fn pair_server_videos(
        &mut self,
        pairs: &[(String, Option<String>)],
    ) -> LibraryResult<()> {
        let source = self.source;
        let mut write = self.write().await?;
        let changes: Vec<(i64, Option<String>)> = sqlx::query_as(
            "SELECT track.track_key,video.media_uri FROM json_each(?2) pair
                JOIN tracks track ON track.source_key=?1 AND track.object_id=json_extract(pair.value,'$[0]')
                JOIN track_details details ON details.track_key=track.track_key
                LEFT JOIN tracks video ON video.source_key=?1 AND video.object_id=json_extract(pair.value,'$[1]')
                WHERE coalesce(details.video_origin,?3)=?3 AND details.video_uri IS NOT video.media_uri",
        )
        .bind(source)
        .bind(serde_json::to_string(pairs)?)
        .bind(SERVER)
        .fetch_all(write.connection().await?)
        .await?;
        let keys = changes.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        write.read_keys::<Track>(&keys).await?;
        let mut touched = Touched::default();
        for (key, video) in changes {
            if let Some(mut track) = write.get::<Track>(key).await? {
                track.video_origin = video.as_ref().map(|_| SERVER.to_owned());
                track.video_uri = video;
                touched.tracks.insert(key);
                write.put(track);
            }
        }
        super::merge::resolve(&mut write, &mut touched).await?;
        self.commit(write).await
    }
}

impl Catalog {
    /// What the track at `uri` can pair with, in every source, the likeliest first: videos
    /// for a track, tracks without a video for a video. `query` narrows them by title and
    /// artist. The same artist's come first, of those the ones whose title shares the most
    /// words with the track's, and of two alike the one in the track's own source.
    pub async fn pair_candidates(
        &self,
        uri: &str,
        query: &str,
        limit: usize,
    ) -> LibraryResult<Vec<TrackView>> {
        let cancellation = ReadCancellation::default();
        let Some(track) = (self.track_keys(&[uri.to_owned()], &cancellation).await?)
            .first()
            .copied()
        else {
            return Ok(Vec::new());
        };
        self.loaded().await;
        let keys = {
            let snapshot = self.snapshot();
            let Some(asked) = snapshot.tracks.get(track.raw()) else {
                return Ok(Vec::new());
            };
            let videos = asked.flags & VIDEO == 0;
            let (title, artist) = (
                snapshot.text(asked.title).to_lowercase(),
                snapshot.text(asked.artist).to_lowercase(),
            );
            let words = query
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>();
            let mut found = snapshot
                .tracks
                .iter()
                .filter(|(_, record)| {
                    record.flags & (INDEXED | DELETED) == INDEXED
                        && (record.flags & VIDEO != 0) == videos
                        && (videos || record.flags & VIDEO_PAIR == 0)
                        && i64::from(record.key) != track.raw()
                })
                .filter_map(|(_, record)| {
                    let (other, by) = (
                        snapshot.text(record.title).to_lowercase(),
                        snapshot.text(record.artist).to_lowercase(),
                    );
                    words
                        .iter()
                        .all(|word| other.contains(word) || by.contains(word))
                        .then(|| {
                            let shared = title
                                .split_whitespace()
                                .filter(|word| other.contains(word))
                                .count();
                            let elsewhere = record.source != asked.source;
                            (
                                (by != artist, std::cmp::Reverse(shared), other, elsewhere),
                                record.key,
                            )
                        })
                })
                .collect::<Vec<_>>();
            found.sort();
            found
                .into_iter()
                .take(limit)
                .map(|(_, key)| TrackKey::from_raw(i64::from(key)))
                .collect::<Vec<_>>()
        };
        self.tracks(&keys, &cancellation).await
    }

    /// Pairs the track at `track_uri` with the video at `video_uri`, or with none. A scan's or
    /// a server's pair that is taken away stays away, and a scan's video is listed by itself
    /// again.
    pub async fn pair_video(&self, track_uri: &str, video_uri: Option<&str>) -> LibraryResult<()> {
        let mut write = self.write().await?;
        let Some(track) = write.by_natural::<Track>(track_uri).await? else {
            return Ok(());
        };
        let choice = match (video_uri, track.video_origin.as_deref()) {
            (Some(video), _) => Choice::Video(video),
            (None, Some(SCAN | SERVER)) => Choice::Removed,
            (None, Some(USER)) => Choice::Cleared,
            (None, _) => return Ok(()),
        };
        let mut touched = Touched::default();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        choose(&mut write, track_uri, choice, now, &mut touched).await?;
        super::merge::resolve(&mut write, &mut touched).await?;
        write.commit().await?;
        Ok(())
    }

    /// The choices people made for tracks' videos: each track with its video, or with none
    /// where they took its video away, and when.
    pub async fn video_choices(
        &self,
        uris: Option<&[String]>,
    ) -> LibraryResult<Vec<(String, Option<String>, i64)>> {
        let mut connection = self.acquire_reader().await?;
        Ok(sqlx::query_as(
            "SELECT media_uri,video_uri,changed_at FROM video_pairs
                WHERE ?1 IS NULL OR media_uri IN(SELECT value FROM json_each(?1))
                ORDER BY media_uri",
        )
        .bind(uris.map(serde_json::to_string).transpose()?)
        .fetch_all(&mut *connection)
        .await?)
    }

    /// Takes choices made on another device: a track with its video, with none, or with no
    /// choice any more, and when each was made.
    pub async fn put_video_choices(
        &self,
        choices: &[(String, Option<Option<String>>, i64)],
    ) -> LibraryResult<()> {
        let mut write = self.write().await?;
        let mut touched = Touched::default();
        for (uri, choice, changed_at) in choices {
            let choice = match choice {
                Some(Some(video)) => Choice::Video(video),
                Some(None) => Choice::Removed,
                None => Choice::Cleared,
            };
            choose(&mut write, uri, choice, *changed_at, &mut touched).await?;
        }
        super::merge::resolve(&mut write, &mut touched).await?;
        write.commit().await?;
        Ok(())
    }
}

/// What a person chose for a track's video.
#[derive(Clone, Copy)]
enum Choice<'a> {
    Video(&'a str),
    /// No video, where a scan or a server pairs one.
    Removed,
    /// Nothing of their own: a scan or a server pairs the track again.
    Cleared,
}

/// Holds a person's choice for the track at `uri`, and shows it on the track.
async fn choose(
    write: &mut Write<'_>,
    uri: &str,
    choice: Choice<'_>,
    changed_at: i64,
    touched: &mut Touched,
) -> LibraryResult<()> {
    let video = match choice {
        Choice::Video(video) => Some(Some(video)),
        Choice::Removed => Some(None),
        Choice::Cleared => None,
    };
    match video {
        Some(video) => sqlx::query(
            "INSERT INTO video_pairs(media_uri,video_uri,changed_at) VALUES(?1,?2,?3)
                ON CONFLICT(media_uri) DO UPDATE SET video_uri=excluded.video_uri,changed_at=excluded.changed_at",
        )
        .bind(uri)
        .bind(video)
        .bind(changed_at),
        None => sqlx::query("DELETE FROM video_pairs WHERE media_uri=?1").bind(uri),
    }
    .execute(write.connection().await?)
    .await?;
    write.changed(Scope::Paired {
        uris: vec![uri.to_owned()],
    });
    show(write, uri, choice, touched).await
}

/// Shows a person's choice on the track at `uri` once the Store has the track and the video.
async fn show(
    write: &mut Write<'_>,
    uri: &str,
    choice: Choice<'_>,
    touched: &mut Touched,
) -> LibraryResult<()> {
    let Some(mut track) = write.by_natural::<Track>(uri).await? else {
        return Ok(());
    };
    let (video, origin) = match choice {
        Choice::Video(video) => {
            if write.by_natural::<Track>(video).await?.is_none() {
                return Ok(());
            }
            (Some(video.to_owned()), Some(USER))
        }
        Choice::Removed => (None, Some(REMOVED)),
        Choice::Cleared => (None, None),
    };
    if track.video_uri == video && track.video_origin.as_deref() == origin {
        return Ok(());
    }
    // The video a scan paired by name stands by itself again.
    if track.video_origin.as_deref() == Some(SCAN)
        && let Some(previous) = track.video_uri.as_deref()
        && let Some(hidden) = write.by_natural::<Track>(previous).await?
    {
        super::files::write_track_membership(write, &[hidden.key.raw()], true, touched).await?;
    }
    track.video_uri = video;
    track.video_origin = origin.map(str::to_owned);
    touched.tracks.insert(track.key.raw());
    write.put(track);
    Ok(())
}

/// Writes the choices people made for tracks' videos, one a line after a version line.
pub(crate) async fn export_jsonl_on(
    connection: &mut sqlx::SqliteConnection,
    mut output: impl std::io::Write,
) -> LibraryResult<()> {
    output.write_all(b"{\"version\":1}\n")?;
    let choices: Vec<(String, Option<String>, i64)> =
        sqlx::query_as("SELECT media_uri,video_uri,changed_at FROM video_pairs ORDER BY media_uri")
            .fetch_all(connection)
            .await?;
    for choice in choices {
        serde_json::to_writer(&mut output, &choice)?;
        output.write_all(b"\n")?;
    }
    Ok(())
}

/// Replaces the choices people made for tracks' videos with the ones a backup holds. Each
/// source's tracks show them once the source is next read whole.
pub(crate) async fn import_jsonl_on(
    connection: &mut sqlx::SqliteConnection,
    input: impl std::io::BufRead,
) -> LibraryResult<()> {
    let mut lines = input.lines();
    let header: serde_json::Value =
        serde_json::from_str(&lines.next().transpose()?.unwrap_or_default())?;
    if header.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err(crate::LibraryError::InvalidRequest(
            "unsupported video pairs version".into(),
        ));
    }
    sqlx::query("DELETE FROM video_pairs")
        .execute(&mut *connection)
        .await?;
    for line in lines {
        let (track, video, changed_at): (String, Option<String>, i64) =
            serde_json::from_str(&line?)?;
        sqlx::query("INSERT INTO video_pairs(media_uri,video_uri,changed_at) VALUES(?1,?2,?3)")
            .bind(track)
            .bind(video)
            .bind(changed_at)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Shows on a source's tracks the choices people made for them that they do not show yet:
/// ones made before the track or its video was listed here, and ones a backup brought or
/// took away.
pub(super) async fn show_choices(
    write: &mut Write<'_>,
    source: SourceKey,
    touched: &mut Touched,
) -> LibraryResult<()> {
    let waiting: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT pair.media_uri,pair.video_uri FROM video_pairs pair
            JOIN tracks track ON track.media_uri=pair.media_uri AND track.source_key=?1
            JOIN track_details details ON details.track_key=track.track_key
            WHERE details.video_uri IS NOT pair.video_uri
                OR details.video_origin IS NOT iif(pair.video_uri IS NULL,?2,?3)",
    )
    .bind(source)
    .bind(REMOVED)
    .bind(USER)
    .fetch_all(write.connection().await?)
    .await?;
    for (uri, video) in waiting {
        let choice = video.as_deref().map_or(Choice::Removed, Choice::Video);
        show(write, &uri, choice, touched).await?;
    }
    let cleared: Vec<String> = sqlx::query_scalar(
        "SELECT track.media_uri FROM tracks track
            JOIN track_details details ON details.track_key=track.track_key
            WHERE track.source_key=?1 AND details.video_origin IN(?2,?3)
                AND NOT EXISTS(SELECT 1 FROM video_pairs pair WHERE pair.media_uri=track.media_uri)",
    )
    .bind(source)
    .bind(REMOVED)
    .bind(USER)
    .fetch_all(write.connection().await?)
    .await?;
    for uri in cleared {
        show(write, &uri, Choice::Cleared, touched).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_pairs_with_the_track_it_is_named_after() {
        let tracks = [
            "01 - Song.flac",
            "02 - Other.flac",
            "02 - Other (Live).flac",
            "03 - case.flac",
        ];
        fn pairs<'a>(tracks: &[&'a str], videos: &[&'a str]) -> Vec<(&'a str, &'a str)> {
            named_pairs(tracks, videos)
                .into_iter()
                .map(|(track, video)| (tracks[track], videos[video]))
                .collect()
        }
        let paired = |videos: &[&'static str]| pairs(&tracks, videos);
        // The same name, a type after a dash, or anything after a space or a bracket.
        for video in [
            "01 - Song.mp4",
            "01 - Song-video.mkv",
            "01 - Song-lyrics.mp4",
            "01 - Song-anything.webm",
            "01 - Song (Official Video).mp4",
            "01 - Song [dQw4w9WgXcQ].mp4",
        ] {
            assert_eq!(paired(&[video]), [("01 - Song.flac", video)], "{video}");
        }
        // An artist's videos, another name and another case pair with nothing.
        for video in [
            "01 - Song-live.mp4",
            "01 - Song-concert.mp4",
            "01 - Song-interview.mp4",
            "01 - Song-behindthescenes.mp4",
            "01 - Songs.mp4",
            "03 - CASE.mp4",
        ] {
            assert_eq!(paired(&[video]), [], "{video}");
        }
        // The longest track name a video starts with is its track.
        assert_eq!(
            paired(&["02 - Other (Live)-video.mp4"]),
            [("02 - Other (Live).flac", "02 - Other (Live)-video.mp4")]
        );
        // The video named as the track wins, and a lyrics video loses.
        assert_eq!(
            paired(&[
                "01 - Song-lyrics.mp4",
                "01 - Song-video.mp4",
                "01 - Song.mp4"
            ]),
            [("01 - Song.flac", "01 - Song.mp4")]
        );
        assert_eq!(
            paired(&["01 - Song-lyrics.mp4", "01 - Song-video.mp4"]),
            [("01 - Song.flac", "01 - Song-video.mp4")]
        );
    }
}
