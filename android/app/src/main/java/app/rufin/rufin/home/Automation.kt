package app.rufin.rufin.home

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import androidx.media3.common.util.UnstableApi
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.browse.noFilters
import app.rufin.rufin.browse.title
import app.rufin.rufin.core.AndroidBrowseRow
import app.rufin.rufin.core.AndroidHomeSectionKind
import app.rufin.rufin.core.AndroidQuickMixTile
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.MediaLibraryTree
import app.rufin.rufin.settings.AppTheme
import app.rufin.rufin.settings.LocalTranslationRevision
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.shared.rufin_core.CollectionCategory
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first

/** Automation: what lets another app, such as one that acts when the car's Bluetooth connects, ask Rufin to play.
 *  Two entries of the manifest open the home screen's commands to other apps, the activity a command is sent to
 *  and the list a shortcut for one is picked from, and Android keeps both off until the user turns them on. */
internal object Automation {
    /** What an automation app sends, with the command's address as its data. */
    const val ACTION = "app.rufin.rufin.action.COMMAND"
    private val entries = listOf("app.rufin.rufin.AutomationActivity", "app.rufin.rufin.home.AutomationPickerActivity")

    fun component(context: Context) = ComponentName(context, entries.first())

    fun enabled(context: Context): Boolean = entries.all {
        context.packageManager.getComponentEnabledSetting(ComponentName(context, it)) == PackageManager.COMPONENT_ENABLED_STATE_ENABLED
    }

    fun enable(context: Context, enabled: Boolean) = entries.forEach {
        context.packageManager.setComponentEnabledSetting(ComponentName(context, it),
            if (enabled) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DEFAULT,
            PackageManager.DONT_KILL_APP)
    }
}

/** The commands an automation can send that name nothing of the library. */
private fun commands() = listOf(
    Triple(HomeIntents.PLAY, translate("Play"), "rufin-media-playback-start-symbolic"),
    Triple(HomeIntents.PAUSE, translate("Pause"), "rufin-media-playback-pause-symbolic"),
    Triple(HomeIntents.PLAY_PAUSE, translate("Play/Pause"), "rufin-media-playback-start-symbolic"),
    Triple(HomeIntents.NEXT, translate("Next Track"), "rufin-media-skip-forward-symbolic"),
    Triple(HomeIntents.PREVIOUS, translate("Previous Track"), "rufin-media-skip-backward-symbolic"),
    Triple(HomeIntents.SLEEP_TIMER, translate("Sleep timer"), "rufin-sleep-timer-symbolic"),
    Triple(HomeIntents.AUTO_DJ, translate("Auto DJ"), "rufin-auto-dj-symbolic"),
)

/** The list an automation app, or a launcher's own shortcut list, picks a Rufin shortcut from: the playback
 *  commands, Shuffle all, what is Saved and Home's Quick Mix entries. What is picked goes back as a shortcut
 *  that sends its command to [Automation]'s entry. */
@androidx.annotation.OptIn(UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class)
internal class AutomationPickerActivity : ComponentActivity() {
    private val connection: RufinConnection by viewModels()

    private fun answer(id: String, label: String, icon: IconCompat, command: String, argument: String? = null, shuffled: Boolean = false) {
        val sends = Intent(Automation.ACTION).setComponent(Automation.component(this))
            .setData(HomeIntents.commandAddress(command, argument, shuffled))
        setResult(RESULT_OK, ShortcutManagerCompat.createShortcutResultIntent(this,
            ShortcutInfoCompat.Builder(this, "automation:$id").setShortLabel(label).setIcon(icon).setIntent(sends).build()))
        finish()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setResult(RESULT_CANCELED)
        setContent {
            val preferences = remember { PreferencesConnection(connection, this@AutomationPickerActivity) }
            LaunchedEffect(preferences) {
                try { preferences.observe() }
                catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
                catch (error: Exception) { connection.runAction { throw error } }
            }
            var saved by remember { mutableStateOf(emptyList<AndroidBrowseRow>()) }
            var mixes by remember { mutableStateOf(emptyList<AndroidQuickMixTile>()) }
            // Saved and Quick Mix are read once Rufin runs.
            LaunchedEffect(Unit) {
                snapshotFlow { connection.service }.filterNotNull().collectLatest { service ->
                    val core = service.runtime.filterNotNull().first().getOrNull() ?: return@collectLatest
                    val library = core.library()
                    try {
                        if (!service.hasSelectedSource()) return@collectLatest
                        saved = library.pins(0UL, 64u).rows.filter { MediaLibraryTree.playId(it) != null }
                        val home = library.open(Route.Home, CollectionCategory.TRACKS, "", null, false, noFilters, null, null, true)
                        try { mixes = home.home.firstOrNull { it.kind == AndroidHomeSectionKind.QUICK_MIX }?.quickMix.orEmpty() }
                        finally { home.view.destroy(); home.reading.destroy() }
                    } catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
                    catch (error: Exception) { connection.runAction { throw error } }
                    finally { library.destroy() }
                }
            }
            AppTheme(preferences) {
                LocalTranslationRevision.current
                val colors = WidgetColors.of(MaterialTheme.colorScheme)
                @androidx.compose.runtime.Composable
                fun entry(label: String, icon: String, pick: () -> Unit) = SettingsRow(label,
                    Modifier.clickable(role = Role.Button, onClick = pick), leading = { RufinIcon(icon, null, Modifier.size(24.dp)) })
                RufinSheet(onDismissRequest = ::finish,
                    sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
                    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding()
                        .padding(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                        SettingsGroup(translate("Playback")) {
                            commands().forEach { (command, title, icon) ->
                                entry(title, icon) { answer(command, title, HomeShortcuts.glyphIcon(this@AutomationPickerActivity, icon, colors), command) }
                            }
                            entry(translate("Shuffle all"), "rufin-shuffle-symbolic") {
                                answer("shuffle-all", translate("Shuffle all"), HomeShortcuts.glyphIcon(this@AutomationPickerActivity, "rufin-shuffle-symbolic", colors),
                                    HomeIntents.TARGET, MediaLibraryTree.playId(Route.Tracks), shuffled = true)
                            }
                        }
                        if (saved.isNotEmpty()) SettingsGroup(translate("Saved")) {
                            saved.forEach { row ->
                                val name = row.station?.name ?: row.saved?.name ?: row.title
                                entry(name, when {
                                    row.station != null -> "rufin-radio-station-symbolic"
                                    row.saved != null -> "rufin-filter-symbolic"
                                    else -> "rufin-bookmark-symbolic"
                                }) {
                                    connection.runAction {
                                        val core = connection.service?.runtime?.value?.getOrNull() ?: return@runAction
                                        val (player, library) = core.player() to core.library()
                                        try {
                                            val (id, icon) = HomeShortcuts.icon(this@AutomationPickerActivity, player, library, row, colors) ?: return@runAction
                                            answer(id, name, icon, HomeIntents.TARGET, id)
                                        } finally { player.destroy(); library.destroy() }
                                    }
                                }
                            }
                        }
                        if (mixes.isNotEmpty()) SettingsGroup(translate("Quick Mix")) {
                            mixes.forEach { mix ->
                                entry(translate(mix.title), mix.icon) {
                                    val id = MediaLibraryTree.quickMixId(mix.entry)
                                    answer(id, translate(mix.title), HomeShortcuts.glyphIcon(this@AutomationPickerActivity, mix.icon, colors), HomeIntents.TARGET, id)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
