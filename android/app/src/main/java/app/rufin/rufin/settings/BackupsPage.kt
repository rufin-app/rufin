package app.rufin.rufin.settings

import app.rufin.rufin.shared.rufin_core.BackupContents
import app.rufin.rufin.shared.rufin_core.BackupManifest
import app.rufin.rufin.shared.rufin_core.BackupPreview
import app.rufin.rufin.shared.rufin_core.BackupOwner

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.*
import app.rufin.rufin.sources.hasDocumentPicker
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun BackupsPage(model: RufinConnection, preferences: PreferencesConnection) {
    val scope = rememberCoroutineScope()
    val context = androidx.compose.ui.platform.LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    var password by remember { mutableStateOf<String?>(null) }
    var importing by remember { mutableStateOf<Boolean?>(null) }
    var contents by remember { mutableStateOf(defaultBackupContents()) }
    var busy by remember { mutableStateOf(false) }
    var staged by remember { mutableStateOf<BackupPreview?>(null) }
    var summary by remember { mutableStateOf<BackupManifest?>(null) }
    var scheduleError by remember { mutableStateOf<String?>(null) }
    DisposableEffect(Unit) { onDispose { staged?.destroy() } }
    LaunchedEffect(model.ready) {
        if (model.ready) model.connectedService().runtime.value!!.getOrThrow().backups().use { scheduleError = it.scheduleError() }
    }
    /** Runs `action` with `title` working in the toast, which says how it went after. */
    fun run(title: String, action: suspend (BackupOwner) -> String?) { scope.launch {
        busy = true
        try {
            model.working("backup", translate(title)) {
                model.connectedService().runtime.value!!.getOrThrow().backups().use { action(it) }
            }?.let { model.showFeedback(it) }
        }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { model.showFeedback(error) }
        finally { busy = false }
    } }
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        if (uri != null) run("Export Backup") {
            val selected = preferences.applicationSettings?.backup?.contents ?: defaultBackupContents()
            it.exportDocument(uri.toString(), password, selected)
            password = null
            translate("Backup exported")
        }
    }
    val import = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) run("Import Backup") { owner ->
            val preview = owner.stageDocument(uri.toString(), password, contents)
            password = null
            staged?.destroy()
            staged = preview
            summary = preview.manifest()
            null
        }
    }
    SettingsPage {
        // A backup is imported from a document and exported to one.
        if (picker) SettingsGroup {
            SettingsRow(translate("Import Backup"), modifier = Modifier.alpha(if (busy) .38f else 1f)
                .clickable(enabled = !busy) { contents = defaultBackupContents(); importing = true })
            SettingsRow(translate("Export Backup"), modifier = Modifier.alpha(if (busy) .38f else 1f)
                .clickable(enabled = !busy) { importing = false })
        }
        AutomaticBackupSettings(model, preferences, scheduleError)
    }
    importing?.let { importBackup ->
        BackupPasswordDialog(importBackup, contents, { contents = it }, dismiss = { importing = null }) { passphrase ->
            password = passphrase
            importing = null
            if (importBackup) import.launch(arrayOf("application/octet-stream", "application/zip", "*/*"))
            else export.launch("rufin.rufin-backup")
        }
    }
    summary?.let { preview ->
        fun dismiss() { summary = null; staged?.destroy(); staged = null }
        AlertDialog(onDismissRequest = { if (!busy) dismiss() }, title = { Text(translate("Restore User State")) },
            text = { Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(translate("Replace the selected contents with this backup? Local folder permissions may need to be selected again."))
                Text(translate("Playlists") + ": " + preview.playlistCount)
                staged?.removedSources()?.forEach { Text(it) }
            } },
            confirmButton = { TextButton({ staged?.let { backup -> run("Restore User State") { owner ->
                val report = owner.restore(backup)
                dismiss()
                translate("Backup restored") + report.warnings.takeIf { it.isNotEmpty() }?.joinToString("\n", prefix = "\n").orEmpty()
            } } }, enabled = !busy) { Text(translate("Restore")) } },
            dismissButton = { TextButton({ dismiss() }, enabled = !busy) { Text(translate("Cancel")) } })
    }
}

@Composable
internal fun BackupPasswordDialog(importing: Boolean, contents: BackupContents = defaultBackupContents(),
    changeContents: (BackupContents) -> Unit = {},
    /** Whether an export may go without a password. */
    unencrypted: Boolean = true, dismiss: () -> Unit, continueAction: (String?) -> Unit) {
    val password = remember { TextFieldState() }
    var plain by remember { mutableStateOf(false) }
    AlertDialog(onDismissRequest = dismiss, title = { Text(translate("Backup Password")) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedSecureTextField(password, Modifier.fillMaxWidth(), enabled = importing || !plain,
                label = { Text(translate("Password")) }, colors = settingsTextFieldColors())
            if (importing) {
                Text(translate("Leave empty for an unencrypted archive."), style = MaterialTheme.typography.bodySmall)
                BackupContentsControls(contents, changeContents)
            } else if (unencrypted) SettingsSwitch(translate("Do not encrypt"), plain) { plain = it }
        }
    }, confirmButton = { TextButton({ continueAction(password.text.toString().takeIf { it.isNotEmpty() && (importing || !plain) }) },
        enabled = importing || plain || password.text.isNotEmpty()) { Text(translate("Continue")) } },
        dismissButton = { TextButton(dismiss) { Text(translate("Cancel")) } })
}

@Composable
internal fun BackupContentsControls(contents: BackupContents, change: (BackupContents) -> Unit) {
    SettingsGroup(translate("Contents")) {
        SettingsSwitch(translate("Settings and sources"), contents.settings) { change(contents.copy(settings = it)) }
        SettingsSwitch(translate("Saved logins"), contents.savedLogins) { change(contents.copy(savedLogins = it)) }
        SettingsSwitch(translate("Playlists"), contents.playlists) { change(contents.copy(playlists = it)) }
        SettingsSwitch(translate("Favorites and ratings"), contents.favorites) { change(contents.copy(favorites = it)) }
        SettingsSwitch(translate("Local imports and access"), contents.localImports) { change(contents.copy(localImports = it)) }
        SettingsSwitch(translate("Activity"), contents.activity) { change(contents.copy(activity = it)) }
        SettingsSwitch(translate("Queue"), contents.queue) { change(contents.copy(queue = it)) }
    }
}

internal fun defaultBackupContents() = BackupContents(true, true, true, true, true, true, true)
