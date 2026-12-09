package app.rufin.rufin.home

import android.content.Context
import android.content.SharedPreferences
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.playback.SleepTimerChoice
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.conflate

/** Where a widget's colors come from. */
internal enum class WidgetPalette {
    /** The app's theme, with the surface tinted by the cover as the mini player's is. */
    Cover,
    Theme,
    /** Android's colors from the wallpaper, where it has them. */
    Wallpaper;

    val title: String get() = when (this) {
        Cover -> translate("Cover")
        Theme -> translate("App theme")
        Wallpaper -> translate("Wallpaper")
    }
}

/** What a Shelf widget lists. */
internal enum class ShelfContent(val icon: String) {
    Saved("rufin-bookmark-filled-symbolic"),
    RecentlyPlayed("rufin-history-symbolic"),
    NewlyAdded("rufin-clock-plus-symbolic"),
    MostPlayed("rufin-fire-symbolic"),
    RecentlyReleased("rufin-x-office-calendar-symbolic"),
    Radio("rufin-radio-station-symbolic");

    val title: String get() = when (this) {
        Saved -> translate("Saved")
        RecentlyPlayed -> translate("Recently played")
        NewlyAdded -> translate("Newly added")
        MostPlayed -> translate("Most played")
        RecentlyReleased -> translate("Recently released")
        Radio -> translate("Radio")
    }
}

/** What a tap on a Shelf's item does. */
internal enum class ShelfTap {
    Play, Shuffle, Open;

    val title: String get() = when (this) {
        Play -> translate("Play")
        Shuffle -> translate("Shuffle")
        Open -> translate("Open")
    }
}

internal data class Shelf(val content: ShelfContent, val tap: ShelfTap)

/** An entry of the list a hold on the app's icon shows. */
internal enum class HomeShortcut(val icon: String) {
    Search("rufin-search-symbolic"),
    ShuffleAll("rufin-shuffle-symbolic"),
    Favorites("rufin-heart-filled-symbolic"),
    /** The first Quick mix entries Home shows, as many as the launcher has room for. */
    QuickMix("rufin-dice-symbolic"),
    Radio("rufin-radio-station-symbolic");

    val title: String get() = when (this) {
        Search -> translate("Search")
        ShuffleAll -> translate("Shuffle all")
        Favorites -> translate("Favorites")
        QuickMix -> translate("Quick Mix")
        Radio -> translate("Radio")
    }
}

/** The home screen's settings, which belong to this device as its launcher does: how widgets look, what each
 *  Shelf lists, the app icon's shortcuts, and the sleep timer a tile's press starts. They live with the app's
 *  other settings of this device, and go when its data is reset. */
internal class HomeSettings(context: Context) {
    private val store: SharedPreferences = context.applicationContext.getSharedPreferences("appearance", Context.MODE_PRIVATE)

    var palette: WidgetPalette
        get() = WidgetPalette.entries.firstOrNull { it.name == store.getString(PALETTE, null) } ?: WidgetPalette.Cover
        set(value) = store.edit().putString(PALETTE, value.name).apply()

    var transparent: Boolean
        get() = store.getBoolean(TRANSPARENT, false)
        set(value) = store.edit().putBoolean(TRANSPARENT, value).apply()

    fun shelf(widget: Int): Shelf = Shelf(
        ShelfContent.entries.firstOrNull { it.name == store.getString("$SHELF$widget", null) } ?: ShelfContent.Saved,
        ShelfTap.entries.firstOrNull { it.name == store.getString("$SHELF_TAP$widget", null) } ?: ShelfTap.Play)

    fun setShelf(widget: Int, shelf: Shelf) = store.edit().putString("$SHELF$widget", shelf.content.name)
        .putString("$SHELF_TAP$widget", shelf.tap.name).apply()

    fun forgetShelf(widget: Int) = store.edit().remove("$SHELF$widget").remove("$SHELF_TAP$widget").apply()

    /** The app icon's shortcuts in their order, each with whether it shows. */
    var shortcuts: List<Pair<HomeShortcut, Boolean>>
        get() {
            val saved = store.getString(SHORTCUTS, null).orEmpty().split(',').mapNotNull { entry ->
                val (name, shown) = entry.split(':').let { it[0] to (it.getOrNull(1) != "0") }
                HomeShortcut.entries.firstOrNull { it.name == name }?.let { it to shown }
            }.distinctBy { it.first }
            // One added since they were saved follows them, as it is by default.
            return saved + defaultShortcuts.filter { default -> saved.none { it.first == default.first } }
        }
        set(value) = store.edit().putString(SHORTCUTS, value.joinToString(",") { "${it.first.name}:${if (it.second) 1 else 0}" }).apply()

    /** The sleep timer started last, which the tile's press starts again. */
    var sleepTimer: Pair<SleepTimerChoice, Boolean>
        get() {
            val finish = store.getBoolean(SLEEP_FINISH, false)
            val tracks = store.getInt(SLEEP_TRACKS, 0)
            return if (tracks > 0) SleepTimerChoice.Tracks(tracks.toUInt()) to false
                else SleepTimerChoice.Minutes(store.getInt(SLEEP_MINUTES, 30).toUInt()) to finish
        }
        set(value) {
            val (choice, finish) = value
            store.edit().putInt(SLEEP_TRACKS, (choice as? SleepTimerChoice.Tracks)?.tracks?.toInt() ?: 0)
                .putInt(SLEEP_MINUTES, (choice as? SleepTimerChoice.Minutes)?.minutes?.toInt() ?: 30)
                .putBoolean(SLEEP_FINISH, finish).apply()
        }

    /** The app theme's widget colors in `dark` or light, as the running Rufin last read them; a widget drawn while
     *  Rufin does not run is in them. */
    fun themeColors(dark: Boolean): WidgetColors? = store.getString(if (dark) THEME_DARK else THEME_LIGHT, null)
        ?.split(',')?.mapNotNull(String::toIntOrNull)?.takeIf { it.size == 5 }
        ?.let { (fill, text, muted, accent, onAccent) -> WidgetColors(fill, text, muted, accent, onAccent, false) }

    fun keepThemeColors(dark: WidgetColors, light: WidgetColors) {
        fun saved(colors: WidgetColors) = with(colors) { listOf(fill, text, muted, accent, onAccent).joinToString(",") }
        store.edit().putString(THEME_DARK, saved(dark)).putString(THEME_LIGHT, saved(light)).apply()
    }

    /** Each change of what the home screen shows: its looks, a Shelf's setup, the shortcuts. */
    val changes: Flow<Unit> = callbackFlow {
        val listener = SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
            if (key != null && key.startsWith(PREFIX) && !key.startsWith(SLEEP)) trySend(Unit)
        }
        store.registerOnSharedPreferenceChangeListener(listener)
        awaitClose { store.unregisterOnSharedPreferenceChangeListener(listener) }
    }.conflate()

    companion object {
        private const val PREFIX = "home_"
        private const val PALETTE = "home_widget_palette"
        private const val TRANSPARENT = "home_widget_transparent"
        private const val SHELF = "home_shelf_"
        private const val SHELF_TAP = "home_shelf_tap_"
        private const val SHORTCUTS = "home_shortcuts"
        private const val SLEEP = "home_sleep_"
        private const val SLEEP_MINUTES = "home_sleep_minutes"
        private const val SLEEP_TRACKS = "home_sleep_tracks"
        private const val SLEEP_FINISH = "home_sleep_finish"
        // Outside the home_ keys: keeping them changes nothing a widget shows while Rufin runs.
        private const val THEME_DARK = "widget_theme_dark"
        private const val THEME_LIGHT = "widget_theme_light"

        val defaultShortcuts = listOf(HomeShortcut.Search to true, HomeShortcut.ShuffleAll to true, HomeShortcut.Favorites to true,
            HomeShortcut.QuickMix to true, HomeShortcut.Radio to false)
    }
}
