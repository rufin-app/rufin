@file:OptIn(androidx.compose.animation.ExperimentalSharedTransitionApi::class)

package app.rufin.rufin.app

import app.rufin.rufin.home.HomeIntents
import app.rufin.rufin.ui.PageLoading

import app.rufin.rufin.ui.ChoiceChip

import app.rufin.rufin.shared.library.QueuePlacement
import app.rufin.rufin.shared.rufin_core.*
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.shared.library.LibraryField
import app.rufin.rufin.browse.*
import android.content.Intent
import android.net.Uri
import app.rufin.rufin.ui.openMediaUri

import app.rufin.rufin.R
import app.rufin.rufin.settings.LocalTranslationRevision
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.settings.LocalOpenSettings
import app.rufin.rufin.settings.SettingsHighlight
import app.rufin.rufin.settings.SettingsTarget
import app.rufin.rufin.browse.AppSection
import app.rufin.rufin.browse.BrowseOptions
import app.rufin.rufin.browse.BrowseLocation
import app.rufin.rufin.browse.BrowseItem
import app.rufin.rufin.browse.BrowseConnection
import app.rufin.rufin.browse.BrowseContent
import app.rufin.rufin.browse.BrowseSortSheet
import app.rufin.rufin.browse.BrowseMenuSheet
import app.rufin.rufin.browse.PlaylistPickerSheet
import app.rufin.rufin.browse.PlaylistCreateSheet
import app.rufin.rufin.metadata.MetadataEditorScreen
import app.rufin.rufin.connect.ConnectPairingPrompt
import app.rufin.rufin.connect.ConnectProgressScreen
import app.rufin.rufin.browse.BrowsePage
import app.rufin.rufin.browse.DetailContent
import app.rufin.rufin.browse.FieldRow
import app.rufin.rufin.ui.ErrorRow
import app.rufin.rufin.ui.ToastHost
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.player.PlayerIconButton
import app.rufin.rufin.player.PlayerMenuActions
import app.rufin.rufin.player.SleepTimerSheet
import app.rufin.rufin.player.MiniPlayer
import app.rufin.rufin.player.LocalToolIconSize
import app.rufin.rufin.ui.PagerTabs
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import app.rufin.rufin.player.NowPlayingChip
import app.rufin.rufin.player.PlayerQueue
import app.rufin.rufin.ui.focusRing
import app.rufin.rufin.player.SidebarPlayer
import app.rufin.rufin.more.MoreDestination
import app.rufin.rufin.more.MoreContent
import app.rufin.rufin.settings.IntegrationPage
import app.rufin.rufin.settings.relayPage
import app.rufin.rufin.browse.PinsContent
import app.rufin.rufin.browse.PinsHeading
import app.rufin.rufin.browse.PinSelectBar
import app.rufin.rufin.browse.PinRow
import app.rufin.rufin.shared.library.SidebarPin
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.player.rememberPlayerConnection
import app.rufin.rufin.player.PlayerScreen
import app.rufin.rufin.player.PlayerOutputSheet
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.sources.SourceSetupScreen
import app.rufin.rufin.sources.SourceWelcome
import app.rufin.rufin.sources.hasDocumentPicker
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.rufin.rufin.browse.MixSheet
import app.rufin.rufin.browse.BrowseGestureSettings
import app.rufin.rufin.browse.SearchContent
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import app.rufin.rufin.ui.SearchField
import app.rufin.rufin.radio.RadioContent
import app.rufin.rufin.radio.RadioState


import android.os.Build
import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.rufin.rufin.ui.CoverShape
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.material3.ripple
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshDefaults
import androidx.compose.material3.pulltorefresh.pullToRefresh
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import app.rufin.rufin.ui.pageBar
import app.rufin.rufin.ui.pageBody
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.Color
import androidx.compose.animation.animateColorAsState
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalContext
import androidx.media3.common.util.UnstableApi
import androidx.paging.LoadState
import androidx.paging.compose.LazyPagingItems
import androidx.paging.compose.itemKey
import androidx.paging.compose.collectAsLazyPagingItems
import androidx.paging.PagingData
import app.rufin.rufin.core.translate
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import app.rufin.rufin.ui.pageMotion
import app.rufin.rufin.core.AndroidRouteDescriptor
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import app.rufin.rufin.browse.GlyphTile

/** What the library shows: the Library page, a route's root or a page opened from one. `level` is how deep
 *  that is, for the way one slides over another: a route the Library page opened is one step in. */
private data class BrowseDestination(val root: String, val depth: Int, val location: BrowseLocation?, val library: Boolean, val level: Int)

/** The bottom tabs; Library lists the configured routes and the pins. Actions ends the bar: it opens its
 *  panel over whichever tab is open. */
private enum class ShellTab(val title: String, val icon: String) {
    Home("Home", "rufin-home-symbolic"), Library("Library", "rufin-library-symbolic"),
    Search("Search", "rufin-search-symbolic"),
}

/** Home has a tab of its own: the Library tab lists the other routes. */
private fun hasOwnTab(root: String) = root == "Home"

/** Phones under 600 dp; a compact icon sidebar to 840 dp; the full sidebar beyond; a TV's focus rail. */
private enum class ShellWidth { Phone, Medium, Expanded, Tv }

/** The routes whose entries open a page: on a large screen their list keeps the opened page beside it. */
private val Route.listsPages get() = this is Route.Albums || this is Route.Artists || this is Route.AlbumArtists ||
    this is Route.Genres || this is Route.Playlists || this is Route.SmartPlaylists

/** A detail page's scroll, for its top bar: how far it went, and whether Find is open. */
private class DetailBarState {
    var offset by mutableFloatStateOf(0f)
    var finding by mutableStateOf(false)
}

@androidx.annotation.OptIn(UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class, ExperimentalLayoutApi::class, androidx.compose.animation.ExperimentalAnimationApi::class)
@Composable
internal fun LibraryScreen(model: RufinConnection, preferences: PreferencesConnection,
    onOpen: () -> Unit, onAddFolder: () -> Unit, onSaveLog: () -> Unit) {
    val translation = LocalTranslationRevision.current
    val reduceMotion = LocalReduceMotion.current
    val label: (String) -> String = ::translate
    val browse = model.browse
    val player = rememberPlayerConnection(model)
    val connectState = model.connect.state
    if (model.connect.operationActive && connectState != null && connectState.pairing == null && (connectState.connecting || model.connect.visibleError != null)) {
        BackHandler { model.connect.dismissOperation() }
        ToastHost(model, player, 0.dp) {}
        ConnectProgressScreen(model, preferences)
        return
    }
    SideEffect { model.controlNotifications = preferences.applicationSettings?.controlNotificationsEnabled != false }
    val configuration = LocalConfiguration.current
    val window = LocalWindowInfo.current.containerDpSize
    val width = when {
        configuration.uiMode and android.content.res.Configuration.UI_MODE_TYPE_MASK ==
            android.content.res.Configuration.UI_MODE_TYPE_TELEVISION -> ShellWidth.Tv
        window.width < 600.dp -> ShellWidth.Phone
        window.width < 840.dp -> ShellWidth.Medium
        else -> ShellWidth.Expanded
    }
    // Flip covers get one column.
    val tiny = window.width < 420.dp && window.height < 420.dp
    val short = window.height < 600.dp
    // A phone on its side: a narrower sidebar that holds the player.
    val sidePlayer = width == ShellWidth.Expanded && window.height < 480.dp
    val phone = width == ShellWidth.Phone
    // The sidebar picks the route where one is docked; phones and TVs have the tabs, and the Library tab's page.
    val tabs = phone || width == ShellWidth.Tv
    var sources by rememberSaveable { mutableStateOf(false) }
    // The first run opens source setup by itself, once.
    var welcomed by rememberSaveable { mutableStateOf(false) }
    val noSources = model.sources?.sources?.isEmpty() == true
    LaunchedEffect(noSources) { if (noSources && !welcomed) { welcomed = true; sources = true } }
    var editSourceId by rememberSaveable { mutableStateOf<String?>(null) }
    var fullPlayer by rememberSaveable { mutableStateOf(false) }
    var outputs by rememberSaveable { mutableStateOf(false) }
    var searchExpanded by rememberSaveable { mutableStateOf(false) }
    val searchFocus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val focusManager = LocalFocusManager.current
    val inputMode = androidx.compose.ui.platform.LocalInputModeManager.current
    var focusSearch by remember { mutableIntStateOf(0) }
    LaunchedEffect(focusSearch) { if (focusSearch > 0) { searchFocus.requestFocus(); keyboard?.show() } }
    var sort by rememberSaveable { mutableStateOf(false) }
    var sortPage by remember { mutableStateOf<BrowsePage?>(null) }
    // The route shows as a list beside the page picked from it.
    var splitShown by remember { mutableStateOf(false) }
    var mix by rememberSaveable { mutableStateOf(false) }
    var sleepTimer by rememberSaveable { mutableStateOf(false) }
    val radio = remember { RadioState() }
    var menu by remember { mutableStateOf<BrowseItem?>(null) }
    // The playing track's menu from the player, with the player's row on top.
    var playerMenu by remember { mutableStateOf<BrowseItem?>(null) }
    var playlist by remember { mutableStateOf<BrowseItem?>(null) }
    var sharing by remember { mutableStateOf<Pair<BrowseItem, Share>?>(null) }
    var createPlaylist by rememberSaveable { mutableStateOf(false) }
    // The pins picked in Select, on the Saved page or in the Library page's section; null outside it.
    var pinSelection by remember { mutableStateOf<Set<SidebarPin>?>(null) }
    val panel = remember { ActionsState() }
    var createFolder by rememberSaveable { mutableStateOf(false) }
    var createSmartPlaylist by rememberSaveable { mutableStateOf(false) }
    val playlistFolder = browse.current?.route as? Route.PlaylistFolder
    val playlistList = browse.current?.route.let { it is Route.Playlists || it is Route.SmartPlaylists || it is Route.PlaylistFolder }
    val smartPlaylistList = playlistFolder?.smart ?: (browse.current?.route is Route.SmartPlaylists)
    val select = remember { SelectMode() }
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    val importTheme = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> uri?.let(preferences::importTheme) }
    val importPlaylist = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        if (result.resultCode == Activity.RESULT_OK) {
            val intent = result.data
            val uris = intent?.clipData?.let { clip -> (0 until clip.itemCount).map { clip.getItemAt(it).uri } }
                ?: listOfNotNull(intent?.data)
            model.runAction {
                uris.forEach { uri ->
                    // A file that fails leaves the others to import.
                    val imported = try { browse.library?.importPlaylist(uri.toString()) }
                        catch (cancelled: CancellationException) { throw cancelled }
                        catch (error: Exception) { model.showFeedback(error); null }
                        ?: return@forEach
                    playlistFolder?.let { folder ->
                        imported.row.playlistFolderMember?.let { member ->
                            model.sourceOwner?.let { addToPlaylistFolder(it, listOf(member), folder.key) }
                        }
                    }
                    browse.open(BrowseItem(imported.row, 0UL, null))
                    if (imported.skipped > 0UL) model.showFeedback(translate("Some playlist entries could not be imported"))
                }
            }
        }
    }
    var metadata by remember { mutableStateOf<BrowseItem?>(null) }
    var moreStack by rememberSaveable { mutableStateOf(listOf(MoreDestination.Root)) }
    val moreDestination = moreStack.last()
    // Search on Settings' root, as the preferences dialog's on desktop.
    var settingsSearching by rememberSaveable { mutableStateOf(false) }
    val settingsQuery = rememberTextFieldState()
    // On a large screen Settings' list stays beside the page opened from it, with its search.
    var settingsPanes by remember { mutableStateOf(false) }
    val settingsRoot = browse.section == AppSection.More && (moreDestination == MoreDestination.Root || settingsPanes)
    LaunchedEffect(settingsRoot) { if (!settingsRoot) settingsSearching = false }
    var integration by rememberSaveable { mutableStateOf<IntegrationPage?>(null) }
    val drawer = rememberDrawerState(DrawerValue.Closed)
    val scope = rememberCoroutineScope()
    // Closes once the page the drawer picked has composed, so building that page never uses up the slide.
    fun closeDrawer() { scope.launch { withFrameNanos { }; drawer.close() } }
    fun openMore(destination: MoreDestination) {
        panel.open = false
        moreStack = generateSequence(destination) { it.parent }.toList().reversed()
        browse.section = AppSection.More
        closeDrawer()
    }
    LaunchedEffect(model.more.startupPeriod) {
        if (model.more.startupPeriod != null) openMore(MoreDestination.Overview)
    }
    // A new release's notes open over the page shown, on their own: Back returns to that page.
    var releaseReturn by rememberSaveable { mutableStateOf<Pair<AppSection, List<MoreDestination>>?>(null) }
    val releaseOpened = browse.section == AppSection.More && moreStack == listOf(MoreDestination.Versions)
    LaunchedEffect(model.more.newRelease) {
        if (!model.more.newRelease) return@LaunchedEffect
        if (!releaseOpened) releaseReturn = browse.section to moreStack
        openMore(MoreDestination.Versions)
        moreStack = listOf(MoreDestination.Versions)
        model.more.newRelease = false
    }
    val routeState = rememberSaveableStateHolder()
    val detailState = rememberSaveableStateHolder()
    // The Radio page reads core's stations, not a View's rows: it has no BrowsePage.
    val rootPages = browse.routes.filter { route ->
        route.id != "Search" && route.route !is Route.Radio && (route.id == browse.rootId || browse.configuredRoutes.any { it.id == route.id })
    }.associate { route -> key(route.id) {
        val options = remember(route.id) { browse.optionsFor(route.id) }
        val location = remember(route.id, route.route) { BrowseLocation(route.route, route.title, options) }
        val lifetime = rememberCoroutineScope()
        val page = remember(route.route, options) { BrowsePage(model, browse, location, options, lifetime) }
        LaunchedEffect(page) { page.observe() }
        route.id to page
    } }
    val detailPages = browse.details.associateWith { location -> key(location) {
        val lifetime = rememberCoroutineScope()
        val page = remember(location) { BrowsePage(model, browse, location, location.options, lifetime) }
        LaunchedEffect(page) { page.observe() }
        page
    } }
    // A page that left the stack shows what it had while it goes.
    val stacks = remember { arrayOf(detailPages, detailPages) }
    if (stacks[0].keys != detailPages.keys) stacks[1] = stacks[0]
    stacks[0] = detailPages
    val leftPages = stacks[1]
    val pinsLifetime = rememberCoroutineScope()
    val pinsPage = remember(model, browse) {
        val options = BrowseOptions()
        val location = BrowseLocation(Route.Home, "Pins", options)
        // Always read: the sidebar lists the Saved entries as well as the Saved tab.
        BrowsePage(model, browse, location, options, pinsLifetime, pins = true).also { it.active = true }
    }
    LaunchedEffect(pinsPage) { pinsPage.observe() }
    val hasMedia by remember(player) { derivedStateOf { player.currentId?.mediaUri != null } }
    LaunchedEffect(translation) { browse.refreshLabels(translation) }
    // The Library tab opens a page that lists the routes; one opens over it, and Back returns to the page.
    val libraryRoutes = sidebarRoutes(browse).filter { !hasOwnTab(it.id) }
    var libraryOpen by rememberSaveable { mutableStateOf(false) }
    // A saved filter opens its list, which the library page would cover.
    LaunchedEffect(browse.savedOpens) { if (browse.savedOpens > 0) libraryOpen = false }
    val libraryPage = tabs && libraryOpen && browse.section == AppSection.Browse && !browse.detail
    // Select ends with the page it was opened on.
    LaunchedEffect(browse.section, libraryPage) { pinSelection = null }
    val tab = when (browse.section) {
        AppSection.Search -> ShellTab.Search
        // The Saved page opens from the Library page.
        AppSection.Pins -> ShellTab.Library
        AppSection.More -> null
        AppSection.Browse -> if (!libraryPage && browse.rootId == "Home") ShellTab.Home else ShellTab.Library
    }
    // Clearing the focus is for a finger leaving a field: under a D-pad it would throw the focus to the first button.
    fun leaveInput() {
        keyboard?.hide()
        if (inputMode.inputMode == androidx.compose.ui.input.InputMode.Touch) focusManager.clearFocus()
        searchExpanded = false
    }
    fun selectRoute(id: String) {
        leaveInput()
        panel.open = false
        libraryOpen = false
        if (id == "Search") { browse.searchQuery.clearText(); browse.section = AppSection.Search }
        else browse.openRoot(id)
        closeDrawer()
    }
    // Reads the routes and the section when a tab is picked, not when it was made: the dock can keep a
    // reference from a composition before the routes loaded.
    fun selectTab(selected: ShellTab) {
        leaveInput()
        panel.open = false
        libraryOpen = selected == ShellTab.Library
        when (selected) {
            ShellTab.Home -> { browse.chooseRoot("Home"); browse.section = AppSection.Browse }
            // The page shows over whichever root is open, with nothing opened from it.
            ShellTab.Library -> { browse.chooseRoot(browse.rootId); browse.section = AppSection.Browse }
            ShellTab.Search -> {
                if (browse.section == AppSection.Search) focusSearch++ else { browse.searchQuery.clearText(); browse.section = AppSection.Search }
            }
        }
    }
    fun leaveRelease() {
        val (section, stack) = releaseReturn ?: return selectTab(ShellTab.Home)
        releaseReturn = null
        moreStack = stack
        browse.section = section
    }
    // The Saved page: the Library page's section and the rail open it.
    fun openSaved() {
        leaveInput()
        panel.open = false
        browse.section = AppSection.Pins
    }
    // A tap on the home screen opened the app at a place. A page waits for the library's routes.
    LaunchedEffect(model.place, browse.routes.isEmpty()) {
        val place = model.place ?: return@LaunchedEffect
        val page = place.name == HomeIntents.PAGE || place.name == HomeIntents.SAVED_LIST || place.name == HomeIntents.SAVED
        if (page && browse.routes.isEmpty()) return@LaunchedEffect
        model.place = null
        if (place.name != HomeIntents.PLAYER) fullPlayer = false
        when (place.name) {
            HomeIntents.PLAYER -> fullPlayer = true
            // The shortcut is a search about to be typed: the field takes the keyboard, as it does not for the tab.
            HomeIntents.SEARCH -> { selectTab(ShellTab.Search); focusSearch++ }
            HomeIntents.SLEEP_TIMER_SHEET -> sleepTimer = true
            HomeIntents.ROOMS -> model.room.sheet = true
            HomeIntents.OVERVIEW -> openMore(MoreDestination.Overview)
            HomeIntents.SAVED -> openSaved()
            HomeIntents.PAGE -> place.argument?.let { app.rufin.rufin.core.mediaIdRoute(it) }?.let { route ->
                val root = browse.routes.firstOrNull { it.route == route }
                if (root != null) selectRoute(root.id) else { leaveInput(); panel.open = false; browse.openRoute(route, place.title) }
            }
            HomeIntents.SAVED_LIST -> browse.library?.let { library ->
                var offset: ULong? = 0UL
                while (offset != null) {
                    val pins = library.pins(offset, 256u)
                    val saved = pins.rows.firstNotNullOfOrNull { row -> row.saved?.takeIf { it.id == place.argument } }
                    if (saved != null) { leaveInput(); panel.open = false; browse.openSaved(saved.list); break }
                    offset = pins.nextOffset
                }
            }
        }
    }
    // A route under the tabs was opened from the Library page, or could have been, and so was the Saved page:
    // Back shows that page.
    val underLibrary = tabs && (browse.section == AppSection.Pins ||
        browse.section == AppSection.Browse && !libraryPage && !browse.detail && browse.rootId != "Home")
    BackHandler(drawer.isOpen || searchExpanded || browse.detail || browse.section != AppSection.Browse || browse.rootId != "Home" || libraryPage) {
        when {
            drawer.isOpen -> closeDrawer()
            settingsRoot && settingsSearching -> { settingsSearching = false; leaveInput() }
            releaseOpened -> leaveRelease()
            browse.section == AppSection.More && moreStack.size > 1 -> moreStack = moreStack.dropLast(1)
            searchExpanded -> searchExpanded = false
            browse.section == AppSection.Browse && browse.detail -> browse.back()
            underLibrary -> selectTab(ShellTab.Library)
            else -> selectTab(ShellTab.Home)
        }
    }
    // Scrolling down folds the bottom bar and the mini player into one row; up unfolds it.
    // Short screens start folded, also when a flip phone closes onto its cover screen.
    val dockedState = rememberSaveable(short) { mutableStateOf(short) }
    var docked by dockedState
    // How far the player is up: the whole player slides up from the bottom and back down, after the finger
    // from the mini player or from its own top, and in one eased stretch from wherever it was let go.
    val reveal = remember { androidx.compose.animation.core.Animatable(if (fullPlayer) 1f else 0f).apply { updateBounds(0f, 1f) } }
    val slide = tween<Float>(if (reduceMotion) 0 else 320, easing = androidx.compose.animation.core.FastOutSlowInEasing)
    // A D-pad or a keyboard moves into the player as it opens; touch focuses nothing.
    val playerFocus = remember { FocusRequester() }
    LaunchedEffect(fullPlayer) {
        if (fullPlayer) launch { withFrameNanos { }; runCatching { playerFocus.requestFocus() } }
        reveal.animateTo(if (fullPlayer) 1f else 0f, slide)
    }
    fun settlePlayer(open: Boolean) {
        if (open != fullPlayer) fullPlayer = open else scope.launch { reveal.animateTo(if (open) 1f else 0f, slide) }
    }
    val screenHeight = with(LocalDensity.current) { window.height.toPx() }
    val onReveal: (Float) -> Unit = { delta -> scope.launch { reveal.snapTo(reveal.value - delta / screenHeight) } }
    val onRevealEnd: (Boolean) -> Unit = { opened -> settlePlayer(opened || reveal.value > .25f) }
    val playerUp by remember { derivedStateOf { reveal.value > 0f } }
    val density = LocalDensity.current
    // Made again with the state it writes: a change of screen height makes a new one.
    val dockScroll = remember(density, dockedState) {
        val threshold = with(density) { 48.dp.toPx() }
        object : NestedScrollConnection {
            var travel = 0f
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                if (consumed.y == 0f) return Offset.Zero
                travel = if (consumed.y < 0 == travel < 0) travel + consumed.y else consumed.y
                if (travel < -threshold) dockedState.value = true else if (travel > threshold) dockedState.value = false
                return Offset.Zero
            }
        }
    }
    // Home's bar is clear over its band and takes the surface once the band has scrolled away.
    var homeOffset by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(browse.rootId, browse.section) { homeOffset = 0f }
    val homeScroll = remember {
        object : NestedScrollConnection {
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                homeOffset = (homeOffset - consumed.y).coerceAtLeast(0f)
                return Offset.Zero
            }
        }
    }
    // A tablet's player floats over the page, as the foldable's does, and opens the queue beside the page.
    val tablet = width == ShellWidth.Expanded && !sidePlayer
    var queuePanel by rememberSaveable { mutableStateOf(false) }
    val dockHeight = when {
        tablet -> if (hasMedia) 100.dp else 0.dp
        width == ShellWidth.Medium -> if (hasMedia) 84.dp else 0.dp
        !phone -> 0.dp
        docked -> 72.dp
        else -> 64.dp + if (hasMedia) 60.dp else 0.dp
    }
    // Over the player it clears the player's own buttons at the bottom.
    ToastHost(model, player, if (fullPlayer) 64.dp else dockHeight) { fullPlayer = false; openMore(MoreDestination.Downloads) }
    // The queue pane's opener ends the bar at the window's top right, with the desktop's right-sidebar icons.
    val queueToggle: @Composable () -> Unit = {
        if (tablet) PlayerIconButton(if (queuePanel) "rufin-sidebar-collapse-right-symbolic" else "rufin-sidebar-expand-right-symbolic",
            if (queuePanel) "Hide sidebar" else "Show sidebar", { queuePanel = !queuePanel })
    }
    val openPlayerMenu = { player.currentItem?.let { song -> browse.library?.trackItem(song)?.let { playerMenu = BrowseItem(it, 0UL, null) } }; Unit }
    val sidebarActions = remember(browse) {
        SidebarActions(route = { selectRoute(it) }, saved = { item ->
            // A station has no page to show in the library: it plays where the app is.
            if (item.row.station == null) browse.section = AppSection.Browse
            browse.open(item); closeDrawer()
        }, more = { openMore(it) }, addSource = { editSourceId = null; sources = true; closeDrawer() })
    }
    val barHeight = WindowInsets.statusBars.asPaddingValues().calculateTopPadding() + 56.dp
    val openPage = moreDestination.takeIf { browse.section == AppSection.More }
    // A foldable keeps its compact sidebar, and ☰ opens the full one over the page, as a phone's does. A tablet
    // docks the full one, and keeps the compact one once its ☰ picked it.
    val compactSidebar = width == ShellWidth.Medium || (!sidePlayer && preferences.sidebarCompact)
    // A page of Settings opens at one of its rows from outside Settings too, as a search result opens it.
    val settingsHighlight = remember { SettingsHighlight() }
    val openSettings = remember<(MoreDestination, SettingsTarget) -> Unit> {
        { destination, target -> settingsHighlight.target = target; fullPlayer = false; openMore(destination) }
    }
    CompositionLocalProvider(LocalOpenSettings provides openSettings) {
    BrowseGestureSettings(preferences.swipeLeft, preferences.swipeRight, browse, { playlist = it }, { item, share -> sharing = item to share }) {
    // A D-pad or a keyboard moves into the sidebar as it opens and out of it as it closes; touch focuses nothing.
    val drawerFocus = remember { FocusRequester() }
    var drawerFocused by remember { mutableStateOf(false) }
    LaunchedEffect(drawer.isOpen) {
        if (drawer.isOpen) runCatching { drawerFocus.requestFocus() } else if (drawerFocused) focusManager.clearFocus()
    }
    // A page that opens under a D-pad takes it into its body: what was focused left with the page before. Focus
    // on the rail stays there, so its tabs can be stepped through.
    val pageBody = remember { FocusRequester() }
    // Beside a page, the list is a body of its own: its bar leads into it, and it takes the D-pad while no page is open.
    val listBody = remember { FocusRequester() }
    var shellFocused by remember { mutableStateOf(false) }
    var contentFocused by remember { mutableStateOf(false) }
    // When the focus last left the pages: the system hands it to the first button the moment the focused
    // row goes with its page, so a page change right after it still counts as made from the pages.
    val contentLeft = remember { longArrayOf(0L) }
    // The playlists' + floats where no row leads: Right from the page, with nothing further right, lands on it.
    val createFocus = remember { FocusRequester() }
    LaunchedEffect(browse.section, browse.rootId, browse.details.lastOrNull(), libraryPage, moreStack.size, moreDestination) {
        val fromPages = contentFocused || android.os.SystemClock.uptimeMillis() - contentLeft[0] < 200
        if (inputMode.inputMode != androidx.compose.ui.input.InputMode.Keyboard || shellFocused && !fromPages) return@LaunchedEffect
        // The page's rows may still be loading: ask until something in it takes the focus.
        repeat(40) {
            withFrameNanos { }
            val body = if (splitShown && browse.details.isEmpty() || settingsPanes && moreDestination == MoreDestination.Root) listBody else pageBody
            if (runCatching { body.requestFocus() }.getOrDefault(false)) return@LaunchedEffect
        }
    }
    ModalNavigationDrawer(drawerContent = {
        // Closed, it sits beside the screen with its rows still in the tree: a D-pad must not walk into it.
        ModalDrawerSheet(Modifier.width(326.dp).focusRequester(drawerFocus).onFocusChanged { drawerFocused = it.hasFocus }
            .focusProperties { onEnter = { if (drawer.isClosed) cancelFocusChange() } }.focusGroup()) {
            Sidebar(model, browse, player, pinsPage, sidebarActions, openPage)
        }
    }, drawerState = drawer, gesturesEnabled = drawer.isOpen) {
    // The Surface gives the shell its background and its text colour. Under the open player or sidebar it
    // takes no focus: a D-pad stays in what is open.
    Surface(Modifier.fillMaxSize().onFocusChanged { shellFocused = it.hasFocus }.focusProperties { onEnter = { if (fullPlayer || drawer.isOpen) cancelFocusChange() } }.focusGroup(),
        color = MaterialTheme.colorScheme.background) {
    CompositionLocalProvider(LocalToolIconSize provides if (tablet) 20.dp else 24.dp) {
    // Under the open Actions panel the shell takes no focus either: a D-pad stays in the panel.
    Row(Modifier.fillMaxSize().focusProperties { onEnter = { if (panel.open) cancelFocusChange() } }.focusGroup()) {
        when (width) {
            ShellWidth.Tv -> TvRail(tab, ::selectTab, browse.section == AppSection.More, panel) { openMore(MoreDestination.Root) }
            ShellWidth.Medium, ShellWidth.Expanded -> if (compactSidebar) SidebarRail(browse, player, pinsPage,
                { if (width == ShellWidth.Medium) scope.launch { drawer.open() } else preferences.changeSidebarCompact(false) }, ::selectRoute,
                { selectTab(ShellTab.Search) }, ::openSaved, sidebarActions.saved, openPage, ::openMore, panel)
            else PermanentDrawerSheet(Modifier.width(if (sidePlayer) 276.dp else 300.dp).statusBarsPadding()) {
                val withSearch = remember(sidebarActions) {
                    SidebarActions(sidebarActions.route, sidebarActions.saved, sidebarActions.more, sidebarActions.addSource) { selectTab(ShellTab.Search) }
                }
                Sidebar(model, browse, player, pinsPage, withSearch, openPage, Modifier.weight(1f),
                    dock = if (sidePlayer && hasMedia) { {
                        SidebarPlayer(player, { fullPlayer = true }, { outputs = true })
                    } } else null,
                    // A short, wide screen keeps the sidebar that holds its player.
                    collapse = if (sidePlayer) null else { { preferences.changeSidebarCompact(true) } }, panel = panel)
            }
            ShellWidth.Phone -> {}
        }
    CompositionLocalProvider(app.rufin.rufin.ui.LocalPageBody provides pageBody) {
    BoxWithConstraints(Modifier.weight(1f).fillMaxHeight().onFocusChanged {
        if (contentFocused && !it.hasFocus) contentLeft[0] = android.os.SystemClock.uptimeMillis()
        contentFocused = it.hasFocus
    }) {
        val paneWidth = maxWidth
        // On large screens (a foldable from 640 dp, a tablet) a route that lists pages shows them as slim
        // rows on the left and the page picked from them on the right, empty until one is picked. That is
        // the default there; with Grid picked for the route it is a grid in one pane, and a page opens over
        // it, as on phones.
        val rootRoute = browse.routes.firstOrNull { it.id == browse.rootId }
        val rootPage = rootPages[browse.rootId]
        val split = paneWidth >= 556.dp && window.height >= 480.dp && browse.section == AppSection.Browse && !libraryPage &&
            rootRoute?.route?.listsPages == true && (rootPage?.options?.displaySettings ?: rootPage?.displaySettings)?.gridPicked != true
        // Settings on a large screen keeps its list beside the page opened from it, as a route that lists
        // pages does; the Listening overview, and a new release's notes, are pages of their own.
        val settingsSplit = paneWidth >= 556.dp && window.height >= 480.dp && browse.section == AppSection.More &&
            moreDestination.section == MoreDestination.Root && !releaseOpened
        SideEffect { splitShown = split; settingsPanes = settingsSplit }
        val listWidth = (paneWidth * .4f).coerceIn(236.dp, 360.dp)
        // The dock stands on the system's navigation bar, and the pages run under both.
        CompositionLocalProvider(LocalPlayerBottomPadding provides dockHeight + WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding(),
            LocalTinyScreen provides tiny,
            LocalSelectMode provides select) {
        // The route roots carry this bar, so it moves with its page instead of shifting the page beside it.
        // In Settings it is the bar of `page`: the open one, or the list's own beside it.
        val moreBar: @Composable (MoreDestination) -> Unit = { page ->
            // Beside the list a page needs no way back to it, nor the sidebar's ☰.
            val beside = settingsSplit && page != MoreDestination.Root
            ShellTopBar(browse, page, if (page == MoreDestination.Integration) integration?.name.orEmpty() else translate(page.title),
                rootRoute?.title, searchExpanded, searchFocus, tabs && !beside,
                underLibrary || browse.section == AppSection.More && page != MoreDestination.Root && !(beside && moreStack.size <= 2), !split,
                settingsQuery.takeIf { settingsRoot && settingsSearching },
                onSettingsSearch = { if (settingsSearching) { settingsSearching = false; leaveInput() } else { settingsQuery.clearText(); settingsSearching = true; focusSearch++ } },
                onMenu = { scope.launch { drawer.open() } },
                onBack = {
                    if (underLibrary) selectTab(ShellTab.Library)
                    else if (releaseOpened) leaveRelease()
                    else if (moreStack.size > 1) moreStack = moreStack.dropLast(1)
                    else selectTab(ShellTab.Home)
                },
                onSearch = { if (searchExpanded) leaveInput() else { searchExpanded = true; focusSearch++ } },
                onSubmit = { if (browse.section == AppSection.Search) browse.submitSearch(); leaveInput() },
                onExpand = { searchExpanded = true }) {
                if (width == ShellWidth.Tv && hasMedia) NowPlayingChip(player) { fullPlayer = true }
                if (browse.section == AppSection.More && page == MoreDestination.Logs) {
                    PlayerIconButton("rufin-edit-copy-symbolic", "Copy", { model.copyDiagnosticLog() }, enabled = model.ready)
                    if (picker) PlayerIconButton("rufin-document-save-symbolic", "Save", onSaveLog, enabled = model.ready)
                    PlayerIconButton("rufin-share-symbolic", "Share", { model.shareDiagnosticLog() }, enabled = model.ready)
                }
                if (browse.section == AppSection.More && page == MoreDestination.Theme && picker) {
                    IconButton({ importTheme.launch(arrayOf("*/*")) }, enabled = preferences.state != null) {
                        RufinIcon("rufin-document-open-symbolic", translate("Import theme"))
                    }
                }
                // What makes a playlist is the + floating over the list.
                if (browse.section == AppSection.Browse && playlistList)
                    PlayerIconButton("rufin-selection-mode-symbolic", "Select", { select.route = (if (split) rootPage else browse.visiblePage)?.location?.route })
                // The Radio page has nothing to sort or lay out: its bar ends with Select, as Saved's, Add Station and
                // Customize display.
                if (browse.section == AppSection.Browse && rootRoute?.route is Route.Radio) {
                    PlayerIconButton("rufin-document-edit-symbolic", "Select", { radio.selecting = !radio.selecting }, selected = radio.selecting)
                    PlayerIconButton("rufin-list-add-symbolic", "Add Station", { radio.adding = true })
                    PlayerIconButton("rufin-sliders-2-symbolic", "Customize display", { radio.customizing = true })
                }
                // Beside an opened page the bar is still its list's.
                else if (browse.section == AppSection.Browse) PlayerIconButton("rufin-filter-symbolic", "Customize",
                    { sortPage = if (split) rootPage else browse.visiblePage; sort = true })
                if (browse.section == AppSection.Pins) PlayerIconButton("rufin-document-edit-symbolic", "Select",
                    { pinSelection = if (pinSelection == null) emptySet() else null }, selected = pinSelection != null)
                // Beside an opened page, that page's bar is the one at the window's edge.
                if (!split && !(settingsSplit && page == MoreDestination.Root)) queueToggle()
            }
        }
        val shellBar: @Composable () -> Unit = { moreBar(moreDestination) }
        // Home's bar is clear over the band at rest. Once the page moves under it, it draws the band where the
        // band stood, unchanged to the eye, so the cover never passes behind its text; past the band it fades
        // to the page's colour.
        val homeBand = remember { mutableStateOf<HomeBandLook?>(null) }
        val overBand = homeOffset <= with(density) { 160.dp.toPx() }
        val homeBar by animateColorAsState(if (overBand) Color.Transparent else MaterialTheme.colorScheme.surface, label = "homeBar")
        Column(Modifier.fillMaxSize()) {
            if (browse.section != AppSection.Browse && !settingsSplit) shellBar()
            val refreshState = rememberPullToRefreshState()
            // A pull is a touch gesture: a D-pad's scrolling would drag the spinner out and leave it there.
            val touch = inputMode.inputMode == androidx.compose.ui.input.InputMode.Touch
            // A pull rescans the source, so only Home takes one; on detail pages a pull shows the Find field.
            val canRefresh = model.ready && model.sources?.selectedSourceId != null &&
                browse.section == AppSection.Browse && browse.rootId == "Home" && !browse.detail && !fullPlayer
            Box(Modifier.weight(1f).nestedScroll(dockScroll).nestedScroll(homeScroll).pullToRefresh(isRefreshing = false, state = refreshState,
                enabled = canRefresh && touch && !model.sourceBusy, onRefresh = model::refresh)) {
                // Each side of a transition shows the root it was composed for.
                val rootContent: @Composable (String, Boolean) -> Unit = { root, shown ->
                    CompositionLocalProvider(LocalOverlayBarHeight provides if (root == "Home") barHeight else 0.dp) {
                        Box(Modifier.fillMaxSize().pageBody(shown).onKeyEvent { event ->
                            playlistList && event.nativeKeyEvent.action == android.view.KeyEvent.ACTION_DOWN &&
                                event.nativeKeyEvent.keyCode == android.view.KeyEvent.KEYCODE_DPAD_RIGHT &&
                                (focusManager.moveFocus(FocusDirection.Right) || runCatching { createFocus.requestFocus() }.getOrDefault(false))
                        }) {
                        RootContent(model, browse, player, radio, root, rootPages, routeState, split, shown && !fullPlayer,
                            onMenu = { menu = it }, onPlaylist = { playlist = it }, onAddSource = { editSourceId = null; sources = true })
                        }
                    }
                }
                if (browse.section == AppSection.Browse) {
                    val top = browse.details.lastOrNull()
                    if (split) Row(Modifier.fillMaxSize()) {
                        CompositionLocalProvider(app.rufin.rufin.ui.LocalPageBody provides listBody) {
                        Column(Modifier.width(listWidth).fillMaxHeight()) {
                            shellBar()
                            // The list's filter, kept in view over it.
                            browse.optionsFor(browse.rootId).let { options ->
                                SearchField(options.filter,
                                    Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 8.dp))
                            }
                            Box(Modifier.weight(1f)) {
                                CompositionLocalProvider(LocalSelectedRoute provides browse.details.firstOrNull()?.route, LocalListPane provides true) {
                                    rootContent(browse.rootId, true)
                                }
                            }
                        }
                        }
                        VerticalDivider()
                        // Empty until a row is picked.
                        Surface(Modifier.weight(1f).fillMaxHeight()) {
                            if (top != null) DetailPane(model, browse, player, top, browse.details.size, detailPages[top], detailState, barHeight,
                                !fullPlayer, { menu = it }, { playlist = it }, { sortPage = it; sort = true }, beside = true, trailing = queueToggle)
                            else Box(Modifier.fillMaxWidth().statusBarsPadding().height(56.dp).padding(horizontal = 4.dp),
                                contentAlignment = Alignment.CenterEnd) { queueToggle() }
                        }
                    } else {
                    val destination = BrowseDestination(browse.rootId, browse.details.size, top, libraryPage,
                        browse.details.size + if (underLibrary || tabs && browse.detail && browse.rootId != "Home") 1 else 0)
                    val navigation = remember { androidx.compose.animation.core.SeekableTransitionState(destination) }
                    // Back by gesture follows the finger: the page shrinks over the one it returns to, then leaves it
                    // or springs back.
                    var swiped by remember { mutableStateOf(false) }
                    LaunchedEffect(destination) { navigation.animateTo(destination); swiped = false }
                    androidx.activity.compose.PredictiveBackHandler(browse.detail && !drawer.isOpen && !searchExpanded && !reduceMotion) { progress ->
                        val rest = browse.details.dropLast(1)
                        val library = tabs && libraryOpen && rest.isEmpty()
                        val under = tabs && !library && rest.isEmpty() && browse.rootId != "Home"
                        val before = BrowseDestination(browse.rootId, rest.size, rest.lastOrNull(), library,
                            rest.size + if (under || tabs && rest.isNotEmpty() && browse.rootId != "Home") 1 else 0)
                        try {
                            // Back's button gives no progress: it changes the page as any other way back does.
                            progress.collect { event -> swiped = true; navigation.seekTo(event.progress * .3f, before) }
                            browse.back()
                        } catch (cancelled: kotlinx.coroutines.CancellationException) {
                            // The system has walked the swipe back to its start by now: animating there would play
                            // the page change out and in again.
                            scope.launch { navigation.snapTo(destination); swiped = false }
                            throw cancelled
                        }
                    }
                    androidx.compose.animation.SharedTransitionLayout(Modifier.fillMaxSize()) {
                    androidx.compose.animation.core.rememberTransition(navigation, label = "libraryNavigation").AnimatedContent(
                        modifier = Modifier.fillMaxSize(),
                        transitionSpec = {
                            if (swiped) (androidx.compose.animation.scaleIn(tween(300, easing = androidx.compose.animation.core.LinearEasing), initialScale = .96f) +
                                fadeIn(tween(300, easing = androidx.compose.animation.core.LinearEasing), initialAlpha = .35f)).togetherWith(
                                androidx.compose.animation.scaleOut(tween(90, easing = androidx.compose.animation.core.LinearEasing), targetScale = .9f) +
                                    androidx.compose.animation.slideOutHorizontally(tween(210, delayMillis = 90)) { it }).apply { targetContentZIndex = -1f }
                            else if (initialState.level == targetState.level && targetState.depth == 0)
                                fadeIn(tween(if (reduceMotion) 0 else 180)) togetherWith fadeOut(tween(if (reduceMotion) 0 else 180))
                            else pageMotion(targetState.level > initialState.level, reduceMotion)
                        }, contentKey = { it.location ?: if (it.library) "Library" else it.root },
                    ) { visible ->
                        // The tapped tile's cover is the opened page's: it travels between them. A page swiped away
                        // keeps its cover, as it leaves whole under the finger.
                        val travel = remember(this@SharedTransitionLayout, this, browse.openedFrom) {
                            app.rufin.rufin.ui.CoverTravel(this@SharedTransitionLayout, this, browse.openedFrom)
                        }
                        CompositionLocalProvider(app.rufin.rufin.ui.LocalCoverTravel provides travel.takeIf { !swiped },
                            app.rufin.rufin.ui.LocalCoverArrival provides browse.arrival) {
                        Box(Modifier.fillMaxSize().then(if (swiped && transition.targetState == androidx.compose.animation.EnterExitState.PostExit)
                            Modifier.clip(RoundedCornerShape(28.dp)) else Modifier)) {
                        val location = visible.location
                        val shown = visible.root == browse.rootId
                        if (visible.library) Column(Modifier.fillMaxSize()) {
                            // The page's own colour: the tiles are the only thing set apart on it.
                            OverlayBar(MaterialTheme.colorScheme.background) {
                                PlayerIconButton("rufin-open-menu-symbolic", "Open sidebar", { scope.launch { drawer.open() } })
                                Text(label("Library"), Modifier.weight(1f).padding(start = 2.dp), maxLines = 1,
                                    style = MaterialTheme.typography.titleLarge)
                                if (width == ShellWidth.Tv && hasMedia) NowPlayingChip(player) { fullPlayer = true }
                                PlayerIconButton("rufin-sliders-2-symbolic", "Customization", { openMore(MoreDestination.Customization) })
                            }
                            Box(Modifier.pageBody(libraryPage)) {
                                LibraryRoutes(libraryRoutes, ::selectRoute, { openMore(MoreDestination.Customization) }, model, browse, player,
                                    pinsPage, pinSelection, { pinSelection = it }, ::openSaved) { menu = it }
                            }
                        }
                        else if (location != null) DetailPane(model, browse, player, location, visible.depth, detailPages[location] ?: leftPages[location], detailState, barHeight,
                            !fullPlayer && browse.details.lastOrNull() === location, { menu = it }, { playlist = it }, { sortPage = it; sort = true },
                            settled = transition.currentState == transition.targetState, trailing = queueToggle)
                        else if (visible.root == "Home") Box(Modifier.fillMaxSize()) {
                            CompositionLocalProvider(LocalHomeBand provides homeBand) { rootContent(visible.root, shown) }
                            OverlayBar(homeBar, onBand = overBand, modifier = Modifier.drawBehind {
                                if (homeOffset > 0f) homeBand.value?.let { band -> drawBand(band.stops, band.size) }
                            }) {
                                if (tabs) PlayerIconButton("rufin-open-menu-symbolic", "Open sidebar", { scope.launch { drawer.open() } })
                                Text(label("Home"), Modifier.weight(1f).padding(start = if (tabs) 2.dp else 16.dp), maxLines = 1,
                                    style = MaterialTheme.typography.titleLarge)
                                if (width == ShellWidth.Tv && hasMedia) NowPlayingChip(player) { fullPlayer = true }
                                queueToggle()
                            }
                        } else Column(Modifier.fillMaxSize()) {
                            shellBar()
                            Box(Modifier.weight(1f)) { rootContent(visible.root, shown) }
                        }
                        }
                        }
                    } }
                    }
                } else Box(Modifier.fillMaxSize().pageBody(!settingsSplit)) {
                    when (browse.section) {
                        AppSection.More -> routeState.SaveableStateProvider("section:More") {
                            MoreContent(model, preferences, player, browse, moreDestination, { destination ->
                                    // Beside the list, a page picked from it takes the place of the one that was open.
                                    moreStack = if (settingsSplit && destination.parent == MoreDestination.Root)
                                        listOf(MoreDestination.Root, destination) else moreStack + destination
                                },
                                integration, { page ->
                                    integration = page
                                    if (moreDestination != MoreDestination.Integration) moreStack = moreStack + MoreDestination.Integration
                                }, { if (moreStack.size > 1) moreStack = moreStack.dropLast(1) },
                                onAddSource = { editSourceId = null; sources = true }, onEditSource = { editSourceId = it; sources = true },
                                onOpen = onOpen, onOutput = { outputs = true }, navigationDepth = moreStack.size, highlight = settingsHighlight,
                                settingsQuery = settingsQuery.text.toString().takeIf { settingsRoot && settingsSearching }, openSearchResult = { item ->
                                    settingsSearching = false
                                    leaveInput()
                                    item.integration?.let { integration = it }
                                    moreStack = generateSequence(item.destination) { it.parent }.toList().reversed()
                                }, panes = if (settingsSplit) { { list, page ->
                                    Row(Modifier.fillMaxSize()) {
                                        // The list is a body of its own, as a route's is beside its page.
                                        CompositionLocalProvider(app.rufin.rufin.ui.LocalPageBody provides listBody) {
                                        Column(Modifier.width(listWidth.coerceAtMost(320.dp)).fillMaxHeight()) {
                                            moreBar(MoreDestination.Root)
                                            Box(Modifier.weight(1f).pageBody()) { list() }
                                        }
                                        }
                                        VerticalDivider()
                                        Column(Modifier.weight(1f).fillMaxHeight()) {
                                            // Empty until a row is picked.
                                            if (moreDestination == MoreDestination.Root) Box(Modifier.fillMaxWidth().statusBarsPadding().height(56.dp)
                                                .padding(horizontal = 4.dp), contentAlignment = Alignment.CenterEnd) { queueToggle() }
                                            else moreBar(moreDestination)
                                            Box(Modifier.weight(1f).pageBody()) { page() }
                                        }
                                    }
                                } } else null)
                        }
                        AppSection.Search -> SearchContent(model, preferences, browse, player, { menu = it }, { playlist = it }, {})
                        AppSection.Pins -> routeState.SaveableStateProvider("section:Pins") {
                            PinsContent(model, browse, player, pinsPage, pinSelection) { pinSelection = it }
                        }
                        AppSection.Browse -> {}
                    }
                }
                // The spinner follows the pull only; the refresh's progress is the toast's.
                if (canRefresh && touch) PullToRefreshDefaults.Indicator(state = refreshState, isRefreshing = false,
                    modifier = Modifier.align(Alignment.TopCenter).padding(top = barHeight))
            }
        }
        }
        // What makes a playlist floats over the playlists' list, clear of the mini player. In Select the
        // list's own bar acts on it.
        androidx.compose.animation.AnimatedVisibility(browse.section == AppSection.Browse && playlistList && !libraryPage && (split || !browse.detail) && select.route == null,
            Modifier.align(Alignment.BottomStart).width(if (split) listWidth else paneWidth).navigationBarsPadding()
                .padding(end = 16.dp, bottom = dockHeight + 16.dp),
            enter = fadeIn(tween(if (reduceMotion) 0 else 180)), exit = fadeOut(tween(if (reduceMotion) 0 else 180))) {
            PlaylistCreateButton(listOfNotNull(
                CreateAction("rufin-document-open-symbolic", "Import Playlist") {
                    importPlaylist.launch(Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*")
                        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION))
                }.takeIf { !smartPlaylistList && picker },
                CreateAction("rufin-folder-new-symbolic", "New folder") { createFolder = true }.takeIf { playlistFolder == null },
                CreateAction("rufin-list-add-symbolic", if (smartPlaylistList) "New Smart Playlist" else "New Playlist") {
                    if (smartPlaylistList) createSmartPlaylist = true else createPlaylist = true
                }), createFocus, Modifier.fillMaxWidth())
        }
        Box(Modifier.align(Alignment.BottomCenter)) {
            if (phone) PhoneDock(tab, docked, hasMedia, player, panel, ::selectTab, { docked = false },
                { fullPlayer = true }, { outputs = true }, onReveal, onRevealEnd)
            else if (width == ShellWidth.Medium && hasMedia) MiniPlayer(player, { fullPlayer = true }, { outputs = true },
                Modifier.navigationBarsPadding().padding(start = 16.dp, end = 16.dp, bottom = 8.dp), onReveal = onReveal, onRevealEnd = onRevealEnd)
            // Centred on the page and no wider than it needs: a player, not a bar.
            else if (tablet && hasMedia) CompositionLocalProvider(LocalToolIconSize provides 24.dp) {
                MiniPlayer(player, { fullPlayer = true }, { outputs = true },
                    Modifier.navigationBarsPadding().padding(start = 20.dp, end = 20.dp, bottom = 16.dp).widthIn(max = 640.dp),
                    onReveal = onReveal, onRevealEnd = onRevealEnd, floating = true)
            }
        }
    }
    }
    if (tablet && queuePanel) {
        VerticalDivider()
        PlayerQueue(player, Modifier.width(280.dp).fillMaxHeight().statusBarsPadding(),
            onAutoDjSettings = { openMore(MoreDestination.Playback) },
            onNavigate = { route, title, _ -> browse.section = AppSection.Browse; browse.openRoute(route, title) })
    }
    }
    // Over the shell: from a phone's bottom bar, or beside the Actions button of a rail or of the sidebar.
    ActionsPanel(panel, model, player, phone,
        start = when { phone -> 0.dp; width == ShellWidth.Tv -> 80.dp; compactSidebar -> 84.dp; sidePlayer -> 276.dp; else -> 300.dp },
        bottom = when { width == ShellWidth.Tv || compactSidebar -> 76.dp; sidePlayer -> 16.dp; else -> 104.dp },
        onMix = { mix = true }, onSleepTimer = { sleepTimer = true }, onConnect = { openMore(MoreDestination.Connect) })
    }
    }
    }
    }
    // A cover on its way from a search result to the page it opened, over the shell.
    browse.arrival?.let { arrival -> key(arrival) { app.rufin.rufin.ui.ArrivingCover(arrival, player) } }
    // The mini player is under the player from when it opens until it starts to close.
    SideEffect { player.pictures.covered = fullPlayer }
    // The player slides over the page, which stays still and is shaded as far as the player is up.
    if (fullPlayer || playerUp) {
        val scrim = MaterialTheme.colorScheme.scrim
        Box(Modifier.fillMaxSize().drawBehind { drawRect(scrim, alpha = .65f * reveal.value) })
        Box(Modifier.fillMaxSize().graphicsLayer {
            translationY = (1f - reveal.value) * size.height
            // Rounded at the top while it moves, square once up.
            if (reveal.value < 1f) { shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp); clip = true }
        }.focusGroup()) {
            CompositionLocalProvider(app.rufin.rufin.player.LocalPlayerEntryFocus provides playerFocus) {
            PlayerScreen(player, preferences, onSettings = { destination -> fullPlayer = false; openMore(destination) }, onNavigate = { route, title, _ ->
                fullPlayer = false
                browse.section = AppSection.Browse
                browse.openRoute(route, title)
            }, onMore = openPlayerMenu, onRadio = { fullPlayer = false; selectRoute("Radio") }, tiny = tiny, onPull = onReveal, onPullEnd = { close -> settlePlayer(!close) }) { fullPlayer = false }
            }
        }
    }
    // A video's picture over the whole screen, and alone in a picture-in-picture window.
    // The picture-in-picture window never shows the app's own screen.
    if (player.pictures.fullscreen || app.rufin.rufin.player.PictureInPicture.shown) app.rufin.rufin.player.VideoFullscreen(player)
    app.rufin.rufin.player.PictureShownState(player)
    app.rufin.rufin.player.PictureInPictureState(player)
    if (outputs) PlayerOutputSheet(player) { outputs = false }
    if (sort) BrowseSortSheet(browse, player, { sort = false }, sortPage, beside = splitShown && sortPage != null && sortPage === rootPages[browse.rootId])
    if (mix) MixSheet(model, browse) { mix = false }
    app.rufin.rufin.room.RoomInviteDialog(model.room)
    app.rufin.rufin.room.RoomRequestDialog(model.room)
    LaunchedEffect(model.room.chatAsked) { if (model.room.chatAsked) fullPlayer = true }
    if (model.room.sheet) app.rufin.rufin.room.RoomsSheet(model, onRelay = {
        model.room.sheet = false
        fullPlayer = false
        integration = relayPage()
        openMore(MoreDestination.Integration)
    }) { model.room.sheet = false }
    if (sleepTimer) SleepTimerSheet(player) { sleepTimer = false }
    (playerMenu ?: menu)?.let { item ->
        val close = { menu = null; playerMenu = null }
        // A track listed on a writable playlist's page leaves it from its menu.
        val listedIn = item.row.track?.entry?.let { browse.shownPages.lastOrNull { page -> item.view != null && page.pageView === item.view } }
            ?.takeIf { playerMenu == null && it.summary?.row?.playlist?.writable == true }
        val listedRoute = listedIn?.location?.route as? Route.PlaylistDetail
        BrowseMenuSheet(model, browse, item, player, close, { playlist = item; close() }, { metadata = item; close() },
            onRemoveFromPlaylist = listedRoute?.let { route -> translate("Remove from Playlist") to { model.runAction {
                val library = browse.library ?: return@runAction
                item.view?.rowsSelection(listOf(app.rufin.rufin.core.AndroidRowRange(item.index, item.index + 1UL)))?.use { selection ->
                    app.rufin.rufin.browse.removeFromPlaylist(model, library, route.v1, listedIn.summary?.row?.title ?: listedIn.location.title, selection)
                }
            }; close() } } ?: playerMenu?.let { player.currentRow }?.let { row ->
                remember(row) { app.rufin.rufin.browse.queuedPlaylistRemoval(model, row) }
                    ?.let { (label, remove) -> label to { remove(); close() } }
            },
            onNavigate = { route, title, _ -> fullPlayer = false; browse.section = AppSection.Browse; browse.openRoute(route, title) },
            top = if (playerMenu == null) null else { {
                PlayerMenuActions(player, onMix = { close(); mix = true }, onSleepTimer = { close(); sleepTimer = true },
                    onAutoDjSettings = { close(); fullPlayer = false; openMore(MoreDestination.Playback) })
            } })
    }
    playlist?.let { item -> PlaylistPickerSheet(model, browse, item, player) { playlist = null } }
    sharing?.let { (item, share) -> BrowseShareSheet(player, item, share) { sharing = null } }
    if (createPlaylist) PlaylistCreateSheet(model, { createPlaylist = false }) { name, sourceId, public ->
        app.rufin.rufin.shared.library.MemberSelection.fromUris(emptyList()).use { selection ->
            val source = model.sourceOwner ?: return@PlaylistCreateSheet
            app.rufin.rufin.shared.rufin_core.createPlaylist(source, sourceId, name, selection, public)?.let { created ->
                playlistFolder?.let { folder ->
                    created.playlistKey?.let { key -> addToPlaylistFolder(source,
                        listOf(app.rufin.rufin.shared.library.PlaylistFolderMember.Playlist(key)), folder.key) }
                }
                created.settingsError?.let { error(it) }
            }
        }
        createPlaylist = false
    }
    if (createFolder) PlaylistFolderNameDialog(model, { createFolder = false })
    if (createSmartPlaylist) SmartPlaylistEditor(model, browse, { createSmartPlaylist = false }, folder = playlistFolder?.key)
    metadata?.row?.metadataItem?.let { item -> MetadataEditorScreen(model, item) { metadata = null } }
    if (metadata == null && menu == null && playlist == null && !createPlaylist && !createFolder && !createSmartPlaylist && !sources && !outputs && !sort && !mix) {
        ConnectPairingPrompt(model) { openMore(MoreDestination.Connect) }
    }
    if (sources) Dialog(onDismissRequest = { model.closeSourceSetup(); sources = false },
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        val close = { model.closeSourceSetup(); sources = false }
        // Greets while there is no source; the pages keep it once the first one is being added.
        val welcome = remember(sources) {
            if (editSourceId != null || model.sources?.sources?.isEmpty() != true) null
            else SourceWelcome(preferences, player, importBackup = { close(); openMore(MoreDestination.Backups) },
                join = { device -> close(); openMore(MoreDestination.Connect); model.connect.join(device) })
        }
        SourceSetupScreen(model, close, editSourceId, welcome = welcome)
    }
    }
}

/** Flip covers and other tiny screens: one-column lists. */
internal val LocalTinyScreen = compositionLocalOf { false }

/** The top bar of route roots, Search, Saved and the pages the sidebar's rail opens: route tools live here. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ShellTopBar(browse: BrowseConnection, more: MoreDestination, moreTitle: String,
    /** The route's own name. */
    route: String?, searchExpanded: Boolean, searchFocus: FocusRequester,
    /** ☰ opens the sidebar where none is docked. */
    menu: Boolean,
    /** A page opened from the Library page, or a page of Settings: ← returns from it. */
    back: Boolean,
    /** The route's filter opens in the bar, unless its pane keeps a field of its own. */
    search: Boolean,
    /** What Settings' root searches for, while its search is open; null elsewhere. */
    settingsQuery: TextFieldState?,
    onMenu: () -> Unit, onBack: () -> Unit, onSearch: () -> Unit, onSettingsSearch: () -> Unit, onSubmit: () -> Unit, onExpand: () -> Unit,
    actions: @Composable RowScope.() -> Unit,
) {
    val searching = browse.section == AppSection.Search
    // The bar filters its route, whichever page is open beside it.
    val options = browse.optionsFor(browse.rootId)
    val settingsRoot = browse.section == AppSection.More && more == MoreDestination.Root
    TopAppBar(modifier = Modifier.pageBar(), expandedHeight = 56.dp, navigationIcon = {
        when {
            back -> PlayerIconButton("rufin-go-previous-symbolic", "Back", onBack)
            menu -> PlayerIconButton("rufin-open-menu-symbolic", "Open sidebar", onMenu)
        }
    }, title = {
        if (settingsRoot && settingsQuery != null) BarSearchField(settingsQuery, translate("Search preferences"),
            Modifier.focusRequester(searchFocus), onSubmit)
        else if (searchExpanded || searching) BarSearchField(if (searching) browse.searchQuery else options.filter,
            translate(if (searching) "Search everything" else "Search"),
            Modifier.focusRequester(searchFocus).onFocusChanged { if (it.isFocused) onExpand() }, onSubmit)
        else Text(when (browse.section) {
            AppSection.Browse -> route ?: translate("Library")
            AppSection.Search -> translate("Search")
            AppSection.Pins -> translate("Saved")
            AppSection.More -> moreTitle
        }, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleLarge)
    }, actions = {
        if (browse.section == AppSection.Browse && search) PlayerIconButton(if (searchExpanded) "rufin-window-close-symbolic" else "rufin-search-symbolic",
            if (searchExpanded) "Close" else "Search", onSearch)
        if (settingsRoot) PlayerIconButton(if (settingsQuery != null) "rufin-window-close-symbolic" else "rufin-search-symbolic",
            if (settingsQuery != null) "Close" else "Search", onSettingsSearch)
        actions()
    })
}

/** The bar's text field, in place of its title: [placeholder] until something is typed. */
@Composable
private fun BarSearchField(state: TextFieldState, placeholder: String, modifier: Modifier, submit: () -> Unit) {
    BasicTextField(state, modifier.fillMaxWidth(),
        lineLimits = TextFieldLineLimits.SingleLine, textStyle = MaterialTheme.typography.titleMedium.copy(color = MaterialTheme.colorScheme.onSurface),
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary), keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        onKeyboardAction = { submit() },
        decorator = { input -> Box(Modifier.padding(horizontal = 8.dp, vertical = 8.dp)) {
            if (state.text.isBlank()) Text(placeholder, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            input()
        } })
}

/** A route's own page: Home, or one the sidebar or the Library page opened. */
@Composable
private fun RootContent(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection, radio: RadioState, root: String,
    pages: Map<String, BrowsePage>, routeState: androidx.compose.runtime.saveable.SaveableStateHolder,
    /** The list of a split view: a row opens its page beside the list, in place of the page open there. */
    beside: Boolean, active: Boolean,
    onMenu: (BrowseItem) -> Unit, onPlaylist: (BrowseItem) -> Unit, onAddSource: () -> Unit,
) {
    if (browse.library == null) {
        PageLoading(shape = if (root == "Home") app.rufin.rufin.ui.PageShape.Home else app.rufin.rufin.ui.PageShape.Rows)
        return
    }
    if (model.sources?.sources?.isEmpty() == true && root !in listOf("History", "Playlists", "SmartPlaylists", "Radio")) {
        Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            RufinIcon("rufin-library-symbolic", null, Modifier.size(48.dp))
            Text(translate("No sources configured"), Modifier.padding(16.dp), style = MaterialTheme.typography.titleMedium)
            Button(onAddSource) { Text(translate("Add Source")) }
        }
        return
    }
    val page: @Composable (AndroidRouteDescriptor, Boolean) -> Unit = { route, shown ->
        val options = remember(route.id) { browse.optionsFor(route.id) }
        val location = remember(route.id, route.route) { BrowseLocation(route.route, route.title, options) }
        routeState.SaveableStateProvider(route.id) {
            if (route.route is Route.Radio) RadioContent(model, player, radio, options.filter.text.toString()) { options.filter.clearText() }
            else if (beside) BrowsePageContent(model, browse, player, location, options, shown, onMenu, onPlaylist, {}, owner = pages[route.id],
                visible = !browse.detail, onOpen = { item -> if (item.row.route != null) browse.chooseRoot(browse.rootId); browse.open(item) })
            else BrowsePageContent(model, browse, player, location, options, shown, onMenu, onPlaylist, {}, owner = pages[route.id])
        }
    }
    browse.routes.firstOrNull { it.id == root }?.let { page(it, active) }
}

/** The Library tab's page: the configured routes in their order, as Home's Quick mix tiles, then the saved
 *  entries as a section, in one block of the tiles' fill. A route opens over the page; with none configured
 *  and nothing saved it leads to where the routes are picked. */
@Composable
private fun LibraryRoutes(routes: List<AndroidRouteDescriptor>, onSelect: (String) -> Unit, onRoutes: () -> Unit,
    model: RufinConnection, browse: BrowseConnection, player: PlayerConnection, saved: BrowsePage,
    /** The pins picked in the section's Select; null outside it. */
    picked: Set<SidebarPin>?, onPicked: (Set<SidebarPin>?) -> Unit,
    onSaved: () -> Unit, onMenu: (BrowseItem) -> Unit) {
    val rows = saved.pages.collectAsLazyPagingItems()
    if (routes.isEmpty() && rows.itemCount == 0) {
        Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            RufinIcon("rufin-library-symbolic", null, Modifier.size(48.dp), MaterialTheme.colorScheme.onSurfaceVariant)
            TextButton(onRoutes) { Text(translate("Library")) }
        }
        return
    }
    if (picked != null) BackHandler { onPicked(null) }
    val pins = rows.itemSnapshotList.items.mapNotNull { it.row.pin }
    val fill = MaterialTheme.colorScheme.onSurface.copy(alpha = .05f)
    // Home's Quick mix tiles, at their sizes; each keeps its gap under it, so the saved rows can join into
    // one block.
    LazyVerticalGrid(GridCells.Adaptive(156.dp), Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 8.dp,
            bottom = 16.dp + LocalPlayerBottomPadding.current),
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        items(routes, key = { it.id }) { route ->
            GlyphTile(route.iconName, route.title, Modifier.fillMaxWidth().padding(bottom = 8.dp), { onSelect(route.id) })
        }
        if (rows.itemCount > 0) item(key = "saved:heading", span = { GridItemSpan(maxLineSpan) }) {
            if (picked != null) PinSelectBar(browse, pins, picked, onPicked) else PinsHeading(onSaved) { onPicked(emptySet()) }
        }
        items(rows.itemCount, key = rows.itemKey { "saved:${it.row.pin}" }, span = { GridItemSpan(maxLineSpan) }) { index ->
            val first = if (index == 0) 12.dp else 0.dp
            val last = if (index == rows.itemCount - 1) 12.dp else 0.dp
            Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(first, first, last, last)).background(fill)
                .padding(top = first / 3, bottom = last / 3)) {
                val item = rows[index]
                if (item == null) Spacer(Modifier.height(64.dp))
                else PinRow(model, browse, player, saved, item, index, pins, picked, onPicked, onMenu, clear = true)
            }
        }
    }
}

/** A TV's focus rail: the tabs, and Actions and Settings at its foot. While the Actions panel is open it
 *  alone is marked. */
@Composable
private fun TvRail(tab: ShellTab?, onTab: (ShellTab) -> Unit, settings: Boolean, panel: ActionsState, onSettings: () -> Unit) {
    val entry: @Composable (String, Boolean, Modifier, () -> Unit, @Composable () -> Unit) -> Unit = { title, picked, modifier, onClick, icon ->
        Surface(onClick, modifier.size(48.dp).focusRing(CircleShape).semantics { contentDescription = translate(title) }, shape = CircleShape,
            color = if (picked) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent) {
            Box(contentAlignment = Alignment.Center) { icon() }
        }
    }
    Column(Modifier.fillMaxHeight().width(80.dp).systemBarsPadding().padding(vertical = 16.dp), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ShellTab.entries.forEach { shown ->
            entry(shown.title, tab == shown && !panel.open, Modifier, { onTab(shown) }) { RufinIcon(shown.icon, null, Modifier.size(24.dp)) }
        }
        Spacer(Modifier.weight(1f))
        entry("Actions", panel.open, Modifier.focusRequester(panel.button), { panel.open = !panel.open }) { ActionsIcon(panel) }
        entry("Settings", settings && !panel.open, Modifier, onSettings) { RufinIcon("rufin-preferences-system-symbolic", null, Modifier.size(24.dp)) }
    }
}

/** A detail page under its own bar: back and ⋯; a pull shows the Find field above the cover, and once the
 *  header scrolls away the bar takes the band's colour with the title and Play. */
@Composable
private fun DetailPane(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection, location: BrowseLocation,
    depth: Int, page: BrowsePage?, detailState: androidx.compose.runtime.saveable.SaveableStateHolder, barHeight: androidx.compose.ui.unit.Dp,
    active: Boolean, onMenu: (BrowseItem) -> Unit, onPlaylist: (BrowseItem) -> Unit, onCustomize: (BrowsePage) -> Unit,
    /** Beside its list: back only leaves a page opened from this one, and Find has a button, since a pull
     *  is a touch gesture. */
    beside: Boolean = false,
    /** Whether the page change that shows it has ended; while it runs, the page holds back what it read. */
    settled: Boolean = true,
    /** What ends the bar, after the page's own buttons. */
    trailing: @Composable () -> Unit = {},
) {
    val density = LocalDensity.current
    val state = remember(location) { DetailBarState() }
    val focus = remember { FocusRequester() }
    val scroll = remember(state) { object : NestedScrollConnection {
        override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
            state.offset = (state.offset - consumed.y).coerceAtLeast(0f)
            return Offset.Zero
        }
    } }
    LaunchedEffect(state.finding) { if (state.finding) focus.requestFocus() }
    val key = "$depth:${location.route}"
    // A folder's page lists entries under no header of its own: its bar is solid, names it, and the list
    // starts under it.
    val plain = location.route is Route.Folders || location.route is Route.PlaylistFolder
    val bandColor = remember(location) { mutableStateOf<Color?>(null) }
    DisposableEffect(location) { onDispose { if (location !in browse.details) detailState.removeState(key) } }
    Box(Modifier.fillMaxSize().nestedScroll(scroll)) {
        detailState.SaveableStateProvider(key) {
            Surface(Modifier.fillMaxSize().padding(top = if (plain) barHeight else 0.dp).pageBody(active)) {
                CompositionLocalProvider(LocalRowSwipes provides true, LocalOverlayBarHeight provides barHeight,
                    LocalDetailBand provides bandColor, LocalFinding provides state.finding,
                    LocalOpenFind provides { state.finding = true }) {
                    BrowsePageContent(model, browse, player, location, location.options, active, onMenu, onPlaylist, {}, owner = page,
                        settled = settled)
                }
            }
        }
        val summary = page?.summary
        val past = state.offset > with(density) { 260.dp.toPx() }
        val band = bandColor.value ?: MaterialTheme.colorScheme.surface
        // Finding, the bar is the search view's own: the page's colour, the field, and back closes it.
        val color by animateColorAsState(if (state.finding || plain) MaterialTheme.colorScheme.surface else if (past) band else Color.Transparent,
            label = "detailBar")
        val closeFind = { browse.filter.clearText(); state.finding = false }
        if (state.finding) BackHandler(onBack = closeFind)
        // A playlist in edit mode: Cancel, what it is, and Save take the bar, with its work along the bar's foot.
        app.rufin.rufin.browse.EditSwap(location.options.edit.takeIf { !state.finding }) { edit ->
            if (edit != null) Box {
                OverlayBar(color, inset = barHeight > 56.dp, onBand = !past || bandColor.value != null) {
                    PlayerIconButton("rufin-window-close-symbolic", "Cancel", edit::cancel)
                    Text(translate("Editing"), Modifier.weight(1f).padding(start = 4.dp), maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.titleMedium)
                    Button(edit::done, Modifier.padding(end = 8.dp), enabled = !edit.busy && edit.files != null && edit.name.text.isNotBlank()) {
                        Text(translate("Save"))
                    }
                }
                if (edit.busy) LinearProgressIndicator(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(2.dp))
            } else OverlayBar(color, inset = barHeight > 56.dp, onBand = !state.finding && !plain && (!past || bandColor.value != null)) {
                if (!beside || depth > 1 || state.finding) PlayerIconButton("rufin-go-previous-symbolic", "Back", if (state.finding) closeFind else browse::back)
                Box(Modifier.weight(1f)) {
                    if (state.finding) BasicTextField(browse.filter, Modifier.fillMaxWidth().focusRequester(focus),
                        lineLimits = TextFieldLineLimits.SingleLine, textStyle = MaterialTheme.typography.titleMedium.copy(color = LocalContentColor.current),
                        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                        decorator = { input -> Box(Modifier.padding(horizontal = 4.dp, vertical = 8.dp)) {
                            if (browse.filter.text.isBlank()) Text(translate("Find in {name}").replace("{name}", summary?.row?.title ?: location.title),
                                maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium,
                                color = LocalContentColor.current.copy(alpha = .7f))
                            input()
                        } })
                    else androidx.compose.animation.AnimatedVisibility(past || plain, enter = fadeIn(), exit = fadeOut()) {
                        Text(summary?.row?.title ?: location.title, Modifier.padding(start = 4.dp), maxLines = 1,
                            overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                    }
                }
                // The page's links ride in the bar's row and leave with its header.
                if (!state.finding && !past && summary != null) LocalContext.current.let { context ->
                    DetailLinks(location.route, summary, player, { link -> model.runAction {
                        openMediaUri(context, link.url ?: page.sourceUri() ?: return@runAction)
                    } }, Modifier.graphicsLayer { translationY = -state.offset })
                }
                if (state.finding) { if (browse.filter.text.isNotEmpty()) PlayerIconButton("rufin-window-close-symbolic", "Clear", { browse.filter.clearText() }) }
                else if (past && !plain && page != null) PlayerIconButton("rufin-media-playback-start-symbolic", "Play",
                    { page.play(QueuePlacement.Replace(0UL), false, summary?.row?.title ?: location.title) })
                // Customize as on other routes, and ⋯ opens the page's item menu; Find opens on a pull down.
                if (!state.finding) {
                    if (beside) PlayerIconButton("rufin-search-symbolic", "Search", { state.finding = true })
                    // A folder's Select sits with its list tools, as on the playlist lists.
                    if (location.route is Route.PlaylistFolder) LocalSelectMode.current.let { select ->
                        PlayerIconButton("rufin-selection-mode-symbolic", "Select", { select.route = location.route })
                    }
                    if (page != null) PlayerIconButton("rufin-filter-symbolic", "Customize", { onCustomize(page) })
                    // A Quick mix entry's menu is core's Quick mix menu of what its page lists.
                    summary?.let { shown -> PlayerIconButton("rufin-view-more-symbolic", "More actions", {
                        onMenu(BrowseItem(shown.row, 0UL, null, quickMix = page.quickMixMenu()))
                    }) }
                    trailing()
                }
            }
        }
    }
}

/** A bar over a band: the status bar inset, then 56 dp of controls. */
@Composable
private fun OverlayBar(color: Color, inset: Boolean = true, onBand: Boolean = false, modifier: Modifier = Modifier,
    content: @Composable RowScope.() -> Unit) {
    Surface(modifier.fillMaxWidth(), color = color, contentColor = if (onBand) OnBand else MaterialTheme.colorScheme.onSurface) {
        Row(Modifier.then(if (inset) Modifier.statusBarsPadding() else Modifier).height(56.dp).fillMaxWidth().padding(horizontal = 4.dp).pageBar(),
            verticalAlignment = Alignment.CenterVertically, content = content)
    }
}

/** The phone's bottom: the mini player over the tabs and Actions, or, scrolled down, one row of a tab
 *  circle, the mini player and a Search circle. While the Actions panel is open its button is the marked one. */
@Composable
private fun PhoneDock(tab: ShellTab?, docked: Boolean, hasMedia: Boolean, player: PlayerConnection, panel: ActionsState,
    onTab: (ShellTab) -> Unit, onUnfold: () -> Unit, onPlayer: () -> Unit, onOutput: () -> Unit,
    onReveal: (Float) -> Unit, onRevealEnd: (Boolean) -> Unit,
) {
    val reduceMotion = LocalReduceMotion.current
    AnimatedContent(docked, Modifier.fillMaxWidth(), label = "dock", transitionSpec = {
        (fadeIn(tween(if (reduceMotion) 0 else 220)) + slideInVertically(tween(if (reduceMotion) 0 else 260)) { it / 2 }) togetherWith
            (fadeOut(tween(if (reduceMotion) 0 else 160)) + slideOutVertically(tween(if (reduceMotion) 0 else 220)) { it / 2 })
    }) { folded ->
        if (folded) Row(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            DockCircle((tab ?: ShellTab.Home).icon, "Show tabs", onUnfold)
            Box(Modifier.weight(1f)) { if (hasMedia) MiniPlayer(player, onPlayer, onOutput, Modifier, compact = true, onReveal = onReveal, onRevealEnd = onRevealEnd) }
            DockCircle(ShellTab.Search.icon, "Search", { onTab(ShellTab.Search) })
        } else Column(Modifier.fillMaxWidth()) {
            if (hasMedia) MiniPlayer(player, onPlayer, onOutput, onReveal = onReveal, onRevealEnd = onRevealEnd)
            // A slimmer bar than Material's 80 dp.
            val inset = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
            NavigationBar(Modifier.fillMaxWidth().height(64.dp + inset)) {
                // The picked tab takes the accent, its label a heavier weight.
                val colors = NavigationBarItemDefaults.colors(selectedIconColor = MaterialTheme.colorScheme.primary,
                    selectedTextColor = MaterialTheme.colorScheme.primary, indicatorColor = MaterialTheme.colorScheme.primaryContainer)
                ShellTab.entries.forEach { entry ->
                    val picked = tab == entry && !panel.open
                    NavigationBarItem(picked, { onTab(entry) }, colors = colors,
                        icon = { RufinIcon(entry.icon, null, Modifier.size(24.dp)) },
                        label = { Text(translate(entry.title), fontWeight = if (picked) FontWeight.Bold else FontWeight.Medium) })
                }
                NavigationBarItem(panel.open, { panel.open = !panel.open }, modifier = Modifier.focusRequester(panel.button), colors = colors,
                    icon = { ActionsIcon(panel) },
                    label = { Text(translate("Actions"), fontWeight = if (panel.open) FontWeight.Bold else FontWeight.Medium) })
            }
        }
    }
}

@Composable
private fun DockCircle(icon: String, label: String, onClick: () -> Unit) {
    Surface(onClick, Modifier.size(56.dp), shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shadowElevation = 6.dp) {
        Box(contentAlignment = Alignment.Center) { RufinIcon(icon, translate(label), Modifier.size(24.dp)) }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun BrowsePageContent(model: RufinConnection, browse: BrowseConnection, player: PlayerConnection,
    location: BrowseLocation, options: BrowseOptions, active: Boolean,
    onMenu: (BrowseItem) -> Unit, onPlaylist: (BrowseItem) -> Unit, onScrolled: (Boolean) -> Unit, pins: Boolean = false,
    owner: BrowsePage? = null,
    /** The page the bar's tools act on; a list beside a detail is shown without being it. */
    visible: Boolean = active,
    onOpen: (BrowseItem) -> Unit = browse::open,
    /** Whether the page change that shows it has ended. */
    settled: Boolean = true,
) {
    val scope = rememberCoroutineScope()
    val page = owner ?: remember(location.route, options, pins) { BrowsePage(model, browse, location, options, scope, pins) }
    if (owner == null) LaunchedEffect(page) { page.observe() }
    DisposableEffect(page) { onDispose { page.active = false } }
    SideEffect { page.active = active; if (active && visible) browse.visiblePage = page }
    DisposableEffect(page, active) {
        if (active) browse.shownPages += page
        onDispose { browse.shownPages -= page }
    }
    val rows = page.pages.collectAsLazyPagingItems()
    // A page that has its header shows it, and holds the shapes of its rows under it; one opened from a tile
    // shows that tile's cover and name where its header will; any other shows the shapes of what it lists.
    // A page on its way in keeps its placeholder until it is there: what it read is composed once, after the
    // page change and the cover's flight, which then run over frames that draw nothing new.
    val held = !settled && !page.arrived
    val waiting = held || page.summary == null && page.homeSections.isEmpty() && rows.itemSnapshotList.items.isEmpty() &&
        (page.loading || rows.loadState.refresh is LoadState.Loading)
    val arrival = app.rufin.rufin.ui.rememberArrival(waiting)
    if (waiting) {
        val from = location.opening.takeIf { location.route !is Route.Folders && location.route !is Route.PlaylistFolder }
        if (from != null) app.rufin.rufin.browse.DetailPlaceholder(location, from, player)
        else PageLoading(shape = when {
            location.route is Route.Home -> app.rufin.rufin.ui.PageShape.Home
            !LocalListPane.current && (options.displaySettings ?: page.displaySettings)?.layout == LibraryLayout.GRID -> app.rufin.rufin.ui.PageShape.Grid
            else -> app.rufin.rufin.ui.PageShape.Rows
        })
        return
    }
    SideEffect { page.arrived = true }
    val summary = page.summary
    val choices = if (location.route is Route.Favorites) browse.categories else emptyList()
    val display = options.displaySettings ?: page.displaySettings ?: rows.itemSnapshotList.items.firstOrNull()?.displaySettings
    val covers = !LocalListPane.current && (if (display != null) display.layout == LibraryLayout.GRID else page.covers)
    // A page with a header keeps it in view from its placeholder on: only its rows arrive.
    Column(Modifier.fillMaxSize().graphicsLayer { alpha = if (summary == null) arrival() else 1f }) {
        if (location.route is Route.History) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ChoiceChip(options.historySource == null, { options.historySource = null }, label = { Text(translate("All")) })
                // The source chip keeps the source it was picked with, as on the desktop.
                val source = options.historySource ?: model.sources?.selectedSourceId
                if (source != null) ChoiceChip(options.historySource != null, { options.historySource = source },
                    label = { Text(model.sourceName(source)) })
            }
            // History shows cards in Grid layout, as on the desktop.
            if (covers) Box(Modifier.weight(1f)) {
                BrowseContent(rows, emptyList(), player, false, location in browse.details, true,
                    onOpen, onMenu, browse::favorite, onPlaylist, { if (active) onScrolled(it) },
                    displaySize = display?.size ?: DisplaySize.DEFAULT, gridSpacing = display?.gridSpacing ?: DisplaySpacing.DEFAULT,
                    onPlayItem = { item, shuffled -> browse.play(item, shuffled = shuffled) }, loading = page.loading,
                    onRadio = { browse.radio(it, QueuePlacement.Replace(0UL)) })
            } else HistoryRows(rows, page, player, browse, onMenu, onPlaylist, onScrolled)
            return@Column
        }
        if (location.route is Route.Folders) FolderNavigation(model, browse, page)
        if (summary != null) {
            val context = androidx.compose.ui.platform.LocalContext.current
            DetailContent(summary, page, rows, player, page.releaseGroups,
                onOpen, onMenu, { item, placement, shuffled -> page.play(placement, shuffled, item.row.title) }, browse::favorite,
                onPlaylist, { route, title -> browse.openRoute(route, title, summary.row.title) },
                onScrolled, onRadio = { browse.radio(it, QueuePlacement.Replace(0UL)) },
                onDownload = { browse.download(it, remove = it.row.downloaded) })
            return@Column
        }
        val select = LocalSelectMode.current
        if (select.route == location.route && location.route.let { it is Route.Playlists || it is Route.SmartPlaylists || it is Route.PlaylistFolder })
            PlaylistListSelectMode(model, browse, page, rows, player) { select.route = null }
        val list: @Composable () -> Unit = {
            BrowseContent(rows, page.homeSections, player, location.route is Route.Home, location in browse.details, covers,
                onOpen, onMenu, browse::favorite, onPlaylist, { if (active) onScrolled(it) }, page.scrollSections,
                display?.size ?: DisplaySize.DEFAULT, display?.gridSpacing ?: DisplaySpacing.DEFAULT, { item, shuffled -> browse.play(item, shuffled = shuffled) }, page.fields,
                page.supportsLetterIndex, page::letterPosition, page.sortSelection?.descending ?: false,
                page.hasActiveFilters, page::resetFilters, page.loading, onRadio = { browse.radio(it, QueuePlacement.Replace(0UL)) },
                emptyIcon = if (location.route is Route.Folders) "rufin-folders-symbolic" else null,
                onStepShowcase = { forward -> browse.library?.stepShowcase(forward).orEmpty() })
        }
        if (choices.isEmpty()) {
            FilterChipRow(browse, page, options)
            Box(Modifier.weight(1f)) { list() }
            return@Column
        }
        // Favorites' kinds are pages side by side under their tabs. The one shown lists its rows; one dragged in shows
        // the shapes of rows until the swipe settles on it, and it reads its own.
        val categories = choices.map { it.category }
        key(categories) {
            val pager = rememberPagerState(categories.indexOf(options.category).coerceAtLeast(0)) { categories.size }
            val fade = remember { Animatable(1f) }
            LaunchedEffect(pager) {
                snapshotFlow { pager.settledPage }.collect { index ->
                    val category = categories[index]
                    if (category != options.category) { options.category = category; options.sort = null; options.displaySettings = null }
                }
            }
            PagerTabs(pager, choices.map { it.title }, fade)
            FilterChipRow(browse, page, options)
            // Where rows take swipe actions the gesture is theirs, and only the tabs switch.
            HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f).graphicsLayer { alpha = fade.value },
                userScrollEnabled = !LocalRowSwipes.current, verticalAlignment = Alignment.Top) { index ->
                if (categories[index] == options.category) list() else PageLoading(shape = app.rufin.rufin.ui.PageShape.Rows)
            }
        }
    }
}

@Composable
private fun FolderNavigation(model: RufinConnection, browse: BrowseConnection, page: BrowsePage) {
    var chooser by remember { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        LazyRow(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
            itemsIndexed(page.breadcrumbs, key = { _, crumb -> crumb.route.toString() }) { index, crumb ->
                if (index > 0) Text("/", color = MaterialTheme.colorScheme.onSurfaceVariant)
                TextButton({ browse.folderAncestor(crumb.route, crumb.title) }) { Text(crumb.title, maxLines = 1) }
            }
        }
        page.musicFolders?.let { folders ->
            if (folders.choices.size > 1) Box {
                TextButton({ chooser = true }) {
                    RufinIcon("rufin-folders-symbolic", null, Modifier.size(18.dp))
                    Spacer(Modifier.width(4.dp))
                    Text(folders.choices.firstOrNull { it.id == folders.selectedId }?.title.orEmpty(),
                        maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 140.dp))
                }
                DropdownMenu(chooser, { chooser = false }) {
                    folders.choices.forEach { folder -> DropdownMenuItem(text = { Text(folder.title) }, onClick = {
                        chooser = false
                        model.runAction { browse.library?.setMusicFolder(folder.id) }
                    }) }
                }
            }
        }
    }
}

@Composable
private fun HistoryRows(rows: LazyPagingItems<BrowseItem>, page: BrowsePage, player: PlayerConnection,
    browse: BrowseConnection, onMenu: (BrowseItem) -> Unit, onPlaylist: (BrowseItem) -> Unit,
    onScrolled: (Boolean) -> Unit,
) {
    val state = rememberLazyListState()
    LaunchedEffect(state) {
        snapshotFlow { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > 0 }.collect(onScrolled)
    }
    val fields = page.fields
    val images = fields.any { it.id == LibraryField.IMAGE || it.id == LibraryField.TITLE_MERGED }
    LazyColumn(Modifier.fillMaxSize(), state = state, contentPadding = PaddingValues(top = 8.dp, bottom = 8.dp + LocalPlayerBottomPadding.current)) {
        items(rows.itemCount, key = rows.itemKey { "${it.row.key}:${it.index}" }) { index ->
            val item = rows[index]
            if (item == null) Spacer(Modifier.height(64.dp))
            else FieldRow(item.copy(displaySettings = page.options.displaySettings ?: page.displaySettings),
                player, images, fields, browse::open, onMenu, browse::favorite, onPlaylist)
        }
        if (rows.itemCount == 0 && rows.loadState.refresh is LoadState.NotLoading) item {
            Text(translate("Nothing played yet"), Modifier.padding(24.dp))
        }
        if (rows.loadState.refresh is LoadState.Loading || rows.loadState.append is LoadState.Loading) item {
            LinearProgressIndicator(Modifier.fillMaxWidth())
        }
        val failure = (rows.loadState.refresh as? LoadState.Error)?.error ?: (rows.loadState.append as? LoadState.Error)?.error
        failure?.let { error -> item { ErrorRow(error, translate("Retry"), rows::retry) } }
    }
}
