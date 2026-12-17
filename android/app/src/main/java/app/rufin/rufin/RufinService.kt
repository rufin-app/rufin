package app.rufin.rufin

import android.annotation.SuppressLint
import app.rufin.rufin.player.AndroidAudioFocus
import app.rufin.rufin.platform.AndroidAudioTrack
import app.rufin.rufin.platform.AndroidLibraryObserver
import app.rufin.rufin.player.AndroidOutputRoutes
import app.rufin.rufin.platform.AndroidPermissions
import app.rufin.rufin.player.RufinPlayer
import app.rufin.rufin.player.ArtworkProvider
import app.rufin.rufin.player.MediaLibraryTree
import app.rufin.rufin.home.HomeIntents
import app.rufin.rufin.home.HomeScreen
import app.rufin.rufin.home.HomeSettings
import app.rufin.rufin.shared.rufin_core.SleepTimerRequest

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.pm.PackageManager
import android.media.AudioManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.Bundle
import app.rufin.rufin.diagnostics.AppLog
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.DefaultMediaNotificationProvider
import androidx.media3.session.CommandButton
import androidx.media3.session.LibraryResult
import androidx.media3.session.MediaLibraryService
import androidx.media3.session.MediaLibraryService.LibraryParams
import androidx.media3.session.MediaLibraryService.MediaLibrarySession
import androidx.media3.session.MediaSession
import androidx.media3.session.SessionCommand
import androidx.media3.session.SessionResult
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import com.google.common.util.concurrent.SettableFuture
import androidx.media3.session.MediaStyleNotificationHelper
import app.rufin.rufin.core.AndroidPlaybackUpdate
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.library.FavoriteTarget
import app.rufin.rufin.shared.playback.*
import app.rufin.rufin.shared.library.QueueRepeatMode
import app.rufin.rufin.core.AndroidStorage
import app.rufin.rufin.shared.rufin_core.StorageReset
import app.rufin.rufin.platform.AndroidKeyring
import app.rufin.rufin.platform.AndroidDocuments
import app.rufin.rufin.core.AndroidRuntime
import app.rufin.rufin.core.AndroidSystem
import app.rufin.rufin.core.installCatalogs
import app.rufin.rufin.core.setCatalogSource
import app.rufin.rufin.core.AndroidCatalogSource
import app.rufin.rufin.core.installTranslations
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.channels.awaitClose

@UnstableApi
class RufinService : MediaLibraryService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var runtimeJob: Job? = null
    private val mutableRuntime = MutableStateFlow<Result<AndroidRuntime>?>(null)
    val runtime = mutableRuntime.asStateFlow()
    private val mutablePlayback = MutableStateFlow<AndroidPlaybackUpdate?>(null)
    val playback = mutablePlayback.asStateFlow()
    private val mutablePlaybackNotices = MutableSharedFlow<String>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val playbackNotices = mutablePlaybackNotices.asSharedFlow()
    private lateinit var nativePlayer: RufinPlayer
    val player: Player get() = nativePlayer
    private var playbackOwner: app.rufin.rufin.shared.rufin_core.PlaybackOwner? = null
    private fun transport() = checkNotNull(playbackOwner)
    internal fun positionNow(): ULong = nativePlayer.positionNow()
    lateinit var outputs: AndroidOutputRoutes
        private set
    private lateinit var session: MediaLibrarySession
    /** What media browsers list and play; there once the runtime started. */
    private var tree: MediaLibraryTree? = null
    /** What keeps the home screen's widgets, shortcuts and tiles current; there while the runtime runs. */
    internal var home: HomeScreen? = null
        private set
    private lateinit var audioFocus: AndroidAudioFocus
    private lateinit var wakeLock: PowerManager.WakeLock
    private var multicastLock: WifiManager.MulticastLock? = null
    private lateinit var activityIntent: PendingIntent
    private lateinit var libraryObserver: AndroidLibraryObserver
    private val libraryChanges = kotlinx.coroutines.channels.Channel<Unit>(kotlinx.coroutines.channels.Channel.CONFLATED)

    inner class Connection : Binder() { val service get() = this@RufinService }

    // The system's media controls (the notification, the lock screen, a tablet's media widget) show
    // Favorite and Shuffle beside the transport, each in its current state. Android's own widget has room
    // for two buttons beside previous, play and next; Repeat and Auto DJ follow for the surfaces that
    // list more (Android Auto, a watch).
    private val favoriteCommand = SessionCommand("app.rufin.rufin.FAVORITE", Bundle.EMPTY)
    private val shuffleCommand = SessionCommand("app.rufin.rufin.SHUFFLE", Bundle.EMPTY)
    private val repeatCommand = SessionCommand("app.rufin.rufin.REPEAT", Bundle.EMPTY)
    private val autoDjCommand = SessionCommand("app.rufin.rufin.AUTO_DJ", Bundle.EMPTY)
    // A radio station is no track of the library: Favorite is disabled.
    private fun mediaButtons(state: AndroidPlaybackUpdate?) = (state?.transport?.current?.live == null).let { track -> listOf(
        CommandButton.Builder(if (state?.favorite == true) CommandButton.ICON_HEART_FILLED else CommandButton.ICON_HEART_UNFILLED)
            .setDisplayName(translate("Favorite")).setSessionCommand(favoriteCommand).setEnabled(track).build(),
        CommandButton.Builder(if (state?.controls?.shuffleEnabled == true) CommandButton.ICON_SHUFFLE_ON else CommandButton.ICON_SHUFFLE_OFF)
            .setDisplayName(translate("Shuffle")).setSessionCommand(shuffleCommand).build(),
        CommandButton.Builder(when (state?.controls?.repeatMode) {
            QueueRepeatMode.ALL -> CommandButton.ICON_REPEAT_ALL
            QueueRepeatMode.ONE -> CommandButton.ICON_REPEAT_ONE
            else -> CommandButton.ICON_REPEAT_OFF
        }).setDisplayName(translate("Repeat")).setSessionCommand(repeatCommand).build(),
        CommandButton.Builder(CommandButton.ICON_UNDEFINED).setCustomIconResId(R.drawable.rufin_auto_dj_symbolic)
            .setDisplayName(translate("Auto DJ")).setSessionCommand(autoDjCommand).build()) }
    private val sessionCallback = object : MediaLibrarySession.Callback {
        override fun onConnect(session: MediaSession, controller: MediaSession.ControllerInfo): MediaSession.ConnectionResult =
            MediaSession.ConnectionResult.AcceptedResultBuilder(session).setAvailableSessionCommands(
                MediaSession.ConnectionResult.DEFAULT_SESSION_AND_LIBRARY_COMMANDS.buildUpon().add(favoriteCommand).add(shuffleCommand)
                    .add(repeatCommand).add(autoDjCommand).build()).build()
        override fun onGetLibraryRoot(session: MediaLibrarySession, browser: MediaSession.ControllerInfo,
            params: LibraryParams?): ListenableFuture<LibraryResult<MediaItem>> =
            Futures.immediateFuture(LibraryResult.ofItem(MediaLibraryTree.root(params), params))
        override fun onGetChildren(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, parentId: String,
            page: Int, pageSize: Int, params: LibraryParams?) = future { tree().children(parentId, page, pageSize) }
        override fun onSearch(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, query: String,
            params: LibraryParams?) = future {
            val found = tree().search(query, again = true)
            session.notifySearchResultChanged(browser, query, found.size, params)
            LibraryResult.ofVoid()
        }
        override fun onGetSearchResult(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, query: String,
            page: Int, pageSize: Int, params: LibraryParams?) = future {
            val found = tree().search(query)
            LibraryResult.ofItemList(found.drop(page * pageSize).take(pageSize), params)
        }
        // A browser's item plays as its row's tap does, before the player takes it; a queue item plays its place there.
        override fun onSetMediaItems(session: MediaSession, controller: MediaSession.ControllerInfo,
            mediaItems: MutableList<MediaItem>, startIndex: Int, startPositionMs: Long) = future {
            val item = mediaItems.firstOrNull()
            if (item != null && !item.mediaId.startsWith(RufinPlayer.QUEUE)) {
                val tree = tree()
                playRequest { check(tree.play(item.mediaId, item.requestMetadata.searchQuery)) { translate("Nothing to play here") } }
            }
            MediaSession.MediaItemsWithStartPosition(mediaItems, startIndex, startPositionMs)
        }
        // A browser's resume plays the current track where it stopped.
        override fun onPlaybackResumption(session: MediaSession, controller: MediaSession.ControllerInfo, isForPlayback: Boolean) = future {
            tree()
            MediaSession.MediaItemsWithStartPosition(listOf(checkNotNull(recentItem()) { "Nothing to resume" }), 0,
                nativePlayer.positionNow().toLong())
        }
        override fun onCustomCommand(session: MediaSession, controller: MediaSession.ControllerInfo, command: SessionCommand,
            args: Bundle): ListenableFuture<SessionResult> {
            scope.launch(Dispatchers.IO) {
                try {
                    if (command == shuffleCommand) transport().toggleShuffle()
                    else if (command == repeatCommand) transport().cycleRepeat()
                    else if (command == autoDjCommand) transport().toggleAutoDj()
                    else if (command == favoriteCommand) toggleFavorite()
                } catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { AppLog.warn("service", "Media control failed", error) }
            }
            return Futures.immediateFuture(SessionResult(SessionResult.RESULT_SUCCESS))
        }
    }

    /** Favorites the playing track, or takes it out of the favorites. */
    private suspend fun toggleFavorite() {
        val state = playback.value
        val uri = state?.transport?.current?.id?.mediaUri ?: return
        val source = core().source()
        try { source.setFavoriteWithResult(FavoriteTarget.Track(uri), !state.favorite) } finally { source.destroy() }
    }

    private val noisyReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY && playback.value?.controls?.playbackOutput is PlaybackOutput.Local) {
                // Headphones came out here: a room this device listens in plays on.
                audioFocus.abandon()
                transport().pauseHere()
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        running = this
        nativePlayer = RufinPlayer(this)
        outputs = AndroidOutputRoutes(this)
        libraryObserver = AndroidLibraryObserver(this) { libraryChanges.trySend(Unit) }
        activityIntent = PendingIntent.getActivity(this, 0, Intent(this, RufinActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        if (Build.VERSION.SDK_INT >= 26) {
            getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL_PLAYBACK, getString(R.string.app_name), NotificationManager.IMPORTANCE_LOW))
        }
        setMediaNotificationProvider(DefaultMediaNotificationProvider.Builder(this)
            .setNotificationId(NOTIFICATION_PLAYBACK)
            .setChannelId(CHANNEL_PLAYBACK)
            .setChannelName(R.string.app_name)
            .build().apply { setSmallIcon(R.drawable.rufin_cover_fallback_symbolic) })
        session = MediaLibrarySession.Builder(this, nativePlayer, sessionCallback).setSessionActivity(activityIntent)
            .setMediaButtonPreferences(mediaButtons(null)).build()
        addSession(session)
        audioFocus = AndroidAudioFocus(this, ::playingLocally,
            pause = { playbackOwner?.pauseHere() },
            duck = AndroidAudioTrack::duck,
            resume = {
                try { play() } catch (error: Exception) { nativePlayer.failed(error) }
            },
            holdsOutput = { holdsOutput })
        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Rufin:playback")
        wakeLock.setReferenceCounted(false)
        multicastLock = applicationContext.getSystemService(WifiManager::class.java)
            ?.createMulticastLock("Rufin:nearby")?.apply { setReferenceCounted(false) }
        ContextCompat.registerReceiver(this, noisyReceiver, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY),
            ContextCompat.RECEIVER_NOT_EXPORTED)
        runtimeJob = scope.launch { runRuntime() }
    }

    /** The device, for the log's system information. */
    private fun androidSystem() = AndroidSystem("Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})",
        "${Build.MANUFACTURER} ${Build.MODEL}")

    // Playback holds the wake lock for as long as it plays and releases it when it stops.
    @SuppressLint("WakelockTimeout")
    private suspend fun runRuntime() = coroutineScope {
        var core: AndroidRuntime? = null
        try {
            // Connect can start discovery while the native runtime opens.
            multicastLock?.let { if (!it.isHeld) it.acquire() }
            withContext(Dispatchers.IO) {
                NativeHost.start(this@RufinService)
                val packaged = assets.list("").orEmpty().filter { it.endsWith(".po") }.toSet()
                val languages = resources.configuration.locales
                val catalogs = (0 until languages.size()).flatMap { index ->
                    val locale = languages[index]
                    listOf(locale.toLanguageTag().replace('-', '_'), locale.language)
                }.distinct().map { "$it.po" }.filter { it in packaged }
                installTranslations(installCatalogs(catalogs.map { assets.open(it).bufferedReader().use { reader -> reader.readText() } }))
                // A browser controlling this device may ask for another of the packaged languages.
                setCatalogSource(object : AndroidCatalogSource {
                    override fun catalog(id: String): String? = "$id.po".takeIf { it in packaged }
                        ?.let { assets.open(it).bufferedReader().use { reader -> reader.readText() } }
                })
                core = AndroidRuntime(filesDir.absolutePath, cacheDir.absolutePath, androidSystem())
                AppLog.started = true
            }
            val started = checkNotNull(core)
            playbackOwner = started.playbackOwner()
            tree = MediaLibraryTree(this@RufinService, started)
            mutableRuntime.value = Result.success(started)
            launch {
                val screen = HomeScreen(this@RufinService, started)
                home = screen
                try { screen.run() } finally { home = null }
            }
            launch {
                // The queue from the current track on, which the browsers list; read again as it changes.
                playback.filterNotNull().map { it.queue.revision to it.queue.currentIndex }.distinctUntilChanged()
                    .collectLatest { (_, position) ->
                        if (position == null) return@collectLatest
                        try { nativePlayer.updateQueue(transport().queuePage(position, QUEUE_WINDOW, "")) }
                        catch (cancelled: CancellationException) { throw cancelled }
                        catch (error: Exception) { AppLog.warn("service", "Could not read the queue", error) }
                    }
            }
            launch {
                val network = started.subscribeNetwork()
                try {
                    while (isActive) {
                        val nearby = withContext(Dispatchers.Default) { network.nearbyDiscovery() }
                        multicastLock?.let { lock ->
                            if (nearby && !lock.isHeld) lock.acquire()
                            if (!nearby && lock.isHeld) lock.release()
                        }
                    }
                } finally {
                    network.destroy()
                    multicastLock?.let { if (it.isHeld) it.release() }
                }
            }
            launch {
                // The document tree the sync folder uses; its grant goes once Connect stops
                // using it: the folder changed or cleared, Connect turned off, or this device
                // left or was removed. It stays while a document root, a download directory or
                // the backup destination still uses that tree.
                val connect = started.connect()
                val status = connect.changes()
                var folder: String? = null
                try {
                    while (isActive) {
                        val next = withContext(Dispatchers.Default) { status.next() }
                        val document = (next.settings.folder as? app.rufin.rufin.shared.rufin_core.SyncFolder.Document)?.document
                        val dropped = folder?.takeIf { it != document }
                        folder = document
                        if (dropped != null) try { releaseGrant(started, dropped) }
                        catch (error: Exception) { AppLog.warn("service", "Could not release the old sync folder", error) }
                    }
                } finally { status.destroy(); connect.destroy() }
            }
            launch {
                // The whole-library analysis may wait for the charger: Android says when it is
                // plugged in, and the battery's sticky broadcast says so now.
                callbackFlow {
                    val receiver = object : BroadcastReceiver() {
                        override fun onReceive(context: Context, intent: Intent) { trySend(intent.action == Intent.ACTION_POWER_DISCONNECTED) }
                    }
                    val plugged = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                        ?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0
                    trySend(plugged == 0)
                    val power = IntentFilter(Intent.ACTION_POWER_CONNECTED).apply { addAction(Intent.ACTION_POWER_DISCONNECTED) }
                    ContextCompat.registerReceiver(this@RufinService, receiver, power, ContextCompat.RECEIVER_NOT_EXPORTED)
                    awaitClose { unregisterReceiver(receiver) }
                }.distinctUntilChanged().collect { onBattery -> playbackOwner?.setOnBattery(onBattery) }
            }
            launch {
                // Each server checks its local address again on another network, and none answers
                // with no network, nor while Android blocks this app's use of it, as it does for a
                // moment after a car or a media button starts it in the background. While the
                // network is metered, as mobile data is, rule downloads wait and streams take the
                // quality chosen for it.
                val source = started.source()
                val downloads = started.downloads()
                val connectivity = getSystemService(ConnectivityManager::class.java)
                try {
                    callbackFlow {
                        val callback = object : ConnectivityManager.NetworkCallback() {
                            var current: Network? = null
                            var metered = true
                            var blocked = false
                            fun send() { trySend(current?.takeUnless { blocked } to metered) }
                            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                                current = network
                                metered = !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                                send()
                            }
                            override fun onBlockedStatusChanged(network: Network, blocked: Boolean) {
                                current = network
                                this.blocked = blocked
                                send()
                            }
                            override fun onLost(network: Network) { current = null; metered = true; send() }
                        }
                        connectivity.registerDefaultNetworkCallback(callback)
                        awaitClose { connectivity.unregisterNetworkCallback(callback) }
                    }.distinctUntilChanged().collect { (network, metered) ->
                        downloads.setMetered(metered)
                        if (network != null) playbackOwner?.setMetered(metered)
                        source.networkChanged(network != null)
                    }
                } finally { source.destroy(); downloads.destroy() }
            }
            launch {
                // It stops with the runtime it keeps open.
                val settings = started.settings()
                val preferences = settings.subscribePreferences()
                try {
                    while (isActive) {
                        val player = withContext(Dispatchers.Default) { preferences.next() }.player
                        keepRunning(player.application.keepRunningInBackground)
                        val held = player.playback.audioOutput?.takeIf { it in player.playback.bitPerfectOutputs }
                        outputs.hold(held)
                        if ((held != null) != holdsOutput) {
                            holdsOutput = held != null
                            audioFocus.refresh()
                        }
                    }
                } finally {
                    keepRunning(false)
                    preferences.destroy(); settings.destroy()
                }
            }
            launch {
                val source = started.source()
                val sources = source.subscribe()
                var documentSource: String? = null
                try {
                    launch {
                        for (change in libraryChanges) {
                            val local = documentSource ?: continue
                            try { source.refreshSource(local, true) }
                            catch (cancelled: CancellationException) { throw cancelled }
                            catch (error: Exception) { AppLog.warn("service", "Could not refresh changed documents", error) }
                        }
                    }
                    while (isActive) {
                        val state = withContext(Dispatchers.Default) { sources.next() }
                        documentSource = state.sources.firstOrNull { it.kind == "local" }?.id
                        libraryObserver.update(state.documentRoots.map { it.uri })
                    }
                } finally { sources.destroy(); source.destroy() }
            }
            AppLog.info("service", "Shared runtime started")
            val subscription = started.subscribePlayback()
            try {
                while (isActive) {
                    val state = withContext(Dispatchers.Default) { subscription.next() }
                    state.notices.forEach { notice ->
                        when (notice) {
                            is PlaybackNotice.OperationFailed -> mutablePlaybackNotices.tryEmit(notice.v1)
                            is PlaybackNotice.Message -> mutablePlaybackNotices.tryEmit(notice.v1)
                            else -> Unit
                        }
                    }
                    val previous = mutablePlayback.value
                    nativePlayer.update(state)
                    mutablePlayback.value = state
                    if (previous?.favorite != state.favorite || previous.controls.shuffleEnabled != state.controls.shuffleEnabled ||
                        previous.controls.repeatMode != state.controls.repeatMode ||
                        (previous.transport.current?.live == null) != (state.transport.current?.live == null))
                        session.setMediaButtonPreferences(mediaButtons(state))
                    if (state.controls.playbackOutput !is PlaybackOutput.Local || state.transport.state == TransportStatus.STOPPED || state.transport.state == TransportStatus.FAILED) {
                        audioFocus.abandon()
                    }
                    val active = state.transport.desiredPlaying &&
                        state.transport.state != TransportStatus.STOPPED && state.transport.state != TransportStatus.FAILED
                    val startingLocalPlayback = active && state.controls.playbackOutput is PlaybackOutput.Local &&
                        (previous?.transport?.desiredPlaying != true || previous.controls.playbackOutput !is PlaybackOutput.Local ||
                            previous.transport.state == TransportStatus.STOPPED || previous.transport.state == TransportStatus.FAILED)
                    if (startingLocalPlayback && !audioFocus.hasFocus && !audioFocus.resumeOnGain) {
                        try {
                            preparePlayback()
                        } catch (error: Exception) {
                            transport().pauseHere()
                            nativePlayer.failed(error)
                        }
                    }
                    if (active && !wakeLock.isHeld) wakeLock.acquire()
                    if (!active && wakeLock.isHeld) wakeLock.release()
                }
            } finally {
                subscription.destroy()
                playbackOwner?.destroy()
                playbackOwner = null
                tree?.close()
                tree = null
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: LinkageError) {
            runtimeFailed(Exception(error.message, error))
        } catch (error: Exception) {
            runtimeFailed(error)
        } finally {
            multicastLock?.let { if (it.isHeld) it.release() }
            withContext(NonCancellable + Dispatchers.IO) { core?.destroy() }
        }

    }

    /** Rufin holds its output for bit-perfect playback, as the settings say. */
    private var holdsOutput = false

    /** What "Keep running in the background" asks, and whether Android started it. */
    private var keepRunning = false
    private var keptRunning = false
    private fun keepRunning(keep: Boolean) {
        keepRunning = keep
        if (keep != keptRunning) keptRunning = BackgroundService.set(this, keep)
    }
    /** A screen of Rufin shows: Android now allows a start it refused while the runtime opened in the background,
     *  as it does for the system's media controls after a restart. */
    internal fun screenShown() = keepRunning(keepRunning)

    /** Adds the document tree [uri] to the Local source. Its grant goes when it is not added (a folder
     *  added before holds it), and the grants of the folders it replaced go with them. */
    suspend fun addFolder(uri: String) {
        val started = runtime.filterNotNull().first().getOrThrow()
        val replaced = try { started.addDocumentRoot(uri) }
            catch (error: Exception) { runCatching { releaseGrant(started, uri) }; throw error }
        replaced.forEach { runCatching { releaseGrant(started, it) } }
    }

    /** Takes the folder [path], as the Local folder list names it, out of the Local source; a document
     *  folder's grant goes with it. */
    suspend fun removeFolder(path: String) {
        val started = runtime.filterNotNull().first().getOrThrow()
        started.removeLocalFolder(path)
        runCatching { releaseGrant(started, path) }
    }

    /** Forgets the source [sourceId]; the grants of [folders], the document folders it read, go with it. */
    suspend fun forgetSource(sourceId: String, folders: List<String>) {
        val started = runtime.filterNotNull().first().getOrThrow()
        started.source().use { it.forgetSource(sourceId) }
        folders.forEach { runCatching { releaseGrant(started, it) } }
    }

    /** Gives the grant of the document tree [document] back once no setting uses it. */
    private fun releaseGrant(started: AndroidRuntime, document: String) {
        val uri = android.net.Uri.parse(document)
        val held = contentResolver.persistedUriPermissions.firstOrNull { it.uri == uri } ?: return
        if (started.usesDocument(document)) return
        contentResolver.releasePersistableUriPermission(uri,
            (if (held.isReadPermission) Intent.FLAG_GRANT_READ_URI_PERMISSION else 0) or
                (if (held.isWritePermission) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0))
    }

    private fun runtimeFailed(error: Exception) {
        AppLog.error("service", "Could not run the shared runtime", error)
        mutableRuntime.value = Result.failure(error)
        nativePlayer.update(null)
        mutablePlayback.value = null
        nativePlayer.failed(error)
        audioFocus.abandon()
        if (wakeLock.isHeld) wakeLock.release()
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private suspend fun stopRuntimeForReset() {
        mutableRuntime.value = null
        runtimeJob?.cancelAndJoin()
        AndroidPermissions.cancel()
        nativePlayer.update(null)
        mutablePlayback.value = null
        libraryObserver.update(emptyList())
        audioFocus.abandon()
        if (wakeLock.isHeld) wakeLock.release()
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    internal suspend fun resetStorage(storage: AndroidStorage, kind: StorageReset) {
        stopRuntimeForReset()
        withContext(Dispatchers.IO) {
            storage.reset(kind)
            check(deleteSharedPreferences("appearance")) { "Could not clear appearance settings" }
            if (kind == StorageReset.ALL_DATA) {
                AndroidKeyring(this@RufinService).clear()
                contentResolver.persistedUriPermissions.forEach { permission ->
                    val flags = (if (permission.isReadPermission) Intent.FLAG_GRANT_READ_URI_PERMISSION else 0) or
                        (if (permission.isWritePermission) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0)
                    contentResolver.releasePersistableUriPermission(permission.uri, flags)
                }
            }
        }
    }

    fun retryStartup() {
        if (runtime.value?.isFailure != true) return
        val previous = runtimeJob
        runtimeJob = scope.launch {
            previous?.cancelAndJoin()
            mutableRuntime.value = null
            runRuntime()
        }
    }

    override fun onBind(intent: Intent?): IBinder? {
        val mediaBinder = super.onBind(intent)
        return if (intent?.action == ACTION_BIND_RUNTIME) Connection() else mediaBinder
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaLibrarySession = session

    /** Runs a browser's request on the main thread once the runtime started. */
    private fun <T> future(block: suspend () -> T): ListenableFuture<T> = SettableFuture.create<T>().also { result ->
        scope.launch {
            try { result.set(block()) }
            catch (cancelled: CancellationException) { result.cancel(false); throw cancelled }
            catch (error: Exception) { result.setException(error) }
        }
    }

    private suspend fun tree(): MediaLibraryTree {
        runtime.filterNotNull().first().getOrThrow()
        return checkNotNull(tree)
    }

    /** The address of the cover `binding` shows, for the session and the browsers. */
    internal fun artworkUri(binding: ByteArray) = tree?.artwork(binding)

    /** Whether a source is selected, which the browsers' pages list. */
    internal suspend fun hasSelectedSource(): Boolean = withContext(Dispatchers.IO) {
        val source = core().source()
        val sources = source.subscribe()
        try { sources.next().selectedSourceId != null } finally { sources.destroy(); source.destroy() }
    }

    /** The current track as a browser's item, which its resume plays; None with nothing in the queue. */
    internal fun recentItem(): MediaItem? = playback.value?.queue?.currentIndex?.let { position ->
        MediaItem.Builder().setMediaId("${RufinPlayer.QUEUE}$position").setMediaMetadata(
            nativePlayer.mediaMetadata.buildUpon().setIsBrowsable(false).setIsPlayable(true).build()).build()
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        // Resolving or buffering a track still needs the playback service after the screen closes.
        if (isPlaybackOngoing && (playback.value?.transport?.desiredPlaying == true || audioFocus.resumeOnGain)) return
        super.onTaskRemoved(rootIntent)
    }

    private fun core(): AndroidRuntime = checkNotNull(runtime.value).getOrThrow()

    private fun playingLocally(): Boolean = playback.value?.let { it.controls.playbackOutput is PlaybackOutput.Local && it.transport.desiredPlaying } == true

    /** Enters the foreground under what plays, before the media controls show their own notification in its place. */
    private fun enterForeground() {
        val notification = NotificationCompat.Builder(this, CHANNEL_PLAYBACK)
            .setSmallIcon(R.drawable.rufin_cover_fallback_symbolic)
            .setContentTitle(nativePlayer.mediaMetadata.title?.takeIf { it.isNotEmpty() } ?: getString(R.string.app_name))
            .setContentText(nativePlayer.mediaMetadata.artist)
            .setContentIntent(activityIntent)
            .setOngoing(true)
            .setStyle(MediaStyleNotificationHelper.MediaStyle(session))
            .build()
        ServiceCompat.startForeground(this, NOTIFICATION_PLAYBACK, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
    }

    /** A tap on the home screen: a widget's button, a launcher shortcut, a Quick Settings tile. Android starts the
     *  service for it in the foreground, where it must show at once; a command that leaves nothing playing takes it
     *  out again, and ends a service that started only for it. */
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val first = !startedOnce
        startedOnce = true
        val address = intent?.takeIf { it.action == HomeIntents.COMMAND }?.data?.takeIf { HomeIntents.trusted(this, it) }
        if (address != null) {
            val ongoing = isPlaybackOngoing
            if (!ongoing) try { enterForeground() }
                catch (error: IllegalStateException) { AppLog.warn("service", "Could not enter the foreground for the home screen", error) }
            scope.launch {
                try { homeCommand(address) }
                catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { AppLog.warn("service", "Home screen command failed", error) }
                if (ongoing || playback.value?.transport?.desiredPlaying == true) return@launch
                // What the command changed shows on the widgets before the service that drew it may go.
                withTimeoutOrNull(1_500) { playback.drop(1).first() }
                if (playback.value?.transport?.desiredPlaying == true) return@launch
                home?.drawPlayer()
                ServiceCompat.stopForeground(this@RufinService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                onUpdateNotification(session, false)
                if (first) stopSelf(startId)
            }
        } else if (intent != null && !answered(intent)) leaveForeground(first, startId)
        return super.onStartCommand(intent, flags, startId)
    }

    /** Whether Android started the service before: a start that leaves nothing playing ends a service started only for it. */
    private var startedOnce = false

    /** Whether something answers the start `intent`. Rufin and the media session start the service from inside,
     *  with the service in the foreground before the start arrives; a media button's press and a button of the
     *  media notification are the media session's to take. Anything else is nobody's. */
    private fun answered(intent: Intent): Boolean {
        @Suppress("DEPRECATION")
        val foreground = getSystemService(android.app.ActivityManager::class.java).getRunningServices(Int.MAX_VALUE)
            .any { it.foreground && it.service.className == RufinService::class.java.name }
        if (foreground || intent.action?.startsWith("androidx.media3.session.") == true) return true
        @Suppress("DEPRECATION")
        return intent.action == Intent.ACTION_MEDIA_BUTTON && intent.getParcelableExtra<android.view.KeyEvent>(Intent.EXTRA_KEY_EVENT) != null
    }

    /** A start nothing answers, which any app can send: the service is open to them, as media browsers need it.
     *  Android may have started it in the foreground, where it must show at once or the app counts as not
     *  responding. So it shows, leaves again with the media controls' own notification as it was, and ends
     *  when it was started only for this. */
    private fun leaveForeground(first: Boolean, startId: Int) {
        if (Build.VERSION.SDK_INT < 26) return
        // Android refuses where it did not start the service in the foreground: there is nothing to answer then.
        try { enterForeground() } catch (_: IllegalStateException) {}
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_DETACH)
        onUpdateNotification(session, false)
        if (first) stopSelf(startId)
    }

    private suspend fun homeCommand(address: android.net.Uri) {
        runtime.filterNotNull().first().getOrThrow()
        // The queue as it was left, which the runtime restores as it starts.
        withTimeoutOrNull(5_000) { playback.filterNotNull().first() }
        when (HomeIntents.name(address)) {
            HomeIntents.PLAY -> play()
            HomeIntents.PAUSE -> pause()
            HomeIntents.PLAY_PAUSE -> if (playback.value?.transport?.desiredPlaying == true) pause() else play()
            HomeIntents.NEXT -> next()
            HomeIntents.PREVIOUS -> previous()
            HomeIntents.FAVORITE -> withContext(Dispatchers.IO) { toggleFavorite() }
            HomeIntents.SHUFFLE -> transport().toggleShuffle()
            HomeIntents.AUTO_DJ -> transport().toggleAutoDj()
            HomeIntents.SLEEP_TIMER -> transport().setSleepTimer(if (playback.value?.controls?.sleepTimer != null) SleepTimerRequest.Off
                else HomeSettings(this).sleepTimer.let { (choice, finish) -> SleepTimerRequest.Start(choice, finish) })
            HomeIntents.TARGET -> {
                val id = HomeIntents.argument(address) ?: return
                val tree = tree()
                playRequest { check(tree.play(id, null, HomeIntents.shuffled(address))) { translate("Nothing to play here") } }
            }
            HomeIntents.QUEUE -> HomeIntents.argument(address)?.toULongOrNull()?.let(::activateQueue)
        }
    }

    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        // Light or dark, and the wallpaper's colors.
        home?.redraw()
    }

    internal fun preparePlayback() {
        core()
        val alreadyOngoing = isPlaybackOngoing
        try {
            // Android 15 requires a foreground service before a background media control requests focus.
            val current = playback.value
            if (!alreadyOngoing) {
                ContextCompat.startForegroundService(this, Intent(this, RufinService::class.java))
                enterForeground()
            }
            check(current?.controls?.playbackOutput is PlaybackOutput.Remote || audioFocus.acquire()) { "Android did not grant audio focus" }
            nativePlayer.clearCommandError()
        } catch (error: Exception) {
            if (!alreadyOngoing) {
                ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            throw error
        }
    }

    suspend fun openUris(uris: List<String>) = scope.async {
        if (uris.isEmpty()) return@async
        preparePlayback()
        try {
            core().openUris(uris)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            nativePlayer.failed(error)
            if (playback.value?.transport?.desiredPlaying != true) {
                audioFocus.abandon()
                ServiceCompat.stopForeground(this@RufinService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            throw error
        }
    }.await()

    suspend fun addMediaLibrary() = scope.async {
        val permission = if (Build.VERSION.SDK_INT >= 33) android.Manifest.permission.READ_MEDIA_AUDIO
            else android.Manifest.permission.READ_EXTERNAL_STORAGE
        val alreadyGranted = ContextCompat.checkSelfPermission(this@RufinService, permission) == PackageManager.PERMISSION_GRANTED
        if (!alreadyGranted && !requestPermission(permission)) return@async false
        val started = runtime.filterNotNull().first().getOrThrow()
        val uri = android.provider.MediaStore.Audio.Media.EXTERNAL_CONTENT_URI.toString()
        if (!started.hasDocumentRoot(uri)) {
            started.addDocumentRoot(uri)
        } else {
            val source = started.source()
            val sources = source.subscribe()
            try {
                val configured = withContext(Dispatchers.Default) { sources.next() }
                configured.sources.firstOrNull { it.kind == "local" }?.let { local ->
                    if (!alreadyGranted || configured.selectedSourceId != local.id) source.selectSource(local.id)
                }
            } finally { sources.destroy(); source.destroy() }
        }
        true
    }.await()

    /** Runs a play or queue request; focus and the foreground service come as playback starts. */
    internal suspend fun playRequest(action: suspend () -> Unit) {
        try { action() }
        catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
        catch (error: Exception) {
            nativePlayer.failed(error)
            if (playback.value?.transport?.desiredPlaying != true) {
                audioFocus.abandon()
                ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            throw error
        }
    }

    suspend fun requestLocalNetwork() = scope.async {
        if (requestLocalNetworkAccess()) {
            val source = core().source()
            val sources = source.subscribe()
            try { withContext(Dispatchers.Default) { sources.next() }.selectedSourceId?.let { source.refreshSource(it, false) } }
            finally { sources.destroy(); source.destroy() }
        }
    }.await()

    /** The permission the local network needs on this Android version, where it needs one. */
    private val localNetworkPermission get() = when {
        Build.VERSION.SDK_INT >= 37 -> android.Manifest.permission.ACCESS_LOCAL_NETWORK
        Build.VERSION.SDK_INT >= 36 -> android.Manifest.permission.NEARBY_WIFI_DEVICES
        else -> null
    }

    /** Whether the local network can be searched without asking the user first. */
    fun hasLocalNetworkAccess() = localNetworkPermission?.let {
        ContextCompat.checkSelfPermission(this, it) == PackageManager.PERMISSION_GRANTED
    } != false

    suspend fun requestLocalNetworkAccess(): Boolean = scope.async {
        val permission = localNetworkPermission
        val granted = permission == null || requestPermission(permission)
        if (granted) multicastLock?.let { if (!it.isHeld) it.acquire() }
        granted
    }.await()

    private suspend fun requestPermission(permission: String): Boolean =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED ||
            withContext(Dispatchers.IO) { AndroidPermissions.request(permission) }

    fun play() {
        if (playback.value?.transport?.current?.id?.mediaUri != null) preparePlayback()
        transport().play()
    }
    fun pause() { audioFocus.abandon(); transport().pause() }
    fun stop() { audioFocus.abandon(); transport().stop() }
    fun next() { preparePlayback(); transport().next() }
    /** Plays what a search for `query` finds first, as a spoken request asks; an empty one plays on. */
    suspend fun playFromSearch(query: String) {
        if (query.isBlank()) return play()
        val tree = tree()
        playRequest { check(tree.play("", query)) { translate("Nothing to play here") } }
    }
    fun activateQueue(position: ULong) { preparePlayback(); transport().activate(position) }
    fun previous() = transport().previous()
    fun seekMillis(millis: ULong) = transport().seekMillis(millis)
    fun setVolume(volume: Double) { transport().setVolume(volume); transport().persistVolume(volume) }
    fun setMuted(muted: Boolean) = transport().setMuted(muted)
    fun setShuffle(enabled: Boolean) = transport().setShuffle(enabled)
    fun setRepeat(mode: QueueRepeatMode) = transport().setRepeat(mode)

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // Pages order again when they reopen; playback keeps running while the screens are hidden.
        if (level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) runtime.value?.getOrNull()?.library()?.forgetOrders()
    }

    override fun onDestroy() {
        running = null
        scope.cancel()
        unregisterReceiver(noisyReceiver)
        audioFocus.close()
        if (wakeLock.isHeld) wakeLock.release()
        multicastLock?.let { if (it.isHeld) it.release() }
        outputs.close()
        libraryObserver.close()
        libraryChanges.close()
        session.release()
        nativePlayer.release()
        super.onDestroy()
    }

    companion object {
        const val ACTION_BIND_RUNTIME = "app.rufin.rufin.BIND_RUNTIME"
        /** The tracks from the current one on that the browsers' queue lists. */
        private const val QUEUE_WINDOW = 50u
        /** The service while it runs, which [ArtworkProvider] reads covers through. */
        @Volatile internal var running: RufinService? = null
            private set
        private const val CHANNEL_PLAYBACK = "playback"
        private const val NOTIFICATION_PLAYBACK = 1001
    }
}
