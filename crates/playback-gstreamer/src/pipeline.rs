use super::audio::{
    AudioGraph, SharedQueuedLoudness, direct_device, hold_pulse_loop, holds, passthrough_allowed,
};
use super::direct::{
    DirectDevice, Undecoded, dsd_format, held_kind, held_undecoded, shared_undecoded,
};
use super::engine::{
    GaplessPlayback, PipelineId, PreparedRun, SharedBackendState, Slot, WorkerInput,
    handle_about_to_finish,
};
use super::session::{Feed, OutputSession};
use super::visualizer::VisualizerTap;
use super::*;
use glib::translate::IntoGlib;
use std::cell::Cell;
use std::sync::atomic::AtomicU64;

/// How a player comes into the output session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Join {
    /// Its stream is in the mixer from its first block.
    Now,
    /// It prepares its stream and joins later: over the stream that plays, in the session's
    /// format, or after that stream's end, in its own.
    Later { overlaps: bool },
}

/// What a session's output takes.
#[derive(Clone, Debug, Default)]
pub(super) enum OutputMode {
    /// Rufin's graph, then the engine's output session on an output shared with other
    /// applications: its mixer, which the other player shares, or, for a stream it takes
    /// undecoded, its own path to the output.
    #[default]
    Graph,
    /// An output Rufin holds, which the output session keeps open. Decoded streams reach it
    /// unchanged through the session's mixer; what it takes undecoded, compressed for the
    /// receiver behind it or DSD, passes to it from the player as it is.
    Direct(Arc<dyn DirectDevice>),
    /// A held output Rufin gave back while this player waits paused: the format that passed
    /// to it undecoded, and where the player is, as it was heard last. The player holds the
    /// output again before it plays.
    Released {
        undecoded: Option<gst::Caps>,
        at: gst::ClockTime,
    },
}

impl OutputMode {
    /// The output gets every stream's samples as they are: no effects, volume or
    /// normalization.
    pub(super) fn plays_unaltered(&self) -> bool {
        !matches!(self, Self::Graph)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SourceClock {
    origin_millis: u64,
    time_offset_millis: u64,
    end_millis: Option<u64>,
}

impl SourceClock {
    pub(super) fn from_stream(stream: &ResolvedStream) -> Self {
        Self {
            origin_millis: stream.start_millis(),
            time_offset_millis: stream.time_offset_millis().unwrap_or_default(),
            end_millis: stream.end_millis(),
        }
    }

    pub(super) fn physical_seek(self, logical_millis: u64) -> u64 {
        let physical = self.origin_millis.saturating_add(logical_millis);
        self.end_millis
            .map_or(physical, |end_millis| physical.min(end_millis))
            .saturating_sub(self.time_offset_millis)
    }

    pub(super) fn logical_position(self, physical_millis: u64) -> u64 {
        let logical = physical_millis
            .saturating_add(self.time_offset_millis)
            .saturating_sub(self.origin_millis);
        self.fixed_duration()
            .map_or(logical, |duration| logical.min(duration))
    }

    pub(super) fn logical_duration(self, physical_duration_millis: u64) -> u64 {
        self.fixed_duration()
            .unwrap_or_else(|| physical_duration_millis.saturating_add(self.time_offset_millis))
    }

    pub(super) fn remaining(
        self,
        physical_position_millis: u64,
        physical_duration_millis: u64,
    ) -> u64 {
        self.logical_duration(physical_duration_millis)
            .saturating_sub(self.logical_position(physical_position_millis))
    }

    pub(super) fn end_millis(self) -> Option<u64> {
        self.end_millis
            .map(|end| end.saturating_sub(self.time_offset_millis))
    }

    pub(super) fn fixed_duration(self) -> Option<u64> {
        self.end_millis
            .map(|end_millis| end_millis.saturating_sub(self.origin_millis))
    }
}
/// Where the players' pictures go, and whether one shows somewhere.
#[derive(Clone)]
pub(super) struct Picture {
    pub(super) host: Arc<dyn PictureHost>,
    pub(super) wanted: Arc<AtomicBool>,
}

/// The picture that reaches a player's sink.
#[derive(Default)]
struct PictureState {
    size: Option<PictureSize>,
    /// Its stream's tags turn it on its side.
    turned: bool,
    /// The stream's segment as it came, which the sink is handed later by `delay`.
    segment: Option<gst::Event>,
    /// How much later than its own time the picture shows, so it meets the sound heard; in
    /// nanoseconds.
    delay: i64,
}

pub(super) struct PlayerPipeline {
    name: String,
    slot: Slot,
    shared: Arc<Mutex<SharedBackendState>>,
    inputs: Sender<WorkerInput>,
    /// The output both players of the engine play through, and this player's end in it.
    output_session: Arc<OutputSession>,
    /// Made with the player itself.
    feed: std::sync::OnceLock<Arc<Feed>>,
    picture: Option<Picture>,
    video_sink: Option<gst::Element>,
    picture_state: Arc<Mutex<PictureState>>,
    /// What plays of the stream the player holds.
    played: Arc<Mutex<Played>>,
    /// The request headers of the stream being handed to playbin. `source-setup` runs when
    /// playbin builds the source and reads them here, so they must be stored before the
    /// URI is set.
    source_headers: Arc<Mutex<Vec<(String, String)>>>,
    /// The tracks and chapters of the file that plays, and that file's address.
    tracks: MediaTracks,
    tracks_of: String,
    /// What the file queued behind it told of its own before it plays.
    queued_tracks: MediaTracks,
    queued_several_streams: bool,
    native: Option<(gst::Element, gst::Bus)>,
    id: Option<PipelineId>,
    // The bus handler runs on streaming threads and tags messages with this session.
    session: Arc<AtomicU64>,
    last_error: Arc<Mutex<Option<gst::Message>>>,
    pub(super) initial_stream_started: bool,
    trust_invalid_certificate: Arc<AtomicBool>,
    about_to_finish_id: Option<glib::SignalHandlerId>,
    audio_graph: Option<AudioGraph>,
    visualizer_probe: Option<(gst::Pad, gst::PadProbeId)>,
    processing_probe: Option<(gst::Pad, gst::PadProbeId)>,
    processing_tap_key: Option<(PipelineId, RunId, String)>,
    current_stream: Option<PreparedStream>,
    queued_loudness: SharedQueuedLoudness,
    gapless: Arc<Mutex<GaplessPlayback>>,
    playback_rate: f64,
    segment: Arc<Mutex<SegmentPlayback>>,
    requested_state: Cell<gst::State>,
    buffering_percent: Cell<Option<u8>>,
    live: Cell<bool>,
    // Paused while the other player of a crossfade refills.
    held: Cell<bool>,
    // Set once this session's queued item failed: its current item ends with its own end.
    draining: Arc<AtomicBool>,
    /// Where the stream's sound ends before the one that follows, in the stream's own time.
    out_end: Cell<Option<u64>>,
    // Whether a stream can still be queued behind what plays. uridecodebin3 starts a queued
    // stream under its state lock, in the thread that queues it, and taking the player down
    // holds that lock while it waits for that thread: the two then wait for each other
    // (GStreamer 1.28 and main). Each queueing holds this lock. The end of what plays leaving
    // the decoder, after which the player is taken down for the end, and taking the player
    // down close it, so either comes wholly before or after a queued stream.
    following: Arc<Mutex<Following>>,
    mode: OutputMode,
    /// The streams that pass undecoded, as decodebin3 is told to leave them. None decodes all.
    undecoded: Arc<Mutex<Option<Undecoded>>>,
    /// The streams the output takes undecoded where the settings allow. One that follows the
    /// stream that plays passes so where its own level allows, in a session of its own if
    /// decodebin3 was told otherwise for the stream that plays.
    takes: Arc<Mutex<Option<Undecoded>>>,
    /// The parsed caps of the stream that passes to the output undecoded, while one does.
    passing: Arc<Mutex<Option<gst::Caps>>>,
    /// What reaches the output of the stream that passes undecoded: its bursts, its DSD, or
    /// the stream whole.
    reaching: Arc<Mutex<Option<gst::Caps>>>,
    /// The held output streams play to, and the tuples it may play: they tell what it plays
    /// a stream as.
    held_output: HeldWatch,
}

/// A held output and the tuples it may play. The output is held weakly: GStreamer keeps a
/// pad a while after the session, and the output goes back as Rufin lets go of it.
type HeldWatch = Arc<Mutex<Option<(Vec<OutputTuple>, std::sync::Weak<dyn DirectDevice>)>>>;

#[derive(Debug, PartialEq)]
pub(super) enum AboutToFinishAction {
    Preload(Box<PreparedNext>),
    Ignore,
}

/// Whether a player takes a stream to follow the one it plays.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Following {
    #[default]
    Open,
    /// The end of what plays has left the decoder, and goes on to the output.
    Ended,
    /// The player is taken down.
    Closed,
}

#[derive(Default)]
struct SegmentPlayback {
    seek: Option<gst::Seqnum>,
    done: bool,
    starts_stream: bool,
    time_reopened: bool,
    progress: SeekProgress,
}

#[derive(Default)]
enum SeekProgress {
    #[default]
    Ready,
    Pausing(gst::Event),
    Preroll,
}

impl PlayerPipeline {
    pub(super) fn new(
        name: &str,
        slot: Slot,
        shared: Arc<Mutex<SharedBackendState>>,
        inputs: Sender<WorkerInput>,
        picture: Option<Picture>,
        output_session: &Arc<OutputSession>,
    ) -> Self {
        Self {
            name: name.to_string(),
            slot,
            shared,
            inputs,
            feed: std::sync::OnceLock::new(),
            output_session: Arc::clone(output_session),
            picture,
            video_sink: None,
            picture_state: Arc::default(),
            played: Arc::default(),
            source_headers: Arc::default(),
            tracks: MediaTracks::default(),
            tracks_of: String::new(),
            queued_tracks: MediaTracks::default(),
            queued_several_streams: false,
            native: None,
            id: None,
            session: Arc::new(AtomicU64::new(0)),
            last_error: Arc::new(Mutex::new(None)),
            initial_stream_started: false,
            trust_invalid_certificate: Arc::new(AtomicBool::new(false)),
            about_to_finish_id: None,
            audio_graph: None,
            visualizer_probe: None,
            processing_probe: None,
            processing_tap_key: None,
            current_stream: None,
            queued_loudness: Arc::new(Mutex::new(None)),
            gapless: Arc::new(Mutex::new(GaplessPlayback::default())),
            playback_rate: DEFAULT_PLAYBACK_RATE,
            segment: Arc::new(Mutex::new(SegmentPlayback::default())),
            requested_state: Cell::new(gst::State::Null),
            buffering_percent: Cell::new(None),
            live: Cell::new(false),
            held: Cell::new(false),
            draining: Arc::new(AtomicBool::new(false)),
            out_end: Cell::new(None),
            following: Arc::default(),
            mode: OutputMode::Graph,
            undecoded: Arc::default(),
            takes: Arc::default(),
            passing: Arc::default(),
            reaching: Arc::default(),
            held_output: Arc::default(),
        }
    }

    fn feed(&self) -> &Arc<Feed> {
        self.feed
            .get_or_init(|| Feed::new(&self.name, self.slot, &self.output_session))
    }

    fn native(&self) -> Result<&(gst::Element, gst::Bus), BackendFailure> {
        self.native
            .as_ref()
            .ok_or_else(|| format!("GStreamer player {} is not active", self.name).into())
    }

    fn clock(&self) -> SourceClock {
        self.current_stream
            .as_ref()
            .map(|stream| SourceClock::from_stream(stream))
            .unwrap_or_default()
    }

    pub(super) fn play_item(
        &mut self,
        id: PipelineId,
        slot: Slot,
        item: &PreparedRun,
        settings: &BackendAudioSettings,
        volume: f64,
        muted: bool,
        playback_rate: f64,
        startup_state: gst::State,
        fade_in: Option<Duration>,
        join: Join,
    ) -> Result<(), BackendFailure> {
        // The engine's identity: the one that holds an output gives it back.
        let holder = Arc::as_ptr(&self.shared) as usize;
        let mode = if settings.bit_perfect {
            let output = settings.audio_output.as_deref();
            // The hold takes the card from the audio server, so what plays here closes first:
            // a shared session may play on that very card. The engine has had both players let
            // go of a card held before.
            if !holds(output, holder, settings.full_mode) {
                self.stop();
                self.output_session.close();
            }
            let gain = if muted { 0.0 } else { volume };
            let device = direct_device(output, holder, settings.full_mode, gain)?;
            self.stop();
            self.output_session.open_held(&device, settings)?;
            OutputMode::Direct(device)
        } else {
            // The output that plays goes on until the one chosen has opened.
            let processing = self.shared.lock().processing.clone();
            self.output_session.open(settings, processing.as_ref())?;
            OutputMode::Graph
        };
        self.stop();
        self.initialize()?;
        self.mode = mode;
        self.id = Some(id);
        self.session.store(id.0, Ordering::Release);
        self.feed().open(id);
        self.current_stream = Some(item.stream.clone());
        // A file that starts again keeps what it told of its tracks.
        if self.tracks_of != item.stream.uri() {
            self.tracks = MediaTracks::default();
            self.tracks_of = item.stream.uri().to_owned();
        }
        self.queued_tracks = MediaTracks::default();
        self.queued_several_streams = false;
        self.playback_rate = sanitize_playback_rate(playback_rate);
        self.segment.lock().time_reopened = item.stream.time_offset_millis().is_some();
        self.connect_about_to_finish(id, slot, Arc::clone(&self.shared));
        let result = (|| {
            self.configure_audio(settings)?;
            let wanted = (self.picture.as_ref())
                .is_some_and(|picture| picture.wanted.load(Ordering::Acquire));
            let (picture, subtitle) =
                stream_kinds(wanted && self.video_sink.is_some(), &item.stream);
            self.played.lock().picture = picture;
            let pipeline = &self.native()?.0;
            set_playbin_kinds(pipeline, picture, subtitle);
            match join {
                Join::Now => self.feed().attach(None)?,
                Join::Later { overlaps } => self.feed().set_joins(overlaps),
            }
            self.set_stream(&item.stream)?;
            self.set_output_volume(volume, muted);
            // Installed before preroll so the first samples already follow the curve.
            if let (Some(duration), Some(graph)) = (fade_in, self.audio_graph.as_ref()) {
                graph.fade_in(duration.mul_f64(self.playback_rate));
            }
            self.set_state(startup_state)?;
            self.set_output_volume(volume, muted);
            Ok(())
        })();
        if result.is_err() {
            self.stop();
        }
        result
    }

    /// The sink this session's picture plays in and its size as it shows.
    pub(super) fn picture(&self) -> Option<(&gst::Element, PictureSize)> {
        self.id?;
        let state = self.picture_state.lock();
        let size = state.size?;
        let size = if state.turned {
            PictureSize {
                width: size.height,
                height: size.width,
            }
        } else {
            size
        };
        Some((self.video_sink.as_ref()?, size))
    }

    /// The tracks and chapters of the file that plays, and which tracks play.
    pub(super) fn tracks(&self) -> &MediaTracks {
        &self.tracks
    }

    /// Whose tracks the decoder tells of: the file queued behind the one that plays, once
    /// there is one.
    fn told_tracks(&mut self) -> &mut MediaTracks {
        if self.has_pending_gapless() {
            &mut self.queued_tracks
        } else {
            &mut self.tracks
        }
    }

    /// The file's streams: its audio and subtitle tracks. A track keeps the language and
    /// title it told of before: a stream that plays has its decoder's tags in their place.
    pub(super) fn stream_collection(&mut self, streams: &gst::StreamCollection) {
        let several = streams.len() > 1;
        if self.has_pending_gapless() {
            self.queued_several_streams = several;
        } else {
            self.gapless.lock().several_streams = several;
        }
        let tracks = self.told_tracks();
        let before = std::mem::take(tracks);
        let told =
            |id: &str| (before.audio.iter().chain(&before.subtitles)).find(|track| track.id == id);
        let of = |kind| {
            streams
                .iter()
                .filter(|stream| stream.stream_type().contains(kind))
                .filter_map(|stream| {
                    let id = stream.stream_id()?.to_string();
                    let tags = stream.tags();
                    let tags = tags.as_ref();
                    let language = tags
                        .and_then(|tags| tags.get::<gst::tags::LanguageCode>())
                        .map(|language| language.get().to_owned())
                        .or_else(|| told(&id)?.language.clone());
                    let title = tags
                        .and_then(|tags| tags.get::<gst::tags::Title>())
                        .map(|title| title.get().to_owned())
                        .or_else(|| told(&id)?.title.clone());
                    Some(MediaTrack {
                        id,
                        language,
                        title,
                    })
                })
                .collect::<Vec<_>>()
        };
        let (audio, subtitles) = (of(gst::StreamType::AUDIO), of(gst::StreamType::TEXT));
        *tracks = MediaTracks {
            audio,
            subtitles,
            chapters: before.chapters,
            ..MediaTracks::default()
        };
    }

    /// The file's chapters.
    pub(super) fn toc(&mut self, toc: &gst::Toc) {
        fn chapters(entries: Vec<gst::TocEntry>, found: &mut Vec<Chapter>) {
            for entry in entries {
                if entry.entry_type() == gst::TocEntryType::Chapter
                    && let Some((start, _)) = entry.start_stop_times()
                    && let Ok(start) = u64::try_from(start)
                {
                    found.push(Chapter {
                        start_millis: start / 1_000_000,
                        title: (entry.tags()).and_then(|tags| {
                            tags.get::<gst::tags::Title>()
                                .map(|title| title.get().to_owned())
                        }),
                    });
                }
                chapters(entry.sub_entries(), found);
            }
        }
        let mut found = Vec::new();
        chapters(toc.entries(), &mut found);
        found.sort_by_key(|chapter| chapter.start_millis);
        self.told_tracks().chapters = found;
    }

    /// The decoder plays other streams from here on.
    pub(super) fn streams_selected(&mut self, selected: &gst::message::StreamsSelected) {
        let playing = |kind| {
            selected
                .streams()
                .find(|stream| stream.stream_type().contains(kind))
                .and_then(|stream| stream.stream_id().map(|id| id.to_string()))
        };
        let tracks = self.told_tracks();
        tracks.audio_playing = playing(gst::StreamType::AUDIO);
        tracks.subtitle_playing = playing(gst::StreamType::TEXT);
        if !selected
            .streams()
            .any(|stream| stream.stream_type().contains(gst::StreamType::VIDEO))
        {
            self.picture_state.lock().size = None;
        }
    }

    pub(super) fn gapless(&self) -> Option<&Arc<Mutex<GaplessPlayback>>> {
        self.native.as_ref().map(|_| &self.gapless)
    }

    pub(super) fn has_pending_gapless(&self) -> bool {
        self.gapless.lock().pending.is_some()
    }

    #[cfg(test)]
    pub(super) fn audio_output(&self) -> Option<gst::Element> {
        self.output()
    }

    #[cfg(test)]
    pub(super) fn has_or_targets_state(&self, state: gst::State) -> bool {
        self.native.as_ref().is_some_and(|(pipeline, _)| {
            let (result, current, pending) = pipeline.state(gst::ClockTime::ZERO);
            result.is_ok() && (current == state || pending == state)
        })
    }

    pub(super) fn buffering_percent(&self) -> Option<u8> {
        self.buffering_percent.get()
    }

    pub(super) fn is_playing(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(|(pipeline, _)| pipeline.current_state() == gst::State::Playing)
    }

    pub(super) fn log_output_timing(&self) {
        let Some((pipeline, _)) = &self.native else {
            return;
        };
        let Some(output) = self.output() else {
            return;
        };
        let sink = if output.find_property("last-sample").is_some() {
            Some(output.clone())
        } else {
            output.downcast_ref::<gst::Bin>().and_then(|bin| {
                bin.iterate_recurse()
                    .find(|element| element.find_property("last-sample").is_some())
            })
        };
        let sample = sink
            .as_ref()
            .and_then(|sink| sink.property::<Option<gst::Sample>>("last-sample"));
        let stats = sink
            .as_ref()
            .filter(|sink| sink.find_property("stats").is_some())
            .map(|sink| sink.property::<gst::Structure>("stats"));
        let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
        let output_state = sink.as_ref().map(|sink| sink.state(gst::ClockTime::ZERO));
        debug!(
            clock_time_millis = pipeline.clock().map(|clock| clock.time().mseconds()),
            base_time_millis = pipeline.base_time().map(|time| time.mseconds()),
            rendered_buffers = stats
                .as_ref()
                .and_then(|stats| stats.get::<u64>("rendered").ok()),
            last_buffer_pts_millis = sample
                .as_ref()
                .and_then(|sample| sample.buffer())
                .and_then(|buffer| buffer.pts())
                .map(|time| time.mseconds()),
            ?current,
            ?pending,
            output_current = ?output_state.as_ref().map(|state| state.1),
            output_pending = ?output_state.as_ref().map(|state| state.2),
            output_factory = sink.as_ref().and_then(|sink| sink.factory()).map(|factory| factory.name().to_string()),
            "GStreamer output timing"
        );
    }

    pub(super) fn set_buffering(
        &self,
        percent: u8,
        mode: gst::BufferingMode,
    ) -> Result<(), BackendFailure> {
        let was_buffering = self.is_buffering();
        self.buffering_percent.set(Some(percent));
        if mode == gst::BufferingMode::Live {
            self.live.set(true);
        }
        if was_buffering != self.is_buffering() && self.requested_state.get() == gst::State::Playing
        {
            self.apply_requested_state()?;
        }
        Ok(())
    }

    /// Named before it joins a bin: GStreamer refuses to rename a parented element, and
    /// autoaudiosink names its device sink after it.
    fn audio_output_name(&self) -> String {
        format!("{}-audio-output", self.name)
    }

    pub(super) fn owns_audio_output(&self, name: &str) -> bool {
        let prefix = self.audio_output_name();
        name == prefix || name.starts_with(&format!("{prefix}-"))
    }

    pub(super) fn segment_done(&self, seqnum: gst::Seqnum) {
        let mut segment = self.segment.lock();
        // Some parsers use a fresh sequence number for SEGMENT_DONE.
        if segment.seek.is_some_and(|seek| seqnum >= seek) {
            segment.done = true;
        }
    }

    pub(super) fn take_segment_done(&self) -> bool {
        std::mem::take(&mut self.segment.lock().done)
    }

    pub(super) fn continue_segment(
        &self,
        next: Option<&PreparedStream>,
    ) -> Result<(), BackendFailure> {
        let (start, end, flags) = if let Some(next) = next {
            *self.queued_loudness.lock() = next.loudness.clone();
            let flags = if next.end_millis().is_some() {
                gst::SeekFlags::ACCURATE | gst::SeekFlags::SEGMENT
            } else {
                gst::SeekFlags::ACCURATE
            };
            (next.start_millis(), next.end_millis(), flags)
        } else {
            // An empty non-segment seek drains the tail and delivers EOS.
            let end = self
                .clock()
                .end_millis()
                .ok_or("No bounded segment to finish")?;
            (end, Some(end), gst::SeekFlags::ACCURATE)
        };
        self.seek_segment(start, end, flags, next.is_some())
    }

    pub(super) fn physical_seek_target(&self, millis: u64) -> u64 {
        self.clock().physical_seek(millis)
    }
    pub(super) fn logical_position(&self, millis: u64) -> u64 {
        self.clock().logical_position(millis)
    }
    pub(super) fn logical_duration(&self, millis: u64) -> u64 {
        self.clock().logical_duration(millis)
    }
    pub(super) fn fixed_duration(&self) -> Option<u64> {
        self.clock().fixed_duration()
    }

    pub(super) fn activate_stream(&mut self, stream: &PreparedStream) {
        self.current_stream = Some(stream.clone());
        *self.queued_loudness.lock() = stream.loudness.clone();
        // A part of the same file tells of nothing again.
        let queued = std::mem::take(&mut self.queued_tracks);
        let several = std::mem::take(&mut self.queued_several_streams);
        if self.tracks_of != stream.uri() {
            self.tracks = queued;
            self.gapless.lock().several_streams = several;
            self.tracks_of = stream.uri().to_owned();
        }
    }

    pub(super) fn has_session(&self) -> bool {
        self.id.is_some()
    }

    /// The output takes one stream: one that passes undecoded, which nothing overlaps or
    /// fades, and after which the next item queues on the same player.
    pub(super) fn takes_one_stream(&self) -> bool {
        self.bitstream_format().is_some()
    }

    /// The format of the stream that passes undecoded, while one does.
    pub(super) fn bitstream_format(&self) -> Option<gst::Caps> {
        match &self.mode {
            OutputMode::Released { undecoded, .. } => undecoded.clone(),
            OutputMode::Graph | OutputMode::Direct(_) => self.passing.lock().clone(),
        }
    }

    pub(super) fn direct_device(&self) -> Option<&Arc<dyn DirectDevice>> {
        match &self.mode {
            OutputMode::Direct(device) => Some(device),
            _ => None,
        }
    }

    fn output(&self) -> Option<gst::Element> {
        self.output_session.output()
    }

    pub(super) fn message_source_is_pipeline(&self, message: &gst::Message) -> bool {
        self.native.as_ref().is_some_and(|(pipeline, _)| {
            message
                .src()
                .is_some_and(|source| source == pipeline.upcast_ref::<gst::Object>())
        })
    }

    fn initialize(&mut self) -> Result<(), BackendFailure> {
        if self.native.is_some() {
            return Ok(());
        }
        let name = &self.name;
        let pipeline = make_playbin(name)?;
        let bus = pipeline
            .bus()
            .ok_or_else(|| "GStreamer playbin did not expose a bus".to_string())?;
        self.video_sink = self
            .picture
            .as_ref()
            .and_then(|picture| match picture.host.sink() {
                Ok(sink) => Some(sink),
                Err(error) => {
                    warn!(%error, "The host gave no picture output");
                    None
                }
            });
        configure_playbin(&pipeline, self.video_sink.as_ref(), &self.played);
        if let Some(pad) = self
            .video_sink
            .as_ref()
            .and_then(|sink| sink.static_pad("sink"))
        {
            let (state, inputs) = (Arc::clone(&self.picture_state), self.inputs.clone());
            let feed = Arc::clone(self.feed());
            let probed = gst::PadProbeType::EVENT_DOWNSTREAM
                | gst::PadProbeType::EVENT_UPSTREAM
                | gst::PadProbeType::BUFFER;
            pad.add_probe(probed, move |pad, info| {
                if info.buffer().is_some() {
                    // A picture that comes before any of its player's sound is heard waits
                    // for it, as on an output that is its own clock.
                    while feed.sound_unheard()
                        && !pad.pad_flags().contains(gst::PadFlags::FLUSHING)
                        && (pad.parent_element())
                            .is_some_and(|sink| sink.current_state() == gst::State::Playing)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    time_picture(pad, &state, &feed);
                    return gst::PadProbeReturn::Ok;
                }
                let Some(event) = info.event().cloned() else {
                    return gst::PadProbeReturn::Ok;
                };
                let mut state = state.lock();
                match event.view() {
                    // The sink is handed the picture's time later rather than told to wait
                    // longer with its offset: its sink class drops every frame that comes
                    // earlier than its offset after the stream started. What it tells the
                    // decoder of a late picture goes back in the stream's own time, as a
                    // pad's offset has it.
                    gst::EventView::Qos(_) => {
                        let mut event = event;
                        let qos = event.make_mut();
                        qos.set_running_time_offset(qos.running_time_offset() - state.delay);
                        info.data = Some(gst::PadProbeData::Event(event));
                        return gst::PadProbeReturn::Ok;
                    }
                    gst::EventView::Segment(segment) => {
                        let mut later = segment.segment().clone();
                        let _ = later.offset_running_time(state.delay);
                        state.segment = Some(event.clone());
                        info.data = Some(gst::PadProbeData::Event(
                            gst::event::Segment::builder(&later)
                                .seqnum(event.seqnum())
                                .build(),
                        ));
                        return gst::PadProbeReturn::Ok;
                    }
                    gst::EventView::StreamStart(_) => state.turned = false,
                    gst::EventView::Tag(tags) => {
                        if let Some(orientation) = tags.tag().get::<gst::tags::ImageOrientation>() {
                            state.turned = orientation.get().ends_with("-90")
                                || orientation.get().ends_with("-270");
                        }
                    }
                    gst::EventView::Caps(caps) => state.size = picture_size(caps.caps()),
                    _ => return gst::PadProbeReturn::Ok,
                }
                drop(state);
                let _ = inputs.send(WorkerInput::Wake);
                gst::PadProbeReturn::Ok
            });
        }
        let (slot, inputs) = (self.slot, self.inputs.clone());
        let (session, last_error) = (Arc::clone(&self.session), Arc::clone(&self.last_error));
        let (feed, player) = (Arc::clone(self.feed()), pipeline.downgrade());
        let (played, gapless, undecoded) = (
            Arc::clone(&self.played),
            Arc::clone(&self.gapless),
            Arc::clone(&self.undecoded),
        );
        bus.set_sync_handler(move |_, message| {
            // The first error names the cause: an element that fails to start posts its own,
            // then the base class posts a generic one.
            if message.type_() == gst::MessageType::Error {
                last_error.lock().get_or_insert_with(|| message.clone());
            }
            // Whether the sound the player reads passes undecoded is known as the decoder takes
            // its streams in, before it can have read them all: a stream shorter than the
            // decoder's queue finishes reading before its first block reaches the output.
            if let gst::MessageView::StreamCollection(collection) = message.view() {
                let streams = collection.stream_collection();
                let passes = {
                    let played = played.lock();
                    played_streams(&streams, played.picture, &played.tracks)
                }
                .iter()
                .filter(|stream| stream.stream_type().contains(gst::StreamType::AUDIO))
                .filter_map(|stream| stream.caps())
                .any(|caps| {
                    (undecoded.lock().as_ref())
                        .is_some_and(|undecoded| caps.can_intersect(&undecoded.caps()))
                });
                gapless.lock().one_stream = passes;
            }
            // The player's sink has a stream's start or its end before the output has played
            // up to it: the feed passes the word on once the output has.
            if matches!(
                message.type_(),
                gst::MessageType::StreamStart | gst::MessageType::Eos
            ) && message.src().is_some_and(|source| {
                player
                    .upgrade()
                    .is_some_and(|player| source == player.upcast_ref::<gst::Object>())
            }) && feed.hold(message)
            {
                return gst::BusSyncReply::Drop;
            }
            let id = session.load(Ordering::Acquire);
            if id != 0 {
                let _ = inputs.send(WorkerInput::Bus(slot, PipelineId(id), message.clone()));
            }
            gst::BusSyncReply::Drop
        });
        let certificate_policy = Arc::clone(&self.trust_invalid_certificate);
        configure_sources(&pipeline, move || certificate_policy.load(Ordering::SeqCst));
        let (draining, following) = (Arc::clone(&self.draining), Arc::clone(&self.following));
        uri_decoder(&pipeline)?.connect_pad_added(move |_, output| {
            // While draining, pass on the end that uridecodebin3 drops at decodebin3's output.
            let Some(ends) = output
                .downcast_ref::<gst::GhostPad>()
                .and_then(|output| output.target())
                .and_then(|target| target.downcast::<gst::GhostPad>().ok())
                .and_then(|target| target.internal())
            else {
                return;
            };
            let (output, draining, following) = (
                output.downgrade(),
                Arc::clone(&draining),
                Arc::clone(&following),
            );
            let events = gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::EVENT_FLUSH;
            ends.add_probe(events, move |_, info| {
                let Some(event) = info.event().map(|event| event.type_()) else {
                    return gst::PadProbeReturn::Ok;
                };
                let mut following = following.lock();
                match (event, *following) {
                    (gst::EventType::Eos, Following::Open) => *following = Following::Ended,
                    // A queued stream that starts, or a seek, plays on past the end.
                    (gst::EventType::StreamStart | gst::EventType::FlushStop, Following::Ended) => {
                        *following = Following::Open;
                    }
                    _ => {}
                }
                drop(following);
                if event == gst::EventType::Eos
                    && draining.load(Ordering::Acquire)
                    && let Some(peer) = output.upgrade().and_then(|output| output.peer())
                {
                    peer.send_event(gst::event::Eos::new());
                }
                gst::PadProbeReturn::Ok
            });
        });

        let source_headers = Arc::clone(&self.source_headers);
        pipeline.connect("source-setup", false, move |values| {
            let pipeline = values[0].get::<gst::Bin>().expect("playbin source owner");
            if let Some(source) = values[1].get::<gst::Element>().ok() {
                apply_source_headers(&source, &source_headers);
            }
            if let Some(decoder) = pipeline.iterate_recurse().find(|element| {
                element
                    .factory()
                    .is_some_and(|factory| factory.name() == "decodebin3")
            }) && decoder.current_state() < gst::State::Paused
            {
                // A fast source can send startup events before decodebin's pads
                // are active. Prepare the decoder before the source starts.
                if let Err(error) = decoder.set_state(gst::State::Paused) {
                    gst::element_error!(
                        pipeline,
                        gst::CoreError::StateChange,
                        ("Could not prepare the audio decoder: {error}")
                    );
                }
            }
            None
        });

        pipeline.connect("element-setup", false, move |values| {
            let element = values[1]
                .get::<gst::Element>()
                .expect("playbin element-setup element");
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "pulsesink")
            {
                hold_pulse_loop();
            }
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "typefind")
            {
                // Runs before the source bin's own handler, which builds the stream's path.
                element.connect("have-type", false, |values| {
                    let typefind = values[0].get::<gst::Element>().expect("have-type typefind");
                    let source =
                        typefind
                            .parent()
                            .and_downcast::<gst::Element>()
                            .filter(|parent| {
                                parent
                                    .factory()
                                    .is_some_and(|factory| factory.name() == "urisourcebin")
                            })?;
                    let caps = values[2].get::<gst::Caps>().expect("have-type caps");
                    // Lets the stream's parser read a network stream at any offset, as it
                    // reads a file, where it seeks only so: the stream is kept in a file
                    // between the source and the parser. urisourcebin puts a queue there only
                    // for a ring, and the queue keeps a file instead (below), so the ring's
                    // size is any. A source read at any offset itself, as a file is, gets no
                    // queue. The bin outlives one stream.
                    let read_anywhere = typefind
                        .static_pad("sink")
                        .is_some_and(|pad| pad.mode() == gst::PadMode::Pull);
                    let keep = !read_anywhere && seeks_by_reading_anywhere(&caps);
                    source.set_property("ring-buffer-max-size", u64::from(keep));
                    None
                });
            }
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "queue2")
                && element.property::<u64>("ring-buffer-max-size") > 0
            {
                // A ring keeps the last of the stream, yet tells the whole of what it wrote as
                // held: queue2 (GStreamer 1.28) moves no start past what the ring overwrote of
                // the range it writes. A seek back past the ring then reads overwritten bytes.
                // A file keeps every byte, and goes when the stream closes.
                element.set_property(
                    "temp-template",
                    gst::glib::tmp_dir()
                        .join("rufin-stream-XXXXXX")
                        .to_string_lossy()
                        .as_ref(),
                );
                element.set_property("ring-buffer-max-size", 0_u64);
            }
            if element.factory().is_some_and(|factory| {
                matches!(factory.name().as_str(), "queue2" | "downloadbuffer")
            }) {
                // A file that offers reads at any offset still passes on the network source's
                // "read in order" flag, and FFmpeg's demuxers then read only in order and
                // refuse every seek. What it holds or fetches again by range reads anywhere.
                element.static_pad("src").expect("queue output").add_probe(
                    gst::PadProbeType::QUERY_UPSTREAM | gst::PadProbeType::PULL,
                    |_, info| {
                        if let Some(query) = info.query_mut()
                            && let gst::QueryViewMut::Scheduling(scheduling) = query.view_mut()
                            && scheduling.has_scheduling_mode(gst::PadMode::Pull)
                        {
                            let (flags, min, max, align) = scheduling.result();
                            scheduling.set(
                                flags - gst::SchedulingFlags::SEQUENTIAL,
                                min,
                                max,
                                align,
                            );
                        }
                        gst::PadProbeReturn::Ok
                    },
                );
            }
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "qtdemux")
            {
                element.connect_pad_added(|_, pad| {
                    pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, |pad, info| {
                        if !pad.current_caps().is_some_and(|caps| {
                            caps.structure(0)
                                .is_some_and(|caps| caps.name().starts_with("audio/"))
                        }) {
                            return gst::PadProbeReturn::Ok;
                        }
                        let Some(event) = info.event_mut() else {
                            return gst::PadProbeReturn::Ok;
                        };
                        let gst::EventView::Segment(value) = event.view() else {
                            return gst::PadProbeReturn::Ok;
                        };
                        let Some(segment) = value.segment().downcast_ref::<gst::ClockTime>() else {
                            return gst::PadProbeReturn::Ok;
                        };
                        let mut query = gst::query::Segment::new(gst::Format::Time);
                        let seek_stop = if pad.query(&mut query) {
                            match query.result().2 {
                                gst::GenericFormattedValue::Time(stop) => stop,
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let end = pad
                            .query_duration::<gst::ClockTime>()
                            .into_iter()
                            .chain(seek_stop)
                            .min();
                        if let Some(end) = end
                            && segment
                                .stop()
                                .and_then(|stop| segment.to_stream_time(stop))
                                .is_some_and(|stop| stop > end)
                            && let Some(stop) = segment.position_from_stream_time(end)
                        {
                            // qtdemux can add the full AAC duration to a seek position.
                            // Keep the declared stop within the actual stream and seek bounds.
                            let mut segment = segment.clone();
                            segment.set_stop(stop);
                            event.make_mut().structure_mut().set("segment", segment);
                        }
                        gst::PadProbeReturn::Ok
                    });
                });
            }
            if element
                .factory()
                .is_some_and(|factory| factory.name() == "avdemux_iff")
            {
                element.connect_pad_added(|_, pad| {
                    // FFmpeg's DSDIFF demuxer stamps every DSD packet 0 and starts the
                    // segment after a seek at 0, while gapless switches and the position run
                    // on that time. A seek's segment starts at its target, and each buffer
                    // where the one before ended. It also tells no start time, which
                    // gstavdemux adds to a seek's target (GStreamer 1.28): any target past 0
                    // wraps round to a nanosecond before it, and 0 to no time at all, which
                    // fails the seek, as a track that starts while another plays sends. A seek
                    // to the start asks for one nanosecond, which lands on 0.
                    let times = Mutex::new((gst::ClockTime::ZERO, None::<gst::ClockTime>));
                    pad.add_probe(
                        gst::PadProbeType::BUFFER
                            | gst::PadProbeType::EVENT_DOWNSTREAM
                            | gst::PadProbeType::EVENT_UPSTREAM,
                        move |pad, info| {
                            if !pad.current_caps().is_some_and(|caps| {
                                caps.structure(0)
                                    .is_some_and(|caps| caps.name() == "audio/x-dsd")
                            }) {
                                return gst::PadProbeReturn::Ok;
                            }
                            let mut times = times.lock();
                            if let Some(gst::PadProbeData::Event(event)) = info.data.as_mut() {
                                match event.view() {
                                    gst::EventView::Seek(seek) => {
                                        let (rate, flags, start_type, start, stop_type, stop) =
                                            seek.get();
                                        let gst::GenericFormattedValue::Time(start) = start else {
                                            return gst::PadProbeReturn::Ok;
                                        };
                                        times.1 = start;
                                        if start_type == gst::SeekType::Set
                                            && start == Some(gst::ClockTime::ZERO)
                                        {
                                            *event = gst::event::Seek::builder(
                                                rate,
                                                flags,
                                                start_type,
                                                gst::GenericFormattedValue::Time(Some(
                                                    gst::ClockTime::from_nseconds(1),
                                                )),
                                                stop_type,
                                                stop,
                                            )
                                            .seqnum(event.seqnum())
                                            .build();
                                        }
                                    }
                                    gst::EventView::Segment(value) => {
                                        let Some(segment) =
                                            value.segment().downcast_ref::<gst::ClockTime>()
                                        else {
                                            return gst::PadProbeReturn::Ok;
                                        };
                                        let mut segment = segment.clone();
                                        if let Some(target) = times.1.take() {
                                            segment.set_start(target);
                                            segment.set_time(target);
                                            segment.set_position(target);
                                            *event = gst::event::Segment::builder(&segment)
                                                .seqnum(event.seqnum())
                                                .build();
                                        }
                                        times.0 = segment.start().unwrap_or_default();
                                    }
                                    _ => {}
                                }
                            } else if let Some(buffer) = info.buffer_mut()
                                && let Some(duration) = buffer.duration()
                            {
                                buffer.make_mut().set_pts(times.0);
                                times.0 += duration;
                            }
                            gst::PadProbeReturn::Ok
                        },
                    );
                });
            }
            if let Some(factory) = element.factory()
                && factory.klass().split('/').any(|class| class == "Decoder")
            {
                debug!(decoder = %factory.name(), "GStreamer decoder selected");
                if matches!(factory.name().as_str(), "avdec_wmav1" | "avdec_wmav2") {
                    element
                        .static_pad("sink")
                        .expect("WMA decoder input")
                        .add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, |pad, info| {
                            let Some(event) = info.event() else {
                                return gst::PadProbeReturn::Ok;
                            };
                            let gst::EventView::StreamStart(start) = event.view() else {
                                return gst::PadProbeReturn::Ok;
                            };
                            let Some(mut caps) = pad.current_caps() else {
                                return gst::PadProbeReturn::Ok;
                            };
                            if !start
                                .stream()
                                .and_then(|stream| stream.caps())
                                .is_some_and(|next| caps.can_intersect(&next))
                            {
                                return gst::PadProbeReturn::Ok;
                            }
                            // FFmpeg's WMA flush keeps overlap samples from the old file.
                            // Changed caps make its normal set_format reopen the codec.
                            caps.make_mut()
                                .set("rufin-stream-start", event.seqnum().into_glib());
                            if !pad.send_event(gst::event::Caps::new(&caps)) {
                                gst::element_error!(
                                    pad.parent_element().expect("WMA decoder owner"),
                                    gst::CoreError::Negotiation,
                                    ("Could not reset the WMA decoder")
                                );
                            }
                            gst::PadProbeReturn::Ok
                        });
                }
                if factory.name() == "flacdec" {
                    // Headers are already read from caps. Their duplicate buffers
                    // shift the reused decoder's queued frame timestamps.
                    element
                        .static_pad("sink")
                        .expect("FLAC decoder input")
                        .add_probe(
                            gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST,
                            |pad, info| {
                                if !pad.current_caps().is_some_and(|caps| {
                                    caps.structure(0)
                                        .is_some_and(|caps| caps.has_field("streamheader"))
                                }) {
                                    return gst::PadProbeReturn::Ok;
                                }
                                match info.data.as_mut() {
                                    Some(gst::PadProbeData::Buffer(buffer))
                                        if buffer.flags().contains(gst::BufferFlags::HEADER) =>
                                    {
                                        gst::PadProbeReturn::Drop
                                    }
                                    Some(gst::PadProbeData::BufferList(list)) => {
                                        list.make_mut().foreach_mut(|buffer, _| {
                                            std::ops::ControlFlow::Continue(
                                                (!buffer
                                                    .flags()
                                                    .contains(gst::BufferFlags::HEADER))
                                                .then_some(buffer),
                                            )
                                        });
                                        if list.is_empty() {
                                            gst::PadProbeReturn::Drop
                                        } else {
                                            gst::PadProbeReturn::Ok
                                        }
                                    }
                                    _ => gst::PadProbeReturn::Ok,
                                }
                            },
                        );
                }
            }
            None
        });

        self.native = Some((pipeline, bus));
        Ok(())
    }

    fn connect_about_to_finish(
        &mut self,
        id: PipelineId,
        slot: Slot,
        shared: Arc<Mutex<SharedBackendState>>,
    ) {
        let element = &self.native.as_ref().expect("initialized playbin").0;
        let pipeline = element.downgrade();
        let queued_loudness = Arc::clone(&self.queued_loudness);
        let gapless = Arc::clone(&self.gapless);
        let certificate_policy = Arc::clone(&self.trust_invalid_certificate);
        let played = Arc::clone(&self.played);
        let following = Arc::clone(&self.following);
        let source_headers = Arc::clone(&self.source_headers);
        let inputs = self.inputs.clone();
        self.about_to_finish_id = Some(element.connect("about-to-finish", false, move |_| {
            let pipeline = pipeline.upgrade()?;
            if let Some(next) = handle_about_to_finish(&shared, &gapless, slot, id) {
                let queued = queue_following_stream(
                    &pipeline,
                    &following,
                    &queued_loudness,
                    &certificate_policy,
                    &played,
                    &source_headers,
                    &next,
                );
                let mut gapless = gapless.lock();
                if queued {
                    gapless.queued = gapless.pending.as_ref().map(|pending| pending.run);
                } else {
                    gapless.pending = None;
                }
            }
            // Deferred preloads and next-track requests are finished by the worker.
            let _ = inputs.send(WorkerInput::Wake);
            None
        }));
    }

    pub(super) fn configure_audio(
        &mut self,
        settings: &BackendAudioSettings,
    ) -> Result<(), BackendFailure> {
        if self.current_stream.is_none() {
            return Ok(());
        }
        // It configures the output as it holds it again.
        if let OutputMode::Released { .. } = self.mode {
            return Ok(());
        }
        self.set_lock_delay(Duration::ZERO)?;
        let request = self.shared.lock().processing.clone();
        let held = self.direct_device().cloned();
        match &held {
            Some(device) => self.output_session.open_held(device, settings)?,
            None => self.output_session.open(settings, request.as_ref())?,
        }
        let offered = held
            .as_ref()
            .map(|device| OutputTuple::allowed(device.tuples(), &settings.bit_perfect_left_out));
        *self.held_output.lock() = held
            .as_ref()
            .zip(offered.clone())
            .map(|(device, offered)| (offered, Arc::downgrade(device)));
        // What the output takes undecoded passes to it so from the stream's start: what the
        // receiver behind a held output decodes, and DSD; the Dolby and DTS a shared one takes,
        // where nothing would change the stream's samples. A stream that follows passes so in
        // a session of its own where its own level allows.
        let loudness = (self.current_stream.as_ref()).and_then(|stream| stream.loudness.as_ref());
        let (takes, undecoded) = match held.as_ref().zip(offered.as_ref()) {
            Some((device, offered)) => {
                let takes = held_undecoded(&**device, offered, settings);
                (Some(takes.clone()), Some(takes))
            }
            None => {
                let takes =
                    passthrough_allowed(settings, self.playback_rate, request.as_ref(), None)
                        .then(|| self.output_session.output())
                        .flatten()
                        .map(|output| shared_undecoded(&output));
                let allowed =
                    passthrough_allowed(settings, self.playback_rate, request.as_ref(), loudness);
                (takes.clone(), takes.filter(|_| allowed))
            }
        };
        let filled = |undecoded: Option<Undecoded>| undecoded.filter(|caps| !caps.is_empty());
        *self.takes.lock() = filled(takes);
        let undecoded = filled(undecoded);
        // A held output gets every stream at its own level.
        let unaltered;
        let settings = if held.is_some() {
            unaltered = BackendAudioSettings {
                loudness_normalization: LoudnessNormalization::Off,
                ..settings.clone()
            };
            &unaltered
        } else {
            settings
        };
        if let Some(graph) = self.audio_graph.as_mut() {
            graph.reconfigure(settings, self.playback_rate)?;
            if let Some(request) = request {
                self.configure_processing(&request)?;
            }
            if !self.graph_attached()? {
                self.attach_audio_graph()?;
            }
            return self.set_undecoded_format(undecoded);
        }
        let feed = Arc::downgrade(self.feed());
        let (slot, inputs, session, direct) = (
            self.slot,
            self.inputs.clone(),
            Arc::clone(&self.session),
            Arc::clone(&self.held_output),
        );
        let graph = AudioGraph::new(
            self.feed().elements(),
            settings,
            self.playback_rate,
            self.current_stream
                .as_ref()
                .and_then(|stream| stream.loudness.clone()),
            Arc::clone(&self.queued_loudness),
            Arc::clone(&self.undecoded),
            {
                let (inputs, session, direct) =
                    (inputs.clone(), Arc::clone(&session), Arc::clone(&direct));
                move |caps, lossy| {
                    if let Some(feed) = feed.upgrade() {
                        feed.stream_starts(caps, lossy);
                    }
                    // The worker learns what each stream decodes to before a held output gets
                    // it; that stream's start made its run current already.
                    if direct.lock().is_some() {
                        let id = PipelineId(session.load(Ordering::Acquire));
                        let _ = inputs.send(WorkerInput::DirectCaps(slot, id, caps.clone()));
                    }
                }
            },
            {
                let (passing, reaching) = (Arc::clone(&self.passing), Arc::clone(&self.reaching));
                move |parsed| {
                    if parsed.is_none() {
                        *reaching.lock() = None;
                    }
                    *passing.lock() = parsed;
                }
            },
            {
                let reaching = Arc::clone(&self.reaching);
                // The worker learns what reaches the output of each stream that passes
                // undecoded; the stream's start made its run current already.
                move |caps| {
                    *reaching.lock() = Some(caps.clone());
                    let id = PipelineId(session.load(Ordering::Acquire));
                    let _ = inputs.send(WorkerInput::DirectCaps(slot, id, caps.clone()));
                }
            },
        )?;
        self.watch_stream_boundaries(&graph.sink().static_pad("sink").expect("audio graph input"));
        self.audio_graph = Some(graph);
        self.attach_audio_graph()?;
        self.set_undecoded_format(undecoded)
    }

    /// Whether playbin plays to the audio graph, rather than to another output it had.
    fn graph_attached(&self) -> Result<bool, BackendFailure> {
        let sink = self
            .native()?
            .0
            .property::<Option<gst::Element>>("audio-sink");
        Ok(sink.is_some() && sink.as_ref() == self.audio_graph.as_ref().map(|graph| graph.sink()))
    }

    /// Lets go of a held output: playback here stops, and the output leaves.
    pub(super) fn release_output(&mut self) {
        if !matches!(
            self.mode,
            OutputMode::Direct(..) | OutputMode::Released { .. }
        ) {
            return;
        }
        self.stop();
        self.output_session.release_held();
        *self.held_output.lock() = None;
        self.mode = OutputMode::Graph;
        if let Some((playbin, _)) = self.native.as_ref() {
            playbin.set_property("audio-sink", None::<&gst::Element>);
        }
    }

    /// Whether the player plays to an output Rufin holds, or held before it gave it back.
    pub(super) fn plays_held(&self) -> bool {
        matches!(
            self.mode,
            OutputMode::Direct(..) | OutputMode::Released { .. }
        )
    }

    /// Where a player that gave its held output back plays on from.
    pub(super) fn released_at(&self) -> Option<gst::ClockTime> {
        match self.mode {
            OutputMode::Released { at, .. } => Some(at),
            _ => None,
        }
    }

    /// A player that gave its held output back plays on from `target` once it holds it again.
    pub(super) fn move_released(&mut self, target: gst::ClockTime) {
        if let OutputMode::Released { at, .. } = &mut self.mode {
            *at = target;
        }
    }

    /// Gives the held output back and waits paused where it is, its picture with it: the
    /// session's path to the device leaves.
    pub(super) fn give_output_back(&mut self) {
        let OutputMode::Direct(_) = &self.mode else {
            return;
        };
        self.mode = OutputMode::Released {
            undecoded: self.passing.lock().clone(),
            at: self.position().unwrap_or_default(),
        };
        self.output_session.release_held();
        *self.held_output.lock() = None;
    }

    /// Plays to `device` again, held anew, the way it played before it gave it back.
    pub(super) fn hold_output_again(
        &mut self,
        device: &Arc<dyn DirectDevice>,
        settings: &BackendAudioSettings,
    ) -> Result<(), BackendFailure> {
        let OutputMode::Released { .. } = &self.mode else {
            return Ok(());
        };
        // The session opens the output again, and locks to it, as when it first opened.
        self.mode = OutputMode::Direct(Arc::clone(device));
        self.configure_audio(settings)
    }

    fn attach_audio_graph(&self) -> Result<(), BackendFailure> {
        let graph = self.audio_graph.as_ref().expect("configured audio graph");
        self.native()?.0.set_property("audio-sink", graph.sink());
        Ok(())
    }

    /// decodebin3 stops at the parser for the streams `undecoded` names and decodes every
    /// other stream.
    fn set_undecoded_format(&self, undecoded: Option<Undecoded>) -> Result<(), BackendFailure> {
        let decoder = uri_decoder(&self.native()?.0)?;
        let mut caps = "audio/x-raw(ANY); video/x-raw(ANY)"
            .parse::<gst::Caps>()
            .expect("raw caps");
        if let Some(undecoded) = &undecoded {
            caps.merge(undecoded.caps());
        }
        decoder.set_property("caps", caps);
        *self.undecoded.lock() = undecoded;
        Ok(())
    }

    /// The pipeline waits `delay` more when it first plays, while the output plays silence: a
    /// held device locks to the stream meanwhile, and positions keep to the audio.
    fn set_lock_delay(&self, delay: Duration) -> Result<(), BackendFailure> {
        let nanos = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
        self.native()?.0.set_property("delay", nanos);
        Ok(())
    }

    /// The output locked as the pipeline first played. A pause leaves it the audio it had, which
    /// a resume plays on at once, so waiting again there only splits it from what follows.
    pub(super) fn end_lock_delay(&self) {
        let _ = self.set_lock_delay(Duration::ZERO);
    }

    /// Watches the streams that start at `pad`, the player's audio: a queued one that reaches
    /// the output another way than the one that plays, or that was removed, ends the session
    /// instead.
    fn watch_stream_boundaries(&self, pad: &gst::Pad) {
        let (undecoded, takes) = (Arc::clone(&self.undecoded), Arc::clone(&self.takes));
        let segment = Arc::clone(&self.segment);
        let shared = Arc::clone(&self.shared);
        let gapless = Arc::clone(&self.gapless);
        let (passing, direct) = (Arc::clone(&self.passing), Arc::clone(&self.held_output));
        let session = Arc::clone(&self.session);
        // The session whose first stream already passed. Its later streams are queued items.
        let started_session = AtomicU64::new(0);
        pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |pad, info| {
            let Some(event) = info.event_mut() else {
                return gst::PadProbeReturn::Ok;
            };
            let started = match event.view() {
                // The parsed format, also on decoded streams. Rufin's own CUE
                // boundaries carry no stream, so they never change the mode.
                gst::EventView::StreamStart(start) => {
                    Some(start.stream().and_then(|stream| stream.caps()))
                }
                _ => None,
            };
            if let Some(format) = started {
                // The stream that plays: this one's start reaches the routing after here.
                let playing = passing.lock().clone();
                // A short source can queue its next item before its own stream starts.
                let queued = format.is_none() || {
                    let id = session.load(Ordering::Acquire);
                    started_session.swap(id, Ordering::AcqRel) == id
                };
                let (removed, allowed) = {
                    let shared = shared.lock();
                    let gapless = gapless.lock();
                    let loudness = match (&gapless.pending, queued) {
                        (Some(pending), true) => pending.stream.loudness.clone(),
                        _ => shared
                            .current
                            .as_ref()
                            .and_then(|current| current.stream.loudness.clone()),
                    };
                    (
                        queued
                            && gapless
                                .pending
                                .as_ref()
                                .is_some_and(|pending| shared.next.as_ref() != Some(pending)),
                        // A held output plays every stream at its own level, and nothing on its
                        // way changes the samples.
                        direct.lock().is_some()
                            || passthrough_allowed(
                                &shared.settings,
                                shared.playback_rate,
                                shared.processing.as_ref(),
                                loudness.as_ref(),
                            ),
                    )
                };
                let switch = format.as_ref().is_some_and(|format| {
                    let names = |caps: &Mutex<Option<Undecoded>>| {
                        (caps.lock().as_ref())
                            .is_some_and(|caps| format.can_intersect(&caps.caps()))
                    };
                    // How it reaches the output, as decodebin3 leaves it, and how it may.
                    let (arrives, passes) = (names(&undecoded), names(&takes) && allowed);
                    match (passes, &playing) {
                        // One that arrives otherwise starts a session that takes it so.
                        _ if arrives != passes => true,
                        // DSD goes on in the session that plays the same DSD; Dolby or DTS in
                        // the one that packs the same bursts, or passes the same codec at the
                        // same rate, whatever the channel layout.
                        (true, Some(playing)) => match (dsd_format(playing), dsd_format(format)) {
                            (None, None) => {
                                audio_processing::iec61937_caps(playing)
                                    != audio_processing::iec61937_caps(format)
                            }
                            (playing, next) => playing != next,
                        },
                        // Anything else undecoded starts a session, and a decoded stream ends
                        // an undecoded one.
                        (true, None) | (false, Some(_)) => true,
                        // A decoded stream follows a decoded one through the mixer.
                        (false, None) => false,
                    }
                });
                if removed || queued && switch {
                    // Let the current song finish, then end output before a removed
                    // preload, or one for the other output mode, can reach the sink.
                    *event = gst::event::Eos::new();
                }
            }
            if matches!(event.view(), gst::EventView::Segment(_)) {
                let (starts_stream, time_reopened) = {
                    let mut segment = segment.lock();
                    (
                        segment.seek == Some(event.seqnum())
                            && std::mem::take(&mut segment.starts_stream),
                        segment.time_reopened,
                    )
                };
                if time_reopened
                    && let gst::EventView::Segment(current) = event.view()
                    && let Some(current) = current.segment().downcast_ref::<gst::ClockTime>()
                {
                    let mut current = current.clone();
                    current.set_rate(shared.lock().playback_rate);
                    *event = gst::event::Segment::builder(&current)
                        .seqnum(event.seqnum())
                        .build();
                }
                if starts_stream {
                    // A non-flushing segment seek keeps the decoder and sink. Mark
                    // the logical track boundary for gain, tags, and playback events.
                    let mut tags = Vec::new();
                    while let Some(tag) = pad.sticky_event::<gst::event::Tag>(tags.len() as u32) {
                        tags.push(tag);
                    }
                    pad.send_event(
                        gst::event::StreamStart::builder(&format!(
                            "rufin-segment-{:?}",
                            event.seqnum()
                        ))
                        .group_id(gst::GroupId::next())
                        .build(),
                    );
                    for tag in tags {
                        pad.send_event(tag);
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }

    /// Hands the player the stream it starts with.
    fn set_stream(&mut self, stream: &PreparedStream) -> Result<(), BackendFailure> {
        queue_stream(
            &self.native()?.0,
            &self.queued_loudness,
            &self.trust_invalid_certificate,
            &self.played,
            &self.source_headers,
            stream,
        );
        Ok(())
    }

    /// Hands the player the stream that follows the one it plays. False when that one has
    /// ended at the decoder, or the player is taken down: nothing is queued, and the end
    /// reaches the bus.
    pub(super) fn queue_following_stream(
        &mut self,
        stream: &PreparedStream,
    ) -> Result<bool, BackendFailure> {
        Ok(queue_following_stream(
            &self.native()?.0,
            &self.following,
            &self.queued_loudness,
            &self.trust_invalid_certificate,
            &self.played,
            &self.source_headers,
            stream,
        ))
    }

    /// The effects of the output session, where `request` is for the output it plays to.
    pub(super) fn configure_processing(
        &mut self,
        request: &ProcessingRequest,
    ) -> Result<(), BackendFailure> {
        self.output_session
            .with_tail(|tail| {
                if tail.uses_output(request.local_device.as_deref()) {
                    tail.processing.update(&request.config)?;
                    tail.processing.set_meter(request.meter)?;
                    tail.set_processing_output(&request.output);
                }
                Ok::<_, String>(())
            })
            .transpose()?;
        Ok(())
    }

    pub(super) fn processing_output(&self) -> Option<String> {
        self.output_session
            .with_tail(|tail| tail.processing_output())
    }

    /// The output gets the samples as they are: it is held, or the stream passes undecoded.
    pub(super) fn plays_unaltered(&self) -> bool {
        self.mode.plays_unaltered() || self.takes_one_stream()
    }

    /// Whether the stream the player prepared may play over one that plays in `playing`'s rate
    /// and channels. Two streams overlap only in one format, and none is converted to make an
    /// overlap: a stream in another format follows without one, and plays in its own. A lossy
    /// one on a held output, which plays no lossy stream as it is, is converted either way.
    /// What is not known yet does not refuse.
    pub(super) fn may_join(&self, playing: Option<(u32, u16)>) -> bool {
        if self.takes_one_stream() {
            return false;
        }
        let Some((own, converts)) = self.feed.get().and_then(|feed| feed.own_layout()) else {
            return true;
        };
        converts || playing.is_none_or(|playing| own == playing)
    }

    /// The rate and channels the player hands its stream to the output in, once one started.
    pub(super) fn played_layout(&self) -> Option<(u32, u16)> {
        self.feed.get().and_then(|feed| feed.played_layout())
    }

    /// Whether a stream queued behind the one that plays waits for the output to reach it.
    pub(super) fn awaits_stream_start(&self) -> bool {
        self.feed
            .get()
            .is_some_and(|feed| feed.awaits_stream_start())
    }

    /// The tuple a held output plays this player's stream in, once one started.
    pub(super) fn held_tuple(&self) -> Option<OutputTuple> {
        self.feed.get().and_then(|feed| feed.held_tuple())
    }

    /// The stream prepared to play over another plays by itself after all: at its own level,
    /// and in its own format, which the player prepares it in again from `position`.
    pub(super) fn play_alone(&self, position: u64) -> Result<(), BackendFailure> {
        self.clear_transition();
        if let Some(feed) = self.feed.get() {
            feed.set_joins(false);
        }
        self.seek_millis(position)
    }

    /// What a held output plays this player's stream as, once one started.
    pub(super) fn held_format(&self) -> Option<HeldFormat> {
        let reached = self
            .reaching
            .lock()
            .clone()
            .filter(|_| self.passing.lock().is_some());
        let Some(reached) = reached else {
            return self.held_tuple().map(|tuple| HeldFormat::Pcm { tuple });
        };
        let (offered, device) = self.held_output.lock().clone()?;
        let dop = self.shared.lock().settings.dop;
        held_kind(&*device.upgrade()?, &offered, dop, &reached).format()
    }

    /// What reaches the path to a held output: the decoded or DSD caps, or the bursts'.
    pub(super) fn held_facts(&self) -> Option<gst::Caps> {
        match self.passing.lock().is_some() {
            true => self.reaching.lock().clone(),
            false => self.feed.get().and_then(|feed| feed.decoded()),
        }
    }

    pub(super) fn set_processing_tap(&mut self, tap: Option<VisualizerTap>) {
        let key = tap.as_ref().and_then(VisualizerTap::measurement_key);
        if key == self.processing_tap_key {
            return;
        }
        if let Some((pad, probe)) = self.processing_probe.take() {
            pad.remove_probe(probe);
        }
        self.processing_tap_key = None;
        if let Some(tap) = tap
            && let Some(pad) = self.output_session.with_tail(|tail| tail.measurement_pad())
            && let Some(probe) = tap.install(&pad)
        {
            self.processing_probe = Some((pad, probe));
            self.processing_tap_key = key;
        }
    }

    pub(super) fn set_visualizer_tap(&mut self, tap: Option<VisualizerTap>) {
        self.clear_visualizer_tap();
        if let Some(tap) = tap
            && let Some(pad) = self
                .output_session
                .with_tail(|tail| tail.visualizer_pad(tap.ignore_volume))
                .flatten()
            && let Some(probe) = tap.install(&pad)
        {
            self.visualizer_probe = Some((pad, probe));
        }
    }

    pub(super) fn clear_visualizer_tap(&mut self) {
        if let Some((pad, probe)) = self.visualizer_probe.take() {
            pad.remove_probe(probe);
        }
    }

    pub(super) fn set_output_volume(&self, volume: f64, muted: bool) {
        if let Some(device) = self.direct_device() {
            // The card's own level, whether or not muted, and its mute; silence where it has
            // no mute.
            let muted_by_card = device.set_level(volume, muted);
            let silent = muted && !muted_by_card;
            self.output_session.with_held(|held| held.set_muted(silent));
        } else {
            self.output_session
                .with_tail(|tail| tail.set_output_volume(volume, muted));
        }
    }

    /// The output's volume follows the output's own time, whatever rate a stream plays at.
    pub(super) fn fade_output(&self, start: Option<f64>, target: f64, duration: Duration) {
        self.output_session
            .with_tail(|tail| tail.fade_output(start, target, duration));
    }

    pub(super) fn fade_finished(&self) -> bool {
        self.output_session.fade_finished()
    }

    pub(super) fn retarget_output(&self, target: f64, muted: bool) {
        self.output_session
            .with_tail(|tail| tail.retarget_output(target, muted));
    }

    /// Puts a player that prepared its stream into the output session: on the frame `at`,
    /// else where the mixer is.
    pub(super) fn join_output(&self, at: Option<u64>) -> Result<(), BackendFailure> {
        self.feed().attach(at)
    }

    /// Whether the player prepared its stream in another format than the session it joins
    /// plays in: it converts from here on, and what it prepared has to be made again.
    pub(super) fn converts_late(&self) -> bool {
        self.feed().converts_late()
    }

    /// Where this stream's audio ends, in its own time: its window's end or where its sound
    /// ends before the stream that follows, else its length.
    fn end(&self) -> Option<gst::ClockTime> {
        let bounded = [self.clock().end_millis(), self.out_end.get()]
            .into_iter()
            .flatten()
            .min()
            .map(gst::ClockTime::from_mseconds);
        bounded.or_else(|| self.duration())
    }

    /// What is left of the stream at `position` of a stream `duration` long, both in its
    /// own time: up to where its sound ends, when that is before its end.
    pub(super) fn remaining(&self, position: u64, duration: u64) -> u64 {
        let remaining = self.clock().remaining(position, duration);
        self.out_end
            .get()
            .map_or(remaining, |end| remaining.min(end.saturating_sub(position)))
    }

    /// Where this stream's sound ends before the one that follows, and where that one's
    /// begins when it follows on this player, both in the tracks' own time. The feed ends
    /// this stream there, and starts a stream queued on this player where its sound begins.
    pub(super) fn set_join_bounds(&self, out_end: Option<u64>, next_start: Option<u64>) {
        let clock = self.clock();
        let out_end = out_end.map(|end| clock.physical_seek(end));
        self.out_end.set(out_end);
        if let Some(feed) = self.feed.get() {
            feed.set_join(
                out_end.map(gst::ClockTime::from_mseconds),
                next_start.map(gst::ClockTime::from_mseconds),
            );
        }
    }

    /// A stream begins to play over this one from its next sample on, for `overlap` of the
    /// output's time and no longer than to this stream's end; this one fades out over the
    /// last `fade` of it. Returns the session frame the overlap starts on, where the other
    /// stream should start, and how long the overlap lasts in the output's time.
    pub(super) fn overlap(&self, overlap: Duration, fade: Duration) -> (Option<u64>, Duration) {
        self.overlap_from(None, overlap, fade)
    }

    /// The overlap a join plans: it ends where this stream's sound does and starts `overlap`
    /// before that, however early it is set up, or from the next sample on once that passed.
    pub(super) fn planned_overlap(
        &self,
        overlap: Duration,
        fade: Duration,
    ) -> (Option<u64>, Duration) {
        let lasts = gst::ClockTime::try_from(overlap.mul_f64(self.playback_rate)).ok();
        let from = self
            .end()
            .zip(lasts)
            .map(|(end, lasts)| end.saturating_sub(lasts));
        self.overlap_from(from, overlap, fade)
    }

    fn overlap_from(
        &self,
        from: Option<gst::ClockTime>,
        overlap: Duration,
        fade: Duration,
    ) -> (Option<u64>, Duration) {
        let Some(graph) = self.audio_graph.as_ref() else {
            return (None, overlap);
        };
        let (start, lasts) = graph.overlap(
            from,
            overlap.mul_f64(self.playback_rate),
            fade.mul_f64(self.playback_rate),
            self.end(),
        );
        let feed = self.feed.get();
        if let Some(feed) = feed {
            feed.nothing_follows();
        }
        (
            feed.and_then(|feed| feed.frame_at(start)),
            Duration::from(lasts).div_f64(self.playback_rate),
        )
    }

    /// Whether the output took the first frame of the stream this player hands to the mixer,
    /// where it hands one on.
    pub(super) fn reached_output(&self) -> bool {
        (self.feed.get()).is_none_or(|feed| feed.reached_output())
    }

    /// The fade-in that waits at this player's start lasts no longer than `duration` of the
    /// output's time.
    pub(super) fn fit_fade_in(&self, duration: Duration) {
        if let (Some(graph), Ok(duration)) = (
            &self.audio_graph,
            gst::ClockTime::try_from(duration.mul_f64(self.playback_rate)),
        ) {
            graph.fit_fade_in(duration);
        }
    }

    /// The fade-in that waits at this player's start lasts `duration` of the output's time.
    pub(super) fn retime_fade_in(&self, duration: Duration) {
        if let (Some(graph), Ok(duration)) = (
            &self.audio_graph,
            gst::ClockTime::try_from(duration.mul_f64(self.playback_rate)),
        ) {
            graph.retime_fade_in(duration);
        }
    }

    /// The stream's time an overlap that starts now starts at: what the player has handed on
    /// lies ahead of what is heard, and a stream joins behind it.
    pub(super) fn joins_at(&self) -> Option<gst::ClockTime> {
        let ahead = self
            .audio_graph
            .as_ref()
            .filter(|_| self.sounds())
            .map(AudioGraph::transition_frontier)
            .filter(|ahead| !ahead.is_zero());
        ahead.or_else(|| self.position())
    }

    /// The gain of the stream that plays moves to what `loudness` gives; a stream on an
    /// output that takes its samples as they are has no gain.
    pub(super) fn set_loudness(&mut self, loudness: Option<TrackLoudness>) {
        if let Some(stream) = self.current_stream.as_mut() {
            stream.loudness = loudness.clone();
        }
        if !self.plays_unaltered()
            && let Some(graph) = &self.audio_graph
        {
            graph.ramp_loudness(loudness);
        }
    }

    /// Whether a picture plays with the sound.
    pub(super) fn shows_picture(&self) -> bool {
        self.video_sink.is_some() && self.played.lock().picture
    }

    /// Whether the player was asked to hold its stream, prepared, rather than to play it.
    pub(super) fn holds_prepared(&self) -> bool {
        self.requested_state.get() == gst::State::Paused
    }

    /// The level the transition fade has this player's stream at.
    pub(super) fn transition_level(&self) -> f64 {
        self.audio_graph
            .as_ref()
            .map_or(1.0, AudioGraph::transition_level)
    }

    /// Whether the player's stream sounds: it plays, and its feed is in the mixer.
    pub(super) fn sounds(&self) -> bool {
        self.is_playing() && self.feed.get().is_some_and(|feed| feed.is_attached())
    }

    /// The stream plays at its own level again: a transition that did not happen left its
    /// fade on it.
    pub(super) fn clear_transition(&self) {
        if let Some(graph) = &self.audio_graph {
            graph.clear_transition();
        }
    }

    pub(super) fn transition_finished(&self) -> bool {
        self.audio_graph
            .as_ref()
            .and_then(AudioGraph::transition_end)
            .is_some_and(|end| self.position().is_some_and(|position| position >= end))
    }

    pub(super) fn set_held(&self, held: bool) -> Result<(), BackendFailure> {
        if self.held.replace(held) != held && self.requested_state.get() == gst::State::Playing {
            self.apply_requested_state()?;
        }
        Ok(())
    }

    /// An error failed the state change under way. GStreamer then ignores the outputs'
    /// preroll, so the change never completes.
    pub(super) fn state_change_failed(&self) -> bool {
        self.native.as_ref().is_some_and(|(pipeline, _)| {
            let (result, _, pending) = pipeline.state(gst::ClockTime::ZERO);
            result.is_err() && pending != gst::State::VoidPending
        })
    }

    /// Ends output with the current item's own end. A failed queued URI stays pending in
    /// uridecodebin3, which then keeps that end from the output.
    pub(super) fn drain(&self) -> Result<(), BackendFailure> {
        self.draining.store(true, Ordering::Release);
        let (pipeline, _) = self.native()?;
        let outputs = uri_decoder(pipeline)?.src_pads();
        let session = Arc::clone(&self.session);
        let id = session.load(Ordering::Acquire);
        // The end can pass before the failure. decodebin3's output then shows it, once the
        // probe that saw it is done: it holds that stream's lock, which waits for the
        // streaming thread, and a paused output blocks that thread.
        pipeline.call_async(move |_| {
            for output in outputs {
                let Some(target) = output
                    .downcast_ref::<gst::GhostPad>()
                    .and_then(|output| output.target())
                else {
                    continue;
                };
                let ended = target
                    .downcast_ref::<gst::GhostPad>()
                    .and_then(|target| target.internal())
                    .is_some_and(|stream| {
                        let _stream = stream.stream_lock();
                        target.pad_flags().contains(gst::PadFlags::EOS)
                    });
                if ended
                    && session.load(Ordering::Acquire) == id
                    && let Some(peer) = output.peer()
                {
                    peer.send_event(gst::event::Eos::new());
                }
            }
        });
        Ok(())
    }

    pub(super) fn draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    pub(super) fn recover_clock(&self) -> Result<(), BackendFailure> {
        let (pipeline, _) = self.native()?;
        if pipeline.current_state() == gst::State::Playing {
            pipeline
                .set_state(gst::State::Paused)
                .map_err(|error| error.to_string())?;
            self.apply_requested_state()?;
        }
        Ok(())
    }

    pub(super) fn recalculate_latency(&self) {
        if let Some((pipeline, _)) = &self.native {
            let _ = pipeline
                .downcast_ref::<gst::Bin>()
                .expect("playbin is a bin")
                .recalculate_latency();
        }
    }

    pub(super) fn set_state(
        &self,
        state: gst::State,
    ) -> Result<gst::StateChangeSuccess, BackendFailure> {
        self.requested_state.set(state);
        self.apply_requested_state()
    }

    pub(super) fn is_buffering(&self) -> bool {
        !self.live.get()
            && self
                .buffering_percent
                .get()
                .is_some_and(|percent| percent < 100)
    }

    fn apply_requested_state(&self) -> Result<gst::StateChangeSuccess, BackendFailure> {
        let requested = self.requested_state.get();
        let waiting = requested == gst::State::Playing
            && (self.is_buffering() || self.held.get() && !self.live.get());
        let seeking = self.seek_in_progress();
        let state = if waiting || seeking {
            gst::State::Paused
        } else {
            requested
        };
        let (pipeline, _) = self.native()?;
        self.last_error.lock().take();
        // The output holds or plays with the player, told before the player is: a stream that
        // plays can reach its end before the player's state change returns, and the output
        // would never play it. A player that prepared its stream apart from the mixer joins
        // as it plays.
        if state == gst::State::Playing {
            self.feed().attach(None)?;
        }
        self.feed().set_running(state == gst::State::Playing)?;
        let result = pipeline.set_state(state).map_err(|error| {
            self.last_error
                .lock()
                .take()
                .and_then(|message| {
                    let output = self.audio_output_factory();
                    gstreamer_playback_error(
                        &message,
                        &format!("state change to {state:?}"),
                        output.as_deref(),
                    )
                })
                .unwrap_or_else(|| {
                    let output = self
                        .audio_output_factory()
                        .unwrap_or_else(|| "unconfigured".to_string());
                    error!(?state, audio_sink = %output, %error, "GStreamer state change failed");
                    BackendFailure::new("Could not play this track")
                })
        })?;
        if result == gst::StateChangeSuccess::NoPreroll {
            self.live.set(true);
            if waiting {
                return self.apply_requested_state();
            }
        }
        if state == gst::State::Playing
            && let Some(graph) = &self.audio_graph
        {
            graph.heard();
        }
        // A prepared handoff must wait for Playing, even if pausing to refill
        // completed synchronously.
        if seeking || waiting && !self.live.get() {
            Ok(gst::StateChangeSuccess::Async)
        } else {
            Ok(result)
        }
    }

    pub(super) fn stop(&mut self) {
        let retired = self.has_session();
        *self.following.lock() = Following::Closed;
        if let Some(handler_id) = self.about_to_finish_id.take() {
            self.native
                .as_ref()
                .expect("connected playbin")
                .0
                .disconnect(handler_id);
        }
        self.clear_visualizer_tap();
        self.set_processing_tap(None);
        // A player that is still setting up its stream settles first. playsink, through
        // GStreamer 1.28, aborts the process when it is stopped while one of its threads
        // still links a stream's outputs: its state change resets the pads its stream
        // synchronizer numbers while that thread asks for the next one. The changes that
        // close this are on GStreamer's main branch only ("playsink: Don't modify pad
        // pointers outside lock", "playsink: Re-work reconfiguration locking"). A player
        // that has not settled within the wait has a stream that is not arriving, and
        // nothing left to link.
        const SETTLE_WAIT: gst::ClockTime = gst::ClockTime::from_seconds(1);
        if let Some((pipeline, _)) = self.native.as_ref()
            && pipeline.state(gst::ClockTime::ZERO).0 == Ok(gst::StateChangeSuccess::Async)
        {
            let _ = pipeline.state(SETTLE_WAIT);
        }
        // The feed leaves the mixer first: nothing then waits on the output for the player.
        if let Some(feed) = self.feed.get() {
            feed.close();
        }
        if let Some((pipeline, _)) = self.native.as_ref() {
            let _ = pipeline.set_state(gst::State::Null);
        }
        self.id = None;
        self.session.store(0, Ordering::Release);
        self.initial_stream_started = false;
        self.current_stream = None;
        *self.queued_loudness.lock() = None;
        *self.gapless.lock() = GaplessPlayback::default();
        *self.segment.lock() = SegmentPlayback::default();
        self.buffering_percent.set(None);
        *self.picture_state.lock() = PictureState::default();
        self.requested_state.set(gst::State::Null);
        self.live.set(false);
        self.held.set(false);
        self.draining.store(false, Ordering::Release);
        self.out_end.set(None);
        *self.following.lock() = Following::Open;
        *self.passing.lock() = None;
        *self.reaching.lock() = None;
        if let Some(graph) = self.audio_graph.as_mut() {
            graph.clear_stream();
        }
        if retired {
            process_memory::request_reclaim();
        }
    }

    pub(super) fn seek_millis(&self, millis: u64) -> Result<(), BackendFailure> {
        self.seek_physical_millis(self.clock().physical_seek(millis))
    }

    pub(super) fn seek_physical_millis(&self, millis: u64) -> Result<(), BackendFailure> {
        let mut flags = gst::SeekFlags::FLUSH;
        // An accurate seek reads everything between the last place the parser knows and
        // the target. FLAC frames carry their own position, so a FLAC parser that reads at
        // any offset finds the target by bisection and starts on the same sample.
        if !self.flac_parser_reads_anywhere() {
            flags |= gst::SeekFlags::ACCURATE;
        }
        let end = self
            .current_stream
            .as_ref()
            .filter(|stream| stream.time_offset_millis().is_none())
            .and_then(|_| self.clock().end_millis());
        if end.is_some() {
            flags |= gst::SeekFlags::SEGMENT;
        }
        self.seek_segment(millis, end, flags, false)
    }

    fn seek_segment(
        &self,
        millis: u64,
        end: Option<u64>,
        flags: gst::SeekFlags,
        starts_stream: bool,
    ) -> Result<(), BackendFailure> {
        let start = gst::ClockTime::try_from(Duration::from_millis(
            end.map_or(millis, |end| millis.min(end)),
        ))
        .map_err(|_| "Seek position exceeds the GStreamer clock range".to_string())?;
        let end = end
            .map(|millis| gst::ClockTime::try_from(Duration::from_millis(millis)))
            .transpose()
            .map_err(|_| "Segment end exceeds the GStreamer clock range".to_string())?;
        let event = gst::event::Seek::new(
            self.playback_rate,
            flags,
            gst::SeekType::Set,
            start,
            if end.is_some() {
                gst::SeekType::Set
            } else {
                gst::SeekType::None
            },
            end,
        );
        *self.segment.lock() = SegmentPlayback {
            seek: Some(event.seqnum()),
            done: false,
            starts_stream,
            time_reopened: self
                .current_stream
                .as_ref()
                .is_some_and(|stream| stream.time_offset_millis().is_some()),
            progress: if flags.contains(gst::SeekFlags::FLUSH) {
                SeekProgress::Pausing(event.clone())
            } else {
                SeekProgress::Ready
            },
        };
        if flags.contains(gst::SeekFlags::FLUSH) {
            let result = self
                .native()?
                .0
                .set_state(gst::State::Paused)
                .map_err(|error| error.to_string());
            match result {
                Ok(gst::StateChangeSuccess::NoPreroll) => self.live.set(true),
                Err(error) => {
                    self.segment.lock().progress = SeekProgress::Ready;
                    return Err(error.into());
                }
                _ => {}
            }
            self.complete_seek()?;
            return Ok(());
        }
        self.native()?
            .0
            .send_event(event)
            .then_some(())
            .ok_or_else(|| "GStreamer segment seek failed".into())
    }

    fn flac_parser_reads_anywhere(&self) -> bool {
        self.native.as_ref().is_some_and(|(pipeline, _)| {
            pipeline
                .downcast_ref::<gst::Bin>()
                .expect("playbin is a bin")
                .iterate_recurse()
                .into_iter()
                .flatten()
                .any(|element| {
                    element
                        .factory()
                        .is_some_and(|factory| factory.name() == "flacparse")
                        && element
                            .static_pad("sink")
                            .is_some_and(|pad| pad.mode() == gst::PadMode::Pull)
                })
        })
    }

    pub(super) fn seek_in_progress(&self) -> bool {
        !matches!(self.segment.lock().progress, SeekProgress::Ready)
    }

    pub(super) fn has_prerolled(&self) -> bool {
        let Some((pipeline, _)) = &self.native else {
            return false;
        };
        let (result, current, pending) = pipeline.state(gst::ClockTime::ZERO);
        matches!(
            result,
            Ok(gst::StateChangeSuccess::Success | gst::StateChangeSuccess::NoPreroll)
        ) && current == gst::State::Paused
            && pending == gst::State::VoidPending
    }

    pub(super) fn complete_seek(&self) -> Result<(), BackendFailure> {
        let pipeline = &self.native()?.0;
        // The seek goes once the player is paused, though a sink of it may still wait for a
        // stream to prepare on, as an output's sink made again does: the seek brings it one.
        // What follows the seek waits for every sink to have prepared.
        let ready = match self.segment.lock().progress {
            SeekProgress::Pausing(_) => pipeline.current_state() == gst::State::Paused,
            SeekProgress::Preroll => self.has_prerolled(),
            SeekProgress::Ready => false,
        };
        if !ready {
            return Ok(());
        }
        let progress = {
            let mut segment = self.segment.lock();
            match std::mem::take(&mut segment.progress) {
                SeekProgress::Pausing(event) => {
                    segment.progress = SeekProgress::Preroll;
                    Some(event)
                }
                SeekProgress::Preroll => None,
                SeekProgress::Ready => return Ok(()),
            }
        };
        if let Some(event) = progress {
            if !pipeline.send_event(event) {
                self.segment.lock().progress = SeekProgress::Ready;
                let _ = self.apply_requested_state();
                return Err("GStreamer segment seek failed".into());
            }
            // Live sources cannot preroll. Other sinks can finish the flush
            // synchronously, so neither case needs another bus message.
            if self.live.get() || self.has_prerolled() {
                self.segment.lock().progress = SeekProgress::Ready;
                self.apply_requested_state()?;
            }
        } else {
            self.apply_requested_state()?;
        }
        Ok(())
    }

    pub(super) fn set_playback_rate(
        &mut self,
        rate: f64,
        seek_position_millis: Option<u64>,
        settings: &BackendAudioSettings,
    ) -> Result<bool, BackendFailure> {
        // A fade of the output's volume runs on in the output's own time through the seek.
        let previous_rate = self.playback_rate;
        self.playback_rate = sanitize_playback_rate(rate);
        let result = (|| {
            self.configure_audio(settings)?;
            match seek_position_millis {
                Some(position) => self.seek_physical_millis(position).map(|()| true),
                None => Ok(false),
            }
        })();
        if result.is_err() {
            self.playback_rate = previous_rate;
            let _ = self.configure_audio(settings);
        }
        result
    }

    pub(super) fn needs_initial_rate_seek(&self) -> bool {
        self.current_stream
            .as_ref()
            .is_none_or(|stream| stream.time_offset_millis().is_none())
            && (self.playback_rate - DEFAULT_PLAYBACK_RATE).abs() > f64::EPSILON
    }

    pub(super) fn stream(&self) -> Option<&PreparedStream> {
        self.current_stream.as_ref()
    }

    /// The stream's time heard now. A player in the output session asks the session, which
    /// knows what the output has played of it; its own sink only knows what it handed on.
    pub(super) fn position(&self) -> Option<gst::ClockTime> {
        self.id?;
        if let Some(at) = self.released_at() {
            return Some(at);
        }
        let (pipeline, _) = self.native.as_ref()?;
        self.feed
            .get()
            .and_then(|feed| feed.position())
            .or_else(|| pipeline.query_position::<gst::ClockTime>())
    }

    pub(super) fn duration(&self) -> Option<gst::ClockTime> {
        self.id?;
        let (pipeline, _) = self.native.as_ref()?;
        pipeline.query_duration::<gst::ClockTime>()
    }

    pub(super) fn seekable(&self) -> Option<bool> {
        self.native_seekable().map(|native| {
            native
                || self
                    .current_stream
                    .as_ref()
                    .is_some_and(|stream| stream.time_seekable())
        })
    }

    pub(super) fn native_seekable(&self) -> Option<bool> {
        let (pipeline, _) = self.native.as_ref()?;
        let mut query = gst::query::Seeking::new(gst::Format::Time);
        Some(pipeline.query(&mut query) && query.result().0)
    }

    pub(super) fn audio_output_factory(&self) -> Option<String> {
        self.output()
            .and_then(|output| output.factory())
            .map(|factory| factory.name().to_string())
    }
}
impl Drop for PlayerPipeline {
    fn drop(&mut self) {
        self.stop();
        if let Some(feed) = self.feed.get() {
            feed.shut_down();
        }
    }
}
pub(super) fn make_playbin(name: &str) -> Result<gst::Element, String> {
    super::file_audio::register()?;
    gst::ElementFactory::make("playbin3")
        .name(name)
        .build()
        .map_err(|error| error.to_string())
}
fn uri_decoder(playbin: &gst::Element) -> Result<gst::Element, BackendFailure> {
    Ok(playbin
        .downcast_ref::<gst::Bin>()
        .and_then(|playbin| playbin.by_name("uridecodebin3"))
        .ok_or("playbin3 has no URI decoder")?)
}
/// Hands playbin a stream with what plays of it: its loudness, its certificate and its
/// tracks.
fn queue_stream(
    pipeline: &gst::Element,
    loudness: &SharedQueuedLoudness,
    trust_invalid_certificate: &AtomicBool,
    played: &Mutex<Played>,
    source_headers: &Mutex<Vec<(String, String)>>,
    stream: &PreparedStream,
) {
    *loudness.lock() = stream.loudness.clone();
    trust_invalid_certificate.store(stream.trust_invalid_certificate(), Ordering::SeqCst);
    played.lock().tracks = stream.tracks.clone();
    // Before the URI is set, so the source playbin builds already has them.
    *source_headers.lock() = stream.stream.headers().to_vec();
    set_playbin_stream(pipeline, stream);
}

/// Hands playbin the stream that follows the one it plays, unless that one's end has left
/// the decoder or the player is taken down. The end waits at the decoder's output meanwhile,
/// so uridecodebin3 sees the queued stream before it decides whether the end goes on to the
/// output.
fn queue_following_stream(
    pipeline: &gst::Element,
    following: &Mutex<Following>,
    loudness: &SharedQueuedLoudness,
    trust_invalid_certificate: &AtomicBool,
    played: &Mutex<Played>,
    source_headers: &Mutex<Vec<(String, String)>>,
    stream: &PreparedStream,
) -> bool {
    let following = following.lock();
    if *following != Following::Open {
        return false;
    }
    queue_stream(
        pipeline,
        loudness,
        trust_invalid_certificate,
        played,
        source_headers,
        stream,
    );
    true
}

/// Whether the parser playbin picks for `caps` seeks only by reading the stream at another
/// offset. FFmpeg's demuxers refuse every seek in a stream they can read only in order, and
/// the FLAC parser lands a seek on its sample only by bisecting.
fn seeks_by_reading_anywhere(caps: &gst::Caps) -> bool {
    gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODABLE,
        gst::Rank::MARGINAL,
    )
    .into_iter()
    .filter(|factory| !factory.has_type(gst::ElementFactoryType::DECODER))
    .find(|factory| factory.can_sink_all_caps(caps))
    .is_some_and(|factory| {
        factory.name() == "flacparse" || factory.plugin_name().as_deref() == Some("libav")
    })
}

/// Hands playbin a stream. One with a download buffer is kept whole in a file there while it
/// plays, where its server tells its length; any other stream keeps playbin's queue.
fn set_playbin_stream(pipeline: &gst::Element, stream: &PreparedStream) {
    let directory = stream.download_buffer();
    if let Some(directory) = directory
        && let Some(decoder) = pipeline
            .downcast_ref::<gst::Bin>()
            .and_then(|playbin| playbin.by_name("uridecodebin3"))
    {
        decoder.set_property("download-dir", directory.to_string_lossy().as_ref());
    }
    let flags = pipeline.property_value("flags");
    if let Some(class) = glib::FlagsClass::with_type(flags.type_())
        && let Some(builder) = class.builder_with_value(flags)
        && let Some(flags) = match directory {
            Some(_) => builder.set_by_nick("download").build(),
            None => builder.unset_by_nick("download").build(),
        }
    {
        pipeline.set_property_from_value("flags", &flags);
    }
    // The file fills as fast as the server sends, so playback starts on a megabyte or three
    // seconds of it, whichever comes first. A queue keeps playbin's own limits.
    let (bytes, nanoseconds) = match directory {
        Some(_) => (1 << 20, 3 * gst::ClockTime::SECOND.nseconds() as i64),
        None => (-1, -1),
    };
    pipeline.set_property("buffer-size", bytes);
    pipeline.set_property("buffer-duration", nanoseconds);
    pipeline.set_property("uri", stream.uri());
}

/// Hands the source element the request headers the stream's endpoint wants.
///
/// Only an HTTP source takes them, and only as a `GstStructure` of string fields: one
/// field per header, named exactly as the source spelled it.
fn apply_source_headers(source: &gst::Element, headers: &Mutex<Vec<(String, String)>>) {
    if !source
        .factory()
        .is_some_and(|factory| factory.name() == "souphttpsrc")
    {
        return;
    }
    let headers = headers.lock();
    if headers.is_empty() {
        return;
    }
    let mut structure = gst::Structure::new_empty("extra-headers");
    for (name, value) in headers.iter() {
        structure.set(name.as_str(), value.as_str());
    }
    source.set_property("extra-headers", structure);
}

/// The streams of a file that play: the chosen audio track or else its first and, while a
/// picture shows somewhere, its first video stream and the chosen subtitle track.
fn played_streams(
    streams: &gst::StreamCollection,
    picture: bool,
    choice: &TrackChoice,
) -> Vec<gst::Stream> {
    let of = |kind| {
        streams
            .iter()
            .filter(move |stream| stream.stream_type().contains(kind))
    };
    let named = |stream: &gst::Stream, id: &str| stream.stream_id().is_some_and(|own| own == id);
    let audio = (choice.audio.as_deref())
        .and_then(|id| of(gst::StreamType::AUDIO).find(|stream| named(stream, id)))
        .or_else(|| of(gst::StreamType::AUDIO).next());
    let in_language = |stream: &gst::Stream, language: &str| {
        (stream.tags())
            .and_then(|tags| {
                tags.get::<gst::tags::LanguageCode>()
                    .map(|code| code.get().eq_ignore_ascii_case(language))
            })
            .unwrap_or(false)
    };
    // Pictures, and ASS, which may be typeset; other text shows as lyrics.
    let drawn = |stream: &gst::Stream| {
        (stream.caps()).is_some_and(|caps| {
            caps.structure(0).is_some_and(|caps| {
                let name = caps.name();
                name.starts_with("subpicture/")
                    || name == "application/x-ass"
                    || name == "application/x-ssa"
            })
        })
    };
    let subtitle = match &choice.subtitle {
        SubtitleChoice::Off => None,
        SubtitleChoice::Track(id) => of(gst::StreamType::TEXT).find(|stream| named(stream, id)),
        SubtitleChoice::Language(language) => {
            of(gst::StreamType::TEXT).find(|stream| in_language(stream, language))
        }
        SubtitleChoice::DrawnLanguage(language) => {
            of(gst::StreamType::TEXT).find(|stream| drawn(stream) && in_language(stream, language))
        }
    };
    audio
        .into_iter()
        .chain(of(gst::StreamType::VIDEO).next().filter(|_| picture))
        .chain(subtitle.filter(|_| picture))
        .collect()
}

/// Times the picture that reaches the sink at `pad` by the sound heard, as each one comes.
/// The player's sound leaves through the output session, whose device has a clock of its
/// own, and a player in the mixer runs ahead of what is heard of it by as much as the output
/// holds: a stream that joins, by all the output holds at that moment. Where that moved, as
/// it does when a stream joins and as the two clocks drift, the sink is handed the stream's
/// segment again, later by as much.
fn time_picture(pad: &gst::Pad, state: &Mutex<PictureState>, feed: &Feed) {
    let Some(delay) = picture_delay(pad, feed) else {
        return;
    };
    let segment = {
        let mut state = state.lock();
        // A step the eye cannot see is not worth one.
        if (delay - state.delay).abs() < 1_000_000 {
            return;
        }
        state.delay = delay;
        state.segment.clone()
    };
    debug!(
        delay_micros = delay / 1_000,
        "the picture is timed by the sound heard"
    );
    if let Some(segment) = segment {
        pad.send_event(segment);
    }
}

/// How much later than its own time the picture at `pad` shows, so it meets its sound. None
/// while that cannot be told: the player does not play, or nothing it handed on is heard.
fn picture_delay(pad: &gst::Pad, feed: &Feed) -> Option<i64> {
    // The player's own output is its clock.
    if !feed.is_attached() {
        return Some(0);
    }
    let sink = pad.parent_element()?;
    if sink.current_state() != gst::State::Playing {
        return None;
    }
    let own = sink.current_running_time()?;
    Some(i64::try_from(own.nseconds()).unwrap_or(i64::MAX) - feed.heard_running()?)
}

/// A picture's size as it shows: its pixels are not always square.
fn picture_size(caps: &gst::CapsRef) -> Option<PictureSize> {
    let caps = caps.structure(0)?;
    let (width, height) = (
        u32::try_from(caps.get::<i32>("width").ok()?).ok()?,
        u32::try_from(caps.get::<i32>("height").ok()?).ok()?,
    );
    let shape = caps
        .get::<gst::Fraction>("pixel-aspect-ratio")
        .ok()
        .filter(|shape| shape.numer() > 0 && shape.denom() > 0)
        .unwrap_or_else(|| gst::Fraction::new(1, 1));
    Some(PictureSize {
        width: (u64::from(width) * shape.numer() as u64 / shape.denom() as u64) as u32,
        height,
    })
    .filter(|size| size.width > 0 && size.height > 0)
}

/// What plays of a player's stream besides its sound: its picture, and which of its tracks.
#[derive(Default)]
struct Played {
    picture: bool,
    tracks: TrackChoice,
}

/// The kinds of stream a stream plays besides its sound, while a picture shows somewhere or
/// none does: its picture, and a subtitle track on it.
fn stream_kinds(picture: bool, stream: &PreparedStream) -> (bool, bool) {
    let picture = picture && stream.video;
    let subtitle = stream.tracks.subtitle != SubtitleChoice::Off;
    (picture, picture && subtitle)
}

/// A player is built for the kinds of stream its stream plays: playbin makes an output for
/// each kind it may play, and takes away those the stream then leaves out.
fn set_playbin_kinds(pipeline: &gst::Element, picture: bool, subtitle: bool) {
    let flags = pipeline.property_value("flags");
    let Some(class) = glib::FlagsClass::with_type(flags.type_()) else {
        return;
    };
    let Some(mut flags) = class.builder_with_value(flags) else {
        return;
    };
    for (nick, plays) in [("video", picture), ("text", subtitle)] {
        flags = match plays {
            true => flags.set_by_nick(nick),
            false => flags.unset_by_nick(nick),
        };
    }
    if let Some(flags) = flags.build() {
        pipeline.set_property_from_value("flags", &flags);
    }
}

/// `picture` is the sink a file's video plays in.
fn configure_playbin(
    pipeline: &gst::Element,
    picture: Option<&gst::Element>,
    played: &Arc<Mutex<Played>>,
) {
    let played = Arc::clone(played);
    if let Some(sink) = picture {
        pipeline.set_property("video-sink", sink);
    }
    if let Some(decoder) = pipeline
        .downcast_ref::<gst::Bin>()
        .and_then(|playbin| playbin.by_name("uridecodebin3"))
    {
        // An answer for every stream: the decoder adds one of each kind it was not told of.
        decoder.connect("select-stream", false, move |values| {
            let streams = values[1].get::<gst::StreamCollection>().ok()?;
            let stream = values[2].get::<gst::Stream>().ok()?;
            let played = played.lock();
            let plays = played_streams(&streams, played.picture, &played.tracks).contains(&stream);
            Some(i32::from(plays).to_value())
        });
    }
    let current = pipeline.property_value("flags");
    let Some(flags_class) = glib::FlagsClass::with_type(current.type_()) else {
        return;
    };
    // The audio sink converts, resamples and sets the volume itself, so playsink adds no
    // converter of its own and takes the sink's volume element for its volume.
    let flags = flags_class
        .builder()
        .set_by_nick("audio")
        .set_by_nick("native-audio")
        .set_by_nick("buffering");
    let Some(flags) = flags.build() else {
        return;
    };
    pipeline.set_property_from_value("flags", &flags);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_decoder_preserves_transport_without_format_metadata_or_extension() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stream");
        let mut module = vec![0_u8; 1_084 + 1_024 + 64];
        module[42..44].copy_from_slice(&32_u16.to_be_bytes());
        module[45] = 64;
        module[48..50].copy_from_slice(&32_u16.to_be_bytes());
        module[950] = 1;
        module[1_080..1_084].copy_from_slice(b"M.K.");
        module[1_084..1_088].copy_from_slice(&[1, 172, 16, 0]);
        module[2_108..2_140].fill(96);
        module[2_140..].fill(160);
        std::fs::write(&path, module).unwrap();
        let uri = glib::filename_to_uri(&path, None).unwrap();
        let shared = Arc::new(Mutex::new(SharedBackendState::new()));
        let mut player = PlayerPipeline::new(
            "tracker-decoder-check",
            Slot::Primary,
            shared,
            channel().0,
            None,
            &OutputSession::new("test-session", channel().0),
        );
        let item = PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new(uri.as_str()).into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("appsink".to_string()),
            ..BackendAudioSettings::default()
        };
        player
            .play_item(
                PipelineId(1),
                Slot::Primary,
                &item,
                &settings,
                1.0,
                false,
                1.0,
                gst::State::Paused,
                None,
                Join::Now,
            )
            .unwrap();
        let state = player
            .native
            .as_ref()
            .unwrap()
            .0
            .state(gst::ClockTime::from_seconds(30));
        assert_eq!(
            state,
            (
                Ok(gst::StateChangeSuccess::Success),
                gst::State::Paused,
                gst::State::VoidPending
            ),
            "tracker pipeline did not finish starting"
        );
        assert_eq!(player.seekable(), Some(true));
        assert!(player.duration().is_some());
        player.seek_millis(1_000).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while player.seek_in_progress() && Instant::now() < deadline {
            player.complete_seek().unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!player.seek_in_progress(), "tracker seek did not finish");
        let sink = player
            .audio_output()
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        // The output prerolls with the block the paused player prerolled with.
        let sample = sink
            .try_pull_preroll(gst::ClockTime::SECOND)
            .expect("seek preroll");
        let position = player.position().unwrap();
        // This module uses 120 ms rows; native seeking lands on a row boundary.
        assert!(
            (1_000..1_120).contains(&position.mseconds()),
            "the seek landed at {position}"
        );
        assert!(sample.buffer().unwrap().size() > 0);
        player.set_state(gst::State::Playing).unwrap();
        sink.try_pull_sample(gst::ClockTime::SECOND)
            .expect("resumed audio");
        sink.try_pull_sample(gst::ClockTime::SECOND)
            .expect("continued audio");
        assert!(player.position().unwrap() > position);
        player.stop();
    }

    #[test]
    fn a_video_ends_when_its_audio_ends_before_its_picture() {
        ensure_gstreamer_initialized().unwrap();
        struct Shown;
        impl PictureHost for Shown {
            fn sink(&self) -> Result<gst::Element, String> {
                gst::ElementFactory::make("fakesink")
                    .property("sync", true)
                    .build()
                    .map_err(|error| error.to_string())
            }
            fn show(&self, _: Option<&gst::Element>) {}
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clip.mkv");
        // Half a second of audio beside a second of picture.
        let producer = gst::parse::launch(
            "matroskamux name=mux ! filesink name=output \
             videotestsrc num-buffers=10 ! video/x-raw,width=32,height=32,framerate=10/1 ! mux. \
             audiotestsrc num-buffers=5 samplesperbuffer=4410 ! audio/x-raw,rate=44100,channels=1 ! mux.",
        )
        .unwrap();
        producer
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("output")
            .unwrap()
            .set_property("location", &path);
        producer.set_state(gst::State::Playing).unwrap();
        let done = producer
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(10),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .unwrap();
        producer.set_state(gst::State::Null).unwrap();
        assert!(matches!(done.view(), gst::MessageView::Eos(_)));

        let (sender, receiver) = channel();
        let session = OutputSession::new("video-end-session", sender.clone());
        let mut player = PlayerPipeline::new(
            "video-end-check",
            Slot::Primary,
            Arc::new(Mutex::new(SharedBackendState::new())),
            sender,
            Some(Picture {
                host: Arc::new(Shown),
                wanted: Arc::new(AtomicBool::new(true)),
            }),
            &session,
        );
        let item = PreparedRun {
            run: RunId::new(1),
            stream: PreparedStream {
                video: true,
                ..ResolvedStream::new(glib::filename_to_uri(&path, None).unwrap().as_str()).into()
            },
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        player
            .play_item(
                PipelineId(1),
                Slot::Primary,
                &item,
                &settings,
                1.0,
                false,
                1.0,
                gst::State::Playing,
                None,
                Join::Now,
            )
            .unwrap();
        let started = Instant::now();
        let (mut picture, mut ended) = (false, false);
        while started.elapsed() < Duration::from_secs(10) && !ended {
            // The player's end goes on once the output has played it.
            let mut messages = Vec::new();
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(WorkerInput::Bus(_, _, message)) => messages.push(message),
                Ok(WorkerInput::Session(message)) => {
                    session.handle_message(&message);
                }
                _ => {}
            }
            messages.extend(
                session
                    .take_due()
                    .into_iter()
                    .map(|(_, _, message)| message),
            );
            for message in messages {
                match message.view() {
                    gst::MessageView::Eos(_) => ended = true,
                    gst::MessageView::Error(error) => panic!("{error:?}"),
                    _ => {}
                }
            }
            picture |= player.picture().is_some();
        }
        assert!(picture, "the video showed no picture");
        assert!(ended, "the video never ended");
    }

    #[test]
    fn repeated_tracks_release_streams_and_reuse_the_player() {
        ensure_gstreamer_initialized().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let formats = [(44_100, 2), (48_000, 1), (96_000, 2), (44_100, 6)];
        let mut uris = Vec::new();
        for (index, (rate, channels)) in formats.iter().enumerate() {
            let path = directory.path().join(format!("track-{index}.wav"));
            let producer = gst::parse::launch(&format!(
                "audiotestsrc num-buffers=100 ! audio/x-raw,format=S16LE,rate={rate},channels={channels} ! wavenc ! filesink name=output"
            ))
                .unwrap();
            producer
                .downcast_ref::<gst::Bin>()
                .unwrap()
                .by_name("output")
                .unwrap()
                .set_property("location", &path);
            producer.set_state(gst::State::Playing).unwrap();
            let done = producer
                .bus()
                .unwrap()
                .timed_pop_filtered(
                    gst::ClockTime::from_seconds(10),
                    &[gst::MessageType::Eos, gst::MessageType::Error],
                )
                .unwrap();
            producer.set_state(gst::State::Null).unwrap();
            assert!(matches!(done.view(), gst::MessageView::Eos(_)));
            uris.push(glib::filename_to_uri(&path, None).unwrap());
        }
        let shared = Arc::new(Mutex::new(SharedBackendState::new()));
        shared.lock().processing = Some(ProcessingRequest {
            config: audio_processing::effects::ProcessingConfig {
                equalizer: Some(audio_processing::effects::EqProfile::default()),
                ..Default::default()
            },
            ..Default::default()
        });
        let session = OutputSession::new("retention-session", channel().0);
        let mut player = PlayerPipeline::new(
            "retention-check",
            Slot::Primary,
            shared,
            channel().0,
            None,
            &session,
        );
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        let mut retired: Vec<(String, glib::WeakRef<gst::Object>)> = Vec::new();
        for index in 1..=100 {
            let format_index = (index as usize - 1) % formats.len();
            let resource = Arc::new(());
            let resource_ref = Arc::downgrade(&resource);
            let item = PreparedRun {
                run: RunId::new(index),
                stream: ResolvedStream::new(uris[format_index].as_str())
                    .with_resource(resource)
                    .into(),
            };
            player
                .play_item(
                    PipelineId(index),
                    Slot::Primary,
                    &item,
                    &settings,
                    1.0,
                    false,
                    1.0,
                    gst::State::Playing,
                    None,
                    Join::Now,
                )
                .unwrap();
            drop(item);
            assert!(resource_ref.upgrade().is_some());
            let (pipeline, bus) = player.native.as_ref().unwrap();
            pipeline.state(gst::ClockTime::from_seconds(5)).0.unwrap();
            if let Some((_, previous)) = retired.first() {
                assert_eq!(previous.upgrade().as_ref(), Some(pipeline.upcast_ref()));
            }
            retired.clear();
            retired.push((
                pipeline.name().to_string(),
                pipeline.upcast_ref::<gst::Object>().downgrade(),
            ));
            retired.push((
                bus.name().to_string(),
                bus.upcast_ref::<gst::Object>().downgrade(),
            ));
            let bin = pipeline.clone().downcast::<gst::Bin>().unwrap();
            // The session takes each file's own format, once the file's first block is in it.
            let waited = Instant::now();
            let caps = loop {
                let caps = session
                    .with_tail(|tail| tail.measurement_pad().current_caps())
                    .flatten();
                match caps {
                    Some(caps) => break caps,
                    None => assert!(waited.elapsed() < Duration::from_secs(5), "no audio"),
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            let info = gstreamer_audio::AudioInfo::from_caps(&caps).unwrap();
            assert_eq!((info.rate(), info.channels()), formats[format_index]);
            for element in bin.iterate_recurse().into_iter().map(Result::unwrap) {
                retired.push((
                    element.name().to_string(),
                    element.upcast_ref::<gst::Object>().downgrade(),
                ));
                for pad in element.pads() {
                    retired.push((
                        pad.path_string().to_string(),
                        pad.upcast_ref::<gst::Object>().downgrade(),
                    ));
                }
            }
            player.stop();
            assert!(!player.has_session());
            assert_eq!(bin.current_state(), gst::State::Null);
            assert!(resource_ref.upgrade().is_none());
        }
        drop(player);
        let remaining: Vec<_> = retired
            .iter()
            .filter_map(|(name, weak)| weak.upgrade().map(|element| (name, element.ref_count())))
            .collect();
        assert!(
            remaining.is_empty(),
            "after player shutdown: retained {remaining:?}"
        );
    }

    /// A stream whose endpoint asks for headers must send them: the source is built from
    /// the `source-setup` signal, so this also pins that the headers are in place before
    /// playbin is given the URI.
    #[test]
    fn the_source_sends_the_headers_the_stream_asks_for() {
        use std::io::{BufRead, Write};
        ensure_gstreamer_initialized().unwrap();

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        let producer = gst::parse::launch(
            "audiotestsrc num-buffers=300 ! audio/x-raw,format=S16LE,rate=44100,channels=2 \
             ! wavenc ! filesink name=output",
        )
        .unwrap();
        producer
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("output")
            .unwrap()
            .set_property("location", &path);
        producer.set_state(gst::State::Playing).unwrap();
        producer
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(10),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("the tone did not finish encoding");
        producer.set_state(gst::State::Null).unwrap();
        let body = std::fs::read(&path).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorded = Arc::clone(&seen);
        let served = body.clone();
        let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let mut connection = match listener.accept() {
                    Ok((connection, _)) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => break,
                };
                connection.set_nonblocking(false).unwrap();
                let mut reader = std::io::BufReader::new(connection.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(0) | Err(_) => break,
                        Ok(_) if header == "\r\n" => break,
                        Ok(_) => recorded.lock().push(header.trim_end().to_owned()),
                    }
                }
                // Every request gets the whole file under a 200: a range the client asked
                // for in full is the same answer, and this keeps the server trivial.
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\nContent-Length: {}\r\n\
                     Accept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                    served.len()
                );
                let _ = connection.write_all(response.as_bytes());
                let _ = connection.write_all(&served);
                let _ = connection.flush();
            }
        });

        let shared = Arc::new(Mutex::new(SharedBackendState::new()));
        let mut player = PlayerPipeline::new(
            "headers-check",
            Slot::Primary,
            shared,
            channel().0,
            None,
            &OutputSession::new("headers-session", channel().0),
        );
        let item = PreparedRun {
            run: RunId::new(1),
            stream: ResolvedStream::new(format!("http://{address}/tone.wav"))
                .with_headers(vec![
                    ("Referer".to_owned(), "https://example.test/".to_owned()),
                    ("X-Probe".to_owned(), "rufin-headers".to_owned()),
                ])
                .into(),
        };
        let settings = BackendAudioSettings {
            audio_output: Some("fakesink".to_string()),
            ..BackendAudioSettings::default()
        };
        player
            .play_item(
                PipelineId(1),
                Slot::Primary,
                &item,
                &settings,
                1.0,
                false,
                1.0,
                gst::State::Paused,
                None,
                None,
                Join::Now,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        while seen.lock().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        player.stop();
        drop(player);
        stopping.store(true, Ordering::SeqCst);
        let _ = server.join();

        let recorded = seen.lock().clone();
        assert!(!recorded.is_empty(), "the endpoint saw no request at all");
        let headers = recorded.join("\n").to_lowercase();
        assert!(
            headers.contains("referer: https://example.test/"),
            "the Referer the stream asked for did not reach the endpoint; it saw {recorded:?}"
        );
        assert!(
            headers.contains("x-probe: rufin-headers"),
            "a custom header the stream asked for did not reach the endpoint; it saw {recorded:?}"
        );
    }
}
