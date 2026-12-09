package app.rufin.rufin.sources

import app.rufin.rufin.shared.rufin_core.*

import android.net.Uri
import android.provider.DocumentsContract
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.*
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.ui.RufinIcon

/** GTK's Local page: the library's folders, each with where it is, the row that adds one, and the folders
 *  left out of them. A folder that cannot be read says so, and is found again with the folder picker. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@Composable
internal fun LocalFolders(model: RufinConnection, setup: SourceSetupConnection, chooseFolder: (Uri?) -> Unit, added: () -> Unit) {
    val sources = model.sources
    val folders = sources?.localFolders.orEmpty()
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    var removing by remember { mutableStateOf<LocalFolder?>(null) }
    var locating by remember { mutableStateOf<String?>(null) }
    val locate = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        val path = locating
        locating = null
        if (uri != null && path != null) model.runAction { model.locateFolder(path, uri) }
    }
    val exclude = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) model.runAction { model.connectedService().runtime.value!!.getOrThrow().excludeDocumentFolder(uri.toString()) }
    }
    // A document folder's tree opens the picker in it; the media collection has none.
    fun inside(folder: LocalFolder) = Uri.parse(folder.path).takeIf(DocumentsContract::isTreeUri)
        ?.let { DocumentsContract.buildDocumentUriUsingTree(it, DocumentsContract.getTreeDocumentId(it)) }
    SettingsGroup(translate("Local files and folders")) {
        folders.forEach { folder -> key(folder.path) {
            SettingsRow(folder.name, summary = if (folder.unavailable) "${folder.location} · ${translate("Unavailable")}" else folder.location,
                leading = { RufinIcon("rufin-folder-music-symbolic", null) },
                trailing = { Row(verticalAlignment = Alignment.CenterVertically) {
                    if (folder.unavailable && picker) TextButton({ locating = folder.path; locate.launch(inside(folder)) },
                        enabled = !setup.working) { Text(translate("Locate Folder")) }
                    IconButton({ removing = folder }, enabled = !setup.working) {
                        RufinIcon("rufin-window-close-symbolic", translate("Remove"), Modifier.size(20.dp))
                    }
                } })
        } }
        DeviceMusicRow(setup, chooseFolder, added)
    }
    val excluded = sources?.localExcludedFolders.orEmpty()
    if (folders.isNotEmpty() && (picker || excluded.isNotEmpty())) SettingsGroup(translate("Excluded folders")) {
        excluded.forEach { path -> key(path) {
            SettingsRow(excludedFolderTitle(folders, path), trailing = {
                IconButton({ model.runAction {
                    model.connectedService().runtime.value!!.getOrThrow().setLocalExcludedFolders(excluded - path)
                } }, enabled = !setup.working) { RufinIcon("rufin-window-close-symbolic", translate("Remove"), Modifier.size(20.dp)) }
            })
        } }
        if (picker) SettingsRow(translate("Choose folder"), leading = { RufinIcon("rufin-list-add-symbolic", null) },
            trailing = { FilledTonalButton({ exclude.launch(folders.firstNotNullOfOrNull(::inside)) }, enabled = !setup.working) {
                Text(translate("Add"))
            } })
    }
    removing?.let { folder ->
        AlertDialog(onDismissRequest = { removing = null }, title = { Text(translate("Remove")) }, text = { Text(folder.location) },
            confirmButton = { TextButton({
                removing = null
                model.runAction { model.connectedService().removeFolder(folder.path) }
            }) { Text(translate("Remove")) } },
            dismissButton = { TextButton({ removing = null }) { Text(translate("Cancel")) } })
    }
}
