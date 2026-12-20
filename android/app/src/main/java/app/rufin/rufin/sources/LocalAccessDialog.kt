package app.rufin.rufin.sources

import app.rufin.rufin.shared.rufin_core.*

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.*
import app.rufin.rufin.ui.ErrorNotice
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.userMessage
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Whether the mapping dialog has anything to do: a folder to choose, or saved folders to edit or remove.
 *  A device without a document picker (a TV) cannot choose the folders a new mapping needs. */
internal fun offersLocalAccess(model: RufinConnection, context: android.content.Context, sourceId: String): Boolean =
    context.hasDocumentPicker() || model.sources?.localAccess?.any { it.sourceId == sourceId && it.pairs.isNotEmpty() } == true

/** A local folder as the dialog names it: the tree's last path segment, then the folder inside it. */
private fun LocalFolderPair.title(): String {
    val tree = Uri.decode(Uri.parse(localFolder).lastPathSegment ?: localFolder)
    return if (subfolder.isEmpty()) tree else "$tree/$subfolder"
}

private fun serverFolderTitle(path: String): String =
    path.ifEmpty { translate("Paths as the server reports them") }

/**
 * The source's folder pairs: each says which server folder's files are under which local folder.
 * [samplePath] is the track that asked for local access, which the folders must hold to be saved.
 */
@Composable
internal fun LocalAccessDialog(model: RufinConnection, sourceId: String, samplePath: String? = null,
    onDismiss: () -> Unit, onSaved: () -> Unit) {
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    val scope = rememberCoroutineScope()
    var bridge by remember { mutableStateOf<SourceOwner?>(null) }
    var saved by remember { mutableStateOf(emptyList<LocalFolderPair>()) }
    var draft by remember { mutableStateOf(emptyList<LocalFolderPair>()) }
    // The status answers the draft it was asked for, so a row only reads the answer for its own folder.
    var status by remember { mutableStateOf<Pair<List<LocalFolderPair>, LocalAccessStatus>?>(null) }
    var working by remember { mutableStateOf(true) }
    var saving by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<String?>(null) }
    var saveFailed by remember { mutableStateOf(false) }
    // The row whose folder the picker is choosing again; none adds a folder.
    var choosing by remember { mutableStateOf<Int?>(null) }
    LaunchedEffect(model, sourceId) {
        try {
            val runtime = model.connectedService().runtime.value?.getOrThrow()
                ?: error("Service is not connected")
            val setup = runtime.source()
            bridge = setup
            saved = setup.listSources().localAccess.find { it.sourceId == sourceId }?.pairs.orEmpty()
            draft = saved
        } catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { failure = error.userMessage() }
        finally { working = false }
    }
    DisposableEffect(Unit) { onDispose { bridge?.destroy() } }
    // A newer draft cancels the question about the older one, so its answer never lands.
    LaunchedEffect(bridge, draft) {
        val setup = bridge ?: return@LaunchedEffect
        val asked = draft
        delay(300)
        status = try { asked to setup.localAccessStatus(sourceId, asked) }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Exception) { null }
    }
    fun change(pairs: List<LocalFolderPair>) {
        draft = pairs
        failure = null
        saveFailed = false
    }
    val chooseFolder = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        val row = choosing
        choosing = null
        if (uri == null) return@rememberLauncherForActivityResult
        try {
            context.contentResolver.takePersistableUriPermission(uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        } catch (error: Exception) { failure = error.userMessage(); return@rememberLauncherForActivityResult }
        val folder = uri.toString()
        if (row != null) {
            change(draft.mapIndexed { index, pair -> if (index == row) pair.copy(localFolder = folder, subfolder = "") else pair })
            return@rememberLauncherForActivityResult
        }
        val setup = bridge ?: return@rememberLauncherForActivityResult
        scope.launch {
            working = true
            try {
                val guess = setup.guessServerFolder(sourceId, folder, draft, samplePath)
                change(draft + LocalFolderPair(guess.orEmpty(), folder, ""))
            } catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { failure = error.userMessage() }
            finally { working = false }
        }
    }
    val changed = draft != saved
    AlertDialog(onDismissRequest = { if (!working) onDismiss() },
        title = { Text(translate("Local File Mapping")) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(translate("Use local files for playback, lyrics, and supported metadata editing"),
                    style = MaterialTheme.typography.bodyMedium)
                if (working) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (samplePath != null) OutlinedTextField(samplePath, {}, Modifier.fillMaxWidth(), readOnly = true,
                    label = { Text(translate("Server Sample")) })
                val answer = status
                draft.forEachIndexed { index, pair ->
                    val asked = answer?.first?.getOrNull(index)
                    val pairStatus = answer?.second?.pairs?.getOrNull(index)
                        ?.takeIf { asked?.localFolder == pair.localFolder && asked.subfolder == pair.subfolder }
                    if (index > 0) HorizontalDivider()
                    FolderPairRow(pair, pairStatus, answer?.second?.serverFolders.orEmpty(), picker, !working,
                        changeServerFolder = { folder ->
                            change(draft.mapIndexed { at, old -> if (at == index) old.copy(serverFolder = folder) else old })
                        },
                        choose = { choosing = index; chooseFolder.launch(Uri.parse(pair.localFolder)) },
                        remove = { change(draft.filterIndexed { at, _ -> at != index }) })
                }
                if (picker) OutlinedButton({ choosing = null; chooseFolder.launch(null) }, enabled = !working && bridge != null) {
                    Text(translate("Add Folder"))
                }
                val line = when {
                    failure != null -> null
                    draft.isEmpty() && saved.isEmpty() -> null
                    changed -> translate("Reload to apply changes")
                    answer == null || answer.first != draft -> null
                    else -> localAccessSavedText(answer.second)
                }
                failure?.let { ErrorNotice(it) }
                line?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        },
        confirmButton = { if (changed || saving || saveFailed) TextButton({
            val setup = bridge ?: return@TextButton
            val pairs = draft
            scope.launch {
                working = true
                saving = true
                failure = null
                saveFailed = false
                try {
                    setup.saveLocalAccess(sourceId, pairs, samplePath)
                    saved = pairs
                    onSaved()
                } catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { failure = error.userMessage(); saveFailed = true }
                finally { working = false; saving = false }
            }
        }, enabled = !working && bridge != null) { Text(translate("Reload")) } },
        dismissButton = { TextButton(onDismiss, enabled = !working) { Text(translate("Cancel")) } })
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FolderPairRow(pair: LocalFolderPair, status: LocalFolderPairStatus?, suggestions: List<ServerFolder>,
    picker: Boolean, enabled: Boolean, changeServerFolder: (String) -> Unit, choose: () -> Unit, remove: () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(pair.title(), style = MaterialTheme.typography.titleSmall)
                val subtitle = when {
                    status == null -> null
                    !status.reachable -> translate("Folder not found")
                    else -> serverFolderTitle(pair.serverFolder) + " · " + trackCountText(status.trackCount)
                }
                subtitle?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
            if (picker) TextButton(choose, enabled = enabled) { Text(translate("Choose")) }
            IconButton(remove, enabled = enabled) { RufinIcon("rufin-list-remove-symbolic", translate("Remove Folder")) }
        }
        var expanded by remember { mutableStateOf(false) }
        ExposedDropdownMenuBox(expanded, { expanded = it && enabled && suggestions.isNotEmpty() }) {
            OutlinedTextField(pair.serverFolder, changeServerFolder,
                Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryEditable).fillMaxWidth(),
                enabled = enabled, singleLine = true, label = { Text(translate("Server Folder")) },
                trailingIcon = if (suggestions.isEmpty()) null else { {
                    RufinIcon("rufin-pan-down-symbolic", null,
                        Modifier.size(16.dp).menuAnchor(ExposedDropdownMenuAnchorType.SecondaryEditable, enabled))
                } })
            ExposedDropdownMenu(expanded && suggestions.isNotEmpty(), { expanded = false }) {
                suggestions.forEach { folder ->
                    DropdownMenuItem(text = { Text(serverFolderTitle(folder.path), maxLines = 1) },
                        trailingIcon = { Text(folder.trackCount.toString(), style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant) },
                        onClick = { changeServerFolder(folder.path); expanded = false })
                }
            }
        }
        val sample = status?.sampleSourcePath
        if (sample == null) {
            if (status != null) Text(translate("No server path is under this folder"), style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
        } else {
            SampleLine(translate("Server Sample"), sample)
            // A path the pair cannot place under its folder (an absolute one under a document tree) has no local line.
            status.sampleLocalPath?.let { SampleLine(translate("Mapped Local Path"), it) }
        }
    }
}

@Composable
private fun SampleLine(label: String, value: String) {
    Column {
        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, style = MaterialTheme.typography.bodySmall)
    }
}
