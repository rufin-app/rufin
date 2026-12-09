//! The queue's history: the queues this device kept as others took their place, what the other
//! devices of a Connect profile last played, and the queues servers keep for their user.
use std::sync::Arc;
use std::time::Duration;

use library::{QueueContextTitle, QueueLoad, QueuePlacement, QueueProvenance, ReadCancellation};
use localization::{tr, tr_with, trn_with};
use serde::{Deserialize, Serialize};

use crate::playback::PlayRequest;
use crate::runtime::ProductHandles;
use crate::source::source_refresh_error_text;

/// How long a server has to say which queue it keeps.
const SERVER_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum HistoryId {
    /// A past queue of this device.
    Queue { key: i64 },
    /// What another device of the Connect profile last played.
    Device { peer: String },
    /// The queue a server keeps.
    Server { source: String },
}

/// A queue to bring back: what it was, and where it stopped.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct HistoryRow {
    pub id: HistoryId,
    pub title: String,
    pub subtitle: String,
    /// When it stopped, in a word or two.
    pub when: String,
    /// The song it stopped at, whose cover stands for it.
    pub track: Option<library::TrackView>,
}

/// A server that keeps a queue for its user, with the two things done with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ServerRow {
    pub source: String,
    pub name: String,
    pub icon: String,
    /// What the server keeps, once it said so.
    pub subtitle: String,
    /// The server keeps a queue to restore.
    pub restore: bool,
    /// This queue can be saved to it; otherwise `refusal` says why not.
    pub save: bool,
    pub refusal: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct QueueHistory {
    pub devices: Vec<HistoryRow>,
    pub servers: Vec<ServerRow>,
    pub queues: Vec<HistoryRow>,
}

/// The context most of a queue's entries came from, and how many came from elsewhere.
fn context_of<'a>(
    provenances: impl Iterator<Item = &'a QueueProvenance>,
) -> (Option<Arc<QueueContextTitle>>, usize) {
    let mut counts = Vec::<(&Arc<QueueContextTitle>, usize)>::new();
    let mut total = 0;
    for provenance in provenances {
        total += 1;
        if let QueueProvenance::Context {
            context_title: Some(title),
            ..
        } = provenance
        {
            match counts.iter_mut().find(|(known, _)| *known == title) {
                Some((_, count)) => *count += 1,
                None => counts.push((title, 1)),
            }
        }
    }
    // The first of the largest: a later context of the same size does not take its place.
    let most = counts.iter().map(|(_, count)| *count).max();
    match counts.into_iter().find(|(_, count)| Some(*count) == most) {
        Some((title, count)) => (Some(title.clone()), total - count),
        None => (None, 0),
    }
}

/// A queue by what it was: its context, with the songs from elsewhere counted, or the song it
/// stopped at where it had none.
fn queue_title(
    context: Option<&QueueContextTitle>,
    others: usize,
    song: &str,
    total: usize,
) -> String {
    // A page's context carries its route's name, which reads as the page's.
    let page = context
        .filter(|context| context.kind.as_deref() == Some("route"))
        .map(|context| tr(&context.title));
    let (title, others) = match (context, &page) {
        (_, Some(page)) => (page.as_str(), others),
        (Some(context), None) => (context.title.as_ref(), others),
        (None, None) => (song, total.saturating_sub(1)),
    };
    // A queue whose song has no title goes by how many songs it holds.
    if title.is_empty() {
        return localization::track_count_text(total as u64);
    }
    if others == 0 {
        return title.to_owned();
    }
    trn_with(
        "{title} and {count} more song",
        "{title} and {count} more songs",
        others as u64,
        &[("title", title), ("count", &others.to_string())],
    )
}

/// Where a queue stopped: the song, and its place among the queue's songs.
fn stopped_at(song: &str, current: usize, total: usize) -> String {
    let place = tr_with(
        "{position} of {total}",
        &[
            ("position", &(current + 1).to_string()),
            ("total", &total.to_string()),
        ],
    );
    if song.is_empty() {
        place
    } else {
        format!("{song} · {place}")
    }
}

/// A day of the last week by its name, an earlier one by its date.
fn day_text(at: &glib::DateTime, now: &glib::DateTime) -> String {
    let week = now.difference(at).as_days() < 7;
    (at.format(if week { "%a" } else { "%-e %b" }).ok())
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// How long ago a queue stopped, in a word or two.
fn when_text(at_millis: i64) -> String {
    let (Ok(at), Ok(now)) = (
        glib::DateTime::from_unix_local(at_millis / 1000),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    let minutes = now.difference(&at).as_minutes().max(0);
    match minutes {
        0 => tr("now"),
        1..60 => tr_with("{count} min", &[("count", &minutes.to_string())]),
        60..1440 => tr_with("{count} h", &[("count", &(minutes / 60).to_string())]),
        _ => day_text(&at, &now),
    }
}

/// What a server keeps, as its row says it.
fn saved_text(queue: Option<&sources::ServerQueue>) -> String {
    let Some(queue) = queue else {
        return tr("Nothing saved");
    };
    let client = queue.saved_by.trim();
    let day = (queue.saved_at)
        .and_then(|at| glib::DateTime::from_unix_local(at).ok())
        .zip(glib::DateTime::now_local().ok())
        .filter(|(at, now)| now.difference(at).as_hours() >= 24)
        .map(|(at, now)| day_text(&at, &now));
    match (day, client.is_empty()) {
        (Some(day), true) => tr_with("Saved {date}", &[("date", &day)]),
        (Some(day), false) => tr_with(
            "Saved {date} from {client}",
            &[("date", &day), ("client", client)],
        ),
        (None, true) => tr("Saved today"),
        (None, false) => tr_with("Saved today from {client}", &[("client", client)]),
    }
}

fn source_id(source: &str) -> Result<library::SourceId, String> {
    if source.is_empty() {
        return Err(tr("The connection no longer exists"));
    }
    Ok(library::SourceId::new(source))
}

/// The servers that keep a queue, by their source ids.
fn servers(products: &ProductHandles) -> Vec<(library::SourceId, String, String)> {
    (products.settings.file().load().sources.configured.iter())
        .map(|configured| &configured.configuration)
        .filter(|source| {
            library::SourceKind::parse(&source.kind).is_some_and(library::SourceKind::keeps_queue)
        })
        .map(|source| {
            (
                source.source_id.clone(),
                source.name.clone(),
                source.kind.clone(),
            )
        })
        .collect()
}

/// This player's queue as `source` would keep it: its songs by their ids there, or nothing
/// when one of them is not that server's.
async fn queue_on(
    products: &ProductHandles,
    source: &library::SourceId,
) -> Result<Option<Vec<String>>, String> {
    let entries = products.playback.queue_entries().await?;
    let keys = entries
        .iter()
        .map(|entry| entry.track_key)
        .collect::<Vec<_>>();
    let uris = (products.library.track_media_uris(&keys).await)
        .map_err(|error| error.to_string())?
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
    Ok(keys
        .iter()
        .map(|key| {
            library::source_entity_parts(uris.get(key)?)
                .filter(|(owner, kind, _)| owner == source && kind == "track")
                .map(|(_, _, object)| object)
        })
        .collect())
}

/// The rows of the queue's history. In a room, or while another device plays for this one,
/// they are this device's own past queues alone. A server's row says what the server keeps
/// only once `server_rows` asked it.
pub async fn list(products: &ProductHandles) -> Result<QueueHistory, String> {
    let past = (products.library.queue_history().await).map_err(|error| error.to_string())?;
    let own = products.playback.holds_own_queue();
    let devices = match own {
        true => products.connect.device_queues().await,
        false => Vec::new(),
    };
    let keys = (past.iter().filter_map(|queue| queue.track_key))
        .chain(devices.iter().filter_map(|queue| queue.track))
        .collect::<Vec<_>>();
    let tracks = (products
        .library
        .tracks(&keys, &ReadCancellation::new())
        .await)
        .unwrap_or_default()
        .into_iter()
        .map(|track| (track.track_key, track))
        .collect::<std::collections::HashMap<_, _>>();
    let mut history = QueueHistory {
        queues: past
            .into_iter()
            .map(|queue| HistoryRow {
                id: HistoryId::Queue { key: queue.key },
                title: queue_title(
                    queue.context.as_deref(),
                    queue.others,
                    &queue.title,
                    queue.total,
                ),
                subtitle: stopped_at(&queue.title, queue.current_index, queue.total),
                when: when_text(queue.stopped_at),
                track: queue.track_key.and_then(|key| tracks.get(&key).cloned()),
            })
            .collect(),
        devices: devices
            .into_iter()
            .map(|queue| {
                let (context, others) = context_of(queue.provenances.iter());
                HistoryRow {
                    id: HistoryId::Device { peer: queue.device },
                    title: queue_title(context.as_deref(), others, &queue.title, queue.total),
                    subtitle: format!(
                        "{} · {}",
                        queue.name,
                        stopped_at(&queue.title, queue.current, queue.total)
                    ),
                    when: when_text(queue.at),
                    track: queue.track.and_then(|key| tracks.get(&key).cloned()),
                }
            })
            .collect(),
        servers: Vec::new(),
    };
    if own {
        for (source, name, kind) in servers(products) {
            let queued = queue_on(products, &source).await?;
            let refusal = match &queued {
                None => tr_with(
                    "The queue has songs that are not on {server}",
                    &[("server", &name)],
                ),
                Some(_) => String::new(),
            };
            history.servers.push(ServerRow {
                source: source.to_string(),
                icon: (crate::runtime::source::source_kind_icon_name(&kind))
                    .unwrap_or("rufin-network-server-symbolic")
                    .to_owned(),
                name,
                subtitle: String::new(),
                restore: false,
                save: queued.is_some_and(|tracks| !tracks.is_empty()),
                refusal,
            });
        }
    }
    Ok(history)
}

/// The servers' rows of `history` once each server said what it keeps.
pub async fn server_rows(products: &ProductHandles, mut rows: Vec<ServerRow>) -> Vec<ServerRow> {
    let asked = rows.iter().map(|row| async {
        let source = products.source.client(&source_id(&row.source)?)?;
        match tokio::time::timeout(SERVER_TIMEOUT, source.server_queue()).await {
            Ok(queue) => queue.map_err(|error| source_refresh_error_text(&error)),
            Err(_) => Err(tr("Server is unreachable")),
        }
    });
    let answers = futures_util::future::join_all(asked).await;
    for (row, answer) in rows.iter_mut().zip(answers) {
        match answer {
            Ok(queue) => {
                row.subtitle = saved_text(queue.as_ref());
                row.restore = queue.is_some();
            }
            Err(error) => row.subtitle = error,
        }
    }
    rows
}

/// Brings a queue back: the player takes it up at the song and position it stopped at, and
/// the queue it replaces becomes the newest past one. In a room it is played into the room.
pub async fn restore(products: &ProductHandles, id: HistoryId) -> Result<(), String> {
    match id {
        HistoryId::Queue { key } => {
            let mut queue =
                (products.library.past_queue(key).await).map_err(|error| error.to_string())?;
            if queue.entries.is_empty() {
                return Err(tr("This queue is no longer kept"));
            }
            if !products.playback.holds_own_queue() {
                let entries = (queue.order.iter())
                    .filter_map(|member| queue.entries.get(*member as usize).cloned())
                    .collect::<Vec<_>>();
                let request = PlayRequest::from_input(
                    QueueLoad::Captured(entries.into()),
                    QueuePlacement::Now,
                )
                .with_anchor_index(queue.current_index.unwrap_or(0));
                let playback = Arc::clone(&products.playback);
                return tokio::task::spawn_blocking(move || playback.play_selection(request))
                    .await
                    .map_err(|error| error.to_string());
            }
            queue.current_index = queue.current_index.or(Some(0));
            if let Some(projection) = products.playback.current_projection() {
                queue.repeat_mode = projection.view.controls.repeat_mode;
            }
            products.playback.continue_queue(queue, true, None).await?;
            (products.library.forget_queue(key).await).map_err(|error| error.to_string())
        }
        HistoryId::Device { peer } => match products.connect.continue_from(&peer, true).await? {
            true => Ok(()),
            false => Err(tr("There is no playback to continue")),
        },
        HistoryId::Server { source } => {
            let source = source_id(&source)?;
            let client = products.source.client(&source)?;
            let saved = (client.server_queue().await)
                .map_err(|error| source_refresh_error_text(&error))?
                .ok_or_else(|| tr("Nothing saved"))?;
            let uris = (saved.tracks.iter())
                .map(|track| library::source_entity_uri(&source, "track", track));
            let entries = (products.library)
                .queue_entries(QueueLoad::media_uris(uris, QueueProvenance::Manual), None)
                .await
                .map_err(|error| error.to_string())?
                .entries;
            let mut queue = library::QueueRestore {
                order: (0..entries.len() as u32).collect(),
                current_index: Some(saved.current.min(entries.len().saturating_sub(1))),
                entries: entries.into(),
                progress_millis: saved.position_millis.min(i64::MAX as u64) as i64,
                ..Default::default()
            };
            if let Some(projection) = products.playback.current_projection() {
                queue.repeat_mode = projection.view.controls.repeat_mode;
            }
            products.playback.continue_queue(queue, true, None).await
        }
    }
}

/// Saves this player's queue, where it is now, as the queue `source` keeps for its user.
pub async fn save_to_server(products: &ProductHandles, source: String) -> Result<(), String> {
    let source = source_id(&source)?;
    let name = (servers(products).into_iter())
        .find(|(id, ..)| *id == source)
        .map(|(_, name, _)| name)
        .ok_or_else(|| tr("The connection no longer exists"))?;
    let tracks = queue_on(products, &source).await?.ok_or_else(|| {
        tr_with(
            "The queue has songs that are not on {server}",
            &[("server", &name)],
        )
    })?;
    // An empty queue would only clear what the server keeps.
    if tracks.is_empty() {
        return Err(tr("Your queue is empty."));
    }
    let here = (products.playback).observed(products.playback.current_projection().as_ref());
    let client = products.source.client(&source)?;
    client
        .save_server_queue(&tracks, here.current.unwrap_or(0), here.position_ms)
        .await
        .map_err(|error| source_refresh_error_text(&error))
}
