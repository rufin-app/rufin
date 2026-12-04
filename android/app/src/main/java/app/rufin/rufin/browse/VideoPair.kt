package app.rufin.rufin.browse

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.AndroidLibrary
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.library.TrackRow
import app.rufin.rufin.shared.rufin_core.VideoEntry
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.ui.clockText
import kotlinx.coroutines.CancellationException

/** A track's video entry as its menu names it. */
internal val VideoEntry.label get() = when (this) {
    VideoEntry.PAIR_VIDEO -> "Pair with a video"
    VideoEntry.PAIR_TRACK -> "Pair with a track"
    VideoEntry.REMOVE -> "Remove video"
}

/**
 * The picker a track's video entry opens: a search field over what the track at [uri] can pair
 * with, the likeliest first. A row pairs it and closes the list.
 */
@Composable
@OptIn(ExperimentalMaterial3Api::class)
internal fun VideoPairSheet(model: RufinConnection, library: AndroidLibrary?, entry: VideoEntry, uri: String, onDismiss: () -> Unit) {
    val videos = entry == VideoEntry.PAIR_VIDEO
    var query by remember { mutableStateOf("") }
    var found by remember { mutableStateOf<List<TrackRow>?>(null) }
    // The latest search's rows are the ones shown.
    LaunchedEffect(query, library) {
        found = try { library?.pairCandidates(uri, query.trim()).orEmpty() }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (_: Exception) { emptyList() }
    }
    RufinSheet(onDismissRequest = onDismiss, containerColor = MaterialTheme.colorScheme.surface, dragHandle = null,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Text(translate(entry.label), Modifier.padding(horizontal = 24.dp, vertical = 16.dp), style = MaterialTheme.typography.titleLarge)
        OutlinedTextField(query, { query = it }, label = { Text(translate("Search")) }, singleLine = true,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp))
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 440.dp), contentPadding = PaddingValues(top = 8.dp, bottom = 24.dp)) {
            if (found?.isEmpty() == true) item {
                Text(translate(if (videos) "No videos" else "No tracks"), Modifier.fillMaxWidth().padding(24.dp).wrapContentWidth(Alignment.CenterHorizontally),
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            items(found.orEmpty(), key = { it.mediaUri }) { row ->
                ListItem(
                    supportingContent = {
                        Text(listOf(row.artist, row.album, row.sourceName).filter { it.isNotEmpty() }.joinToString(" · "), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    },
                    trailingContent = { Text(clockText(row.durationMillis.coerceAtLeast(0L).toULong())) },
                    modifier = Modifier.clickable {
                        model.runAction {
                            // The pair is the track's: a video that picks a track becomes its video.
                            if (videos) library?.pairVideo(uri, row.mediaUri) else library?.pairVideo(row.mediaUri, uri)
                            onDismiss()
                        }
                    },
                ) { Text(row.title, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            }
        }
    }
}
