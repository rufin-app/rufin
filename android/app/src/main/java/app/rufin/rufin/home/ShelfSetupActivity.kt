package app.rufin.rufin.home

import android.appwidget.AppWidgetManager
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.media3.common.util.UnstableApi
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.AppTheme
import app.rufin.rufin.settings.LocalTranslationRevision
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.ui.SegmentedChoice

/** A Shelf's setup, over the launcher: what it lists and what a tap on an item does. The launcher asks it as the
 *  widget is placed, and again from the widget's Reconfigure button; leaving it without a choice leaves a new
 *  widget unplaced. */
@androidx.annotation.OptIn(UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class)
internal class ShelfSetupActivity : ComponentActivity() {
    private val connection: RufinConnection by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val widget = intent?.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
            ?: AppWidgetManager.INVALID_APPWIDGET_ID
        val answer = Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, widget)
        setResult(RESULT_CANCELED, answer)
        if (widget == AppWidgetManager.INVALID_APPWIDGET_ID) { finish(); return }
        val settings = HomeSettings(this)
        setContent {
            val preferences = remember { PreferencesConnection(connection, this@ShelfSetupActivity) }
            LaunchedEffect(preferences) {
                try { preferences.observe() }
                catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
                catch (error: Exception) { connection.runAction { throw error } }
            }
            AppTheme(preferences) {
                // The sheet's words follow the app's language once its catalogs are read.
                LocalTranslationRevision.current
                var shelf by remember { mutableStateOf(settings.shelf(widget)) }
                RufinSheet(onDismissRequest = ::finish,
                    sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
                    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding()
                        .padding(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                        Text(translate("Shelf"), Modifier.padding(start = 8.dp, bottom = 8.dp), style = MaterialTheme.typography.titleLarge)
                        SettingsGroup(translate("Show")) {
                            ShelfContent.entries.forEach { content ->
                                SettingsRow(content.title, Modifier.selectable(shelf.content == content, role = Role.RadioButton) {
                                    shelf = shelf.copy(content = content)
                                }, leading = { RadioButton(shelf.content == content, null) })
                            }
                        }
                        SettingsGroup(translate("On tap")) {
                            SegmentedChoice(ShelfTap.entries, shelf.tap, { shelf = shelf.copy(tap = it) },
                                Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp)) { Text(it.title) }
                        }
                        Box(Modifier.fillMaxWidth().padding(top = 8.dp), contentAlignment = Alignment.CenterEnd) {
                            Button({
                                settings.setShelf(widget, shelf)
                                setResult(RESULT_OK, answer)
                                finish()
                            }) { Text(translate("Apply")) }
                        }
                    }
                }
            }
        }
    }
}
