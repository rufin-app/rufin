use super::audio::{
    AudioGraph, SharedQueuedLoudness, direct_device, hold_pulse_loop, holds, make_audio_output,
    passthrough_allowed, release_direct_device,
};
use super::direct::{
    DirectDevice, DirectOutput, Undecoded, burst_chain, dsd_format, output_bursts,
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
    /// Rufin's graph, then the mixer of the engine's output session, shared with the other
    /// player.
    #[default]
    Graph,
    /// The shared output takes this compressed format undecoded.
    Bitstream(gst::Caps),
    /// An output Rufin holds. Decoded streams reach it unchanged through the output session's
    /// mixer; this format passes to it undecoded: compressed for the receiver behind it, or
    /// DSD.
    Direct(Arc<dyn DirectDevice>, Option<gst::Caps>),
}

impl OutputMode {
    /// The output takes one stream, undecoded: nothing overlaps or fades, and the next item
    /// queues on the same player.
    pub(super) fn takes_one_stream(&self) -> bool {
        matches!(self, Self::Bitstream(_) | Self::Direct(_, Some(_)))
    }

    /// The output gets the samples as they are: no effects, volume or normalization.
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
    // Whether the end of what plays has left the decoder. A stream queued after that would
    // have uridecodebin3 switch to it while the player is taken down for the end: the two
    // then wait for each other. Each end passes this lock and each queueing holds it, so an
    // end comes wholly before or after a queued stream.
    output_ended: Arc<Mutex<bool>>,
    mode: OutputMode,
    bitstream_output: Option<gst::Element>,
    direct_output: Option<DirectOutput>,
    // Set when this decoded session's first stream can reach the output undecoded.
    bitstream_request: Arc<Mutex<Option<gst::Caps>>>,
    /// The held output decoded streams play to through the mixer, and the tuples it may
    /// play: they decide which queued stream passes undecoded instead.
    held_output: HeldWatch,
    /// How much later than its own time says the picture shows, so it meets the sound.
    picture_delay: Cell<i64>,
}

/// A held output and the tuples it may play. The output is held weakly: GStreamer keeps a
/// pad a while after the session, and the output goes back as Rufin lets go of it.
type HeldWatch = Arc<Mutex<Option<(Vec<OutputTuple>, std::sync::Weak<dyn DirectDevice>)>>>;

#[derive(Debug, PartialEq)]
pub(super) enum AboutToFinishAction {
    Preload(Box<PreparedNext>),
    Ignore,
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
            output_ended: Arc::new(Mutex::new(false)),
            mode: OutputMode::Graph,
            bitstream_output: None,
            direct_output: None,
            bitstream_request: Arc::new(Mutex::new(None)),
            held_output: Arc::default(),
            picture_delay: Cell::new(0),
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
        bitstream: Option<gst::Caps>,
        join: Join,
    ) -> Result<(), BackendFailure> {
        // The engine's identity: the one that holds an output gives it back.
        let holder = Arc::as_ptr(&self.shared) as usize;
        let mode = match bitstream {
            format if settings.bit_perfect => {
                let output = settings.audio_output.as_deref();
                // The hold takes the card from the audio server, so what plays here closes
                // first: a shared session may play on that very card, and another hold gives
                // its card back.
                if !holds(output, holder, settings.full_mode) {
                    self.release_output();
                    self.stop();
                    self.output_session.close();
                }
                let device = direct_device(output, holder, settings.full_mode)?;
                // The device plays one thing: this player's own path to it goes before the
                // session opens it, and the session's before a stream passes undecoded.
                self.stop();
                match &format {
                    None => self.output_session.open_held(&device, settings)?,
                    Some(_) => self.output_session.close(),
                }
                OutputMode::Direct(device, format)
            }
            Some(format) => {
                // The session's output and this one are the same device's.
                self.stop();
                self.output_session.close();
                OutputMode::Bitstream(format)
            }
            None => {
                // The held output goes back once nothing here refers to it.
                self.release_output();
                release_direct_device(holder);
                // The output that plays goes on until the one chosen has opened.
                let processing = lock_recover(&self.shared).processing.clone();
                self.output_session.open(settings, processing.as_ref())?;
                OutputMode::Graph
            }
        };
        self.stop();
        self.initialize()?;
        {
            let mut gapless = lock_recover(&self.gapless);
            gapless.one_stream = mode.takes_one_stream();
            gapless.ends_with_stream = false;
        }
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
        lock_recover(&self.segment).time_reopened = item.stream.time_offset_millis().is_some();
        self.connect_about_to_finish(id, slot, Arc::clone(&self.shared));
        let result = (|| {
            self.configure_audio(settings)?;
            let wanted = (self.picture.as_ref())
                .is_some_and(|picture| picture.wanted.load(Ordering::Acquire));
            let (picture, subtitle) =
                stream_kinds(wanted && self.video_sink.is_some(), &item.stream);
            lock_recover(&self.played).picture = picture;
            let pipeline = &self.native()?.0;
            set_playbin_kinds(pipeline, picture, subtitle);
            if self.mixes() {
                match join {
                    Join::Now => self.feed().attach(None)?,
                    Join::Later { overlaps } => self.feed().set_joins(overlaps),
                }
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
        let state = lock_recover(&self.picture_state);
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
            lock_recover(&self.gapless).several_streams = several;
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
            lock_recover(&self.picture_state).size = None;
        }
    }

    pub(super) fn gapless(&self) -> Option<&Arc<Mutex<GaplessPlayback>>> {
        self.native.as_ref().map(|_| &self.gapless)
    }

    pub(super) fn has_pending_gapless(&self) -> bool {
        self.gapless
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .is_some()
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
        let mut segment = self.segment.lock().unwrap_or_else(|p| p.into_inner());
        // Some parsers use a fresh sequence number for SEGMENT_DONE.
        if segment.seek.is_some_and(|seek| seqnum >= seek) {
            segment.done = true;
        }
    }

    pub(super) fn take_segment_done(&self) -> bool {
        std::mem::take(&mut self.segment.lock().unwrap_or_else(|p| p.into_inner()).done)
    }

    pub(super) fn continue_segment(
        &self,
        next: Option<&PreparedStream>,
    ) -> Result<(), BackendFailure> {
        let (start, end, flags) = if let Some(next) = next {
            *self
                .queued_loudness
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = next.loudness.clone();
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
        *self
            .queued_loudness
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = stream.loudness.clone();
        // A part of the same file tells of nothing again.
        let queued = std::mem::take(&mut self.queued_tracks);
        let several = std::mem::take(&mut self.queued_several_streams);
        if self.tracks_of != stream.uri() {
            self.tracks = queued;
            lock_recover(&self.gapless).several_streams = several;
            self.tracks_of = stream.uri().to_owned();
        }
    }

    pub(super) fn has_session(&self) -> bool {
        self.id.is_some()
    }

    pub(super) fn takes_one_stream(&self) -> bool {
        self.mode.takes_one_stream()
    }

    pub(super) fn bitstream_format(&self) -> Option<gst::Caps> {
        match &self.mode {
            OutputMode::Bitstream(format) | OutputMode::Direct(_, Some(format)) => {
                Some(format.clone())
            }
            _ => None,
        }
    }

    pub(super) fn direct_device(&self) -> Option<&Arc<dyn DirectDevice>> {
        match &self.mode {
            OutputMode::Direct(device, _) => Some(device),
            _ => None,
        }
    }

    pub(super) fn bitstream_request(&self) -> Option<gst::Caps> {
        lock_recover(&self.bitstream_request).clone()
    }

    fn output(&self) -> Option<gst::Element> {
        self.bitstream_output
            .clone()
            .or_else(|| {
                self.direct_output
                    .as_ref()
                    .map(|output| output.sink().clone())
            })
            .or_else(|| self.output_session.output().filter(|_| self.mixes()))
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
            pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                let Some(event) = info.event() else {
                    return gst::PadProbeReturn::Ok;
                };
                let mut state = lock_recover(&state);
                match event.view() {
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
        bus.set_sync_handler(move |_, message| {
            // The first error names the cause: an element that fails to start posts its own,
            // then the base class posts a generic one.
            if message.type_() == gst::MessageType::Error {
                lock_recover(&last_error).get_or_insert_with(|| message.clone());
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
        let (draining, output_ended) = (Arc::clone(&self.draining), Arc::clone(&self.output_ended));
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
            let (output, draining, output_ended) = (
                output.downgrade(),
                Arc::clone(&draining),
                Arc::clone(&output_ended),
            );
            let events = gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::EVENT_FLUSH;
            ends.add_probe(events, move |_, info| {
                let Some(event) = info.event().map(|event| event.type_()) else {
                    return gst::PadProbeReturn::Ok;
                };
                match event {
                    gst::EventType::Eos => *lock_recover(&output_ended) = true,
                    // A queued stream that starts, or a seek, plays on past the end.
                    gst::EventType::StreamStart | gst::EventType::FlushStop => {
                        *lock_recover(&output_ended) = false;
                    }
                    _ => {}
                }
                if event == gst::EventType::Eos
                    && draining.load(Ordering::Acquire)
                    && let Some(peer) = output.upgrade().and_then(|output| output.peer())
                {
                    peer.send_event(gst::event::Eos::new());
                }
                gst::PadProbeReturn::Ok
            });
        });

        pipeline.connect("source-setup", false, |values| {
            let pipeline = values[0].get::<gst::Bin>().expect("playbin source owner");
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
                    let flac = caps
                        .structure(0)
                        .is_some_and(|caps| caps.name() == "audio/x-flac");
                    // Lets the FLAC parser read a network stream at any offset, as it reads
                    // a file, so a seek bisects to its target. A source read at any offset
                    // itself, as a file is, gets no ring between it and the parser. The bin
                    // outlives one stream.
                    let read_anywhere = typefind
                        .static_pad("sink")
                        .is_some_and(|pad| pad.mode() == gst::PadMode::Pull);
                    let ring_bytes = if flac && !read_anywhere {
                        4 * 1024 * 1024_u64
                    } else {
                        0
                    };
                    source.set_property("ring-buffer-max-size", ring_bytes);
                    None
                });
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
                    // where the one before ended.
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
                            let mut times = lock_recover(&times);
                            if let Some(gst::PadProbeData::Event(event)) = info.data.as_mut() {
                                match event.view() {
                                    gst::EventView::Seek(seek) => {
                                        if let (
                                            _,
                                            _,
                                            _,
                                            gst::GenericFormattedValue::Time(start),
                                            ..,
                                        ) = seek.get()
                                        {
                                            times.1 = start;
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
        let output_ended = Arc::clone(&self.output_ended);
        let inputs = self.inputs.clone();
        self.about_to_finish_id = Some(element.connect("about-to-finish", false, move |_| {
            let pipeline = pipeline.upgrade()?;
            if let Some(next) = handle_about_to_finish(&pipeline, &shared, &gapless, slot, id) {
                let queued = queue_following_stream(
                    &pipeline,
                    &output_ended,
                    &queued_loudness,
                    &certificate_policy,
                    &played,
                    &next,
                );
                let mut gapless = lock_recover(&gapless);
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
        match self.mode.clone() {
            OutputMode::Bitstream(format) => {
                if self.bitstream_output.is_none() {
                    self.install_bitstream_output(settings, &format)?;
                }
                return Ok(());
            }
            OutputMode::Direct(device, Some(format)) => {
                if self.direct_output.is_none() {
                    self.install_direct_output(&device, settings, &format)?;
                }
                return Ok(());
            }
            OutputMode::Direct(_, None) | OutputMode::Graph => {}
        }
        self.set_lock_delay(Duration::ZERO)?;
        // A stream passed undecoded before: every stream decodes again.
        let undecoded =
            self.bitstream_output.take().is_some() | self.direct_output.take().is_some();
        let request = lock_recover(&self.shared).processing.clone();
        let held = self.direct_device().cloned();
        match &held {
            Some(device) => self.output_session.open_held(device, settings)?,
            None => self.output_session.open(settings, request.as_ref())?,
        }
        *lock_recover(&self.held_output) = held.as_ref().map(|device| {
            (
                OutputTuple::allowed(device.tuples(), &settings.bit_perfect_left_out),
                Arc::downgrade(device),
            )
        });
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
                self.attach_audio_graph(undecoded)?;
            }
            return Ok(());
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
            move |caps, lossy| {
                if let Some(feed) = feed.upgrade() {
                    feed.stream_starts(caps, lossy);
                }
                // The worker learns what each stream decodes to before a held output gets
                // it; that stream's start made its run current already.
                if lock_recover(&direct).is_some() {
                    let id = PipelineId(session.load(Ordering::Acquire));
                    let _ = inputs.send(WorkerInput::DirectCaps(slot, id, caps.clone()));
                }
            },
        )?;
        let session = Arc::clone(&self.output_session);
        self.watch_stream_boundaries(
            &graph.sink().static_pad("sink").expect("audio graph input"),
            move || session.output(),
            Arc::clone(&self.held_output),
        );
        self.audio_graph = Some(graph);
        self.attach_audio_graph(undecoded)
    }

    /// Whether playbin plays to the audio graph, rather than to another output it had.
    fn graph_attached(&self) -> Result<bool, BackendFailure> {
        let sink = self
            .native()?
            .0
            .property::<Option<gst::Element>>("audio-sink");
        Ok(sink.is_some() && sink.as_ref() == self.audio_graph.as_ref().map(|graph| graph.sink()))
    }

    /// Lets go of a held output: playback here stops, and its sink and the output leave.
    pub(super) fn release_output(&mut self) {
        if !matches!(self.mode, OutputMode::Direct(..)) {
            return;
        }
        self.stop();
        self.output_session.release_held();
        *lock_recover(&self.held_output) = None;
        self.mode = OutputMode::Graph;
        if let Some((playbin, _)) = self.native.as_ref() {
            playbin.set_property("audio-sink", None::<&gst::Element>);
        }
    }

    fn attach_audio_graph(&self, decode_all: bool) -> Result<(), BackendFailure> {
        let graph = self.audio_graph.as_ref().expect("configured audio graph");
        self.native()?.0.set_property("audio-sink", graph.sink());
        if decode_all {
            self.set_undecoded_format(None)?;
        }
        Ok(())
    }

    /// The audio graph stays detached: playsink links `format` straight to the output, or
    /// packed into the IEC 61937 bursts the output names. A session that packs them ends with
    /// its stream, as a held one's does.
    fn install_bitstream_output(
        &mut self,
        settings: &BackendAudioSettings,
        format: &gst::Caps,
    ) -> Result<(), BackendFailure> {
        self.set_lock_delay(Duration::ZERO)?;
        let output =
            make_audio_output(settings.audio_output.as_deref(), &self.audio_output_name())?;
        #[cfg(test)]
        super::audio::configure_test_output(&output);
        let input = output.static_pad("sink").expect("audio output input");
        let bursts = (!input.query_accept_caps(format))
            .then(|| output_bursts(&output, format))
            .flatten();
        let sink = match &bursts {
            Some(bursts) => {
                let bin = gst::Bin::new();
                let [parser, framer] = burst_chain(bursts)?;
                let chain = [&parser, &framer, &output];
                bin.add_many(chain)
                    .map_err(|error| BackendFailure::from(error.to_string()))?;
                gst::Element::link_many(chain)
                    .map_err(|error| BackendFailure::from(error.to_string()))?;
                let ghost =
                    gst::GhostPad::with_target(&parser.static_pad("sink").expect("parser input"))
                        .map_err(|error| BackendFailure::from(error.to_string()))?;
                bin.add_pad(&ghost)
                    .map_err(|error| BackendFailure::from(error.to_string()))?;
                bin.upcast()
            }
            None => output.clone(),
        };
        lock_recover(&self.gapless).ends_with_stream = bursts.is_some();
        let watched = output.downgrade();
        self.watch_stream_boundaries(
            &sink.static_pad("sink").expect("output input"),
            move || watched.upgrade(),
            Arc::default(),
        );
        self.native()?.0.set_property("audio-sink", &sink);
        self.set_undecoded_format(Some(format))?;
        self.bitstream_output = Some(output);
        Ok(())
    }

    /// The session's `format` passes to the held output undecoded, after the silence the
    /// output needs to lock.
    fn install_direct_output(
        &mut self,
        device: &Arc<dyn DirectDevice>,
        settings: &BackendAudioSettings,
        format: &gst::Caps,
    ) -> Result<(), BackendFailure> {
        let offered = OutputTuple::allowed(device.tuples(), &settings.bit_perfect_left_out);
        self.set_lock_delay(
            device.lock_delay() + Duration::from_millis(settings.lock_delay_ms.into()),
        )?;
        let undecoded = Undecoded::of(&**device, &offered, format, settings)
            .ok_or("The output no longer takes this audio undecoded")?;
        let output = DirectOutput::new(device, &undecoded, &self.audio_output_name())?;
        let input = output
            .element()
            .static_pad("sink")
            .expect("direct output input");
        let watched = output.sink().downgrade();
        self.watch_stream_boundaries(
            &input,
            move || watched.upgrade(),
            Arc::new(Mutex::new(Some((offered, Arc::downgrade(device))))),
        );
        let (slot, inputs, session) = (self.slot, self.inputs.clone(), Arc::clone(&self.session));
        // The worker learns what reaches the output for each stream; the output posts that
        // stream's start before its caps pass here, so the worker already made its run current.
        output
            .facts()
            .add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                if let Some(gst::EventView::Caps(caps)) = info.event().map(|event| event.view()) {
                    let id = PipelineId(session.load(Ordering::Acquire));
                    let _ = inputs.send(WorkerInput::DirectCaps(slot, id, caps.caps_owned()));
                }
                gst::PadProbeReturn::Ok
            });
        let playbin = &self.native()?.0;
        playbin.set_property("audio-sink", output.element());
        self.set_undecoded_format(Some(format))?;
        // Bursts are packed for one stream; DSD goes on into a stream of the same DSD.
        lock_recover(&self.gapless).ends_with_stream = matches!(undecoded, Undecoded::Bursts(_));
        self.direct_output = Some(output);
        Ok(())
    }

    /// decodebin3 stops at the parser for `format` and decodes every other stream.
    fn set_undecoded_format(&self, format: Option<&gst::Caps>) -> Result<(), BackendFailure> {
        let decoder = uri_decoder(&self.native()?.0)?;
        let mut caps = "audio/x-raw(ANY); video/x-raw(ANY)"
            .parse::<gst::Caps>()
            .expect("raw caps");
        if let Some(name) = format
            .and_then(|format| format.structure(0))
            .map(|format| format.name())
        {
            caps.merge(gst::Caps::new_empty_simple(name));
        }
        decoder.set_property("caps", caps);
        Ok(())
    }

    /// Watches streams entering the output path: the audio graph for decoded sessions,
    /// the output for passed-through ones.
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

    /// `direct` is a held output and the tuples it may play, which decide whether a queued
    /// stream continues in the same session. The output is held weakly: GStreamer keeps the
    /// pad a while after the session, and the output goes back as Rufin lets go of it.
    fn watch_stream_boundaries(
        &self,
        pad: &gst::Pad,
        output: impl Fn() -> Option<gst::Element> + Send + Sync + 'static,
        direct: HeldWatch,
    ) {
        let segment = Arc::clone(&self.segment);
        let shared = Arc::clone(&self.shared);
        let gapless = Arc::clone(&self.gapless);
        let request = Arc::clone(&self.bitstream_request);
        let inputs = self.inputs.clone();
        let (slot, passthrough) = (self.slot, self.bitstream_format());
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
                let direct = lock_recover(&direct).clone();
                // A short source can queue its next item before its own stream starts.
                let queued = format.is_none() || {
                    let id = session.load(Ordering::Acquire);
                    started_session.swap(id, Ordering::AcqRel) == id
                };
                let (removed, allowed, held, active) = {
                    let shared = lock_recover(&shared);
                    let gapless = lock_recover(&gapless);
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
                        format.as_ref().is_some_and(|format| {
                            passthrough_allowed(
                                format,
                                &shared.settings,
                                shared.playback_rate,
                                shared.processing.as_ref(),
                                loudness.as_ref(),
                            )
                        }),
                        // A held output passes what the receiver behind it decodes, and DSD.
                        format.as_ref().zip(direct.as_ref()).and_then(
                            |(format, (offered, device))| {
                                Undecoded::of(
                                    &*device.upgrade()?,
                                    offered,
                                    format,
                                    &shared.settings,
                                )
                            },
                        ),
                        shared.active == slot,
                    )
                };
                let mut undecoded = held.is_some();
                let switch = format.as_ref().is_some_and(|format| match &direct {
                    // A queued lossless stream continues only where it resolves to the tuple
                    // playing; a lossy one always does, unless it passes undecoded.
                    Some(_) => match (&held, &passthrough) {
                        // DSD goes on in the session that plays the same DSD.
                        (Some(Undecoded::Dsd(_)), Some(playing)) => {
                            dsd_format(playing) != dsd_format(format)
                        }
                        // Anything else undecoded starts a session, and a decoded stream ends
                        // an undecoded one.
                        (Some(_), _) | (None, Some(_)) => true,
                        // A decoded stream follows a decoded one through the mixer, whose
                        // session starts over where the tuple resolved for it is another.
                        (None, None) => false,
                    },
                    None => {
                        undecoded = allowed
                            && output().is_some_and(|output| {
                                output
                                    .static_pad("sink")
                                    .is_some_and(|input| input.query_accept_caps(format))
                                    || output_bursts(&output, format).is_some()
                            });
                        match &passthrough {
                            Some(current) => {
                                !undecoded
                                    || current.structure(0).map(|current| current.name())
                                        != format.structure(0).map(|format| format.name())
                            }
                            None => undecoded,
                        }
                    }
                });
                if removed || queued && switch {
                    // Let the current song finish, then end output before a removed
                    // preload, or one for the other output mode, can reach the sink.
                    *event = gst::event::Eos::new();
                } else if switch && undecoded && passthrough.is_none() && active {
                    *lock_recover(&request) = format;
                    // Until the restart stops this session, nothing after this stream
                    // start plays decoded or lets a queued item begin.
                    let held = Arc::clone(&request);
                    pad.add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, move |_, _| {
                        if lock_recover(&held).is_some() {
                            gst::PadProbeReturn::Ok
                        } else {
                            gst::PadProbeReturn::Remove
                        }
                    });
                    let _ = inputs.send(WorkerInput::Wake);
                }
            }
            if matches!(event.view(), gst::EventView::Segment(_)) {
                let (starts_stream, time_reopened) = {
                    let mut segment = segment.lock().unwrap_or_else(|p| p.into_inner());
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
                    current.set_rate(lock_recover(&shared).playback_rate);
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
            stream,
        );
        Ok(())
    }

    /// Hands the player the stream that follows the one it plays. False when that one has
    /// ended at the decoder: nothing is queued, and the end reaches the bus.
    pub(super) fn queue_following_stream(
        &mut self,
        stream: &PreparedStream,
    ) -> Result<bool, BackendFailure> {
        Ok(queue_following_stream(
            &self.native()?.0,
            &self.output_ended,
            &self.queued_loudness,
            &self.trust_invalid_certificate,
            &self.played,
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

    /// Whether the player's audio goes through the output session's mixer.
    pub(super) fn mixes(&self) -> bool {
        !self.mode.takes_one_stream()
    }

    pub(super) fn plays_unaltered(&self) -> bool {
        self.mode.plays_unaltered()
    }

    /// Whether the stream the player prepared may play over one a held output plays in
    /// `playing`. A shared output plays any two streams together, converted to one format.
    /// A held one does where the stream that joins plays in that tuple's rate and channels
    /// by itself: no stream is converted to make an overlap. A lossy one, which no output
    /// plays as it is, is converted either way. What is not known yet does not refuse.
    pub(super) fn may_join(&self, playing: Option<OutputTuple>) -> bool {
        if !self.mixes() {
            return false;
        }
        let Some((own, lossy)) = self.feed.get().and_then(|feed| feed.own_tuple()) else {
            return true;
        };
        lossy
            || playing
                .is_none_or(|playing| (own.rate, own.channels) == (playing.rate, playing.channels))
    }

    /// Whether a stream queued behind the one that plays waits for the output to reach it.
    pub(super) fn awaits_stream_start(&self) -> bool {
        self.mixes()
            && self
                .feed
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
        match &self.direct_output {
            Some(output) => Some(output.format()),
            None => self.held_tuple().map(|tuple| HeldFormat::Pcm { tuple }),
        }
    }

    /// What reaches the path to a held output: the decoded or DSD caps, or the bursts'.
    pub(super) fn held_facts(&self) -> Option<gst::Caps> {
        match &self.direct_output {
            Some(output) => output.facts().current_caps(),
            None => self.feed.get().and_then(|feed| feed.decoded()),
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
            && self.mixes()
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
            && self.mixes()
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
            // The card's own level and mute; silence where it has no mute.
            let silent = muted && !device.set_level(volume, muted);
            match &self.direct_output {
                Some(output) => output.set_muted(silent),
                None => {
                    self.output_session.with_held(|held| held.set_muted(silent));
                }
            }
        } else if self.mixes() {
            self.output_session
                .with_tail(|tail| tail.set_output_volume(volume, muted));
        }
    }

    /// The output's volume follows the output's own time, whatever rate a stream plays at.
    pub(super) fn fade_output(&self, start: Option<f64>, target: f64, duration: Duration) {
        if self.mixes() {
            self.output_session
                .with_tail(|tail| tail.fade_output(start, target, duration));
        }
    }

    pub(super) fn fade_finished(&self) -> bool {
        !self.mixes() || self.output_session.fade_finished()
    }

    pub(super) fn retarget_output(&self, target: f64, muted: bool) {
        if self.mixes() {
            self.output_session
                .with_tail(|tail| tail.retarget_output(target, muted));
        }
    }

    /// Puts a player that prepared its stream into the output session: on the frame `at`,
    /// else where the mixer is.
    pub(super) fn join_output(&self, at: Option<u64>) -> Result<(), BackendFailure> {
        if self.mixes() {
            self.feed().attach(at)?;
        }
        Ok(())
    }

    /// Whether the player prepared its stream in another format than the session it joins
    /// plays in: it converts from here on, and what it prepared has to be made again.
    pub(super) fn converts_late(&self) -> bool {
        self.mixes() && self.feed().converts_late()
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
    /// begins, both in the tracks' own time. The feed ends this stream there, and starts a
    /// stream queued on this player where its sound begins.
    pub(super) fn set_join_bounds(&self, out_end: Option<u64>, next_start: u64) {
        let clock = self.clock();
        let out_end = out_end.map(|end| clock.physical_seek(end));
        self.out_end.set(out_end);
        if let Some(feed) = self.feed.get() {
            feed.set_join(
                out_end.map(gst::ClockTime::from_mseconds),
                gst::ClockTime::from_mseconds(next_start),
            );
        }
    }

    /// A stream begins to play over this one from its next sample on, for `overlap` of the
    /// output's time and no longer than to this stream's end; this one fades out over the
    /// last `fade` of it. Returns the session frame the overlap starts on, where the other
    /// stream should start, and how long the overlap lasts in the output's time.
    pub(super) fn overlap(&self, overlap: Duration, fade: Duration) -> (Option<u64>, Duration) {
        let Some(graph) = self.audio_graph.as_ref() else {
            return (None, overlap);
        };
        let (start, lasts) = graph.overlap(
            overlap.mul_f64(self.playback_rate),
            fade.mul_f64(self.playback_rate),
            self.end(),
        );
        (
            self.feed.get().and_then(|feed| feed.frame_at(start)),
            Duration::from(lasts).div_f64(self.playback_rate),
        )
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
        self.video_sink.is_some() && lock_recover(&self.played).picture
    }

    /// Times the picture by the sound that is heard. The player's sound leaves through the
    /// output session, whose device has a clock of its own; the picture's sink follows the
    /// player's. So the sink shows each picture later by as much as the player's time is
    /// ahead of what the output plays of it, measured again as the two clocks drift.
    pub(super) fn sync_picture(&self) {
        let (Some(sink), Some((pipeline, _))) = (&self.video_sink, &self.native) else {
            return;
        };
        let delay = if self.mixes() {
            if !self.shows_picture() || pipeline.current_state() != gst::State::Playing {
                return;
            }
            let (Some(heard), Some(own)) = (
                self.feed.get().and_then(|feed| feed.heard_running()),
                pipeline.current_running_time(),
            ) else {
                return;
            };
            i64::try_from(own.nseconds()).unwrap_or(i64::MAX) - heard
        } else {
            // The player's own output is its clock.
            0
        };
        // A step the eye cannot see is not worth one.
        if (delay - self.picture_delay.get()).abs() < 1_000_000 {
            return;
        }
        debug!(
            delay_micros = delay / 1_000,
            "the picture is timed by the sound heard"
        );
        self.picture_delay.set(delay);
        let timed = |element: &gst::Element| {
            if element.find_property("ts-offset").is_some() {
                element.set_property("ts-offset", delay);
            }
        };
        match sink.downcast_ref::<gst::Bin>() {
            Some(bin) => {
                let mut sinks = bin.iterate_sinks();
                while let Ok(Some(element)) = sinks.next() {
                    timed(&element);
                }
            }
            None => timed(sink),
        }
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
        self.mixes() && self.is_playing() && self.feed.get().is_some_and(|feed| feed.is_attached())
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
        lock_recover(&self.last_error).take();
        // The output stops with a player that holds, before the player does; it plays again
        // once the player does.
        if self.mixes() && state != gst::State::Playing {
            self.feed().set_running(false)?;
        }
        let result = pipeline.set_state(state).map_err(|error| {
            lock_recover(&self.last_error)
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
        if self.mixes() && state == gst::State::Playing {
            // A player that prepared its stream apart from the mixer joins as it plays.
            self.feed().attach(None)?;
            self.feed().set_running(true)?;
            if let Some(graph) = &self.audio_graph {
                graph.heard();
            }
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
        *lock_recover(&self.queued_loudness) = None;
        *lock_recover(&self.gapless) = GaplessPlayback::default();
        *lock_recover(&self.segment) = SegmentPlayback::default();
        self.buffering_percent.set(None);
        *lock_recover(&self.picture_state) = PictureState::default();
        self.requested_state.set(gst::State::Null);
        self.live.set(false);
        self.held.set(false);
        self.draining.store(false, Ordering::Release);
        self.out_end.set(None);
        *lock_recover(&self.output_ended) = false;
        *lock_recover(&self.bitstream_request) = None;
        self.direct_output = None;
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
        *self.segment.lock().unwrap_or_else(|p| p.into_inner()) = SegmentPlayback {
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
                    self.segment
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .progress = SeekProgress::Ready;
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
        !matches!(
            self.segment
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .progress,
            SeekProgress::Ready
        )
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
        if !self.has_prerolled() {
            return Ok(());
        }
        let pipeline = &self.native()?.0;
        let progress = {
            let mut segment = self.segment.lock().unwrap_or_else(|p| p.into_inner());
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
                self.segment
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .progress = SeekProgress::Ready;
                let _ = self.apply_requested_state();
                return Err("GStreamer segment seek failed".into());
            }
            // Live sources cannot preroll. Other sinks can finish the flush
            // synchronously, so neither case needs another bus message.
            if self.live.get() || self.has_prerolled() {
                self.segment
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .progress = SeekProgress::Ready;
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
        let (pipeline, _) = self.native.as_ref()?;
        self.feed
            .get()
            .filter(|_| self.mixes())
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
    stream: &PreparedStream,
) {
    *lock_recover(loudness) = stream.loudness.clone();
    trust_invalid_certificate.store(stream.trust_invalid_certificate(), Ordering::SeqCst);
    lock_recover(played).tracks = stream.tracks.clone();
    set_playbin_stream(pipeline, stream);
}

/// Hands playbin the stream that follows the one it plays, unless that one's end has left
/// the decoder. The end waits at the decoder's output meanwhile, so uridecodebin3 sees the
/// queued stream before it decides whether the end goes on to the output.
fn queue_following_stream(
    pipeline: &gst::Element,
    output_ended: &Mutex<bool>,
    loudness: &SharedQueuedLoudness,
    trust_invalid_certificate: &AtomicBool,
    played: &Mutex<Played>,
    stream: &PreparedStream,
) -> bool {
    let ended = lock_recover(output_ended);
    if *ended {
        return false;
    }
    queue_stream(
        pipeline,
        loudness,
        trust_invalid_certificate,
        played,
        stream,
    );
    true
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
            let played = lock_recover(&played);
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
        lock_recover(&shared).processing = Some(ProcessingRequest {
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
}
