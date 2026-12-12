//! The upgrade of a Store a release wrote: one step per schema version since 0.17's 60, run in
//! place in one transaction. A branch that changes the schema raises `STORE_VERSION` and adds
//! the step from the version before it. A step keeps its own text of what it creates, since
//! `STORE_SCHEMA` moves on.

use std::path::Path;

use sqlx::{Connection, SqliteConnection};

use crate::schema::{STORE_SCHEMA, STORE_VERSION};
use crate::{LibraryError, LibraryResult};

/// The schema 0.17 released, where the steps start.
const RELEASED: i64 = 60;

/// Upgrades the Store at `path` when a release since 0.17 wrote it, and says whether its
/// albums resolve again; `None` when it is new or already this version's. Any other Store
/// fails, and so does one the steps leave unlike a new Store: the caller rebuilds both.
pub(crate) async fn upgrade(path: &Path) -> LibraryResult<Option<bool>> {
    let mut connection = crate::db::open_writer(path).await?;
    let upgraded = async {
        let version = crate::schema::pragma(&mut connection, "user_version").await?;
        match version {
            0 | STORE_VERSION => return Ok(None),
            RELEASED..STORE_VERSION => {}
            version => {
                return Err(LibraryError::Migration(format!(
                    "the Store has schema {version}, this version has {STORE_VERSION}"
                )));
            }
        }
        let mut transaction = connection.begin().await?;
        if version < 61 {
            to_61(&mut *transaction).await?;
        }
        if version < 62 {
            to_62(&mut *transaction).await?;
        }
        if version < 63 {
            to_63(&mut *transaction).await?;
        }
        if version < 64 {
            to_64(&mut *transaction).await?;
        }
        if version < 65 {
            to_65(&mut *transaction).await?;
        }
        if version < 66 {
            to_66(&mut *transaction).await?;
        }
        if version < 67 {
            to_67(&mut *transaction).await?;
        }
        if version < 68 {
            to_68(&mut *transaction).await?;
        }
        if version < 69 {
            to_69(&mut *transaction).await?;
        }
        if version < 70 {
            to_70(&mut *transaction).await?;
        }
        if version < 71 {
            to_71(&mut *transaction).await?;
        }
        if version < 72 {
            to_72(&mut *transaction).await?;
        }
        if version < 73 {
            to_73(&mut *transaction).await?;
        }
        if version < 74 {
            to_74(&mut *transaction).await?;
        }
        if version < 75 {
            to_75(&mut *transaction).await?;
        }
        if version < 76 {
            to_76(&mut *transaction).await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version={STORE_VERSION}"
        )))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        tracing::info!(from = version, to = STORE_VERSION, "upgraded the Store");
        // A Store whose old shape was not the release's keeps what the steps carried.
        if !is_new_shape(&mut connection).await? {
            return Err(LibraryError::Migration(
                "the upgraded Store has other tables than a new one".into(),
            ));
        }
        // 63 classifies albums by their release types anew.
        Ok(Some(version < 63))
    }
    .await;
    connection.close().await?;
    upgraded
}

/// Marks a Store the Catalog could not load for a rebuild on the next start, when the failure
/// is the Store's: it is damaged, or lacks this version's tables or columns. A failed read the
/// Store's shape cannot explain is left alone, so it does not rebuild the Store on every start.
pub(crate) async fn condemn(
    connection: &mut SqliteConnection,
    error: &LibraryError,
) -> LibraryResult<bool> {
    let unusable = match error {
        LibraryError::Damaged(_) => true,
        LibraryError::InvalidStore(_) => !is_new_shape(connection).await?,
        _ => false,
    };
    if unusable {
        sqlx::query("PRAGMA user_version=-1")
            .execute(connection)
            .await?;
    }
    Ok(unusable)
}

/// Whether the Store has a new Store's tables, columns in their order, and indexes.
async fn is_new_shape(connection: &mut SqliteConnection) -> LibraryResult<bool> {
    type Shape = Vec<(String, String, String, i64, Option<String>, i64)>;
    const COLUMNS: &str = "SELECT s.name,c.name,c.type,c.\"notnull\",c.dflt_value,c.pk
        FROM sqlite_schema s JOIN pragma_table_info(s.name) c
        WHERE s.type='table' AND s.name NOT LIKE 'sqlite_%' ORDER BY s.name,c.cid";
    const INDEXES: &str = "SELECT tbl_name,name FROM sqlite_schema
        WHERE type<>'table' AND sql IS NOT NULL ORDER BY tbl_name,name";
    let mut new = SqliteConnection::connect("sqlite::memory:").await?;
    sqlx::raw_sql(STORE_SCHEMA).execute(&mut new).await?;
    let columns: Shape = sqlx::query_as(COLUMNS).fetch_all(&mut new).await?;
    let indexes: Vec<(String, String)> = sqlx::query_as(INDEXES).fetch_all(&mut new).await?;
    new.close().await?;
    // The lyrics search tables are not in the schema text.
    let named = |table: &String| columns.iter().any(|column| column.0 == *table);
    let mut stored: Shape = sqlx::query_as(COLUMNS).fetch_all(&mut *connection).await?;
    stored.retain(|column| named(&column.0));
    let mut stored_indexes: Vec<(String, String)> =
        sqlx::query_as(INDEXES).fetch_all(connection).await?;
    stored_indexes.retain(|index| named(&index.0));
    Ok(stored == columns && stored_indexes == indexes)
}

/// 0.17 kept its counts from outside Rufin by source and object id, and the 0.16 baselines of
/// file-library tracks as native counts, which those tracks never show. Both become play
/// counts.
async fn to_61(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE TABLE play_counts (
            media_uri TEXT NOT NULL CHECK (media_uri <> ''),
            period TEXT NOT NULL,
            plays INTEGER NOT NULL CHECK (plays >= 0),
            skips INTEGER NOT NULL DEFAULT 0 CHECK (skips >= 0),
            last_played_at INTEGER,
            PRIMARY KEY(media_uri, period)
        ) STRICT, WITHOUT ROWID;",
    )
    .execute(&mut *connection)
    .await?;
    let counts = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{} FROM legacy_activity",
        crate::activity::RELEASED_COUNTS
    )))
    .fetch_all(&mut *connection)
    .await?;
    crate::activity::carry_released_counts(&mut *connection, counts).await?;
    let files = "source_key IN(SELECT source_key FROM sources WHERE kind IN('local','webdav','smb')) AND native_play_count IS NOT NULL";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO play_counts(media_uri,period,plays,skips,last_played_at)
            SELECT media_uri,'lifetime',native_play_count,0,native_last_played FROM tracks WHERE {files} {};
         UPDATE tracks SET native_play_count=NULL,native_last_played=NULL WHERE {files};
         DROP TABLE legacy_activity;",
        crate::activity::ADD_PLAY_COUNTS
    )))
    .execute(connection)
    .await?;
    Ok(())
}

/// 0.17 named a playlist's one folder in its row, and a folder held one kind.
async fn to_62(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE TABLE playlist_folder_playlists (
            playlist_key INTEGER NOT NULL REFERENCES playlists ON DELETE CASCADE,
            folder_key INTEGER NOT NULL REFERENCES playlist_folders ON DELETE CASCADE,
            PRIMARY KEY(playlist_key, folder_key)
        ) STRICT, WITHOUT ROWID;
        CREATE INDEX playlist_folder_playlists_folder_idx ON playlist_folder_playlists(folder_key);
        CREATE TABLE playlist_folder_smart_playlists (
            smart_playlist_key INTEGER NOT NULL REFERENCES smart_playlists ON DELETE CASCADE,
            folder_key INTEGER NOT NULL REFERENCES playlist_folders ON DELETE CASCADE,
            PRIMARY KEY(smart_playlist_key, folder_key)
        ) STRICT, WITHOUT ROWID;
        CREATE INDEX playlist_folder_smart_playlists_folder_idx ON playlist_folder_smart_playlists(folder_key);
        INSERT INTO playlist_folder_playlists(playlist_key,folder_key)
            SELECT playlist_key,playlist_folder_key FROM playlists
            WHERE playlist_folder_key IN(SELECT folder_key FROM playlist_folders);
        INSERT INTO playlist_folder_smart_playlists(smart_playlist_key,folder_key)
            SELECT smart_playlist_key,playlist_folder_key FROM smart_playlists
            WHERE playlist_folder_key IN(SELECT folder_key FROM playlist_folders);
        DROP INDEX playlists_folder_idx;
        DROP INDEX smart_playlists_folder_idx;
        ALTER TABLE playlists DROP COLUMN playlist_folder_key;
        ALTER TABLE smart_playlists DROP COLUMN playlist_folder_key;
        ALTER TABLE playlist_folders DROP COLUMN smart;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// 0.17 kept MusicBrainz's release types per album; they are kept per release identity, and
/// an album asks for them only when no source typed it.
async fn to_63(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE TABLE musicbrainz_release_types (
            identity TEXT PRIMARY KEY,
            release_types BLOB NOT NULL
        ) STRICT, WITHOUT ROWID;
        INSERT OR IGNORE INTO musicbrainz_release_types(identity,release_types)
            SELECT lookup_identity,release_types FROM album_release_observations;
        DROP TABLE album_release_observations;
        ALTER TABLE albums DROP COLUMN release_lookup_identity;
        CREATE INDEX albums_release_identity_idx ON albums(release_identity) WHERE release_identity IS NOT NULL;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Radio stations: a server's, and the ones Rufin keeps.
async fn to_64(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE TABLE stations (
            station_key INTEGER PRIMARY KEY,
            -- The server that keeps the station; NULL when Rufin does.
            source_key INTEGER REFERENCES sources ON DELETE CASCADE,
            object_id TEXT NOT NULL CHECK (object_id <> ''),
            name TEXT NOT NULL,
            stream_url TEXT NOT NULL CHECK (stream_url <> ''),
            homepage TEXT NOT NULL DEFAULT '',
            cover TEXT,
            -- The address of its picture, where the search that found it gave one.
            logo TEXT,
            -- The picture a person chose for it.
            artwork_bytes BLOB,
            artwork_mime TEXT,
            artwork_revision TEXT,
            -- Its place among the stations of its source, as a person ordered them.
            position INTEGER NOT NULL DEFAULT 0
        ) STRICT;
        CREATE INDEX stations_source_idx ON stations(source_key, object_id);",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Picked lyrics are found without reading the lyrics cache.
async fn to_65(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE INDEX lyrics_cache_picked_idx ON lyrics_cache(media_uri, authority, role, language, script) WHERE picked;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A peer source is listed whole again: its owner now tells each track's own picture and its
/// album's, which no change since the last sync names.
async fn to_66(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql("UPDATE sources SET synced_at=NULL, freshness=NULL WHERE kind='peer';")
        .execute(connection)
        .await?;
    Ok(())
}

/// Lists sort by the audio properties, so they move from the details JSON to typed columns
/// the Catalog holds; the file size stays in the JSON. Tracks take their file's modified time:
/// SMB and document listings carry it in their revisions, which the files take, and Navidrome
/// lists it again in a full sync. WebDAV gives it with its next listing.
async fn to_67(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE tracks ADD COLUMN bitrate_kbps INTEGER;
        ALTER TABLE tracks ADD COLUMN sample_rate_hz INTEGER;
        ALTER TABLE tracks ADD COLUMN bit_depth INTEGER;
        ALTER TABLE tracks ADD COLUMN channels INTEGER;
        UPDATE tracks SET (bitrate_kbps,sample_rate_hz,bit_depth,channels)=(
            SELECT json_extract(metadata,'$.audio_properties.bitrate_kbps'),
                json_extract(metadata,'$.audio_properties.sample_rate_hz'),
                json_extract(metadata,'$.audio_properties.bit_depth'),
                json_extract(metadata,'$.audio_properties.channels')
            FROM track_details WHERE track_details.track_key=tracks.track_key)
        WHERE track_key IN (SELECT track_key FROM track_details
            WHERE json_type(metadata,'$.audio_properties')='object');
        UPDATE track_details SET metadata=jsonb_remove(metadata,
            '$.audio_properties.bitrate_kbps','$.audio_properties.sample_rate_hz',
            '$.audio_properties.bit_depth','$.audio_properties.channels')
        WHERE json_type(metadata,'$.audio_properties')='object';
        UPDATE track_details SET metadata=jsonb_remove(metadata,'$.audio_properties')
        WHERE json(json_extract(metadata,'$.audio_properties'))='{}';
        ALTER TABLE tracks ADD COLUMN modified_at INTEGER;
        UPDATE files SET mtime_ns=(CAST(substr(revision,1,instr(revision,':')-1) AS INTEGER)
            -116444736000000000)*100
        WHERE mtime_ns=0 AND instr(revision,':')>0
            AND CAST(substr(revision,1,instr(revision,':')-1) AS INTEGER)>116444736000000000
            AND source_key IN (SELECT source_key FROM sources WHERE kind='smb');
        UPDATE files SET mtime_ns=CAST(substr(revision,1,instr(revision,':')-1) AS INTEGER)*1000000
        WHERE mtime_ns=0 AND path LIKE 'content:%' AND instr(revision,':')>0;
        UPDATE tracks SET modified_at=(SELECT file.mtime_ns/1000000000
            FROM track_details details JOIN files file ON file.source_key=tracks.source_key
                AND file.path=coalesce(details.cue_path,details.source_path)
            WHERE details.track_key=tracks.track_key AND file.mtime_ns>0);
        UPDATE sources SET synced_at=NULL, freshness=NULL WHERE kind='navidrome';",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A genre holds only the tracks tagged with it, or untagged on an album its source gave it,
/// so its covers are picked again from those.
async fn to_68(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql("UPDATE tags SET mosaic=NULL WHERE kind=0;")
        .execute(connection)
        .await?;
    Ok(())
}

/// Source playlists are read whole on every refresh: a server's playlist date does not move
/// when its entries' tracks go missing or return.
async fn to_69(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE playlists DROP COLUMN provider_revision;
        ALTER TABLE playlists DROP COLUMN valid_until;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A track can be paired with a video, and servers are read whole again for their music
/// videos and the videos of their tracks.
async fn to_70(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE track_details ADD COLUMN video_uri TEXT;
        ALTER TABLE track_details ADD COLUMN video_origin TEXT;
        CREATE INDEX track_details_video_idx ON track_details(video_uri) WHERE video_uri IS NOT NULL;
        CREATE TABLE video_pairs (
            media_uri TEXT PRIMARY KEY CHECK (media_uri <> ''),
            video_uri TEXT,
            changed_at INTEGER NOT NULL
        ) STRICT;
        UPDATE sources SET synced_at=NULL, freshness=NULL
        WHERE kind IN('jellyfin','emby','plex');",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Favorites keep when they were made. Rufin's own favorites were made when they last changed.
async fn to_71(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE tracks ADD COLUMN native_favorited_at INTEGER;
        ALTER TABLE albums ADD COLUMN native_favorited_at INTEGER;
        ALTER TABLE artists ADD COLUMN native_favorited_at INTEGER;
        ALTER TABLE user_state ADD COLUMN favorited_at INTEGER;
        UPDATE user_state SET favorited_at=changed_at WHERE favorite=1;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Playlist files are found by name. The ones in a document folder were never found, so the
/// next walk lists them anew and their playlists are made.
async fn to_72(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "DROP INDEX files_playlist_idx;
        CREATE INDEX files_playlist_idx ON files(source_key, file_key)
            WHERE lower(relative_path) LIKE '%.m3u' OR lower(relative_path) LIKE '%.m3u8' OR lower(relative_path) LIKE '%.pls' OR lower(relative_path) LIKE '%.xspf';
        DELETE FROM files WHERE root LIKE 'rufin-document:%' AND kind<>'directory'
            AND (lower(relative_path) LIKE '%.m3u' OR lower(relative_path) LIKE '%.m3u8' OR lower(relative_path) LIKE '%.pls' OR lower(relative_path) LIKE '%.xspf');",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The saved queue becomes the first of the queues the Store keeps.
async fn to_73(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "CREATE TABLE queues (
            queue_key INTEGER PRIMARY KEY,
            current_index INTEGER,
            progress_millis INTEGER NOT NULL DEFAULT 0 CHECK (progress_millis >= 0),
            repeat_mode TEXT NOT NULL DEFAULT 'none' CHECK (repeat_mode IN ('none', 'one', 'all')),
            shuffled INTEGER NOT NULL DEFAULT 0 CHECK (shuffled IN (0, 1)),
            played INTEGER NOT NULL DEFAULT 0 CHECK (played IN (0, 1)),
            stopped_at INTEGER,
            context_key INTEGER
        ) STRICT;
        INSERT INTO queues(queue_key,current_index,progress_millis,repeat_mode,shuffled,played)
            SELECT 1,current_index,progress_millis,repeat_mode,shuffled,current_index IS NOT NULL FROM queue_state;
        INSERT OR IGNORE INTO queues(queue_key) SELECT 1 FROM queue_entries LIMIT 1;
        DROP TABLE queue_state;
        ALTER TABLE queue_entries RENAME TO queue_entries_old;
        CREATE TABLE queue_entries (
            queue_key INTEGER NOT NULL REFERENCES queues,
            entry_id INTEGER NOT NULL,
            track_key INTEGER NOT NULL REFERENCES tracks,
            rank BLOB NOT NULL,
            shuffle_rank BLOB,
            provenance TEXT,
            context_key INTEGER REFERENCES queue_contexts,
            source_rank INTEGER,
            PRIMARY KEY (queue_key, entry_id)
        ) STRICT;
        INSERT INTO queue_entries(queue_key,entry_id,track_key,rank,shuffle_rank,provenance,context_key,source_rank)
            SELECT 1,entry_id,track_key,rank,shuffle_rank,provenance,context_key,source_rank FROM queue_entries_old;
        DROP TABLE queue_entries_old;
        CREATE INDEX queue_entries_track_idx ON queue_entries(track_key);
        CREATE INDEX queue_entries_context_idx ON queue_entries(context_key) WHERE context_key IS NOT NULL;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A document folder's file is named by its path in the folder, as any file is, and its link
/// is kept apart: a stored path no longer carries each folder's link, nor the file's identity
/// and link after a `#`. The files are read again, so their tracks take the names their places
/// give them on every install.
async fn to_74(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql("ALTER TABLE files ADD COLUMN access_uri TEXT;")
        .execute(&mut *connection)
        .await?;
    let rows: Vec<(i64, i64, String, String, String, String)> = sqlx::query_as(
        "SELECT file_key,source_key,path,root,relative_path,kind FROM files
         WHERE root LIKE 'rufin-document:%' ORDER BY file_key",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut taken = std::collections::HashSet::new();
    for (key, source, old, root, relative, kind) in rows {
        let Ok(mut path) = url::Url::parse(&root) else {
            continue;
        };
        if let Ok(mut parts) = path.path_segments_mut() {
            parts.pop_if_empty();
            for part in relative.split('/').filter(|part| !part.is_empty()) {
                parts.push(part);
            }
            if relative.is_empty() {
                parts.push("");
            }
        }
        let path = String::from(path);
        let link = if kind == "directory" {
            url::Url::parse(&old).ok().and_then(|old| {
                let last = old.path_segments()?.rfind(|part| !part.is_empty())?;
                let last = percent_encoding::percent_decode_str(last)
                    .decode_utf8()
                    .ok()?;
                let (_, link) = last.split_once('\u{1f}')?;
                Some(
                    percent_encoding::percent_decode_str(link)
                        .decode_utf8()
                        .ok()?
                        .into_owned(),
                )
            })
        } else {
            url::Url::parse(&old)
                .ok()
                .and_then(|old| fragment_link(old.fragment()?))
        };
        // Two stored names of one place leave one row; the next walk lists the file again.
        if !taken.insert((source, path.clone())) {
            sqlx::query("DELETE FROM files WHERE file_key=?1")
                .bind(key)
                .execute(&mut *connection)
                .await?;
            continue;
        }
        sqlx::query("UPDATE files SET path=?2,access_uri=?3,parse_version=NULL WHERE file_key=?1")
            .bind(key)
            .bind(&path)
            .bind(&link)
            .execute(&mut *connection)
            .await?;
        for statement in [
            "UPDATE track_details SET source_path=?2 WHERE source_path=?1",
            "UPDATE track_details SET cue_path=?2 WHERE cue_path=?1",
            "UPDATE file_inputs SET path=?2 WHERE path=?1",
            "UPDATE local_locators SET path=?2 WHERE path=?1",
        ] {
            sqlx::query(statement)
                .bind(&old)
                .bind(&path)
                .execute(&mut *connection)
                .await?;
        }
    }
    // A linked playlist file in a document folder is named the same way.
    let unpack = |path: &str| {
        let path = path
            .rsplit_once('#')
            .filter(|(_, fragment)| fragment_link(fragment).is_some())
            .map_or(path, |(path, _)| path);
        path.split('/')
            .map(|part| part.split('\u{1f}').next().unwrap_or(part))
            .collect::<Vec<_>>()
            .join("/")
    };
    for table in ["playlist_file_links", "playlist_file_ignored"] {
        let paths: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT path FROM {table} WHERE path LIKE '@document:%'"
        )))
        .fetch_all(&mut *connection)
        .await?;
        for old in paths {
            let path = unpack(&old);
            if path != old {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE OR IGNORE {table} SET path=?2 WHERE path=?1"
                )))
                .bind(&old)
                .bind(&path)
                .execute(&mut *connection)
                .await?;
            }
        }
    }
    Ok(())
}

/// One decode measures everything about a track's audio. Loudness gains its range and the
/// gating blocks an album's loudness is combined from; outlines are stored anew, as a fixed
/// number of bytes, so the old ones go and come back as tracks are decoded. Rows show what
/// was measured, so tracks are found by their audio hash.
async fn to_75(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE loudness ADD COLUMN loudness_range REAL;
        ALTER TABLE loudness ADD COLUMN blocks BLOB;
        DROP TABLE waveform;
        CREATE TABLE waveform (audio_hash BLOB PRIMARY KEY, peaks BLOB NOT NULL) STRICT, WITHOUT ROWID;
        CREATE TABLE analysis (
            audio_hash BLOB PRIMARY KEY, pass INTEGER NOT NULL, outcome INTEGER NOT NULL,
            length_micros INTEGER, audible_start_micros INTEGER, audible_end_micros INTEGER,
            bpm REAL
        ) STRICT, WITHOUT ROWID;
        CREATE INDEX track_details_hash_idx ON track_details(audio_hash) WHERE audio_hash IS NOT NULL;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A decode keeps the audio's cues, which the join of two tracks is fitted to.
async fn to_76(connection: &mut SqliteConnection) -> LibraryResult<()> {
    sqlx::raw_sql(
        "ALTER TABLE analysis ADD COLUMN cue_in_micros INTEGER;
        ALTER TABLE analysis ADD COLUMN cue_out_micros INTEGER;
        ALTER TABLE analysis ADD COLUMN cross_micros INTEGER;",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The link a stored document path carried after its identity: `#<identity>!<link>`.
fn fragment_link(fragment: &str) -> Option<String> {
    let (_, link) = fragment.split_once('!')?;
    Some(
        percent_encoding::percent_decode_str(link)
            .decode_utf8()
            .ok()?
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_steps_alone_give_a_released_store_a_new_stores_shape() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.sqlite3");
        let mut released = crate::db::open_writer(&path).await.unwrap();
        sqlx::raw_sql(include_str!("../../tests/fixtures/store-0.17.1.sql"))
            .execute(&mut released)
            .await
            .unwrap();
        released.close().await.unwrap();
        // A Store the steps leave unlike a new one fails here, and is rebuilt.
        assert_eq!(upgrade(&path).await.unwrap(), Some(true));
        assert_eq!(upgrade(&path).await.unwrap(), None);
    }
}
