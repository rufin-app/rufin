//! A room leads playback: this player's queue mirrors the room's, entry for entry, and its
//! playhead keeps to the room's timeline. What the listener does to the queue or the playhead
//! is asked of the room, which every member then follows.
use super::*;
use crate::playback::state::Command;
use crate::room::{Ask, Change, Entry, Modes, Session, Shared, Timeline};
use library::{QueueLoad, QueueRepeatMode, RoomSong, TrackMetadata, TrackReference};
use playback::{QueueProvenance, TransportStatus};

/// How far this player may be off the room before it seeks.
const DRIFT_MILLIS: u64 = 2_000;

/// The queue row of a station the room plays: every member opens its stream itself, which
/// is a web address and nothing else.
fn station(song: &RoomSong) -> Option<String> {
    let stream = song.station.as_deref()?;
    (url::Url::parse(stream).ok())
        .filter(|address| matches!(address.scheme(), "http" | "https"))
        .map(|_| library::station_media_uri(stream))
}

/// What stands in this player's queue for a room's song: the listener's own copy, a station
/// by its stream, or the song by name where the library has none, which nothing can play.
fn reference(song: &RoomSong, copy: Option<&str>) -> TrackReference {
    if let Some(uri) = copy {
        return TrackReference {
            media_uri: uri.to_owned(),
            ..Default::default()
        };
    }
    TrackReference {
        media_uri: station(song).unwrap_or_else(|| crate::room::lacking_uri(song)),
        metadata: TrackMetadata {
            title: song.title.clone(),
            artist: song.artist.clone(),
            album: song.album.clone(),
            duration_millis: song.duration_millis,
            ..Default::default()
        },
        artwork_binding: None,
    }
}

/// What a room is asked for songs a play places: they become its queue, playing the one at
/// `start`, or go after its current song or at its end.
fn placed(room: &Session, placement: QueuePlacement, songs: Vec<RoomSong>, start: usize) -> Ask {
    let after = match placement {
        QueuePlacement::Replace { .. } => return Ask::Replace { songs, start },
        QueuePlacement::End => room.read(|shared| shared.entries.last().map(|entry| entry.id)),
        QueuePlacement::AfterCurrent => room.read(|shared| shared.timeline.current),
    };
    Ask::Add { songs, after }
}

/// The entry the room places things after for a target in this player's queue, given the
/// positions that move: the nearest entry before the target that stays.
fn after(shared: &Shared, target: &QueueReorderTarget, moving: &[usize]) -> Option<u64> {
    let before = match *target {
        QueueReorderTarget::Before(position) => position,
        QueueReorderTarget::After(position) => position + 1,
        _ => shared.entries.len(),
    };
    (0..before.min(shared.entries.len()))
        .rev()
        .find(|position| !moving.contains(position))
        .map(|position| shared.entries[position].id)
}

impl PlaybackOwner {
    /// Whether another device plays for this one.
    pub(crate) fn casting(&self) -> bool {
        *self.output.lock().unwrap_or_else(|p| p.into_inner()) != playback::PlaybackOutput::Local
    }

    /// Whether the queue this player holds is its own: no room leads it and no other device
    /// plays for it.
    pub(crate) fn holds_own_queue(&self) -> bool {
        self.room().is_none()
            && !self.casting()
            && (self.rufin.lock().unwrap_or_else(|p| p.into_inner())).is_none()
    }

    pub(super) fn room(&self) -> Option<Arc<Session>> {
        self.room.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// A command for this player itself, past the room.
    pub(super) fn own(&self, command: Command) {
        if let Some(active) = self.active() {
            active.downgrade().post(move |player, sample| {
                if let Err(error) = player.handle_command(command, sample) {
                    player.report_error(error.to_string());
                }
            });
        }
    }

    /// What stands for each server this library lists: its kind and address, which every
    /// device that lists the server has alike.
    fn servers(&self) -> library::RoomServers {
        (self.settings.load().sources.configured.iter())
            .filter_map(|configured| {
                let source = &configured.configuration;
                let address = source.server_address()?;
                Some((
                    source.source_id.to_string(),
                    format!("{}\n{}", source.kind, address.trim_end_matches('/')),
                ))
            })
            .collect()
    }

    /// Songs this device gives the room, as the room will hold them. The tracks they come
    /// from are this device's copies of them, whatever else its library holds.
    fn mine(&self, songs: impl IntoIterator<Item = (RoomSong, String)>) -> Vec<RoomSong> {
        let mut mine = self.room_mine.lock().unwrap_or_else(|p| p.into_inner());
        songs
            .into_iter()
            .map(|(song, uri)| {
                let song = crate::room::clipped(song);
                mine.insert(song.clone(), uri);
                song
            })
            .collect()
    }

    /// This player takes the room's modes: it shows them, repeats as the room does and keeps
    /// the room's order as its own. Only the host's Auto DJ fills the queue.
    fn room_modes(&self, modes: Modes) {
        self.own(Command::Follow(Some(modes)));
        self.own(Command::SetRepeat(modes.repeat));
        self.own(Command::SetShuffle {
            enabled: false,
            seed: 0,
        });
        self.own(Command::SetAutoDj {
            enabled: modes.auto_dj && self.room().is_some_and(|room| room.hosting()),
            refill_threshold: usize::from(
                self.settings.load().ui.application.auto_dj_refill_threshold,
            ),
        });
    }

    /// This library's tracks as the room will hold them, given by this device.
    pub(super) async fn room_gives(
        &self,
        keys: &[library::TrackKey],
    ) -> Result<Vec<RoomSong>, String> {
        let songs = (self.catalog.room_songs(keys, &self.servers()).await).map_err(string_error)?;
        Ok(self.mine(songs.into_iter().flatten()))
    }

    /// What stands in this player's queue for the room's `entries`, and whether this device
    /// can play each by itself.
    async fn queue_of(&self, entries: &[Entry]) -> Result<(QueueLoad, Vec<bool>), String> {
        let own = self.own_songs().await?;
        let copies = {
            let mine = self.room_mine.lock().unwrap_or_else(|p| p.into_inner());
            entries
                .iter()
                .map(|entry| {
                    (mine.get(&entry.song).map(String::as_str))
                        .or_else(|| own.copy(&entry.song))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        };
        let items = entries
            .iter()
            .zip(&copies)
            .map(|(entry, copy)| {
                (
                    reference(&entry.song, copy.as_deref()),
                    QueueProvenance::Manual,
                )
            })
            .collect();
        let queued = self
            .catalog
            .queue_entries(QueueLoad::items(items), None)
            .await
            .map_err(string_error)?
            .entries;
        let plays = entries
            .iter()
            .zip(&copies)
            .map(|(entry, copy)| copy.is_some() || station(&entry.song).is_some())
            .collect();
        Ok((QueueLoad::Captured(queued.into()), plays))
    }

    /// This player's positions for a selection of its queue.
    fn positions(&self, selection: &QueueSelection) -> Vec<usize> {
        match selection {
            QueueSelection::Positions(positions) => positions.clone(),
            QueueSelection::Occurrences(ids) => {
                let Some(Ok((entries, _))) = self
                    .active()
                    .map(|active| active.page_entries(0, usize::MAX))
                else {
                    return Vec::new();
                };
                entries
                    .into_iter()
                    .filter(|(_, id, _)| id.is_some_and(|id| ids.contains(&id)))
                    .map(|(position, ..)| position)
                    .collect()
            }
        }
    }

    /// This device hosts a room of its own queue: the songs it holds in order, the one it
    /// plays, where in it and whether it plays. The queue stays as it plays.
    pub(crate) async fn host_room(
        &self,
        room: Arc<Session>,
    ) -> Result<(Vec<RoomSong>, Option<usize>, u64, bool), String> {
        let active = self.active().ok_or("Playback is unavailable")?;
        *self.room.lock().unwrap_or_else(|p| p.into_inner()) = Some(room);
        self.room_modes(Modes::default());
        let (entries, _) = tokio::task::spawn_blocking(move || active.page_entries(0, usize::MAX))
            .await
            .map_err(string_error)?
            .map_err(string_error)?;
        let keys = entries
            .iter()
            .map(|(.., entry)| entry.track_key)
            .collect::<Vec<_>>();
        let songs =
            (self.catalog.room_songs(&keys, &self.servers()).await).map_err(string_error)?;
        // A track the Store no longer holds leaves this queue: the room cannot name it.
        let gone = songs
            .iter()
            .enumerate()
            .filter(|(_, song)| song.is_none())
            .map(|(position, _)| position)
            .collect::<Vec<_>>();
        if !gone.is_empty() {
            self.own(Command::RemoveMany(QueueSelection::Positions(gone.clone())));
        }
        let mut songs = self.mine(songs.into_iter().flatten());
        // A room holds so many songs; the rest leave this queue.
        if songs.len() > crate::room::ENTRIES {
            self.own(Command::RemoveMany(QueueSelection::Positions(
                (crate::room::ENTRIES..songs.len()).collect(),
            )));
            songs.truncate(crate::room::ENTRIES);
        }
        let here = self.observed(self.current_projection().as_ref());
        let current = here
            .current
            .filter(|position| !gone.contains(position))
            .map(|position| position - gone.iter().filter(|gone| **gone < position).count())
            .filter(|position| *position < songs.len());
        Ok((
            songs,
            current,
            here.position_ms,
            here.playing && current.is_some(),
        ))
    }

    /// This device joins a room: its own queue stays saved and leaves the player.
    pub(crate) fn join_room(&self, room: Arc<Session>) {
        *self.room.lock().unwrap_or_else(|p| p.into_inner()) = Some(room);
        self.room_modes(Modes::default());
        self.own(Command::Clear {
            include_current: true,
        });
    }

    /// The room is over for this device: the songs of its queue this library has stay as
    /// this player's own queue, paused, and the queue saved before the room is a past one.
    pub(crate) async fn leave_room(&self) {
        if self
            .room
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .is_none()
        {
            return;
        }
        self.room_songs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        self.room_mine
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.own(Command::Pause);
        // What stood for a song this library lacks leaves with the room.
        if let Some(active) = self.active() {
            let held = tokio::task::spawn_blocking(move || active.page_entries(0, usize::MAX))
                .await
                .ok()
                .and_then(Result::ok)
                .map_or_else(Vec::new, |(entries, _)| entries);
            let keys = held
                .iter()
                .map(|(.., entry)| entry.track_key)
                .collect::<Vec<_>>();
            let own = (self.catalog.track_media_uris(&keys).await)
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, uri)| !uri.starts_with("rufin-room:"))
                .map(|(key, _)| key)
                .collect::<std::collections::HashSet<_>>();
            let lacking = held
                .iter()
                .filter(|(.., entry)| !own.contains(&entry.track_key))
                .map(|(position, ..)| *position)
                .collect::<Vec<_>>();
            if !lacking.is_empty() {
                self.own(Command::RemoveMany(QueueSelection::Positions(lacking)));
            }
        }
        self.own(Command::Follow(None));
        let stored = self.settings.load();
        self.own(Command::SetRepeat(stored.ui.repeat_mode));
        self.own(Command::SetAutoDj {
            enabled: stored.ui.auto_dj_enabled,
            refill_threshold: usize::from(stored.ui.application.auto_dj_refill_threshold),
        });
    }

    /// Makes this player's queue follow one change of the room's, given the room before it.
    /// Answers the added songs this library has, and the ones it lacks.
    pub(crate) async fn room_changed(
        &self,
        before: &Shared,
        change: &Change,
    ) -> Result<(Vec<u64>, Vec<u64>), String> {
        let positions = |ids: &[u64]| {
            ids.iter()
                .filter_map(|id| before.index(*id))
                .collect::<Vec<_>>()
        };
        match change {
            Change::Added { entries, after } => {
                let (queued, plays) = self.queue_of(entries).await?;
                let target = match after.map(|id| before.index(id)) {
                    None if !before.entries.is_empty() => QueueReorderTarget::Before(0),
                    Some(Some(position)) => QueueReorderTarget::After(position),
                    _ => QueueReorderTarget::End,
                };
                self.own(Command::Insert {
                    input: queued,
                    target,
                });
                let total = before.entries.len() + entries.len();
                self.queue_holds(|held| held >= total).await;
                let (has, lacks): (Vec<_>, Vec<_>) =
                    entries.iter().zip(plays).partition(|(_, plays)| *plays);
                let ids = |entries: Vec<(&Entry, bool)>| {
                    entries.into_iter().map(|(entry, _)| entry.id).collect()
                };
                return Ok((ids(has), ids(lacks)));
            }
            Change::Removed { ids } => {
                let positions = positions(ids);
                if !positions.is_empty() {
                    self.own(Command::RemoveMany(QueueSelection::Positions(positions)));
                }
            }
            Change::Moved { ids, after } => {
                let moving = positions(ids);
                let target = match after {
                    Some(id) => before.index(*id).map(QueueReorderTarget::After),
                    None => (0..before.entries.len())
                        .find(|position| !moving.contains(position))
                        .map(QueueReorderTarget::Before),
                };
                if let Some(target) = target.filter(|_| !moving.is_empty()) {
                    self.own(Command::Reorder {
                        selection: QueueSelection::Positions(moving),
                        target,
                    });
                }
            }
            Change::Cleared => {
                self.own(Command::Clear {
                    include_current: true,
                });
                // What the room adds next goes into the emptied queue.
                self.queue_holds(|held| held == 0).await;
            }
            Change::Ordered { .. } => {
                let mut after = before.clone();
                after.apply(change);
                let total = before.entries.len();
                let keep = (before.entries.iter().zip(&after.entries))
                    .take_while(|(before, after)| before.id == after.id)
                    .count();
                // The song that plays stays in the player; the rest leaves and comes back
                // around it in the room's order.
                let current = (before.timeline.current)
                    .and_then(|id| Some((id, before.index(id)?)))
                    .filter(|(_, position)| *position >= keep);
                let leaving = (keep..total)
                    .filter(|position| current.is_none_or(|(_, current)| current != *position))
                    .collect::<Vec<_>>();
                if leaving.is_empty() {
                    return Ok((Vec::new(), Vec::new()));
                }
                self.own(Command::RemoveMany(QueueSelection::Positions(leaving)));
                let kept = keep + usize::from(current.is_some());
                self.queue_holds(|held| held == kept).await;
                let at = current.and_then(|(id, _)| after.index(id));
                let (ahead, behind) = match at {
                    Some(at) => (&after.entries[keep..at], &after.entries[at + 1..]),
                    None => (&after.entries[..0], &after.entries[keep..]),
                };
                for (entries, target, held) in [
                    (ahead, QueueReorderTarget::Before(keep), kept + ahead.len()),
                    (behind, QueueReorderTarget::End, total),
                ] {
                    if !entries.is_empty() {
                        let (input, _) = self.queue_of(entries).await?;
                        self.own(Command::Insert { input, target });
                        self.queue_holds(|now| now >= held).await;
                    }
                }
            }
            Change::Modes(modes) => self.room_modes(*modes),
            Change::Timeline(_) => {}
        }
        Ok((Vec::new(), Vec::new()))
    }

    /// Makes this player's queue the room's new one in one step, at the song the room plays,
    /// as any play replaces a queue: what plays stays until the new queue is there. Answers the
    /// songs this library has, and the ones it lacks.
    pub(crate) async fn room_replaced(
        &self,
        entries: &[Entry],
        start: usize,
    ) -> Result<(Vec<u64>, Vec<u64>), String> {
        let (queued, plays) = self.queue_of(entries).await?;
        let placement = QueuePlacement::Replace {
            anchor_index: start,
        };
        self.own(Command::ApplyQueue(PlayRequest::from_input(
            queued, placement,
        )));
        self.queue_holds(|held| held == entries.len()).await;
        let (has, lacks): (Vec<_>, Vec<_>) =
            entries.iter().zip(plays).partition(|(_, plays)| *plays);
        let ids =
            |entries: Vec<(&Entry, bool)>| entries.into_iter().map(|(entry, _)| entry.id).collect();
        Ok((ids(has), ids(lacks)))
    }

    /// The songs this library has, read once for the room this player follows.
    async fn own_songs(&self) -> Result<Arc<library::OwnSongs>, String> {
        let known = self
            .room_songs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(known) = known {
            return Ok(known);
        }
        let own = (self.catalog.own_songs(&self.servers()).await).map_err(string_error)?;
        let own = Arc::new(own);
        *self.room_songs.lock().unwrap_or_else(|p| p.into_inner()) = Some(own.clone());
        Ok(own)
    }

    /// Waits until the player's queue holds what the room's last change leaves in it: it
    /// reads the rows of the entries it is given before it places them.
    pub(super) async fn queue_holds(&self, enough: impl Fn(usize) -> bool) {
        for _ in 0..250 {
            let held = self
                .current_projection()
                .map_or(0, |projection| projection.view.queue.total);
            if enough(held) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Brings this player to the room's song and place at the room's time `now`. `before` is
    /// the room's timeline before a change of it, which also says whether this player plays;
    /// between changes only a playing player is put right. A device that paused for itself
    /// while the room played (a call, a sleep timer) stays paused through the room's changes
    /// until the room itself is resumed or the listener plays.
    pub(crate) fn follow_room(&self, shared: &Shared, now: u64, before: Option<Timeline>) {
        let here = self.observed(self.current_projection().as_ref());
        let timeline = shared.timeline;
        let sounding = matches!(
            here.state,
            TransportStatus::Playing | TransportStatus::Buffering | TransportStatus::Resolving
        );
        let Some(position) = timeline.current.and_then(|id| shared.index(id)) else {
            if before.is_some() && here.playing {
                self.own(Command::Pause);
            }
            return;
        };
        if !(before.is_some() || here.playing && sounding) {
            return;
        }
        let own_pause =
            before.is_some_and(|before| before.playing) && here.state == TransportStatus::Paused;
        let song = &shared.entries[position].song;
        // A station is live on every device: there is no place in it to keep.
        let live = song.station.is_some();
        let wanted = timeline.position(now);
        // This copy ended a moment before the room's song does: the player is already where
        // the room goes next.
        let next = match shared.modes.repeat {
            QueueRepeatMode::One => position,
            QueueRepeatMode::All if position + 1 == shared.entries.len() => 0,
            _ => position + 1,
        };
        let early = wanted + DRIFT_MILLIS >= song.duration_millis.max(0) as u64
            && here.current == Some(next)
            && (next != position || here.position_ms < DRIFT_MILLIS);
        if before.is_none() && early && !live {
            return;
        }
        if here.current != Some(position) {
            self.own(Command::Activate(position));
            if wanted > DRIFT_MILLIS && !live {
                self.own(Command::Seek(wanted));
            }
            if !timeline.playing || own_pause {
                self.own(Command::Pause);
            }
            return;
        }
        if here.position_ms.abs_diff(wanted) > DRIFT_MILLIS && !live {
            self.own(Command::Seek(wanted));
        }
        match before {
            Some(_) if !timeline.playing && here.playing => self.own(Command::Pause),
            // The room was resumed, or its queue was put anew under this song: everyone
            // plays again.
            Some(_) if timeline.playing && !here.playing && !own_pause => self.own(Command::Play),
            _ => {}
        }
    }

    /// Asks the room for what a play does: its songs become the room's queue and the room
    /// plays the one the play starts at; a play that adds puts them after the room's
    /// current song or at the end.
    pub(super) fn play_room(&self, request: &PlayRequest) -> bool {
        let Some(room) = self.room() else {
            return false;
        };
        let request = request.clone();
        let catalog = self.catalog.clone();
        let servers = self.servers();
        let this = self.this.clone();
        self.runtime.spawn(async move {
            let asked = async {
                let placement = request.placement;
                // A room that shuffles starts a play where a shuffled player would.
                let shuffled = room.read(|shared| shared.modes.shuffle);
                let page = request.prepare(&catalog, shuffled, random_u64()).await?;
                let replaces = matches!(placement, QueuePlacement::Replace { .. });
                // A room takes so many songs at once: a longer play starts at its song.
                let from = match page.entries.len() > crate::room::ADDED_AT_ONCE {
                    true if replaces => page.current_index,
                    _ => 0,
                };
                let keys = page.entries[from..]
                    .iter()
                    .take(crate::room::ADDED_AT_ONCE)
                    .map(|entry| entry.track_key)
                    .collect::<Vec<_>>();
                let songs = (catalog.room_songs(&keys, &servers).await).map_err(string_error)?;
                let Some(owner) = this.upgrade() else {
                    return Ok(());
                };
                // A track the Store no longer holds is not in the room: the play starts at
                // the song that stands where it was.
                let start = songs[..page.current_index - from]
                    .iter()
                    .filter(|song| song.is_some())
                    .count();
                let songs = owner.mine(songs.into_iter().flatten());
                room.ask(placed(&room, placement, songs, start));
                Ok::<_, String>(())
            };
            if let (Err(error), Some(owner)) = (asked.await, this.upgrade()) {
                owner.own(Command::OperationFailed(error));
            }
        });
        true
    }

    /// What the listener does to the queue or the playhead becomes a request to the room.
    /// A command that is this device's own business comes back.
    pub(super) fn send_room(&self, command: Command) -> Option<Command> {
        let Some(room) = self.room() else {
            return Some(command);
        };
        let here = self.observed(self.current_projection().as_ref());
        let (current, playing) =
            room.read(|shared| (shared.timeline.current, shared.timeline.playing));
        let id_at =
            |position: usize| room.read(|shared| shared.entries.get(position).map(|e| e.id));
        let ids = |positions: &[usize]| {
            room.read(|shared| {
                positions
                    .iter()
                    .filter_map(|position| shared.entries.get(*position).map(|e| e.id))
                    .collect::<Vec<_>>()
            })
        };
        // The one button plays or pauses by what this device does, as outside a room.
        let command = match command {
            Command::PlayPause if here.playing => Command::Pause,
            Command::PlayPause => Command::Play,
            command => command,
        };
        let ask = match command {
            // A device that paused for itself catches up with a room that plays.
            Command::Play if playing && !here.playing => {
                self.own(Command::Play);
                return None;
            }
            // Without control of playback a listener pauses only this device.
            Command::Play if !room.controls() => return None,
            Command::Pause | Command::Stop if !room.controls() => {
                self.own(Command::Pause);
                return None;
            }
            Command::Play => Some(Ask::Play),
            Command::Pause | Command::Stop => Some(Ask::Pause),
            // Without control, skipping is a vote.
            Command::Next => current.map(|from| Ask::Skip { from }),
            Command::Previous => current.map(|from| Ask::Back { from }),
            Command::Seek(millis) => current.map(|id| Ask::Seek { id, millis }),
            Command::Activate(position) => id_at(position).map(|id| Ask::Jump { id }),
            Command::ActivateOccurrence(id) => self
                .positions(&QueueSelection::Occurrences(vec![id]))
                .first()
                .and_then(|position| id_at(*position))
                .map(|id| Ask::Jump { id }),
            Command::Remove(position) => Some(Ask::Remove {
                ids: ids(&[position]),
            }),
            Command::RemoveMany(selection) => Some(Ask::Remove {
                ids: ids(&self.positions(&selection)),
            }),
            Command::Reorder { selection, target } => {
                let moving = self.positions(&selection);
                let target = self.target(target);
                Some(Ask::Move {
                    ids: ids(&moving),
                    after: room.read(|shared| after(shared, &target, &moving)),
                })
            }
            Command::MoveAfterCurrentSelection(selection) => Some(Ask::Move {
                ids: ids(&self.positions(&selection)),
                after: current,
            }),
            Command::Insert { input, target } => {
                let target = self.target(target);
                let catalog = self.catalog.clone();
                let this = self.this.clone();
                self.runtime.spawn(async move {
                    let Ok(queued) = catalog.queue_entries(input, None).await else {
                        return;
                    };
                    let keys = queued
                        .entries
                        .iter()
                        .map(|entry| entry.track_key)
                        .collect::<Vec<_>>();
                    let Some(owner) = this.upgrade() else {
                        return;
                    };
                    if let Ok(songs) = owner.room_gives(&keys).await {
                        room.ask(Ask::Add {
                            songs,
                            after: room.read(|shared| after(shared, &target, &[])),
                        });
                    }
                });
                return None;
            }
            Command::Clear { .. } => Some(Ask::Clear),
            Command::SetRepeat(mode) => Some(Ask::Repeat { mode }),
            Command::SetShuffle { enabled, seed } => Some(Ask::Shuffle { on: enabled, seed }),
            // The room's Auto DJ is turned on and off as the room's; the host's player takes
            // how early it fills the queue.
            Command::SetAutoDj {
                refill_threshold, ..
            } => {
                if room.hosting() {
                    self.own(Command::SetAutoDj {
                        enabled: room.read(|shared| shared.modes.auto_dj),
                        refill_threshold,
                    });
                }
                return None;
            }
            // Songs like the one the radio starts from, out of this library, played as any
            // play is.
            Command::Radio(request) => {
                let candidates = self.candidates(request.seed, 20, Default::default());
                let this = self.this.clone();
                self.runtime.spawn(async move {
                    let Some(owner) = this.upgrade() else {
                        return;
                    };
                    let songs = async { owner.room_gives(&candidates.await?).await };
                    match songs.await {
                        Ok(songs) => room.ask(placed(&room, request.placement, songs, 0)),
                        Err(error) => owner.own(Command::OperationFailed(error)),
                    }
                });
                return None;
            }
            Command::ApplyQueue(_) => {
                self.own(Command::OperationFailed(localization::tr(
                    "Not available while listening together",
                )));
                return None;
            }
            command => return Some(command),
        };
        if let Some(ask) = ask {
            room.ask(ask);
        }
        None
    }

    /// A target naming an occurrence of this player's queue, as a position.
    fn target(&self, target: QueueReorderTarget) -> QueueReorderTarget {
        let position = |id: u64| {
            self.positions(&QueueSelection::Occurrences(vec![id]))
                .first()
                .copied()
        };
        match target {
            QueueReorderTarget::BeforeOccurrence(id) => {
                position(id).map_or(QueueReorderTarget::End, QueueReorderTarget::Before)
            }
            QueueReorderTarget::AfterOccurrence(id) => {
                position(id).map_or(QueueReorderTarget::End, QueueReorderTarget::After)
            }
            target => target,
        }
    }
}
