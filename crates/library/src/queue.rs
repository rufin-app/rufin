//! Queue source reads, metadata, and saved playback state. Playback owns edits.

pub(crate) mod legacy;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sqlx::{Connection, Row, SqliteConnection};

use crate::catalog::write::Scope;
use crate::{Catalog, LibraryError, LibraryResult, ReadCancellation, TrackReference};

pub const QUEUE_CONTEXT_LIMIT: usize = 100;
/// How many entries before the current one the queue's shown window starts.
pub const QUEUE_CONTEXT_LEAD: usize = 10;
/// How many past queues the Store keeps.
pub const QUEUE_HISTORY_LIMIT: usize = 20;
/// The queue the player holds: the newest.
const CURRENT: &str = "(SELECT max(queue_key) FROM queues)";

#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct QueueContextTitle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Arc<str>>,
    pub title: Arc<str>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum QueueProvenance {
    Context {
        context_id: Arc<str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_title: Option<Arc<QueueContextTitle>>,
        source_rank: usize,
    },
    Manual,
    /// Added by Mix; saved as "Random", the name it had.
    #[serde(rename = "Random")]
    Mix,
    Radio,
    AutoDj,
    Legacy,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum QueueRepeatMode {
    #[default]
    Off,
    One,
    All,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct QueueRow {
    #[serde(skip)]
    pub occurrence_id: Option<u64>,
    pub position: usize,
    pub track: crate::TrackView,
    pub provenance: QueueProvenance,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QueueEntry {
    pub track_key: crate::TrackKey,
    pub provenance: QueueProvenance,
}

/// Where an entry sits: its rank in the queue's order and, while shuffle is on, its rank in the
/// play order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QueueRank {
    pub rank: Vec<u8>,
    pub shuffle: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QueueRestore {
    #[serde(skip)]
    pub ids: Arc<[u64]>,
    pub entries: Arc<[QueueEntry]>,
    /// The saved ranks of the entries; empty for a queue the Store did not give.
    #[serde(skip)]
    pub ranks: Arc<[QueueRank]>,
    pub order: Arc<[u32]>,
    #[serde(skip)]
    pub rows: Vec<Arc<QueueRow>>,
    pub current_index: Option<usize>,
    pub progress_millis: i64,
    pub repeat_mode: QueueRepeatMode,
    pub shuffled: bool,
    /// Something of it sounded.
    #[serde(default)]
    pub played: bool,
}

/// A queue another one took the place of, as the list of past queues shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PastQueue {
    pub key: i64,
    /// The context most of its entries came from, and how many came from elsewhere.
    pub context: Option<Arc<QueueContextTitle>>,
    pub others: usize,
    pub total: usize,
    /// The entry it stopped at, in play order, and that entry's track.
    pub current_index: usize,
    pub track_key: Option<crate::TrackKey>,
    pub title: String,
    pub artist: String,
    /// When it stopped, in unix milliseconds.
    pub stopped_at: i64,
}

#[derive(Clone, Debug, Default)]
pub struct QueueUpdate {
    /// A new queue takes the place of the saved one, which stays as a past queue when
    /// something of it sounded.
    pub replace: bool,
    /// With `replace`: what was still to save of the queue this one replaces, with where it
    /// stopped.
    pub before: Option<Box<QueueUpdate>>,
    /// New entries and entries whose track or place changed, with their ranks.
    pub entries: HashMap<u64, (QueueEntry, QueueRank)>,
    pub removed: HashSet<u64>,
    /// Shuffle went off, so no entry keeps a shuffle rank.
    pub unshuffled: bool,
    /// The current index, position, repeat and shuffle below are saved too.
    pub state: bool,
    pub current_index: Option<usize>,
    pub progress_millis: i64,
    pub repeat_mode: QueueRepeatMode,
    pub shuffled: bool,
    pub played: bool,
}

impl QueueUpdate {
    pub fn coalesce(&mut self, mut newer: Self) {
        if newer.replace {
            // What is unsaved here belongs to the queue the newer one replaces.
            let mut older = std::mem::take(self);
            if let Some(last) = newer.before.take() {
                older.coalesce(*last);
            }
            newer.before = Some(Box::new(older));
            *self = newer;
            return;
        }
        if newer.unshuffled {
            self.unshuffled = true;
            for (_, rank) in self.entries.values_mut() {
                rank.shuffle = None;
            }
        }
        for id in newer.removed.drain() {
            self.entries.remove(&id);
            self.removed.insert(id);
        }
        for (id, entry) in newer.entries.drain() {
            self.removed.remove(&id);
            self.entries.insert(id, entry);
        }
        self.state |= newer.state;
        self.current_index = newer.current_index;
        self.progress_millis = newer.progress_millis;
        self.repeat_mode = newer.repeat_mode;
        self.shuffled = newer.shuffled;
        self.played |= newer.played;
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum SavedContext<S> {
    Titled {
        id: S,
        title: Arc<QueueContextTitle>,
    },
    Legacy(S),
}

async fn decode_queue_export(
    write: &mut crate::catalog::write::Write<'_>,
    mut value: serde_json::Value,
) -> LibraryResult<QueueRestore> {
    if let Some(entries) = value
        .get_mut("entries")
        .and_then(serde_json::Value::as_array_mut)
    {
        for entry in entries {
            if let Some(uri) = entry.get("media_uri").and_then(serde_json::Value::as_str) {
                let key = write
                    .put_reference(&TrackReference {
                        media_uri: uri.to_owned(),
                        ..Default::default()
                    })
                    .await?;
                entry["track_key"] = serde_json::to_value(key)?;
            }
        }
    }
    Ok(serde_json::from_value(value)?)
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueueLoad {
    Tracks(Vec<(crate::MemberSelection, QueueProvenance)>),
    Items(Vec<(TrackReference, QueueProvenance)>),
    Uris(Vec<String>, QueueProvenance),
    Captured(Arc<[QueueEntry]>),
}

impl QueueLoad {
    pub fn tracks(selection: crate::MemberSelection) -> Self {
        Self::Tracks(vec![(selection, QueueProvenance::Manual)])
    }
    pub fn track_keys(keys: Vec<crate::TrackKey>, provenance: QueueProvenance) -> Self {
        Self::Captured(
            keys.into_iter()
                .map(|track_key| QueueEntry {
                    track_key,
                    provenance: provenance.clone(),
                })
                .collect(),
        )
    }
    pub fn items(items: Vec<(TrackReference, QueueProvenance)>) -> Self {
        Self::Items(items)
    }
    pub fn media_uris(uris: impl IntoIterator<Item = String>, provenance: QueueProvenance) -> Self {
        Self::Uris(uris.into_iter().collect(), provenance)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueueEntries {
    pub entries: Vec<QueueEntry>,
    pub anchor_index: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum QueuePlacement {
    Replace { anchor_index: usize },
    AfterCurrent,
    End,
}
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum QueueReorderTarget {
    Before(usize),
    After(usize),
    BeforeOccurrence(u64),
    AfterOccurrence(u64),
    End,
}
impl QueueRepeatMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::One => "one",
            Self::All => "all",
        }
    }

    fn parse(value: &str) -> LibraryResult<Self> {
        match value {
            "none" => Ok(Self::Off),
            "one" => Ok(Self::One),
            "all" => Ok(Self::All),
            _ => Err(LibraryError::InvalidStore(
                "invalid queue repeat mode".to_string(),
            )),
        }
    }
}

impl Catalog {
    pub async fn track_references_for_uris(
        &self,
        media_uris: &[String],
        cancellation: &ReadCancellation,
    ) -> LibraryResult<Vec<TrackReference>> {
        if media_uris.len() > QUEUE_CONTEXT_LIMIT {
            return Err(LibraryError::InvalidRequest(format!(
                "Queue materialization is limited to {QUEUE_CONTEXT_LIMIT} media URIs"
            )));
        }
        let mut connection = tokio::select! {result=self.acquire_reader()=>result?,()=cancellation.cancelled()=>return Err(LibraryError::ReadCancelled)};
        track_references_for_uris_on(self, &mut connection, media_uris).await
    }
}

impl Catalog {
    pub async fn queue_search_page(
        &self,
        queue: &QueueRestore,
        filter: &str,
        offset: u64,
        limit: u32,
    ) -> LibraryResult<(Vec<usize>, u64)> {
        let filter = crate::catalog::views::filter_text(filter);
        self.loaded().await;
        let snapshot = self.snapshot();
        let context = crate::catalog::views::Context::new(&snapshot);
        let mut positions = Vec::new();
        let mut total = 0;
        for (position, index) in queue.order.iter().enumerate() {
            let key = queue.entries[*index as usize].track_key;
            let matched = snapshot
                .tracks
                .get(key.raw())
                .is_some_and(|record| context.track_holds(record, &filter, false));
            if matched {
                if total >= offset && positions.len() < limit as usize {
                    positions.push(position);
                }
                total += 1;
            }
        }
        Ok((positions, total))
    }

    pub async fn remember_media_uris(
        &self,
        uris: &[String],
    ) -> LibraryResult<Vec<crate::TrackKey>> {
        let mut write = self.write().await?;
        let mut keys = Vec::with_capacity(uris.len());
        for uri in uris {
            keys.push(
                write
                    .put_reference(&TrackReference {
                        media_uri: uri.clone(),
                        ..Default::default()
                    })
                    .await?,
            );
        }
        write.commit().await?;
        Ok(keys)
    }

    pub async fn queue_entries(
        &self,
        input: QueueLoad,
        selected: Option<(crate::TrackKey, Option<crate::PlaylistEntryKey>)>,
    ) -> LibraryResult<QueueEntries> {
        let mut entries = Vec::new();
        let mut anchor = None;
        match input {
            QueueLoad::Tracks(groups) => {
                let mut reader = self.acquire_reader().await?;
                let mut transaction = reader.begin().await?;
                let selections = groups
                    .iter()
                    .map(|(selection, _)| selection)
                    .collect::<Vec<_>>();
                let tracks =
                    crate::selection::selected_tracks_on(self, &mut transaction, &selections)
                        .await?;
                for ((selection, provenance), songs) in groups.iter().zip(tracks) {
                    let resolve_anchor = !matches!(selection, crate::MemberSelection::Concat(_));
                    for (rank, (track_key, entry_key)) in songs.into_iter().enumerate() {
                        if resolve_anchor
                            && selected.is_some_and(|(key, entry)| {
                                entry.map_or(key == track_key, |entry| Some(entry) == entry_key)
                            })
                        {
                            anchor.get_or_insert(entries.len());
                        }
                        let mut provenance = provenance.clone();
                        if let QueueProvenance::Context { source_rank, .. } = &mut provenance {
                            *source_rank += rank;
                        }
                        entries.push(QueueEntry {
                            track_key,
                            provenance,
                        });
                    }
                }
                transaction.commit().await?;
            }
            QueueLoad::Items(_) | QueueLoad::Uris(_, _) => {
                let mut write = self.write().await?;
                match input {
                    QueueLoad::Items(items) => {
                        let references = items
                            .iter()
                            .map(|(item, _)| item.clone())
                            .collect::<Vec<_>>();
                        let keys = write.put_references(&references).await?;
                        for ((_, provenance), track_key) in items.into_iter().zip(keys) {
                            entries.push(QueueEntry {
                                track_key,
                                provenance,
                            });
                        }
                    }
                    QueueLoad::Uris(uris, provenance) => {
                        let references = uris
                            .iter()
                            .map(|uri| TrackReference {
                                media_uri: uri.clone(),
                                ..Default::default()
                            })
                            .collect::<Vec<_>>();
                        let keys = write.put_references(&references).await?;
                        for (rank, track_key) in keys.into_iter().enumerate() {
                            let mut provenance = provenance.clone();
                            if let QueueProvenance::Context { source_rank, .. } = &mut provenance {
                                *source_rank += rank;
                            }
                            entries.push(QueueEntry {
                                track_key,
                                provenance,
                            });
                        }
                    }
                    _ => unreachable!(),
                }
                write.commit().await?;
            }
            QueueLoad::Captured(captured) => entries.extend(captured.iter().cloned()),
        }
        Ok(QueueEntries {
            entries,
            anchor_index: anchor,
        })
    }

    pub async fn queue_rows_for_entries(
        &self,
        entries: &[(usize, QueueEntry)],
        cancellation: &ReadCancellation,
    ) -> LibraryResult<Vec<Arc<QueueRow>>> {
        if entries.len() > QUEUE_CONTEXT_LIMIT {
            return Err(LibraryError::InvalidRequest(
                "Queue window exceeds its context".into(),
            ));
        }
        let keys = entries
            .iter()
            .map(|(_, entry)| entry.track_key)
            .collect::<Vec<_>>();
        let songs = self
            .tracks(&keys, cancellation)
            .await?
            .into_iter()
            .map(|song| (song.track_key, song))
            .collect::<HashMap<_, _>>();
        // An entry whose track the Store no longer holds has no row; the others keep their own.
        Ok(entries
            .iter()
            .filter_map(|(position, entry)| {
                Some(Arc::new(QueueRow {
                    occurrence_id: None,
                    position: *position,
                    track: songs.get(&entry.track_key)?.clone(),
                    provenance: entry.provenance.clone(),
                }))
            })
            .collect())
    }

    /// The URIs of `tracks`, in their order; a track that is gone is left out.
    pub async fn track_media_uris(
        &self,
        tracks: &[crate::TrackKey],
    ) -> LibraryResult<Vec<(crate::TrackKey, String)>> {
        let keys = tracks.iter().map(|track| track.raw()).collect::<Vec<_>>();
        let mut reader = self.acquire_reader().await?;
        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT track.track_key,track.media_uri FROM json_each(?1) wanted JOIN tracks track ON track.track_key=wanted.value ORDER BY wanted.key")
            .bind(serde_json::to_string(&keys)?)
            .fetch_all(&mut *reader)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(key, uri)| (crate::TrackKey::from_raw(key), uri))
            .collect())
    }

    pub async fn save_queue(&self, state: &QueueRestore) -> LibraryResult<()> {
        let mut write = self.write().await?;
        save_queue_on(write.connection().await?, state).await?;
        write.changed(Scope::Queue { entries: true });
        write.commit().await?;
        Ok(())
    }

    /// Saves playback's queue edits. Clients hear of the queue only when rows changed.
    pub async fn apply_queue_update(&self, update: &QueueUpdate) -> LibraryResult<()> {
        let mut write = self.write().await?;
        let (entries, state) = apply_queue_update_on(write.connection().await?, update).await?;
        if entries > 0 || state {
            write.changed(Scope::Queue {
                entries: entries > 0,
            });
        }
        write.commit().await?;
        Ok(())
    }

    /// The entries among `entries` (id, track) that the saved queue lost, with None, or holds
    /// with another track.
    pub async fn saved_queue_moves(
        &self,
        entries: &[(u64, crate::TrackKey)],
    ) -> LibraryResult<Vec<(u64, crate::TrackKey, Option<crate::TrackKey>)>> {
        let mut reader = self.acquire_reader().await?;
        Ok(sqlx::query_as("SELECT value->>0,value->>1,track_key FROM json_each(?1) LEFT JOIN queue_entries ON entry_id=value->>0 AND queue_key=(SELECT max(queue_key) FROM queues) WHERE track_key IS NOT value->>1")
            .bind(serde_json::to_string(entries)?).fetch_all(&mut *reader).await?)
    }

    /// The past queues, newest first. This reads the Store alone, without the loaded Catalog.
    pub async fn queue_history(&self) -> LibraryResult<Vec<PastQueue>> {
        let mut reader = self.acquire_reader().await?;
        past_queues_on(&mut reader).await
    }

    /// A past queue as it stopped, for the player to take up.
    pub async fn past_queue(&self, queue: i64) -> LibraryResult<QueueRestore> {
        let mut reader = self.acquire_reader().await?;
        let mut transaction = reader.begin().await?;
        let state = restore_queue_on(&mut transaction, Some(queue), false).await?;
        transaction.commit().await?;
        Ok(state)
    }

    /// Forgets a past queue: the player took it up.
    pub async fn forget_queue(&self, queue: i64) -> LibraryResult<()> {
        let mut write = self.write().await?;
        let connection = write.connection().await?;
        if sqlx::query_scalar::<_, bool>("SELECT ?1<(SELECT max(queue_key) FROM queues)")
            .bind(queue)
            .fetch_one(&mut *connection)
            .await?
        {
            forget_queue_on(connection, queue).await?;
        }
        write.commit().await?;
        Ok(())
    }

    /// The saved queue with the rows of the window it shows around the current entry; with
    /// `current`, its repeat, shuffle and progress with the current entry as the only one.
    pub async fn restore_queue(&self, current: bool) -> LibraryResult<QueueRestore> {
        let mut reader = self.acquire_reader().await?;
        let mut transaction = reader.begin().await?;
        let mut state = restore_queue_on(&mut transaction, None, current).await?;
        transaction.commit().await?;
        drop(reader);
        // Now playing has its one track, the only entry `order` then holds; playback has the
        // window the queue shows, so the queue comes with its track.
        let shown = if current {
            state
                .current_index
                .map_or(0..0, |position| position..position + 1)
        } else {
            let start = state
                .current_index
                .unwrap_or(0)
                .saturating_sub(QUEUE_CONTEXT_LEAD);
            start..(start + QUEUE_CONTEXT_LIMIT).min(state.order.len())
        };
        let place = |position: usize| if current { 0 } else { position };
        let entries = shown
            .filter_map(|position| {
                let index = *state.order.get(place(position))? as usize;
                Some((position, state.entries[index].clone()))
            })
            .collect::<Vec<_>>();
        state.rows = self
            .queue_rows_for_entries(&entries, &ReadCancellation::new())
            .await?;
        state.rows.sort_by_key(|row| row.position);
        for row in &mut state.rows {
            let index = state.order[place(row.position)] as usize;
            Arc::make_mut(row).occurrence_id = Some(state.ids[index]);
        }
        Ok(state)
    }
}

async fn save_settings(
    connection: &mut sqlx::SqliteConnection,
    queue: i64,
    update: &QueueUpdate,
) -> LibraryResult<u64> {
    Ok(sqlx::query("UPDATE queues SET current_index=?2,progress_millis=?3,repeat_mode=?4,shuffled=?5,played=played OR ?6 WHERE queue_key=?1 AND (current_index,progress_millis,repeat_mode,shuffled,played) IS NOT (?2,?3,?4,?5,played OR ?6)")
        .bind(queue).bind(update.current_index.map(|index| index as i64)).bind(update.progress_millis.max(0)).bind(update.repeat_mode.as_str()).bind(update.shuffled).bind(update.played).execute(connection).await?.rows_affected())
}

/// The past queues, newest first, each with the track it stopped at.
pub async fn past_queues_on(connection: &mut SqliteConnection) -> LibraryResult<Vec<PastQueue>> {
    let rows = sqlx::query("WITH play AS (SELECT entry.queue_key,entry.track_key,entry.context_key IS NOT queue.context_key other,
                row_number() OVER (PARTITION BY entry.queue_key ORDER BY CASE WHEN queue.shuffled THEN coalesce(entry.shuffle_rank,entry.rank) ELSE entry.rank END,entry.entry_id)-1 position
            FROM queue_entries entry JOIN queues queue USING(queue_key) WHERE queue.queue_key<(SELECT max(queue_key) FROM queues)),
        past AS (SELECT queue.queue_key,queue.current_index,queue.stopped_at,queue.context_key,count(*) total,sum(play.other) others,
                max(CASE WHEN play.position=coalesce(queue.current_index,0) THEN play.track_key END) track_key
            FROM play JOIN queues queue USING(queue_key) GROUP BY queue.queue_key)
        SELECT past.*,context.context,track.title,track.display_artist FROM past
            LEFT JOIN queue_contexts context USING(context_key) LEFT JOIN tracks track USING(track_key)
            ORDER BY queue_key DESC")
        .fetch_all(&mut *connection)
        .await?;
    let mut past = Vec::with_capacity(rows.len());
    for row in rows {
        let context = match row.try_get::<Option<String>, _>("context")? {
            Some(context) => match serde_json::from_str::<SavedContext<String>>(&context)? {
                SavedContext::Titled { title, .. } => Some(title),
                SavedContext::Legacy(id) => context_name_on(connection, &id).await?.map(Arc::new),
            },
            None => None,
        };
        past.push(PastQueue {
            key: row.try_get("queue_key")?,
            others: match context {
                Some(_) => row.try_get::<i64, _>("others")? as usize,
                None => 0,
            },
            context,
            total: row.try_get::<i64, _>("total")? as usize,
            current_index: row.try_get::<Option<i64>, _>("current_index")?.unwrap_or(0) as usize,
            track_key: row.try_get("track_key")?,
            title: row
                .try_get::<Option<String>, _>("title")?
                .unwrap_or_default(),
            artist: row
                .try_get::<Option<String>, _>("display_artist")?
                .unwrap_or_default(),
            stopped_at: row.try_get::<Option<i64>, _>("stopped_at")?.unwrap_or(0),
        });
    }
    Ok(past)
}

/// What a context that carries no title names, by the collection its id names: an album,
/// artist, genre, mood or playlist by its name in the Store, a page by its route with the
/// kind `route`.
async fn context_name_on(
    connection: &mut SqliteConnection,
    id: &str,
) -> LibraryResult<Option<QueueContextTitle>> {
    // What follows a `|` is the page's filter and order.
    let id = id.split('|').next().unwrap_or(id);
    let Some((kind, object)) = id.split_once(':') else {
        return Ok(None);
    };
    let by_key = |table: &str, key: &str| {
        format!("SELECT name FROM {table} WHERE {key}=CAST(?1 AS INTEGER)")
    };
    let (read, object) = match kind {
        "album" => (
            "SELECT title FROM albums WHERE media_uri=?1".to_owned(),
            object,
        ),
        "artist" | "album-artist" => (
            "SELECT name FROM artists WHERE media_uri=?1".to_owned(),
            object,
        ),
        "genre" | "mood" => (by_key("tags", "tag_key"), object),
        // A playlist's id goes on after a `:`.
        "playlist" => (
            by_key("playlists", "playlist_key"),
            object.split(':').next().unwrap_or(object),
        ),
        "smart-playlist" => (by_key("smart_playlists", "smart_playlist_key"), object),
        "route" => {
            return Ok(serde_json::from_str::<String>(object).ok().map(|route| {
                QueueContextTitle {
                    kind: Some("route".into()),
                    title: route.into(),
                }
            }));
        }
        _ => return Ok(None),
    };
    Ok(
        sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(read))
            .bind(object)
            .fetch_optional(connection)
            .await?
            .flatten()
            .filter(|name| !name.is_empty())
            .map(|name| QueueContextTitle {
                kind: None,
                title: name.into(),
            }),
    )
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_millis() as i64)
}

/// Forgets a queue the Store keeps.
async fn forget_queue_on(connection: &mut sqlx::SqliteConnection, queue: i64) -> LibraryResult<()> {
    let contexts = sqlx::query_scalar::<_, Option<i64>>(
        "DELETE FROM queue_entries WHERE queue_key=?1 RETURNING context_key",
    )
    .bind(queue)
    .fetch_all(&mut *connection)
    .await?;
    sqlx::query("DELETE FROM queues WHERE queue_key=?1")
        .bind(queue)
        .execute(&mut *connection)
        .await?;
    sqlx::query("DELETE FROM queue_contexts WHERE context_key IN (SELECT value FROM json_each(?1)) AND NOT EXISTS(SELECT 1 FROM queue_entries WHERE context_key=queue_contexts.context_key)")
        .bind(serde_json::to_string(&contexts)?).execute(&mut *connection).await?;
    Ok(())
}

/// Another queue takes the place of the saved one: how many entries it held. It stays as a
/// past queue when something of it sounded, in place of an earlier one out of the same
/// context, and the oldest past queues beyond the limit leave.
async fn retire_queue_on(connection: &mut sqlx::SqliteConnection) -> LibraryResult<u64> {
    let Some((queue, played, entries)) = sqlx::query_as::<_, (i64, bool, i64)>("SELECT queue_key,played,(SELECT count(*) FROM queue_entries entry WHERE entry.queue_key=queues.queue_key) FROM queues ORDER BY queue_key DESC LIMIT 1")
        .fetch_optional(&mut *connection).await? else {
        return Ok(0);
    };
    if !played || entries == 0 {
        forget_queue_on(connection, queue).await?;
        return Ok(entries as u64);
    }
    let context = sqlx::query_scalar::<_, i64>("SELECT context_key FROM queue_entries WHERE queue_key=?1 AND context_key IS NOT NULL GROUP BY context_key ORDER BY count(*) DESC,context_key LIMIT 1")
        .bind(queue).fetch_optional(&mut *connection).await?;
    sqlx::query(
        "UPDATE queues SET stopped_at=coalesce(stopped_at,?2),context_key=?3 WHERE queue_key=?1",
    )
    .bind(queue)
    .bind(now_millis())
    .bind(context)
    .execute(&mut *connection)
    .await?;
    let gone = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!("SELECT queue_key FROM queues WHERE queue_key<>?1 AND context_key=?2 UNION SELECT queue_key FROM (SELECT queue_key FROM queues ORDER BY queue_key DESC LIMIT -1 OFFSET {QUEUE_HISTORY_LIMIT})")))
        .bind(queue).bind(context).fetch_all(&mut *connection).await?;
    for queue in gone {
        forget_queue_on(connection, queue).await?;
    }
    Ok(entries as u64)
}

/// Replaces the saved queue. A queue without saved ranks gets the ranks of a list built by
/// appends. Without shuffle the queue plays in its own order, so the current index moves to the
/// current entry's place in it.
pub(crate) async fn save_queue_on(
    connection: &mut sqlx::SqliteConnection,
    state: &QueueRestore,
) -> LibraryResult<()> {
    let ids = if state.ids.is_empty() {
        (1..=state.entries.len() as u64).collect::<Vec<_>>()
    } else if state.ids.len() == state.entries.len() {
        state.ids.to_vec()
    } else {
        return Err(LibraryError::InvalidRequest(
            "Queue IDs do not match its entries".into(),
        ));
    };
    if state.order.len() != state.entries.len()
        || state
            .order
            .iter()
            .any(|index| *index as usize >= state.entries.len())
    {
        return Err(LibraryError::InvalidRequest(
            "Invalid queue play order".into(),
        ));
    }
    let ranks = if state.ranks.len() == state.entries.len() {
        state.ranks.to_vec()
    } else {
        let mut ranks = (0..state.entries.len())
            .map(|index| QueueRank {
                rank: crate::rank::nth(index as u64),
                shuffle: None,
            })
            .collect::<Vec<_>>();
        if state.shuffled {
            for (position, index) in state.order.iter().enumerate() {
                ranks[*index as usize].shuffle = Some(crate::rank::nth(position as u64));
            }
        }
        ranks
    };
    let current_index = if state.shuffled {
        state.current_index
    } else {
        state
            .current_index
            .and_then(|index| state.order.get(index))
            .map(|index| *index as usize)
    };
    apply_queue_update_on(
        connection,
        &QueueUpdate {
            replace: true,
            entries: ids
                .iter()
                .copied()
                .zip(state.entries.iter().cloned().zip(ranks))
                .collect(),
            current_index,
            state: true,
            progress_millis: state.progress_millis,
            repeat_mode: state.repeat_mode,
            shuffled: state.shuffled,
            played: state.played,
            ..Default::default()
        },
    )
    .await
    .map(drop)
}

/// Writes a queue update, after what it carries of the queue before it: the entry rows they
/// changed, and whether the saved state changed.
async fn apply_queue_update_on(
    connection: &mut sqlx::SqliteConnection,
    update: &QueueUpdate,
) -> LibraryResult<(u64, bool)> {
    let mut updates = vec![update];
    while let Some(before) = updates[updates.len() - 1].before.as_deref() {
        updates.push(before);
    }
    let (mut changed, mut state) = (0, false);
    for update in updates.into_iter().rev() {
        let (entries, saved) = apply_one_queue_update_on(connection, update).await?;
        changed += entries;
        state |= saved;
    }
    Ok((changed, state))
}

async fn apply_one_queue_update_on(
    connection: &mut sqlx::SqliteConnection,
    update: &QueueUpdate,
) -> LibraryResult<(u64, bool)> {
    let mut changed = 0;
    if update.replace {
        changed += retire_queue_on(connection).await?;
        sqlx::query("INSERT INTO queues DEFAULT VALUES")
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query("INSERT INTO queues(queue_key) SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM queues)")
        .execute(&mut *connection)
        .await?;
    let queue: i64 = sqlx::query_scalar("SELECT max(queue_key) FROM queues")
        .fetch_one(&mut *connection)
        .await?;
    if !update.replace {
        for removed in update.removed.iter().collect::<Vec<_>>().chunks(1000) {
            let contexts = sqlx::query_scalar::<_, Option<i64>>(
                "DELETE FROM queue_entries WHERE queue_key=?2 AND entry_id IN (SELECT value FROM json_each(?1)) RETURNING context_key",
            ).bind(serde_json::to_string(removed)?).bind(queue).fetch_all(&mut *connection).await?;
            changed += contexts.len() as u64;
            sqlx::query("DELETE FROM queue_contexts WHERE context_key IN (SELECT value FROM json_each(?1)) AND NOT EXISTS(SELECT 1 FROM queue_entries WHERE context_key=queue_contexts.context_key)")
                .bind(serde_json::to_string(&contexts)?).execute(&mut *connection).await?;
        }
        if update.unshuffled {
            changed += sqlx::query(
                "UPDATE queue_entries SET shuffle_rank=NULL WHERE queue_key=?1 AND shuffle_rank IS NOT NULL",
            )
            .bind(queue)
            .execute(&mut *connection)
            .await?
            .rows_affected();
        }
    }
    let contexts = stored_contexts(connection, update).await?;
    let mut entries = update.entries.iter().collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(id, _)| *id);
    for entries in entries.chunks(1000) {
        let mut rows = Vec::with_capacity(entries.len());
        for (id, (entry, rank)) in entries {
            let (context_key, source_rank, provenance) = match &entry.provenance {
                QueueProvenance::Context {
                    context_id,
                    context_title,
                    source_rank,
                } => (
                    contexts
                        .get(&(context_id.as_ref(), context_title.as_deref()))
                        .copied(),
                    Some(*source_rank as i64),
                    None,
                ),
                provenance => (None, None, Some(serde_json::to_string(provenance)?)),
            };
            rows.push((
                **id as i64,
                entry.track_key.raw(),
                provenance,
                context_key,
                source_rank,
                crate::rank::hex(&rank.rank),
                rank.shuffle.as_deref().map(crate::rank::hex),
            ));
        }
        // A stored entry keeps its provenance, so only its track and places can change.
        changed += sqlx::query("INSERT INTO queue_entries(queue_key,entry_id,track_key,provenance,context_key,source_rank,rank,shuffle_rank)
            SELECT ?2,value->>0,value->>1,value->>2,value->>3,value->>4,unhex(value->>5),unhex(value->>6) FROM json_each(?1) WHERE true
            ON CONFLICT(queue_key,entry_id) DO UPDATE SET track_key=excluded.track_key,rank=excluded.rank,shuffle_rank=excluded.shuffle_rank
            WHERE (track_key,rank,shuffle_rank) IS NOT (excluded.track_key,excluded.rank,excluded.shuffle_rank)")
            .bind(serde_json::to_string(&rows)?).bind(queue).execute(&mut *connection).await?.rows_affected();
    }
    let state = update.state && save_settings(connection, queue, update).await? > 0;
    Ok((changed, state))
}

/// The stored keys of the contexts an update's entries name; contexts not stored yet are
/// stored now.
async fn stored_contexts<'a>(
    connection: &mut sqlx::SqliteConnection,
    update: &'a QueueUpdate,
) -> LibraryResult<HashMap<(&'a str, Option<&'a QueueContextTitle>), i64>> {
    let mut named = HashMap::new();
    for (entry, _) in update.entries.values() {
        if let QueueProvenance::Context {
            context_id,
            context_title,
            ..
        } = &entry.provenance
        {
            if let std::collections::hash_map::Entry::Vacant(vacant) =
                named.entry((context_id.as_ref(), context_title.as_deref()))
            {
                vacant.insert(serde_json::to_string(&match context_title {
                    Some(title) => SavedContext::Titled {
                        id: context_id.as_ref(),
                        title: title.clone(),
                    },
                    None => SavedContext::Legacy(context_id.as_ref()),
                })?);
            }
        }
    }
    if named.is_empty() {
        return Ok(HashMap::new());
    }
    let values = named.values().collect::<Vec<_>>();
    let mut stored: HashMap<String, i64> = sqlx::query_as::<_, (i64, String)>(
        "SELECT context_key,context FROM queue_contexts WHERE context IN (SELECT value FROM json_each(?1))",
    )
    .bind(serde_json::to_string(&values)?)
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|(key, context)| (context, key))
    .collect();
    let mut keys = HashMap::with_capacity(named.len());
    for (name, value) in named {
        let key = match stored.get(&value) {
            Some(key) => *key,
            None => {
                let key: i64 = sqlx::query_scalar(
                    "INSERT INTO queue_contexts(context) VALUES(?1) RETURNING context_key",
                )
                .bind(&value)
                .fetch_one(&mut *connection)
                .await?;
                stored.insert(value, key);
                key
            }
        };
        keys.insert(name, key);
    }
    Ok(keys)
}

/// The queue the player holds, or the past queue `queue`; with `current`, only the entry at
/// its current index in play order.
async fn restore_queue_on(
    connection: &mut sqlx::SqliteConnection,
    queue: Option<i64>,
    current: bool,
) -> LibraryResult<QueueRestore> {
    let mut state = QueueRestore::default();
    let queue = match queue {
        Some(queue) => queue.to_string(),
        None => CURRENT.to_owned(),
    };
    read_settings(connection, &queue, &mut state).await?;
    let entries = if current {
        format!(
            "(SELECT * FROM queue_entries WHERE queue_key={queue} ORDER BY CASE WHEN (SELECT shuffled FROM queues WHERE queue_key={queue}) THEN coalesce(shuffle_rank,rank) ELSE rank END,entry_id LIMIT (SELECT count(current_index) FROM queues WHERE queue_key={queue}) OFFSET (SELECT coalesce(max(current_index),0) FROM queues WHERE queue_key={queue}))"
        )
    } else {
        format!("(SELECT * FROM queue_entries WHERE queue_key={queue})")
    };
    let contexts = sqlx::query_as::<_, (i64, String)>(sqlx::AssertSqlSafe(format!("SELECT context_key,context FROM queue_contexts WHERE context_key IN(SELECT context_key FROM {entries})")))
        .fetch_all(&mut *connection)
        .await?
        .into_iter()
        .map(|(key, json)| Ok((key, serde_json::from_str::<SavedContext<Arc<str>>>(&json)?)))
        .collect::<LibraryResult<HashMap<_, _>>>()?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT entry_id,track_key,rank,shuffle_rank,context_key,source_rank,provenance FROM {entries} ORDER BY rank,entry_id")))
        .fetch_all(&mut *connection)
        .await?;
    let mut entries = Vec::with_capacity(rows.len());
    let mut ids = Vec::with_capacity(rows.len());
    let mut ranks = Vec::with_capacity(rows.len());
    for row in rows {
        ids.push(row.try_get::<i64, _>("entry_id")? as u64);
        ranks.push(QueueRank {
            rank: row.try_get("rank")?,
            shuffle: row
                .try_get::<Option<Vec<u8>>, _>("shuffle_rank")?
                .filter(|_| state.shuffled),
        });
        let provenance = match row.try_get::<Option<i64>, _>("context_key")? {
            Some(key) => {
                let (context_id, context_title) = match &contexts[&key] {
                    SavedContext::Titled { id, title } => (id.clone(), Some(title.clone())),
                    SavedContext::Legacy(id) => (id.clone(), None),
                };
                QueueProvenance::Context {
                    context_id,
                    context_title,
                    source_rank: row.try_get::<i64, _>("source_rank")? as usize,
                }
            }
            None => serde_json::from_str(&row.try_get::<String, _>("provenance")?)?,
        };
        entries.push(QueueEntry {
            track_key: row.try_get("track_key")?,
            provenance,
        });
    }
    let mut order = (0..entries.len() as u32).collect::<Vec<_>>();
    if state.shuffled {
        order.sort_by(|a, b| {
            let key = |index: &u32| {
                let rank = &ranks[*index as usize];
                (
                    rank.shuffle.as_ref().unwrap_or(&rank.rank),
                    ids[*index as usize],
                )
            };
            key(a).cmp(&key(b))
        });
    }
    state.ids = ids.into();
    state.entries = entries.into();
    state.ranks = ranks.into();
    state.order = order.into();
    Ok(state)
}

async fn read_settings(
    connection: &mut sqlx::SqliteConnection,
    queue: &str,
    state: &mut QueueRestore,
) -> LibraryResult<()> {
    if let Some((current, progress, repeat, shuffled, played)) = sqlx::query_as::<_, (Option<i64>, i64, String, bool, bool)>(sqlx::AssertSqlSafe(format!("SELECT current_index,progress_millis,repeat_mode,shuffled,played FROM queues WHERE queue_key={queue}"))).fetch_optional(connection).await? {
        state.current_index = current.map(|index| index as usize);
        state.progress_millis = progress;
        state.repeat_mode = QueueRepeatMode::parse(&repeat)?;
        state.shuffled = shuffled;
        state.played = played;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
pub(crate) struct LegacyQueueRow {
    pub occurrence: String,
    pub item: TrackReference,
    pub canonical_position: usize,
    pub provenance: QueueProvenance,
}

impl LegacyQueueRow {
    pub(crate) fn entry(&self, track_key: crate::TrackKey) -> QueueEntry {
        QueueEntry {
            track_key,
            provenance: self.provenance.clone(),
        }
    }
}

/// A queue as an export holds it: its tracks by their URIs.
async fn exported_queue(
    connection: &mut SqliteConnection,
    queue: Option<i64>,
    uris: &mut Vec<String>,
) -> LibraryResult<serde_json::Value> {
    let state = restore_queue_on(connection, queue, false).await?;
    let keys = state
        .entries
        .iter()
        .map(|entry| entry.track_key)
        .collect::<Vec<_>>();
    let tracks = track_uris_on(connection, &keys).await?;
    let mut saved = serde_json::to_value(&state)?;
    for (entry, uri) in saved["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(&tracks)
    {
        entry.as_object_mut().unwrap().remove("track_key");
        entry["media_uri"] = uri.clone().into();
    }
    uris.extend(tracks);
    Ok(saved)
}

pub(crate) async fn export_queue_jsonl_on(
    catalog: &Catalog,
    connection: &mut SqliteConnection,
    mut output: impl std::io::Write,
) -> LibraryResult<()> {
    let mut uris = Vec::new();
    let saved = exported_queue(connection, None, &mut uris).await?;
    // The past queues, oldest first, each with when it stopped.
    let mut history = Vec::new();
    let past = sqlx::query_as::<_, (i64, Option<i64>)>(sqlx::AssertSqlSafe(format!(
        "SELECT queue_key,stopped_at FROM queues WHERE queue_key<{CURRENT} ORDER BY queue_key"
    )))
    .fetch_all(&mut *connection)
    .await?;
    for (queue, stopped_at) in past {
        let mut queue = exported_queue(connection, Some(queue), &mut uris).await?;
        queue["stopped_at"] = stopped_at.into();
        history.push(queue);
    }
    serde_json::to_writer(
        &mut output,
        &serde_json::json!({"version":5,"queue":saved,"history":history}),
    )?;
    output.write_all(b"\n")?;
    let mut seen = HashSet::new();
    for page in uris.chunks(QUEUE_CONTEXT_LIMIT) {
        for item in track_references_for_uris_on(catalog, connection, page).await? {
            if seen.insert(item.media_uri.clone()) {
                serde_json::to_writer(&mut output, &item)?;
                output.write_all(b"\n")?;
            }
        }
    }
    Ok(())
}
pub(crate) async fn import_queue_jsonl_on(
    write: &mut crate::catalog::write::Write<'_>,
    mut input: impl std::io::BufRead,
) -> LibraryResult<()> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    let header: serde_json::Value = serde_json::from_str(&line)?;
    let state = match header["version"].as_u64() {
        Some(4 | 5) => {
            while {
                line.clear();
                input.read_line(&mut line)? != 0
            } {
                if !line.trim().is_empty() {
                    write
                        .put_reference(&serde_json::from_str::<TrackReference>(&line)?)
                        .await?;
                }
            }
            // Each past queue is saved in its turn, and the next one takes its place.
            for past in header["history"].as_array().into_iter().flatten() {
                let state = decode_queue_export(write, past.clone()).await?;
                let connection = write.connection().await?;
                save_queue_on(connection, &state).await?;
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE queues SET played=1,stopped_at=?1 WHERE queue_key={CURRENT}"
                )))
                .bind(past["stopped_at"].as_i64())
                .execute(connection)
                .await?;
            }
            decode_queue_export(write, header["queue"].clone()).await?
        }
        Some(3) => {
            let rows: Vec<LegacyQueueRow> = serde_json::from_value(header["snapshots"].clone())?;
            for row in &rows {
                write.put_reference(&row.item).await?;
            }
            let saved = legacy::decode_saved(header["queue"].clone())?;
            let mut keys = Vec::with_capacity(saved.uris.len());
            for uri in &saved.uris {
                keys.push(
                    write
                        .put_reference(&TrackReference {
                            media_uri: uri.clone(),
                            ..Default::default()
                        })
                        .await?,
                );
            }
            saved.restore(keys).0
        }
        _ => {
            return Err(LibraryError::InvalidRequest(
                "unsupported Queue export version".into(),
            ));
        }
    };
    save_queue_on(write.connection().await?, &state).await
}
#[allow(non_upper_case_globals)]
impl QueuePlacement {
    pub const Now: Self = Self::Replace { anchor_index: 0 };
    pub const Next: Self = Self::AfterCurrent;
    pub const Last: Self = Self::End;
    pub const fn with_anchor(self, anchor_index: usize) -> Self {
        match self {
            Self::Replace { .. } => Self::Replace { anchor_index },
            other => other,
        }
    }
}

/// Fisher-Yates shuffle with SplitMix64, shared by queue capture and playback order.
pub fn shuffle_order<T>(values: &mut [T], mut seed: u64) {
    for i in (1..values.len()).rev() {
        seed = seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut n = seed;
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
        n ^= n >> 31;
        values.swap(i, ((u128::from(n) * (i as u128 + 1)) >> 64) as usize);
    }
}

async fn track_uris_on(
    connection: &mut SqliteConnection,
    keys: &[crate::TrackKey],
) -> LibraryResult<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT media_uri FROM json_each(?1) requested JOIN tracks ON track_key=requested.value ORDER BY CAST(requested.key AS INTEGER)")
        .bind(serde_json::to_string(keys)?).fetch_all(connection).await?)
}

async fn track_references_for_uris_on(
    catalog: &Catalog,
    connection: &mut SqliteConnection,
    uris: &[String],
) -> LibraryResult<Vec<TrackReference>> {
    let keys = sqlx::query_scalar::<_, crate::TrackKey>("SELECT track_key FROM json_each(?1) requested JOIN tracks ON media_uri=requested.value ORDER BY CAST(requested.key AS INTEGER)")
        .bind(serde_json::to_string(uris)?).fetch_all(&mut *connection).await?;
    let songs = catalog.track_views_on(connection, &keys).await?;
    let songs = songs
        .into_iter()
        .map(|song| (song.media_uri.clone(), TrackReference::from(song)))
        .collect::<HashMap<_, _>>();
    Ok(uris
        .iter()
        .map(|uri| {
            songs
                .get(uri)
                .cloned()
                .unwrap_or_else(|| TrackReference::direct(uri.clone(), uri.clone(), "", "", 0))
        })
        .collect())
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl QueueRow {
    pub fn same_row(&self, other: Arc<QueueRow>) -> bool {
        std::ptr::eq(self, other.as_ref()) || self == other.as_ref()
    }

    pub fn track(&self) -> crate::TrackView {
        self.track.clone()
    }
    pub fn position(&self) -> usize {
        self.position
    }
    pub fn context_id(&self) -> Option<String> {
        match &self.provenance {
            QueueProvenance::Context { context_id, .. } => Some(context_id.to_string()),
            _ => None,
        }
    }
    pub fn source_rank(&self) -> Option<usize> {
        match &self.provenance {
            QueueProvenance::Context { source_rank, .. } => Some(*source_rank),
            _ => None,
        }
    }
    pub fn context_title(&self) -> Option<String> {
        match &self.provenance {
            QueueProvenance::Context { context_title, .. } => context_title
                .as_ref()
                .map(|caption| caption.title.to_string()),
            _ => None,
        }
    }
    pub fn context_category(&self) -> Option<String> {
        match &self.provenance {
            QueueProvenance::Context { context_title, .. } => context_title
                .as_ref()
                .and_then(|caption| caption.kind.as_deref().map(str::to_owned)),
            _ => None,
        }
    }
    pub fn context_kind(&self) -> String {
        match self.provenance {
            QueueProvenance::Context { .. } => "context",
            QueueProvenance::Manual => "manual",
            QueueProvenance::Mix => "mix",
            QueueProvenance::Radio => "radio",
            QueueProvenance::AutoDj => "auto_dj",
            QueueProvenance::Legacy => "legacy",
        }
        .into()
    }
}
