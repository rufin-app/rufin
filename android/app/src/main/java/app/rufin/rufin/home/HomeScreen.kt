package app.rufin.rufin.home

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import android.os.PowerManager
import android.util.SizeF
import android.widget.RemoteViews
import androidx.media3.common.util.UnstableApi
import app.rufin.rufin.RufinService
import app.rufin.rufin.browse.noFilters
import app.rufin.rufin.browse.title
import app.rufin.rufin.core.AndroidLyricsState
import app.rufin.rufin.core.AndroidPlaybackUpdate
import app.rufin.rufin.core.AndroidPreferencesState
import app.rufin.rufin.core.AndroidQuickMixTile
import app.rufin.rufin.core.AndroidHomeSectionKind
import app.rufin.rufin.core.AndroidRuntime
import app.rufin.rufin.core.routeMediaId
import app.rufin.rufin.core.translate
import app.rufin.rufin.diagnostics.AppLog
import app.rufin.rufin.player.MediaLibraryTree
import app.rufin.rufin.shared.library.LibraryField
import app.rufin.rufin.shared.playback.PlaybackOutput
import app.rufin.rufin.shared.playback.SleepTimerView
import app.rufin.rufin.shared.rufin_core.CollectionCategory
import app.rufin.rufin.shared.rufin_core.CurrentLyrics
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.ui.clockText
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

/** Keeps the home screen current while Rufin runs: draws the widgets from what plays and what the library holds,
 *  as the settings color them, publishes the app icon's shortcuts and tells the Quick Settings tiles to read
 *  their state again. It reads only what a placed widget or a shown shortcut needs. */
@UnstableApi
@OptIn(FlowPreview::class)
internal class HomeScreen(private val service: RufinService, private val core: AndroidRuntime) {
    private val context: Context = service.applicationContext
    private val manager: AppWidgetManager = AppWidgetManager.getInstance(context)
    private val settings = HomeSettings(context)
    private val player = core.player()
    private val library = core.library()
    private val radio = core.radio()
    private val more = core.more()
    private val queue = core.playbackOwner()
    private val painter = WidgetPainter(context, player)
    private val theme = MutableStateFlow<AndroidPreferencesState?>(null)
    @Volatile private var inRoom = false
    private val playerAsked = Channel<Unit>(Channel.CONFLATED)
    private val libraryAsked = Channel<Unit>(Channel.CONFLATED)
    private val listeningAsked = Channel<Unit>(Channel.CONFLATED)
    private val lyricsAsked = MutableStateFlow(0)
    private var shelves = emptyMap<ShelfContent, List<Tile>>()
    private var quickMix = emptyList<AndroidQuickMixTile>()
    private var listening: Listening? = null

    private fun placed(widget: Class<out HomeWidget>): IntArray = manager.getAppWidgetIds(ComponentName(context, widget))

    /** Draws every widget again: one was placed or resized, a setup or a color changed. */
    fun redraw() {
        playerAsked.trySend(Unit)
        libraryAsked.trySend(Unit)
        listeningAsked.trySend(Unit)
        lyricsAsked.value++
    }

    /** Draws what plays now, for a command that ends the service once it ran. */
    suspend fun drawPlayer() = guarded("player") { drawNow() }

    suspend fun run() {
        try {
            coroutineScope {
                launch { followTheme() }
                launch { followRoom() }
                launch { followLibrary() }
                launch { settings.changes.collect { redraw() } }
                launch { followPlayback() }
                launch { followSleepTimer() }
                launch { for (ask in playerAsked) guarded("player") { drawNow() } }
                launch { for (ask in libraryAsked) { delay(400); guarded("library") { loadLibrary(); drawLibrary() } } }
                launch { for (ask in listeningAsked) { delay(400); guarded("listening") { loadListening(); drawListening() } } }
                launch { followLyrics() }
                awaitCancellation()
            }
        } finally {
            withContext(NonCancellable) { queue.destroy(); more.destroy(); radio.destroy(); library.destroy(); player.destroy() }
        }
    }

    /** Draws once the theme is read, which draws every widget the first time: until then they keep what they show,
     *  rather than drawing in colors that are not the app's. */
    private suspend fun guarded(what: String, work: suspend () -> Unit) {
        if (theme.value == null) return
        try { work() }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { AppLog.warn("home", "Could not draw the $what widgets", error) }
    }

    private suspend fun followTheme() {
        val preferences = core.preferences()
        val packaged = context.assets.list("").orEmpty().filter { it.endsWith(".po") }.map { it.removeSuffix(".po") }
        val subscription = preferences.subscribe(packaged)
        try {
            while (true) {
                val state = withContext(Dispatchers.Default) { subscription.next() }
                settings.keepThemeColors(WidgetColors.of(app.rufin.rufin.settings.themeScheme(state, true, context).first),
                    WidgetColors.of(app.rufin.rufin.settings.themeScheme(state, false, context).first))
                theme.value = state
                redraw()
            }
        } finally { subscription.destroy(); preferences.destroy() }
    }

    private suspend fun followRoom() {
        val room = core.room()
        val changes = room.changes()
        try {
            while (true) {
                val listening = withContext(Dispatchers.Default) { changes.next() }.room != null
                if (listening != inRoom) { inRoom = listening; playerAsked.trySend(Unit) }
            }
        } finally { changes.destroy(); room.destroy() }
    }

    /** The library's lists read again once its changes settle: a scan commits many in a row. */
    private suspend fun followLibrary() {
        val source = core.source()
        val catalog = source.changes()
        val owner = core.settings()
        val committed = owner.subscribePreferences()
        try {
            merge(
                flow { while (true) { withContext(Dispatchers.Default) { catalog.next() } ?: break; emit(Unit) } },
                flow { while (true) { withContext(Dispatchers.Default) { committed.next() }; emit(Unit) } },
            ).debounce(1_500).collect { libraryAsked.trySend(Unit) }
        } finally { committed.destroy(); owner.destroy(); catalog.destroy(); source.destroy() }
    }

    /** What the player widgets and the tiles show of the playback state, without what moves as it plays. */
    private data class Shown(val uri: String?, val title: String, val subtitle: String, val info: String, val cover: Int?,
        val playing: Boolean, val favorite: Boolean, val shuffle: Boolean, val live: Boolean, val autoDj: Boolean,
        val sleep: SleepTimerView?, val position: ULong?, val revision: ULong?)

    private fun outputName(state: AndroidPlaybackUpdate): String =
        (state.controls.playbackOutput as? PlaybackOutput.Remote)?.v1?.name ?: translate("This device")

    private fun shown(state: AndroidPlaybackUpdate?): Shown? {
        val current = state?.transport?.current ?: return null
        val track = current.row.track()
        return Shown(current.id.mediaUri, track.metadata.title, track.metadata.artist,
            (state.sourceLabels + outputName(state)).joinToString(" · "), track.artworkBinding?.contentHashCode(),
            state.transport.desiredPlaying, state.favorite, state.controls.shuffleEnabled, current.live != null,
            state.controls.autoDjEnabled, state.controls.sleepTimer, state.queue.currentIndex, state.queue.revision)
    }

    private fun now(state: AndroidPlaybackUpdate?): Now? {
        val current = state?.transport?.current ?: return null
        val track = current.row.track()
        return Now(track.metadata.title, track.metadata.artist, (state.sourceLabels + outputName(state)).joinToString(" · "),
            track.artworkBinding, state.transport.desiredPlaying, state.favorite, state.controls.shuffleEnabled, current.live != null,
            state.controls.autoDjEnabled, state.controls.sleepTimer?.let(::sleepTimerLeft), inRoom)
    }

    private suspend fun followPlayback() {
        var track: String? = null
        service.playback.map(::shown).distinctUntilChanged().collect { state ->
            playerAsked.trySend(Unit)
            lyricsAsked.value++
            HomeTiles.refresh()
            // A track that ended is a listen the overview counts.
            if (state?.uri != track) { track = state?.uri; listeningAsked.trySend(Unit) }
            // The timer started last is the one the tile's press starts again.
            state?.sleep?.let { settings.sleepTimer = it.choice to it.finishTrack }
        }
    }

    /** A running timer's time left moves without the playback state changing. */
    private suspend fun followSleepTimer() {
        while (true) {
            delay(30_000)
            if (service.playback.value?.controls?.sleepTimer?.endsAtUnixMillis != null) {
                playerAsked.trySend(Unit)
                HomeTiles.refresh()
            }
        }
    }

    private fun colors() = WidgetColors.of(context, theme.value, settings)
    private val tinted get() = settings.palette == WidgetPalette.Cover && !settings.transparent

    private inline fun update(id: Int, draw: (SizeF) -> RemoteViews) {
        try { manager.updateAppWidget(id, sized(context, manager, id, draw)) }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { AppLog.warn("home", "Could not update a widget", error) }
    }

    /** The queue from the current entry on, `lines` of it. */
    private suspend fun queueLines(state: AndroidPlaybackUpdate?, lines: Int): List<QueueLine> {
        val position = state?.queue?.currentIndex ?: return emptyList()
        val page = queue.queuePage(position, lines.toUInt(), "")
        return page.rows.mapIndexed { index, row ->
            val track = row.track()
            val place = page.windowOffset + index.toULong()
            QueueLine(place, track.metadata.title, track.metadata.artist, clockText(track.metadata.durationMillis.coerceAtLeast(0).toULong()),
                track.artworkBinding, place == position)
        }
    }

    private suspend fun drawNow() {
        val widgets = placed(NowPlayingWidget::class.java) + placed(QueueWidget::class.java)
        if (widgets.isEmpty()) return
        // Until the playback state is read, what plays is not known: the widgets keep what they show.
        val state = service.playback.value ?: return
        val now = now(state)
        val colors = colors()
        widgets.forEach { id -> update(id) { size -> painter.nowPlaying(now, colors, tinted, size) { lines -> queueLines(state, lines) } } }
    }

    private fun tile(row: app.rufin.rufin.core.AndroidBrowseRow): Tile {
        val station = row.station
        val saved = row.saved
        return when {
            station != null -> Tile(station.name, station.artworkBinding, MediaLibraryTree.playId(row), HomeIntents.PAGE, routeMediaId(Route.Radio))
            saved != null -> Tile(saved.name, null, MediaLibraryTree.playId(row), HomeIntents.SAVED_LIST, saved.id,
                picture = library.savedPicture(saved.id))
            else -> Tile(row.title, row.artworkIdentity, MediaLibraryTree.playId(row), HomeIntents.PAGE, row.route?.let(::routeMediaId))
        }
    }

    /** The albums that lead the list ordered by `field`, which a section of Home lists too. */
    private suspend fun albums(field: LibraryField): List<Tile> {
        val opened = library.open(Route.Albums, CollectionCategory.ALBUMS, "", field, true, noFilters, null, null, true)
        try { return opened.rows.take(SHELF_TILES).map(::tile) }
        finally { opened.view.destroy(); opened.reading.destroy() }
    }

    private suspend fun tiles(content: ShelfContent): List<Tile> = when (content) {
        ShelfContent.Saved -> library.pins(0UL, SHELF_TILES.toUInt()).rows.map(::tile)
        ShelfContent.RecentlyPlayed -> albums(LibraryField.LAST_PLAYED)
        ShelfContent.NewlyAdded -> albums(LibraryField.DATE_ADDED)
        ShelfContent.MostPlayed -> albums(LibraryField.PLAY_COUNT)
        ShelfContent.RecentlyReleased -> albums(LibraryField.RELEASE_DATE)
        ShelfContent.Radio -> radio.page().stations.take(SHELF_TILES).map { station ->
            Tile(station.name, station.artworkBinding, MediaLibraryTree.stationId(station), HomeIntents.PAGE, routeMediaId(Route.Radio))
        }
    }

    /** The Quick mix entries Home shows. */
    private suspend fun quickMixEntries(): List<AndroidQuickMixTile> {
        val opened = library.open(Route.Home, CollectionCategory.TRACKS, "", null, false, noFilters, null, null, true)
        try { return opened.home.firstOrNull { it.kind == AndroidHomeSectionKind.QUICK_MIX }?.quickMix.orEmpty() }
        finally { opened.view.destroy(); opened.reading.destroy() }
    }

    private suspend fun loadLibrary() {
        val sourced = service.hasSelectedSource()
        val wanted = placed(ShelfWidget::class.java).map { settings.shelf(it).content }.toSet()
        shelves = wanted.associateWith { content ->
            if (!sourced) emptyList() else try { tiles(content) }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { AppLog.warn("home", "Could not read ${content.name} for a widget", error); emptyList() }
        }
        val mixes = placed(QuickMixWidget::class.java).isNotEmpty() || settings.shortcuts.any { it.first == HomeShortcut.QuickMix && it.second }
        quickMix = if (!sourced || !mixes) emptyList() else try { quickMixEntries() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { AppLog.warn("home", "Could not read Quick mix for the home screen", error); emptyList() }
        HomeShortcuts.publish(context, settings, quickMix, colors())
    }

    private fun page(content: ShelfContent) = when (content) {
        ShelfContent.Saved -> HomeIntents.pendingOpen(context, HomeIntents.SAVED)
        ShelfContent.Radio -> HomeIntents.pendingOpen(context, HomeIntents.PAGE, routeMediaId(Route.Radio))
        else -> HomeIntents.pendingOpen(context, HomeIntents.PAGE, routeMediaId(Route.Albums))
    }

    private suspend fun drawLibrary() {
        val colors = colors()
        placed(ShelfWidget::class.java).forEach { id ->
            val shelf = settings.shelf(id)
            update(id) { size -> painter.shelf(shelf, shelves[shelf.content].orEmpty(), colors, size, page(shelf.content)) }
        }
        placed(QuickMixWidget::class.java).forEach { id -> update(id) { size -> painter.quickMix(quickMix.map { Mix(it.entry, it.title, it.icon) }, colors, size) } }
    }

    private suspend fun loadListening() {
        if (placed(ListeningWidget::class.java).isEmpty()) { listening = null; return }
        val today = Calendar.getInstance()
        val report = more.activityOverview(today.get(Calendar.YEAR), (today.get(Calendar.MONTH) + 1).toUByte())
        val tracks = report.tracks.take(LISTENING_TRACKS)
        listening = Listening(SimpleDateFormat("LLLL", Locale.getDefault()).format(Date()),
            report.artists.firstOrNull()?.let { Tile(it.name, it.artworkBinding, MediaLibraryTree.addressId(it.mediaUri), HomeIntents.OVERVIEW, null) },
            tracks.map { QueueLine(0UL, it.title, it.artist, "", it.artworkBinding, false) },
            tracks.map { MediaLibraryTree.addressId(it.mediaUri) })
    }

    private suspend fun drawListening() {
        val report = listening ?: return
        val colors = colors()
        placed(ListeningWidget::class.java).forEach { id -> update(id) { size -> painter.listening(report, colors, size) } }
    }

    /** Lyrics are read only while a Lyrics widget is placed, and step with the line being sung while the screen
     *  is on. */
    private suspend fun followLyrics(): Unit = coroutineScope {
        var reading: kotlinx.coroutines.Job? = null
        lyricsAsked.collect {
            val wanted = placed(LyricsWidget::class.java).isNotEmpty()
            if (wanted && reading == null) reading = launch { readLyrics() }
            if (!wanted) { reading?.cancel(); reading = null }
        }
    }

    private suspend fun readLyrics() {
        val subscription = player.subscribeLyrics()
        // Lyrics are read only for who asks, so that a track nobody reads the lyrics of costs nothing. Placing a
        // Lyrics widget asks: while one is placed, the widget asks for what plays, as the app's lyrics panel does.
        val owner = core.lyricsOwner()
        var source: CurrentLyrics? = null
        val lyrics = MutableStateFlow<AndroidLyricsState?>(null)
        val power = context.getSystemService(PowerManager::class.java)
        try {
            coroutineScope {
                launch {
                    while (isActive) {
                        val next = withContext(Dispatchers.Default) { subscription.next() }
                        val previous = source
                        source = next
                        lyrics.value = withContext(Dispatchers.Default) { player.currentLyrics(next) }
                        previous?.destroy()
                    }
                }
                launch {
                    combine(service.playback.map { it?.transport?.current?.id }.distinctUntilChanged(),
                        lyrics.map { it?.mediaId }.distinctUntilChanged()) { id, _ -> id }
                        .collect { id -> if (id != null) withContext(Dispatchers.Default) { owner.load(id) } }
                }
                // What plays, by the id lyrics are read for: it settles as the track starts, after its lyrics may have come.
                val playing = service.playback.map { it?.transport?.current?.id to (it?.transport?.desiredPlaying == true) }.distinctUntilChanged()
                combine(lyrics, playing, lyricsAsked) { state, plays, _ -> state to plays.second }.collectLatest { (state, plays) ->
                    while (true) {
                        val frame = state?.snapshot?.frame(service.positionNow(), 0L, false, true, 0u, 0u)
                        if (power.isInteractive) guarded("lyrics") { drawLyrics(state, frame?.activeLine?.toInt()) }
                        val wait = frame?.updateAfterMillis ?: break
                        if (!plays) break
                        delay(wait.toLong().coerceIn(100, 60_000))
                    }
                }
            }
        } finally {
            withContext(NonCancellable) { subscription.destroy(); source?.destroy(); owner.destroy() }
        }
    }

    private suspend fun drawLyrics(state: AndroidLyricsState?, active: Int?) {
        val playback = service.playback.value ?: return
        val now = now(playback)
        val colors = colors()
        val current = state?.takeIf { it.mediaId != null && it.mediaId == playback.transport.current?.id }
        val lines = current?.takeIf { !it.instrumental }?.document?.lines?.takeIf { it.isNotEmpty() }
        // A track without lyrics says so, as the app's lyrics do; one whose lyrics are still read says nothing yet.
        val shown = if (now == null) null else if (lines == null) LyricLines("", "", when {
            current?.instrumental == true -> translate("Instrumental")
            current == null || current.loading -> ""
            else -> translate("No lyrics available.")
        }) else {
            val synced = lines.any { it.startMillis != null }
            // Unsynced lyrics show how they begin.
            val at = if (synced) active ?: -1 else 0
            fun near(from: Int, step: Int): String {
                var index = from + step
                while (index in lines.indices && lines[index].text.isBlank()) index += step
                return lines.getOrNull(index)?.text.orEmpty()
            }
            LyricLines(if (synced) near(at, -1) else "", lines.getOrNull(at)?.text.orEmpty(), near(at, 1))
        }
        placed(LyricsWidget::class.java).forEach { id ->
            update(id) { size -> painter.lyrics(now, shown, colors, tinted, size) { queueLines(playback, it) } }
        }
    }

    companion object {
        /** The most a Shelf shows: two lines of four. */
        private const val SHELF_TILES = 8
        private const val LISTENING_TRACKS = 5

        /** Asks the running Rufin to draw its widgets again; false while it does not run. */
        fun redraw(): Boolean = RufinService.running?.home?.also { it.redraw() } != null
    }
}
