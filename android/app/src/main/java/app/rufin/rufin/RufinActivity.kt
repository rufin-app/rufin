package app.rufin.rufin

import app.rufin.rufin.platform.AndroidPermissions
import app.rufin.rufin.settings.AppTheme
import app.rufin.rufin.app.LibraryScreen
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.app.RufinConnection

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.viewModels
import androidx.activity.compose.setContent
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.media3.common.util.UnstableApi
import app.rufin.rufin.diagnostics.FrameDiagnostics

@androidx.annotation.OptIn(UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class)
class RufinActivity : ComponentActivity() {
    private val connection: RufinConnection by viewModels()
    private val documentConsent = registerForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) {
        AndroidPermissions.complete(it.resultCode == RESULT_OK)
    }
    private val documentPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        AndroidPermissions.complete(it)
    }
    private val openDocuments = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        if (result.resultCode == RESULT_OK) {
            val intent = result.data ?: return@registerForActivityResult
            val uris = intent.clipData?.let { clip -> (0 until clip.itemCount).map { clip.getItemAt(it).uri } }
                ?: listOfNotNull(intent.data)
            connection.openDocuments(uris, intent.flags)
        }
    }
    private val openFolder = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        if (result.resultCode == RESULT_OK) {
            val intent = result.data ?: return@registerForActivityResult
            val uri = intent.data ?: return@registerForActivityResult
            connection.addFolder(uri, intent.flags)
        }
    }
    private val saveDiagnosticLog = registerForActivityResult(ActivityResultContracts.CreateDocument("text/plain")) { uri ->
        if (uri != null) connection.saveDiagnosticLog(uri)
    }

    /** A room's invite link opened the app: the Rooms sheet offers to join it. */
    private fun offerRoom(intent: Intent?) {
        val link = intent?.takeIf { it.action == Intent.ACTION_VIEW }?.data
            ?.takeIf { it.scheme == "rufin" || (it.scheme == "https" && it.host == "rufin.app") } ?: return
        connection.room.offer(link.toString())
    }

    /** A spoken "play … on Rufin" opened the app. */
    private fun playFromSearch(intent: Intent?) {
        if (intent?.action != android.provider.MediaStore.INTENT_ACTION_MEDIA_PLAY_FROM_SEARCH) return
        val query = intent.getStringExtra(android.app.SearchManager.QUERY).orEmpty()
        connection.runAction { connection.connectedService().playFromSearch(query) }
    }

    /** A tap on the home screen opened the app at a place: a widget's cover, a launcher shortcut, a hold on a Quick
     *  Settings tile, which opens where the tile's setting is. */
    private fun openPlace(intent: Intent?) {
        val address = intent?.takeIf { it.action == app.rufin.rufin.home.HomeIntents.OPEN }?.data
        if (address != null) {
            app.rufin.rufin.home.HomeShortcuts.used(this, intent)
            connection.place = app.rufin.rufin.home.HomeIntents.place(address)
        }
        else if (intent?.action == android.service.quicksettings.TileService.ACTION_QS_TILE_PREFERENCES) {
            @Suppress("DEPRECATION")
            val tile = intent.getParcelableExtra<android.content.ComponentName>(Intent.EXTRA_COMPONENT_NAME)?.className
            connection.place = app.rufin.rufin.home.HomePlace(
                if (tile == app.rufin.rufin.home.SleepTimerTile::class.java.name) app.rufin.rufin.home.HomeIntents.SLEEP_TIMER_SHEET
                else app.rufin.rufin.home.HomeIntents.PLAYER, null, "")
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        offerRoom(intent)
        playFromSearch(intent)
        openPlace(intent)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) { offerRoom(intent); playFromSearch(intent); openPlace(intent) }
        val model = connection
        setContent {
            val measureFrames = BuildConfig.DEBUG || model.debugLogging
            DisposableEffect(measureFrames) {
                val diagnostics = if (measureFrames)
                    FrameDiagnostics(window, (1_000_000_000.0 / androidx.core.content.ContextCompat.getDisplayOrDefault(this@RufinActivity).refreshRate).toLong()) else null
                onDispose { diagnostics?.close() }
            }
            val preferences = remember { PreferencesConnection(connection, this@RufinActivity) }
            LaunchedEffect(preferences) {
                try { preferences.observe() }
                catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
                catch (error: Exception) { connection.runAction { throw error } }
            }
            AppTheme(preferences) {
                LibraryScreen(connection, preferences,
                    onOpen = {
                        openDocuments.launch(Intent(Intent.ACTION_OPEN_DOCUMENT)
                            .setType("*/*")
                            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION))
                    },
                    onAddFolder = {
                        openFolder.launch(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or Intent.FLAG_GRANT_PREFIX_URI_PERMISSION))
                    },
                    onSaveLog = { saveDiagnosticLog.launch("rufin-debug.log") },
                )
            }
        }
    }

    override fun onDestroy() {
        if (!isChangingConfigurations) AndroidPermissions.cancel()
        super.onDestroy()
    }

    override fun onStart() {
        super.onStart()
        AndroidPermissions.attach { prompt ->
            when (prompt) {
                is AndroidPermissions.Prompt.Consent -> documentConsent.launch(IntentSenderRequest.Builder(prompt.sender).build())
                is AndroidPermissions.Prompt.Permission -> documentPermission.launch(prompt.permission)
            }
        }
    }

    override fun onStop() {
        AndroidPermissions.detach()
        super.onStop()
    }

    /**
     * Leaving the app while a video plays keeps its picture in a window over the next app.
     * Android 12 and later do that by themselves, from the window the player described.
     */
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.O ||
            android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S ||
            !app.rufin.rufin.player.PictureInPicture.playing ||
            !packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_PICTURE_IN_PICTURE)) return
        enterPictureInPictureMode(android.app.PictureInPictureParams.Builder().build())
    }

    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: android.content.res.Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        app.rufin.rufin.player.PictureInPicture.shown = isInPictureInPictureMode
    }

}
