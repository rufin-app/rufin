//! The loudness playback reads: a track's audio hash, album loudness by its members, and the
//! R128 tags Rufin may write. Source gains in track metadata take precedence; measuring,
//! scheduling and tag writing stay outside Library.

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::{Catalog, LibraryError, LibraryResult, ReadCancellation, Scope, SourceKey, TrackKey};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoudnessMeasurement {
    pub integrated_lufs: Option<f64>,
    pub true_peak: Option<f64>,
    pub replay_gain_db: Option<f64>,
    pub replay_gain_peak: Option<f64>,
}

/// What analysis measured for a track that its file does not state, so its tags may take it.
#[derive(Clone, Debug, FromRow, PartialEq)]
pub struct MeasuredTags {
    pub track_key: TrackKey,
    pub track_lufs: Option<f64>,
    pub album_lufs: Option<f64>,
    pub bpm: Option<f64>,
}

/// The key of an album's analysed loudness: the 16-hex-character prefixes of its indexed
/// members' audio hashes in hash order, NULL while one is unknown.
pub(crate) fn album_members_sql(album: &str) -> String {
    format!(
        "(SELECT CASE WHEN count(*)=count(analysis_details.audio_hash) THEN group_concat(substr(hex(analysis_details.audio_hash),1,16),'' ORDER BY analysis_details.audio_hash) END
          FROM tracks analysis_member JOIN track_details analysis_details USING(track_key)
          WHERE analysis_member.album_key={album} AND analysis_member.indexed=1)"
    )
}

fn measured_tags_sql(condition: &str, limit: &str) -> String {
    let members = album_members_sql("track.album_key");
    format!(
        "SELECT * FROM (SELECT track.track_key,
            CASE WHEN json_extract(details.metadata,'$.source_loudness.integrated_lufs') IS NULL THEN measured.integrated_lufs END track_lufs,
            CASE WHEN json_extract(details.metadata,'$.source_loudness.integrated_lufs') IS NULL AND measured.audio_hash IS NOT NULL THEN
              coalesce((SELECT json_extract(member_details.metadata,'$.album_loudness.integrated_lufs') FROM tracks member JOIN track_details member_details USING(track_key)
                    WHERE member.album_key=track.album_key AND member.indexed=1 AND json_extract(member_details.metadata,'$.album_loudness.integrated_lufs') IS NOT NULL LIMIT 1),
                  (SELECT integrated_lufs FROM album_loudness WHERE members={members})) END album_lufs,
            CASE WHEN coalesce(track.bpm,0)=0 THEN decoded.bpm END bpm
          FROM tracks track JOIN track_details details USING(track_key)
          LEFT JOIN loudness measured ON measured.audio_hash=details.audio_hash
          LEFT JOIN analysis decoded ON decoded.audio_hash=details.audio_hash
          WHERE track.indexed=1 AND {condition})
         WHERE coalesce(track_lufs,album_lufs,bpm) IS NOT NULL ORDER BY track_key {limit}"
    )
}

impl Catalog {
    /// Indexed tracks of the source, in key order, with what analysis measured and their files
    /// lack: loudness where the source gives no gain, and a tempo where it gives none.
    pub async fn measured_tags_page(
        &self,
        source: SourceKey,
        after: Option<TrackKey>,
        limit: usize,
        cancellation: &ReadCancellation,
    ) -> LibraryResult<Vec<MeasuredTags>> {
        if limit == 0 || limit > 128 {
            return Err(LibraryError::InvalidRequest(
                "measured tags page limit must be between 1 and 128".to_string(),
            ));
        }
        let mut connection = self.acquire_cancellable(cancellation).await?;
        let result = sqlx::query_as::<_, MeasuredTags>(sqlx::AssertSqlSafe(measured_tags_sql(
            "track.source_key=?1 AND track.track_key>?2",
            "LIMIT ?3",
        )))
        .bind(source)
        .bind(after.map_or(0, TrackKey::raw))
        .bind(limit as i64)
        .fetch_all(&mut *connection)
        .await;
        result.map_err(Into::into)
    }

    /// `measured_tags_page` for these tracks.
    pub async fn measured_tags(&self, tracks: &[TrackKey]) -> LibraryResult<Vec<MeasuredTags>> {
        let keys = tracks.iter().map(|track| track.raw()).collect::<Vec<_>>();
        let mut connection = self.acquire_reader().await?;
        let result = sqlx::query_as::<_, MeasuredTags>(sqlx::AssertSqlSafe(measured_tags_sql(
            "track.track_key IN (SELECT value FROM json_each(?1))",
            "",
        )))
        .bind(serde_json::to_string(&keys)?)
        .fetch_all(&mut *connection)
        .await;
        result.map_err(Into::into)
    }

    /// Records the hash of a track's audio while its revision is the one that was hashed.
    pub async fn put_audio_hash(
        &self,
        track: TrackKey,
        revision: [u8; 32],
        hash: [u8; 32],
    ) -> LibraryResult<bool> {
        let mut write = self.write().await?;
        let changed = sqlx::query("UPDATE track_details SET audio_hash=?3 WHERE track_key=?1 AND audio_revision=?2 AND audio_hash IS NOT ?3")
            .bind(track)
            .bind(revision.as_slice())
            .bind(hash.as_slice())
            .execute(write.connection().await?)
            .await?
            .rows_affected()
            > 0;
        if changed {
            write.changed(Scope::Analysis { hash });
            write.read_measured(&[track]).await?;
        }
        write.commit().await?;
        Ok(changed)
    }

    /// Stores an album's loudness under the audio hashes of the members it measured, keyed as
    /// `album_members_sql` keys them.
    pub async fn put_album_loudness(
        &self,
        members: &[[u8; 32]],
        integrated_lufs: Option<f64>,
        true_peak: Option<f64>,
    ) -> LibraryResult<bool> {
        let mut members = members.to_vec();
        members.sort_unstable();
        let key = members
            .iter()
            .flat_map(|hash| &hash[..8])
            .map(|byte| format!("{byte:02X}"));
        let mut write = self.write().await?;
        let row = (key.collect(), integrated_lufs, true_peak);
        let changed = write_album_loudness(&mut write, &[row]).await?;
        write.commit().await?;
        Ok(changed)
    }

    /// The stored album loudness by members key, all of it or of these members keys:
    /// integrated loudness and true peak.
    pub async fn album_loudness_rows(
        &self,
        members: Option<&[String]>,
    ) -> LibraryResult<Vec<(String, Option<f64>, Option<f64>)>> {
        let mut connection = self.acquire_reader().await?;
        Ok(sqlx::query_as(
            "SELECT members,integrated_lufs,true_peak FROM album_loudness
             WHERE ?1 IS NULL OR members IN(SELECT value FROM json_each(?1)) ORDER BY members",
        )
        .bind(members.map(serde_json::to_string).transpose()?)
        .fetch_all(&mut *connection)
        .await?)
    }

    /// Writes album loudness by members key, in one Write.
    pub async fn put_album_loudness_rows(
        &self,
        rows: &[(String, Option<f64>, Option<f64>)],
    ) -> LibraryResult<()> {
        let mut write = self.write().await?;
        write_album_loudness(&mut write, rows).await?;
        write.commit().await?;
        Ok(())
    }
}

/// The one album loudness statement, by members key; a changed row raises
/// `Scope::AlbumLoudness`.
/// Whether one changed.
async fn write_album_loudness(
    write: &mut crate::catalog::write::Write<'_>,
    rows: &[(String, Option<f64>, Option<f64>)],
) -> LibraryResult<bool> {
    for (_, lufs, peak) in rows {
        valid(*lufs, *peak)?;
    }
    let changed: Vec<String> = sqlx::query_scalar(
        "INSERT INTO album_loudness(members,integrated_lufs,true_peak) SELECT value->>0,value->>1,value->>2 FROM json_each(?1) WHERE true
         ON CONFLICT(members) DO UPDATE SET integrated_lufs=excluded.integrated_lufs,true_peak=excluded.true_peak
         WHERE (integrated_lufs,true_peak) IS NOT (excluded.integrated_lufs,excluded.true_peak) RETURNING members",
    )
    .bind(serde_json::to_string(rows)?)
    .fetch_all(write.connection().await?)
    .await?;
    let any = !changed.is_empty();
    for members in changed {
        write.changed(Scope::AlbumLoudness { members });
    }
    Ok(any)
}

/// A measurement holds something, and what it holds are numbers a meter can give.
pub(crate) fn valid(integrated_lufs: Option<f64>, true_peak: Option<f64>) -> LibraryResult<()> {
    let peak = true_peak.is_none_or(|value| value.is_finite() && value >= 0.0);
    if (integrated_lufs.is_some() || true_peak.is_some())
        && integrated_lufs.is_none_or(f64::is_finite)
        && peak
    {
        Ok(())
    } else {
        Err(LibraryError::InvalidRequest(
            "invalid loudness measurement".into(),
        ))
    }
}
