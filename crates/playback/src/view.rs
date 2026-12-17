use std::sync::Arc;

use crate::{QueueRepeatMode, QueueRow, RunId};

pub type QueuePosition = usize;
#[cfg(feature = "bindings")]
uniffi::custom_type!(QueuePosition, u64, {
    remote,
    lower: |value| value as u64,
    try_lift: |value| Ok(usize::try_from(value)?),
});

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum TransportStatus {
    #[default]
    Stopped,
    Resolving,
    Buffering,
    Playing,
    Paused,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PositionDiscontinuity {
    pub run: RunId,
    pub position_millis: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct QueueSummaryView {
    pub revision: u64,
    pub total: QueuePosition,
    pub current_index: Option<QueuePosition>,
    pub next_index: Option<QueuePosition>,
    pub can_next: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct CurrentMedia {
    pub stream: Option<CurrentStream>,
    pub id: CurrentMediaId,
    /// The row that plays. For a radio station it shows the song the stream announces.
    pub row: Arc<QueueRow>,
    /// The radio station that plays; None for a track.
    pub live: Option<LiveStream>,
}

/// A radio station as it plays.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct LiveStream {
    pub station: String,
    /// The other names the station's feed gives the announced song's title, and the names
    /// its artists go by, each by itself: what its lyrics are also looked up by.
    pub also_titled: Vec<String>,
    pub also_credited: Vec<String>,
    pub codec: Option<String>,
    /// Bits per second.
    pub bitrate: Option<u32>,
    /// The place in the announced song is known: the position is the song's, and its lyrics
    /// keep their timing.
    pub timed: bool,
}

/// The artist and title of the song a radio stream announces. Streams send one line, most
/// often "Artist - Title"; one that names the artist apart keeps the title whole.
pub fn announced_song(title: &str, artist: Option<&str>) -> Option<(String, String)> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    if let Some(artist) = artist.map(str::trim).filter(|artist| !artist.is_empty()) {
        return Some((artist.into(), title.into()));
    }
    Some(
        [" - ", " – ", " — "]
            .iter()
            .find_map(|separator| title.split_once(separator))
            .map(|(artist, title)| (artist.trim().to_string(), title.trim().to_string()))
            .filter(|(artist, title)| !artist.is_empty() && !title.is_empty())
            .unwrap_or_else(|| (String::new(), title.into())),
    )
}

/// Where the playing audio comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum StreamDelivery {
    /// A file on this device: the track's own, a mapped one or a download.
    Local,
    /// A copy the stream cache keeps.
    Cached,
    Streaming,
}

/// A picture's size as it shows, in square pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct PictureSize {
    pub width: u32,
    pub height: u32,
}

/// One of a file's audio or subtitle tracks.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MediaTrack {
    pub id: String,
    /// Its language as the file names it.
    pub language: Option<String>,
    pub title: Option<String>,
}

/// A place a file names within itself.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct Chapter {
    pub start_millis: u64,
    pub title: Option<String>,
}

/// A playing file's audio and subtitle tracks, which of them play, and its chapters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MediaTracks {
    pub audio: Vec<MediaTrack>,
    pub audio_playing: Option<String>,
    pub subtitles: Vec<MediaTrack>,
    pub subtitle_playing: Option<String>,
    pub chapters: Vec<Chapter>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct CurrentStream {
    pub delivery: StreamDelivery,
    pub format: Option<String>,
    /// The rate of audio in another format than the track's own.
    pub bitrate_kbps: Option<u32>,
    pub transcoded: bool,
    pub bitstream: bool,
    /// What an output Rufin holds does with the stream; None on a shared output.
    pub verdict: Option<crate::OutputVerdict>,
    /// What the output Rufin holds plays the stream as.
    pub held_format: Option<crate::HeldFormat>,
    /// The output Rufin holds has no level of its own: Rufin's volume leaves it as it is.
    pub fixed_volume: bool,
    /// The picture that plays with the audio.
    pub picture: Option<PictureSize>,
    /// The track's paired video plays in its place.
    pub paired_video: bool,
    /// The tracks and chapters of the file that plays.
    pub tracks: MediaTracks,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct CurrentMediaId {
    pub run: Option<RunId>,
    pub media_uri: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct TransportView {
    pub current: Option<CurrentMedia>,
    pub state: TransportStatus,
    pub desired_playing: bool,
    pub position_millis: u64,
    pub position_observed_at_millis: u64,
    pub playback_rate: f64,
    pub duration_millis: u64,
    pub can_seek: bool,
    pub buffering_percent: Option<u8>,
    pub error: Option<String>,
}

impl TransportView {
    pub fn effective_state(&self) -> TransportStatus {
        effective_transport_state(self.state, self.desired_playing)
    }

    /// Wanted playback waits while a stream refills. Starts without a refill level do not count.
    pub fn refilling(&self) -> bool {
        self.effective_state() == TransportStatus::Buffering && self.buffering_percent.is_some()
    }
}

fn effective_transport_state(state: TransportStatus, desired_playing: bool) -> TransportStatus {
    match state {
        TransportStatus::Stopped | TransportStatus::Failed => state,
        _ if !desired_playing => TransportStatus::Paused,
        TransportStatus::Paused => TransportStatus::Buffering,
        state => state,
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ControlsView {
    pub repeat_mode: QueueRepeatMode,
    pub shuffle_enabled: bool,
    pub auto_dj_enabled: bool,
    pub volume: f64,
    pub muted: bool,
    pub audio_output: Option<String>,
    pub playback_output: PlaybackOutput,
    pub sleep_timer: Option<SleepTimerView>,
    /// The output being set up or checked for bit-perfect playback.
    pub output_setup: Option<OutputSetupView>,
}

/// The Set up / Check of an output for bit-perfect playback: Rufin holds it alone and plays a
/// quiet tone through it, outside the queue.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OutputSetupView {
    pub output: String,
    pub step: OutputSetupStep,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum OutputSetupStep {
    /// Rufin takes the output and starts the tone.
    Checking,
    /// The output plays the tone, held for Rufin.
    Checked { facts: OutputSetupFacts },
    /// Rufin can't hold it.
    Failed { reason: String },
}

/// What the check found, worded for every client alike.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OutputSetupFacts {
    /// What it plays unchanged: "16 and 24 bit at 44.1, 48 and 96 kHz".
    pub offers: String,
    /// How the tone reached it, once it plays.
    pub result: Option<String>,
    /// What holding it means here, and when Rufin lets go.
    pub holding: String,
    /// What its level does while held.
    pub volume: String,
    /// The rates it plays, for the Rates choice.
    pub rates: Vec<u32>,
    /// Compressed formats the receiver behind it decodes, as it reports them.
    pub receiver_codecs: Vec<crate::ReceiverCodec>,
    /// It can't tell what its receiver decodes (S/PDIF): its user says.
    pub asks_receiver: bool,
    /// It carries DSD only packed into PCM samples (DoP), and can't tell whether the converter
    /// behind it reads that: its user says.
    pub asks_dop: bool,
    /// Whether it plays in its full mode, where it has a basic one beside it and this device
    /// lets it switch; None where there is nothing to choose.
    pub full_mode: Option<bool>,
}

/// An output Rufin can hold, as the bit-perfect settings show it, worded for every client alike.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct BitPerfectOutputView {
    pub output: String,
    pub name: String,
    /// Bit-perfect playback is on for it.
    pub on: bool,
    /// What its row says: the check under way, why it failed, what it plays unchanged, or that
    /// it wasn't checked yet.
    pub status: String,
    /// A check of it runs now.
    pub checking: bool,
    /// Its last check this session failed, or Rufin can't hold it now; the status says why.
    pub failed: bool,
    /// How the tone of this session's check reached it.
    pub result: Option<String>,
    /// How it plays held, as saved; what was last checked is in it.
    pub options: crate::BitPerfectOptions,
    /// The rates it offered when last checked, for leaving some out; none before a check.
    pub rates: Vec<u32>,
    /// Whether it plays in its full mode, where it has a basic one beside it and this device
    /// lets it switch; None where there is nothing to choose.
    pub full_mode: Option<bool>,
    /// It can't tell what its receiver decodes (S/PDIF): its user says.
    pub asks_receiver: bool,
    /// Compressed formats the receiver behind it decodes, as it reports them.
    pub receiver_decodes: Vec<crate::ReceiverCodec>,
    /// It carries DSD only packed into PCM samples (DoP), and can't tell whether the converter
    /// behind it reads that: its user says.
    pub asks_dop: bool,
    /// What its level does while held, once checked.
    pub volume: Option<String>,
}

/// What a sleep timer counts: minutes from when it started, or track ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum SleepTimerChoice {
    Minutes { minutes: u32 },
    Tracks { tracks: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct SleepTimerView {
    pub choice: SleepTimerChoice,
    /// At the end of the time, playback waits for the playing track to end.
    pub finish_track: bool,
    /// Track ends still to come, the playing track's included; 0 while a time runs.
    pub tracks_left: u32,
    /// When playback pauses, in Unix milliseconds: exact for a time, an estimate for tracks.
    pub ends_at_unix_millis: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum RemoteOutputProtocol {
    Upnp,
    GoogleCast,
    PlexCompanion,
    RufinConnect,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct RemoteOutput {
    pub id: String,
    pub name: String,
    pub protocol: RemoteOutputProtocol,
}

/// A UPnP renderer added by address, as this device last reached it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AddedRenderer {
    /// What the user typed: a description URL, an IP address or a host name.
    pub entry: String,
    /// The renderer that answered there, as the output pickers offer it.
    pub output: Option<RemoteOutput>,
    /// Why it didn't answer, once asked; neither while it is still asked.
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum StreamKind {
    /// A browser page of the controller plays it.
    Browser,
    /// A UPnP renderer plays it as one live stream.
    Renderer,
}

/// A stream this host's engine plays into for a consumer that is not a device of its own.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct StreamOutput {
    pub id: String,
    pub name: String,
    pub kind: StreamKind,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum PlaybackOutput {
    #[default]
    Local,
    Stream(StreamOutput),
    Remote(RemoteOutput),
}

impl PlaybackOutput {
    /// This host's engine plays: to its own device or into a stream it serves.
    pub const fn is_local(&self) -> bool {
        matches!(self, Self::Local | Self::Stream(_))
    }

    /// Whether a picker's row for `row` is this output: the row itself, or the renderer whose
    /// live route this stream is.
    pub fn shows_as(&self, row: &PlaybackOutput) -> bool {
        self == row
            || matches!((self, row), (Self::Stream(stream), Self::Remote(remote))
                if stream.kind == StreamKind::Renderer
                    && remote.protocol == RemoteOutputProtocol::Upnp
                    && stream.id == format!("{}renderer:{}", crate::STREAM_OUTPUT_PREFIX, remote.id))
    }

    /// The device id the engine plays to in place of the chosen one.
    pub fn stream_device(&self) -> Option<&str> {
        match self {
            Self::Stream(stream) => Some(&stream.id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackView {
    pub queue_loading: bool,
    pub queue: QueueSummaryView,
    /// Retained history, current, and upcoming rows in the bounded playback window.
    pub queue_window: Vec<Arc<QueueRow>>,
    pub transport: TransportView,
    pub controls: ControlsView,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum PlaybackNotice {
    RunStarted(RunId),
    PositionDiscontinuity(crate::PositionDiscontinuity),
    OperationFailed(String),
    /// Text every client shows as a toast: a server session's message for this device's
    /// user, or what the held output did to the playing stream.
    Message(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackProjection {
    pub view: PlaybackView,
    pub notices: Vec<PlaybackNotice>,
}

impl PlaybackProjection {
    /// Live state for observers, including playback intent and the latest seek.
    pub fn reporting_transport(&self) -> TransportView {
        let mut transport = self.view.transport.clone();
        transport.state = transport.effective_state();
        let run = transport.current.as_ref().and_then(|media| media.id.run);
        if let Some(position) = self.notices.iter().rev().find_map(|notice| match notice {
            PlaybackNotice::PositionDiscontinuity(seek) if Some(seek.run) == run => {
                Some(seek.position_millis)
            }
            _ => None,
        }) {
            transport.position_millis = position;
        }
        transport
    }
}
