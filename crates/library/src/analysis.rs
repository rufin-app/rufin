//! What Rufin measured from a track's audio, keyed by the hash of that audio: loudness, the
//! seekbar outline, the AcoustID fingerprint, and what the decode found, the tempo and the
//! audio's cues among it. A decode carries the version of the pass that made it, so a newer one replaces an older
//! one and never the other way. Deciding what to measure, and measuring, stay outside Library.

use serde::{Deserialize, Serialize};

use crate::{Catalog, LibraryError, LibraryResult, Scope, SourceKey, TrackKey};

/// How many points a stored outline may have.
const WAVEFORM_POINTS: usize = 2048;
const WAVEFORM_VERSION: u8 = 1;

/// How the decode of some audio ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum DecodeOutcome {
    /// All of it decoded.
    Complete,
    /// It decoded, to less than its track says it lasts.
    CutShort,
    /// It could not be decoded.
    Damaged,
}

impl DecodeOutcome {
    pub(crate) const fn stored(self) -> i64 {
        match self {
            Self::Complete => 0,
            Self::CutShort => 1,
            Self::Damaged => 2,
        }
    }

    pub(crate) const fn from_stored(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::Complete),
            1 => Some(Self::CutShort),
            2 => Some(Self::Damaged),
            _ => None,
        }
    }
}

/// What analysis found for a track's audio, as its list row shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct Measured {
    pub integrity: Option<DecodeOutcome>,
    pub decoded_micros: Option<u64>,
    /// Loudness range in LU.
    pub loudness_range: Option<f64>,
    /// The tempo in beats per minute.
    pub bpm: Option<f64>,
}

/// What analysis holds for the audio of each track that has an audio hash: the track, then
/// the columns `Measured::stored` takes. A condition on `details` follows it.
pub(crate) const MEASURED: &str = "SELECT details.track_key,decoded.outcome,decoded.length_micros,measured.loudness_range,decoded.bpm
     FROM track_details details
     LEFT JOIN analysis decoded ON decoded.audio_hash=details.audio_hash
     LEFT JOIN loudness measured ON measured.audio_hash=details.audio_hash";

impl Measured {
    /// A row of `MEASURED` after its track.
    pub(crate) fn stored(
        outcome: Option<i64>,
        length_micros: Option<i64>,
        loudness_range: Option<f64>,
        bpm: Option<f64>,
    ) -> Self {
        Self {
            integrity: outcome.and_then(DecodeOutcome::from_stored),
            decoded_micros: length_micros.map(|micros| micros.max(0) as u64),
            loudness_range,
            bpm,
        }
    }
}

/// Where the audio begins and ends when it is joined to other audio, and where what follows
/// starts in it: at its end where the two do not overlap. Microseconds from its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cues {
    pub cue_in_micros: u64,
    pub cue_out_micros: u64,
    pub cross_micros: u64,
}

/// What one decode of the audio found, by the version of the pass that decoded it. Times are
/// microseconds from the start of the audio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decoded {
    pub pass: u32,
    pub outcome: DecodeOutcome,
    /// None when nothing decoded.
    pub length_micros: Option<u64>,
    /// Where the first sound starts and the last one ends; None for silence.
    pub audible_micros: Option<(u64, u64)>,
    /// The tempo in beats per minute, where one was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    /// None for audio that could not be metered, for silence, and in a result from before
    /// they were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cues: Option<Cues>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeasuredLoudness {
    pub integrated_lufs: Option<f64>,
    pub true_peak: Option<f64>,
    /// Loudness range in LU.
    pub range: Option<f64>,
    /// The gating blocks an album's loudness is combined from, as the measurement encodes
    /// them. None in a result from before they were kept.
    pub blocks: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintRow {
    pub version: String,
    pub fingerprint: String,
    pub duration_seconds: u64,
}

/// What analysis holds for one audio hash.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnalysisCopy {
    pub hash: [u8; 32],
    pub loudness: Option<MeasuredLoudness>,
    /// The loudest sample of each stretch of the track, 0 to 255, evenly spaced.
    pub waveform: Option<Vec<u8>>,
    pub fingerprint: Option<FingerprintRow>,
    pub decoded: Option<Decoded>,
}

/// A member of an album whose loudness can be combined.
#[derive(Clone, Debug, PartialEq)]
pub struct AlbumMember {
    pub track: TrackKey,
    pub hash: [u8; 32],
    /// The measured track loudness, for a member without a source gain of its own.
    pub track_lufs: Option<f64>,
    pub true_peak: Option<f64>,
    pub blocks: Vec<u8>,
}

/// Which album's members to read.
#[derive(Clone, Copy, Debug)]
pub enum AlbumOf {
    Track(TrackKey),
    Album(crate::AlbumKey),
}

const TABLES: [&str; 4] = ["loudness", "waveform", "fingerprint", "analysis"];

impl Catalog {
    /// The audio hashes analysis holds any result for.
    pub async fn analysis_hashes(&self) -> LibraryResult<Vec<[u8; 32]>> {
        let mut connection = self.acquire_reader().await?;
        let sql = TABLES.map(|table| format!("SELECT audio_hash FROM {table}"));
        let hashes: Vec<Vec<u8>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.join(" UNION ")))
            .fetch_all(&mut *connection)
            .await?;
        Ok(hashes
            .into_iter()
            .filter_map(|hash| hash.try_into().ok())
            .collect())
    }

    /// The analysis results of these audio hashes; a hash without any is left out.
    pub async fn analysis(&self, hashes: &[[u8; 32]]) -> LibraryResult<Vec<AnalysisCopy>> {
        let mut connection = self.acquire_reader().await?;
        Self::read_analysis(&mut connection, hashes).await
    }

    /// The analysis results of the audio of a track that plays or is about to, read on
    /// playback's own connection as its playable is.
    pub async fn playing_analysis(&self, hash: [u8; 32]) -> LibraryResult<Option<AnalysisCopy>> {
        let mut connection = self.acquire_playable().await?;
        Ok(Self::read_analysis(&mut connection, &[hash]).await?.pop())
    }

    async fn read_analysis(
        connection: &mut sqlx::SqliteConnection,
        hashes: &[[u8; 32]],
    ) -> LibraryResult<Vec<AnalysisCopy>> {
        use sqlx::Row;
        let hex = hashes.iter().map(hex).collect::<Vec<_>>();
        let rows = sqlx::query(
            "SELECT requested.hash,
                 loudness.audio_hash IS NOT NULL,loudness.integrated_lufs,loudness.true_peak,loudness.loudness_range,loudness.blocks,
                 waveform.peaks,fingerprint.version,fingerprint.fingerprint,fingerprint.duration_seconds,
                 analysis.pass,analysis.outcome,analysis.length_micros,analysis.audible_start_micros,analysis.audible_end_micros,
                 analysis.bpm,analysis.cue_in_micros,analysis.cue_out_micros,analysis.cross_micros
             FROM (SELECT DISTINCT unhex(value) hash FROM json_each(?1)) requested
             LEFT JOIN loudness ON loudness.audio_hash=requested.hash
             LEFT JOIN waveform ON waveform.audio_hash=requested.hash
             LEFT JOIN fingerprint ON fingerprint.audio_hash=requested.hash
             LEFT JOIN analysis ON analysis.audio_hash=requested.hash
             WHERE coalesce(loudness.audio_hash,waveform.audio_hash,fingerprint.audio_hash,analysis.audio_hash) IS NOT NULL
             ORDER BY requested.hash",
        )
        .bind(serde_json::to_string(&hex)?)
        .fetch_all(&mut *connection)
        .await?;
        let mut copies = Vec::with_capacity(rows.len());
        for row in rows {
            let Ok(hash) = row.try_get::<Vec<u8>, _>(0)?.try_into() else {
                continue;
            };
            let count = |value: Option<i64>| value.map(|value| value.max(0) as u64);
            let decoded = match (count(row.try_get(10)?), row.try_get::<Option<i64>, _>(11)?) {
                (Some(pass), Some(outcome)) => {
                    DecodeOutcome::from_stored(outcome).map(|outcome| -> LibraryResult<_> {
                        Ok(Decoded {
                            pass: pass as u32,
                            outcome,
                            length_micros: count(row.try_get(12)?),
                            audible_micros: count(row.try_get(13)?).zip(count(row.try_get(14)?)),
                            bpm: row.try_get(15)?,
                            cues: count(row.try_get(16)?)
                                .zip(count(row.try_get(17)?))
                                .zip(count(row.try_get(18)?))
                                .map(|((cue_in_micros, cue_out_micros), cross_micros)| Cues {
                                    cue_in_micros,
                                    cue_out_micros,
                                    cross_micros,
                                }),
                        })
                    })
                }
                _ => None,
            };
            copies.push(AnalysisCopy {
                hash,
                loudness: row.try_get::<bool, _>(1)?.then_some(MeasuredLoudness {
                    integrated_lufs: row.try_get(2)?,
                    true_peak: row.try_get(3)?,
                    range: row.try_get(4)?,
                    blocks: row.try_get(5)?,
                }),
                waveform: row
                    .try_get::<Option<Vec<u8>>, _>(6)?
                    .and_then(|peaks| stored_waveform(&peaks)),
                fingerprint: match (row.try_get(7)?, row.try_get(8)?) {
                    (Some(version), Some(fingerprint)) => Some(FingerprintRow {
                        version,
                        fingerprint,
                        duration_seconds: count(row.try_get(9)?).unwrap_or_default(),
                    }),
                    _ => None,
                },
                decoded: decoded.transpose()?,
            });
        }
        Ok(copies)
    }

    /// The stored outline of this audio.
    pub async fn waveform(&self, hash: [u8; 32]) -> LibraryResult<Option<Vec<u8>>> {
        let mut connection = self.acquire_reader().await?;
        let peaks: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT peaks FROM waveform WHERE audio_hash=?1")
                .bind(hash.as_slice())
                .fetch_optional(&mut *connection)
                .await?;
        Ok(peaks.and_then(|peaks| stored_waveform(&peaks)))
    }

    pub async fn fingerprint(&self, hash: [u8; 32]) -> LibraryResult<Option<FingerprintRow>> {
        let mut reader = self.acquire_reader().await?;
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT version,fingerprint,duration_seconds FROM fingerprint WHERE audio_hash=?1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *reader)
        .await?;
        Ok(row.map(|(version, fingerprint, duration)| FingerprintRow {
            version,
            fingerprint,
            duration_seconds: duration.max(0) as u64,
        }))
    }

    /// Writes analysis results, measured here or by another installation, in one Write: one
    /// statement per kind that has any. A kind a copy leaves out keeps what is stored, and so
    /// does a decode a newer pass made. Whether a result changed.
    pub async fn put_analysis_copies(&self, copies: &[AnalysisCopy]) -> LibraryResult<bool> {
        let invalid = |what: &str| LibraryError::InvalidRequest(format!("invalid {what}"));
        let stamp = |micros: u64| i64::try_from(micros).map_err(|_| invalid("analysis time"));
        let mut rows: [Vec<serde_json::Value>; 4] = Default::default();
        for copy in copies {
            let hash = hex(&copy.hash);
            if let Some(loudness) = &copy.loudness {
                crate::loudness::valid(loudness.integrated_lufs, loudness.true_peak)?;
                if loudness
                    .range
                    .is_some_and(|range| !range.is_finite() || range < 0.0)
                {
                    return Err(invalid("loudness range"));
                }
                rows[0].push(serde_json::json!([
                    hash,
                    loudness.integrated_lufs,
                    loudness.true_peak,
                    loudness.range,
                    loudness.blocks.as_deref().map(hex),
                ]));
            }
            if let Some(peaks) = &copy.waveform {
                if peaks.is_empty() || peaks.len() > WAVEFORM_POINTS {
                    return Err(invalid("waveform"));
                }
                let stored = [&[WAVEFORM_VERSION], peaks.as_slice()].concat();
                rows[1].push(serde_json::json!([hash, hex(&stored)]));
            }
            if let Some(row) = &copy.fingerprint {
                rows[2].push(serde_json::json!([
                    hash,
                    row.version,
                    row.fingerprint,
                    row.duration_seconds
                ]));
            }
            if let Some(decoded) = &copy.decoded {
                let (start, end) = decoded.audible_micros.unzip();
                if start > end || end > decoded.length_micros.or(end) {
                    return Err(invalid("audible bounds"));
                }
                if (decoded.bpm).is_some_and(|bpm| !bpm.is_finite() || bpm <= 0.0) {
                    return Err(invalid("tempo"));
                }
                let cues = decoded.cues;
                if cues.is_some_and(|cues| {
                    cues.cue_in_micros > cues.cross_micros
                        || cues.cross_micros > cues.cue_out_micros
                        || Some(cues.cue_out_micros) > decoded.length_micros
                }) {
                    return Err(invalid("cues"));
                }
                rows[3].push(serde_json::json!([
                    hash,
                    decoded.pass,
                    decoded.outcome.stored(),
                    decoded.length_micros.map(stamp).transpose()?,
                    start.map(stamp).transpose()?,
                    end.map(stamp).transpose()?,
                    decoded.bpm,
                    cues.map(|cues| stamp(cues.cue_in_micros)).transpose()?,
                    cues.map(|cues| stamp(cues.cue_out_micros)).transpose()?,
                    cues.map(|cues| stamp(cues.cross_micros)).transpose()?,
                ]));
            }
        }
        // A new fingerprint drops the AcoustID lookup the old one linked.
        const WRITES: [&str; 4] = [
            "INSERT INTO loudness(audio_hash,integrated_lufs,true_peak,loudness_range,blocks)
                 SELECT unhex(value->>0),value->>1,value->>2,value->>3,unhex(value->>4) FROM json_each(?1) WHERE true
             ON CONFLICT(audio_hash) DO UPDATE SET integrated_lufs=excluded.integrated_lufs,true_peak=excluded.true_peak,
                 loudness_range=excluded.loudness_range,blocks=excluded.blocks
             WHERE (excluded.blocks IS NOT NULL OR blocks IS NULL)
                 AND (integrated_lufs,true_peak,loudness_range,blocks) IS NOT (excluded.integrated_lufs,excluded.true_peak,excluded.loudness_range,excluded.blocks)
             RETURNING audio_hash",
            "INSERT INTO waveform(audio_hash,peaks) SELECT unhex(value->>0),unhex(value->>1) FROM json_each(?1) WHERE true
             ON CONFLICT(audio_hash) DO UPDATE SET peaks=excluded.peaks WHERE peaks IS NOT excluded.peaks RETURNING audio_hash",
            "INSERT INTO fingerprint(audio_hash,version,fingerprint,duration_seconds) SELECT unhex(value->>0),value->>1,value->>2,value->>3 FROM json_each(?1) WHERE true
             ON CONFLICT(audio_hash) DO UPDATE SET version=excluded.version,fingerprint=excluded.fingerprint,duration_seconds=excluded.duration_seconds,lookup_key=''
             WHERE (version,fingerprint,duration_seconds) IS NOT (excluded.version,excluded.fingerprint,excluded.duration_seconds) RETURNING audio_hash",
            "INSERT INTO analysis(audio_hash,pass,outcome,length_micros,audible_start_micros,audible_end_micros,bpm,
                     cue_in_micros,cue_out_micros,cross_micros)
                 SELECT unhex(value->>0),value->>1,value->>2,value->>3,value->>4,value->>5,value->>6,value->>7,value->>8,value->>9
                 FROM json_each(?1) WHERE true
             ON CONFLICT(audio_hash) DO UPDATE SET pass=excluded.pass,outcome=excluded.outcome,length_micros=excluded.length_micros,
                 audible_start_micros=excluded.audible_start_micros,audible_end_micros=excluded.audible_end_micros,bpm=excluded.bpm,
                 cue_in_micros=excluded.cue_in_micros,cue_out_micros=excluded.cue_out_micros,cross_micros=excluded.cross_micros
             WHERE excluded.pass>=pass
                 AND (pass,outcome,length_micros,audible_start_micros,audible_end_micros,bpm,cue_in_micros,cue_out_micros,cross_micros)
                 IS NOT (excluded.pass,excluded.outcome,excluded.length_micros,excluded.audible_start_micros,excluded.audible_end_micros,excluded.bpm,
                     excluded.cue_in_micros,excluded.cue_out_micros,excluded.cross_micros)
             RETURNING audio_hash",
        ];
        // The kinds a track's row shows: loudness and the decode.
        const SHOWN: [bool; 4] = [true, false, false, true];
        let mut write = self.write().await?;
        let mut changed: Vec<Vec<u8>> = Vec::new();
        let mut shown: Vec<Vec<u8>> = Vec::new();
        for ((rows, statement), shows) in rows.iter().zip(WRITES).zip(SHOWN) {
            if !rows.is_empty() {
                let hashes = sqlx::query_scalar::<_, Vec<u8>>(statement)
                    .bind(serde_json::to_string(rows)?)
                    .fetch_all(write.connection().await?)
                    .await?;
                if shows {
                    shown.extend(hashes.iter().cloned());
                }
                changed.extend(hashes);
            }
        }
        write.read_measured_of(&shown).await?;
        changed.sort_unstable();
        changed.dedup();
        let any = !changed.is_empty();
        for hash in changed {
            if let Ok(hash) = hash.try_into() {
                write.changed(Scope::Analysis { hash });
            }
        }
        write.commit().await?;
        Ok(any)
    }

    /// Indexed tracks of the source that the pass of this version has to decode, in key order:
    /// their audio hash is unknown, or no pass this new decoded that audio, or its outline is
    /// not stored, or its loudness has to be measured. That is unless the track has a source
    /// gain for itself and for its album, or a measured loudness is stored with its gating
    /// blocks, or without them while the album has a loudness. Audio that could not be decoded
    /// is not tried again until it changes.
    pub async fn analysis_work(
        &self,
        source: SourceKey,
        pass: u32,
        after: Option<TrackKey>,
        limit: usize,
    ) -> LibraryResult<Vec<TrackKey>> {
        let mut connection = self.acquire_reader().await?;
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT track.track_key FROM tracks track JOIN track_details details USING(track_key)
             LEFT JOIN analysis decoded ON decoded.audio_hash=details.audio_hash AND decoded.pass>=?2
             LEFT JOIN loudness measured ON measured.audio_hash=details.audio_hash
             WHERE track.source_key=?1 AND track.indexed=1 AND track.track_key>?3
               AND (decoded.audio_hash IS NULL
                 OR (decoded.outcome<>2 AND (
                   NOT EXISTS(SELECT 1 FROM waveform WHERE audio_hash=details.audio_hash
                     AND length(peaks)>1 AND substr(peaks,1,1)=x'{WAVEFORM_VERSION:02x}')
                   OR (NOT ({track_gain} AND {album_gain}) AND (measured.audio_hash IS NULL
                     OR (measured.blocks IS NULL AND NOT {album_gain}
                       AND NOT EXISTS(SELECT 1 FROM album_loudness WHERE members={members})))))))
             ORDER BY track.track_key LIMIT ?4",
            track_gain = "json_extract(details.metadata,'$.source_loudness.integrated_lufs') IS NOT NULL",
            album_gain = "EXISTS(SELECT 1 FROM tracks member JOIN track_details member_details USING(track_key)
                 WHERE member.album_key=track.album_key AND member.indexed=1
                   AND json_extract(member_details.metadata,'$.album_loudness.integrated_lufs') IS NOT NULL)",
            members = crate::loudness::album_members_sql("track.album_key"),
        )))
        .bind(source)
        .bind(pass)
        .bind(after.map_or(0, TrackKey::raw))
        .bind(limit as i64)
        .fetch_all(&mut *connection)
        .await?)
    }

    /// Albums of the source whose loudness can be combined now: no member carries a source
    /// album gain, none is stored for these members, and every indexed member's gating blocks
    /// are.
    pub async fn album_loudness_work(
        &self,
        source: SourceKey,
        after: Option<crate::AlbumKey>,
        limit: usize,
    ) -> LibraryResult<Vec<crate::AlbumKey>> {
        let members = crate::loudness::album_members_sql("album.album_key");
        let mut connection = self.acquire_reader().await?;
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT album.album_key FROM albums album
             WHERE album.source_key=?1 AND album.album_key>?2
               AND EXISTS(SELECT 1 FROM tracks track WHERE track.album_key=album.album_key AND track.indexed=1)
               AND NOT EXISTS(SELECT 1 FROM tracks member JOIN track_details member_details USING(track_key)
                   LEFT JOIN loudness measured ON measured.audio_hash=member_details.audio_hash
                   WHERE member.album_key=album.album_key AND member.indexed=1
                     AND (measured.blocks IS NULL OR json_extract(member_details.metadata,'$.album_loudness.integrated_lufs') IS NOT NULL))
               AND NOT EXISTS(SELECT 1 FROM album_loudness WHERE members={members})
             ORDER BY album.album_key LIMIT ?3"
        )))
        .bind(source)
        .bind(after.map_or(0, crate::AlbumKey::raw))
        .bind(limit as i64)
        .fetch_all(&mut *connection)
        .await?)
    }

    /// The indexed members of an album whose loudness can be combined now, as
    /// `album_loudness_work` finds them; None for any other album.
    pub async fn album_loudness_members(
        &self,
        album: AlbumOf,
    ) -> LibraryResult<Option<Vec<AlbumMember>>> {
        let (condition, key) = match album {
            AlbumOf::Track(track) => (
                "(SELECT album_key FROM tracks WHERE track_key=?1)",
                track.raw(),
            ),
            AlbumOf::Album(album) => ("?1", album.raw()),
        };
        let members = crate::loudness::album_members_sql("member.album_key");
        let mut connection = self.acquire_reader().await?;
        type Row = (
            TrackKey,
            Option<Vec<u8>>,
            Option<f64>,
            Option<f64>,
            Option<Vec<u8>>,
            bool,
            bool,
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT member.track_key,details.audio_hash,
                 CASE WHEN json_extract(details.metadata,'$.source_loudness.integrated_lufs') IS NULL THEN measured.integrated_lufs END,
                 measured.true_peak,measured.blocks,
                 json_extract(details.metadata,'$.album_loudness.integrated_lufs') IS NOT NULL,
                 EXISTS(SELECT 1 FROM album_loudness WHERE members={members})
             FROM tracks member JOIN track_details details USING(track_key)
             LEFT JOIN loudness measured ON measured.audio_hash=details.audio_hash
             WHERE member.album_key={condition} AND member.indexed=1 ORDER BY member.track_key"
        )))
        .bind(key)
        .fetch_all(&mut *connection)
        .await?;
        let members = rows
            .into_iter()
            .map(
                |(track, hash, track_lufs, true_peak, blocks, source_gain, stored)| {
                    (!source_gain && !stored).then_some(())?;
                    Some(AlbumMember {
                        track,
                        hash: hash?.try_into().ok()?,
                        track_lufs,
                        true_peak,
                        blocks: blocks?,
                    })
                },
            )
            .collect::<Option<Vec<_>>>();
        Ok(members.filter(|members| !members.is_empty()))
    }
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The points of a stored outline; None for one another version wrote.
fn stored_waveform(stored: &[u8]) -> Option<Vec<u8>> {
    match stored.split_first() {
        Some((&WAVEFORM_VERSION, peaks)) if !peaks.is_empty() => Some(peaks.to_vec()),
        _ => None,
    }
}
