package app.rufin.rufin.browse

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.*
import app.rufin.rufin.shared.library.SidebarPin
import app.rufin.rufin.shared.rufin_core.FilterChip
import app.rufin.rufin.shared.rufin_core.SavedList
import app.rufin.rufin.shared.rufin_core.SavedView
import app.rufin.rufin.ui.ChoiceChip
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The picture kept for a saved filter, read from Rufin's own file of it; none without one. */
@Composable
private fun rememberSavedPicture(library: AndroidLibrary?, saved: SavedView?): ImageBitmap? {
    val picture by produceState<ImageBitmap?>(null, library, saved?.id, saved?.picture) {
        value = if (library == null || saved?.picture == null) null else withContext(Dispatchers.IO) {
            library.savedPicture(saved.id)?.let { BitmapFactory.decodeByteArray(it, 0, it.size)?.asImageBitmap() }
        }
    }
    return picture
}

/** A saved filter's picture, or the filter's icon without one. */
@Composable
internal fun SavedCover(library: AndroidLibrary?, saved: SavedView, size: Dp) {
    val picture = rememberSavedPicture(library, saved)
    Box(Modifier.size(size).clip(RoundedCornerShape(6.dp)).background(MaterialTheme.colorScheme.surfaceContainerHighest),
        contentAlignment = Alignment.Center) {
        if (picture != null) Image(picture, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        else RufinIcon("rufin-filter-symbolic", null, Modifier.size(size / 2))
    }
}

/** Save filter: keeps a list as it is filtered among Saved under a name, with a picture its cover's
 *  buttons pick. A saved one opens it again, to rename it, change its picture or remove it. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun SavedFilterSheet(browse: BrowseConnection, saved: SavedView?, pin: SidebarPin?, list: SavedList, chips: List<FilterChip>,
    onDismiss: () -> Unit) {
    val library = browse.library ?: return
    val picture = remember { PictureEdit() }
    var name by remember { mutableStateOf(saved?.name.orEmpty()) }
    var busy by remember { mutableStateOf(false) }
    val act: (suspend () -> Unit) -> Unit = { block -> browse.act { busy = true; try { block() } finally { busy = false } } }
    val choose = rememberPictureChooser(library, picture, act)
    val kept = rememberSavedPicture(library, saved)
    val regenerate = { act { library.regenerateSavedArtwork(list)?.let { picture.set(it) } } }
    // A new one starts with a picture made from what its list shows.
    LaunchedEffect(Unit) { if (saved == null) regenerate() }
    DisposableEffect(Unit) { onDispose { picture.clear() } }
    RufinSheet(onDismissRequest = onDismiss,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 24.dp).imePadding(),
            verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Text(translate(if (saved == null) "Save filter" else "Edit saved filter"), style = MaterialTheme.typography.titleLarge)
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Box(Modifier.size(128.dp).clip(RoundedCornerShape(12.dp)).background(MaterialTheme.colorScheme.surfaceContainerHighest)) {
                    val shown = picture.preview?.bitmap?.asImageBitmap() ?: kept.takeIf { !picture.removed }
                    if (shown != null) Image(shown, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                    else RufinIcon("rufin-filter-symbolic", null, Modifier.size(40.dp).align(Alignment.Center))
                    // Add image, Regenerate and Delete over the picture's foot, as a playlist's.
                    Row(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(46.dp).background(Color.Black.copy(alpha = .4f)),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally)) {
                        CoverButton("rufin-image-x-generic-symbolic", "Add image", !busy, choose)
                        CoverButton("rufin-view-refresh-symbolic", "Regenerate", !busy) { regenerate() }
                        CoverButton("rufin-user-trash-symbolic", "Delete", !busy && shown != null, picture::remove)
                    }
                }
                OutlinedTextField(name, { name = it }, Modifier.weight(1f), label = { Text(translate("Name")) }, singleLine = true)
            }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                chips.forEach { chip -> ChoiceChip(false, {}, label = { Text(chip.label, maxLines = 1) }) }
            }
            // A saved list can sit on the launcher's home screen and play from there.
            val context = androidx.compose.ui.platform.LocalContext.current
            val colors = app.rufin.rufin.home.WidgetColors.of(MaterialTheme.colorScheme)
            if (saved != null && pin != null && remember(context) { app.rufin.rufin.home.HomeShortcuts.pins(context) })
                TextButton({ act { app.rufin.rufin.home.HomeShortcuts.pinSaved(context, library, saved, colors); onDismiss() } }) {
                    Text(translate("Add to Home screen"))
                }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                if (pin != null) TextButton({ browse.pin(pin, false); onDismiss() }) { Text(translate("Remove from Saved")) }
                Spacer(Modifier.weight(1f))
                TextButton(onDismiss) { Text(translate("Cancel")) }
                Button({
                    act {
                        withContext(Dispatchers.IO) { library.saveFilter(saved?.id, name.trim(), list, picture.change) }
                        onDismiss()
                    }
                }, enabled = !busy && name.isNotBlank()) { Text(translate("Save")) }
            }
        }
    }
}
