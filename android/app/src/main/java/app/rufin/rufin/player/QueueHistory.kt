package app.rufin.rufin.player

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.AndroidPlayer
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.library.TrackView
import app.rufin.rufin.shared.rufin_core.HistoryId
import app.rufin.rufin.shared.rufin_core.HistoryRow
import app.rufin.rufin.shared.rufin_core.QueueHistory
import app.rufin.rufin.shared.rufin_core.ServerRow
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.CoverShape
import app.rufin.rufin.ui.DetailLinkIcon
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.ToolButton
import app.rufin.rufin.ui.hugging
import app.rufin.rufin.ui.rememberArtwork
import kotlinx.coroutines.CancellationException

/** The queue's history, in the queue's place: what the profile's other devices last played, the queues servers
 *  keep, and the queues this device replaced or cleared. One that is brought back plays, and the queue shows
 *  again. The rows are read each time the page opens. */
@Composable
internal fun QueueHistoryPage(player: PlayerConnection, sheet: Boolean, bottomSpace: Dp, listScroll: NestedScrollConnection?,
    onBack: () -> Unit) {
    val bridge = player.bridge
    var history by remember { mutableStateOf<QueueHistory?>(null) }
    // One queue is brought back or saved at a time.
    var busy by remember { mutableStateOf(false) }
    // The list shows at once; what each server keeps follows when the servers answered.
    LaunchedEffect(bridge) {
        val current = bridge ?: return@LaunchedEffect
        try {
            val listed = current.queueHistory()
            history = listed
            if (listed.servers.isNotEmpty()) history = listed.copy(servers = current.queueHistoryServers(listed.servers))
        } catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { player.reportError(error) }
    }
    fun act(work: suspend (AndroidPlayer) -> Unit) {
        val current = bridge ?: return
        if (busy) return
        busy = true
        player.model.runAction { try { work(current) } finally { busy = false } }
    }
    fun restore(id: HistoryId) = act { it.restoreQueue(id); onBack() }
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(start = if (sheet) 4.dp else 8.dp, end = 8.dp, top = 4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            PlayerIconButton("rufin-go-previous-symbolic", "Back", onBack, if (sheet) Modifier else Modifier.size(40.dp))
            Text(translate("Queue history"), Modifier.weight(1f).padding(start = 4.dp), maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = if (sheet) MaterialTheme.typography.titleLarge else MaterialTheme.typography.titleMedium)
        }
        val shown = history ?: return@Column
        Column(Modifier.fillMaxWidth().weight(1f).then(listScroll?.let { Modifier.nestedScroll(it) } ?: Modifier)
            .verticalScroll(rememberScrollState()).padding(bottom = 8.dp + bottomSpace)) {
            if (shown.devices.isEmpty() && shown.servers.isEmpty() && shown.queues.isEmpty()) Column(
                Modifier.fillMaxWidth().padding(start = 28.dp, end = 28.dp, top = 56.dp, bottom = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                RufinIcon("rufin-history-symbolic", null, Modifier.size(64.dp), MaterialTheme.colorScheme.onSurfaceVariant)
                Text(translate("No earlier queues"), style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
                Text(translate("A queue you replace or clear is kept here."), style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
            }
            HistorySection("On other devices", shown.devices) { row -> PastQueueRow(row, player, !busy) { restore(row.id) } }
            HistorySection("On servers", shown.servers) { row ->
                ServerQueueRow(row, sheet, !busy, { restore(HistoryId.Server(row.source)) }) {
                    act { current ->
                        current.saveQueueToServer(row.source)
                        // What the server keeps now.
                        val asked = current.queueHistoryServers(history?.servers ?: return@act)
                        history = history?.copy(servers = asked)
                    }
                }
            }
            HistorySection("This device", shown.queues) { row -> PastQueueRow(row, player, !busy) { restore(row.id) } }
        }
    }
}

/** A section of the history: its caption over its rows in one filled group. Without rows it is not shown. */
@Composable
private fun <T> HistorySection(title: String, rows: List<T>, row: @Composable (T) -> Unit) {
    if (rows.isEmpty()) return
    Text(translate(title), Modifier.padding(start = 20.dp, end = 20.dp, top = 14.dp, bottom = 8.dp),
        style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Surface(Modifier.fillMaxWidth().padding(horizontal = 12.dp), shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surfaceContainer) {
        Column {
            rows.forEachIndexed { index, item ->
                if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = .09f))
                row(item)
            }
        }
    }
}

/** A queue to bring back: the cover of the song it stopped at as a pile, what it was, where it stopped and when. */
@Composable
private fun PastQueueRow(row: HistoryRow, player: PlayerConnection, enabled: Boolean, restore: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(enabled, role = Role.Button, onClick = restore).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
        PileCover(row.track, player)
        HistoryText(row.title, row.subtitle, 1, Modifier.weight(1f))
        Text(row.`when`, maxLines = 1, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** A server that keeps a queue: what it keeps, and the two things done with it. Why this queue cannot be saved
 *  to it takes the caption's place. */
@Composable
private fun ServerQueueRow(row: ServerRow, sheet: Boolean, enabled: Boolean, restore: () -> Unit, save: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = if (sheet) 12.dp else 6.dp, top = 12.dp, bottom = 12.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(48.dp).clip(CoverShape).background(MaterialTheme.colorScheme.onSurface.copy(alpha = .09f)),
            contentAlignment = Alignment.Center) { DetailLinkIcon(row.icon, Modifier.size(24.dp)) }
        HistoryText(row.name, if (!row.save && row.refusal.isNotEmpty()) row.refusal else row.subtitle, 2,
            Modifier.weight(1f).padding(start = 20.dp, end = 8.dp))
        // The queue's own tools: the sheet's are filled, the pane's plain.
        if (sheet) {
            ToolButton("rufin-import-symbolic", "Restore queue from server", enabled && row.restore, action = restore)
            ToolButton("rufin-document-send-symbolic", "Save queue to server", enabled && row.save, action = save)
        } else {
            PlayerIconButton("rufin-import-symbolic", "Restore queue from server", restore, Modifier.size(40.dp), enabled && row.restore)
            PlayerIconButton("rufin-document-send-symbolic", "Save queue to server", save, Modifier.size(40.dp), enabled && row.save)
        }
    }
}

@Composable
private fun HistoryText(title: String, caption: String, captionLines: Int, modifier: Modifier) {
    Column(modifier) {
        Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
        Text(caption, maxLines = captionLines, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** A song's cover as the top of a pile: two fainter sheets show behind its top right. */
@Composable
private fun PileCover(track: TrackView?, player: PlayerConnection) {
    val pixels = with(LocalDensity.current) { 48.dp.roundToPx() }
    val cover = rememberArtwork(track?.artworkBinding, player, pixels)
    val fill = MaterialTheme.colorScheme.surfaceContainer
    val sheets = listOf(.13f, .26f).map { MaterialTheme.colorScheme.onSurface.copy(alpha = it).compositeOver(fill) }
    Artwork(cover, Modifier.padding(top = 4.dp, end = 6.dp).size(48.dp).hugging(cover).drawBehind {
        sheets.forEachIndexed { index, color ->
            val step = 2 - index
            val shift = 3.dp.toPx() * step
            val inset = 1.dp.toPx() * step
            drawRoundRect(color, Offset(shift + inset, inset - shift), Size(size.width - 2 * inset, size.height - 2 * inset),
                CornerRadius(8.dp.toPx() - inset))
        }
    })
}
