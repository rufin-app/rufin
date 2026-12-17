package app.rufin.rufin.player

import app.rufin.rufin.ui.ArtworkCache
import app.rufin.rufin.app.RufinConnection

import android.app.Application
import android.net.Uri
import android.os.SystemClock
import app.rufin.rufin.diagnostics.AppLog
import androidx.compose.runtime.*
import app.rufin.rufin.core.AndroidLyricsState
import app.rufin.rufin.core.AndroidPlayer
import app.rufin.rufin.core.AndroidCastNetwork
import app.rufin.rufin.core.AndroidPlaybackUpdate
import app.rufin.rufin.core.AndroidPlayerMetadata
import app.rufin.rufin.shared.rufin_core.PlayerPreferenceOptions
import app.rufin.rufin.shared.rufin_core.SettingsOwner
import app.rufin.rufin.core.AndroidVisualizerDrawing
import app.rufin.rufin.core.AndroidRgb
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.playback.*
import app.rufin.rufin.shared.library.TrackView
import app.rufin.rufin.shared.library.FavoriteTarget
import app.rufin.rufin.shared.library.QueueReorderTarget
import app.rufin.rufin.shared.rufin_core.*
import app.rufin.rufin.shared.lyrics.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.distinctUntilChanged
import java.util.concurrent.Executors

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class PlayerConnection(private val connection: RufinConnection) {
    internal val model get() = connection
    internal val artworkCache = ArtworkCache()
    private val readings = Executors.newSingleThreadExecutor { Thread(it, "Rufin lyrics") }.asCoroutineDispatcher()
    val settings by derivedStateOf(structuralEqualityPolicy()) { connection.preferences?.player }
    /** Which playback preference rows show, as on every client. */
    val playbackRows by derivedStateOf(structuralEqualityPolicy()) {
        settings?.playback?.let { playbackRows(it) }
    }
    var preferenceOptions by mutableStateOf<PlayerPreferenceOptions?>(null)
        private set
    private var settingsOwner: SettingsOwner? = null
    var lyricsSearch by mutableStateOf<Pair<CurrentMediaId, LyricsQuery>?>(null)
        private set
    var lyricsResults by mutableStateOf<List<LyricsSearchResult>?>(null)
        private set
    var lyricsSearching by mutableStateOf(false)
        private set
    internal var playbackOwner by mutableStateOf<PlaybackOwner?>(null)
        private set
    private var lyricsOwner: LyricsHandle? = null
    private var sourceOwner: SourceOwner? = null
    private var dictionaryState: JapaneseDictionaryStatus? = null
    var lyricsOffset by mutableLongStateOf(0L)
    private var sourceLyrics: CurrentLyrics? = null
    internal var visualizerObservedAt = SystemClock.elapsedRealtimeNanos()
        private set
    var playback by mutableStateOf<AndroidPlaybackUpdate?>(null)
        private set
    var currentItem by mutableStateOf<TrackView?>(null)
        private set
    var favorite by mutableStateOf(false)
        private set
    var sourceLabels by mutableStateOf<List<String>>(emptyList())
        private set
    var currentContextId by mutableStateOf<String?>(null)
        private set
    var currentRow by mutableStateOf<app.rufin.rufin.shared.library.QueueRow?>(null)
        private set
    var currentContext by mutableStateOf<Triple<String?, String, String?>?>(null)
        private set
    /** The places that show the picture of what plays. */
    internal val pictures = VideoPictures()
    /** The Video toggle: null while what plays has no video to offer, else whether every track with a video plays it. */
    val videoToggle get() = playback?.videoToggle
    /** The picture that plays with the audio, once it has a size. */
    val picture by derivedStateOf(structuralEqualityPolicy()) {
        playback?.transport?.current?.stream?.picture?.takeIf { it.width > 0u && it.height > 0u }
    }
    /** The audio and subtitle tracks and the chapters of the file that plays. */
    val tracks by derivedStateOf(structuralEqualityPolicy()) { playback?.transport?.current?.stream?.tracks }
    val playingMediaUri by derivedStateOf(structuralEqualityPolicy()) {
        playback?.transport?.takeIf { it.desiredPlaying }?.current?.id?.mediaUri
    }
    // Matches TransportView::refilling: wanted playback waits while a stream refills.
    val refilling by derivedStateOf {
        playback?.transport?.let {
            it.desiredPlaying && it.bufferingPercent != null &&
                (it.state == TransportStatus.BUFFERING || it.state == TransportStatus.PAUSED)
        } == true
    }
    val currentId get() = playback?.transport?.current?.id
    /** A radio station plays: nothing to seek, skip, shuffle, repeat or favorite. */
    val live by derivedStateOf { playback?.transport?.current?.live != null }
    /** A room's host keeps playback: the listener neither goes back nor seeks, and Next is a vote. */
    val held get() = model.room.room?.canControl == false
    var metadataLinks by mutableStateOf<AndroidPlayerMetadata?>(null)
        private set
    var outputChoices by mutableStateOf<List<RemoteOutput>>(emptyList())
    var streamOutputs by mutableStateOf<List<StreamOutput>>(emptyList())
        private set
    var waveform by mutableStateOf<Pair<CurrentMediaId?, List<Double>>?>(null)
        private set
    var lyrics by mutableStateOf<AndroidLyricsState?>(null)
        private set
    var levels by mutableStateOf<List<Double>>(emptyList())
        private set
    internal var bridge by mutableStateOf<AndroidPlayer?>(null)
        private set
    /** What artwork identities read besides their binding, read again with each committed change
     * and preference: an identity changes only with it. */
    internal val artworkGeneration by derivedStateOf(structuralEqualityPolicy()) {
        connection.catalogChanges; connection.preferences; bridge?.artworkGeneration()
    }
    val service get() = connection.service
    val currentLyrics get() = lyrics?.takeIf { it.mediaId != null && it.mediaId == currentId }
    val lyricsToken get() = lyrics?.currentMediaId
    private fun showFeedback(message: String?) {
        message?.let { connection.showFeedback(it, control = true) }
    }

    /** The Japanese dictionary's download, as GTK shows it: progress while it downloads, and a failure or private mode once. */
    private fun showDictionary(status: JapaneseDictionaryStatus) {
        val failed = status is JapaneseDictionaryStatus.Failed
        if (status is JapaneseDictionaryStatus.Loading || status is JapaneseDictionaryStatus.Downloading)
            connection.showSticky("dictionary", RufinConnection.Notice(translate("Downloading Japanese dictionary..."), working = true))
        else connection.clearSticky("dictionary")
        if (failed && dictionaryState !is JapaneseDictionaryStatus.Failed) connection.showFeedback(translate("Couldn’t download Japanese dictionary"),
            action = RufinConnection.FeedbackAction(translate("Retry"), ::prepareDictionary))
        if (status is JapaneseDictionaryStatus.Private && dictionaryState !is JapaneseDictionaryStatus.Private)
            showFeedback(translate("Private mode is on, so Rufin does not download the Japanese dictionary"))
        dictionaryState = status
    }

    fun positionNow(): ULong = service?.positionNow() ?: 0UL

    private suspend fun refreshLyrics(player: AndroidPlayer) {
        if (bridge !== player) return
        val source = sourceLyrics ?: return
        val projected = withContext(readings) {
            if (bridge === player && sourceLyrics === source) player.currentLyrics(source) else null
        }
        if (bridge === player && sourceLyrics === source) lyrics = projected
    }

    suspend fun observe() {
        try {
        snapshotFlow { connection.service }.collectLatest { service ->
            playback = null
            currentItem = null
            currentContextId = null
            currentRow = null
            currentContext = null
            metadataLinks = null
            if (service == null) return@collectLatest
            service.runtime.collectLatest { result ->
                val runtime = result?.getOrNull() ?: return@collectLatest
                val player = runtime.player()
                bridge = player
                val playbackControls = runtime.playbackOwner()
                playbackOwner = playbackControls
                lyricsOwner = runtime.lyricsOwner()
                sourceOwner = runtime.source()
                val owner = runtime.settings()
                settingsOwner = owner
                outputChoices = emptyList()
                val lyricSubscription = player.subscribeLyrics()
                val visualizerSubscription = player.subscribeVisualizer()
                try {
                    withContext(Dispatchers.IO) { owner.playerPreferenceOptions() }.let { preferenceOptions = it }
                    coroutineScope {
                        launch {
                            service.outputs.routes.map { routes -> routes.firstOrNull { it.selected }?.let { it.id to it.name } }
                                .distinctUntilChanged().collect { route ->
                                    playbackControls.observeLocalOutput(route?.let { "android:${it.first}" }, route?.second)
                                }
                        }
                        launch { while (isActive) {
                            val frame = withContext(Dispatchers.Default) { player.nextWaveform() }
                            try { waveform = frame.mediaId() to frame.amplitudes() } finally { frame.destroy() }
                        } }
                        launch {
                            snapshotFlow { currentId?.mediaUri }.collectLatest { uri ->
                                metadataLinks = null
                                if (uri == null) return@collectLatest
                                try {
                                    val loaded = player.metadataLinks(uri, null)
                                    if (bridge === player && currentId?.mediaUri == uri) metadataLinks = loaded
                                } catch (cancelled: CancellationException) { throw cancelled }
                                catch (error: Exception) { reportError(error) }
                            }
                        }
                        launch {
                            while (isActive) {
                                val raw = withContext(Dispatchers.Default) { lyricSubscription.next() }
                                val previous = sourceLyrics
                                if (raw.documentChanged(previous)) lyricsOffset = 0L
                                sourceLyrics = raw
                                withContext(NonCancellable + readings) { previous?.destroy() }
                                refreshLyrics(player)
                            }
                        }
                        launch {
                            while (isActive) {
                                levels = withContext(Dispatchers.Default) { visualizerSubscription.next() }
                                visualizerObservedAt = SystemClock.elapsedRealtimeNanos()
                            }
                        }
                        launch {
                            while (isActive) {
                                val event = withContext(Dispatchers.Default) { player.nextLyricsEvent() }
                                try {
                                    event.dictionaryStatus()?.let(::showDictionary)
                                    val media = event.mediaId()
                                    val query = event.query()
                                    if (media == lyricsToken) {
                                        if (query != null && lyricsSearch == (media to query)) {
                                            lyricsResults = if (event.error() == null) event.results() else null
                                            lyricsSearching = false
                                        }
                                        event.error()?.let { reportError(Exception(it)) }
                                        if (event.saved()) showFeedback(translate("Saved"))
                                    }
                                } finally { event.destroy() }
                            }
                        }
                        launch {
                            service.playback.collect { update ->
                                val changed = update?.transport?.current?.id != currentId
                                val row = update?.transport?.current?.row
                                val previousRow = playback?.transport?.current?.row
                                val rowChanged = if (row == null) previousRow != null else previousRow == null ||
                                    row !== previousRow && !row.sameRow(previousRow)
                                if (rowChanged) {
                                    currentItem = row?.track()
                                    currentContextId = row?.contextId()
                                    currentRow = row
                                    currentContext = row?.let { Triple(it.contextTitle(), it.contextKind(), it.contextCategory()) }
                                }
                                favorite = update?.favorite ?: false
                                sourceLabels = update?.sourceLabels.orEmpty()
                                playback = update
                                if (changed) refreshLyrics(player)
                            }
                        }
                    }
                } finally {
                    bridge = null
                    settingsOwner = null
                    owner.destroy()
                    preferenceOptions = null
                    metadataLinks = null
                    waveform = null
                    lyricsSearch = null
                    lyricsResults = null
                    lyricsSearching = false
                    dictionaryState = null
                    connection.clearSticky("dictionary")
                    lyrics = null
                    levels = emptyList()
                    lyricSubscription.destroy()
                    visualizerSubscription.destroy()
                    playbackOwner?.destroy()
                    playbackOwner = null
                    lyricsOwner?.destroy()
                    lyricsOwner = null
                    sourceOwner?.destroy()
                    sourceOwner = null
                    player.destroy()
                }
            }
        }
        } finally {
            val source = sourceLyrics
            sourceLyrics = null
            withContext(NonCancellable + readings) { source?.destroy() }
            readings.close()
        }
    }

    private fun action(block: suspend () -> Unit) = connection.runAction(block)
    private suspend fun changeSettings(change: (SettingsOwner) -> Unit) {
        val current = settingsOwner ?: return
        withContext(Dispatchers.IO) { change(current) }
    }
    fun editPreferences(edit: SettingsOwner.() -> Unit) = action { changeSettings(edit) }
    /** Turns audio analysis on in [form], then runs [then]: what asked for it. */
    fun turnOnAnalysis(form: AnalysisForm, then: () -> Unit) = action { changeSettings { it.setAnalysisForm(form) }; then() }
    /** The Video toggle: every track with a video plays it, or none does. */
    fun toggleVideo() {
        val on = videoToggle != true
        editPreferences { setVideoMode(on) }
    }
    fun lyricsPreference(edit: SettingsOwner.() -> Unit) = action { changeSettings(edit) }
    fun visualizerAppearance(edit: SettingsOwner.() -> Unit) = action { changeSettings(edit) }
    fun visualizerFrameLimit(value: Int) = action { changeSettings { it.setVisualizerFrameLimit(value.toUInt()) } }
    fun visualizerPreset(slot: ULong, save: Boolean) = action { changeSettings { it.updateVisualizerPreset(slot, save) } }
    suspend fun importVisualizer(text: String) = changeSettings { it.importVisualizerPreset(text) }
    fun exportVisualizer(export: (String) -> Unit) = action {
        val current = settingsOwner ?: return@action
        val text = withContext(Dispatchers.IO) { current.exportVisualizerPreset() }
        export(text)
    }
    fun searchLyrics(token: CurrentMediaId, artist: String, title: String) = action {
        val query = LyricsQuery(artist.trim(), title.trim())
        lyricsSearch = token to query
        lyricsResults = null
        lyricsSearching = true
        lyricsOwner?.search(token, query)
    }
    fun previewLyrics(token: CurrentMediaId, result: LyricsSearchResult) = action { lyricsOwner?.preview(token, result) }
    /** The lyrics editor: open while it shows, its changes showing until [editEnd] saves or puts them back. */
    fun editBegin(token: CurrentMediaId) = action { lyricsOwner?.editBegin(token) }
    fun editText(token: CurrentMediaId, text: String) = action { lyricsOwner?.editText(token, text) }
    /** Times the line at `line`, or the next one to time, where playback is now. */
    fun editTimeLine(token: CurrentMediaId, line: Int?) = action { lyricsOwner?.editTimeLine(token, line?.toUInt(), lyricsPositionNow()) }
    fun editTimeWord(token: CurrentMediaId, line: Int) = action { lyricsOwner?.editTimeWord(token, line.toUInt(), lyricsPositionNow()) }
    fun editLineStart(token: CurrentMediaId, line: Int, millis: ULong?) = action { lyricsOwner?.editLineStart(token, line.toUInt(), millis) }
    fun editUndo(token: CurrentMediaId) = action { lyricsOwner?.editUndo(token) }
    fun editRedo(token: CurrentMediaId) = action { lyricsOwner?.editRedo(token) }
    fun editEnd(token: CurrentMediaId, save: Boolean) = action { lyricsOwner?.editEnd(token, save) }
    /** Where playback is in the lyrics' time, with the offset they show at. */
    fun lyricsPositionNow(): ULong = (positionNow().toLong() + lyricsOffset).coerceAtLeast(0L).toULong()
    fun saveLyrics(token: CurrentMediaId, export: () -> Unit) = action {
        if (lyricsOwner?.saveCurrentToSource(token, lyricsOffset) != true) export()
    }
    fun clearLyrics(token: CurrentMediaId) = action {
        if (currentId != token) return@action
        lyricsOwner?.clearFetched(token)
        changeSettings { it.suppressFetchedLyrics(token.mediaUri) }
        bridge?.let { refreshLyrics(it) }
    }
    fun requestLyrics() { currentId?.let { lyricsOwner?.load(it) } }
    /** The playing video's Subtitles menu: off, the lyrics' own lines, its subtitles and the file's tracks. */
    fun videoSubtitles(): List<VideoSubtitleChoice> {
        // Read for its state: the menu follows the lyrics as they change.
        currentLyrics
        val source = sourceLyrics ?: return emptyList()
        return videoSubtitleChoices(source, tracks ?: MediaTracks(emptyList(), null, emptyList(), null, emptyList()),
            settings?.playback?.lyricsOnVideo != false)
    }
    /** Shows `subtitle` on the playing video's picture. */
    fun showVideoSubtitle(subtitle: VideoSubtitle) = action {
        if (subtitle !is VideoSubtitle.Track) changeSettings { it.setLyricsOnVideo(subtitle !is VideoSubtitle.Off) }
        bridge?.setSubtitleTrack((subtitle as? VideoSubtitle.Track)?.id)
        val label = when (subtitle) {
            is VideoSubtitle.Subtitles -> subtitle.label
            VideoSubtitle.Lyrics -> null
            else -> return@action
        }
        lyricsToken?.let { lyricsOwner?.chooseSubtitle(it, label) }
    }
    fun prepareDictionary() = action { lyricsOwner?.japaneseDictionary() }
    suspend fun lyricsText(token: CurrentMediaId, offset: Long = lyricsOffset): String = withContext(readings) {
        check(currentId == token) { translate("This isn't available") }
        sourceLyrics?.takeIf { it.mediaId() == token }?.text(offset) ?: error(translate("No lyrics available."))
    }
    fun exportLyrics(uri: Uri, token: CurrentMediaId, offset: Long) = action {
        val text = lyricsText(token, offset)
        withContext(Dispatchers.IO) {
            val output = connection.getApplication<Application>().contentResolver.openOutputStream(uri, "wt")
                ?: error(translate("Save Lyrics"))
            output.bufferedWriter().use { it.write(text) }
        }
        showFeedback(translate("Saved"))
    }
    suspend fun drawing(targets: List<Double>, width: Float, height: Float, frameNanos: Long, accent: AndroidRgb): AndroidVisualizerDrawing? {
        val player = bridge ?: return null
        return withContext(Dispatchers.Default) {
            player.visualizerDrawing(targets, width.toDouble(), height.toDouble(), frameNanos.toULong(), accent)
        }
    }

    fun togglePlayback() = action { service?.let { if (playback?.transport?.desiredPlaying == true) it.pause() else it.play() } }
    fun next() {
        if (connection.debugLogging) AppLog.debug("player", "Player next clicked run=${currentId?.run}")
        action { service?.next() }
    }
    fun previous() = action { service?.previous() }
    fun seek(millis: ULong) = action { service?.seekMillis(millis) }
    fun seekBy(millis: Long) = action {
        val current = playbackOwner ?: return@action
        withContext(Dispatchers.IO) { current.seekBy(millis) }
    }
    fun seekFromLyrics(token: CurrentMediaId, millis: ULong) = action {
        if (token == currentId) service?.seekMillis(playbackPositionForLyricsPosition(millis, lyricsOffset))
    }
    fun favorite() {
        val current = playback ?: return
        val uri = current.transport.current?.id?.mediaUri ?: return
        val favorite = !this.favorite
        if (connection.debugLogging) AppLog.debug("player", "Player favorite clicked run=${currentId?.run} requested=$favorite")
        action { sourceOwner?.setFavoriteWithResult(FavoriteTarget.Track(uri), favorite) }
    }
    fun shuffle() = action {
        val current = playbackOwner ?: return@action
        withContext(Dispatchers.IO) { current.toggleShuffle() }
    }
    fun autoDj() = action {
        val current = playbackOwner ?: return@action
        withContext(Dispatchers.IO) { current.toggleAutoDj() }
    }
    fun sleepTimer(request: SleepTimerRequest) = action {
        val current = playbackOwner ?: return@action
        withContext(Dispatchers.IO) { current.setSleepTimer(request) }
    }
    fun repeat() = action {
        val current = playbackOwner ?: return@action
        withContext(Dispatchers.IO) { current.cycleRepeat() }
    }
    suspend fun queuePage(offset: ULong, search: String = ""): PreparedQueuePage? = withContext(Dispatchers.Default) {
        playbackOwner?.queuePage(offset, 80u, search)
    }
    suspend fun createQueuePlaylist(name: String, sourceId: String?, public: Boolean?) {
        val source = sourceOwner ?: return
        val selection = playbackOwner?.selection() ?: return
        try { createPlaylist(source, sourceId, name, selection, public, null)?.settingsError?.let { error(it) } }
        finally { selection.destroy() }
        connection.showFeedback(translate("Saved"))
    }
    fun activateQueue(position: ULong) = action { playbackOwner?.activate(position) }
    fun removeQueue(position: ULong) = action { playbackOwner?.remove(position) }
    fun removeQueue(positions: List<ULong>) = action { playbackOwner?.removeMany(QueueSelection.Positions(positions)) }
    /** Moves the rows at `positions` together before `target` (after it with `after`), or to the end. */
    suspend fun moveQueue(positions: List<ULong>, target: ULong?, after: Boolean = false) {
        val current = playbackOwner ?: return
        val destination = target?.let { if (after) QueueReorderTarget.After(it) else QueueReorderTarget.Before(it) } ?: QueueReorderTarget.End
        withContext(Dispatchers.IO) { current.reorder(QueueSelection.Positions(positions), destination) }
    }
    fun clearQueue(includeCurrent: Boolean) = action { playbackOwner?.clear(includeCurrent) }
    fun visualizer(enabled: Boolean) = action { bridge?.setVisualizerEnabled(enabled) }
    suspend fun castingNetworks(): List<AndroidCastNetwork> = withContext(Dispatchers.IO) {
        bridge?.castNetworks().orEmpty()
    }
    suspend fun outputs(): List<RemoteOutput> {
        outputChoices = emptyList()
        streamOutputs = app.rufin.rufin.core.streamOutputs()
        val choices = playbackOwner?.remoteOutputs().orEmpty()
        outputChoices = choices
        return choices
    }
    suspend fun selectOutput(output: PlaybackOutput) { playbackOwner?.chooseOutput(output) }
    fun playsLiveRoute(output: RemoteOutput): Boolean = playbackOwner?.playsLiveRoute(output) == true
    /** The renderers added by address, as this device last reached them. */
    fun addedRenderers(): List<AddedRenderer> = playbackOwner?.addedRenderers().orEmpty()
    /** Asks the renderer at `entry` from this device. */
    suspend fun checkRenderer(entry: String): AddedRenderer? = playbackOwner?.checkRenderer(entry)
    /** Keeps the renderers added by address as the user typed them. */
    suspend fun saveRenderers(entries: List<String>) = changeSettings { it.setCastRenderers(entries) }
    suspend fun chooseLiveRoute(output: RemoteOutput, live: Boolean) { playbackOwner?.chooseLiveRoute(output, live) }
    suspend fun selectAndroidOutput(routeId: String) {
        playbackOwner?.chooseOutput(PlaybackOutput.Local)
        // Android's routing chooses the output again: Rufin holds none.
        settings?.playback?.audioOutput?.let { setBitPerfect(it, false) }
        service?.outputs?.select(routeId)
    }
    suspend fun bitPerfectOutputs(): List<BitPerfectOutputView> = withContext(Dispatchers.IO) { bridge?.bitPerfectOutputs().orEmpty() }
    /** Turns bit-perfect playback on for the output [id], once Android lets Rufin use it, or off. */
    suspend fun setBitPerfect(id: String, on: Boolean) {
        if (on) service?.outputs?.allow(id)
        withContext(Dispatchers.IO) { playbackOwner?.setBitPerfect(id, on) }
    }
    /** Plays the quiet tone through the output of [options], held and playing as they say, once Android lets Rufin
     *  use the output. */
    suspend fun checkOutput(options: BitPerfectOptions) {
        service?.outputs?.allow(options.output)
        withContext(Dispatchers.IO) { playbackOwner?.checkOutput(options) }
    }
    /** Saves how the output of [options] plays held. Another mode checks it again, which holds it: Android is asked
     *  to let Rufin use it first. */
    suspend fun saveBitPerfectOptions(options: BitPerfectOptions) {
        val saved = settings?.playback?.bitPerfectOptions?.find { it.output == options.output }
        if (options.fullMode != (saved?.fullMode ?: false)) service?.outputs?.allow(options.output)
        withContext(Dispatchers.IO) { playbackOwner?.saveBitPerfectOptions(options) }
    }
    fun volume(value: Double) = action { service?.setVolume(value) }
    /** Moves the volume one volume step up (1) or down (-1), as a volume shortcut does. */
    fun stepVolume(direction: Int) = action {
        val step = (connection.preferences?.volumeStep?.toInt() ?: 5) / 100.0
        playbackOwner?.adjustVolume(direction * step)
    }
    fun toggleMute() = action {
        val muted = playbackOwner?.toggleMute() ?: return@action
        connection.showFeedback(translate(if (muted) "Muted" else "Unmuted"), control = true)
    }
    fun reportError(error: Exception) = action { throw error }
}

@Composable
internal fun rememberPlayerConnection(connection: RufinConnection): PlayerConnection {
    val player = remember(connection) { PlayerConnection(connection) }
    LaunchedEffect(player) {
        try { player.observe() }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { player.reportError(error) }
    }
    // An output held from before is asked for while the app is in front, where Android can show the question.
    val held = player.settings?.playback?.let { playback -> playback.audioOutput?.takeIf { it in playback.bitPerfectOutputs } }
    LaunchedEffect(player.service, held) { held?.let { player.service?.outputs?.allow(it) } }
    return player
}

/** The outputs Rufin can hold, as the bit-perfect settings show them: they follow what RufinService lists, the
 *  settings and a running check. */
@Composable
internal fun rememberBitPerfectOutputs(player: PlayerConnection): List<BitPerfectOutputView> {
    val listed = player.service?.outputs?.holdable?.collectAsState()?.value
    val playback = player.settings?.playback
    val setup = player.playback?.controls?.outputSetup
    return produceState(emptyList(), player.bridge, listed, playback, setup) { value = player.bitPerfectOutputs() }.value
}
