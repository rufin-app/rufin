package app.rufin.rufin.controller

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerIconButton
import app.rufin.rufin.settings.SettingsPage
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import kotlinx.coroutines.delay

@Composable
internal fun ControllerPage(model: RufinConnection, embedded: Boolean = false) {
    val connection = remember(model) { ControllerConnection(model) }
    LaunchedEffect(connection) { connection.observe() }
    val state = connection.state
    val context = LocalContext.current
    var changePort by rememberSaveable { mutableStateOf(false) }
    var port by rememberSaveable { mutableStateOf("") }
    var regenerate by rememberSaveable { mutableStateOf(false) }
    var quickConnect by rememberSaveable { mutableStateOf(false) }
    var removing by remember { mutableStateOf<app.rufin.rufin.shared.web.ControllerSession?>(null) }
    fun copy(text: String, label: String) {
        (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager)
            .setPrimaryClip(ClipData.newPlainText(translate("Controller"), text))
        model.showFeedback(translate(label))
    }
    SettingsPage(embedded = embedded) {
        SettingsGroup {
        SettingsRow(translate("Enable Controller"),
            trailing = { Switch(state?.settings?.enabled == true, connection::enable, enabled = state != null) })
        SettingsRow(translate("Allow remote connections"),
            trailing = { Switch(state?.settings?.remote == true, connection::remote, enabled = state != null) })
        SettingsRow(translate("Port"), summary = state?.settings?.port?.toString().orEmpty(),
            trailing = { TextButton({ port = state?.settings?.port?.toString().orEmpty(); changePort = true }, enabled = state != null) { Text(translate("Change")) } })
        SettingsRow(translate("Access token"), trailing = {
            Row {
                PlayerIconButton("rufin-view-refresh-symbolic", "Regenerate access token", { regenerate = true }, enabled = state != null)
                app.rufin.rufin.ui.CopyIconButton("Copy access token", enabled = state != null, clipboardLabel = translate("Controller")) { copy ->
                    connection.copyToken { copy(it); model.showFeedback(translate("Copy access token")) }
                }
            }
        })
        }
        SettingsGroup(translate("Controller status")) {
        if (state == null) Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        else {
            (state.error ?: connection.addressError)?.let { app.rufin.rufin.ui.ErrorNotice(it) }
            Text(state.address?.let { "http://$it/" } ?: if (state.settings.enabled) translate("Starting...") else translate("Disabled"),
                Modifier.padding(8.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            connection.links.forEach { link ->
                var copied by remember(link) { mutableIntStateOf(0) }
                LaunchedEffect(copied) { if (copied > 0) { delay(1500); copied = 0 } }
                SettingsRow(link.substringBefore('#'), trailing = {
                    Row {
                        PlayerIconButton("rufin-external-link-symbolic", "Open Controller", {
                            connection.action("Open Controller") { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link))) }
                        })
                        PlayerIconButton(if (copied > 0) "rufin-object-select-symbolic" else "rufin-edit-copy-symbolic", "Copy link", {
                            connection.action { copy(link, "Copy link"); copied++ }
                        })
                    }
                })
            }
        }
        }
        if (state?.settings?.enabled == true) SettingsGroup(translate("Signed-in devices")) {
            SettingsRow(translate("Quick Connect"), trailing = { TextButton({ quickConnect = true }) { Text(translate("Approve")) } })
            state.sessions.forEach { session ->
                SettingsRow(session.name, summary = session.summary, trailing = {
                    PlayerIconButton("rufin-user-trash-symbolic", "Remove device", { removing = session })
                })
            }
        }
    }
    if (quickConnect) QuickConnectDialog(connection) { quickConnect = false }
    removing?.let { session ->
        AlertDialog(onDismissRequest = { removing = null }, title = { Text(translate("Remove device?")) },
            text = { Text(translate("{name} will need to sign in again.").replace("{name}", session.name)) },
            confirmButton = { TextButton({ removing = null; connection.removeSession(session.id) }) { Text(translate("Remove device")) } },
            dismissButton = { TextButton({ removing = null }) { Text(translate("Cancel")) } })
    }
    if (changePort) AlertDialog(onDismissRequest = { changePort = false }, title = { Text(translate("Port")) },
        text = { OutlinedTextField(port, { port = it }, singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number)) },
        confirmButton = { TextButton({ port.toUShortOrNull()?.let(connection::port); changePort = false }, enabled = port.toUShortOrNull() != null) { Text(translate("Save")) } },
        dismissButton = { TextButton({ changePort = false }) { Text(translate("Cancel")) } })
    if (regenerate) AlertDialog(onDismissRequest = { regenerate = false }, title = { Text(translate("Regenerate access token?")) },
        text = { Text(translate("You will need to reconnect through the clients you use with the new API key.")) },
        confirmButton = { TextButton({ regenerate = false; connection.regenerateToken() }) { Text(translate("Regenerate access token")) } },
        dismissButton = { TextButton({ regenerate = false }) { Text(translate("Cancel")) } })
}
