package app.rufin.rufin.settings

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.os.Build
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate
import app.rufin.rufin.home.HomeSettings
import app.rufin.rufin.home.HomeShortcut
import app.rufin.rufin.home.HomeWidget
import app.rufin.rufin.home.ListeningWidget
import app.rufin.rufin.home.LyricsWidget
import app.rufin.rufin.home.NowPlayingWidget
import app.rufin.rufin.home.QuickMixWidget
import app.rufin.rufin.home.ShelfWidget
import app.rufin.rufin.home.WidgetPalette
import app.rufin.rufin.ui.SegmentedChoice

/** The widgets, by the names and descriptions the launcher's picker shows them under. */
private fun widgets(): List<Triple<Class<out HomeWidget>, String, String>> = listOf(
    Triple(NowPlayingWidget::class.java, translate("Now Playing"), translate("Resizes from a bar to the queue")),
    Triple(app.rufin.rufin.home.QueueWidget::class.java, translate("Queue"), translate("What plays and what comes next")),
    Triple(ShelfWidget::class.java, translate("Shelf"), translate("Saved, a Home section or stations")),
    Triple(QuickMixWidget::class.java, translate("Quick Mix"), translate("Home's mixes, one tap each")),
    Triple(LyricsWidget::class.java, translate("Lyrics"), translate("The line being sung")),
    Triple(ListeningWidget::class.java, translate("Listening"), translate("Your tops of the month")),
)

/** Widgets & Shortcuts: the widgets to place on the launcher's home screen, how they are colored, and the list a
 *  hold on the app's icon shows. These belong to this device, as its launcher does. */
@Composable
internal fun WidgetSettingsPage() = SettingsPage {
    val context = LocalContext.current
    val settings = remember { HomeSettings(context) }
    var palette by remember { mutableStateOf(settings.palette) }
    var transparent by remember { mutableStateOf(settings.transparent) }
    var shortcuts by remember { mutableStateOf(settings.shortcuts) }
    val manager = remember { AppWidgetManager.getInstance(context) }
    // The launcher places a widget itself where it can be asked to.
    val places = Build.VERSION.SDK_INT >= 26 && manager.isRequestPinAppWidgetSupported
    SettingsGroup(translate("Widgets"), description = if (places) null else translate("Add them from your launcher's widget list")) {
        widgets().forEach { (widget, title, summary) ->
            SettingsRow(title, summary = summary, trailing = if (!places) null else ({
                FilledTonalButton({ if (Build.VERSION.SDK_INT >= 26) manager.requestPinAppWidget(ComponentName(context, widget), null, null) }) {
                    Text(translate("Add"))
                }
            }))
        }
    }
    SettingsGroup(translate("Widget style")) {
        SettingsRow(translate("Colors"))
        // Android has colors from the wallpaper from version 12.
        SegmentedChoice(WidgetPalette.entries.filter { it != WidgetPalette.Wallpaper || Build.VERSION.SDK_INT >= 31 }, palette,
            { palette = it; settings.palette = it }, Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, bottom = 8.dp)) {
            Text(it.title)
        }
        SettingsSwitch(translate("Transparent background"), transparent) { transparent = it; settings.transparent = it }
    }
    SettingsGroup(translate("App icon shortcuts"), description = translate("Shown when you hold the app icon")) {
        SettingsReorderRows(shortcuts.map { (shortcut, shown) ->
            SettingsReorderItem(shortcut.name, shortcut.title, shown,
                summary = if (shortcut == HomeShortcut.QuickMix) translate("The first entries Home shows") else null)
        }, onReorder = { order, _, _, _ ->
            shortcuts = order.mapNotNull { id -> shortcuts.firstOrNull { it.first.name == id } }
            settings.shortcuts = shortcuts
        }, onToggle = { id, shown ->
            shortcuts = shortcuts.map { if (it.first.name == id) it.first to shown else it }
            settings.shortcuts = shortcuts
        })
    }
}
