package app.rufin.rufin.sources

import app.rufin.rufin.shared.rufin_core.*

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.*
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.SourceIcon
import app.rufin.rufin.settings.SettingsPage
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsIcon
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.PreferenceChoice
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.settings.SettingsReorderItem
import app.rufin.rufin.settings.SettingsReorderRows
import app.rufin.rufin.shared.library.ActivityExportFormat
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@Composable
internal fun SourcesPage(model: RufinConnection, preferences: PreferencesConnection, onAdd: () -> Unit, onEdit: (String) -> Unit) {
    val state = model.sources
    val context = androidx.compose.ui.platform.LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    var bridge by remember { mutableStateOf<SourceOwner?>(null) }
    var subtitles by remember { mutableStateOf<Map<String, String>?>(null) }
    LaunchedEffect(model.service, model.ready) {
        val runtime = model.service?.runtime?.value?.getOrNull() ?: return@LaunchedEffect
        val setup = runtime.source()
        bridge = setup
    }
    // Each source's lines as GTK shows them: address and account, then cache and file mapping.
    LaunchedEffect(state, bridge) {
        val setup = bridge ?: return@LaunchedEffect
        val configured = state ?: return@LaunchedEffect
        subtitles = configured.sources.associate { source ->
            val access = configured.localAccess.find { it.sourceId == source.id }
            val credentials = try { withContext(Dispatchers.IO) { setup.editable(source.id)?.credentials } }
                catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) { null }
            val status = if (access?.pairs.isNullOrEmpty()) null else try { setup.localAccessStatus(source.id, null) }
                catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) { null }
            source.id to sourceRowSubtitle(source, access, credentials, status, configured.localFolders.size.toULong())
        }
    }
    DisposableEffect(bridge) { val owned = bridge; onDispose { owned?.destroy() } }
    SettingsPage {
        // The rows wait for their lines, so the page draws once; without a running library they show their names.
        if (subtitles != null || !model.ready) {
        SettingsGroup(translate("Sources")) {
        val sources = state?.sources.orEmpty()
        sources.forEachIndexed { index, source -> key(source.id) {
            val selected = state?.selectedSourceId == source.id
            SettingsRow(source.name, summary = subtitles?.get(source.id),
                selected = selected,
                leading = { SourceIcon(source, Modifier.size(24.dp)) }, trailing = {
                    RufinIcon("rufin-go-next-symbolic", translate("Edit Source"), Modifier.size(20.dp))
                }, modifier = Modifier.semantics { this.selected = selected }.clickable { onEdit(source.id) })
        } }
            SettingsRow(translate("Add Source"),
                leading = { SettingsIcon("rufin-list-add-symbolic") },
                trailing = { RufinIcon("rufin-go-next-symbolic", null, Modifier.size(20.dp)) }, modifier = Modifier.clickable(onClick = onAdd))
        }
        SearchGroup(preferences)
        // Activity only exports to a document and imports from one.
        if (picker) ActivityGroup(model)
        }
    }
}

/// Where Search looks, and its sections: which show and in what order, edited as Home's blocks are.
@Composable
private fun SearchGroup(preferences: PreferencesConnection) {
    val application = preferences.applicationSettings ?: return
    val scopes = searchScopes()
    val rows = remember(application.searchSections) { preferences.nativeSettings().searchSectionRows() }
    val section = { id: String -> rows.first { it.section.name == id }.section }
    SettingsGroup(translate("Search")) {
        PreferenceChoice(translate("Search"), application.searchScope, scopes.map { it.scope to it.title },
            summary = scopes.find { it.scope == application.searchScope }?.subtitle) { scope ->
            preferences.changePreference { setSearchScope(scope) }
        }
        SettingsReorderRows(rows.map { SettingsReorderItem(it.section.name, translate(it.title), it.visible, it.visible, it.canToggle) },
            onReorder = { _, id, target, after -> preferences.changePreference { reorderSearchSection(section(id), section(target), after) } },
            onToggle = { id, on -> preferences.changePreference { setSearchSectionVisible(section(id), on) } })
    }
}

/// GTK's Activity group: the listening history exports in a chosen format and scope, and a
/// file of listens or play counts imports.
@Composable
private fun ActivityGroup(model: RufinConnection) {
    var format by remember { mutableStateOf(ActivityExportFormat.LAST_FM) }
    var scope by remember { mutableStateOf("") }
    fun withBackups(work: suspend (BackupOwner) -> Unit) = model.runAction {
        model.connectedService().runtime.value!!.getOrThrow().backups().use { work(it) }
    }
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri ->
        if (uri != null) withBackups { it.exportActivityDocument(uri.toString(), format, scope.ifEmpty { null }) }
    }
    val import = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) withBackups {
            model.showFeedback(model.working("activity-import", translate("Matching tracks...")) { it.importActivityDocument(uri.toString()) })
        }
    }
    SettingsGroup(translate("Export Activity")) {
        PreferenceChoice(translate("Export format"), format, listOf(ActivityExportFormat.LAST_FM to "Last.fm",
            ActivityExportFormat.LISTEN_BRAINZ to "ListenBrainz", ActivityExportFormat.JSONL to "JSONL")) { format = it }
        PreferenceChoice(translate("Source"), scope, listOf("" to translate("All")) +
            model.sources?.sources.orEmpty().map { it.id to it.name }) { scope = it }
        SettingsRow(translate("Export"), summary = translate("Export your listening history in Rufin"),
            modifier = Modifier.clickable { export.launch(if (format == ActivityExportFormat.JSONL) "activity.jsonl" else "activity.csv") })
    }
    SettingsGroup(translate("Import Activity")) {
        SettingsRow(translate("Import"), summary = translate("Listens from Rufin, ListenBrainz or Last.fm, or play counts from other players"),
            modifier = Modifier.clickable { import.launch(arrayOf("*/*")) })
    }
}

/// What GTK's server actions do: use the source, read it again, or forget it after asking.
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@Composable
internal fun SourceActions(model: RufinConnection, sourceId: String, name: String, close: () -> Unit) {
    var forgetting by remember { mutableStateOf(false) }
    fun withSource(work: suspend (SourceOwner) -> Unit) = model.runAction {
        model.connectedService().runtime.value!!.getOrThrow().source().use { work(it) }
    }
    SettingsGroup(translate("Server Actions")) {
        if (model.sources?.selectedSourceId != sourceId) SettingsRow(translate("Use This Source"),
            leading = { RufinIcon("rufin-object-select-symbolic", null) },
            modifier = Modifier.clickable { model.selectSource(sourceId); close() })
        SettingsRow(translate("Resync Library"), leading = { RufinIcon("rufin-view-refresh-symbolic", null) },
            modifier = Modifier.clickable { withSource { it.refreshSource(sourceId, false) }; close() })
        SettingsRow(translate("Forget Source"), leading = { RufinIcon("rufin-window-close-symbolic", null) },
            modifier = Modifier.clickable { forgetting = true })
    }
    if (forgetting) AlertDialog(onDismissRequest = { forgetting = false }, title = { Text(translate("Forget Source")) },
        text = { Text(translate("Remove everything Rufin keeps about {name}, including its favorites, ratings and lyrics?").replace("{name}", name)) },
        confirmButton = { TextButton({
            forgetting = false
            // The Local source's document folders give their grants back.
            val folders = model.sources?.takeIf { sources -> sources.sources.any { it.id == sourceId && it.kind == "local" } }
                ?.documentRoots.orEmpty().map { it.uri }
            model.runAction { model.connectedService().forgetSource(sourceId, folders) }
            close()
        }) { Text(translate("Forget Source")) } }, dismissButton = { TextButton({ forgetting = false }) { Text(translate("Cancel")) } })
}

/** Removes a connection that is not a music source, here and on the paired devices, once asked; the edit view
 *  closes once it is gone. */
@Composable
internal fun RemoveConnection(model: RufinConnection, sourceId: String, name: String, close: () -> Unit) {
    var removing by remember { mutableStateOf(false) }
    SettingsGroup {
        SettingsRow(translate("Remove"), titleColor = MaterialTheme.colorScheme.error, modifier = Modifier.clickable { removing = true })
    }
    if (removing) AlertDialog(onDismissRequest = { removing = false }, title = { Text(translate("Remove Connection")) },
        text = { Text(translate("Rufin forgets {name} here and on your paired devices. Files on it stay where they are, and a sync folder on it turns off.").replace("{name}", name)) },
        confirmButton = { TextButton({
            removing = false
            model.runAction {
                withContext(Dispatchers.IO) {
                    model.connectedService().runtime.value!!.getOrThrow().source().use { it.removeFileIntegration(sourceId) }
                }
                close()
            }
        }) { Text(translate("Remove")) } }, dismissButton = { TextButton({ removing = false }) { Text(translate("Cancel")) } })
}
