use crate::{
    AudioQuality, DecodedFormat, HeldFormat, LoudnessNormalization, LoudnessNormalizationScope,
    PlaybackSettings, VolumeScale,
};
use audio_processing::ResolvedStream;
use library::LoudnessMeasurement;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StreamRequest {
    pub media_uri: String,
    /// What the source is asked for. The player leaves it to its owner, which knows the
    /// quality chosen for the track's source.
    pub quality: AudioQuality,
    #[serde(default)]
    pub session_identifier: Option<String>,
    /// A local copy that failed to open or decode; the stream comes from the next candidate.
    #[serde(skip)]
    pub failed_local: Option<String>,
}

impl StreamRequest {
    pub fn original(media_uri: impl Into<String>) -> Self {
        Self::new(media_uri, AudioQuality::Original)
    }

    pub fn new(media_uri: impl Into<String>, quality: AudioQuality) -> Self {
        Self {
            media_uri: media_uri.into(),
            quality,
            session_identifier: None,
            failed_local: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackLoudness {
    pub track: Option<Box<LoudnessMeasurement>>,
    pub album: Option<Box<LoudnessMeasurement>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RunId(u64);

#[cfg(feature = "bindings")]
uniffi::custom_type!(RunId, u64, {
    lower: |value| value.get(),
    try_lift: |value| Ok(RunId::new(value)),
});

impl RunId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for RunId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

/// How the stream that follows joins the one that plays: the plan for one join. Its maker
/// reads the two tracks; the player carries it out.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NextTransition {
    /// How long the two sound together. None joins them end to start.
    pub overlap_millis: u64,
    /// How long the stream that plays fades out, ending with the overlap. None where it is
    /// left as it is: a track that fades by itself is not faded again.
    pub fade_out_millis: u64,
    /// How long the stream that follows fades in from where it starts.
    pub fade_in_millis: u64,
    /// Where the stream that plays ends, when that is before its own end: where its sound
    /// ends.
    pub out_end_millis: Option<u64>,
    /// Where the stream that follows starts: where its sound begins.
    pub in_start_millis: u64,
}

impl NextTransition {
    /// The stream that follows starts where the one that plays ends.
    pub const GAPLESS: Self = Self {
        overlap_millis: 0,
        fade_out_millis: 0,
        fade_in_millis: 0,
        out_end_millis: None,
        in_start_millis: 0,
    };

    /// The two overlap for `millis`, one fading out as the other fades in.
    pub const fn crossfade(millis: u64) -> Self {
        Self {
            overlap_millis: millis,
            fade_out_millis: millis,
            fade_in_millis: millis,
            ..Self::GAPLESS
        }
    }

    pub const fn overlaps(&self) -> bool {
        self.overlap_millis > 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedStream {
    pub stream: Box<ResolvedStream>,
    pub loudness: Option<TrackLoudness>,
    pub row: Option<std::sync::Arc<crate::QueueRow>>,
    pub artwork_path: Option<Arc<PathBuf>>,
    /// The stream is a video's: its picture can play.
    pub video: bool,
    /// The file holds a video track, whether its picture plays or not. Looked at for a track
    /// that plays next.
    pub video_track: bool,
    /// The video's text subtitles show as its lyrics: of the file's own tracks, the player
    /// picks by itself only those it draws as pictures or typeset.
    pub lyrics_subtitles: bool,
    /// Which of the file's tracks play.
    pub tracks: TrackChoice,
}

impl PreparedStream {
    pub fn new(stream: ResolvedStream, loudness: Option<TrackLoudness>) -> Self {
        Self {
            stream: Box::new(stream),
            loudness,
            row: None,
            artwork_path: None,
            video: false,
            video_track: false,
            lyrics_subtitles: false,
            tracks: TrackChoice::default(),
        }
    }

    pub fn with_row(
        mut self,
        row: std::sync::Arc<crate::QueueRow>,
        content_type: Option<String>,
    ) -> Self {
        self.video |= row.track.metadata.video;
        self.row = Some(row);
        if self.stream.content_type.is_none() {
            self.stream.content_type = content_type;
        }
        self
    }
}

impl From<ResolvedStream> for PreparedStream {
    fn from(stream: ResolvedStream) -> Self {
        Self::new(stream, Some(TrackLoudness::default()))
    }
}

impl Deref for PreparedStream {
    type Target = ResolvedStream;

    fn deref(&self) -> &Self::Target {
        &self.stream
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedNext {
    pub run: RunId,
    pub stream: PreparedStream,
    pub transition: NextTransition,
}

impl PreparedNext {
    pub fn new(run: RunId, stream: impl Into<PreparedStream>, transition: NextTransition) -> Self {
        Self {
            run,
            stream: stream.into(),
            transition,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackendAudioSettings {
    pub loudness_normalization: LoudnessNormalization,
    pub loudness_normalization_scope: LoudnessNormalizationScope,
    pub ebu_r128_target_lufs: f64,
    pub audio_output: Option<String>,
    pub preserve_pitch: bool,
    pub volume: f64,
    pub volume_scale: VolumeScale,
    pub muted: bool,
    pub fade_on_status_change: bool,
    pub visualizer_ignore_volume: bool,
    pub visualizer_fft_size: u32,
    /// The selected output is held for Rufin alone and takes each stream unchanged.
    pub bit_perfect: bool,
    /// The rates the held output doesn't play.
    pub bit_perfect_left_out: Vec<u32>,
    /// Silence before audio once the held output opens, past what it asks for itself.
    pub lock_delay_ms: u32,
    /// What the receiver behind the held output decodes, where the output can't tell.
    pub receiver_codecs: Vec<crate::ReceiverCodec>,
    /// The converter behind the held output reads DSD packed into PCM samples (DoP).
    pub dop: bool,
    /// The held output plays in its full mode, where it has a basic one beside it.
    pub full_mode: bool,
}

impl Default for BackendAudioSettings {
    fn default() -> Self {
        Self::from(PlaybackSettings::default())
    }
}

impl BackendAudioSettings {
    pub fn output_gain(&self) -> f64 {
        self.volume_scale.gain(self.volume)
    }
}

impl From<PlaybackSettings> for BackendAudioSettings {
    fn from(mut settings: PlaybackSettings) -> Self {
        settings.sanitize();
        let bit_perfect = settings.bit_perfect();
        let held = settings.held_output_options();
        Self {
            loudness_normalization: settings.loudness_normalization,
            loudness_normalization_scope: settings.loudness_normalization_scope,
            ebu_r128_target_lufs: settings.ebu_r128_target_lufs,
            audio_output: settings.audio_output,
            preserve_pitch: settings.preserve_pitch,
            volume: settings.volume,
            volume_scale: settings.volume_scale,
            muted: settings.muted,
            fade_on_status_change: settings.audio_fade_on_status_change,
            visualizer_ignore_volume: settings.visualizer_ignore_volume,
            visualizer_fft_size: settings.visualizer_fft_size,
            bit_perfect,
            bit_perfect_left_out: held.left_out_rates,
            lock_delay_ms: held.lock_delay_ms,
            receiver_codecs: held.receiver_codecs,
            dop: held.dop,
            full_mode: held.full_mode && !settings.full_mode_blocked,
        }
    }
}

/// What a stream's tags say; a field the tags did not carry is None.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StreamInfo {
    /// The song a radio stream announces, often as "Artist - Title".
    pub title: Option<String>,
    pub artist: Option<String>,
    /// The address a stream sends beside the title: its page, or a picture of the song.
    pub link: Option<String>,
    pub codec: Option<String>,
    pub bitrate: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BackendState {
    #[default]
    Stopped,
    Buffering,
    Paused,
    Playing,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessingRequest {
    pub output: String,
    pub local_device: Option<String>,
    pub config: audio_processing::effects::ProcessingConfig,
    pub meter: bool,
    pub spectrum: bool,
    pub cast_encoding: library::AudioEncoding,
}
impl Default for ProcessingRequest {
    fn default() -> Self {
        Self {
            output: "local:default".into(),
            local_device: None,
            config: Default::default(),
            meter: false,
            spectrum: false,
            cast_encoding: library::AudioEncoding::mp3(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackendCommand {
    Start {
        run: RunId,
        current: PreparedStream,
        next: Option<PreparedNext>,
        start_position_millis: u64,
        playback_rate: f64,
        /// What plays fades out over this long while `current` fades in over it, where the
        /// output can play the two together; zero stops it at once.
        skip_fade_millis: u64,
        /// `current` fades in over this long from where it starts, where it starts by itself:
        /// a beginning that is cut into its sound.
        fade_in_millis: u64,
    },
    PrepareNext {
        current_run: RunId,
        next: Option<PreparedNext>,
    },
    Play {
        run: RunId,
    },
    Pause {
        run: RunId,
    },
    /// Fades the run out over `millis`, whatever the status fade setting, then pauses it.
    FadeOut {
        run: RunId,
        millis: u64,
    },
    Stop {
        run: RunId,
    },
    Seek {
        run: RunId,
        position_millis: u64,
    },
    /// The run's stream was measured, or measured anew, while it plays: its gain moves to
    /// what `loudness` gives over a few seconds, and playback goes on.
    SetLoudness {
        run: RunId,
        loudness: Option<TrackLoudness>,
    },
    SetOutputVolume {
        volume: f64,
        volume_scale: VolumeScale,
        muted: bool,
    },
    ConfigureAudio(BackendAudioSettings),
    SetPlaybackRate(f64),
    SetVisualizerEnabled(bool),
    /// Whether a picture shows somewhere; a video's picture is decoded only while one does.
    SetPictureEnabled(bool),
    /// Gives back the output held for bit-perfect playback. A run loaded paused stays paused,
    /// to start again where it is.
    Release,
}

/// Which of a file's tracks play.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrackChoice {
    /// The audio track by its id: the file's first without one, or where the file has no
    /// such track.
    pub audio: Option<String>,
    pub subtitle: SubtitleChoice,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SubtitleChoice {
    #[default]
    Off,
    /// The file's first subtitle track in this language.
    Language(String),
    /// The file's first subtitle track in this language that it draws as a picture or as
    /// typeset text: its other text tracks show as lyrics.
    DrawnLanguage(String),
    /// The subtitle track with this id.
    Track(String),
}

impl BackendCommand {
    pub fn run(&self) -> Option<RunId> {
        match self {
            Self::Start { run, .. }
            | Self::Play { run }
            | Self::Pause { run }
            | Self::FadeOut { run, .. }
            | Self::Stop { run }
            | Self::Seek { run, .. }
            | Self::SetLoudness { run, .. } => Some(*run),
            Self::PrepareNext { current_run, .. } => Some(*current_run),
            Self::SetOutputVolume { .. }
            | Self::ConfigureAudio(_)
            | Self::SetPlaybackRate(_)
            | Self::SetVisualizerEnabled(_)
            | Self::SetPictureEnabled(_)
            | Self::Release => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum BackendEvent {
    Started {
        run: RunId,
    },
    State {
        run: RunId,
        state: BackendState,
    },
    /// Transport observed on a receiver, including changes made on the receiver.
    TransportObserved {
        run: RunId,
        state: BackendState,
    },
    Position {
        run: RunId,
        millis: u64,
    },
    Duration {
        run: RunId,
        millis: u64,
    },
    Seekable {
        run: RunId,
        seekable: bool,
    },
    Buffering {
        run: RunId,
        percent: u8,
    },
    Ended {
        run: RunId,
    },
    Transitioned {
        old_run: RunId,
        new_run: RunId,
    },
    /// The output takes this run's compressed audio undecoded, or decodes it again.
    Bitstream {
        run: RunId,
        active: bool,
    },
    /// An output Rufin holds plays this run: what its stream decodes to, what the output plays
    /// it as and, once it runs, what the hardware reports.
    DirectOutput {
        run: RunId,
        decoded: DecodedFormat,
        output: HeldFormat,
        readback: Option<HeldFormat>,
        /// The output has a level of its own, which Rufin's volume sets.
        own_volume: bool,
        /// Compressed audio passes to the receiver with its core only.
        core_only: bool,
        /// Another track plays over this run's, or this run's over another: the output
        /// gets their sum until one of them ends.
        mixed: bool,
    },
    /// The stream's tags named what it plays or how it is encoded.
    StreamInfo {
        run: RunId,
        info: StreamInfo,
    },
    NextNeeded {
        run: RunId,
    },
    /// The player holds the stream of `run` behind the one it plays, and starts it by itself
    /// where that one ends. Replacing it from here on ends the one that plays without that.
    NextQueued {
        run: RunId,
    },
    /// The stream read from `uri` buffers: `whole` when it is kept whole in a file while it
    /// plays, which `StreamBuffered` then follows.
    StreamBuffers {
        uri: String,
        whole: bool,
    },
    /// The stream read from `uri` is whole in `file`, until that stream closes. Its last bytes
    /// can reach the file later than this, at the buffer's next read or when it closes; the
    /// file is whole once it holds `size` bytes.
    StreamBuffered {
        uri: String,
        file: PathBuf,
        size: u64,
    },
    NextPreparationFailed {
        current_run: RunId,
        next_run: RunId,
        error: BackendFailure,
    },
    ProcessingApplied {
        output: String,
        config: audio_processing::effects::ProcessingConfig,
        sample_rate: Option<u32>,
        preamp_db: f64,
    },
    ProcessingFailed {
        output: String,
        message: String,
    },
    ProcessingMeter {
        output: String,
        peak_db: Vec<f64>,
        spectrum_db: Vec<f64>,
    },
    AudioApplied {
        volume: f64,
        muted: bool,
    },
    /// The selected audio output is there again; with none selected, a new one is.
    OutputReturned,
    /// Another application asks for the output held for bit-perfect playback, which it gets
    /// once Rufin releases it.
    ReleaseRequested,
    /// A session holds an output for bit-perfect playback.
    OutputHeld {
        held: crate::HeldOutput,
    },
    /// The device the system plays to while no output is chosen, by its output id.
    DefaultOutputChanged {
        device: Option<String>,
    },
    Visualizer {
        run: RunId,
        levels: Vec<f64>,
    },
    /// The run shows a picture of this size, or stopped showing one.
    Picture {
        run: RunId,
        size: Option<crate::PictureSize>,
    },
    /// The tracks and chapters of the run's file, and which tracks play.
    Tracks {
        run: RunId,
        tracks: crate::MediaTracks,
    },
    /// The backend can no longer play this run.
    Error {
        run: RunId,
        error: BackendFailure,
    },
    /// A command failed while the current playback remains usable.
    OperationFailed {
        run: Option<RunId>,
        error: BackendFailure,
    },
    /// Play or Pause was rejected while the current playback remains usable.
    TransportRejected {
        run: RunId,
        requested_playing: bool,
        error: BackendFailure,
    },
}
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AudioOutput {
    pub id: String,
    pub name: String,
    /// Rufin can hold it for itself, for bit-perfect playback.
    pub holdable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CastNetwork {
    pub id: String,
    pub name: String,
    pub address: IpAddr,
}
#[derive(Debug, Error)]
pub enum BackendError {
    #[error("playback backend failed: {0}")]
    Backend(String),
    #[error("playback command channel closed")]
    ChannelClosed,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FailureKind {
    UnavailableMedia,
    UnsupportedFormat,
    Decode,
    DeniedAccess,
    Connection,
    Output,
    /// The device couldn't switch to its full mode here, and needs replugging.
    ModeBlocked,
    #[default]
    Unclassified,
}

impl FailureKind {
    /// The failure belongs to this track, so the queue can continue.
    pub fn skippable(self) -> bool {
        matches!(
            self,
            Self::UnavailableMedia | Self::UnsupportedFormat | Self::Decode
        )
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::UnavailableMedia => "Track unavailable",
            Self::UnsupportedFormat => "Format not supported",
            Self::Decode => "Couldn't decode this track",
            Self::DeniedAccess => "Access denied",
            Self::Connection => "Couldn't connect to the server",
            Self::Output => "Audio output failed",
            Self::ModeBlocked => "Replug the device: this phone doesn't let it change mode",
            Self::Unclassified => "Could not play this track",
        }
    }
}

#[derive(Clone, Debug, Error, PartialEq)]
#[error("{message}")]
pub struct BackendFailure {
    kind: FailureKind,
    message: String,
}

impl BackendFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self::with_kind(FailureKind::Unclassified, message)
    }

    pub fn with_kind(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> FailureKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<String> for BackendFailure {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for BackendFailure {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

/// Called when a backend's event mailbox goes from empty to non-empty.
pub type EventWaker = Arc<dyn Fn() + Send + Sync>;

pub trait PlaybackBackend: Send {
    fn send(&mut self, command: BackendCommand) -> Result<(), BackendError>;
    fn drain_events(&mut self) -> Vec<BackendEvent>;

    fn set_event_waker(&mut self, _waker: EventWaker) {}

    fn shutdown(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}
