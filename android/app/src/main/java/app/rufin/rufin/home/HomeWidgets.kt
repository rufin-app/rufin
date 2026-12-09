package app.rufin.rufin.home

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.Context
import android.os.Bundle
import android.util.SizeF
import android.widget.RemoteViews
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

/** A widget of the home screen. The running Rufin draws it; Android asks this when the device restarted, the app
 *  was updated or the widget was just placed, and without Rufin running it shows it resting, with a tap that
 *  starts it. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal abstract class HomeWidget : AppWidgetProvider() {
    /** What a tap on it asks while it rests. */
    protected open val wake: String get() = HomeIntents.WAKE

    /** The widget at rest, as `painter` draws it at `size`. */
    protected abstract suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings): RemoteViews

    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        if (HomeScreen.redraw()) return
        val painter = WidgetPainter(context, null, wake)
        val settings = HomeSettings(context)
        val colors = WidgetColors.of(context, null, settings)
        val pending = goAsync()
        CoroutineScope(Dispatchers.Default).launch {
            try { ids.forEach { id -> manager.updateAppWidget(id, sized(context, manager, id) { size -> rest(painter, id, size, colors, settings) }) } }
            finally { pending.finish() }
        }
    }

    // From Android 12 the launcher picks among the sizes drawn; before it, the running Rufin draws the new one.
    override fun onAppWidgetOptionsChanged(context: Context, manager: AppWidgetManager, id: Int, options: Bundle) {
        HomeScreen.redraw()
    }
}

/** What plays, with its transport: a bar, the cover, the cover beside the controls, or those over the queue. */
internal class NowPlayingWidget : HomeWidget() {
    override val wake: String get() = HomeIntents.PLAY
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingNowPlaying(colors, size)
}

/** The same widget, placed at the size that shows the queue under what plays. */
internal class QueueWidget : HomeWidget() {
    override val wake: String get() = HomeIntents.PLAY
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingNowPlaying(colors, size)
}

/** A list of the library: Saved, the albums a Home section leads with, or the radio stations. */
internal class ShelfWidget : HomeWidget() {
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingShelf(settings.shelf(id), colors, size)

    override fun onDeleted(context: Context, ids: IntArray) {
        val settings = HomeSettings(context)
        ids.forEach(settings::forgetShelf)
    }
}

/** Home's Quick mix entries. */
internal class QuickMixWidget : HomeWidget() {
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingQuickMix(colors, size)
}

/** The line being sung. */
internal class LyricsWidget : HomeWidget() {
    override val wake: String get() = HomeIntents.PLAY
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingLyrics(colors, size)
}

/** The listening overview's tops of the month. */
internal class ListeningWidget : HomeWidget() {
    override suspend fun rest(painter: WidgetPainter, id: Int, size: SizeF, colors: WidgetColors, settings: HomeSettings) =
        painter.restingListening(colors, size)
}
