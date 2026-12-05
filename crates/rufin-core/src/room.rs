//! Listening together. One member hosts a room: it owns the room's queue and timeline and
//! decides what the others ask of them. Every member, the host included, mirrors both into
//! its own player and plays its own copies; a room carries text, never audio.
mod avatars;
mod state;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use rufin_connect::{
    EndpointAddr, IrohRelay,
    room::{Link, Room},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::warn;

pub use avatars::{RoomAvatarSet, image as avatar_image, sets as avatar_sets};
pub(crate) use state::{
    ADDED_AT_ONCE, Ask, Change, ENTRIES, Entry, Modes, Shared, Timeline, clipped,
};
use state::{Handed, Host, MEMBERS, Rights, UNDO_MILLIS, VERSION};

use crate::{connect::ActionError, playback::PlaybackOwner, settings::SettingsOwner, string_error};

const NAME: usize = 40;
const SNAPSHOT: usize = 200;
const ANSWER: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_secs(5);
/// How long a member whose connection to the room ended looks for the way back.
const BACK: Duration = Duration::from_secs(60);
/// The most one chat message holds, and the lines a member keeps.
const MESSAGE: usize = 500;
const FEED: usize = 200;
/// How soon after a message the host takes the same member's next one.
const CHATTER: Duration = Duration::from_millis(400);
/// How long a kept room is looked for at its link before this device opens it itself.
const PROBE: Duration = Duration::from_secs(8);
/// How long the last host waits before the member it handed the room to hosts it.
const HANDING: Duration = Duration::from_millis(1500);

/// What the player needs of the room it follows: the room as this device holds it, and a
/// way to ask the room for something.
pub(crate) struct Session {
    shared: Mutex<Shared>,
    local: mpsc::UnboundedSender<Local>,
    /// This device hosts the room.
    hosting: AtomicBool,
    /// This listener controls playback: it hosts, or the host lets members.
    control: AtomicBool,
}

enum Local {
    Ask(Ask),
    Remove(String),
    /// The time to take back this listener's play, by its count, is over.
    Lapsed(u64),
    Control(bool),
    Answer {
        request: u64,
        allow: bool,
    },
    Say(String),
    NewInvite,
    Handover {
        member: String,
        leave: bool,
    },
    /// This device keeps the room's link, or stops keeping it.
    Keep(bool),
    /// This device opens the kept room when it starts, or does not.
    Start(bool),
    /// The listener picked another avatar, or none.
    Avatar(String),
}

/// What stands in a player's queue for a room's song its library has no copy of.
pub(crate) fn lacking_uri(song: &library::RoomSong) -> String {
    let named = format!(
        "{}\n{}\n{}\n{}",
        song.title, song.artist, song.album, song.duration_millis
    );
    format!("rufin-room:{}", blake3::hash(named.as_bytes()).to_hex())
}

impl Session {
    pub(crate) fn read<T>(&self, read: impl FnOnce(&Shared) -> T) -> T {
        read(&self.shared.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub(crate) fn ask(&self, ask: Ask) {
        let _ = self.local.send(Local::Ask(ask));
    }

    pub(crate) fn hosting(&self) -> bool {
        self.hosting.load(Ordering::Relaxed)
    }

    pub(crate) fn controls(&self) -> bool {
        self.control.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomMember {
    pub id: String,
    pub name: String,
    pub host: bool,
    #[serde(default)]
    pub you: bool,
    /// The member has no copy of the room's current song.
    pub sitting_out: bool,
    /// The avatar the member picked, `set/avatar`, or none.
    #[serde(default)]
    pub avatar: String,
}

/// Songs a member without control asked the host for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomRequest {
    pub id: u64,
    pub name: String,
    pub songs: u32,
    /// They play now in place of the queue, rather than join its end.
    pub now: bool,
    /// How many requests wait after this one.
    pub more: u32,
}

/// One line of the room's chat: a member's message, or what happened in the room.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomLine {
    pub serial: u64,
    pub name: String,
    pub text: String,
    pub you: bool,
    pub activity: bool,
    /// A message of a few emoji alone, shown large.
    pub large: bool,
    /// The sender's avatar, as it was when they said it.
    pub avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomView {
    pub name: String,
    pub hosting: bool,
    pub invite: String,
    pub members: Vec<RoomMember>,
    /// The room's songs, and how many of them this library has.
    pub songs: u32,
    pub have: u32,
    /// How many members have each song and the name of who added it, in the queue's order.
    pub counts: Vec<u32>,
    pub added_by: Vec<String>,
    pub added_by_avatar: Vec<String>,
    /// Where the room is reached, in words.
    pub reach: String,
    /// The listener just played something here, which Undo still takes back.
    pub undo: bool,
    /// The host lets members control playback.
    pub control: bool,
    /// The listener controls playback: it hosts, or the host lets members.
    pub can_control: bool,
    /// Votes to skip the current song, how many skip it and whether one is the listener's.
    pub votes: u32,
    pub votes_needed: u32,
    pub voted: bool,
    /// The request the host answers next.
    pub request: Option<RoomRequest>,
    pub feed: Vec<RoomLine>,
    /// This device keeps the room's link: the room opens at it again.
    pub kept: bool,
    /// This device opens the kept room whenever it starts.
    pub starts: bool,
    /// The room is reached on this network only, so its link cannot last.
    pub local_only: bool,
}

/// Something the room tells the listener once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomNotice {
    pub serial: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RoomStatus {
    pub room: Option<RoomView>,
    pub notice: Option<RoomNotice>,
    /// What the listener was called in the last room, to ask for it once, and the avatar it
    /// picked.
    pub your_name: String,
    pub your_avatar: String,
    /// Where a room this device creates is reached, in words.
    pub reach: String,
    /// This device is joining a room, which leaving gives up.
    pub joining: bool,
}

/// Where a room or a device on `relay` is reached, in words.
pub(crate) fn reach(relay: &IrohRelay) -> String {
    match relay {
        IrohRelay::Off => localization::tr("On this network only"),
        IrohRelay::Public => localization::tr("Through public relays"),
        IrohRelay::Custom { url } => localization::tr_with(
            "Through {relay}",
            &[("relay", relay.host().as_deref().unwrap_or(url))],
        ),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum RoomAction {
    Create {
        name: String,
    },
    Join {
        invite: String,
        name: String,
    },
    Leave,
    /// The host takes a member out of the room, which keeps it out.
    Remove {
        member: String,
    },
    Undo,
    /// The host lets members control playback, or takes it back.
    Control {
        on: bool,
    },
    /// The host answers a member's request.
    Answer {
        request: u64,
        allow: bool,
    },
    Say {
        text: String,
    },
    /// The host makes a new invite: the old one stops letting anyone in.
    NewInvite,
    /// The host makes a member the host, and leaves the room after.
    Handover {
        member: String,
        leave: bool,
    },
    /// The host keeps the room's link: creating a room on this device opens it at that link.
    Keep {
        on: bool,
    },
    /// The host opens the kept room whenever this device starts.
    Start {
        on: bool,
    },
    /// The listener's avatar in rooms, `set/avatar`, or none for its initials.
    Avatar {
        avatar: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Invite {
    v: u32,
    host: EndpointAddr,
    key: String,
    room: String,
    /// What a member's key for the room is drawn for: the room's own, through every host.
    id: String,
    /// What opens the room's relay, where it is locked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

/// The page an invite link opens. The invite stands after the `#`, which a browser keeps to
/// itself: the page hands it to the app and the site is told nothing of the room.
const INVITE_PAGE: &str = "https://rufin.app/room";

impl Invite {
    fn link(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!(
            "{INVITE_PAGE}#{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        )
    }

    /// Reads an invite as it was shared: its link, or what the page hands the app,
    /// `rufin://room/` and the invite.
    fn read(text: &str) -> Result<Self, String> {
        let invalid = || localization::tr("This is not a room invite");
        let data = text.trim().rsplit(['/', '#']).next().unwrap_or_default();
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(data)
            .map_err(|_| invalid())?;
        let invite: Self = serde_json::from_slice(&json).map_err(|_| invalid())?;
        if invite.v != VERSION {
            return Err(outdated());
        }
        Ok(invite)
    }
}

/// A new key for a room's host: the room's address follows from it.
fn random_secret() -> [u8; 32] {
    let mut secret = [0; 32];
    if getrandom::fill(&mut secret).is_err() {
        secret = blake3::derive_key("rufin 2026 room host key", random_key("host").as_bytes());
    }
    secret
}

fn encoded(secret: [u8; 32]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret)
}

fn decoded(secret: &str) -> Option<[u8; 32]> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(secret)
        .ok()?;
    bytes.try_into().ok()
}

/// What a room that does not answer at its link says.
fn closed(room: &str) -> String {
    localization::tr_with("{room} can't be reached right now", &[("room", room)])
}

fn outdated() -> String {
    localization::tr("This room uses another version of Rufin. Please update Rufin.")
}

/// A random text of 32 hex digits, for a room's id or key.
fn random_key(seed: &str) -> String {
    blake3::hash(format!("{seed}{}", crate::playback::random_u64()).as_bytes())
        .to_hex()
        .chars()
        .take(32)
        .collect()
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ToHost {
    Hello {
        version: u32,
        key: String,
        name: String,
        #[serde(default)]
        avatar: String,
    },
    Ping {
        sent: u64,
    },
    Has {
        has: Vec<u64>,
        lacks: Vec<u64>,
    },
    Ask {
        ask: Ask,
    },
    Say {
        text: String,
    },
    Avatar {
        avatar: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ToGuest {
    Welcome {
        you: String,
        room: String,
        now: u64,
    },
    Refused {
        reason: String,
    },
    Pong {
        sent: u64,
        now: u64,
    },
    Members {
        members: Vec<RoomMember>,
    },
    /// What changed in the room and who asked for it. A change of many songs comes in
    /// several of these, all but the last saying `more`.
    Changed {
        by: Option<String>,
        changes: Vec<Change>,
        #[serde(default)]
        more: bool,
        /// The room's clock as the change left.
        now: u64,
    },
    Counts {
        counts: Vec<u32>,
    },
    Closed,
    /// The host took the receiver out of the room.
    Removed,
    Rules {
        control: bool,
    },
    Votes {
        voters: Vec<String>,
        needed: u32,
    },
    Happened {
        happened: Happened,
    },
    Said {
        by: String,
        name: String,
        text: String,
    },
    /// The receiver hosts the room from here under the room's `secret`, and the last host
    /// leaves if `leave`.
    TakeOver {
        handed: Handed,
        key: String,
        banned: Vec<String>,
        secret: String,
        leave: bool,
    },
    /// The room is at `host` now, let in by `key`: a new invite.
    Moved {
        host: EndpointAddr,
        key: String,
    },
}

/// Something that happened in the room, for each member to read in its own words.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "h", rename_all = "snake_case")]
enum Happened {
    Asked {
        by: String,
        name: String,
        songs: u32,
        now: bool,
    },
    Answered {
        by: String,
        name: String,
        host: String,
        songs: u32,
        now: bool,
        allowed: bool,
    },
    Skipped,
    Removed {
        id: String,
        name: String,
        host: String,
    },
    Hosts {
        id: String,
        name: String,
        by: String,
        /// The member that handed the room over, and whether it left with that.
        from: String,
        left: bool,
    },
}

fn tell<T: Serialize>(send: &mpsc::Sender<Value>, message: &T) -> bool {
    serde_json::to_value(message).is_ok_and(|frame| send.try_send(frame).is_ok())
}

/// The room's changes as the frames that tell a member of them, so many songs in each.
fn changed(by: Option<String>, changes: Vec<Change>, now: u64) -> Vec<ToGuest> {
    let mut frames = vec![Vec::new()];
    let mut carried = 0;
    for change in changes {
        let Change::Added { entries, mut after } = change else {
            frames.last_mut().expect("a frame").push(change);
            continue;
        };
        for entries in entries.chunks(SNAPSHOT) {
            if carried + entries.len() > SNAPSHOT {
                frames.push(Vec::new());
                carried = 0;
            }
            carried += entries.len();
            let last = entries.last().map(|entry| entry.id);
            let entries = entries.to_vec();
            (frames.last_mut().expect("a frame")).push(Change::Added { entries, after });
            after = last;
        }
    }
    let last = frames.len() - 1;
    (frames.into_iter().enumerate())
        .map(|(index, changes)| ToGuest::Changed {
            by: by.clone().filter(|_| index == last),
            changes,
            more: index < last,
            now,
        })
        .collect()
}

fn named(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.chars().take(NAME).collect::<String>();
    if name.is_empty() {
        localization::tr("Listener")
    } else {
        name
    }
}

/// A chat message as the room carries it: trimmed and within what a message holds.
fn spoken(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(MESSAGE).collect())
}

/// Whether a message is one to three emoji and nothing else.
fn emoji_alone(text: &str) -> bool {
    let joins = |c: char| matches!(c as u32, 0x200D | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF);
    let emoji = |c: char| {
        matches!(c as u32,
            0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2190..=0x21FF
            | 0x2300..=0x23FF | 0x2900..=0x297F | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0xA9 | 0xAE)
    };
    let mut count = 0;
    let mut joined = false;
    let mut flag = false;
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        if joins(c) {
            joined = c as u32 == 0x200D;
            continue;
        }
        if !emoji(c) {
            return false;
        }
        // Two regional indicators are one flag.
        let indicator = (0x1F1E6..=0x1F1FF).contains(&(c as u32));
        if !(joined || indicator && flag) {
            count += 1;
        }
        flag = indicator && !flag;
        joined = false;
    }
    (1..=3).contains(&count)
}

/// What a member did, for the others to read.
fn told(name: &str, before: &Shared, shared: &Shared, changes: &[Change]) -> Option<String> {
    let say = |text: &str| Some(localization::tr_with(text, &[("name", name)]));
    let modes = shared.modes;
    if modes != before.modes {
        return say(if modes.shuffle != before.modes.shuffle {
            match modes.shuffle {
                true => "{name} turned shuffle on",
                false => "{name} turned shuffle off",
            }
        } else if modes.auto_dj != before.modes.auto_dj {
            match modes.auto_dj {
                true => "{name} turned Auto DJ on",
                false => "{name} turned Auto DJ off",
            }
        } else {
            match modes.repeat {
                library::QueueRepeatMode::Off => "{name} turned repeat off",
                library::QueueRepeatMode::All => "{name} turned repeat on",
                library::QueueRepeatMode::One => "{name} repeats this song",
            }
        });
    }
    let before = &before.timeline;
    let timeline = changes.iter().rev().find_map(|change| match change {
        Change::Timeline(timeline) => Some(*timeline),
        _ => None,
    });
    let added = changes.iter().find_map(|change| match change {
        Change::Added { entries, .. } => Some(entries),
        _ => None,
    });
    let title = |id: Option<u64>| {
        (id.and_then(|id| shared.index(id)))
            .map(|index| shared.entries[index].song.title.clone())
            .unwrap_or_default()
    };
    match (added, timeline) {
        (Some(_), Some(now)) => Some(localization::tr_with(
            "{name} played {title}",
            &[("name", name), ("title", &title(now.current))],
        )),
        (Some(entries), None) if entries.len() == 1 => Some(localization::tr_with(
            "{name} added {title}",
            &[("name", name), ("title", &entries[0].song.title)],
        )),
        (Some(entries), None) => Some(localization::tr_with(
            "{name} added {count} songs",
            &[("name", name), ("count", &entries.len().to_string())],
        )),
        (None, Some(now)) if now.current != before.current => Some(localization::tr_with(
            "{name} played {title}",
            &[("name", name), ("title", &title(now.current))],
        )),
        (None, Some(now)) if now.playing != before.playing => say(if now.playing {
            "{name} resumed"
        } else {
            "{name} paused"
        }),
        (None, None) if changes.contains(&Change::Cleared) => say("{name} cleared the queue"),
        (None, None) if changes.iter().any(|c| matches!(c, Change::Removed { .. })) => {
            say("{name} removed a song")
        }
        _ => None,
    }
}

struct Running {
    stop: CancellationToken,
    session: Arc<Session>,
    task: tokio::task::JoinHandle<()>,
}

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct RoomOwner {
    settings: SettingsOwner,
    playback: Arc<PlaybackOwner>,
    runtime: tokio::runtime::Handle,
    status: watch::Sender<RoomStatus>,
    running: Mutex<Option<Running>>,
    /// What gives up the join under way.
    joining: Mutex<Option<CancellationToken>>,
    /// Creating, joining and leaving run one at a time.
    actions: tokio::sync::Mutex<()>,
}

/// One member's part of a room, as its task holds it.
struct Part {
    owner: Arc<RoomOwner>,
    session: Arc<Session>,
    /// The room as this device's player mirrors it.
    mirror: Shared,
    name: String,
    /// What the listener is called here, and its avatar.
    me: String,
    avatar: String,
    invite: Invite,
    /// This device's key in the room.
    key: [u8; 32],
    /// The relay the room is reached through.
    relay: IrohRelay,
    hosting: bool,
    you: String,
    members: Vec<RoomMember>,
    counts: Vec<u32>,
    /// The songs this library has.
    mine: HashSet<u64>,
    started: Instant,
    /// The room's clock less this task's.
    ahead: i64,
    /// This listener's plays here, and the one that can still be taken back.
    plays: u64,
    undo: Option<u64>,
    control: bool,
    voters: Vec<String>,
    needed: u32,
    request: Option<RoomRequest>,
    feed: VecDeque<RoomLine>,
    lines: u64,
    /// Members the host took out, whose leaving the chat already tells.
    removed: HashSet<String>,
    /// Members coming back after the room moved, whose coming and going is no news.
    returning: HashSet<String>,
    /// The room's own key, which its host holds.
    secret: Option<[u8; 32]>,
    /// This device keeps the room's link, and opens it when it starts.
    kept: bool,
    starts: bool,
}

impl Part {
    fn now(&self) -> u64 {
        (self.here() as i64 + self.ahead).max(0) as u64
    }

    /// This task's own clock. It stands still while the device sleeps.
    fn here(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn avatar_of(&self, id: &str) -> String {
        (self.members.iter().find(|member| member.id == id))
            .map(|member| member.avatar.clone())
            .unwrap_or_default()
    }

    fn name_of(&self, id: &str) -> String {
        (self.members.iter().find(|member| member.id == id))
            .map(|member| member.name.clone())
            .unwrap_or_default()
    }

    fn show(&self) {
        let can_control = self.hosting || self.control;
        self.session.control.store(can_control, Ordering::Relaxed);
        self.session.hosting.store(self.hosting, Ordering::Relaxed);
        let view = RoomView {
            name: self.name.clone(),
            hosting: self.hosting,
            invite: self.invite.link(),
            members: self
                .members
                .iter()
                .map(|member| RoomMember {
                    you: member.id == self.you,
                    ..member.clone()
                })
                .collect(),
            songs: self.mirror.entries.len() as u32,
            have: (self.mirror.entries.iter())
                .filter(|entry| self.mine.contains(&entry.id))
                .count() as u32,
            counts: self.counts.clone(),
            added_by: (self.mirror.entries.iter())
                .map(|entry| self.name_of(&entry.by))
                .collect(),
            added_by_avatar: (self.mirror.entries.iter())
                .map(|entry| self.avatar_of(&entry.by))
                .collect(),
            reach: reach(&self.relay),
            undo: self.undo.is_some(),
            control: self.control,
            can_control,
            votes: self.voters.len() as u32,
            votes_needed: self.needed,
            voted: self.voters.contains(&self.you),
            request: self.request.clone().filter(|_| self.hosting),
            feed: self.feed.iter().cloned().collect(),
            kept: self.kept,
            starts: self.starts,
            local_only: self.relay == IrohRelay::Off,
        };
        self.owner.status.send_if_modified(|status| {
            let changed = status.room.as_ref() != Some(&view);
            status.room = Some(view);
            changed
        });
    }

    fn notice(&self, text: String) {
        self.owner.status.send_modify(|status| {
            status.notice = Some(RoomNotice {
                serial: status.notice.as_ref().map_or(0, |notice| notice.serial) + 1,
                text,
            });
        });
    }

    /// A line for the room's chat.
    fn line(&mut self, name: String, text: String, you: bool, avatar: String) {
        self.lines += 1;
        let activity = name.is_empty();
        let large = !activity && emoji_alone(&text);
        self.feed.push_back(RoomLine {
            serial: self.lines,
            name,
            text,
            you,
            activity,
            large,
            avatar,
        });
        while self.feed.len() > FEED {
            self.feed.pop_front();
        }
    }

    fn activity(&mut self, text: String) {
        self.line(String::new(), text, false, String::new());
    }

    fn said(&mut self, by: &str, name: String, text: String) {
        let you = by == self.you;
        let avatar = self.avatar_of(by);
        self.line(name, text, you, avatar);
    }

    /// Puts what happened in the chat, and tells the listener what is theirs.
    fn happened(&mut self, happened: &Happened) {
        let with = |text: &str, values: &[(&str, &str)]| localization::tr_with(text, values);
        let (line, notice) = match happened {
            Happened::Asked {
                by,
                name,
                songs,
                now,
            } => {
                let songs = songs.to_string();
                let line = match now {
                    true => with(
                        "{name} asked to play {count} songs",
                        &[("name", name), ("count", &songs)],
                    ),
                    false => with(
                        "{name} asked to add {count} songs",
                        &[("name", name), ("count", &songs)],
                    ),
                };
                let notice = (*by == self.you).then(|| localization::tr("Waiting for the host"));
                (line, notice)
            }
            Happened::Answered {
                by,
                name,
                host,
                songs,
                now,
                allowed,
            } => {
                let line = match allowed {
                    true => with(
                        "{host} allowed {name}'s songs",
                        &[("host", host), ("name", name)],
                    ),
                    false => with(
                        "{host} declined {name}'s songs",
                        &[("host", host), ("name", name)],
                    ),
                };
                let count = songs.to_string();
                let notice = (*by == self.you).then(|| match (allowed, now) {
                    (true, true) => with(
                        "{host} played your {count} songs",
                        &[("host", host), ("count", &count)],
                    ),
                    (true, false) => with(
                        "{host} added your {count} songs",
                        &[("host", host), ("count", &count)],
                    ),
                    (false, _) => with("{host} declined your songs", &[("host", host)]),
                });
                (line, notice)
            }
            Happened::Skipped => (localization::tr("Skipped by vote"), None),
            Happened::Removed { name, host, .. } => (
                with("{host} removed {name}", &[("host", host), ("name", name)]),
                None,
            ),
            Happened::Hosts {
                id,
                name,
                by,
                from,
                left,
            } => {
                let notice = (*id == self.you).then(|| localization::tr("You host the room now"));
                // Its leaving is told here.
                if *left {
                    self.removed.insert(from.clone());
                }
                (
                    with("{by} made {name} the host", &[("by", by), ("name", name)]),
                    notice,
                )
            }
        };
        self.activity(line);
        if let Happened::Hosts { by, left: true, .. } = happened {
            self.activity(localization::tr_with("{name} left", &[("name", by)]));
        }
        if let Some(notice) = notice {
            self.notice(notice);
        }
    }

    /// Takes the room's members, and puts who came and went in the chat.
    fn set_members(&mut self, members: Vec<RoomMember>) {
        let known = (self.members.iter())
            .map(|member| member.id.clone())
            .collect::<HashSet<_>>();
        let kept = (members.iter())
            .map(|member| member.id.clone())
            .collect::<HashSet<_>>();
        // A listener that just came, or came back, hears the room's members first.
        let settled = known.contains(&self.you);
        let came = (members.iter())
            .filter(|member| settled && member.id != self.you && !known.contains(&member.id))
            .filter(|member| !self.returning.remove(&member.id))
            .map(|member| member.name.clone())
            .collect::<Vec<_>>();
        let went = (self.members.iter())
            .filter(|member| member.id != self.you && !kept.contains(&member.id))
            .filter(|member| !self.removed.contains(&member.id))
            .filter(|member| !self.returning.contains(&member.id))
            .map(|member| member.name.clone())
            .collect::<Vec<_>>();
        self.members = members;
        for name in came {
            self.activity(localization::tr_with("{name} joined", &[("name", &name)]));
        }
        for name in went {
            self.activity(localization::tr_with("{name} left", &[("name", &name)]));
        }
    }

    /// The time to take back the play counted `play` is over.
    fn lapsed(&mut self, play: u64) {
        if self.undo == Some(play) {
            self.undo = None;
            self.show();
        }
    }

    /// Makes this device's player follow the room's changes. Answers the added songs this
    /// library has and the ones it lacks.
    async fn follow(&mut self, by: Option<&str>, changes: &[Change]) -> (Vec<u64>, Vec<u64>) {
        let was = Shared {
            entries: Vec::new(),
            ..self.mirror
        };
        let before = was.timeline;
        let (mut has, mut lacks) = (Vec::new(), Vec::new());
        let mut led = false;
        // A play replaces the room's queue: this player takes the new one in one step, as it
        // takes any play, so it never stands empty between the two.
        let replaced = match changes {
            [
                Change::Cleared,
                Change::Added {
                    entries,
                    after: None,
                },
                rest @ ..,
            ] if rest
                .iter()
                .all(|change| matches!(change, Change::Timeline(_))) =>
            {
                let start = (rest.iter().rev())
                    .find_map(|change| match change {
                        Change::Timeline(timeline) => timeline.current,
                        _ => None,
                    })
                    .and_then(|id| entries.iter().position(|entry| entry.id == id))
                    .unwrap_or_default();
                Some(self.owner.playback.room_replaced(entries, start).await)
            }
            _ => None,
        };
        if let Some(Err(error)) = &replaced {
            warn!(%error, "could not follow the room's queue");
        }
        for change in changes {
            let followed = match &replaced {
                Some(_) => Ok((Vec::new(), Vec::new())),
                None => self.owner.playback.room_changed(&self.mirror, change).await,
            };
            match followed {
                Ok((found, missing)) => {
                    has.extend(found);
                    lacks.extend(missing);
                }
                Err(error) => warn!(%error, "could not follow the room's queue"),
            }
            self.mirror.apply(change);
            (self
                .session
                .shared
                .lock()
                .unwrap_or_else(|p| p.into_inner()))
            .apply(change);
            led |= matches!(change, Change::Timeline(_));
        }
        if let Some(Ok((found, missing))) = replaced {
            has.extend(found);
            lacks.extend(missing);
        }
        self.mine.extend(&has);
        self.mine.retain(|id| self.mirror.index(*id).is_some());
        if led {
            (self.owner.playback).follow_room(&self.mirror, self.now(), Some(before));
        }
        // This listener's own play can be taken back for a while, until the room changes
        // again.
        let played = by == Some(self.you.as_str()) && led && changes.contains(&Change::Cleared);
        self.undo = played.then(|| {
            self.plays += 1;
            let (play, local) = (self.plays, self.session.local.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(UNDO_MILLIS - 1000)).await;
                let _ = local.send(Local::Lapsed(play));
            });
            play
        });
        let what = by
            .filter(|by| *by != self.you)
            .and_then(|by| told(&self.name_of(by), &was, &self.mirror, changes));
        if let Some(text) = &what {
            self.activity(text.clone());
        }
        let mut said = what;
        // The room came to a song this library has no copy of.
        let current = self.mirror.timeline.current;
        let lacked = current.is_some_and(|id| !self.mine.contains(&id));
        if current != before.current && lacked {
            let sits_out = localization::tr("Not in your library. Sitting this one out.");
            said = Some(match said {
                Some(text) => format!("{text} · {sits_out}"),
                None => sits_out,
            });
        }
        if let Some(text) = said {
            self.notice(text);
        }
        self.show();
        (has, lacks)
    }
}

impl RoomOwner {
    pub(crate) fn new(
        settings: SettingsOwner,
        playback: Arc<PlaybackOwner>,
        runtime: tokio::runtime::Handle,
    ) -> Arc<Self> {
        let status = RoomStatus {
            your_name: settings.file().load().room_name.clone(),
            your_avatar: settings.file().load().room_avatar.clone(),
            reach: reach(&settings.iroh_relay()),
            ..RoomStatus::default()
        };
        let owner = Arc::new(Self {
            settings,
            playback,
            runtime,
            status: watch::channel(status).0,
            running: Mutex::new(None),
            joining: Mutex::new(None),
            actions: tokio::sync::Mutex::new(()),
        });
        crate::settings::follow(
            &owner.runtime,
            owner.settings.file(),
            Arc::downgrade(&owner),
            |owner, previous, current| {
                if previous.iroh_relay != current.iroh_relay {
                    let reach = reach(&owner.settings.iroh_relay());
                    owner.status.send_modify(|status| status.reach = reach);
                }
                std::future::ready(())
            },
        );
        let reopening = Arc::clone(&owner);
        owner.runtime.spawn(async move {
            let _action = reopening.actions.lock().await;
            let stored = reopening.settings.file().load();
            if let Some(kept) = stored.kept_room.clone().filter(|kept| kept.start) {
                let me = named(&stored.room_name);
                if let Err(error) = reopening.reopen(kept, me, 10).await {
                    warn!(%error, "could not open the kept room");
                }
            }
        });
        owner
    }

    /// This device's key in the room `id`: the same each time it comes to that room, and
    /// nothing another room can tell apart from any other key.
    fn key(&self, id: &str) -> Result<[u8; 32], String> {
        let mut identity = self.settings.file().load().room_identity.clone();
        if identity.is_empty() {
            identity = crate::settings::random_identity("")?;
            let kept = identity.clone();
            self.settings.file().update(|stored| {
                stored.room_identity = kept;
                Ok(())
            })?;
        }
        Ok(blake3::derive_key(
            "rufin 2026 room member key",
            format!("{identity}\n{id}").as_bytes(),
        ))
    }

    /// The room this device listens in.
    fn listening(&self) -> Option<Arc<Session>> {
        (self
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref())
        .map(|running| Arc::clone(&running.session))
    }

    pub fn subscribe(&self) -> watch::Receiver<RoomStatus> {
        self.status.subscribe()
    }

    #[allow(clippy::too_many_arguments)]
    fn part(
        self: &Arc<Self>,
        session: &Arc<Session>,
        name: String,
        me: String,
        invite: Invite,
        key: [u8; 32],
        relay: IrohRelay,
        you: String,
        hosting: bool,
    ) -> Part {
        Part {
            owner: Arc::clone(self),
            session: Arc::clone(session),
            mirror: Shared::default(),
            name,
            me,
            avatar: self.settings.file().load().room_avatar.clone(),
            invite,
            key,
            relay,
            hosting,
            you,
            members: Vec::new(),
            counts: Vec::new(),
            mine: HashSet::new(),
            started: Instant::now(),
            ahead: 0,
            plays: 0,
            undo: None,
            control: false,
            voters: Vec::new(),
            needed: 1,
            request: None,
            feed: VecDeque::new(),
            lines: 0,
            removed: HashSet::new(),
            returning: HashSet::new(),
            secret: None,
            kept: false,
            starts: false,
        }
    }

    fn session(hosting: bool) -> (Arc<Session>, mpsc::UnboundedReceiver<Local>) {
        let (local, asked) = mpsc::unbounded_channel();
        let session = Arc::new(Session {
            shared: Mutex::new(Shared::default()),
            local,
            hosting: AtomicBool::new(hosting),
            control: AtomicBool::new(hosting),
        });
        (session, asked)
    }

    fn run(self: &Arc<Self>, session: Arc<Session>, stop: CancellationToken, role: Role) {
        let owner = Arc::clone(self);
        let task = self.runtime.spawn(async move {
            lead(role).await;
            owner.playback.leave_room().await;
            owner
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            owner.status.send_modify(|status| status.room = None);
        });
        *self.running.lock().unwrap_or_else(|p| p.into_inner()) = Some(Running {
            stop,
            session,
            task,
        });
    }

    async fn create(self: &Arc<Self>, name: String) -> Result<(), String> {
        let me = named(&name);
        if let Some(kept) = self.settings.file().load().kept_room.clone() {
            return self.reopen(kept, me, 1).await;
        }
        let relay = self.settings.iroh_relay();
        let id = random_key("room");
        let secret = random_secret();
        let (room, joined) = Room::host(&relay, secret, None)
            .await
            .map_err(string_error)?;
        let invite = Invite {
            v: VERSION,
            host: room.address().await,
            key: random_key(&id),
            room: localization::tr_with("{name}'s room", &[("name", &me)]),
            id,
            token: relay.token(),
        };
        let opening = Opening {
            room,
            joined,
            invite,
            secret,
            relay,
            me,
            banned: HashSet::new(),
            control: false,
            kept: false,
            starts: false,
        };
        self.open(opening).await
    }

    /// Hosts a room this device opens: the room starts as this player's queue.
    async fn open(self: &Arc<Self>, opening: Opening) -> Result<(), String> {
        let Opening {
            room,
            joined,
            invite,
            secret,
            relay,
            me,
            banned,
            control,
            kept,
            starts,
        } = opening;
        let member = self.key(&invite.id)?;
        let you = rufin_connect::room::endpoint_id(member);
        let key = invite.key.clone();
        let (session, asked) = Self::session(true);
        let (songs, current, millis, playing) =
            self.playback.host_room(Arc::clone(&session)).await?;
        let title = invite.room.clone();
        let mut part = self.part(
            &session,
            title,
            me.clone(),
            invite,
            member,
            relay,
            you.clone(),
            true,
        );
        part.secret = Some(secret);
        part.kept = kept;
        part.starts = starts;
        part.members = vec![RoomMember {
            id: you.clone(),
            name: me,
            host: true,
            you: true,
            sitting_out: false,
            avatar: part.avatar.clone(),
        }];
        // The host's player already holds its queue: the room starts as that queue.
        let mut state = Host::default();
        state.control = control;
        part.control = control;
        let mut after = None;
        for songs in songs.chunks(SNAPSHOT) {
            let added = Ask::Add {
                songs: songs.to_vec(),
                after,
            };
            for change in state.decide(&you, Rights::Host, added, 0) {
                if let Change::Added { entries, .. } = &change {
                    after = entries.last().map(|entry| entry.id);
                    let ids = entries.iter().map(|entry| entry.id).collect::<Vec<_>>();
                    state.has(&you, &ids, &[]);
                    part.mine.extend(ids);
                }
                part.mirror.apply(&change);
            }
        }
        state.shared.timeline = Timeline {
            current: current.and_then(|index| state.shared.entries.get(index).map(|e| e.id)),
            millis,
            at: 0,
            playing,
        };
        part.mirror.timeline = state.shared.timeline;
        *session.shared.lock().unwrap_or_else(|p| p.into_inner()) = part.mirror.clone();
        part.counts = state.counts();
        (part.voters, part.needed) = state.votes();
        part.show();
        let stop = CancellationToken::new();
        let role = Role::Host(Box::new(Hosting {
            part,
            state,
            room,
            joined,
            asked,
            key,
            banned,
            stop: stop.clone(),
        }));
        self.run(session, stop, role);
        Ok(())
    }

    /// Opens the room this device keeps at its link, as `me`: where the member it was handed
    /// to hosts it now, this device follows it there. Hosting is tried `tries` times, as
    /// playback may still be starting.
    async fn reopen(
        self: &Arc<Self>,
        kept: crate::settings::KeptRoom,
        me: String,
        tries: usize,
    ) -> Result<(), String> {
        let (Ok(invite), Some(secret)) = (Invite::read(&kept.invite), decoded(&kept.key)) else {
            return Err(localization::tr("This is not a room invite"));
        };
        if kept.handed {
            let followed = tokio::time::timeout(PROBE, self.follow(invite.clone(), me.clone()));
            if matches!(followed.await, Ok(Ok(()))) {
                return Ok(());
            }
        }
        let relay = rufin_connect::room::reached_through(&invite.host, invite.token.as_deref());
        let mut tried = 0;
        loop {
            let opened = async {
                let (room, joined) =
                    (Room::host(&relay, secret, Some(&invite.host)).await).map_err(string_error)?;
                let opening = Opening {
                    room,
                    joined,
                    invite: invite.clone(),
                    secret,
                    relay: relay.clone(),
                    me: me.clone(),
                    banned: kept.banned.iter().cloned().collect(),
                    control: kept.control,
                    kept: true,
                    starts: kept.start,
                };
                self.open(opening).await
            };
            tried += 1;
            match opened.await {
                Ok(()) => {
                    // Hosted here again, the link is this device's own.
                    if kept.handed {
                        let saved = self.settings.file().update(|stored| {
                            if let Some(kept) = &mut stored.kept_room {
                                kept.handed = false;
                            }
                            Ok(())
                        });
                        if let Err(error) = saved {
                            warn!(%error, "could not take the room back");
                        }
                    }
                    return Ok(());
                }
                Err(error) if tried >= tries => return Err(error),
                Err(error) => warn!(%error, "could not open the kept room yet"),
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }

    /// Joins the room of an invite, unless leaving gives the join up first: a room that
    /// does not answer is waited for a while.
    async fn join(self: &Arc<Self>, invite: String, name: String) -> Result<(), String> {
        let given_up = CancellationToken::new();
        let waits = |token| {
            *self.joining.lock().unwrap_or_else(|p| p.into_inner()) = token;
            let joining = self
                .joining
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some();
            self.status.send_modify(|status| status.joining = joining);
        };
        waits(Some(given_up.clone()));
        let joined = tokio::select! {
            _ = given_up.cancelled() => Ok(()),
            joined = self.joined(invite, name) => joined,
        };
        waits(None);
        joined
    }

    async fn joined(self: &Arc<Self>, invite: String, name: String) -> Result<(), String> {
        self.follow(Invite::read(&invite)?, named(&name)).await
    }

    /// Follows the room of `read` as a member called `me`.
    async fn follow(self: &Arc<Self>, read: Invite, me: String) -> Result<(), String> {
        let secret = self.key(&read.id)?;
        let (room, mut link) = (Room::join(read.host.clone(), read.token.clone(), secret).await)
            .map_err(|_| closed(&read.room))?;
        let avatar = self.settings.file().load().room_avatar.clone();
        let (you, now) = greet(&mut link, &read.key, &me, &avatar)
            .await
            .map_err(|refused| refused.unwrap_or_else(|| closed(&read.room)))?;
        let (session, asked) = Self::session(false);
        self.playback.join_room(Arc::clone(&session));
        let relay = room.relay().clone();
        let title = read.room.clone();
        let mut part = self.part(&session, title, me, read, secret, relay, you, false);
        part.ahead = now as i64;
        part.show();
        let stop = CancellationToken::new();
        let role = Role::Guest(Box::new(Guesting {
            part,
            room,
            link,
            asked,
            stop: stop.clone(),
            returned: false,
        }));
        self.run(session, stop, role);
        Ok(())
    }

    async fn leave(&self) {
        let running = self
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(running) = running {
            running.stop.cancel();
            let _ = running.task.await;
        }
    }

    /// Keeps the name the listener gave, so the next room does not ask.
    fn called(&self, name: &str) -> Result<(), String> {
        let name = named(name);
        self.settings.file().update(|stored| {
            stored.room_name = name.clone();
            Ok(())
        })?;
        self.status.send_modify(|status| status.your_name = name);
        Ok(())
    }

    async fn act(self: &Arc<Self>, action: RoomAction) -> Result<(), String> {
        let session = self.listening();
        let local = |local: Local| {
            if let Some(session) = &session {
                let _ = session.local.send(local);
            }
        };
        match action {
            RoomAction::Create { .. } | RoomAction::Join { .. } if session.is_some() => {
                Err(localization::tr("Leave this room first"))
            }
            RoomAction::Create { .. } | RoomAction::Join { .. } if self.playback.casting() => {
                Err(localization::tr("Stop casting to listen together"))
            }
            RoomAction::Create { name } => {
                self.called(&name)?;
                self.create(name).await
            }
            RoomAction::Join { invite, name } => {
                self.called(&name)?;
                self.join(invite, name).await
            }
            RoomAction::Leave => Ok(self.leave().await),
            RoomAction::Remove { member } => Ok(local(Local::Remove(member))),
            RoomAction::Undo => Ok(local(Local::Ask(Ask::Undo))),
            RoomAction::Control { on } => Ok(local(Local::Control(on))),
            RoomAction::Answer { request, allow } => Ok(local(Local::Answer { request, allow })),
            RoomAction::Say { text } => Ok(if let Some(text) = spoken(&text) {
                local(Local::Say(text));
            }),
            RoomAction::NewInvite => Ok(local(Local::NewInvite)),
            RoomAction::Handover { member, leave } => Ok(local(Local::Handover { member, leave })),
            RoomAction::Keep { on } => Ok(local(Local::Keep(on))),
            RoomAction::Start { on } => Ok(local(Local::Start(on))),
            RoomAction::Avatar { avatar } => {
                if !(avatar.is_empty() || avatars::named(&avatar)) {
                    return Err(localization::tr("This is not one of Rufin's avatars"));
                }
                let kept = avatar.clone();
                self.settings.file().update(|stored| {
                    stored.room_avatar = kept;
                    Ok(())
                })?;
                self.status
                    .send_modify(|status| status.your_avatar = avatar.clone());
                Ok(local(Local::Avatar(avatar)))
            }
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl RoomOwner {
    pub fn status(&self) -> RoomStatus {
        self.status.borrow().clone()
    }

    /// Rufin's avatar sets, for the listener to pick from.
    pub fn avatars(&self) -> Vec<RoomAvatarSet> {
        avatars::sets().to_vec()
    }

    /// An avatar as a PNG or JPEG `size` pixels square; nothing for one this Rufin does not have, which
    /// shows the listener's initials instead.
    pub fn avatar_image(&self, avatar: String, size: u32) -> Vec<u8> {
        avatars::image(&avatar, size).unwrap_or_default()
    }

    /// The name of the room an invite leads to, for the question an opened link asks.
    /// Nothing for text that is no invite.
    pub fn invite_room(&self, invite: String) -> String {
        Invite::read(&invite).map_or_else(|_| String::new(), |invite| invite.room)
    }

    pub async fn execute(self: &Arc<Self>, action: RoomAction) -> Result<RoomStatus, ActionError> {
        // Leaving gives up a join that is still under way.
        if matches!(action, RoomAction::Leave)
            && let Some(joining) = self
                .joining
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
        {
            joining.cancel();
        }
        let owner = Arc::clone(self);
        self.runtime
            .spawn(async move {
                let _action = owner.actions.lock().await;
                owner.act(action).await.map_err(ActionError::Failed)?;
                Ok(owner.status())
            })
            .await
            .map_err(|error| ActionError::Failed(error.to_string()))?
    }

    pub fn changes(&self) -> Arc<RoomSubscription> {
        let mut changes = self.subscribe();
        changes.mark_changed();
        Arc::new(RoomSubscription {
            changes: tokio::sync::Mutex::new(changes),
        })
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct RoomSubscription {
    changes: tokio::sync::Mutex<watch::Receiver<RoomStatus>>,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl RoomSubscription {
    pub async fn next(&self) -> Result<RoomStatus, ActionError> {
        let mut changes = self.changes.lock().await;
        changes
            .changed()
            .await
            .map_err(|failure| ActionError::Failed(failure.to_string()))?;
        Ok(changes.borrow_and_update().clone())
    }
}

fn unreachable() -> String {
    localization::tr("The room is unreachable")
}

/// Says hello to the room's host over a new connection. Answers who this member is there
/// and the room's clock; the host's reason where it refuses, and nothing where it does not
/// answer.
async fn greet(
    link: &mut Link,
    key: &str,
    name: &str,
    avatar: &str,
) -> Result<(String, u64), Option<String>> {
    let hello = ToHost::Hello {
        version: VERSION,
        key: key.to_owned(),
        name: name.to_owned(),
        avatar: avatar.to_owned(),
    };
    if !tell(&link.send, &hello) {
        return Err(None);
    }
    let answer = tokio::time::timeout(ANSWER, link.frames.recv())
        .await
        .ok()
        .flatten()
        .and_then(|frame| serde_json::from_value(frame).ok());
    match answer {
        Some(ToGuest::Welcome { you, now, .. }) => Ok((you, now)),
        Some(ToGuest::Refused { reason }) => Err(Some(reason)),
        _ => Err(None),
    }
}

/// Finds the way back into a room whose connection ended, as the member this device was
/// there, for as long as `BACK` lasts. A host that refuses ends the search.
async fn back(
    room: &Room,
    invite: &Invite,
    name: &str,
    avatar: &str,
) -> Result<(Link, u64), String> {
    let until = tokio::time::Instant::now() + BACK;
    loop {
        let tried = async {
            let mut link = (room.reach_host(invite.host.clone()).await).map_err(|_| None)?;
            let (_, now) = greet(&mut link, &invite.key, name, avatar).await?;
            Ok((link, now))
        };
        match tokio::time::timeout_at(until, tried).await {
            Ok(Ok(back)) => return Ok(back),
            Ok(Err(Some(refused))) => return Err(refused),
            Ok(Err(None)) => {}
            Err(_) => return Err(unreachable()),
        }
        // A network that is away fails at once.
        if tokio::time::timeout_at(until, tokio::time::sleep(Duration::from_secs(2)))
            .await
            .is_err()
        {
            return Err(unreachable());
        }
    }
}

enum Heard {
    Joined {
        id: String,
        /// Which of the member's connections this is: a member that comes back has a newer.
        link: u64,
        version: u32,
        key: String,
        name: String,
        avatar: String,
        send: mpsc::Sender<Value>,
    },
    Said {
        id: String,
        link: u64,
        said: ToHost,
    },
    Left {
        id: String,
        link: u64,
    },
}

/// Hears one connection: a member says hello first, then whatever it asks. `end` closes the
/// connection, after what the host said last had the time to leave.
async fn hear(mut link: Link, serial: u64, heard: mpsc::Sender<Heard>, end: CancellationToken) {
    let hello = tokio::time::timeout(ANSWER, link.frames.recv())
        .await
        .ok()
        .flatten()
        .and_then(|frame| serde_json::from_value(frame).ok());
    let Some(ToHost::Hello {
        version,
        key,
        name,
        avatar,
    }) = hello
    else {
        return;
    };
    let id = link.peer.clone();
    let joined = Heard::Joined {
        id: id.clone(),
        link: serial,
        version,
        key,
        name: named(&name),
        avatar: Some(avatar)
            .filter(|avatar| avatars::named(avatar))
            .unwrap_or_default(),
        send: link.send.clone(),
    };
    if heard.send(joined).await.is_err() {
        return;
    }
    loop {
        let frame = tokio::select! {
            _ = end.cancelled() => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                return;
            }
            frame = link.frames.recv() => frame,
        };
        let Some(frame) = frame else { break };
        if let Ok(said) = serde_json::from_value(frame) {
            let said = Heard::Said {
                id: id.clone(),
                link: serial,
                said,
            };
            if heard.send(said).await.is_err() {
                return;
            }
        }
    }
    let _ = heard.send(Heard::Left { id, link: serial }).await;
}

/// A member's turn at hosting or following the room, until it leaves.
enum Role {
    Host(Box<Hosting>),
    Guest(Box<Guesting>),
}

/// What a room this device hosts opens with.
struct Opening {
    room: Room,
    joined: mpsc::Receiver<Link>,
    invite: Invite,
    secret: [u8; 32],
    relay: IrohRelay,
    me: String,
    banned: HashSet<String>,
    control: bool,
    kept: bool,
    starts: bool,
}

/// Saves the room this device keeps as it stands now, or forgets it.
fn keep(part: &Part, banned: &HashSet<String>, control: bool) {
    let kept = (part.secret)
        .filter(|_| part.kept && part.hosting)
        .map(|secret| crate::settings::KeptRoom {
            invite: part.invite.link(),
            key: encoded(secret),
            banned: banned.iter().cloned().collect(),
            control,
            start: part.starts,
            handed: false,
        });
    if !part.kept || kept.is_some() {
        let saved = part.owner.settings.file().update(|stored| {
            stored.kept_room = kept;
            Ok(())
        });
        if let Err(error) = saved {
            warn!(%error, "could not keep the room");
        }
    }
}

struct Hosting {
    part: Part,
    state: Host,
    room: Room,
    joined: mpsc::Receiver<Link>,
    asked: mpsc::UnboundedReceiver<Local>,
    /// What lets a member in.
    key: String,
    /// The members the host took out.
    banned: HashSet<String>,
    stop: CancellationToken,
}

struct Guesting {
    part: Part,
    room: Room,
    link: Link,
    asked: mpsc::UnboundedReceiver<Local>,
    stop: CancellationToken,
    /// The listener held the room before this connection: the host tells it whole again.
    returned: bool,
}

/// Plays a member's part, through each handover, until the room ends for it.
async fn lead(mut role: Role) {
    loop {
        role = match role {
            Role::Host(hosting) => match host_room(*hosting).await {
                Some(role) => role,
                None => return,
            },
            Role::Guest(guesting) => match guest_room(*guesting).await {
                Some(role) => role,
                None => return,
            },
        };
    }
}

/// Songs a member without control asked for, until the host answers.
struct Request {
    id: u64,
    by: String,
    name: String,
    ask: Ask,
    songs: usize,
    now: bool,
}

/// The host's room: it decides what members ask, tells every member what changed and moves
/// the room on when a song ends. It hands the room to another member when asked.
async fn host_room(hosting: Hosting) -> Option<Role> {
    let Hosting {
        mut part,
        mut state,
        mut room,
        mut joined,
        mut asked,
        mut key,
        mut banned,
        stop,
    } = hosting;
    let (hearing, mut heard) = mpsc::channel(64);
    let mut guests = Vec::<(String, mpsc::Sender<Value>)>::new();
    // The connections heard so far, the one each member speaks over, and what ends each.
    let mut heard_links = 0;
    let mut links = HashMap::<String, u64>::new();
    let mut ends = HashMap::<u64, CancellationToken>::new();
    let mut requests = VecDeque::<Request>::new();
    let mut requested = 0;
    let mut spoke = HashMap::<String, Instant>::new();
    let mut told_control = state.control;
    let mut told_votes = state.votes();
    let mut tick = tokio::time::interval(TICK);
    let ended = loop {
        let due = state
            .due()
            .map(|due| tokio::time::sleep(Duration::from_millis(due.saturating_sub(part.now()))));
        let mut happened = None;
        let mut message = None;
        let (by, changes) = tokio::select! {
            _ = stop.cancelled() => break None,
            Some(link) = joined.recv() => {
                heard_links += 1;
                let end = CancellationToken::new();
                ends.insert(heard_links, end.clone());
                tokio::spawn(hear(link, heard_links, hearing.clone(), end));
                continue;
            }
            Some(heard) = heard.recv() => match heard {
                Heard::Joined { id, link, version, key: given, name, avatar, send } => {
                    // A member whose connection ended comes back as who it was.
                    let known = guests.iter().position(|(guest, _)| *guest == id);
                    let refused = if version != VERSION {
                        Some(outdated())
                    } else if id == part.you {
                        // A copy of this device's profile, under its key.
                        Some(localization::tr("This room is open on this device already"))
                    } else if banned.contains(&id) {
                        Some(localization::tr("You were removed from this room"))
                    } else if given != key {
                        Some(localization::tr("This invite is no longer valid"))
                    } else if known.is_none() && guests.len() + 1 >= MEMBERS {
                        Some(localization::tr("The room is full"))
                    } else {
                        None
                    };
                    if let Some(reason) = refused {
                        tell(&send, &ToGuest::Refused { reason });
                        if let Some(end) = ends.remove(&link) {
                            end.cancel();
                        }
                        continue;
                    }
                    let welcome = ToGuest::Welcome {
                        you: id.clone(),
                        room: part.name.clone(),
                        now: part.now(),
                    };
                    let mut sent = tell(&send, &welcome);
                    let room = vec![
                        Change::Added { entries: state.shared.entries.clone(), after: None },
                        Change::Modes(state.shared.modes),
                        Change::Timeline(state.shared.timeline),
                    ];
                    for frame in changed(None, room, part.now()) {
                        sent &= tell(&send, &frame);
                    }
                    // Who can play each song, as the room stands: later only changes are told.
                    sent &= tell(&send, &ToGuest::Counts { counts: part.counts.clone() });
                    sent &= tell(&send, &ToGuest::Rules { control: state.control });
                    let (voters, needed) = told_votes.clone();
                    sent &= tell(&send, &ToGuest::Votes { voters, needed });
                    if sent {
                        // The connection it came back over replaces the one before.
                        if let Some(before) = links.insert(id.clone(), link)
                            && let Some(end) = ends.remove(&before)
                        {
                            end.cancel();
                        }
                        match known {
                            Some(known) => guests[known].1 = send,
                            None => {
                                let member = RoomMember { id: id.clone(), name, avatar, ..Default::default() };
                                let mut members = part.members.clone();
                                members.push(member);
                                part.set_members(members);
                                guests.push((id, send));
                            }
                        }
                    }
                    (None, Vec::new())
                }
                // A connection another took the place of, or a member the host took out.
                Heard::Said { id, link, .. } if links.get(&id) != Some(&link) => continue,
                Heard::Said { id, said, .. } => match said {
                    ToHost::Ping { sent } => {
                        if let Some((_, send)) = guests.iter().find(|(guest, _)| *guest == id) {
                            tell(send, &ToGuest::Pong { sent, now: part.now() });
                        }
                        continue;
                    }
                    ToHost::Has { has, lacks } => {
                        state.has(&id, &has, &lacks);
                        (None, Vec::new())
                    }
                    ToHost::Ask { ask } => {
                        let rights = if state.control { Rights::Control } else { Rights::Member };
                        match ask.asks_host().filter(|_| rights == Rights::Member) {
                            // One request waits for each member.
                            Some(_) if requests.iter().any(|request| request.by == id) => continue,
                            Some((songs, now)) => {
                                requested += 1;
                                let name = part.name_of(&id);
                                happened = Some(Happened::Asked {
                                    by: id.clone(),
                                    name: name.clone(),
                                    songs: songs as u32,
                                    now,
                                });
                                requests.push_back(Request { id: requested, by: id, name, ask, songs, now });
                                (None, Vec::new())
                            }
                            None => {
                                // A play taken back says nothing more.
                                let by = (!matches!(ask, Ask::Undo)).then(|| id.clone());
                                (by, state.decide(&id, rights, ask, part.now()))
                            }
                        }
                    }
                    ToHost::Say { text } => {
                        let calm = (spoke.get(&id)).is_none_or(|last| last.elapsed() >= CHATTER);
                        match spoken(&text).filter(|_| calm) {
                            Some(text) => {
                                spoke.insert(id.clone(), Instant::now());
                                message = Some((id.clone(), part.name_of(&id), text));
                                (None, Vec::new())
                            }
                            None => continue,
                        }
                    }
                    ToHost::Avatar { avatar } => {
                        if !(avatar.is_empty() || avatars::named(&avatar)) {
                            continue;
                        }
                        for member in part.members.iter_mut().filter(|member| member.id == id) {
                            member.avatar = avatar.clone();
                        }
                        (None, Vec::new())
                    }
                    ToHost::Hello { .. } => continue,
                },
                Heard::Left { id, link } => {
                    ends.remove(&link);
                    // The member came back over a newer connection.
                    if links.get(&id) != Some(&link) {
                        continue;
                    }
                    links.remove(&id);
                    guests.retain(|(guest, _)| *guest != id);
                    let members = (part.members.iter())
                        .filter(|member| member.id != id)
                        .cloned()
                        .collect();
                    part.set_members(members);
                    state.left(&id);
                    requests.retain(|request| request.by != id);
                    (None, Vec::new())
                }
            },
            Some(local) = asked.recv() => match local {
                Local::Ask(ask) => {
                    let by = (!matches!(ask, Ask::Undo)).then(|| part.you.clone());
                    (by, state.decide(&part.you, Rights::Host, ask, part.now()))
                }
                Local::Remove(member) if member != part.you => {
                    banned.insert(member.clone());
                    keep(&part, &banned, state.control);
                    guests.retain(|(guest, send)| {
                        let stays = *guest != member;
                        if !stays {
                            tell(send, &ToGuest::Removed);
                        }
                        stays
                    });
                    if let Some(link) = links.remove(&member)
                        && let Some(end) = ends.remove(&link)
                    {
                        end.cancel();
                    }
                    let name = part.name_of(&member);
                    part.removed.insert(member.clone());
                    let members = (part.members.iter())
                        .filter(|member_| member_.id != member)
                        .cloned()
                        .collect();
                    part.set_members(members);
                    state.left(&member);
                    requests.retain(|request| request.by != member);
                    let host = part.name_of(&part.you);
                    happened = Some(Happened::Removed { id: member, name, host });
                    (None, Vec::new())
                }
                Local::Remove(_) => continue,
                Local::Lapsed(play) => {
                    part.lapsed(play);
                    continue;
                }
                Local::Control(on) => {
                    state.control = on;
                    keep(&part, &banned, on);
                    (None, Vec::new())
                }
                Local::Avatar(avatar) => {
                    for member in part.members.iter_mut().filter(|member| member.id == part.you) {
                        member.avatar = avatar.clone();
                    }
                    part.avatar = avatar;
                    (None, Vec::new())
                }
                Local::Start(on) => {
                    part.starts = on && part.kept;
                    keep(&part, &banned, state.control);
                    part.show();
                    continue;
                }
                Local::Keep(on) => {
                    // A room reached on this network only has no link that could last.
                    part.kept = on && part.relay != IrohRelay::Off;
                    part.starts &= part.kept;
                    keep(&part, &banned, state.control);
                    part.show();
                    continue;
                }
                Local::Answer { request, allow } => {
                    let Some(at) = requests.iter().position(|asked| asked.id == request) else {
                        continue;
                    };
                    let request = requests.remove(at).expect("a request");
                    happened = Some(Happened::Answered {
                        by: request.by.clone(),
                        name: request.name,
                        host: part.name_of(&part.you),
                        songs: request.songs as u32,
                        now: request.now,
                        allowed: allow,
                    });
                    match allow {
                        true => {
                            let changes = state.decide(&request.by, Rights::Control, request.ask, part.now());
                            (Some(request.by), changes)
                        }
                        false => (None, Vec::new()),
                    }
                }
                Local::Say(text) => {
                    message = Some((part.you.clone(), part.name_of(&part.you), text));
                    (None, Vec::new())
                }
                Local::NewInvite => {
                    // The room moves to a new key of its own as well, so nobody that hosted it
                    // before answers at its new link.
                    let secret = random_secret();
                    let moved = Room::host(&part.relay, secret, Some(&part.invite.host)).await;
                    let Ok((moved, moved_joined)) = moved else {
                        part.notice(localization::tr("Could not make a new invite"));
                        continue;
                    };
                    let host = moved.address().await;
                    key = random_key(&part.you);
                    let frame = ToGuest::Moved { host: host.clone(), key: key.clone() };
                    guests.retain(|(_, send)| tell(send, &frame));
                    part.returning = (part.members.iter())
                        .map(|member| member.id.clone())
                        .collect();
                    part.invite.host = host;
                    part.invite.key = key.clone();
                    part.secret = Some(secret);
                    let old = std::mem::replace(&mut room, moved);
                    joined = moved_joined;
                    // What it said leaves before the old address closes.
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        drop(old);
                    });
                    keep(&part, &banned, state.control);
                    part.notice(localization::tr("The old invite no longer lets anyone in"));
                    (None, Vec::new())
                }
                Local::Handover { member, leave } => {
                    let Some(secret) = part.secret else { continue };
                    let Some((_, send)) = guests.iter().find(|(guest, _)| *guest == member) else {
                        continue;
                    };
                    let takes = ToGuest::TakeOver {
                        handed: state.handed(),
                        key: key.clone(),
                        banned: banned.iter().cloned().collect(),
                        secret: encoded(secret),
                        leave,
                    };
                    if tell(send, &takes) {
                        if part.kept {
                            // The link is the new host's now: opening it here looks for them first.
                            let handed = part.owner.settings.file().update(|stored| {
                                if let Some(kept) = &mut stored.kept_room {
                                    kept.handed = true;
                                }
                                Ok(())
                            });
                            if let Err(error) = handed {
                                warn!(%error, "could not note the handed room");
                            }
                        }
                        break Some((member, leave));
                    }
                    continue;
                }
            },
            _ = async { due.expect("a due time").await }, if due.is_some() => {
                (None, state.advance(part.now()))
            }
            _ = tick.tick() => {
                (part.owner.playback).follow_room(&part.mirror, part.now(), None);
                continue;
            }
        };
        if !changes.is_empty() {
            let (has, lacks) = part.follow(by.as_deref(), &changes).await;
            state.has(&part.you, &has, &lacks);
            for frame in changed(by, changes, part.now()) {
                guests.retain(|(_, send)| tell(send, &frame));
            }
            if state.skipped_by_vote() {
                happened = Some(Happened::Skipped);
            }
        }
        if let Some(happened) = happened {
            let frame = ToGuest::Happened {
                happened: happened.clone(),
            };
            guests.retain(|(_, send)| tell(send, &frame));
            part.happened(&happened);
        }
        if let Some((by, name, text)) = message {
            let frame = ToGuest::Said {
                by: by.clone(),
                name: name.clone(),
                text: text.clone(),
            };
            guests.retain(|(_, send)| tell(send, &frame));
            part.said(&by, name, text);
        }
        // A member that could not be told has left.
        let members = (part.members.iter())
            .filter(|member| member.host || guests.iter().any(|(guest, _)| *guest == member.id))
            .cloned()
            .collect();
        part.set_members(members);
        for member in &mut part.members {
            member.sitting_out = state.sits_out(&member.id);
        }
        if state.control != told_control {
            told_control = state.control;
            let rules = ToGuest::Rules {
                control: told_control,
            };
            guests.retain(|(_, send)| tell(send, &rules));
        }
        let votes = state.votes();
        if votes != told_votes {
            told_votes = votes;
            let (voters, needed) = told_votes.clone();
            let votes = ToGuest::Votes { voters, needed };
            guests.retain(|(_, send)| tell(send, &votes));
        }
        let counts = state.counts();
        if counts != part.counts {
            part.counts = counts;
            let counts = ToGuest::Counts {
                counts: part.counts.clone(),
            };
            guests.retain(|(_, send)| tell(send, &counts));
        }
        let members = ToGuest::Members {
            members: part.members.clone(),
        };
        guests.retain(|(_, send)| tell(send, &members));
        part.control = state.control;
        (part.voters, part.needed) = told_votes.clone();
        part.request = requests.front().map(|request| RoomRequest {
            id: request.id,
            name: request.name.clone(),
            songs: request.songs as u32,
            now: request.now,
            more: requests.len() as u32 - 1,
        });
        part.show();
    };
    let Some((member, leave)) = ended else {
        for (_, send) in &guests {
            tell(send, &ToGuest::Closed);
        }
        // The goodbye leaves before the room's endpoint closes.
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(room);
        return None;
    };
    // The member takes the room over at the same address: everyone else follows it there by
    // coming back, as after a lost connection.
    let happened = Happened::Hosts {
        id: member.clone(),
        name: part.name_of(&member),
        by: part.name_of(&part.you),
        from: part.you.clone(),
        left: leave,
    };
    let frame = ToGuest::Happened {
        happened: happened.clone(),
    };
    guests.retain(|(_, send)| tell(send, &frame));
    part.happened(&happened);
    part.request = None;
    part.show();
    // What it said leaves before the room's endpoint closes for the member to open it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(room);
    if leave {
        return None;
    }
    // This device follows the room from here, as the member it is.
    let secret = part.secret.take();
    part.hosting = false;
    part.returning = (part.members.iter())
        .map(|member| member.id.clone())
        .collect();
    for listener in &mut part.members {
        listener.host = listener.id == member;
    }
    part.show();
    // The room's Auto DJ is the new host's.
    let modes = Change::Modes(part.mirror.modes);
    if let Err(error) = part.owner.playback.room_changed(&part.mirror, &modes).await {
        warn!(%error, "could not take the room's modes");
    }
    let followed = async {
        let guest = Room::guest(&part.invite.host, part.invite.token.clone(), part.key).await;
        let guest = guest.map_err(string_error)?;
        let (link, now) = back(&guest, &part.invite, &part.me, &part.avatar).await?;
        Ok::<_, String>((guest, link, now))
    };
    match followed.await {
        Ok((room, link, now)) => {
            part.ahead = now as i64 - part.here() as i64;
            Some(Role::Guest(Box::new(Guesting {
                part,
                room,
                link,
                asked,
                stop,
                returned: true,
            })))
        }
        // Nobody took the room over: it stays this device's.
        Err(_) => {
            let secret = secret?;
            let (room, joined) =
                (Room::host(&part.relay, secret, Some(&part.invite.host)).await).ok()?;
            part.secret = Some(secret);
            part.hosting = true;
            part.notice(localization::tr(
                "The room stays yours: nobody took it over",
            ));
            part.show();
            Some(Role::Host(Box::new(Hosting {
                part,
                state,
                room,
                joined,
                asked,
                key,
                banned,
                stop,
            })))
        }
    }
}

/// A guest's room: it follows what the host tells and passes on what the listener asks. It
/// becomes the host's when the host hands the room over.
async fn guest_room(guesting: Guesting) -> Option<Role> {
    let Guesting {
        mut part,
        room,
        mut link,
        mut asked,
        stop,
        mut returned,
    } = guesting;
    let mut tick = tokio::time::interval(TICK);
    let mut nearest = u64::MAX;
    let mut greeted = returned;
    // The host is handing the room over: the connection ending is no news.
    let mut handing = false;
    // The changes of one change of the room that came so far.
    let mut batch = Vec::new();
    let ended = loop {
        tokio::select! {
            _ = stop.cancelled() => break Ended::Left,
            frame = link.frames.recv() => {
                let Some(frame) = frame else {
                    // The connection ended and the host did not say the room did.
                    if !handing {
                        part.notice(localization::tr("Lost the room. Reconnecting..."));
                    }
                    let found = tokio::select! {
                        _ = stop.cancelled() => break Ended::Left,
                        found = back(&room, &part.invite, &part.me, &part.avatar) => found,
                    };
                    match found {
                        Ok((again, now)) => {
                            link = again;
                            part.ahead = now as i64 - part.here() as i64;
                            nearest = u64::MAX;
                            batch.clear();
                            returned = true;
                            if !std::mem::take(&mut handing) {
                                part.notice(localization::tr("Back in the room"));
                            }
                            continue;
                        }
                        Err(reason) => break Ended::Because(reason),
                    }
                };
                match serde_json::from_value(frame) {
                    Ok(ToGuest::Changed { by, changes, more, now }) => {
                        // The room's clock is no earlier than the host said: a device that
                        // slept catches up before it follows.
                        part.ahead = part.ahead.max(now as i64 - part.here() as i64);
                        batch.extend(changes);
                        if more {
                            continue;
                        }
                        let mut changes = std::mem::take(&mut batch);
                        if std::mem::take(&mut returned) {
                            let told = changes.iter().flat_map(|change| match change {
                                Change::Added { entries, .. } => entries.as_slice(),
                                _ => &[],
                            });
                            if told.eq(&part.mirror.entries) {
                                // The queue is the one this player holds: the host hears
                                // again which of it this library has.
                                changes.retain(|change| !matches!(change, Change::Added { .. }));
                                let (has, lacks) = (part.mirror.entries.iter())
                                    .map(|entry| entry.id)
                                    .partition(|id| part.mine.contains(id));
                                tell(&link.send, &ToHost::Has { has, lacks });
                            } else {
                                changes.insert(0, Change::Cleared);
                            }
                        }
                        let (has, lacks) = part.follow(by.as_deref(), &changes).await;
                        if !(has.is_empty() && lacks.is_empty()) {
                            tell(&link.send, &ToHost::Has { has, lacks });
                        }
                        let placed = changes.iter().any(|c| matches!(c, Change::Timeline(_)));
                        if placed && !std::mem::replace(&mut greeted, true) {
                            let have = part.mine.len().to_string();
                            let songs = part.mirror.entries.len().to_string();
                            part.notice(localization::tr_with(
                                "You have {have} of {songs} songs",
                                &[("have", &have), ("songs", &songs)],
                            ));
                        }
                    }
                    Ok(ToGuest::Members { members }) => {
                        part.set_members(members);
                        part.show();
                    }
                    Ok(ToGuest::Counts { counts }) => {
                        part.counts = counts;
                        part.show();
                    }
                    Ok(ToGuest::Pong { sent, now }) => {
                        let here = part.here();
                        let trip = here.saturating_sub(sent);
                        // The host read its clock while this ping was away. The quickest
                        // answer places it best; one that no longer fits what is kept (the
                        // device slept, a clock drifted) places it anew.
                        let least = now as i64 - here as i64;
                        if trip <= nearest || !(least..=least + trip as i64).contains(&part.ahead) {
                            nearest = trip;
                            part.ahead = least + (trip / 2) as i64;
                        }
                    }
                    Ok(ToGuest::Rules { control }) => {
                        part.control = control;
                        part.show();
                    }
                    Ok(ToGuest::Votes { voters, needed }) => {
                        (part.voters, part.needed) = (voters, needed);
                        part.show();
                    }
                    Ok(ToGuest::Happened { happened }) => {
                        if let Happened::Removed { id, .. } = &happened {
                            // Its leaving is told already.
                            part.removed.insert(id.clone());
                        }
                        if let Happened::Hosts { .. } = &happened {
                            // Everyone comes back to the room at the new host.
                            handing = true;
                            part.returning = (part.members.iter())
                                .map(|member| member.id.clone())
                                .collect();
                        }
                        part.happened(&happened);
                        part.show();
                    }
                    Ok(ToGuest::Said { by, name, text }) => {
                        part.said(&by, name, text);
                        part.show();
                    }
                    Ok(ToGuest::Moved { host, key }) => {
                        // The room has a new invite: this member follows it there.
                        part.invite.host = host;
                        part.invite.key = key;
                        part.returning = (part.members.iter())
                            .map(|member| member.id.clone())
                            .collect();
                        part.show();
                        match back(&room, &part.invite, &part.me, &part.avatar).await {
                            Ok((again, now)) => {
                                link = again;
                                part.ahead = now as i64 - part.here() as i64;
                                nearest = u64::MAX;
                                batch.clear();
                                returned = true;
                            }
                            Err(reason) => break Ended::Because(reason),
                        }
                    }
                    Ok(ToGuest::TakeOver { handed, key, banned, secret, leave }) => {
                        break Ended::Hosts { handed, key, banned, secret, leave };
                    }
                    Ok(ToGuest::Removed) => {
                        break Ended::Because(localization::tr("You were removed from the room"));
                    }
                    Ok(ToGuest::Closed) => break Ended::Because(localization::tr("The room ended")),
                    _ => {}
                }
            }
            Some(local) = asked.recv() => match local {
                Local::Ask(ask) => {
                    tell(&link.send, &ToHost::Ask { ask });
                }
                Local::Lapsed(play) => part.lapsed(play),
                Local::Say(text) => {
                    tell(&link.send, &ToHost::Say { text });
                }
                Local::Avatar(avatar) => {
                    part.avatar = avatar.clone();
                    tell(&link.send, &ToHost::Avatar { avatar });
                }
                // Only the host removes, answers, invites and hands over.
                Local::Remove(_)
                | Local::Control(_)
                | Local::Answer { .. }
                | Local::NewInvite
                | Local::Handover { .. }
                | Local::Keep(_)
                | Local::Start(_) => {}
            },
            _ = tick.tick() => {
                tell(&link.send, &ToHost::Ping { sent: part.here() });
                (part.owner.playback).follow_room(&part.mirror, part.now(), None);
            }
        }
    };
    // Who handed the room over, for the line that says so.
    let (from, last_host) = (part.members.iter())
        .find(|member| member.host)
        .map(|member| (member.id.clone(), member.name.clone()))
        .unwrap_or_default();
    let (handed, key, banned, secret, leave) = match ended {
        Ended::Left => return None,
        Ended::Because(reason) => {
            part.notice(reason);
            return None;
        }
        Ended::Hosts {
            handed,
            key,
            banned,
            secret,
            leave,
        } => (handed, key, banned, secret, leave),
    };
    // The host handed the room to this device: once its endpoint closed, this device opens the
    // room at the same address under the room's key, and members come back to it there.
    drop(link);
    drop(room);
    tokio::time::sleep(HANDING).await;
    let hosted = match decoded(&secret) {
        Some(secret) => (Room::host(&part.relay, secret, Some(&part.invite.host)).await)
            .map(|hosted| (hosted, secret))
            .map_err(string_error),
        None => Err("the room's key is not readable".to_owned()),
    };
    let ((hosted, joined), secret) = match hosted {
        Ok(hosted) => hosted,
        Err(error) => {
            warn!(%error, "could not take over the room");
            part.notice(localization::tr("Could not take over the room"));
            // The last host opens the room again: this device follows it there.
            let guest =
                (Room::guest(&part.invite.host, part.invite.token.clone(), part.key).await).ok()?;
            let (link, now) = back(&guest, &part.invite, &part.me, &part.avatar)
                .await
                .ok()?;
            part.ahead = now as i64 - part.here() as i64;
            return Some(Role::Guest(Box::new(Guesting {
                part,
                room: guest,
                link,
                asked,
                stop,
                returned: true,
            })));
        }
    };
    part.secret = Some(secret);
    part.hosting = true;
    part.request = None;
    let mut state = Host::taken(part.mirror.clone(), handed);
    let mine = part.mine.iter().copied().collect::<Vec<_>>();
    state.has(&part.you, &mine, &[]);
    part.returning = (part.members.iter())
        .map(|member| member.id.clone())
        .collect();
    part.members = (part.members.iter())
        .filter(|member| member.id == part.you)
        .map(|member| RoomMember {
            host: true,
            ..member.clone()
        })
        .collect();
    part.counts = state.counts();
    (part.voters, part.needed) = state.votes();
    part.happened(&Happened::Hosts {
        id: part.you.clone(),
        name: part.me.clone(),
        by: last_host,
        from,
        left: leave,
    });
    // The room's Auto DJ is the new host's from here.
    let modes = Change::Modes(part.mirror.modes);
    part.session.hosting.store(true, Ordering::Relaxed);
    if let Err(error) = part.owner.playback.room_changed(&part.mirror, &modes).await {
        warn!(%error, "could not take the room's modes");
    }
    part.show();
    Some(Role::Host(Box::new(Hosting {
        part,
        state,
        room: hosted,
        joined,
        asked,
        key,
        banned: banned.into_iter().collect(),
        stop,
    })))
}

/// How a guest's part of the room ended.
enum Ended {
    Left,
    Because(String),
    Hosts {
        handed: Handed,
        key: String,
        banned: Vec<String>,
        secret: String,
        leave: bool,
    },
}
