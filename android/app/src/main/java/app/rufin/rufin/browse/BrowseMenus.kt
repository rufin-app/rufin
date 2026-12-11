package app.rufin.rufin.browse


import app.rufin.rufin.shared.library.QueuePlacement
import app.rufin.rufin.shared.library.LibraryField
import app.rufin.rufin.shared.rufin_core.LibraryLayout
import app.rufin.rufin.shared.rufin_core.DisplaySize
import app.rufin.rufin.shared.rufin_core.DisplaySpacing
import app.rufin.rufin.settings.displaySizeTitle
import app.rufin.rufin.settings.PreferenceChoice
import app.rufin.rufin.settings.displaySpacingTitle

import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.shared.rufin_core.Menu
import app.rufin.rufin.shared.rufin_core.VideoEntry
import app.rufin.rufin.shared.rufin_core.createPlaylist
import app.rufin.rufin.shared.rufin_core.addPlaylistTracks
import app.rufin.rufin.shared.rufin_core.playlistFeedback
import app.rufin.rufin.shared.rufin_core.selectionPreview
import app.rufin.rufin.shared.rufin_core.deletePlaylist
import app.rufin.rufin.shared.rufin_core.deletePlaylistFolder
import app.rufin.rufin.shared.rufin_core.addToPlaylistFolder
import app.rufin.rufin.shared.rufin_core.removeFromPlaylistFolder
import app.rufin.rufin.shared.library.PlaylistFolderMember
import app.rufin.rufin.shared.library.RadioSeed
import app.rufin.rufin.shared.library.MemberSelection
import app.rufin.rufin.shared.library.FavoriteTarget
import app.rufin.rufin.shared.rufin_core.CollectionCategory
import app.rufin.rufin.shared.rufin_core.sourceHalfStarsEnabled
import app.rufin.rufin.ui.ErrorRow
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.SourceIcon
import app.rufin.rufin.R
import app.rufin.rufin.ui.rufinMarquee
import app.rufin.rufin.ui.SegmentedChoice
import app.rufin.rufin.ui.PagerTabs
import app.rufin.rufin.ui.PAGE_CHANGE_MILLIS
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsResetButton
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsReorderRows
import app.rufin.rufin.settings.SettingsReorderItem
import app.rufin.rufin.settings.analysisFirst
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.ui.MediaNavigationPills
import app.rufin.rufin.ui.rememberMediaLinks
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.player.PlayerIconButton
import app.rufin.rufin.settings.LocalReduceMotion
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.BoundsTransform
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.ui.unit.IntSize
import app.rufin.rufin.settings.settingsTextFieldColors
import androidx.compose.foundation.shape.RoundedCornerShape
import app.rufin.rufin.ui.CoverShape
import app.rufin.rufin.ui.RufinSheet
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.blur
import app.rufin.rufin.shared.rufin_core.Share
import app.rufin.rufin.player.ShareCardStyle
import app.rufin.rufin.player.ShareKind
import app.rufin.rufin.player.ShareSheet
import app.rufin.rufin.player.ShareSubject
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import app.rufin.rufin.app.RufinConnection

import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.background
import androidx.compose.foundation.Image
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.paging.*
import androidx.paging.compose.collectAsLazyPagingItems
import androidx.paging.compose.itemKey
import app.rufin.rufin.core.AndroidBrowseRow
import app.rufin.rufin.core.AndroidLibrary
import app.rufin.rufin.sources.hasDocumentPicker
import app.rufin.rufin.core.AndroidOpened
import app.rufin.rufin.core.translate
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlin.math.ceil
import kotlin.math.roundToInt
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.setProgress

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BrowseSortSheet(browse: BrowseConnection, player: PlayerConnection, onDismiss: () -> Unit, page: BrowsePage? = browse.visiblePage,
    /** The page shows as the rows beside an opened page: Rows is its layout until Grid is picked, and the
     *  rows carry no fields to size or arrange. */
    beside: Boolean = false) {
    val options = page?.options
    val selected = options?.sort ?: page?.sortSelection?.sortKey
    val descending = if (options?.sort == null) page?.sortSelection?.descending ?: false else options.descending
    val offered = page?.filters?.support
    val tabs = if (offered != null && offered != app.rufin.rufin.shared.rufin_core.FilterSupport(false, false, false, false, false, false, false, false))
        listOf("Filter", "Sort", "Display") else listOf("Sort", "Display")
    val pager = rememberPagerState { tabs.size }
    val fade = remember { Animatable(1f) }
    val reduceMotion = LocalReduceMotion.current
    val withAnalysis = analysisFirst(player)
    RufinSheet(onDismissRequest = onDismiss,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        // As Mihon's: the sheet is as tall as the tab it shows, up to most of the screen.
        Column(Modifier.fillMaxWidth().heightIn(max = LocalWindowInfo.current.containerDpSize.height * .85f)) {
            PagerTabs(pager, tabs.map { translate(it) }, fade)
            // The tabs' pages lie side by side and follow a sideways drag; the sheet takes the height of the one shown.
            HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f, fill = false)
                .animateContentSize(tween(if (reduceMotion) 0 else PAGE_CHANGE_MILLIS)).graphicsLayer { alpha = fade.value },
                verticalAlignment = Alignment.Top) { tabIndex ->
                Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(20.dp)) {
                    if (tabs[tabIndex] == "Filter") {
                        if (page != null && options != null) FilterTab(browse, page, options)
                    } else if (tabs[tabIndex] == "Sort") SettingsGroup {
                        // The picked field shows its direction; picking it again turns it round.
                        page?.sortFields.orEmpty().forEach { field ->
                            val isSelected = selected == field.id
                            SettingsRow(field.title, selected = isSelected, trailing = if (!isSelected) null else ({
                                RufinIcon(if (descending) "rufin-go-down-symbolic" else "rufin-go-up-symbolic", null,
                                    Modifier.size(20.dp), MaterialTheme.colorScheme.primary)
                            }), modifier = Modifier.semantics { this.selected = isSelected }
                                .clickable { page?.chooseSort(field.id, if (isSelected) !descending else descending) })
                        }
                    } else (options?.displaySettings ?: page?.displaySettings)?.let { display ->
                        if (!display.atDefaults) Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                            SettingsResetButton { page?.resetDisplay() }
                        }
                        // A list with one layout has no choice to offer.
                        if (display.layouts.size > 1) DisplayChoices("Layout", if (beside) display.layouts - LibraryLayout.DETAIL else display.layouts,
                            if (beside) LibraryLayout.ROW else display.layout, { translate(when (it) {
                            LibraryLayout.ROW -> "Rows"; LibraryLayout.GRID -> "Grid"; LibraryLayout.DETAIL -> "Detail"
                        }) }) { layout ->
                            page?.chooseDisplay(layout, display.size, display.gridSpacing, layoutPicked = true)
                        }
                        // The sizes are picked from a list, as Home's are.
                        if (!beside) PreferenceChoice(translate("Size"), display.size, DisplaySize.entries.map { it to displaySizeTitle(it) }) { size ->
                            page?.chooseDisplay(display.layout, size, display.gridSpacing)
                        }
                        if (display.layout == LibraryLayout.GRID && !beside) DisplayChoices("Grid spacing", DisplaySpacing.entries, display.gridSpacing, ::displaySpacingTitle) { spacing ->
                            page?.chooseDisplay(display.layout, display.size, spacing)
                        }
                        // The fields as Home's blocks: a handle drags the shown ones into order, a switch shows or hides one.
                        if (display.fieldChoices.isNotEmpty() && !beside) SettingsGroup(display.fieldsTitle) {
                            SettingsReorderRows(display.fieldChoices.map { SettingsReorderItem(it.id.name, it.title, it.shown, it.shown, it.canToggle) },
                                onReorder = { _, id, target, after -> page?.reorderField(LibraryField.valueOf(id), LibraryField.valueOf(target), after) },
                                // A measured field needs analysis: while it is off, the dialog that turns it on comes first.
                                onToggle = { id, shown ->
                                    val field = LibraryField.valueOf(id)
                                    val show = { page?.showField(field, shown); Unit }
                                    if (shown && display.fieldChoices.any { it.id == field && it.measured }) withAnalysis(show) else show()
                                })
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun <T> DisplayChoices(label: String, choices: List<T>, selected: T, title: (T) -> String, choose: (T) -> Unit) {
    // Two choices sit at the end of their row; more take the width under their name.
    if (choices.size == 2) SettingsRow(translate(label), trailing = {
        SegmentedChoice(choices, selected, choose) { option -> Text(title(option), maxLines = 1) }
    })
    else SettingsGroup(translate(label)) {
        // Equal segments: a name wider than its share, as Comfortable on a phone, shrinks to fit.
        SegmentedChoice(choices, selected, choose, Modifier.fillMaxWidth()) { option ->
            val style = MaterialTheme.typography.labelLarge
            Text(title(option), style = style, maxLines = 1,
                autoSize = androidx.compose.foundation.text.TextAutoSize.StepBased(10.sp, style.fontSize, .5.sp))
        }
    }
}

/** A Quick mix entry's menu, which is none of a row of the library's: core's Quick mix menu, its plays, and the
 *  tracks it lists, which Create a playlist and Download take. */
internal class QuickMixMenu(val menu: Menu, val play: (QueuePlacement, Boolean) -> Unit,
    val tracks: suspend () -> MemberSelection?)

@OptIn(ExperimentalMaterial3Api::class, ExperimentalSharedTransitionApi::class)
@Composable
internal fun BrowseMenuSheet(
    model: RufinConnection, browse: BrowseConnection, listed: BrowseItem, player: PlayerConnection,
    onDismiss: () -> Unit, onPlaylist: () -> Unit, onMetadata: () -> Unit, onRemove: (() -> Unit)? = null,
    /** Removes the row from the playlist it is listed in or plays from, beside Add to Playlist as on every client:
     *  its translated label and action. */
    onRemoveFromPlaylist: Pair<String, () -> Unit>? = null,
    /** Opens a place the menu links to; the menu closes itself once it has faded over the page change. */
    onNavigate: (Route, String, String?) -> Unit,
    onPlayNow: ((Boolean) -> Unit)? = null,
    top: (@Composable () -> Unit)? = null,
) {
    // The menu offers and labels what the row shows now, with the changes committed since.
    val item = favoriteItem(model, listed)
    var rename by remember { mutableStateOf(false) }
    var delete by remember { mutableStateOf(false) }
    var deletePermanently by remember { mutableStateOf(false) }
    var sharing by remember { mutableStateOf<Share?>(null) }
    var folderPicker by remember { mutableStateOf(false) }
    var pairing by remember { mutableStateOf<VideoEntry?>(null) }
    var creating by remember { mutableStateOf(false) }
    var exporting by remember { mutableStateOf(false) }
    val quickMix = listed.quickMix
    val homeContext = androidx.compose.ui.platform.LocalContext.current
    // A playlist exports to a document the person makes.
    val documents = remember(homeContext) { homeContext.hasDocumentPicker() }
    val homeScreenPins = remember(homeContext) { app.rufin.rufin.home.HomeShortcuts.pins(homeContext) }
    val homeColors = app.rufin.rufin.home.WidgetColors.of(MaterialTheme.colorScheme)
    val playlistFolder = item.row.playlistFolder
    val smartPlaylist = item.row.smartPlaylist
    val folderMember = item.row.playlistFolderMember
    // What the menu offers, as GTK's menus do, under the saved menu settings.
    val menu = remember(item.row, browse.library) { quickMix?.menu ?: browse.library?.menu(item.row) }
    var navigation by remember(item.row.key) { mutableStateOf(false) }
    var details by remember(item.row.key) { mutableStateOf(false) }
    // While the radio has the big buttons, a tap anywhere else in the menu hands them back.
    var radio by remember(item.row.key) { mutableStateOf(false) }
    var menuLayout by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var buttonsLayout by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var rating by remember(item.row.row) { mutableStateOf(item.row.rating) }
    val halfStars = model.sources?.let { sourceHalfStarsEnabled(it, item.row.mediaUri, item.row.sourceId) } == true
    if (details) {
        MediaDetailsDialog(model, browse, item, player) { details = false }
        return
    }
    // Short screens (a phone on its side) open the menu at full height.
    val rise = app.rufin.rufin.ui.rememberSheetRise(skipPartiallyExpanded = LocalWindowInfo.current.containerDpSize.height < 600.dp)
    RufinSheet(onDismissRequest = onDismiss, rise.place,
        containerColor = Color.Transparent, scrimColor = rise.scrim(BottomSheetDefaults.ScrimColor),
        contentColor = MaterialTheme.colorScheme.onSurface, contentWindowInsets = { WindowInsets(0, 0, 0, 0) },
        dragHandle = null, sheetState = rise.state,
        // Back is the menu's own: Material's answer shrinks the sheet under the swipe, as if another took its place.
        properties = ModalBottomSheetProperties(shouldDismissOnBackPress = false)) {
        // From full height it comes down to where it opened, as one sheet; from there it leaves.
        val back = rememberCoroutineScope()
        androidx.activity.compose.BackHandler {
            if (rise.state.currentValue == SheetValue.Expanded && rise.state.hasPartiallyExpandedState) back.launch { rise.state.partialExpand() }
            else back.launch { rise.state.hide() }.invokeOnCompletion { if (!rise.state.isVisible) onDismiss() }
        }
        MediaMenuBackdrop(item.row.artworkIdentity, player) {
        Column(Modifier.fillMaxWidth().onPlaced { menuLayout = it }.pointerInput(radio) {
            if (radio) awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                val buttons = buttonsLayout?.let { menuLayout?.localBoundingBoxOf(it) }
                if (buttons?.contains(down.position) != true) waitForUpOrCancellation(PointerEventPass.Initial)?.let {
                    it.consume()
                    radio = false
                }
            }
        }.verticalScroll(rememberScrollState()).windowInsetsPadding(WindowInsets.safeDrawing).padding(top = 8.dp, bottom = 16.dp)) {
            BottomSheetDefaults.DragHandle(Modifier.align(Alignment.CenterHorizontally))
            val offered = menu
            top?.invoke()
            // Go to's places open from the header: its artists, albums and source link, as pills under it.
            val links = if (offered?.goTo == true) rememberMediaLinks(player.metadataLinks?.takeIf { it.mediaUri == item.row.mediaUri },
                player, item.row.mediaUri, item.row.route)?.getOrNull()?.takeIf { it.artistLinks.isNotEmpty() || it.albumLinks.isNotEmpty() || it.sourceLink != null }
                else null
            val headerCover = remember { arrayOfNulls<LayoutCoordinates>(1) }
            val reduceMotion = LocalReduceMotion.current
            BrowseMenuHeader(item, player, navigation.takeIf { links != null }, { navigation = !navigation }, { headerCover[0] = it }) {
                if (links != null) MediaNavigationPills(links, player, item.row.route, { link, picture ->
                    // The picture of where it goes stays as the menu fades around it, then flies to that page's
                    // header: the menu's own cover when it is that picture, else the link's.
                    val same = link.artworkIdentity?.let { it.contentEquals(item.row.artworkIdentity) } == true
                    browse.arrive(link, headerCover[0]?.takeIf { same && it.isAttached }?.boundsInWindow() ?: picture)
                    // The page changes under the menu from the tap on; the menu is gone once it has faded.
                    onNavigate(link.route, link.title, links.sourceId)
                    back.launch { rise.dissolve(reduceMotion) }.invokeOnCompletion { onDismiss() }
                }, onDismiss, Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 8.dp))
            }
            if (offered != null) {
                val radioLabel = offered.radio?.let { seed ->
                    when (seed) {
                        is RadioSeed.Track -> "Track radio"
                        is RadioSeed.Album -> "Album radio"
                        is RadioSeed.Artist, is RadioSeed.AlbumArtist -> "Artist radio"
                        is RadioSeed.Genre -> "Genre radio"
                        is RadioSeed.Playlist -> "Playlist radio"
                    }
                }
                // The radio row lifts above the big buttons and takes them over: while it is there, they start the radio.
                val plays = if (radio || offered.play) menuPlays else emptyList()
                val duration = if (LocalReduceMotion.current) 0 else 380
                val motion = tween<IntSize>(duration, easing = FastOutSlowInEasing)
                SharedTransitionLayout {
                    Column(Modifier.fillMaxWidth()) {
                        radioLabel?.let { label ->
                            AnimatedVisibility(radio, enter = expandVertically(motion) + fadeIn(tween(duration)),
                                exit = shrinkVertically(motion) + fadeOut(tween(duration / 2))) {
                                RadioRow(label, true, this) { radio = false }
                            }
                        }
                        if (plays.isNotEmpty()) Column(Modifier.fillMaxWidth().onPlaced { buttonsLayout = it }.padding(horizontal = 16.dp, vertical = 8.dp),
                            horizontalAlignment = Alignment.CenterHorizontally) {
                            fun play(placement: QueuePlacement, shuffled: Boolean) {
                                if (quickMix != null) quickMix.play(placement, shuffled)
                                else if (placement is QueuePlacement.Replace && onPlayNow != null) onPlayNow(shuffled)
                                else browse.play(item, placement, shuffled)
                            }
                            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                plays.forEach { (icon, title, placement) ->
                                    BrowsePrimaryAction(icon, title, Modifier.weight(1f), accent = radio,
                                        shuffle = if (radio) null else { { play(placement, true); onDismiss() } }) {
                                        if (radio) offered.radio?.let { browse.radio(it, placement) }
                                        else play(placement, false)
                                        onDismiss()
                                    }
                                }
                            }
                            // One hint for the three; the radio's buttons take no hold, so it leaves with it.
                            AnimatedVisibility(!radio, enter = expandVertically(motion) + fadeIn(tween(duration)),
                                exit = shrinkVertically(motion) + fadeOut(tween(duration / 2))) {
                                Text(translate("Hold any of these to shuffle"), style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2)
                            }
                        }
                        radioLabel?.let { label ->
                            AnimatedVisibility(!radio, enter = expandVertically(motion) + fadeIn(tween(duration)),
                                exit = shrinkVertically(motion) + fadeOut(tween(duration / 2))) {
                                RadioRow(label, false, this) { radio = true }
                            }
                        }
                    }
                }
                if (offered.addToPlaylist) BrowseMenuAction("rufin-playlists-symbolic", "Add to Playlist", action = onPlaylist)
                onRemoveFromPlaylist?.let { (label, remove) -> BrowseMenuAction("rufin-list-remove-symbolic", label, action = remove) }
                if (offered.createPlaylist) BrowseMenuAction("rufin-playlists-compact-symbolic", "Create a playlist") { creating = true }
                if (offered.favorite) BrowseMenuAction(if (item.row.favorite) "rufin-heart-filled-symbolic" else "rufin-heart-outline-symbolic",
                    if (item.row.favorite) "Remove from Favorites" else "Add to Favorites") { browse.favorite(item); onDismiss() }
                if (offered.export && documents) BrowseMenuAction("rufin-document-send-symbolic", "Export playlist") { exporting = true }
                offered.folder?.let { inFolder ->
                    BrowseMenuAction("rufin-folders-symbolic", "Add to folder") { folderPicker = true }
                    if (inFolder && folderMember != null) BrowseMenuAction("rufin-list-remove-symbolic", "Remove from folder") { model.runAction {
                        val source = model.sourceOwner ?: return@runAction
                        // On a folder's page it leaves that folder; elsewhere, every folder.
                        removeFromPlaylistFolder(source, listOf(folderMember), (browse.current?.route as? Route.PlaylistFolder)?.key)
                        onDismiss()
                    } }
                }
                if (offered.removeUnavailable) BrowseMenuAction("rufin-list-remove-symbolic", "Remove unavailable tracks") { model.runAction {
                    browse.library?.removeUnavailableTracks(item.row.playlist!!.playlistKey)
                    onDismiss()
                } }
                // A Quick mix entry downloads the tracks it lists.
                fun download(remove: Boolean) {
                    if (quickMix != null) model.runAction { quickMix.tracks()?.use { browse.library?.downloadSelection(it, remove) } }
                    else browse.download(item, remove)
                    onDismiss()
                }
                if (offered.download) BrowseMenuAction("rufin-download-symbolic", "Download") { download(false) }
                if (offered.removeDownload) BrowseMenuAction("rufin-user-trash-symbolic", "Remove Downloads") { download(true) }
                offered.share?.let { share -> BrowseMenuAction("rufin-share-symbolic", "Share") { sharing = share } }
                if (offered.editMetadata) BrowseMenuAction("rufin-document-edit-symbolic", "Edit metadata", action = onMetadata)
                offered.video?.let { entry ->
                    val track = item.row.track?.mediaUri ?: return@let
                    BrowseMenuAction("rufin-video-x-generic-symbolic", entry.label) {
                        if (entry == VideoEntry.REMOVE) model.runAction { browse.library?.pairVideo(track, null); onDismiss() }
                        else pairing = entry
                    }
                }
                onRemove?.let { BrowseMenuAction("rufin-list-remove-symbolic", "Remove", action = it) }
                if (playlistFolder != null) {
                    if (offered.edit) BrowseMenuAction("rufin-document-edit-symbolic", "Rename folder") { rename = true }
                    if (offered.delete) BrowseMenuAction("rufin-user-trash-symbolic", "Delete folder") { delete = true }
                }
                if (smartPlaylist != null) {
                    if (offered.edit) BrowseMenuAction("rufin-document-edit-symbolic", "Edit Smart Playlist") { rename = true }
                    if (offered.delete) BrowseMenuAction("rufin-user-trash-symbolic", "Delete Playlist") { delete = true }
                }
                if (item.row.playlist != null && (offered.edit || offered.delete)) {
                    MediaMenuDivider()
                    // A playlist's Edit turns its page editable.
                    if (offered.edit) BrowseMenuAction("rufin-document-edit-symbolic", "Edit Playlist") {
                        (item.row.route as? Route.PlaylistDetail)?.let { browse.editPlaylist(it, item.row.title) }
                        onDismiss()
                    }
                    if (offered.delete) BrowseMenuAction("rufin-user-trash-symbolic", "Delete Playlist") { delete = true }
                }
                if (offered.deletePermanently)
                    BrowseMenuAction("rufin-user-trash-symbolic", "Delete permanently", destructive = true) { deletePermanently = true }
                // Details and the pin close the menu, just above the rating.
                if (item.row.target != null) BrowseMenuAction("rufin-info-symbolic", "Details") { details = true }
                if (offered.pin != null) BrowseMenuAction("rufin-bookmark-symbolic",
                    if (offered.pinned) "Remove from Saved" else "Add to Saved") { browse.pin(item, !offered.pinned); onDismiss() }
                // What can be saved, and a Quick mix entry, can sit on the launcher's home screen and play from there.
                if ((offered.pin != null || quickMix != null) && homeScreenPins) BrowseMenuAction("rufin-insert-object-symbolic", app.rufin.rufin.core.msgid("Add to Home screen")) {
                    val row = item.row
                    model.runAction {
                        app.rufin.rufin.home.HomeShortcuts.pin(homeContext, player.bridge, browse.library, row,
                            row.station?.name ?: row.saved?.name ?: row.title, homeColors)
                    }
                    onDismiss()
                }
                if (offered.rating) {
                    MediaMenuDivider()
                    MenuRating(rating, halfStars) { value -> model.runAction {
                        withContext(Dispatchers.IO) { item.row.target?.let { model.sourceOwner?.setRating(it, value) } }
                        onDismiss()
                    } }
                }
            }
        }
        }
    }
    // Create a playlist makes one, named as the Quick mix entry, of what it lists.
    if (creating && quickMix != null) PlaylistCreateSheet(model, { creating = false; onDismiss() }, item.row.title) { name, sourceId, public ->
        val source = model.sourceOwner ?: return@PlaylistCreateSheet
        quickMix.tracks()?.use { selection -> createPlaylist(source, sourceId, name, selection, public)?.settingsError?.let { error(it) } }
        creating = false
        onDismiss()
    }
    if (folderPicker) PlaylistPickerSheet(model, browse, item, player,
        folderMembers = listOfNotNull(folderMember)) { folderPicker = false; onDismiss() }
    pairing?.let { entry -> item.row.track?.let { track -> VideoPairSheet(model, browse.library, entry, track.mediaUri) { pairing = null; onDismiss() } } }
    if (rename) {
        if (playlistFolder != null) PlaylistFolderNameDialog(model,
            { rename = false; onDismiss() }, playlistFolder)
        else if (smartPlaylist != null) SmartPlaylistEditor(model, browse, { rename = false; onDismiss() }, smartPlaylist)
    }
    sharing?.let { share -> BrowseShareSheet(player, item, share) { sharing = null; onDismiss() } }
    if (exporting) PlaylistExportDialog(model, browse.library, item.row.title, item.row.playlist?.playlistKey,
        smartPlaylist?.smartPlaylistKey) { exporting = false; onDismiss() }
    if (delete) AlertDialog(onDismissRequest = { delete = false },
        title = { Text(translate("Delete \"{name}\"?").replace("{name}", item.row.title)) },
        confirmButton = { TextButton({ model.runAction {
            if (playlistFolder != null) {
                val source = model.sourceOwner ?: return@runAction
                deletePlaylistFolder(source, playlistFolder.folderKey)
                if ((browse.current?.route as? Route.PlaylistFolder)?.key == playlistFolder.folderKey) browse.back()
            } else if (smartPlaylist != null) browse.library?.deleteSmartPlaylist(smartPlaylist.smartPlaylistKey)
            else model.connectedService().runtime.value!!.getOrThrow().source().use { source ->
                deletePlaylist(source, (item.row.route as Route.PlaylistDetail).v1)
            }
            delete = false
            onDismiss()
        } }) { Text(translate("Delete")) } },
        dismissButton = { TextButton({ delete = false }) { Text(translate("Cancel")) } })
    if (deletePermanently) AlertDialog(onDismissRequest = { deletePermanently = false },
        title = { Text(translate("Delete Permanently?")) },
        text = { Text(translate("The files are deleted where they are stored. This cannot be undone.")) },
        confirmButton = { TextButton({ deletePermanently = false; browse.delete(item); onDismiss() },
            colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(translate("Delete")) } },
        dismissButton = { TextButton({ deletePermanently = false }) { Text(translate("Cancel")) } })
}

/** A menu's big buttons: icon, label and where they queue. */
private val menuPlays = listOf(
    Triple("rufin-media-playback-start-symbolic", "Play", QueuePlacement.Replace(0UL)),
    Triple("rufin-mail-forward-symbolic", "Play Next", QueuePlacement.AfterCurrent),
    Triple("rufin-go-last-symbolic", "Play Later", QueuePlacement.End))

/** The menu of picked tracks, as a row's menu looks, offering what core's selection menu does: the big
 *  Play buttons, Add to Playlist, Download, Remove Downloads, Edit metadata and Delete permanently; an edited
 *  playlist's bar removes them from it. `selection` reads the picked tracks for each action; `onDeleted` follows
 *  their permanent deletion. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SelectionMenuSheet(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection,
    title: String, subtitle: String, artwork: ByteArray?, selection: () -> MemberSelection?,
    onDeleted: () -> Unit, onDismiss: () -> Unit,
) {
    val library = browse.library
    val offered = remember(library) { library?.selectionMenu() }
    var adding by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    fun act(action: suspend (MemberSelection) -> Unit) {
        model.runAction { selection()?.use { action(it) } }
        onDismiss()
    }
    when {
        adding -> PlaylistPickerSheet(model, browse, null, player, selectionOf = selection, onDismiss = onDismiss)
        editing -> app.rufin.rufin.metadata.MetadataEditorScreen(model, null,
            selection = { selection() ?: MemberSelection.fromUris(emptyList()) }, onDismiss = onDismiss)
        deleting -> AlertDialog(onDismissRequest = onDismiss,
            title = { Text(translate("Delete Permanently?")) },
            text = { Text(translate("The files are deleted where they are stored. This cannot be undone.")) },
            confirmButton = { TextButton({ act { library?.deleteSelection(it) }; onDeleted() },
                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(translate("Delete")) } },
            dismissButton = { TextButton(onDismiss) { Text(translate("Cancel")) } })
        else -> {
            val rise = app.rufin.rufin.ui.rememberSheetRise(skipPartiallyExpanded = LocalWindowInfo.current.containerDpSize.height < 600.dp)
            RufinSheet(onDismissRequest = onDismiss, rise.place,
                containerColor = Color.Transparent, scrimColor = rise.scrim(BottomSheetDefaults.ScrimColor),
                contentColor = MaterialTheme.colorScheme.onSurface, contentWindowInsets = { WindowInsets(0, 0, 0, 0) },
                dragHandle = null, sheetState = rise.state) {
                MediaMenuBackdrop(artwork, player) {
                    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(top = 8.dp, bottom = 16.dp)) {
                        BottomSheetDefaults.DragHandle(Modifier.align(Alignment.CenterHorizontally))
                        CompactMediaMenuHeader(artwork, subtitle, player) {
                            Text(title, Modifier.fillMaxWidth(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface)
                        }
                        if (offered?.play == true) Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
                            horizontalAlignment = Alignment.CenterHorizontally) {
                            fun play(placement: QueuePlacement, shuffled: Boolean) =
                                act { picked -> model.connectedService().playRequest { library?.playSelection(picked, placement, shuffled) } }
                            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                menuPlays.forEach { (icon, label, placement) ->
                                    BrowsePrimaryAction(icon, label, Modifier.weight(1f), shuffle = { play(placement, true) }) { play(placement, false) }
                                }
                            }
                            Text(translate("Hold any of these to shuffle"), style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2)
                        }
                        if (offered?.addToPlaylist == true) BrowseMenuAction("rufin-playlists-symbolic", "Add to Playlist") { adding = true }
                        if (offered?.download == true) BrowseMenuAction("rufin-download-symbolic", "Download") { act { library?.downloadSelection(it, false) } }
                        if (offered?.removeDownload == true)
                            BrowseMenuAction("rufin-user-trash-symbolic", "Remove Downloads") { act { library?.downloadSelection(it, true) } }
                        if (offered?.editMetadata == true) BrowseMenuAction("rufin-document-edit-symbolic", "Edit metadata") { editing = true }
                        if (offered?.deletePermanently == true)
                            BrowseMenuAction("rufin-user-trash-symbolic", "Delete permanently", destructive = true) { deleting = true }
                    }
                }
            }
        }
    }
}

/** The share sheet of a row, as its menu's Share and a Share swipe open it. */
@Composable
internal fun BrowseShareSheet(player: PlayerConnection, item: BrowseItem, share: Share, onDismiss: () -> Unit) {
    val card = when {
        item.row.isTrack -> "Song"
        item.row.route is Route.AlbumDetail -> "Album"
        item.row.route is Route.PlaylistDetail -> "Playlist"
        else -> "Artist"
    }
    // The lyrics card shares the playing track's lyrics, so only that track's row offers it.
    val playing = item.row.isTrack && item.row.mediaUri == player.currentId?.mediaUri
    ShareSheet(player, ShareSubject(item.row.title, menuSubtitle(item), item.row.artworkIdentity, card, share, lyrics = playing),
        ShareKind.SONG, remember { ShareCardStyle() }, null, null, onDismiss)
}

/** A row's artist and album, or its own subtitle, as its menu's header shows them. */
private fun menuSubtitle(item: BrowseItem) =
    listOf(item.row.artist, item.row.album.takeIf { item.row.isTrack || it != item.row.title }.orEmpty())
        .filter(String::isNotBlank).joinToString(" · ").ifBlank { item.row.subtitle }

@Composable
internal fun BrowseMenuHeader(item: BrowseItem, player: PlayerConnection,
    /** Whether the header's places show, or null when it has none to show. */
    expanded: Boolean? = null, onToggle: () -> Unit = {},
    /** Told where the cover is placed. */
    onCover: (LayoutCoordinates) -> Unit = {},
    places: @Composable () -> Unit = {}) {
    val subtitle = menuSubtitle(item)
    CompactMediaMenuHeader(item.row.artworkIdentity, subtitle, player, expanded, onToggle, places, onCover) {
        Text(item.row.title, Modifier.fillMaxWidth().rufinMarquee(), maxLines = 1, overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface)
    }
}

@Composable
internal fun CompactMediaMenuHeader(identity: ByteArray?, subtitle: String, player: PlayerConnection,
    /** Whether `places` show under the header, which a tap on it toggles; null when it has none. */
    expanded: Boolean? = null, onToggle: () -> Unit = {}, places: @Composable () -> Unit = {},
    onCover: (LayoutCoordinates) -> Unit = {},
    title: @Composable () -> Unit) {
    val artwork = rememberArtwork(identity, player, with(LocalDensity.current) { 64.dp.roundToPx() })
    val shade = if (MaterialTheme.colorScheme.surface.luminance() < .5f) Color.Black else Color.White
    val shape = RoundedCornerShape(12.dp)
    Surface(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 8.dp)
        .then(if (expanded != null) Modifier.clip(shape).clickable(onClickLabel = translate("Go to"), onClick = onToggle) else Modifier),
        shape = shape, color = shade.copy(alpha = .18f),
        contentColor = MaterialTheme.colorScheme.onSurface) {
    Row(Modifier.fillMaxWidth().padding(12.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Artwork(artwork, Modifier.size(64.dp).onPlaced(onCover))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            title()
            if (subtitle.isNotBlank()) Text(subtitle, Modifier.fillMaxWidth().rufinMarquee(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (expanded != null) {
            val turn by animateFloatAsState(if (expanded) 180f else 0f, tween(if (LocalReduceMotion.current) 0 else 220), label = "placesTurn")
            RufinIcon("rufin-go-down-symbolic", null, Modifier.size(20.dp).graphicsLayer { rotationZ = turn },
                MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
    }
    AnimatedVisibility(expanded == true, enter = expandVertically(tween(if (LocalReduceMotion.current) 0 else 220)) + fadeIn(),
        exit = shrinkVertically(tween(if (LocalReduceMotion.current) 0 else 180)) + fadeOut()) { places() }
    Spacer(Modifier.height(8.dp))
}

@Composable
internal fun MediaMenuDivider() {
    HorizontalDivider(Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        color = MaterialTheme.colorScheme.onSurface.copy(alpha = .12f))
}

@Composable
internal fun MediaMenuBackdrop(identity: ByteArray?, player: PlayerConnection, content: @Composable () -> Unit) {
    val artwork = rememberArtwork(identity, player, with(LocalDensity.current) { 64.dp.roundToPx() })
    val surface = MaterialTheme.colorScheme.surface
    val overlay = if (surface.luminance() < .5f) Color.Black.copy(alpha = .675f) else Color.White.copy(alpha = .75f)
    Box(Modifier.fillMaxWidth().background(surface)) {
        artwork.image?.let { cover ->
            Image(cover.bitmap.asImageBitmap(), null, Modifier.matchParentSize().blur(85.dp),
                contentScale = ContentScale.Crop, colorFilter = ColorFilter.tint(overlay, BlendMode.SrcOver))
        }
        content()
    }
}

@Composable
internal fun MenuRating(
    value: UByte?, halfStars: Boolean, enabled: Boolean = true,
    modifier: Modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp), onCommit: (UByte?) -> Unit,
) {
    // The gestures outlive a composition, so they call the commit of the latest one.
    val commit by rememberUpdatedState(onCommit)
    val step = if (halfStars) 1 else 2
    val stored = ((value?.toInt() ?: 0).coerceIn(0, 10) + step - 1) / step * step
    var preview by remember(value, step) { mutableStateOf<Int?>(null) }
    var width by remember { mutableIntStateOf(1) }
    // The star, or the half of one, under the finger; left of the first star is none.
    fun ratingAt(x: Float): Int = (ceil(x / width * 10 / step).toInt() * step).coerceIn(0, 10)
    val displayed = preview ?: stored
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.weight(1f).height(48.dp).onSizeChanged { width = it.width }
            .semantics {
                contentDescription = translate("Rating")
                progressBarRangeInfo = ProgressBarRangeInfo(displayed.toFloat(), 0f..10f, if (halfStars) 9 else 4)
                if (enabled) setProgress { requested ->
                    val rating = ((requested / step).roundToInt() * step).coerceIn(0, 10)
                    commit(rating.takeIf { it > 0 }?.toUByte())
                    true
                }
            }
            // A tap on the rating already shown clears it.
            .pointerInput(step, enabled, stored) { if (enabled) detectTapGestures(onTap = { commit(ratingAt(it.x).takeIf { it > 0 && it != stored }?.toUByte()) }) }
            .pointerInput(step, enabled) {
                if (enabled) detectHorizontalDragGestures(onDragStart = { preview = ratingAt(it.x) },
                    onHorizontalDrag = { change, _ -> preview = ratingAt(change.position.x); change.consume() },
                    onDragEnd = { preview?.let { commit(it.takeIf { it > 0 }?.toUByte()) }; preview = null },
                    onDragCancel = { preview = null })
            }, verticalAlignment = Alignment.CenterVertically) {
            repeat(5) { index ->
                val icon = when ((displayed - index * 2).coerceIn(0, 2)) {
                    0 -> "rufin-star-outline-symbolic"
                    1 -> "rufin-star-half-symbolic"
                    else -> "rufin-starred-symbolic"
                }
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    RufinIcon(icon, null, Modifier.size(24.dp), if (displayed > index * 2) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

/** The radio row, below the big buttons or lifted above them; its icon and title glide between the two places. */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
private fun SharedTransitionScope.RadioRow(label: String, lifted: Boolean, visibility: AnimatedVisibilityScope, toggle: () -> Unit) {
    val tint = if (lifted) MaterialTheme.colorScheme.primary else LocalContentColor.current
    val duration = if (LocalReduceMotion.current) 0 else 380
    val bounds = BoundsTransform { _, _ -> tween(duration, easing = FastOutSlowInEasing) }
    Row(Modifier.fillMaxWidth().semantics { selected = lifted }.clickable(onClick = toggle)
        .padding(horizontal = 16.dp).heightIn(min = if (lifted) 40.dp else 56.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        RufinIcon("rufin-audio-only-symbolic", null, Modifier.sharedElement(rememberSharedContentState("radioIcon"), visibility,
            boundsTransform = bounds).size(24.dp), tint)
        Text(translate(label), Modifier.sharedBounds(rememberSharedContentState("radioTitle"), visibility,
            boundsTransform = bounds), style = MaterialTheme.typography.bodyLarge, color = tint, maxLines = 1)
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun BrowsePrimaryAction(icon: String, label: String, modifier: Modifier, shuffle: (() -> Unit)? = null,
    /** The icon takes the accent while the radio drives the button. */
    accent: Boolean = false, enabled: Boolean = true, action: () -> Unit) {
    val tint by animateColorAsState(if (accent) MaterialTheme.colorScheme.primary else LocalContentColor.current,
        tween(if (LocalReduceMotion.current) 0 else 380), label = "primaryActionTint")
    Surface(modifier.alpha(if (enabled) 1f else .38f)
        .combinedClickable(enabled = enabled, onClick = action, onLongClick = shuffle,
        onLongClickLabel = if (shuffle == null) null else translate("{action} (Shuffle)").replace("{action}", translate(label))),
        shape = RoundedCornerShape(12.dp), color = Color.Transparent) {
        Column(Modifier.padding(horizontal = 4.dp, vertical = 10.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            RufinIcon(icon, null, Modifier.size(28.dp), tint, glyph = true)
            Text(translate(label), style = MaterialTheme.typography.labelMedium, maxLines = 2)
        }
    }
}

@Composable
internal fun BrowseMenuAction(icon: String, label: String, destructive: Boolean = false, action: () -> Unit) {
    val color = if (destructive) MaterialTheme.colorScheme.error else LocalContentColor.current
    ListItem(leadingContent = { RufinIcon(icon, null, Modifier.size(24.dp), tint = color) },
        colors = ListItemDefaults.colors(containerColor = androidx.compose.ui.graphics.Color.Transparent),
        modifier = Modifier.clickable(onClick = action),
    ) { Text(translate(label), color = color) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PlaylistPickerSheet(
    model: RufinConnection, browse: BrowseConnection, item: BrowseItem?, player: PlayerConnection,
    /** The playlists to put in a folder, which makes it a folder picker. */
    folderMembers: List<PlaylistFolderMember>? = null,
    /** The tracks to add instead of `item`'s: a Select mode's picked rows. */
    selectionOf: (() -> app.rufin.rufin.shared.library.MemberSelection?)? = null,
    onDismiss: () -> Unit,
) {
    var filter by remember { mutableStateOf("") }
    var skipDuplicates by remember { mutableStateOf(true) }
    var create by remember { mutableStateOf(false) }
    val library = browse.library
    val pages = remember(library, filter, folderMembers) {
        Pager(PagingConfig(pageSize = 64, initialLoadSize = 64, prefetchDistance = 24,
            maxSize = 192, enablePlaceholders = true)) { BrowseChoiceSource(library, Route.Playlists, filter, folderMembers) }.flow
    }.collectAsLazyPagingItems()
    val loadError = (pages.loadState.refresh as? LoadState.Error)?.error ?: (pages.loadState.append as? LoadState.Error)?.error
    LaunchedEffect(loadError) { loadError?.let { error -> model.runAction { throw error } } }
    RufinSheet(onDismissRequest = onDismiss, containerColor = MaterialTheme.colorScheme.surface,
        dragHandle = null, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Text(translate(if (folderMembers == null) "Add to Playlist" else "Add to folder"),
            Modifier.padding(horizontal = 24.dp, vertical = 16.dp), style = MaterialTheme.typography.titleLarge)
        item?.let { BrowseMenuHeader(it, player) }
        OutlinedTextField(filter, { filter = it }, label = { Text(translate(if (folderMembers == null) "Search playlists" else "Search")) }, singleLine = true,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp))
        if (folderMembers == null) ListItem(trailingContent = { Switch(skipDuplicates, { skipDuplicates = it }) }) { Text(translate("Don't duplicate")) }
        BrowseMenuAction("rufin-list-add-symbolic", if (folderMembers == null) "New Playlist" else "New folder") { create = true }
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 440.dp), contentPadding = PaddingValues(bottom = 24.dp)) {
            if (pages.itemCount == 0 && pages.loadState.refresh is LoadState.NotLoading) item {
                BrowseEmptyState(filter.isNotBlank()) { filter = "" }
            }
            items(pages.itemCount, key = pages.itemKey { it.row.key }) { index ->
                val choice = pages[index]
                if (choice == null) Spacer(Modifier.height(72.dp))
                else {
                    val playlist = choice.row
                    val artwork = rememberArtwork(playlist.artworkIdentity, player, with(LocalDensity.current) { 50.dp.roundToPx() })
                    ListItem(supportingContent = { app.rufin.rufin.ui.DownloadedLine(choice) { Text(playlist.subtitle, maxLines = 1) } },
                        leadingContent = { Artwork(artwork, Modifier.size(50.dp)) },
                        modifier = Modifier.clickable {
                        model.runAction {
                            if (folderMembers != null) {
                                val source = model.sourceOwner ?: return@runAction
                                addToPlaylistFolder(source, folderMembers, playlist.playlistFolder!!.folderKey)
                            } else playlist.route?.let { destination ->
                                browse.library?.let { library ->
                                    (selectionOf?.invoke() ?: playlistSelection(library, item!!)).use { selection ->
                                        model.connectedService().runtime.value!!.getOrThrow().source().use { source ->
                                            val preview = selectionPreview(source, selection)
                                            val added = addPlaylistTracks(source, (destination as Route.PlaylistDetail).v1, selection, skipDuplicates)
                                            if (added > 0UL) model.showOperation(playlistFeedback(preview, added, playlist.title, false))
                                        }
                                    }
                                }
                            }
                            onDismiss()
                        }
                    },
                    ) { BrowseTitle(favoriteItem(model, choice), player = player) }
                }
            }
            if (pages.loadState.refresh is LoadState.Loading || pages.loadState.append is LoadState.Loading) item {
                Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
            loadError?.let { failure -> item {
                ErrorRow(failure, translate("Retry"), pages::retry)
            } }
        }
    }
    if (create && folderMembers != null) PlaylistFolderNameDialog(model, {
        create = false
        pages.refresh()
    })
    if (create && folderMembers == null) PlaylistCreateSheet(model, { create = false }) { name, sourceId, public ->
        browse.library?.let { library ->
            (selectionOf?.invoke() ?: playlistSelection(library, item!!)).use { selection ->
                model.connectedService().runtime.value!!.getOrThrow().source().use { source ->
                    createPlaylist(source, sourceId, name, selection, public)?.settingsError?.let { error(it) }
                }
            }
        }
        create = false
        onDismiss()
    }
}

private suspend fun playlistSelection(library: app.rufin.rufin.core.AndroidLibrary, item: BrowseItem): MemberSelection =
    if (item.row.isTrack) MemberSelection.fromUris(listOf(item.row.mediaUri))
    else library.routeSelection(item.row.route!!)

@Composable
internal fun PlaylistCreateSheet(
    model: RufinConnection,
    onDismiss: () -> Unit,
    /** The name it starts with. */
    initialName: String = "",
    // Name, owning source and public.
    save: suspend (String, String?, Boolean?) -> Unit,
) {
    // A playlist made for a source that cannot own one is a Rufin playlist, with no choice.
    val source = model.sources?.let { state -> state.sources.firstOrNull { it.id == state.selectedSourceId } }
        ?.takeIf { it.ownsPlaylists }
    var name by remember { mutableStateOf(initialName) }
    var currentSource by remember(source?.id) { mutableStateOf(source != null) }
    var public by remember { mutableStateOf(false) }
    val supportsPublic = currentSource && source?.supportsPlaylistPublic == true
    AlertDialog(onDismissRequest = onDismiss,
        title = { Text(translate("New Playlist")) },
        text = { Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(name, { name = it }, label = { Text(translate("Playlist name")) }, singleLine = true,
                colors = settingsTextFieldColors(),
                modifier = Modifier.fillMaxWidth(), trailingIcon = if (source == null) null else ({
                    IconToggleButton(currentSource, { currentSource = it },
                        modifier = Modifier.semantics {
                            contentDescription = if (currentSource) source.name else "Rufin"
                        }) {
                        if (currentSource) SourceIcon(source.kind)
                        else Image(painterResource(R.drawable.app_icon), null, Modifier.size(24.dp))
                    }
                }))
        } },
        // Public at the start where the owner offers it, Create at the end; Back or a tap outside dismisses it.
        confirmButton = { Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            if (supportsPublic) Row(Modifier.toggleable(public, role = Role.Switch) { public = it },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Switch(public, null)
                Text(translate("Public"))
            }
            Spacer(Modifier.weight(1f))
            TextButton({ model.runAction {
                save(name.trim(), source?.id?.takeIf { currentSource }, public.takeIf { supportsPublic })
            } }, enabled = name.isNotBlank() && model.pendingActions == 0) { Text(translate("Create")) }
        } })
}

internal class BrowseChoiceSource(
    private val library: AndroidLibrary?, private val route: Route?, private val filter: String,
    private val folderMembers: List<PlaylistFolderMember>? = null,
) : PagingSource<Int, BrowseItem>() {
    /** The page it lists, opened once for the filter it reads. */
    private var opened: AndroidOpened? = null
    init { registerInvalidatedCallback { opened?.view?.destroy() } }
    override suspend fun load(params: LoadParams<Int>): LoadResult<Int, BrowseItem> = try {
        withContext(Dispatchers.Default) {
            val offset = params.key ?: 0
            fun items(rows: List<AndroidBrowseRow>) = rows.mapIndexed { index, row ->
                BrowseItem(row, (offset + index).toULong(), null)
            }
            if (library == null || route == null) LoadResult.Page(emptyList(), null, null)
            else {
                if (route == Route.Playlists) {
                    val page = library.playlistChoices(filter, folderMembers, offset.toULong(), params.loadSize.toUInt())
                    val count = page.count.toInt()
                    val rows = page.rows
                    return@withContext LoadResult.Page(items(rows),
                        if (offset == 0) null else (offset - params.loadSize).coerceAtLeast(0),
                        if (offset + rows.size >= count) null else offset + rows.size,
                        itemsBefore = offset, itemsAfter = (count - offset - rows.size).coerceAtLeast(0))
                }
                val page = opened ?: library.open(route, CollectionCategory.TRACKS, filter, LibraryField.TITLE, false, noFilters,
                    null, null, true).also { opened = it }
                val count = page.count.toInt()
                val rows = page.view.rows(offset.toULong(), params.loadSize.toUInt(), null).rows
                LoadResult.Page(items(rows), if (offset == 0) null else (offset - params.loadSize).coerceAtLeast(0),
                    if (offset + rows.size >= count) null else offset + rows.size,
                    itemsBefore = offset, itemsAfter = (count - offset - rows.size).coerceAtLeast(0))
            }
        }
    } catch (cancelled: CancellationException) { throw cancelled }
    catch (error: Exception) { LoadResult.Error(error) }
    override fun getRefreshKey(state: PagingState<Int, BrowseItem>): Int? = state.anchorPosition
}
