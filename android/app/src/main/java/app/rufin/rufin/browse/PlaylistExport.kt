package app.rufin.rufin.browse

import android.app.Activity
import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.*
import app.rufin.rufin.shared.library.PlaylistPathMode
import kotlinx.coroutines.CancellationException

/** GTK's Export Playlist: the format, how the file names its tracks, then the file to write. A playlist of
 *  Rufin's can stay linked to the file; a smart playlist writes the tracks it lists now. */
@Composable
internal fun PlaylistExportDialog(model: RufinConnection, library: AndroidLibrary?, name: String,
    playlist: Long?, smartPlaylist: Long?, onDismiss: () -> Unit) {
    val context = LocalContext.current
    var format by remember { mutableStateOf("m3u8") }
    var mode by remember { mutableStateOf(PlaylistPathMode.AUTOMATIC) }
    var link by remember { mutableStateOf(false) }
    var canLink by remember { mutableStateOf(false) }
    LaunchedEffect(playlist, library) {
        canLink = playlist != null && try { library?.playlistFileSettings(playlist)?.canLink == true }
            catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) { false }
    }
    val create = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val uri = result.data?.data?.takeIf { result.resultCode == Activity.RESULT_OK }
        if (uri != null) model.runAction {
            val linked = link && canLink
            // A linked file is read and written again later.
            if (linked) context.contentResolver.takePersistableUriPermission(uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            library?.exportPlaylistDocument(uri.toString(), playlist, smartPlaylist, mode, linked)
        }
        onDismiss()
    }
    AlertDialog(onDismissRequest = onDismiss, title = { Text(translate("Export Playlist")) },
        text = { Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
            PlaylistChoice(translate("Format"), listOf("m3u8", "m3u", "pls", "xspf"), format, String::uppercase, true) { format = it }
            PlaylistChoice(translate("Path format"), PlaylistPathMode.entries, mode,
                { translate(when (it) { PlaylistPathMode.AUTOMATIC -> "Automatic"; PlaylistPathMode.RELATIVE -> "Relative"; PlaylistPathMode.ABSOLUTE -> "Absolute" }) }, true) { mode = it }
            if (canLink) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(translate("Link exported file"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                Switch(link, { link = it })
            }
        } },
        confirmButton = { TextButton({
            create.launch(Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
                putExtra(Intent.EXTRA_TITLE, name.trim().ifEmpty { "playlist" }.replace('/', '_').replace('\\', '_') + "." + format)
            })
        }) { Text(translate("Export")) } },
        dismissButton = { TextButton(onDismiss) { Text(translate("Cancel")) } })
}
