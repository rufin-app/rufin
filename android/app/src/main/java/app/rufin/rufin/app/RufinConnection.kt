package app.rufin.rufin.app

import app.rufin.rufin.shared.library.QueuePlacement
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.shared.rufin_core.Changed
import app.rufin.rufin.shared.library.sourceIdForUri

import app.rufin.rufin.browse.BrowseConnection
import app.rufin.rufin.more.MoreConnection
import app.rufin.rufin.connect.ConnectConnection
import app.rufin.rufin.downloads.DownloadsConnection
import app.rufin.rufin.sources.SourceSetupConnection
import app.rufin.rufin.RufinService
import app.rufin.rufin.StorageRestartActivity
import app.rufin.rufin.shared.rufin_core.StorageReset

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.IBinder
import android.net.Uri
import androidx.compose.runtime.*
import androidx.core.content.FileProvider
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import androidx.media3.common.util.UnstableApi
import app.rufin.rufin.core.AndroidLibrary
import app.rufin.rufin.core.AndroidLibraryEvents
import app.rufin.rufin.shared.rufin_core.ConfiguredSources
import app.rufin.rufin.shared.rufin_core.SourceOperation
import app.rufin.rufin.shared.rufin_core.SourceOwner
import app.rufin.rufin.shared.rufin_core.sourceOperationText
import app.rufin.rufin.shared.rufin_core.OperationFeedback
import app.rufin.rufin.core.translate
import app.rufin.rufin.ui.userMessage
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import java.io.File

/** Keeps library paging, service binding and user actions across Activity recreation. */
@androidx.annotation.OptIn(UnstableApi::class)
@OptIn(FlowPreview::class, ExperimentalCoroutinesApi::class)
class RufinConnection(application: Application) : AndroidViewModel(application) {
    internal class FeedbackAction(val label: String, val run: () -> Unit)
    /** A toast: a message, work along its bottom edge (`progress` null while the total is unknown), or an
     *  operation's card. */
    internal data class Notice(val message: String, val action: FeedbackAction? = null, val working: Boolean = false,
        val progress: Float? = null, val operation: OperationFeedback? = null)
    /** A toast that stays until its owner clears it; tapping it hides it until then. */
    private data class Sticky(val key: String, val notice: Notice, val hidden: Boolean = false)
    private var transient by mutableStateOf<Notice?>(null)
    private val sticky = mutableStateListOf<Sticky>()
    private var transientSerial by mutableIntStateOf(0)
    /** The one toast shown: the passing one, else the newest that stays. */
    internal val toast get() = transient ?: sticky.lastOrNull { !it.hidden }?.notice
    /** Which toast shows: a new one opens its own window, over sheets and dialogs opened before it. */
    internal val toastKey: Any? get() = if (transient != null) transientSerial else sticky.lastOrNull { !it.hidden }?.key
    internal var controlNotifications = true
    /** Where a tap on the home screen asked the app to open, until the screen has gone there. */
    internal var place by mutableStateOf<app.rufin.rufin.home.HomePlace?>(null)
    private var feedbackTimeout: Job? = null
    private fun showTransient(notice: Notice) {
        feedbackTimeout?.cancel()
        transient = notice
        transientSerial++
        // An offer or an operation stays long enough to reach its button.
        feedbackTimeout = viewModelScope.launch {
            delay(if (notice.action == null && notice.operation == null) 3000 else 5000)
            transient = null
        }
    }
    internal fun showFeedback(message: String, control: Boolean = false, action: FeedbackAction? = null) {
        if (control && !controlNotifications) return
        showTransient(Notice(message, action))
    }
    internal fun showFeedback(failure: Throwable) = showFeedback(failure.userMessage())
    internal fun showOperation(feedback: OperationFeedback, action: FeedbackAction? = null) =
        showTransient(Notice(feedback.title, action, operation = feedback))
    /** Shows `notice` until [clearSticky] with the same `key`; one with a new key goes over the others. */
    internal fun showSticky(key: String, notice: Notice) {
        val index = sticky.indexOfFirst { it.key == key }
        if (index < 0) sticky += Sticky(key, notice) else sticky[index] = sticky[index].copy(notice = notice)
    }
    internal fun clearSticky(key: String) { sticky.removeAll { it.key == key } }
    /** Work in progress under `key` while `work` runs. */
    internal suspend fun <T> working(key: String, message: String, work: suspend () -> T): T {
        showSticky(key, Notice(message, working = true))
        try { return work() } finally { clearSticky(key) }
    }
    /** A tap on the toast: the passing one goes, or the shown sticky one hides until it is cleared. */
    internal fun dismissToast() {
        if (transient != null) { feedbackTimeout?.cancel(); transient = null; return }
        val index = sticky.indexOfLast { !it.hidden }
        if (index >= 0) sticky[index] = sticky[index].copy(hidden = true)
    }
    /** Keeps the sticky toast `key` as `notice` says, cleared while it is null. */
    private fun follow(key: String, notice: () -> Notice?) = viewModelScope.launch {
        snapshotFlow(notice).collect { if (it == null) clearSticky(key) else showSticky(key, it) }
    }
    internal var libraryEvents: AndroidLibraryEvents? = null
        private set
    private val feed = MutableSharedFlow<Changed>(extraBufferCapacity = 64)
    /** Committed library changes; each page asks its query whether one touches it. */
    internal val changes = feed.asSharedFlow()
    internal val browse: BrowseConnection
    internal val more: MoreConnection
    internal val connect: ConnectConnection
    internal val room: app.rufin.rufin.room.RoomConnection
    internal val downloads: DownloadsConnection
    private var sourceSetup: SourceSetupConnection? = null
    private var sourceSetupId: String? = null
    internal fun sourceSetupSession(id: String?): SourceSetupConnection {
        if (sourceSetup == null || sourceSetupId != id) {
            sourceSetup?.close()
            sourceSetup = SourceSetupConnection(this, id)
            sourceSetupId = id
        }
        return sourceSetup!!
    }
    internal fun closeSourceSetup() { sourceSetup?.close(); sourceSetup = null; sourceSetupId = null }
    /** Ends the first run's setup: what core held back from going online starts. */
    internal fun finishSetup() {
        val owner = sourceOwner ?: return
        runAction { withContext(Dispatchers.IO) { owner.finishSetup() } }
    }
    var service by mutableStateOf<RufinService?>(null)
        private set
    var ready by mutableStateOf(false)
        private set
    var startupError by mutableStateOf<String?>(null)
        private set
    var pendingActions by mutableIntStateOf(0)
        private set
    var catalogChanges by mutableLongStateOf(0L)
        private set
    var sourceOperation by mutableStateOf<SourceOperation>(SourceOperation.Idle)
        private set
    internal var sourceOwner by mutableStateOf<SourceOwner?>(null)
        private set
    val sourceBusy get() = sourceOperation !is SourceOperation.Idle && sourceOperation !is SourceOperation.Failed
    val sourceStatus get() = if (sourceBusy) sourceOperationText(sourceOperation) else null
    val sourceProgress get() = when (val operation = sourceOperation) {
        is SourceOperation.Adding -> operation.progress
        is SourceOperation.Switching -> operation.progress
        is SourceOperation.Refreshing -> operation.progress
        is SourceOperation.Downloading -> operation.progress
        else -> null
    }
    fun sourceName(id: String) = sources?.sources?.firstOrNull { it.id == id }?.name.orEmpty()
    var sources by mutableStateOf<ConfiguredSources?>(null)
        private set
    var debugLogging by mutableStateOf(false)
        private set
    /** The running build's version with the commit of a build past its release, once the runtime gives it. */
    var buildVersion by mutableStateOf<String?>(null)
        private set
    /** Whether a copied, saved or shared log starts with the system information. */
    var logSystemInformation by mutableStateOf(true)
    /** The committed preferences, followed once for every connection that shows them. */
    var preferences by mutableStateOf<app.rufin.rufin.shared.rufin_core.CommittedPreferences?>(null)
        private set
    private var observation: Job? = null

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val connected = (binder as RufinService.Connection).service
            service = connected
            connected.screenShown()
            observe(connected)
        }
        override fun onServiceDisconnected(name: ComponentName) {
            observation?.cancel()
            service = null
            ready = false
            sourceOperation = SourceOperation.Idle
            sources = null
            debugLogging = false
        }
    }

    init {
        connect = ConnectConnection(this)
        room = app.rufin.rufin.room.RoomConnection(this)
        downloads = DownloadsConnection(this, viewModelScope)
        browse = BrowseConnection(this, viewModelScope)
        more = MoreConnection(this, viewModelScope)
        viewModelScope.launch { connect.observe() }
        follow("connect") {
            if (!connect.operationActive && connect.state?.connecting == true) Notice(translate("Rufin Connect"),
                FeedbackAction(translate("Open Rufin Connect"), connect::showOperation)) else null
        }
        follow("startup") { startupError?.let { Notice(it, FeedbackAction(translate("Retry"), ::retryStartup)) } }
        // Pages that list the library wait for a switch, and the launch reopening it, with their own spinner.
        follow("source") {
            // A switch shows on its loading page, and caching artwork and lyrics on Storage.
            sourceStatus?.takeUnless { sourceOperation is SourceOperation.Switching || sourceOperation is SourceOperation.Downloading }?.let { status ->
                val progress = sourceProgress
                val total = progress?.total?.takeIf { it > 0UL }
                Notice(status, working = true, progress = total?.let { (progress.completed.toFloat() / it.toFloat()).coerceIn(0f, 1f) })
            }
        }
        viewModelScope.launch { room.observe() }
        application.bindService(Intent(application, RufinService::class.java)
            .setAction(RufinService.ACTION_BIND_RUNTIME), connection, Context.BIND_AUTO_CREATE)
    }

    private fun observe(connected: RufinService) {
        observation?.cancel()
        observation = viewModelScope.launch {
            connected.runtime.collectLatest { result ->
                ready = false
                sourceOperation = SourceOperation.Idle
                sources = null
                debugLogging = false
                startupError = result?.exceptionOrNull()?.userMessage()
                val core = result?.getOrNull() ?: return@collectLatest
                val events = core.libraryEvents()
                libraryEvents = events
                val owner = core.source()
                sourceOwner = owner
                val sourceChanges = owner.subscribe()
                val operations = owner.subscribeOperation()
                val catalog = owner.changes()
                val settings = core.settings()
                val preferenceChanges = settings.subscribePreferences()
                debugLogging = core.debugLogging()
                buildVersion = core.buildVersion()
                try {
                    sources = withContext(Dispatchers.Default) { sourceChanges.next() }
                    sourceOperation = withContext(Dispatchers.Default) { operations.next() }
                    ready = true
                    coroutineScope {
                        launch { connected.playbackNotices.collect { showFeedback(it) } }
                        launch {
                            while (isActive) {
                                showFeedback(withContext(Dispatchers.Default) { events.next() })
                            }
                        }
                        launch {
                            while (isActive) {
                                sources = withContext(Dispatchers.Default) { sourceChanges.next() }
                            }
                        }
                        launch {
                            while (isActive) preferences = withContext(Dispatchers.Default) { preferenceChanges.next() }
                        }
                        launch {
                            while (isActive) {
                                val changed = withContext(Dispatchers.Default) { catalog.next() } ?: break
                                catalogChanges++
                                feed.emit(changed)
                            }
                        }
                        while (isActive) {
                            val operation = withContext(Dispatchers.Default) { operations.next() }
                            if (operation is SourceOperation.Failed && operation != sourceOperation) showFeedback(operation.message)
                            sourceOperation = operation
                        }
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    showFeedback(error)
                } finally {
                    ready = false
                    sourceOperation = SourceOperation.Idle
                    sources = null
                    preferences = null
                    preferenceChanges.destroy()
                    settings.destroy()
                    operations.destroy()
                    catalog.destroy()
                    sourceChanges.destroy()
                    sourceOwner = null
                    owner.destroy()
                    libraryEvents = null
                    events.destroy()
                }
            }
        }
    }

    internal suspend fun resetStorage(kind: StorageReset) {
        val connected = connectedService()
        val storage = connected.runtime.value!!.getOrThrow().storage()
        restartAfterStorageReset {
            try { connected.resetStorage(storage, kind) }
            finally { storage.destroy() }
        }
    }

    private suspend fun restartAfterStorageReset(reset: suspend () -> Unit) {
        // A confirmed reset must finish even when dropping the runtime unmounts this screen.
        withContext(NonCancellable) {
            val jobs = viewModelScope.coroutineContext[Job]!!.children.toList()
            jobs.forEach { it.cancel() }
            jobs.joinAll()
            var failure: String? = null
            try {
                reset()
            } catch (error: LinkageError) {
                failure = error.userMessage()
            } catch (error: Exception) {
                failure = error.userMessage()
            } finally {
                StorageRestartActivity.restart(getApplication(), failure)
            }
        }
    }

    fun runAction(action: suspend () -> Unit) {
        viewModelScope.launch {
            pendingActions++
            try { action() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { showFeedback(error) }
            finally { pendingActions-- }
        }
    }

    suspend fun connectedService(): RufinService {
        val connected = snapshotFlow { service }.filterNotNull().first()
        connected.runtime.filterNotNull().first().getOrThrow()
        return connected
    }

    fun openDocuments(uris: List<Uri>, flags: Int) = runAction {
        uris.forEach { retainGrant(it, flags) }
        connectedService().openUris(uris.map(Uri::toString))
    }

    fun addFolder(uri: Uri, flags: Int) = runAction {
        retainGrant(uri, flags)
        connectedService().addFolder(uri.toString())
    }

    suspend fun addMediaLibraryForSetup(): Boolean = connectedService().addMediaLibrary()

    suspend fun addFolderForSetup(uri: Uri) {
        getApplication<Application>().contentResolver.takePersistableUriPermission(uri,
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        connectedService().addFolder(uri.toString())
    }

    /** Finds the Local folder at [path] again where the person says it is: the same folder is read again,
     *  another one takes its place. */
    suspend fun locateFolder(path: String, uri: Uri) {
        if (uri.toString() == path) {
            getApplication<Application>().contentResolver.takePersistableUriPermission(uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            val local = sources?.sources?.firstOrNull { it.kind == "local" } ?: return
            connectedService().runtime.value!!.getOrThrow().source().use { it.refreshSource(local.id, true) }
            return
        }
        addFolderForSetup(uri)
        connectedService().removeFolder(path)
    }

    private fun retainGrant(uri: Uri, flags: Int) {
        if (flags and Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION != 0) {
            getApplication<Application>().contentResolver.takePersistableUriPermission(uri,
                flags and (Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION))
        }
    }

    fun requestLocalNetwork() = runAction { connectedService().requestLocalNetwork() }
    internal fun openOverview(mediaUri: String, title: String, kind: String, period: String) = runAction {
        val library = browse.library ?: return@runAction
        val route = when (kind) {
            "album" -> Route.AlbumDetail(mediaUri)
            "artist" -> Route.ArtistDetail(mediaUri)
            else -> null
        }
        if (route != null) {
            sourceIdForUri(mediaUri)?.takeIf { it != sources?.selectedSourceId }?.let { sourceOwner?.selectSource(it) }
            browse.openRoute(route, title)
        } else connectedService().playRequest {
            library.playUri(mediaUri, translate("Listening overview"))
        }
    }

    fun changeDebugLogging(enabled: Boolean) = runAction {
        val core = connectedService().runtime.value!!.getOrThrow()
        try { core.setDebugLogging(enabled) }
        finally { debugLogging = core.debugLogging() }
    }

    /** The log as it is copied, saved and shared: with the system information while its switch is on, and
     *  for the clipboard only the newest entries of `newestBytes`. */
    private suspend fun diagnosticLog(newestBytes: ULong? = null): String {
        val core = connectedService().runtime.value!!.getOrThrow()
        val system = logSystemInformation
        return withContext(Dispatchers.IO) { core.diagnosticLog(system, newestBytes) }
    }

    /** What a shared log starts with, for the Logs page to show before it is shared. */
    suspend fun systemInformation(): String {
        val core = connectedService().runtime.value!!.getOrThrow()
        return withContext(Dispatchers.IO) { core.systemInformation() }
    }

    fun copyDiagnosticLog() = runAction {
        // Android hands a clip over in one transaction of at most 1 MB, and its text takes two bytes a
        // character there: the whole log, which Save and Share give, does not fit.
        val contents = diagnosticLog(256uL * 1024uL)
        getApplication<Application>().getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(ClipData.newPlainText("Rufin", contents))
    }

    fun saveDiagnosticLog(uri: Uri) = runAction {
        val contents = diagnosticLog()
        withContext(Dispatchers.IO) {
            val output = getApplication<Application>().contentResolver.openOutputStream(uri, "wt")
                ?: error(translate("Could not save diagnostic log"))
            output.bufferedWriter().use { it.write(contents) }
        }
    }

    /** Opens Android's share sheet with the log as a file: it is too long for a message's text. */
    fun shareDiagnosticLog() = runAction {
        val contents = diagnosticLog()
        val context = getApplication<Application>()
        val uri = withContext(Dispatchers.IO) {
            val file = File(File(context.cacheDir, "shared").apply { mkdirs() }, "rufin-debug.log")
            file.writeText(contents)
            FileProvider.getUriForFile(context, "${context.packageName}.share", file)
        }
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        send.clipData = ClipData.newRawUri(null, uri)
        context.startActivity(Intent.createChooser(send, translate("Share")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    fun refresh() = runAction {
        sources?.selectedSourceId?.let { sourceOwner?.refreshSource(it, false) }
    }

    fun selectSource(id: String) = runAction {
        sourceOwner?.selectSource(id)
    }

    fun retryStartup() {
        startupError = null
        service?.retryStartup()
    }


    override fun onCleared() {
        closeSourceSetup()
        observation?.cancel()
        getApplication<Application>().unbindService(connection)
    }
}
