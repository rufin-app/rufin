package app.rufin.rufin.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.addedRendererTexts
import app.rufin.rufin.core.isLocalRendererName
import app.rufin.rufin.core.lookingForRenderer
import app.rufin.rufin.core.playbackOutputKind
import app.rufin.rufin.shared.playback.PlaybackOutput
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.shared.playback.AddedRenderer
import app.rufin.rufin.ui.RufinIcon
import kotlinx.coroutines.launch

/** Renderers by address, under Casting network: UPnP renderers and Cast devices Rufin reaches directly, each as this device last
 *  reached it. Tapping one edits it, the trash removes it, and Add renderer ends the group. */
@Composable
internal fun RenderersGroup(player: PlayerConnection, preferences: PreferencesConnection) {
    val texts = remember { addedRendererTexts() }
    val entries = preferences.castRenderers
    var known by remember { mutableStateOf<List<AddedRenderer>>(emptyList()) }
    var editing by remember { mutableStateOf<String?>(null) }
    var adding by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(entries) {
        known = player.addedRenderers()
        for (entry in entries) {
            player.checkRenderer(entry)
            known = player.addedRenderers()
        }
    }
    SettingsGroup(texts.groupTitle, texts.groupDescription) {
        for (entry in entries) {
            val status = known.find { it.entry == entry }
            val summary = when {
                status?.output != null -> "$entry · ${playbackOutputKind(PlaybackOutput.Remote(status.output!!)).orEmpty()}"
                status?.error != null -> texts.unreachable
                else -> texts.checking
            }
            SettingsRow(status?.output?.name ?: entry, Modifier.clickable { editing = entry }, summary = summary,
                trailing = {
                    IconButton({ scope.launch { player.saveRenderers(entries - entry) } }) {
                        RufinIcon("rufin-user-trash-symbolic", translate("Remove"))
                    }
                })
        }
        SettingsRow(texts.add, Modifier.clickable { adding = true }, leading = { RufinIcon("rufin-list-add-symbolic", null) },
            titleColor = MaterialTheme.colorScheme.primary)
    }
    if (adding || editing != null) RendererDialog(player, entries, editing) { adding = false; editing = null }
}

/** Add renderer, or Edit renderer for `editing`: the address, asked before the dialog closes, with what the renderer
 *  answered under it. */
@Composable
internal fun RendererDialog(player: PlayerConnection, entries: List<String>, editing: String?, close: () -> Unit) {
    val texts = remember { addedRendererTexts() }
    val scope = rememberCoroutineScope()
    var text by remember { mutableStateOf(editing.orEmpty()) }
    var note by remember { mutableStateOf<String?>(null) }
    var failed by remember { mutableStateOf(false) }
    var asking by remember { mutableStateOf(false) }
    val entry = text.trim()
    fun confirm() {
        if (entry.isEmpty() || asking) return
        asking = true
        failed = false
        note = lookingForRenderer(entry)
        val next = if (editing == null) (entries + entry).distinct() else entries.map { if (it == editing) entry else it }
        scope.launch {
            player.saveRenderers(next)
            val checked = player.checkRenderer(entry)
            asking = false
            val error = checked?.error
            if (error == null) close() else { note = error; failed = true }
        }
    }
    AlertDialog(onDismissRequest = close, title = { Text(if (editing == null) texts.addTitle else texts.editTitle) }, text = {
        Column {
            Text(texts.prompt, Modifier.padding(bottom = 12.dp))
            OutlinedTextField(text, { text = it; failed = false; note = null }, Modifier.fillMaxWidth(), singleLine = true,
                label = { Text(texts.address) }, colors = settingsTextFieldColors(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { confirm() }))
            // A .local name reaches only the renderer's own network: the dialog says so as it is typed.
            val shown = note ?: texts.localNameWarning.takeIf { isLocalRendererName(entry) }
            shown?.let {
                Text(it, Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodySmall,
                    color = if (failed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }, confirmButton = {
        TextButton(::confirm, enabled = entry.isNotEmpty() && !asking) { Text(if (editing == null) texts.add else texts.save) }
    }, dismissButton = { TextButton(close) { Text(translate("Cancel")) } })
}
