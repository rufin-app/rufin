//! What Rufin measures from a track's audio, and when. One decode finds everything
//! `audio_processing::analyze_audio` measures and stores it under the audio's hash, so a track
//! is decoded once whoever asks: the near queue (the playing track and the next few), the pass
//! over the whole selected library, or a client that needs one fact now (the lyrics editor's
//! outline, a fingerprint to look up). The audio is a copy on this device when there is one,
//! else the source's stream.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use audio_processing::{
    ANALYSIS_PASS, AudioAnalysis, ContentFailure, DecodeError, FINGERPRINT_VERSION, GatingBlocks,
    Measure, analyze_audio, integrated_loudness,
};
use library::{
    AlbumOf, AnalysisCopy, AudioQuality, Catalog, Change, DecodeOutcome, Decoded, Playable, Scope,
    SourceKey, SourcePhase, TrackKey,
};
use playback::StreamRequest;
use tracing::{debug, info, warn};

use crate::features::{Feature, Pass};
use crate::playback::prepare_stream;
use crate::settings::{AnalysisForm, SettingsFile, StoredSettings};
use crate::source::{Shared, SourceOwner};

/// How many tracks after the playing one the near queue reaches.
pub(crate) const NEAR_AHEAD: usize = 3;

/// Why a track is analysed, which decides when its audio may come over the network and what
/// has to be stored for the ask to be met.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The near queue. Not over a metered network, and not while the stream cache is about to
    /// have a copy of the track.
    Near,
    /// The whole-library pass, under the near queue's conditions.
    Library,
    /// The outline the lyrics editor shows, asked for by hand: over any network.
    Outline,
    /// A fingerprint to look up, asked for by hand: from the source's own audio, over any
    /// network.
    Fingerprint,
    /// What is stored, as it is: nothing is decoded.
    Stored,
}

impl Ask {
    /// Whether what is stored for the audio answers it.
    fn met(self, stored: Option<&AnalysisCopy>, playable: &Playable) -> bool {
        let Some(copy) = stored else {
            return false;
        };
        let decoded = copy.decoded.filter(|decoded| decoded.pass >= ANALYSIS_PASS);
        // Audio that cannot be decoded has nothing more to give.
        if decoded.is_some_and(|decoded| decoded.outcome == DecodeOutcome::Damaged) {
            return true;
        }
        match self {
            Self::Near | Self::Library => {
                decoded.is_some() && copy.waveform.is_some() && !measures_loudness(stored, playable)
            }
            Self::Outline => copy.waveform.is_some(),
            Self::Fingerprint => (copy.fingerprint.as_ref())
                .is_some_and(|print| print.version == FINGERPRINT_VERSION),
            Self::Stored => true,
        }
    }
}

/// Whether the track may have its audio on this device: a file of its own, a mapped file, or a
/// copy that was downloaded or that the stream cache keeps.
fn may_be_here(playable: &Playable) -> bool {
    playable.local_uri().is_some() || playable.mapped.is_some() || playable.download.is_some()
}

/// Whether a decode of the track measures its loudness. Not when its source gives it a gain of
/// its own and one for its album, nor when a measured one is stored with the gating blocks an
/// album's loudness is combined from, or without them while the album has a loudness.
fn measures_loudness(stored: Option<&AnalysisCopy>, playable: &Playable) -> bool {
    let gains = &playable.gains;
    if gains.track.is_some() && gains.album.is_some() {
        return false;
    }
    match stored.and_then(|copy| copy.loudness.as_ref()) {
        Some(loudness) => {
            loudness.blocks.is_none() && gains.album.is_none() && gains.album_analysed.is_none()
        }
        None => true,
    }
}

/// Whether the near queue is analysed: in either form, never while analysis is off.
pub(crate) fn near_wanted(settings: &crate::settings::Settings) -> bool {
    settings.application.analysis_form != AnalysisForm::Off
}

struct ActivePass {
    source_key: SourceKey,
    cancelled: Arc<AtomicBool>,
    task: Option<tokio::task::AbortHandle>,
    restart: bool,
}

impl ActivePass {
    fn cancel(mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The analysis state a `SourceOwner` holds.
pub(crate) struct Analysis {
    /// One decode at a time for one audio: who asks second waits, then finds it stored.
    gates: Mutex<HashMap<[u8; 32], Arc<tokio::sync::Mutex<()>>>>,
    library: Mutex<Option<ActivePass>>,
    /// The playing track and the ones after it, as playback last named them.
    near: Mutex<Vec<TrackKey>>,
    /// Tracks analysis just stored something of: playback reads it again for the playing
    /// track and the next one.
    measured: (
        async_channel::Sender<TrackKey>,
        async_channel::Receiver<TrackKey>,
    ),
}

impl Default for Analysis {
    fn default() -> Self {
        Self {
            gates: Mutex::default(),
            library: Mutex::default(),
            near: Mutex::default(),
            measured: async_channel::bounded(64),
        }
    }
}

impl Analysis {
    fn gate(&self, hash: [u8; 32]) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(|p| p.into_inner());
        gates.retain(|_, gate| Arc::strong_count(gate) > 1);
        Arc::clone(gates.entry(hash).or_default())
    }
}

/// The whole-library form: tracks added to the selected source, or a listing of it that
/// changed something, start a pass over what is not analysed.
pub(crate) struct LibraryPass(pub(crate) Weak<Shared>);

impl LibraryPass {
    fn owner(&self) -> Option<SourceOwner> {
        self.0.upgrade().map(|shared| SourceOwner { shared })
    }
}

impl Feature for LibraryPass {
    fn wanted(&self, settings: &StoredSettings, _: &Catalog) -> bool {
        settings.ui.application.analysis_form == AnalysisForm::WholeLibrary
    }

    fn stopped(&self) {
        if let Some(owner) = self.owner() {
            owner.cancel_library_analysis();
        }
    }

    fn hears(&self, scope: &Scope) -> bool {
        matches!(
            scope,
            Scope::Reload
                | Scope::Tracks { .. }
                | Scope::Source {
                    phase: SourcePhase::Completed,
                    ..
                }
        )
    }

    fn apply(self: Arc<Self>, changes: Option<Vec<Arc<Change>>>) -> Pass {
        Box::pin(async move {
            let Some(owner) = self.owner() else {
                return;
            };
            let Some(changes) = changes else {
                owner.start_library_analysis();
                return;
            };
            let selected = owner.selected_library().map(|selected| selected.source_key);
            let changed =
                changes
                    .iter()
                    .flat_map(|change| &change.scopes)
                    .any(|scope| match scope {
                        Scope::Reload => true,
                        Scope::Tracks {
                            source: Some(source),
                            added: tracks,
                            ..
                        } => !tracks.is_empty() && Some(*source) == selected,
                        // A listing that changed tracks may have given them new audio hashes.
                        Scope::Source { key, .. } => Some(*key) == selected,
                        _ => false,
                    });
            if changed {
                owner.library_analysis_changed();
            }
        })
    }
}

impl SourceOwner {
    /// Tracks analysis stored something of a moment ago: their loudness, their album's, or
    /// what the decode found of their sound.
    pub(crate) fn measured_tracks(&self) -> async_channel::Receiver<TrackKey> {
        self.shared.analysis.measured.1.clone()
    }

    /// The playing track and the ones after it: each is analysed while analysis is on.
    pub(crate) fn analyze_near(&self, tracks: Vec<TrackKey>) {
        let analysis = &self.shared.analysis;
        *analysis.near.lock().unwrap_or_else(|p| p.into_inner()) = tracks;
        self.analyze_near_again();
    }

    /// A copy landed on this device, the stream cache follows other tracks, the network is no
    /// longer metered, or analysis turned on: the near queue is looked at again.
    pub(crate) fn analyze_near_again(&self) {
        if !near_wanted(&self.shared.settings.load().ui) {
            return;
        }
        let near = (self.shared.analysis.near.lock())
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for track in near {
            let owner = self.clone();
            self.shared.runtime.spawn(async move {
                if let Err(error) = owner.analyze(track, Ask::Near, Arc::default()).await {
                    debug!(%track, %error, "could not analyze a track of the near queue");
                }
            });
        }
    }

    /// Analyzes what the selected source misses, unless that runs already.
    fn start_library_analysis(&self) {
        let Some(selected) = self.selected_library() else {
            self.cancel_library_analysis();
            return;
        };
        let source_key = selected.source_key;
        let cancelled = Arc::new(AtomicBool::new(false));
        let analysis = &self.shared.analysis;
        {
            let mut active = analysis.library.lock().unwrap_or_else(|p| p.into_inner());
            if active
                .as_ref()
                .is_some_and(|current| current.source_key == source_key)
            {
                return;
            }
            if let Some(previous) = active.take() {
                previous.cancel();
            }
            *active = Some(ActivePass {
                source_key,
                cancelled: Arc::clone(&cancelled),
                task: None,
                restart: false,
            });
        }
        let (owner, task_cancelled) = (self.clone(), Arc::clone(&cancelled));
        let task = self.shared.runtime.spawn(async move {
            info!(%source_key, "analyzing the library's audio");
            if let Err(error) = owner.library_pass(source_key, &task_cancelled).await {
                warn!(%error, "library analysis stopped");
            }
            owner.finish_library_analysis(&task_cancelled);
        });
        let abort = task.abort_handle();
        let mut active = analysis.library.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = active
            .as_mut()
            .filter(|current| Arc::ptr_eq(&current.cancelled, &cancelled))
        {
            current.task = Some(abort);
        } else {
            abort.abort();
        }
    }

    /// A source was selected, tracks were added to it, a listing changed it, or the network
    /// or the charger changed: while the whole library is analysed a pass starts, or the
    /// running one runs again when it ends.
    pub(crate) fn library_analysis_changed(&self) {
        let form = self.shared.settings.load().ui.application.analysis_form;
        if form != AnalysisForm::WholeLibrary {
            return;
        }
        let Some(selected) = self.selected_library() else {
            self.cancel_library_analysis();
            return;
        };
        let analysis = &self.shared.analysis;
        let mut active = analysis.library.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = active
            .as_mut()
            .filter(|current| current.source_key == selected.source_key)
        {
            current.restart = true;
            return;
        }
        drop(active);
        self.start_library_analysis();
    }

    pub(crate) fn cancel_library_analysis(&self) {
        let analysis = &self.shared.analysis;
        if let Some(active) = (analysis.library.lock())
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            active.cancel();
        }
    }

    fn finish_library_analysis(&self, cancelled: &Arc<AtomicBool>) {
        let analysis = &self.shared.analysis;
        let mut active = analysis.library.lock().unwrap_or_else(|p| p.into_inner());
        let completed = active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.cancelled, cancelled))
            .then(|| active.take())
            .flatten();
        let restart = completed.is_some_and(|current| current.restart);
        drop(active);
        if restart {
            self.start_library_analysis();
        }
    }

    /// One pass over the selected source: the albums whose members are all measured, then
    /// every track the pass has not decoded, a few at once.
    async fn library_pass(
        &self,
        source_key: SourceKey,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<(), String> {
        let catalog = &self.shared.catalog;
        let settings = &self.shared.settings;
        let stops = || cancelled.load(Ordering::Acquire) || waits_for_charger(settings);
        // Albums no decode here completed: a track's audio in two albums, or results a
        // paired device sent.
        let mut after = None;
        loop {
            let page = catalog
                .album_loudness_work(source_key, after, 64)
                .await
                .map_err(|error| format!("could not select Album loudness work: {error}"))?;
            let Some(&last) = page.last() else {
                break;
            };
            after = Some(last);
            for album in page {
                if stops() {
                    return Ok(());
                }
                self.complete_album(AlbumOf::Album(album)).await;
            }
        }
        let mut after = None;
        loop {
            let page = catalog
                .analysis_work(source_key, ANALYSIS_PASS, after, 64)
                .await
                .map_err(|error| format!("could not select analysis work: {error}"))?;
            let Some(&last) = page.last() else {
                return Ok(());
            };
            after = Some(last);
            // One track at a time: several at once read the disk and take the processor hard
            // enough to starve the player and whatever else the device is doing.
            for track in page {
                let analyzed = self.analyze(track, Ask::Library, Arc::clone(cancelled));
                if let Err(error) = analyzed.await
                    && !cancelled.load(Ordering::Acquire)
                {
                    warn!(%track, %error, "could not analyze Track audio");
                }
                if stops() {
                    return Ok(());
                }
            }
        }
    }

    /// Analyzes a track unless what is stored for its audio already answers `ask`. The audio's
    /// stored results afterwards; None for a track that is gone, whose audio has no hash, or
    /// whose audio `ask` may not reach now.
    pub(crate) async fn analyze(
        &self,
        track: TrackKey,
        ask: Ask,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Option<AnalysisCopy>, String> {
        let catalog = &self.shared.catalog;
        let Some(playable) = hashed_playable(catalog, track).await? else {
            return Ok(None);
        };
        let Some(hash) = playable.audio_hash else {
            return Ok(None);
        };
        let stored = async || {
            let copies = catalog.analysis(&[hash]).await;
            copies
                .map(|mut copies| copies.pop())
                .map_err(|error| error.to_string())
        };
        let gate = self.shared.analysis.gate(hash);
        let held = gate.lock().await;
        let before = stored().await?;
        if ask == Ask::Stored || ask.met(before.as_ref(), &playable) {
            return Ok(before);
        }
        let settings = &self.shared.settings;
        // With no copy here the audio comes over the network, which the near queue and the
        // library pass leave alone while it is metered, and while the stream cache is about to
        // have a copy: that copy is read when it lands.
        let network_refused = match ask {
            Ask::Near | Ask::Library => {
                settings.metered() || self.downloads().copy_expected(&playable.media_uri).await
            }
            Ask::Outline | Ask::Fingerprint | Ask::Stored => false,
        };
        // A track with nothing here that could be a copy is not opened to find that out.
        if network_refused && !may_be_here(&playable) {
            return Ok(before);
        }
        let quality = match ask {
            Ask::Fingerprint => AudioQuality::Original,
            _ => settings.stream_quality(),
        };
        let stream = self.analysis_stream(&playable, quality).await?;
        if network_refused && !stream.local_input {
            return Ok(before);
        }
        let measure = Measure {
            loudness: measures_loudness(before.as_ref(), &playable),
            tempo: true,
        };
        let local = stream.local_input;
        debug!(%track, ?ask, local, loudness = measure.loudness, "decoding to analyze");
        let found = tokio::task::spawn_blocking(move || {
            analyze_audio(&stream, measure, || cancelled.load(Ordering::Acquire))
        })
        .await
        .map_err(|error| error.to_string())?;
        let copy = match found {
            Ok(found) => {
                let outcome = decode_outcome(&found, &playable);
                // A stream that ends early may be the connection's doing.
                if outcome == DecodeOutcome::CutShort && !local {
                    return Err("the stream ended before the track's length".into());
                }
                analysis_copy(hash, found, outcome)
            }
            Err(DecodeError::Content(ContentFailure::Corrupt, error)) => {
                warn!(%track, %error, "Track audio cannot be decoded");
                AnalysisCopy {
                    hash,
                    decoded: Some(Decoded {
                        pass: ANALYSIS_PASS,
                        outcome: DecodeOutcome::Damaged,
                        length_micros: None,
                        audible_micros: None,
                        bpm: None,
                        cues: None,
                    }),
                    ..AnalysisCopy::default()
                }
            }
            Err(error) => return Err(error.to_string()),
        };
        let loudness = copy.loudness.is_some();
        let tagged = loudness || (copy.decoded).is_some_and(|decoded| decoded.bpm.is_some());
        let changed = catalog
            .put_analysis_copies(&[copy])
            .await
            .map_err(|error| format!("could not store the analysis: {error}"))?;
        drop(held);
        if changed {
            self.measured(playable.track);
        }
        if tagged {
            self.write_measured_tags(playable.source, &[playable.track])
                .await;
        }
        // The album's loudness is combined when this was the last member missing.
        if loudness {
            self.complete_album(AlbumOf::Track(playable.track)).await;
        }
        stored().await
    }

    /// Something was stored of the track: playback hears of it.
    fn measured(&self, track: TrackKey) {
        let _ = (self.shared.analysis.measured.0).try_send(track);
    }

    async fn analysis_stream(
        &self,
        playable: &Playable,
        quality: AudioQuality,
    ) -> Result<audio_processing::ResolvedStream, String> {
        let owner = self.clone();
        let local = self.shared.settings.local_configuration();
        prepare_stream(
            playable,
            StreamRequest::new(&playable.media_uri, quality),
            local.as_ref(),
            Some(self.downloads()),
            move |source_id| async move { owner.open_client(source_id).await },
        )
        .await
        .map_err(|error| error.to_string())
    }

    /// Combines and stores the album's loudness from its members' stored gating blocks, when
    /// every member has them and nothing gives the album a loudness yet.
    async fn complete_album(&self, album: AlbumOf) {
        let catalog = &self.shared.catalog;
        let members = match catalog.album_loudness_members(album).await {
            Ok(Some(members)) => members,
            Ok(None) => return,
            Err(error) => return warn!(%error, "could not read an Album's members to combine"),
        };
        let Some(blocks) = (members.iter())
            .map(|member| GatingBlocks::decode(&member.blocks))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let album_lufs = integrated_loudness(&blocks);
        let true_peak = (members.iter())
            .filter_map(|member| member.true_peak)
            .reduce(f64::max);
        let hashes = members.iter().map(|member| member.hash).collect::<Vec<_>>();
        if let Err(error) = catalog
            .put_album_loudness(&hashes, album_lufs, true_peak)
            .await
        {
            return warn!(%error, "could not store Album loudness");
        }
        for member in &members {
            self.measured(member.track);
        }
        let Some(source) = catalog
            .playable(members[0].track)
            .await
            .ok()
            .flatten()
            .and_then(|playable| playable.source)
        else {
            return;
        };
        let tracks = members
            .iter()
            .map(|member| member.track)
            .collect::<Vec<_>>();
        self.write_measured_tags(Some(source), &tracks).await;
    }

    /// Writes what analysis measured for the tracks into their files, where tags are written
    /// and the source keeps them in files: each value a file lacks and its tags take.
    async fn write_measured_tags(&self, source_key: Option<SourceKey>, tracks: &[TrackKey]) {
        let Some((source_key, source_id)) = source_key.and_then(|key| {
            let stored = self.shared.settings.load();
            let configured = (stored.sources.configured.iter()).find(|source| {
                self.shared
                    .catalog
                    .source_key(&source.configuration.source_id)
                    == Some(key)
            })?;
            crate::source::writes_tags(&stored, configured)
                .then(|| (key, configured.configuration.source_id.clone()))
        }) else {
            return;
        };
        let catalog = &self.shared.catalog;
        let result = async {
            let measured =
                (catalog.measured_tags(tracks).await).map_err(|error| error.to_string())?;
            if measured.is_empty() {
                return Ok(());
            }
            let source = self.open_client(source_id).await?;
            source
                .write_measured_tags(catalog, source_key, &measured)
                .await
                .map_err(|error| error.to_string())
        }
        .await;
        if let Err::<(), String>(error) = result {
            warn!(%error, "could not write measured tags");
        }
    }
}

/// Whether the whole-library pass holds off: on battery, where it waits for the charger.
fn waits_for_charger(settings: &SettingsFile) -> bool {
    settings.on_battery() && settings.load().ui.application.analysis_while_charging
}

/// A decode that ends more than two seconds, and more than a fiftieth, before the length its
/// track states was cut short.
fn decode_outcome(found: &AudioAnalysis, playable: &Playable) -> DecodeOutcome {
    let stated = playable.duration_millis;
    let decoded = found.length_micros / 1_000;
    if stated > 0 && decoded + (stated / 50).max(2_000) < stated {
        DecodeOutcome::CutShort
    } else {
        DecodeOutcome::Complete
    }
}

fn analysis_copy(hash: [u8; 32], found: AudioAnalysis, outcome: DecodeOutcome) -> AnalysisCopy {
    AnalysisCopy {
        hash,
        loudness: found.loudness.map(|loudness| library::MeasuredLoudness {
            integrated_lufs: loudness.integrated_lufs,
            true_peak: Some(loudness.true_peak),
            range: loudness.range,
            blocks: Some(loudness.blocks.encode()),
        }),
        waveform: Some(found.waveform),
        fingerprint: found.fingerprint.map(|print| library::FingerprintRow {
            version: FINGERPRINT_VERSION.to_owned(),
            fingerprint: print.encoded,
            duration_seconds: print.duration_seconds,
        }),
        decoded: Some(Decoded {
            pass: ANALYSIS_PASS,
            outcome,
            length_micros: Some(found.length_micros),
            audible_micros: found.audible_micros,
            bpm: found.bpm,
            cues: found.cues.map(|cues| library::Cues {
                cue_in_micros: cues.cue_in_micros,
                cue_out_micros: cues.cue_out_micros,
                cross_micros: cues.cross_micros,
            }),
        }),
    }
}

/// A track's playable with its audio hash.
pub(crate) async fn hashed_playable(
    catalog: &Catalog,
    track: TrackKey,
) -> Result<Option<Playable>, String> {
    match catalog
        .playable(track)
        .await
        .map_err(|error| error.to_string())?
    {
        Some(playable) => with_audio_hash(catalog, playable).await,
        None => Ok(None),
    }
}

/// `playable` with its audio hash. A Local file whose hash is not known is read once: its
/// payload hash, with the CUE window, is recorded against the audio revision, and the playable
/// is read again so it carries what is stored for that audio.
async fn with_audio_hash(
    catalog: &Catalog,
    playable: Playable,
) -> Result<Option<Playable>, String> {
    let Some((revision, path, window)) = Some(&playable).and_then(|playable| {
        let path = url::Url::parse(&playable.local_uri()?)
            .ok()?
            .to_file_path()
            .ok()?;
        playable
            .audio_hash
            .is_none()
            .then_some((playable.audio_revision?, path, playable.window))
    }) else {
        return Ok(Some(playable));
    };
    let track = playable.track;
    // One file is read at a time, and the last one's hash is kept: two asks for a track read
    // its file once, and so do the tracks a CUE sheet cuts from one file.
    static READ: tokio::sync::Mutex<Option<([u8; 32], std::path::PathBuf, [u8; 32])>> =
        tokio::sync::Mutex::const_new(None);
    let mut read = READ.lock().await;
    let known = |playable: Option<Playable>| playable.filter(|found| found.audio_hash.is_some());
    if let Some(hashed) = known(
        catalog
            .playable(track)
            .await
            .map_err(|error| error.to_string())?,
    ) {
        return Ok(Some(hashed));
    }
    let payload = match &*read {
        Some((last_revision, last_path, payload))
            if (last_revision, last_path) == (&revision, &path) =>
        {
            *payload
        }
        _ => {
            let file = path.clone();
            let payload =
                tokio::task::spawn_blocking(move || audio_processing::payload_hash(&file))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| {
                        format!("could not read the audio of Track {track}: {error}")
                    })?;
            info!(%track, "read the audio payload for its hash");
            *read = Some((revision, path, payload));
            payload
        }
    };
    let hash = match window {
        Some((start, end)) => *blake3::Hasher::new()
            .update(&payload)
            .update(&start.to_le_bytes())
            .update(&end.to_le_bytes())
            .finalize()
            .as_bytes(),
        None => payload,
    };
    catalog
        .put_audio_hash(track, revision, hash)
        .await
        .map_err(|error| error.to_string())?;
    catalog
        .playable(track)
        .await
        .map_err(|error| error.to_string())
}
