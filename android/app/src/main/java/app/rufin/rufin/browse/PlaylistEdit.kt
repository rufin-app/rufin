package app.rufin.rufin.browse

import app.rufin.rufin.ui.ChoiceChip

import android.app.Activity
import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.animation.Crossfade
import androidx.compose.animation.togetherWith
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import app.rufin.rufin.ui.PAGE_CHANGE_MILLIS
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.lifecycle.viewModelScope
import app.rufin.rufin.core.trackCountText
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.shared.library.MemberSelection
import app.rufin.rufin.shared.library.PlaylistEntryKey
import app.rufin.rufin.shared.library.PlaylistMove
import app.rufin.rufin.shared.library.QueueRow
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.AndroidLibrary
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.settings.settingsTextFieldColors
import app.rufin.rufin.shared.library.PlaylistPathMode
import app.rufin.rufin.shared.rufin_core.PlaylistArtworkEditing
import app.rufin.rufin.shared.rufin_core.PlaylistFileSettings
import app.rufin.rufin.shared.rufin_core.SourceSummary
import app.rufin.rufin.shared.rufin_core.queuedPlaylistEntry
import app.rufin.rufin.shared.rufin_core.updatePlaylist
import app.rufin.rufin.shared.rufin_core.playlistFeedback
import app.rufin.rufin.shared.rufin_core.selectionPreview
import app.rufin.rufin.shared.sources.ArtworkChange
import app.rufin.rufin.shared.sources.ImageBytes
import app.rufin.rufin.sources.hasDocumentPicker
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.Cover
import app.rufin.rufin.ui.ErrorNotice
import app.rufin.rufin.ui.PlayerArtwork
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.ui.decodePlayerArtwork
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.ui.userMessage
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream

/** A playlist page in edit mode: its name, picture, Public and linked file's options, and its tracks in playlist
 *  order, picked, moved and removed in the playlist's draft; Save saves them all and Cancel drops them. */
internal class PlaylistEdit(
    private val model: RufinConnection,
    val library: AndroidLibrary,
    val playlist: Long,
    initialName: String,
    private val options: BrowseOptions,
    /** Whether the page reads its rows again in playlist order, which it did not list them in. */
    val reorders: Boolean,
) {
    val name = TextFieldState(initialName)
    /** The name as saved, which the header shows once edit mode is left. */
    var savedName = initialName
        private set
    var files by mutableStateOf<PlaylistFileSettings?>(null)
    val picture = PictureEdit()
    var public by mutableStateOf<Boolean?>(null)
    private var savedPublic: Boolean? = null
    var autoRefresh by mutableStateOf(true)
    var autoSave by mutableStateOf<Boolean?>(null)
    var pathMode by mutableStateOf(PlaylistPathMode.AUTOMATIC)
    var fileName by mutableStateOf("")
    var busy by mutableStateOf(false)
    /** Whether the file's options and Public have been read, until when the header keeps their row's place. */
    var loaded by mutableStateOf(false)
        private set
    /** The last failure, which lets go of a carried track; the toast says what it was. */
    var failure by mutableStateOf<Throwable?>(null)
        private set
    var conflict by mutableStateOf(false)
    /** The tracks, every one in playlist order, as the page lists them; picks are entries, which keep them as the tracks move. */
    var tracks by mutableStateOf<List<BrowseItem>>(emptyList())
    var picked by mutableStateOf(emptySet<PlaylistEntryKey>())
    /** Move to… shows the places the picked tracks can go. */
    var placing by mutableStateOf(false)
    var more by mutableStateOf(false)
    var fileSheet by mutableStateOf(false)
    /** Cancel asks before it drops what changed. */
    var discarding by mutableStateOf(false)
    /** Where the name's field is on screen, which a press elsewhere lets go of. */
    var nameBounds: androidx.compose.ui.geometry.Rect? = null

    init {
        library.openPlaylistDraft(playlist)
        action { load() }
    }

    private suspend fun load() {
        files = library.playlistFileSettings(playlist)
        picture.editing = library.playlistArtworkEditing(playlist)
        savedPublic = if (files?.canLink == true) null else library.playlistPublic(playlist)
        public = savedPublic
        files?.link?.let { link ->
            autoRefresh = link.autoRefresh
            autoSave = link.autoSave
            pathMode = link.pathMode
        }
        showFileName()
        loaded = true
    }

    private fun showFileName() {
        files?.link?.let { link ->
            fileName = if (link.path.startsWith("content:")) files?.displayPath.orEmpty()
                else link.path.substringAfterLast('/').substringAfterLast('\\')
        }
    }

    fun action(work: suspend () -> Unit) {
        model.viewModelScope.launch {
            busy = true
            failure = null
            try { work() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { fail(error) { action(work) } }
            finally { busy = false }
        }
    }

    /** A changed file asks what to keep; anything else is a toast, with `retry` when there is one. */
    fun fail(error: Exception, retry: (() -> Unit)? = null) {
        failure = error
        conflict = library.playlistFileIsConflict(error.userMessage())
        if (!conflict) model.showFeedback(error.userMessage(), action = retry?.let { RufinConnection.FeedbackAction(translate("Retry"), it) })
    }

    /** Saves the tracks' draft, then the name, picture, Public and the file's options. */
    suspend fun save() {
        val source = model.sourceOwner ?: error(translate("The connection no longer exists"))
        library.savePlaylistDraft(playlist)
        if (files?.link != null) library.updatePlaylistFileOptions(playlist, autoRefresh, autoSave, pathMode)
        updatePlaylist(source, playlist, name.text.toString().trim().takeIf { it != savedName }, public?.takeIf { it != savedPublic }, picture.change)
        picture.clear()
        savedName = name.text.toString().trim()
        name.setTextAndPlaceCursorAtEnd(savedName)
    }

    /** Reads the saved playlist again, after a save or a file's action, with a new draft of its tracks. */
    suspend fun refresh() {
        library.closePlaylistDraft(playlist)
        library.openPlaylistDraft(playlist)
        picture.clear()
        name.setTextAndPlaceCursorAtEnd(library.playlistName(playlist))
        savedName = name.text.toString()
        load()
    }

    fun renameFile() = action {
        library.renamePlaylistFile(playlist, fileName.trim())
        files = library.playlistFileSettings(playlist)
        showFileName()
    }

    fun regenerate() = action { library.regeneratePlaylistArtwork(playlist)?.let { picture.set(it) } }

    suspend fun fileAction(action: String, force: Boolean = false) {
        when (action) {
            "save" -> library.savePlaylistFile(playlist, force)
            "reload" -> library.reloadPlaylistFile(playlist, force)
            "unlink" -> library.unlinkPlaylistFile(playlist)
            "delete" -> library.deletePlaylistFile(playlist)
        }
        if (action != "delete") refresh()
    }

    /** The entries `keys` names as rows of the page the tracks were read from, as they are now. */
    fun selectionOf(keys: Set<PlaylistEntryKey>): MemberSelection? {
        val shown = tracks
        val rows = shown.indices.filterTo(mutableSetOf()) { shown[it].entry in keys }.mapTo(mutableSetOf()) { it.toULong() }
        return shown.firstOrNull()?.view?.rowsSelection(Picked(rows = rows).ranges(shown.size))
    }

    fun move(keys: Set<PlaylistEntryKey>, to: PlaylistMove, then: (Boolean) -> Unit = {}) = action {
        then(selectionOf(keys)?.use { library.moveInPlaylistDraft(playlist, it, to) } == true)
    }

    /** Takes the picked tracks out of the draft; Save removes them from the playlist. */
    fun removePicked() {
        val keys = picked
        action {
            selectionOf(keys)?.use { library.removeFromPlaylistDraft(playlist, it) }
            picked = picked - keys
        }
    }

    fun toggle(key: PlaylistEntryKey) { picked = if (key in picked) picked - key else picked + key }

    /** Shows the saved name in the header at once, before the page reads it again. */
    var renamed: (String) -> Unit = {}

    /** Save: saves what changed and leaves edit mode. */
    fun done() = action { save(); renamed(savedName); leave() }

    /** Whether leaving now would drop anything: the header's fields or the draft. */
    private fun changed() = name.text.toString().trim() != savedName || public != savedPublic || picture.change != null ||
        library.playlistDraftChanged(playlist)

    /** Cancel: leaves edit mode, asking first when that drops changes. */
    fun cancel() { if (changed()) discarding = true else leave() }

    /** Leaves edit mode, dropping what Save did not save. */
    fun leave() {
        discarding = false
        library.closePlaylistDraft(playlist)
        picture.clear()
        if (options.edit === this) options.edit = null
    }
}

/** Removes `selection` from `playlist`, named `name`, and offers Undo in the app's feedback. */
internal suspend fun removeFromPlaylist(model: RufinConnection, library: AndroidLibrary, playlist: Long, name: String,
    selection: MemberSelection) {
    val preview = selectionPreview(model.sourceOwner ?: return, selection)
    val removed = library.removePlaylistEntries(playlist, selection)
    val count = removed.count()
    if (count == 0UL) return
    model.showOperation(playlistFeedback(preview, count, name, true),
        action = RufinConnection.FeedbackAction(translate("Undo")) {
            model.runAction { library.restorePlaylistEntries(playlist, removed) }
        })
}

/** Remove from ‹name›, translated, and its action: the entry `row` plays of the writable playlist its play
 *  started in. */
internal fun queuedPlaylistRemoval(model: RufinConnection, row: QueueRow): Pair<String, () -> Unit>? {
    val queued = queuedPlaylistEntry(model.sourceOwner ?: return null, row) ?: return null
    return translate("Remove from {playlist}").replace("{playlist}", queued.name) to { model.runAction {
        val library = model.browse.library ?: return@runAction
        MemberSelection.fromEntries(listOf(queued.entry)).use { removeFromPlaylist(model, library, queued.playlist, queued.name, it) }
    } }
}

/** A picture as its editor changes it, a playlist's or a radio station's: the image chosen for it, or
 *  its removal, until it is saved. */
internal class PictureEdit {
    /** The picture chosen before, and the one there is without it. */
    var editing by mutableStateOf<PlaylistArtworkEditing?>(null)
    var preview by mutableStateOf<PlayerArtwork?>(null)
        private set
    var removed by mutableStateOf(false)
        private set
    private var image: ImageBytes? = null
    val hasImage get() = image != null || !removed && editing?.binding != null
    /** What saving passes on: the image chosen, the removal of the one there was, or nothing. */
    val change get() = if (removed) ArtworkChange.Remove else image?.let { ArtworkChange.Replace(it) }
    /** The stored picture saving would leave when none is chosen: the one picked before, or the one there is without it. */
    val shown get() = editing?.let { if (removed || it.binding == null) it.automaticBinding else it.binding }

    suspend fun set(value: ImageBytes) {
        try {
            val decoded = decodePlayerArtwork(value.bytes(), 1024)
            image?.destroy()
            image = value
            preview = decoded
            removed = false
        } catch (error: Exception) {
            value.destroy()
            throw error
        }
    }

    fun remove() {
        image?.destroy()
        image = null
        preview = null
        removed = true
    }

    /** Forgets the choice, once it is saved or its editor closes. */
    fun clear() {
        image?.destroy()
        image = null
        preview = null
        removed = false
    }
}

/** Opens the image picker. The image picked is read up to Rufin's artwork limit and prepared as every
 *  cover Rufin stores, then is the picture's choice; `act` is the editor's action, which shows its
 *  progress and its failure. */
@Composable
internal fun rememberPictureChooser(library: AndroidLibrary, picture: PictureEdit, act: (suspend () -> Unit) -> Unit): () -> Unit {
    val context = LocalContext.current
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) act {
            val bytes = withContext(Dispatchers.IO) {
                val limit = library.playlistArtworkLimit().toInt()
                context.contentResolver.openInputStream(uri)?.use { input ->
                    val output = ByteArrayOutputStream()
                    val buffer = ByteArray(8192)
                    var remaining = limit + 1
                    while (remaining > 0) {
                        val count = input.read(buffer, 0, minOf(buffer.size, remaining))
                        if (count < 0) break
                        output.write(buffer, 0, count)
                        remaining -= count
                    }
                    output.toByteArray()
                } ?: error(translate("Could not read artwork"))
            }
            picture.set(library.preparePlaylistArtwork(bytes))
        }
    }
    return { launcher.launch(arrayOf("image/*")) }
}

/** A picture's editor: the picture as saving would leave it, drawn by `cover`, then Add image and the
 *  editor's other buttons. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PictureEditor(picture: PictureEdit, enabled: Boolean, onChoose: () -> Unit,
    cover: @Composable (ByteArray?) -> Unit, buttons: @Composable () -> Unit) {
    val editing = picture.editing ?: return
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        if (picture.preview != null) Artwork(Cover(picture.preview), Modifier.size(220.dp))
        else cover(picture.shown)
    }
    if (editing.writable) FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (picker) FilledTonalButton(onChoose, enabled = enabled) { Text(translate("Add image")) }
        buttons()
    }
}

/** What edit mode adds over the page: the tracks it reads from the page's view, the saved name it shows, Back, the pickers, the linked file's sheet
 *  and its dialogs, and More's menu. Returns what opens the image picker. */
@Composable
internal fun PlaylistEditHost(edit: PlaylistEdit, model: RufinConnection, player: PlayerConnection, page: BrowsePage,
    writable: Boolean): () -> Unit {
    val view = page.pageView
    SideEffect { edit.renamed = { name -> page.summary?.let { page.showHeader(it.row.copy(displayTitle = name)) } } }
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    // Without a document picker a playlist links only to a file on the selected remote folder source, the
    // destination chooseLink offers beside the device's own files.
    val linkable = picker || model.sources?.let { sources -> sources.sources.firstOrNull { it.id == sources.selectedSourceId } }?.kind.let { it == "webdav" || it == "smb" }
    var linkChoice by remember { mutableStateOf(false) }
    var linkDestination by remember { mutableStateOf(false) }
    var replaceLink by remember { mutableStateOf(false) }
    var sourceDestination by remember { mutableStateOf<SourceSummary?>(null) }
    var sourcePath by remember { mutableStateOf("playlist.m3u8") }
    var confirmDelete by remember { mutableStateOf(false) }
    BackHandler { if (edit.placing) edit.placing = false else edit.cancel() }

    // The tracks, read again whenever the page reads the playlist again.
    if (writable) LaunchedEffect(edit, view) {
        view ?: return@LaunchedEffect
        try {
            val read = mutableListOf<BrowseItem>()
            while (true) {
                val rows = view.rows(read.size.toULong(), 256u, false).also { it.reading.close() }.rows
                rows.forEach { read += BrowseItem(it, read.size.toULong(), view) }
                if (rows.size < 256) break
            }
            edit.tracks = read
            val kept = read.mapNotNullTo(HashSet()) { it.entry }
            edit.picked = edit.picked.filterTo(mutableSetOf()) { it in kept }
        } catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { edit.fail(error) }
    }

    val chooseImage = rememberPictureChooser(edit.library, edit.picture, edit::action)
    val chooseFile = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val uri = result.data?.data
        if (result.resultCode == Activity.RESULT_OK && uri != null) edit.action {
            val flags = result.data!!.flags
            val read = flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0
            val write = flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION != 0
            when {
                read && write -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                read -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                write -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
            edit.library.linkPlaylistFile(edit.playlist, null, uri.toString(), replaceLink)
            edit.refresh()
        }
    }
    fun chooseDevice(create: Boolean = false) {
        linkDestination = false
        val intent = Intent(if (create) Intent.ACTION_CREATE_DOCUMENT else Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = if (create) "audio/x-mpegurl" else "*/*"
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
            if (create) putExtra(Intent.EXTRA_TITLE, edit.name.text.toString().trim().ifEmpty { "playlist" }.replace('/', '_').replace('\\', '_') + ".m3u8")
        }
        chooseFile.launch(intent)
    }
    fun chooseLink(replace: Boolean) {
        linkChoice = false
        replaceLink = replace
        edit.action {
            edit.save()
            edit.refresh()
            val selected = model.sources?.selectedSourceId
            val editable = selected?.let { id -> withContext(Dispatchers.IO) { model.sourceOwner?.editable(id) } }
            sourceDestination = editable?.takeIf { it.fileSettings != null }?.source
            if (sourceDestination == null && !replace) chooseDevice() else linkDestination = true
        }
    }
    fun actOnFile(action: String) = edit.action {
        edit.save()
        edit.fileAction(action)
        if (action == "delete") { edit.fileSheet = false; edit.leave() }
    }

    if (edit.fileSheet) PlaylistFileSheet(edit, linkable, { linkChoice = true }, ::actOnFile, { confirmDelete = true })
    if (edit.more) SelectionMenuSheet(model, model.browse, player,
        trackCountText(edit.picked.size.toULong()), edit.name.text.toString(), edit.tracks.firstOrNull { it.entry in edit.picked }?.row?.artworkIdentity,
        selection = { edit.selectionOf(edit.picked) }, onDeleted = { edit.picked = emptySet() }) { edit.more = false }
    if (linkChoice) AlertDialog(onDismissRequest = { linkChoice = false }, title = { Text(translate("Link to file...")) },
        confirmButton = { TextButton({ chooseLink(false) }) { Text(translate("Load file contents")) } },
        dismissButton = { Column(horizontalAlignment = Alignment.End) {
            TextButton({ chooseLink(true) }) { Text(translate("Replace file contents")) }
            TextButton({ linkChoice = false }) { Text(translate("Cancel")) }
        } })
    if (linkDestination) AlertDialog(onDismissRequest = { linkDestination = false },
        title = { Text(sourceDestination?.name ?: translate("Link to file...")) },
        text = if (sourceDestination != null) ({ OutlinedTextField(sourcePath, { sourcePath = it }, label = { Text(translate("Filename")) }, singleLine = true) }) else null,
        confirmButton = { TextButton({
            val destination = sourceDestination
            if (destination == null) chooseDevice()
            else {
                linkDestination = false
                edit.action { edit.library.linkPlaylistFile(edit.playlist, destination.id, sourcePath.trim(), replaceLink); edit.refresh() }
            }
        }, enabled = sourceDestination == null || sourcePath.isNotBlank()) { Text(translate("Open")) } },
        dismissButton = { Column(horizontalAlignment = Alignment.End) {
            if (sourceDestination != null && picker) TextButton({ chooseDevice() }) { Text(translate("Device")) }
            if (replaceLink && picker) TextButton({ chooseDevice(true) }) { Text(translate("New file")) }
            TextButton({ linkDestination = false }) { Text(translate("Cancel")) }
        } })
    if (edit.discarding) AlertDialog(onDismissRequest = { edit.discarding = false }, title = { Text(translate("Discard changes?")) },
        text = { Text(translate("The changes to this playlist have not been saved.")) },
        confirmButton = { TextButton(edit::leave, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
            Text(translate("Discard")) } },
        dismissButton = { TextButton({ edit.discarding = false }) { Text(translate("Keep Editing")) } })
    if (confirmDelete) AlertDialog(onDismissRequest = { confirmDelete = false }, title = { Text(translate("Delete playlist file")) },
        confirmButton = { TextButton({ confirmDelete = false; actOnFile("delete") }) { Text(translate("Delete")) } },
        dismissButton = { TextButton({ confirmDelete = false }) { Text(translate("Cancel")) } })
    if (edit.conflict) AlertDialog(onDismissRequest = { edit.conflict = false }, title = { Text(translate("Playlist file changed")) },
        confirmButton = { TextButton({ edit.conflict = false; edit.action { edit.fileAction("reload", true) } }) { Text(translate("Reload from file")) } },
        dismissButton = { Column(horizontalAlignment = Alignment.End) {
            TextButton({ edit.conflict = false; edit.action { edit.fileAction("save", true) } }) { Text(translate("Replace file contents")) }
            TextButton({ edit.conflict = false }) { Text(translate("Cancel")) }
        } })
    return chooseImage
}

/** The linked file's options, which the header's file chip opens: the file and Open, its name, Refresh and Save
 *  automatically, Path format, then Save, Reload, Unlink and Delete. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun PlaylistFileSheet(edit: PlaylistEdit, linkable: Boolean, onLink: () -> Unit, onFile: (String) -> Unit, onDeleteFile: () -> Unit) {
    val files = edit.files ?: return
    val enabled = !edit.busy && edit.name.text.isNotBlank()
    RufinSheet({ edit.fileSheet = false }, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 20.dp, end = 20.dp, bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)) {
            Text(translate("Linked file"), style = MaterialTheme.typography.headlineSmall)
            if (edit.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(files.displayPath ?: translate("No file linked"), Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (linkable) TextButton(onLink, enabled = enabled) { Text(translate("Open")) }
            }
            files.link?.let { link ->
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(edit.fileName, { edit.fileName = it }, Modifier.weight(1f), label = { Text(translate("Filename")) },
                        singleLine = true, enabled = !edit.busy, colors = settingsTextFieldColors())
                    TextButton(edit::renameFile, enabled = !edit.busy && edit.fileName.isNotBlank()) { Text(translate("Apply")) }
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(translate("Refresh automatically"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                    Switch(edit.autoRefresh, { edit.autoRefresh = it }, enabled = !edit.busy)
                }
                PlaylistChoice(translate("Save changes automatically"), listOf(null, false, true), edit.autoSave,
                    { translate(when (it) { null -> "Use source setting"; false -> "Off"; true -> "On" }) }, !edit.busy) { edit.autoSave = it }
                PlaylistChoice(translate("Path format"), PlaylistPathMode.entries, edit.pathMode,
                    { translate(when (it) { PlaylistPathMode.AUTOMATIC -> "Automatic"; PlaylistPathMode.RELATIVE -> "Relative"; PlaylistPathMode.ABSOLUTE -> "Absolute" }) }, !edit.busy) { edit.pathMode = it }
                link.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                FlowRow(Modifier.offset(x = (-12).dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    TextButton({ onFile("save") }, enabled = enabled) { Text(translate("Save")) }
                    TextButton({ onFile("reload") }, enabled = enabled) { Text(translate("Reload")) }
                    TextButton({ onFile("unlink") }, enabled = enabled) { Text(translate("Unlink")) }
                    TextButton(onDeleteFile, enabled = enabled, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(translate("Delete")) }
                }
            }
        }
    }
}

/** Edit mode's motion on the way in and out: a page change's length, at once under reduced motion. */
@Composable
internal fun <T> editMotion(): FiniteAnimationSpec<T> = tween(if (LocalReduceMotion.current) 0 else PAGE_CHANGE_MILLIS)

/** Edit mode's swap of one thing for another in the same place: the old fades out, then the new fades in, so
 *  the two never show over each other. */
@Composable
internal fun <S> EditSwap(state: S, modifier: Modifier = Modifier, content: @Composable (S) -> Unit) {
    val half = if (LocalReduceMotion.current) 0 else PAGE_CHANGE_MILLIS / 2
    androidx.compose.animation.AnimatedContent(state, modifier, transitionSpec = {
        androidx.compose.animation.fadeIn(tween(half, delayMillis = half)) togetherWith androidx.compose.animation.fadeOut(tween(half)) using
            androidx.compose.animation.SizeTransform(clip = false) { _, _ -> tween(half * 2) }
    }, label = "swap") { content(it) }
}

/** The header's name: the title, or editing, an entry in the title's place and type, whose field grows in behind it. */
@Composable
internal fun PlaylistName(edit: PlaylistEdit?, style: TextStyle, singleLine: Boolean, title: @Composable () -> Unit) {
    val shown by animateFloatAsState(if (edit != null) 1f else 0f, editMotion(), label = "field")
    var focused by remember { mutableStateOf(false) }
    val accent = MaterialTheme.colorScheme.primary
    val focus = LocalFocusManager.current
    // The field is drawn close around the text, so the text keeps its place and the line under it clears the
    // facts below.
    Box(Modifier.fillMaxWidth().drawBehind {
        if (shown <= 0f) return@drawBehind
        val outset = Offset(6.dp.toPx(), 2.dp.toPx())
        val corner = androidx.compose.ui.geometry.CornerRadius(8.dp.toPx())
        drawRoundRect(Color.White.copy(alpha = .1f * shown), Offset(-outset.x, -outset.y),
            androidx.compose.ui.geometry.Size(size.width + outset.x * 2, size.height + outset.y * 2), corner)
        val line = size.height + outset.y
        val half = (size.width / 2 + outset.x) * shown
        drawLine(if (focused) accent else OnBand.copy(alpha = .5f), Offset(size.width / 2 - half, line), Offset(size.width / 2 + half, line),
            strokeWidth = (if (focused) 2.dp else 1.dp).toPx())
    }) {
        if (edit == null) title()
        else BasicTextField(edit.name,
            Modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }
                .onGloballyPositioned { edit.nameBounds = it.boundsInRoot() }.semantics { contentDescription = translate("Playlist name") },
            enabled = !edit.busy, textStyle = style.copy(color = OnBand),
            lineLimits = if (singleLine) TextFieldLineLimits.SingleLine else TextFieldLineLimits.MultiLine(),
            // A name is one line, wrapped or not.
            inputTransformation = InputTransformation {
                val typed = asCharSequence()
                for (index in typed.indices.reversed()) if (typed[index] == '\n') replace(index, index + 1, " ")
            },
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done), onKeyboardAction = { focus.clearFocus() },
            cursorBrush = SolidColor(OnBand))
    }
}

/** A press anywhere on the edited page but the name's field lets go of the field's focus, as on GTK and the web. */
@Composable
internal fun Modifier.releasesNameFocus(edit: PlaylistEdit): Modifier {
    val focus = LocalFocusManager.current
    var origin by remember { mutableStateOf(Offset.Zero) }
    return onGloballyPositioned { origin = it.positionInRoot() }.pointerInput(edit) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            if (edit.nameBounds?.contains(down.position + origin) != true) focus.clearFocus()
        }
    }
}

/** The edited header's third row: a Rufin playlist's linked file, whose chip opens its options, or a server
 *  playlist's Public; as tall as the genres' row it takes the place of, so the header keeps its height. */
@Composable
internal fun PlaylistEditRow(edit: PlaylistEdit) {
    val files = edit.files?.takeIf { it.canLink }
    // Until they are read, the row keeps its place, so the title above does not move twice.
    if (!edit.loaded) Spacer(Modifier.height(28.dp))
    else if (files != null) Row(Modifier.height(28.dp).clip(RoundedCornerShape(14.dp)).background(Color.White.copy(alpha = .16f))
        .clickable(enabled = !edit.busy) { edit.fileSheet = true }.padding(start = 12.dp, end = 10.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        RufinIcon("rufin-document-open-symbolic", null, Modifier.size(14.dp), OnBand)
        Text(if (files.link == null) translate("No file linked") else files.displayPath.orEmpty().substringAfterLast('/').substringAfterLast('\\'),
            Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge, color = OnBand)
        RufinIcon("rufin-pan-down-symbolic", translate("Linked file"), Modifier.size(12.dp), OnBand)
    } else edit.public?.let { public ->
        Row(Modifier.height(28.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(translate("Public"), style = MaterialTheme.typography.labelLarge, color = OnBand)
            // The switch is drawn at the row's height rather than growing it, so the title above stays put.
            CompositionLocalProvider(LocalMinimumInteractiveComponentSize provides 0.dp) {
                Switch(public, { edit.public = it }, Modifier.height(28.dp).wrapContentHeight(unbounded = true)
                    .graphicsLayer { scaleX = 28f / 32f; scaleY = 28f / 32f }, enabled = !edit.busy)
            }
        }
    }
}

/** The picture an edited header shows: the image chosen, the automatic one once it is deleted, or else the page's. */
@Composable
internal fun PlaylistEditPicture(edit: PlaylistEdit?, player: PlayerConnection, size: Dp, cover: @Composable () -> Unit) {
    val picture = edit?.picture
    val shown: Any? = picture?.preview ?: picture?.takeIf { it.removed }?.let { RemovedPicture(it.shown) }
    Crossfade(shown, animationSpec = editMotion(), label = "picture") { choice ->
        when (choice) {
            is PlayerArtwork -> Artwork(Cover(choice), Modifier.size(size))
            is RemovedPicture -> BindingCover(choice.binding, player, size)
            else -> cover()
        }
    }
}

private class RemovedPicture(val binding: ByteArray?)

/** Add image, Regenerate and Delete, over the foot of an edited header's picture. */
@Composable
internal fun PlaylistCoverButtons(edit: PlaylistEdit, chooseImage: () -> Unit, modifier: Modifier) {
    val picture = edit.picture
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    Row(modifier.fillMaxWidth().height(46.dp).background(Color.Black.copy(alpha = .4f)), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally)) {
        val enabled = !edit.busy
        if (picker) CoverButton("rufin-image-x-generic-symbolic", "Add image", enabled, chooseImage)
        CoverButton("rufin-view-refresh-symbolic", "Regenerate", enabled, edit::regenerate)
        CoverButton("rufin-user-trash-symbolic", "Delete", enabled && picture.hasImage, picture::remove)
    }
}

@Composable
internal fun CoverButton(icon: String, label: String, enabled: Boolean, onClick: () -> Unit) {
    Box(Modifier.size(34.dp).clip(CircleShape).background(Color.Black.copy(alpha = .55f)).clickable(enabled = enabled, onClick = onClick)
        .semantics { contentDescription = translate(label) }.graphicsLayer { alpha = if (enabled) 1f else .4f },
        contentAlignment = Alignment.Center) {
        RufinIcon(icon, null, Modifier.size(16.dp), Color.White)
    }
}

internal val BrowseItem.entry: PlaylistEntryKey? get() = row.track?.entry?.key

@Composable
internal fun BindingCover(binding: ByteArray?, player: PlayerConnection, size: Dp) =
    Artwork(rememberArtwork(binding, player, with(LocalDensity.current) { size.roundToPx() }), Modifier.size(size))

/** An edited playlist's row as the row draws it: picked or not, its tap that picks it, and the drag that
 *  carries it while it can move. */
internal class RowPick(val picked: Boolean, val onToggle: () -> Unit, val movable: Boolean, val carrying: Carrying?)

/** The edited tracks' drag: the picks go with the row a finger carries, and land where it drops them. The tracks
 *  start at the list's item `firstIndex`. */
internal class TrackCarry(private val edit: PlaylistEdit, val carry: RowCarry, val firstIndex: Int,
    private val scope: CoroutineScope, private val haptic: HapticFeedback, private val reduceMotion: () -> Boolean) {
    var carried by mutableStateOf(emptySet<PlaylistEntryKey>())
    /** A dropped stack's move is saved once it lands; the rows keep their places until the list shows it. */
    var held by mutableStateOf<List<BrowseItem>?>(null)

    /** How far the row at list item `index` makes room for the carried one. */
    fun shift(index: Int): Float {
        val from = carry.origin ?: return 0f
        val to = carry.over ?: from
        return when {
            to > from && index in from + 1..to -> -carry.height.toFloat()
            to < from && index in to until from -> carry.height.toFloat()
            else -> 0f
        }
    }

    fun drop() { held = null; scope.launch { carry.reset() } }

    private fun finish() {
        val from = carry.origin ?: return
        val to = carry.over ?: from
        val keys = carried
        scope.launch {
            carry.land(to, reduceMotion())
            val target = edit.tracks.getOrNull(to - firstIndex)?.entry
            // A stack dropped where it was gathers there.
            val where = when {
                target == null -> null
                to > from -> PlaylistMove.After(target)
                to < from -> PlaylistMove.Before(target)
                keys.size > 1 -> PlaylistMove.After(target)
                else -> null
            } ?: return@launch carry.reset()
            held = edit.tracks
            edit.move(keys, where) { moved -> if (!moved) drop() }
        }
    }

    fun carrying(key: PlaylistEntryKey, at: Int) = Carrying(key to at, {
        (held == null && carry.start(at)).also { started ->
            if (started) {
                carried = if (key in edit.picked) edit.picked else setOf(key)
                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
            }
        }
    }, { if (carry.by(it)) haptic.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick) }, ::finish)
}

@Composable
internal fun rememberTrackCarry(edit: PlaylistEdit, list: LazyListState, first: Int): TrackCarry {
    val scope = rememberCoroutineScope()
    val haptic = LocalHapticFeedback.current
    val reduceMotion = rememberUpdatedState(LocalReduceMotion.current)
    val drag = remember(edit, list, first) { TrackCarry(edit, RowCarry(list, first), first, scope, haptic) { reduceMotion.value } }
    if (drag.held != null && edit.tracks !== drag.held) SideEffect { drag.drop() }
    LaunchedEffect(edit.failure) { if (edit.failure != null && drag.held != null) drag.drop() }
    CarryScroll(drag.carry) { haptic.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick) }
    return drag
}

/** The edited playlist's line over its tracks, which sticks: how many are picked, with Clear and Select all, or,
 *  placing, what Move to… places. It is always in the list of a playlist the page can edit, and opens as edit mode
 *  folds the header's buttons away, so the tracks under it stay where they are. `lineShift` keeps it under the bar
 *  once it sticks. */
@OptIn(ExperimentalFoundationApi::class)
internal fun LazyListScope.editLine(edit: PlaylistEdit?, player: PlayerConnection, total: String, lineShift: () -> Float) {
    stickyHeader("edit-line") {
        // On its way out it keeps what it showed.
        var last by remember { mutableStateOf(edit) }
        if (edit != null) SideEffect { last = edit }
        androidx.compose.animation.AnimatedVisibility(edit != null,
            enter = androidx.compose.animation.expandVertically(editMotion()) + androidx.compose.animation.fadeIn(editMotion()),
            exit = androidx.compose.animation.shrinkVertically(editMotion()) + androidx.compose.animation.fadeOut(editMotion())) {
            val shown = edit ?: last ?: return@AnimatedVisibility
            Box(Modifier.fillMaxWidth().graphicsLayer { translationY = lineShift() }.background(MaterialTheme.colorScheme.surface)) {
                EditSwap(shown.placing) { placing ->
                    if (placing) Box(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                        PlacingCard(shown.tracks.filter { it.entry in shown.picked }, player)
                    } else Row(Modifier.fillMaxWidth().height(48.dp).padding(start = 16.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        val entries = shown.tracks.mapNotNullTo(LinkedHashSet()) { it.entry }
                        Text(if (shown.picked.isEmpty()) total
                            else translate("{count} of {total} selected").replace("{count}", shown.picked.size.toString()).replace("{total}", shown.tracks.size.toString()),
                            Modifier.weight(1f), style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (shown.picked.isNotEmpty()) TextButton({ shown.picked = emptySet() }) { Text(translate("Clear")) }
                        if (shown.picked.size < entries.size) TextButton({ shown.picked = entries }) { Text(translate("Select all")) }
                    }
                }
            }
        }
    }
}

/** Move to…'s places between the tracks that stay, keyed as the page keys its rows so they keep their place; `row`
 *  draws one. */
internal fun LazyListScope.placeTracks(edit: PlaylistEdit, row: @Composable (BrowseItem, Modifier) -> Unit) {
    val staying = edit.tracks.filter { it.entry !in edit.picked }
    staying.forEachIndexed { index, item ->
        item("place:${item.row.key}:${item.index}") {
            Box(editItem()) {
                PlaceHere(if (index == 0) "Place at top" else "Place here", !edit.busy) {
                    edit.placing = false
                    edit.move(edit.picked, staying.getOrNull(index - 1)?.entry?.let(PlaylistMove::After) ?: PlaylistMove.Start)
                }
            }
        }
        item("${item.row.key}:${item.index}") { row(item, editItem()) }
    }
}

/** A list item edit mode changes: it fades in and out, and slides to its place when the items before it change. */
@Composable
internal fun LazyItemScope.editItem(): Modifier =
    if (LocalReduceMotion.current) Modifier else Modifier.animateItem(editMotion(), editMotion(), editMotion())

/** A playlist page's track, the row at list item `at`, in one place whether edit mode is on or not, so its pick and
 *  handle slide in and out on it. Editing, it makes room for the carried one as that passes it, and is the drag's
 *  owner while it is carried, unseen, with an open slot where it lands. */
@Composable
internal fun EditedTrack(edit: PlaylistEdit?, drag: TrackCarry?, item: BrowseItem, at: Int, movable: Boolean,
    row: @Composable (Modifier, RowPick?) -> Unit) {
    val carry = drag?.carry
    val origin = carry?.origin
    PinWhile(origin != null && at == origin)
    val room by animateFloatAsState(if (origin != null) drag.shift(at) else 0f,
        if (LocalReduceMotion.current) tween(0) else spring(stiffness = Spring.StiffnessMediumLow), label = "room")
    Box {
        row(Modifier.graphicsLayer {
            translationY = if (origin != null) room else 0f
            // The others the stack takes wait, faded, where they were.
            alpha = when {
                origin != null && at == origin -> 0f
                origin != null && item.entry in drag.carried -> .32f
                else -> 1f
            }
        }, if (edit == null || drag == null) null else RowPick(item.entry in edit.picked, { item.entry?.let(edit::toggle) }, movable,
            item.entry?.takeIf { movable && !edit.busy }?.let { key -> drag.carrying(key, at) }))
        if (origin != null && at == origin) Box(Modifier.matchParentSize().graphicsLayer {
            translationY = ((carry.over ?: at) - at) * carry.height.toFloat()
        }.padding(horizontal = 8.dp, vertical = 2.dp).clip(RoundedCornerShape(14.dp))
            .background(MaterialTheme.colorScheme.primary.copy(alpha = .1f))
            .border(2.dp, MaterialTheme.colorScheme.primary, RoundedCornerShape(14.dp)))
    }
}

/** The bar over the edited playlist's foot, which slides up while tracks are picked: Top, Up, Down, Bottom,
 *  Move to…, Remove and More; placing, To top, To bottom and Cancel. */
@Composable
internal fun PlaylistEditBar(edit: PlaylistEdit?, modifier: Modifier) {
    val placing = edit?.placing == true
    val shown = edit != null && (placing || edit.picked.isNotEmpty())
    // On its way out it keeps what it showed.
    var last by remember { mutableStateOf<Pair<PlaylistEdit, Boolean>?>(null) }
    if (shown) SideEffect { last = edit to placing }
    val (bar, place) = (if (shown) edit to placing else last) ?: return
    androidx.compose.animation.AnimatedVisibility(shown, modifier,
        enter = androidx.compose.animation.slideInVertically(editMotion()) { it } + androidx.compose.animation.fadeIn(editMotion()),
        exit = androidx.compose.animation.slideOutVertically(editMotion()) { it } + androidx.compose.animation.fadeOut(editMotion())) {
        val enabled = !bar.busy
        // With every track picked, a move has nowhere to take them.
        val movable = enabled && bar.tracks.any { it.entry !in bar.picked }
        EditSwap(place) { placed ->
            if (placed) SelectBar(Modifier) {
                SelectAction("rufin-go-top-symbolic", "To top", movable) { bar.placing = false; bar.move(bar.picked, PlaylistMove.Start) }
                SelectAction("rufin-go-bottom-symbolic", "To bottom", movable) { bar.placing = false; bar.move(bar.picked, PlaylistMove.End) }
                SelectAction("rufin-window-close-symbolic", "Cancel", true) { bar.placing = false }
            } else SelectBar(Modifier) {
                SelectAction("rufin-go-top-symbolic", "Top", movable) { bar.move(bar.picked, PlaylistMove.Start) }
                SelectAction("rufin-go-up-symbolic", "Up", movable) { bar.move(bar.picked, PlaylistMove.Up) }
                SelectAction("rufin-go-down-symbolic", "Down", movable) { bar.move(bar.picked, PlaylistMove.Down) }
                SelectAction("rufin-go-bottom-symbolic", "Bottom", movable) { bar.move(bar.picked, PlaylistMove.End) }
                SelectAction("rufin-reorder-symbolic", "Move to...", movable) { bar.placing = true }
                SelectAction("rufin-list-remove-symbolic", "Remove", enabled) { bar.removePicked() }
                SelectAction("rufin-view-more-symbolic", "More", enabled) { bar.more = true }
            }
        }
    }
}

/** What Move to… places: the first track picked and how many more, over the places they can go. */
@Composable
private fun PlacingCard(moving: List<BrowseItem>, player: PlayerConnection) {
    Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.secondaryContainer) {
        Row(Modifier.fillMaxWidth().padding(12.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            BindingCover(moving.firstOrNull()?.row?.artworkIdentity, player, 48.dp)
            Column(Modifier.weight(1f)) {
                val first = moving.firstOrNull()?.row?.title.orEmpty()
                Text(if (moving.size > 1) translate("{title} and {count} more").replace("{title}", first).replace("{count}", (moving.size - 1).toString()) else first,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                Text(translate("Tap where they go"), style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
}

/** A place Move to… puts the picked tracks: between two rows, or above the first. */
@Composable
private fun PlaceHere(label: String, enabled: Boolean, onClick: () -> Unit) {
    val accent = MaterialTheme.colorScheme.primary
    Row(Modifier.fillMaxWidth().height(40.dp).clickable(enabled = enabled, onClick = onClick).padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Surface(shape = RoundedCornerShape(11.dp), color = accent.copy(alpha = .14f), contentColor = accent) {
            Text(translate(label), Modifier.padding(horizontal = 10.dp, vertical = 3.dp), style = MaterialTheme.typography.labelMedium)
        }
        Canvas(Modifier.weight(1f).height(2.dp)) {
            drawLine(accent.copy(alpha = .35f), Offset(0f, center.y), Offset(size.width, center.y), strokeWidth = size.height,
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 4.dp.toPx())))
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun <T> PlaylistChoice(title: String, values: List<T>, selected: T, label: (T) -> String, enabled: Boolean, choose: (T) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(title, style = MaterialTheme.typography.titleSmall)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            values.forEach { value -> ChoiceChip(selected == value, { choose(value) }, enabled = enabled, label = { Text(label(value)) }) }
        }
    }
}
