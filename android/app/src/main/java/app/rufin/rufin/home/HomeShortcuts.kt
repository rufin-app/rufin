package app.rufin.rufin.home

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffColorFilter
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import androidx.core.content.ContextCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.drawable.IconCompat
import app.rufin.rufin.core.AndroidQuickMixTile
import app.rufin.rufin.core.routeMediaId
import app.rufin.rufin.core.translate
import app.rufin.rufin.diagnostics.AppLog
import app.rufin.rufin.player.MediaLibraryTree
import app.rufin.rufin.rufinIconResources
import app.rufin.rufin.shared.rufin_core.Route
import kotlin.math.roundToInt

/** A launcher shortcut that plays: launchers open shortcuts as activities, so this one passes the command to the
 *  playback service and is gone before it shows. An automation app reaches it too, through the entry [Automation]
 *  opens to other apps, so it passes on a command's address and nothing else. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class HomeShortcutActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val address = intent?.data
        HomeShortcuts.used(this, intent)
        if (address != null && HomeIntents.isCommand(address)) try {
            HomeIntents.send(this, HomeIntents.name(address), HomeIntents.argument(address), HomeIntents.shuffled(address))
        } catch (error: IllegalStateException) { AppLog.warn("home", "Could not start Rufin from a shortcut", error) }
        finish()
    }
}

/** The launcher's shortcuts: the list a hold on the app's icon shows, as the settings order it, and the ones
 *  pinned to the home screen from a row's menu. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal object HomeShortcuts {
    /** As many as launchers show. */
    private const val SHOWN = 5
    private const val PUBLISHED = "published_shortcuts"

    private fun plays(context: Context, id: String, shuffled: Boolean = false): Intent =
        Intent(context, HomeShortcutActivity::class.java).setAction(HomeIntents.COMMAND)
            .setData(HomeIntents.commandAddress(HomeIntents.TARGET, id, shuffled))

    /** The icon and the play id of `row`: its cover, a station's logo or a saved list's own picture, and a glyph
     *  where it has none. None for a row that names nothing to play. */
    suspend fun icon(context: Context, player: app.rufin.rufin.core.AndroidPlayer?, library: app.rufin.rufin.core.AndroidLibrary?,
        row: app.rufin.rufin.core.AndroidBrowseRow, colors: WidgetColors): Pair<String, IconCompat>? {
        val id = MediaLibraryTree.playId(row) ?: return null
        val saved = row.saved
        val cover = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) {
            try {
                if (saved != null) library?.savedPicture(saved.id)?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
                else (row.station?.artworkBinding ?: row.artworkIdentity)?.let { binding ->
                    player?.artwork(binding, 432u)?.let { app.rufin.rufin.ui.playerArtwork(it).bitmap }
                }
            } catch (_: Exception) { null }
        }
        return id to (cover?.let { coverIcon(context, it) } ?: glyphIcon(context, when {
            saved != null -> "rufin-filter-symbolic"
            row.station != null -> "rufin-radio-station-symbolic"
            row.route is Route.QuickMix -> "rufin-dice-symbolic"
            else -> "rufin-cover-fallback-symbolic"
        }, colors))
    }

    /** A launcher icon: Android cuts its own shape out of the middle of a square. */
    private fun square(context: Context) = (108 * context.resources.displayMetrics.density).roundToInt().let {
        Bitmap.createBitmap(it, it, Bitmap.Config.ARGB_8888)
    }

    /** A glyph in the accent on its tint, as a control of the app. */
    fun glyphIcon(context: Context, icon: String, colors: WidgetColors): IconCompat {
        val bitmap = square(context)
        val canvas = Canvas(bitmap)
        canvas.drawColor(ColorUtils.blendARGB(colors.fill, colors.accent, .28f))
        val glyph = BitmapFactory.decodeResource(context.resources, rufinIconResources.getValue(icon).drawable)
        val side = bitmap.width / 3
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        paint.colorFilter = PorterDuffColorFilter(colors.accent, PorterDuff.Mode.SRC_IN)
        canvas.drawBitmap(glyph, null, Rect(side, side, side * 2, side * 2), paint)
        return IconCompat.createWithAdaptiveBitmap(bitmap)
    }

    /** A cover filling the icon. */
    private fun coverIcon(context: Context, cover: Bitmap): IconCompat {
        val bitmap = square(context)
        val scale = maxOf(bitmap.width.toFloat() / cover.width, bitmap.height.toFloat() / cover.height)
        val (width, height) = (cover.width * scale).roundToInt() to (cover.height * scale).roundToInt()
        Canvas(bitmap).drawBitmap(cover, null, Rect((bitmap.width - width) / 2, (bitmap.height - height) / 2,
            (bitmap.width + width) / 2, (bitmap.height + height) / 2), Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG))
        return IconCompat.createWithAdaptiveBitmap(bitmap)
    }

    /** Publishes the app icon's shortcuts: the settings' entries in their order, Quick mix standing for as many of
     *  Home's entries as there is room left for. Android limits how often a list is published, so one that did not
     *  change is not. */
    fun publish(context: Context, settings: HomeSettings, quickMix: List<AndroidQuickMixTile>, colors: WidgetColors) {
        if (Build.VERSION.SDK_INT < 25) return
        val chosen = settings.shortcuts.filter { it.second }.map { it.first }
        val room = (SHOWN - chosen.count { it != HomeShortcut.QuickMix }).coerceAtLeast(0)
        class Entry(val id: String, val label: String, val icon: String, val intent: Intent)
        val entries = chosen.flatMap { shortcut ->
            when (shortcut) {
                HomeShortcut.Search -> listOf(Entry("search", shortcut.title, shortcut.icon, HomeIntents.open(context, HomeIntents.SEARCH)))
                HomeShortcut.ShuffleAll -> listOf(Entry("shuffle-all", shortcut.title, shortcut.icon,
                    plays(context, MediaLibraryTree.playId(Route.Tracks), shuffled = true)))
                HomeShortcut.Favorites -> listOf(Entry("favorites", shortcut.title, shortcut.icon,
                    HomeIntents.open(context, HomeIntents.PAGE, routeMediaId(Route.Favorites))))
                HomeShortcut.Radio -> listOf(Entry("radio", shortcut.title, shortcut.icon,
                    HomeIntents.open(context, HomeIntents.PAGE, routeMediaId(Route.Radio))))
                HomeShortcut.QuickMix -> quickMix.take(room).map { tile ->
                    Entry("quick-mix-${tile.entry}", translate(tile.title), tile.icon, plays(context, MediaLibraryTree.quickMixId(tile.entry)))
                }
            }
        }.take(SHOWN)
        val signature = entries.joinToString("|") { "${it.id}=${it.label}" } + "|${colors.accent}:${colors.fill}"
        val store = context.getSharedPreferences("appearance", Context.MODE_PRIVATE)
        if (store.getString(PUBLISHED, null) == signature) return
        try {
            val published = ShortcutManagerCompat.setDynamicShortcuts(context, entries.mapIndexed { rank, entry ->
                ShortcutInfoCompat.Builder(context, entry.id).setShortLabel(entry.label).setIcon(glyphIcon(context, entry.icon, colors))
                    .setIntent(entry.intent).setRank(rank).build()
            })
            if (published) store.edit().putString(PUBLISHED, signature).apply()
        } catch (error: Exception) { AppLog.warn("home", "Could not publish the launcher shortcuts", error) }
    }

    /** Asks the launcher for a shortcut that plays `row` as a tap on it does, under `title` and its picture. */
    suspend fun pin(context: Context, player: app.rufin.rufin.core.AndroidPlayer?, library: app.rufin.rufin.core.AndroidLibrary?,
        row: app.rufin.rufin.core.AndroidBrowseRow, title: String, colors: WidgetColors) {
        val (id, icon) = icon(context, player, library, row, colors) ?: return
        ShortcutManagerCompat.requestPinShortcut(context, ShortcutInfoCompat.Builder(context, "play:$id").setShortLabel(title)
            .setIcon(icon).setIntent(plays(context, id)).build(), null)
    }

    /** Asks the launcher for a shortcut that plays the saved list `saved`, under its name and its own picture. */
    suspend fun pinSaved(context: Context, library: app.rufin.rufin.core.AndroidLibrary, saved: app.rufin.rufin.shared.rufin_core.SavedView,
        colors: WidgetColors) {
        val cover = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) {
            library.savedPicture(saved.id)?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
        }
        val id = MediaLibraryTree.savedId(saved.id)
        ShortcutManagerCompat.requestPinShortcut(context, ShortcutInfoCompat.Builder(context, "play:$id").setShortLabel(saved.name)
            .setIcon(cover?.let { coverIcon(context, it) } ?: glyphIcon(context, "rufin-filter-symbolic", colors))
            .setIntent(plays(context, id)).build(), null)
    }

    /** Tells Android the shortcut that opened `intent` was used, which it ranks the app icon's list by. */
    fun used(context: Context, intent: Intent?) {
        intent?.getStringExtra(ShortcutManagerCompat.EXTRA_SHORTCUT_ID)?.let { ShortcutManagerCompat.reportShortcutUsed(context, it) }
    }

    /** Whether the launcher takes pinned shortcuts. */
    fun pins(context: Context): Boolean = ShortcutManagerCompat.isRequestPinShortcutSupported(context)
}
