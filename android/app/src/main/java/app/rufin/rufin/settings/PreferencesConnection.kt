package app.rufin.rufin.settings

import app.rufin.rufin.shared.rufin_core.SecretStorageMode
import app.rufin.rufin.shared.rufin_core.SettingsOwner
import app.rufin.rufin.shared.rufin_core.SettingsSection
import app.rufin.rufin.shared.rufin_core.SourceOwner
import app.rufin.rufin.shared.rufin_core.ThemePreference
import app.rufin.rufin.shared.rufin_core.AccentPreference
import app.rufin.rufin.shared.rufin_core.ScrobblingOwner

import app.rufin.rufin.app.RufinConnection

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.runtime.*
import app.rufin.rufin.core.AndroidPreferences
import app.rufin.rufin.core.AndroidPreferencesState
import app.rufin.rufin.core.installCatalogs
import app.rufin.rufin.core.installTranslations
import app.rufin.rufin.browse.BrowseSwipeAction
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class PreferencesConnection(private val connection: RufinConnection, context: Context) {
    private val context = context.applicationContext
    private val packaged = context.assets.list("").orEmpty().filter { it.endsWith(".po") }.toSet()
    val accounts = ScrobblingAccounts(connection, this, this.context)
    var state by mutableStateOf<AndroidPreferencesState?>(null)
        private set
    var translationRevision by mutableIntStateOf(0)
        private set
    private var bridge: AndroidPreferences? = null
    private val catalogLock = Mutex()
    private var installedCatalogIds: List<String>? = null
    private var gestures: SharedPreferences? = null
    var swipeLeft by mutableStateOf(BrowseSwipeAction.Favorite)
        private set
    var swipeRight by mutableStateOf(BrowseSwipeAction.PlayLater)
        private set
    /** Whether a tablet shows the compact sidebar in place of the full one. */
    var sidebarCompact by mutableStateOf(false)
        private set
    /** Whether leaving the app during a video keeps its picture in a window. */
    var pictureInPicture by mutableStateOf(true)
        private set
    var themeErrors by mutableStateOf<List<String>>(emptyList())
        private set
    val applicationSettings by derivedStateOf(structuralEqualityPolicy()) { connection.preferences?.player?.application }
    val castNetworkInterface by derivedStateOf(structuralEqualityPolicy()) { connection.preferences?.castNetworkInterface }
    val castRenderers by derivedStateOf(structuralEqualityPolicy()) { connection.preferences?.castRenderers.orEmpty() }
    val reduceMotion by derivedStateOf { applicationSettings?.reduceMotion == true }
    val showDownloadedBadges by derivedStateOf { applicationSettings?.showDownloadedBadges != false }
    val showVideo by derivedStateOf { connection.preferences?.player?.playback?.showVideo != false }
    val gridFavoriteBadges by derivedStateOf { applicationSettings?.gridFavoriteBadges != false }
    val gridStarRatings by derivedStateOf { applicationSettings?.gridStarRatings == true }
    val fitCovers by derivedStateOf { applicationSettings?.fitCovers == true }
    val pageSize by derivedStateOf { connection.preferences?.pageSize }

    fun showThemeErrors(errors: List<String>) { themeErrors = errors }
    fun changeSidebarCompact(compact: Boolean) {
        sidebarCompact = compact
        gestures?.edit()?.putBoolean("sidebar_compact", compact)?.apply()
    }
    fun changePictureInPicture(on: Boolean) {
        pictureInPicture = on
        gestures?.edit()?.putBoolean("picture_in_picture", on)?.apply()
    }
    fun showFeedback(message: String) { connection.showFeedback(message) }

    suspend fun observe() {
        val savedGestures = withContext(Dispatchers.IO) {
            val storage = context.getSharedPreferences("appearance", Context.MODE_PRIVATE)
            val left = storage.getString("swipe_left", BrowseSwipeAction.Favorite.name)
            val right = storage.getString("swipe_right", BrowseSwipeAction.PlayLater.name)
            sidebarCompact = storage.getBoolean("sidebar_compact", false)
            pictureInPicture = storage.getBoolean("picture_in_picture", true)
            Triple(storage, left, right)
        }
        gestures = savedGestures.first
        swipeLeft = BrowseSwipeAction.entries.firstOrNull { it.name == savedGestures.second } ?: BrowseSwipeAction.Favorite
        swipeRight = BrowseSwipeAction.entries.firstOrNull { it.name == savedGestures.third } ?: BrowseSwipeAction.PlayLater
        snapshotFlow { connection.service }.collectLatest { service ->
            if (service == null) { state = null; return@collectLatest }
            service.runtime.collectLatest { result ->
                val runtime = result?.getOrNull() ?: return@collectLatest
                val preferences = runtime.preferences()
                settings = runtime.settings()
                scrobbling = runtime.scrobbling()
                installedCatalogIds = null
                bridge = preferences
                val subscription = preferences.subscribe(packaged.map { it.removeSuffix(".po") })
                try {
                    while (currentCoroutineContext().isActive) {
                        val next = withContext(Dispatchers.Default) { subscription.next() }
                        applyLanguage(next.language)
                        state = next
                    }
                } finally {
                    bridge = null
                    subscription.destroy()
                    preferences.destroy()
                    settings?.destroy(); settings = null
                    scrobbling?.destroy(); scrobbling = null
                }
            }
        }
    }

    suspend fun refreshSystemLanguage() {
        applyLanguage("system", systemOnly = true)
    }

    private suspend fun applyLanguage(language: String, systemOnly: Boolean = false) = catalogLock.withLock {
        if (systemOnly && state?.language != "system") return@withLock
        val catalogs = run {
            val ids = if (language == "system") {
                val locales = context.resources.configuration.locales
                (0 until locales.size()).flatMap { index ->
                    val locale = locales[index]
                    listOf(locale.toLanguageTag().replace('-', '_'), locale.language)
                }
            } else {
                val id = language.substringBefore('.').substringBefore('@').replace('-', '_')
                listOf(id, id.substringBefore('_'))
            }
            ids.distinct().map { "$it.po" }.filter { it in packaged }
        }
        if (catalogs == installedCatalogIds) return@withLock
        withContext(Dispatchers.IO) {
            installTranslations(installCatalogs(catalogs.map {
                context.assets.open(it).bufferedReader().use { reader -> reader.readText() }
            }))
        }
        installedCatalogIds = catalogs
        translationRevision += 1
    }

    fun selectTheme(theme: ThemePreference) = connection.runAction { withContext(Dispatchers.IO) { settings?.setTheme(theme) } }
    private var settings by mutableStateOf<SettingsOwner?>(null)
    private var scrobbling: ScrobblingOwner? = null
    fun changePreference(edit: SettingsOwner.() -> Unit) = connection.runAction {
        withContext(Dispatchers.IO) { settings?.edit() }
    }
    fun nativeSettings(): SettingsOwner = checkNotNull(settings)
    /** The settings while the runtime is up. */
    val settingsOwner: SettingsOwner? get() = settings
    /** Whether a Reset of [section] would change nothing, read again with every committed change. */
    fun sectionIsDefault(section: SettingsSection): Boolean {
        connection.preferences ?: return true
        return settings?.settingsSectionIsDefault(section) != false
    }
    fun resetSection(section: SettingsSection) = changePreference { resetSettingsSection(section) }
    /** The server share a reset leaves, which follows the configured sources; read again with every committed change. */
    fun defaultServerRecommendationShare(): Double? {
        connection.preferences ?: return null
        return settings?.defaultServerRecommendationShare()?.toInt()?.toDouble()
    }
    fun nativeScrobbling(): ScrobblingOwner = checkNotNull(scrobbling)
    fun selectAccent(accent: AccentPreference) = connection.runAction { withContext(Dispatchers.IO) { settings?.setAccent(accent) } }
    /** Half stars and tag writes, which the sources' owner sets: it publishes the sources again,
     *  and drops the ratings still waiting when tag writes turn off. */
    fun setHalfStars(enabled: Boolean) = withSources { setHalfStars(enabled) }
    fun setTagWrites(enabled: Boolean) = withSources { setTagWrites(enabled) }
    /** Writes the ratings and measured values Rufin holds into their files. */
    fun writeStoredTags() = withSources { writeStoredTags() }
    fun changeSecretStorage(mode: SecretStorageMode) = withSources { changeSecretStorage(mode) }
    private fun withSources(change: suspend SourceOwner.() -> Unit) = connection.runAction {
        val source = connection.connectedService().runtime.value!!.getOrThrow().source()
        try {
            source.change()
        } finally { source.destroy() }
    }
    fun selectThemeAccent(theme: String, id: String) = connection.runAction { withContext(Dispatchers.IO) { settings?.setThemeAccent(theme, id) } }
    fun selectLanguage(id: String) = connection.runAction { withContext(Dispatchers.IO) { settings?.setLanguage(id) } }
    fun selectSwipeAction(left: Boolean, id: String) = connection.runAction {
        val action = BrowseSwipeAction.valueOf(id)
        if (left) swipeLeft = action else swipeRight = action
        gestures?.edit()?.putString(if (left) "swipe_left" else "swipe_right", id)?.apply()
    }
    fun importTheme(uri: Uri) = connection.runAction {
        val (name, bytes) = withContext(Dispatchers.IO) {
            val name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            } ?: uri.lastPathSegment ?: "custom.json"
            val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                ?: error("Could not read theme")
            name to bytes
        }
        bridge?.importTheme(name, bytes)
    }
}
