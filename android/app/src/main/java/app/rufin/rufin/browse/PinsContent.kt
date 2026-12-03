package app.rufin.rufin.browse

import app.rufin.rufin.ui.PageLoading

import app.rufin.rufin.R
import app.rufin.rufin.ui.ErrorRow
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.SourceIcon
import app.rufin.rufin.app.RufinConnection

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectDragGestures
import app.rufin.rufin.radio.StationGenres
import app.rufin.rufin.radio.StationLogo
import app.rufin.rufin.ui.CoverShape
import androidx.compose.ui.draw.clip
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.player.PlayerIconButton
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import app.rufin.rufin.ui.focusRing
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.paging.LoadState
import androidx.paging.compose.collectAsLazyPagingItems
import androidx.paging.compose.itemKey
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.library.SidebarPin

/** The Saved page. Select (the bar's edit button, and the pencil of the Library tab's Saved section) picks
 *  pins to move up or down together or to remove, and reorders one by its handle, as the queue's Select does. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PinsContent(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection, page: BrowsePage,
    /** The pins picked in Select; null outside it. */
    picked: Set<SidebarPin>?, onPicked: (Set<SidebarPin>?) -> Unit,
) {
    SideEffect { browse.visiblePage = page }
    val rows = page.pages.collectAsLazyPagingItems()
    var action by remember { mutableStateOf<BrowseItem?>(null) }
    var playlist by remember { mutableStateOf<BrowseItem?>(null) }
    var metadata by remember { mutableStateOf<BrowseItem?>(null) }
    if (picked != null) BackHandler { onPicked(null) }
    if (rows.itemSnapshotList.items.isEmpty() && (page.loading || rows.loadState.refresh is LoadState.Loading)) {
        PageLoading()
        return
    }
    val pins = rows.itemSnapshotList.items.mapNotNull { it.row.pin }
    Column(Modifier.fillMaxSize()) {
        if (picked != null) PinSelectBar(browse, pins, picked, onPicked)
        LazyColumn(Modifier.fillMaxWidth().weight(1f), contentPadding = PaddingValues(top = 8.dp, bottom = 8.dp + LocalPlayerBottomPadding.current)) {
            items(rows.itemCount, key = rows.itemKey { it.row.pin.toString() }) { index ->
                val item = rows[index]
                if (item == null) Spacer(Modifier.height(64.dp))
                else PinRow(model, browse, player, page, item, index, pins, picked, onPicked, { action = it })
            }
            if (!page.loading && rows.itemCount == 0 && rows.loadState.refresh is LoadState.NotLoading) item {
                BrowseEmptyState()
            }
            if (page.loading || rows.loadState.refresh is LoadState.Loading || rows.loadState.append is LoadState.Loading) item {
                LinearProgressIndicator(Modifier.fillMaxWidth())
            }
            val failure = (rows.loadState.refresh as? LoadState.Error)?.error ?: (rows.loadState.append as? LoadState.Error)?.error
            failure?.let { error -> item { ErrorRow(error, translate("Retry"), rows::retry) } }
        }
    }
    action?.let { item -> BrowseMenuSheet(model, browse, item, player, { action = null },
        { playlist = item; action = null }, { metadata = item; action = null },
        onNavigate = { route, title, _ -> browse.openRoute(route, title) }) }
    playlist?.let { item -> PlaylistPickerSheet(model, browse, item, player) { playlist = null } }
    metadata?.row?.metadataItem?.let { item -> app.rufin.rufin.metadata.MetadataEditorScreen(model, item) { metadata = null } }
}

/** The Library tab's Saved section, titled as Home titles its sections: the title opens the Saved page, the
 *  pencil its Select. */
@Composable
internal fun PinsHeading(onOpen: () -> Unit, onSelect: () -> Unit) {
    Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
        val shape = RoundedCornerShape(12.dp)
        Box(Modifier.weight(1f).fillMaxHeight().focusRing(shape).clip(shape).clickable(role = Role.Button, onClick = onOpen)
            .padding(horizontal = 4.dp), contentAlignment = Alignment.CenterStart) {
            Text(translate("Saved"), maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        }
        PlayerIconButton("rufin-document-edit-symbolic", "Select", onSelect)
    }
}

/** Select's bar over the saved entries: how many are picked, and what moves or removes them together. */
@Composable
internal fun PinSelectBar(browse: BrowseConnection, pins: List<SidebarPin>, picked: Set<SidebarPin>, onPicked: (Set<SidebarPin>?) -> Unit) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        PlayerIconButton("rufin-window-close-symbolic", "Done", { onPicked(null) })
        Text(translate("{count} selected").replace("{count}", picked.size.toString()), Modifier.weight(1f).padding(start = 4.dp),
            maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
        val chosen = pins.filter { it in picked }
        val first = pins.indexOfFirst { it in picked }
        val last = pins.indexOfLast { it in picked }
        PlayerIconButton("rufin-go-up-symbolic", "Move up", { browse.movePins(chosen, pins[first - 1]) }, enabled = first > 0)
        PlayerIconButton("rufin-go-down-symbolic", "Move down", { browse.movePins(chosen.reversed(), pins[last + 1]) },
            enabled = last in 0 until pins.lastIndex)
        PlayerIconButton("rufin-user-trash-symbolic", "Remove from Saved", { browse.unpin(picked); onPicked(emptySet()) },
            enabled = picked.isNotEmpty())
    }
}

/** A saved entry's row, on the Saved page and in the Library tab's section: its cover, its title and its
 *  facts. In Select it has its mark and the handle it is dragged by. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun PinRow(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection, page: BrowsePage, item: BrowseItem,
    /** Where it is among `pins`, the entries in their order. */
    index: Int, pins: List<SidebarPin>,
    picked: Set<SidebarPin>?, onPicked: (Set<SidebarPin>?) -> Unit, onMenu: (BrowseItem) -> Unit,
    /** The row shows what is under it: the fill of the block that holds the section's rows. */
    clear: Boolean = false,
) {
    val pin = item.row.pin
    val saved = item.row.saved
    // A saved filter's menu is its editor, which renames it, changes its picture and removes it.
    var editing by remember { mutableStateOf(false) }
    if (editing && saved != null) SavedFilterSheet(browse, saved, pin, saved.list, saved.chips) { editing = false }
    if (picked != null && pin != null) PinSelectRow(item, player, pin in picked,
        { onPicked(if (pin in picked) picked - pin else picked + pin) }) { rowsMoved ->
        val target = (index + rowsMoved).coerceIn(0, pins.lastIndex)
        if (target != index) browse.movePins(listOf(pin), pins[target])
    }
    // A station has no page: a tap plays it, and no swipe acts on it. Nor on a saved filter.
    else BrowseSwipeActions(item, item.row.station == null && saved == null) {
        ListItem(supportingContent = { app.rufin.rufin.ui.DownloadedLine(item) { PinFacts(item, model) } },
            leadingContent = { PinCover(item, player, 50.dp) },
            colors = if (clear) ListItemDefaults.colors(containerColor = Color.Transparent) else ListItemDefaults.colors(),
            modifier = Modifier.combinedClickable(onClick = { browse.open(item) },
                onLongClick = { if (saved != null) editing = true else onMenu(item) }),
        ) { BrowseTitle(page.shown(item), player = player) }
    }
}

/** A pin's picture: a collection's cover, a station's logo. */
@Composable
internal fun PinCover(item: BrowseItem, player: PlayerConnection, size: Dp) {
    val station = item.row.station
    val saved = item.row.saved
    if (saved != null) SavedCover(player.model.browse.library, saved, size)
    else if (station != null) StationLogo(station.artworkBinding, player, size, animated = true)
    else Artwork(rememberArtwork(item.row.artworkIdentity, player, with(LocalDensity.current) { size.roundToPx() }, animated = true),
        Modifier.size(size))
}

/** A pin's facts, as GTK's sidebar shows them: its tracks and length, and where a playlist lives
 *  (its source, or Rufin for a smart playlist). A station shows its genres there. */
@Composable
internal fun PinFacts(item: BrowseItem, model: RufinConnection) {
    item.row.station?.let { station ->
        StationGenres(station.genres)
        return
    }
    // A saved filter shows the list it opens and how many filters it has on.
    item.row.saved?.let { saved ->
        SummaryFact("rufin-filter-symbolic", "Filter", saved.summary)
        return
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        SummaryFact("rufin-tracks-symbolic", "Tracks", item.row.trackCount.toString())
        SummaryFact("rufin-preferences-system-time-symbolic", "Duration", item.row.durationText)
        val pin = item.row.pin
        val source = (pin as? SidebarPin.Playlist)?.sourceId?.let { id -> model.sources?.sources?.find { it.id == id } }
        if (source != null) SourceIcon(source.kind, Modifier.size(14.dp))
        else if (pin is SidebarPin.Playlist || pin is SidebarPin.SmartPlaylist) Image(painterResource(R.drawable.app_icon), "Rufin", Modifier.size(14.dp))
    }
}

/** A pin in Select: its mark, cover, title and facts, and the handle it is dragged by. */
@Composable
private fun PinSelectRow(item: BrowseItem, player: PlayerConnection, picked: Boolean, onToggle: () -> Unit, onMoved: (Int) -> Unit) {
    val density = LocalDensity.current
    var drag by remember { mutableFloatStateOf(0f) }
    val rowHeight = with(density) { 72.dp.toPx() }
    Row(Modifier.fillMaxWidth().height(72.dp).graphicsLayer { translationY = drag }
        .background(if (picked) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent)
        .clickable(onClick = onToggle).padding(start = 16.dp, end = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
        SelectionMark(picked)
        PinCover(item, player, 50.dp)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            BrowseTitle(item, player = player)
            app.rufin.rufin.ui.DownloadedLine(item) { PinFacts(item, player.model) }
        }
        Box(Modifier.size(40.dp).pointerInput(item.row.pin) {
            detectDragGestures(onDragEnd = { onMoved(Math.round(drag / rowHeight)); drag = 0f }, onDragCancel = { drag = 0f }) { change, amount ->
                change.consume(); drag += amount.y
            }
        }, contentAlignment = Alignment.Center) {
            RufinIcon("rufin-list-drag-handle-symbolic", translate("Drag to reorder"), Modifier.size(20.dp),
                MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}
