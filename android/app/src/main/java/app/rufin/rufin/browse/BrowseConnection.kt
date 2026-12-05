package app.rufin.rufin.browse

import app.rufin.rufin.shared.library.QueuePlacement
import app.rufin.rufin.shared.library.SidebarPin
import app.rufin.rufin.shared.rufin_core.Changed
import app.rufin.rufin.shared.rufin_core.Refresh
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.shared.rufin_core.SidebarRouteItem
import app.rufin.rufin.shared.library.SearchMode
import app.rufin.rufin.shared.library.FavoriteTarget
import app.rufin.rufin.shared.library.RadioSeed
import app.rufin.rufin.shared.rufin_core.CollectionCategory
import app.rufin.rufin.shared.rufin_core.ListFilters
import app.rufin.rufin.shared.rufin_core.RecentSearchKind
import app.rufin.rufin.shared.rufin_core.RecentSearchResult
import app.rufin.rufin.shared.rufin_core.QuickMixEditor
import app.rufin.rufin.shared.rufin_core.ShareOptions
import app.rufin.rufin.shared.rufin_core.ShareTarget
import android.content.Context
import android.content.Intent
import app.rufin.rufin.app.RufinConnection

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.Snapshot
import androidx.paging.*
import app.rufin.rufin.core.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*

internal enum class AppSection { Browse, Search, Pins, More }

internal class BrowseOptions {
    var category by mutableStateOf(CollectionCategory.TRACKS)
    /** The source whose plays History lists, the one selected when it was picked; every
     * source's when null. */
    var historySource by mutableStateOf<String?>(null)
    val filter = TextFieldState()
    /** The filters picked for the page; it reads with the ones it offers. */
    var filters by mutableStateOf(noFilters)
    var sort by mutableStateOf<app.rufin.rufin.shared.library.LibraryField?>(null)
    var descending by mutableStateOf(false)
    var displaySettings by mutableStateOf<AndroidBrowseDisplay?>(null)
    /** A playlist page's edit mode while it is on: the page lists the playlist's order. */
    var edit by mutableStateOf<PlaylistEdit?>(null)
}

/** What a page shows of itself before it is read: its name, its picture and whether it is an album. */
internal class PageOpening(val title: String, val artwork: ByteArray?, val album: Boolean)

internal data class BrowseLocation(
    val route: Route, val title: String,
    val options: BrowseOptions = BrowseOptions(),
    val playbackTitle: String = title,
    /** What it was opened with, which names the page and gives its cover before the page is read. */
    val opening: PageOpening? = null,
)
/** A row and where it shows: its place in `view`, in its Home section, or among search results.
 *  `downloads` is how many download changes the page had when it read it. */
/** A tile as the page change knows it: what it opens and where it stands. */
internal fun BrowseItem.tile(): Any = Triple(row.key, index, contextTitle)

internal data class BrowseItem(val row: AndroidBrowseRow, val index: ULong, val view: AndroidView?,
    val displaySettings: AndroidBrowseDisplay? = null,
    val searchResult: Boolean = false, val contextTitle: String? = null,
    val downloads: Int = 0, val favorite: Boolean = false,
    /** A Quick mix entry's menu, which its menu offers instead of the row's. */
    val quickMix: QuickMixMenu? = null)
/** What a search found of one category: its first rows, how many it found so far, and whether its server may
 *  hold more, which rows past them ask for. */
internal class SearchKind(val category: CollectionCategory, val view: AndroidView, val text: String,
    val rows: List<BrowseItem>, val count: Int, val more: Boolean)
/** A remembered search result as saved, and its library row while the library holds it. */
internal class RecentSearch(val result: RecentSearchResult, val item: BrowseItem?, val route: Route?)

@OptIn(FlowPreview::class)
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class BrowseConnection(private val connection: RufinConnection, private val scope: CoroutineScope) {
    var section by mutableStateOf(AppSection.Browse)
    var routes by mutableStateOf<List<AndroidRouteDescriptor>>(emptyList())
        private set
    var configuredRoutes by mutableStateOf<List<AndroidRouteDescriptor>>(emptyList())
        private set
    var routeSettings by mutableStateOf<List<AndroidRouteSetting>>(emptyList())
        private set
    var categories by mutableStateOf<List<AndroidCollectionCategory>>(emptyList())
        private set
    var rootId by mutableStateOf("Home")
    private var shownDetails by mutableStateOf<List<BrowseLocation>>(emptyList())
    /** The pages open over the root; a page that goes while it edits lets its edit, and draft, go. */
    var details: List<BrowseLocation>
        get() = shownDetails
        private set(value) {
            shownDetails.filter { gone -> value.none { it === gone } }.forEach { it.options.edit?.leave() }
            shownDetails = value
        }
    val searchQuery = TextFieldState()
    var searchMode by mutableStateOf(SearchMode.TITLE)
    private var searchSubmission by mutableIntStateOf(0)
    private var searchChanges by mutableIntStateOf(0)
    private var searchRereads by mutableIntStateOf(0)
    /** The Search page that found `searchKinds`; it says when a change means reading them again. */
    @Volatile private var searchView: AndroidView? = null
    /** What the search found, by category. */
    var searchKinds by mutableStateOf<List<SearchKind>>(emptyList())
        private set
    var recentSearchRows by mutableStateOf<List<RecentSearch>>(emptyList())
        private set
    var library by mutableStateOf<AndroidLibrary?>(null)
        private set
    var visiblePage by mutableStateOf<BrowsePage?>(null)
    /** The pages on screen: one, or a list and the detail beside it. */
    val shownPages = mutableStateListOf<BrowsePage>()
    /** The holder of Search's results and recent searches. */
    private val search = ShownRows(this, scope)
    /** `item` showing the changes committed since the surface that holds it read it. */
    @Composable
    fun shown(item: BrowseItem): BrowseItem = (if (item.searchResult) search
        else shownPages.lastOrNull { item.view != null && it.pageView === item.view } ?: visiblePage)?.shown(item) ?: item
    var labelsVersion by mutableIntStateOf(0)
        private set
    var artistAlbumsRevision by mutableIntStateOf(0)
        private set
    var artistAlbumsDisplay by mutableStateOf<AndroidBrowseDisplay?>(null)
        private set
    /** Shows `display` on every artist's releases, read again when the fields they show changed. */
    fun artistAlbumsChanged(display: AndroidBrowseDisplay, fieldsChanged: Boolean) {
        artistAlbumsDisplay = display
        if (fieldsChanged) artistAlbumsRevision++
    }
    private var startupRouteSelected = false
    private var translationVersion: Int? = null
    private var searchLoading by mutableStateOf(false)
    private val routeOptions = mutableMapOf<String, BrowseOptions>()

    fun optionsFor(rootId: String): BrowseOptions = routeOptions.getOrPut(rootId) { BrowseOptions() }
    private val currentOptions get() = details.lastOrNull()?.options ?: optionsFor(rootId)
    var category: CollectionCategory
        get() = currentOptions.category
        set(value) { currentOptions.category = value }
    val filter get() = currentOptions.filter
    val scrollSections get() = visiblePage?.scrollSections.orEmpty()
    val loading get() = if (section == AppSection.Search) searchLoading else visiblePage?.loading == true
    val detail get() = details.isNotEmpty()
    val collectionCategories get() = when {
        !detail && rootId == "Favorites" -> categories
        details.lastOrNull()?.route?.showsReleases == true -> categories.filter { it.category != CollectionCategory.ARTISTS }
        else -> emptyList()
    }
    val current get() = details.lastOrNull() ?: routes.firstOrNull { it.id == rootId }
        ?.let { BrowseLocation(it.route, it.title, optionsFor(it.id)) }

    private data class SearchContext(val section: AppSection, val text: String, val mode: SearchMode,
        val library: AndroidLibrary?, val changes: Int, val submission: Int, val rereads: Int)

    /** Enter was pressed on the search: the page shows one category's results in full, under tabs, instead
     *  of a few of each. */
    var searchSubmitted by mutableStateOf(false)
    var searchCategory by mutableStateOf(CollectionCategory.TRACKS)

    /** Every result of `kind`, read as the list scrolls: the rows it found so far keep their places, and its
     *  server's next pages follow them. */
    fun searchPages(kind: SearchKind) = Pager(PagingConfig(pageSize = 64, initialLoadSize = 64, prefetchDistance = 24,
        maxSize = 192, jumpThreshold = 192)) {
        SearchPagingSource(kind, search::hold,
            { missed -> withContext(Dispatchers.Main) { search.showChanges(missed) } }) { search.changesShown }
    }.flow

    fun submitSearch() {
        searchSubmitted = true
        if (searchMode == SearchMode.LYRICS) searchSubmission++
    }

    init {
        scope.launch {
            snapshotFlow { connection.ready to connection.service }.collectLatest { (ready, service) ->
                library = null
                if (!ready || service == null) return@collectLatest
                var bridge: AndroidLibrary? = null
                try {
                    val runtime = service.runtime.value?.getOrNull() ?: return@collectLatest
                    val current = runtime.library()
                    bridge = current
                    val startingPage = if (!startupRouteSelected) withContext(Dispatchers.IO) {
                        val settings = runtime.settings()
                        try { settings.applicationPreferences().startingPage } finally { settings.destroy() }
                    } else null
                    loadDescriptors(current, startingPage)
                    startupRouteSelected = true
                    library = current
                    recentSearchRows = loadRecentSearches(current)
                    awaitCancellation()
                } catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { connection.runAction { throw error } }
                finally { library = null; bridge?.destroy() }
            }
        }
        scope.launch {
            // The tabs follow the committed sidebar routes, whichever writer changed them.
            snapshotFlow { connection.preferences?.routeItems }.filterNotNull().distinctUntilChanged().drop(1)
                .collect { library?.let { loadDescriptors(it) } }
        }
        scope.launch(Dispatchers.Main) {
            snapshotFlow { connection.preferences }.filterNotNull().collect { if (searchView?.settingsReread() == true) searchRereads++ }
        }
        scope.launch(Dispatchers.Main) {
            connection.changes.collect { changed ->
                if (changed.items.isNotEmpty() || changed.downloads.isNotEmpty()) search.showChanges(changed)
                when (searchView?.refresh(changed)) {
                    Refresh.REOPEN -> searchChanges++
                    Refresh.REREAD -> searchRereads++
                    else -> {}
                }
            }
        }
        scope.launch {
            // The last submission and its text, which searches again whatever its length.
            var submitted = 0 to ""
            var searched: SearchContext? = null
            snapshotFlow { SearchContext(section, searchQuery.text.toString(), searchMode, library, searchChanges, searchSubmission, searchRereads) }
                .debounce { if (it.submission != submitted.first) 0L else 250L }.collectLatest { context ->
                    if (context.submission != submitted.first) submitted = context.submission to context.text
                    // Only a reread asked: the Search page reads its results again.
                    val again = searchView.takeIf { searched?.copy(rereads = context.rereads) == context }
                    searched = context
                    val query = context.text.trim()
                    if (context.section != AppSection.Search || query.isEmpty() || context.library == null ||
                        context.mode == SearchMode.LYRICS && context.text != submitted.second && query.codePointCount(0, query.length) < 2) {
                        searchKinds = emptyList()
                        searchView = null
                        searchLoading = false
                        return@collectLatest
                    }
                    searchLoading = true
                    try {
                        val found = withContext(Dispatchers.Default) {
                            if (again != null) context.library.searchAgain(again) else context.library.search(context.text, context.mode)
                        }
                        // What committed while it searched reaches the results as any other change;
                        // results of a library no longer selected are never shown.
                        val missed = found.reading.missed()
                        val refresh = missed?.let { found.view.refresh(it) } ?: Refresh.NOTHING
                        if (refresh == Refresh.REOPEN) {
                            searchChanges++
                            return@collectLatest
                        }
                        val revision = search.changesShown
                        val kinds = found.kinds.map { kind ->
                            SearchKind(kind.category, found.view, context.text, kind.rows.mapIndexed { index, row ->
                                BrowseItem(row, index.toULong(), found.view, searchResult = true, contextTitle = context.text,
                                    downloads = revision)
                            }, kind.count.toInt(), kind.more)
                        }
                        searchView = found.view
                        searchKinds = kinds
                        search.hold(kinds.flatMap { it.rows })
                        missed?.let(search::showChanges)
                        if (refresh == Refresh.REREAD) searchRereads++
                    } catch (cancelled: CancellationException) { throw cancelled }
                    catch (error: Exception) { connection.runAction { throw error } }
                    finally { searchLoading = false }
                }
        }
    }

    private suspend fun loadDescriptors(bridge: AndroidLibrary, startingPage: SidebarRouteItem? = null) = withContext(Dispatchers.IO) {
        val all = bridge.routes()
        val configured = bridge.configuredRoutes()
        val settings = bridge.routeSettings()
        val collections = bridge.collectionCategories()
        Snapshot.withMutableSnapshot {
            routes = all
            configuredRoutes = configured
            routeSettings = settings
            categories = collections
            if (all.none { it.id == rootId }) rootId = configured.firstOrNull { it.id != "Search" }?.id ?: "Home"
            all.firstOrNull { it.item == startingPage }?.let { route ->
                if (route.id == "Search") section = AppSection.Search else chooseRoot(route.id)
            }
        }
    }

    fun setRouteVisible(id: String, visible: Boolean) = connection.runAction { library?.setRouteVisible(id, visible) }
    fun moveRoute(id: String, up: Boolean) = connection.runAction { library?.moveRoute(id, up) }
    fun reorderRoute(id: String, targetId: String, after: Boolean) = connection.runAction {
        library?.reorderRoute(id, targetId, after)
    }

    fun chooseRoot(id: String) { rootId = id; details = emptyList() }
    /** Opens the root page `id` afresh, as the desktop does: no filter text, and only `filters` on. */
    fun openRoot(id: String, filters: ListFilters = noFilters) = Snapshot.withMutableSnapshot {
        optionsFor(id).apply { filter.clearText(); this.filters = filters }
        chooseRoot(id)
        section = AppSection.Browse
    }
    fun back() { details = details.dropLast(1) }
    fun folderAncestor(route: Route, title: String) {
        val index = details.indexOfLast { it.route == route }
        if (index >= 0) details = details.take(index + 1)
        else if (routes.any { it.id == "Folders" && it.route == route }) chooseRoot("Folders")
        else details = details.dropLast(1) + BrowseLocation(route, title, currentOptions)
    }
    fun openRoute(route: Route, title: String, playbackTitle: String = title, from: AndroidBrowseRow? = null) {
        section = AppSection.Browse
        val options = BrowseOptions().also { it.category = if (route.showsReleases) CollectionCategory.ALBUMS else CollectionCategory.TRACKS }
        // A row names the page it opens; a menu's link does, with the picture on its way to the page's header.
        val opening = from?.let { PageOpening(it.title, it.artworkIdentity, it.albumRow != null) }
            ?: arrival?.takeIf { it.route == route }?.let { PageOpening(title, it.identity, route is Route.AlbumDetail) }
        details = details + BrowseLocation(route, title, options, playbackTitle, opening)
    }
    /** Turns the open playlist page editable, or else opens the playlist's page so. */
    fun editPlaylist(route: Route.PlaylistDetail, title: String) {
        val library = library ?: return
        if (details.lastOrNull()?.route != route) openRoute(route, title)
        val options = details.last().options
        // A page that lists the playlist in its order already keeps its rows; any other reads them in it.
        val shown = shownPages.lastOrNull { it.options === options }?.sortSelection
        val ordered = options.sort?.let { it == app.rufin.rufin.shared.library.LibraryField.ROW_INDEX && !options.descending }
            ?: (shown?.sortKey == app.rufin.rufin.shared.library.LibraryField.ROW_INDEX && !shown.descending)
        if (options.edit == null) options.edit = PlaylistEdit(connection, library, route.v1, title, options, reorders = !ordered)
    }
    /** The tile the open page was opened from: its cover travels to the page's header and back. */
    var openedFrom by mutableStateOf<Any?>(null)
        private set
    /** The cover on its way to the header of a page opened from outside the library's pages, as from search:
     *  no page change carries it there. */
    var arrival by mutableStateOf<app.rufin.rufin.ui.CoverArrival?>(null)
        private set
    /** A menu's [link] is about to open its page: its picture, standing at [from], flies to that page's header. */
    fun arrive(link: app.rufin.rufin.core.AndroidArtistLink, from: androidx.compose.ui.geometry.Rect?) {
        openedFrom = null
        arrival = from?.let { app.rufin.rufin.ui.CoverArrival(link.route, it, link.artworkIdentity) }
    }
    /** How many saved filters were opened: the screen shows the list each opens, over its library page. */
    var savedOpens by mutableIntStateOf(0)
        private set
    /** Opens a saved filter's list, in the library selected, with its filters on. */
    fun openSaved(list: app.rufin.rufin.shared.rufin_core.SavedList) {
        val root = routes.firstOrNull { it.route == list.route } ?: return
        Snapshot.withMutableSnapshot {
            optionsFor(root.id).category = list.category
            openRoot(root.id, list.filters)
            savedOpens++
        }
    }
    /** Opens a list with its filters on as a page of its own: an artist's videos. */
    fun openList(list: app.rufin.rufin.shared.rufin_core.SavedList, title: String) {
        section = AppSection.Browse
        details = details + BrowseLocation(list.route, title, BrowseOptions().also {
            it.category = if (list.route.showsReleases) CollectionCategory.ALBUMS else CollectionCategory.TRACKS
            it.filters = list.filters
        })
    }
    /** Runs an editor's action, which shows its progress and its failure. */
    fun act(action: suspend () -> Unit) = connection.runAction(action)
    fun open(item: BrowseItem) {
        item.row.saved?.let { return openSaved(it.list) }
        openedFrom = item.tile()
        val route = item.row.route ?: return play(item)
        arrival = app.rufin.rufin.ui.CoverPlaces.of(item.tile())?.takeIf { section != AppSection.Browse }
            ?.let { app.rufin.rufin.ui.CoverArrival(route, it, item.row.artworkIdentity) }
        openRoute(route, item.row.title, from = item.row)
        rememberSearchResult(item)
    }

    /** Opens a remembered result, or plays its track, and remembers it again. */
    fun openRecent(recent: RecentSearch) {
        val route = recent.item?.row?.route ?: recent.route
        if (route == null) { recent.item?.let { play(it) }; return }
        arrival = app.rufin.rufin.ui.CoverPlaces.of(recent)
            ?.let { app.rufin.rufin.ui.CoverArrival(route, it, recent.result.artworkBinding) }
        openRoute(route, recent.result.title, from = recent.item?.row)
        remember(recent.result)
    }

    private suspend fun loadRecentSearches(bridge: AndroidLibrary): List<RecentSearch> =
        bridge.recentSearchResults().mapIndexed { index, recent ->
            RecentSearch(recent.result, recent.row?.let { row ->
                BrowseItem(row, index.toULong(), null, searchResult = true, contextTitle = translate("Recent searches"))
            }, recent.route)
        }

    private fun rememberSearchResult(item: BrowseItem) {
        if (!item.searchResult) return
        val kind = recentKind(item) ?: return
        remember(RecentSearchResult(kind, item.row.mediaUri, item.row.title, item.row.subtitle, item.row.artworkIdentity))
    }

    private fun remember(result: RecentSearchResult) {
        val bridge = library ?: return
        connection.runAction {
            if (withContext(Dispatchers.IO) { bridge.rememberSearchResult(result) }) recentSearchRows = loadRecentSearches(bridge)
        }
    }

    private fun recentKind(item: BrowseItem) = when (item.row.target) {
        is FavoriteTarget.Track -> RecentSearchKind.TRACK
        is FavoriteTarget.Album -> RecentSearchKind.ALBUM
        is FavoriteTarget.Artist -> RecentSearchKind.ARTIST
        null -> null
    }

    fun removeRecentSearch(result: RecentSearchResult) = connection.runAction {
        val bridge = library ?: return@runAction
        if (withContext(Dispatchers.IO) { bridge.removeSearchResult(result.kind, result.mediaUri) }) {
            recentSearchRows = loadRecentSearches(bridge)
        }
    }

    fun clearRecentSearches() = connection.runAction {
        val bridge = library ?: return@runAction
        if (withContext(Dispatchers.IO) { bridge.clearSearchResults() }) recentSearchRows = emptyList()
    }
    fun play(item: BrowseItem, placement: QueuePlacement = QueuePlacement.Replace(0UL), shuffled: Boolean = false) = connection.runAction {
        val library = library ?: return@runAction
        // Core decides what the row plays from where it shows.
        connection.connectedService().playRequest {
            library.play(item.row, item.view, item.favorite, item.index, placement, shuffled, item.contextTitle)
        }
        rememberSearchResult(item)
    }
    fun favorite(item: BrowseItem) {
        val value = !item.row.favorite
        val target = item.row.target ?: return
        connection.runAction { connection.sourceOwner?.setFavoriteWithResult(target, value) }
    }
    /** Plays Quick mix's entry `entry` at `placement`, as its Home tile does; says so when nothing matched, as Mix
     *  does. */
    fun playQuickMix(entry: UInt, placement: QueuePlacement) = connection.runAction {
        val library = library ?: return@runAction
        connection.connectedService().playRequest {
            if (library.playQuickMix(entry, placement)) error(translate("No matching tracks found"))
        }
    }
    /** Quick mix as its editor lists it; none without a library, or when the read fails, which says so. */
    suspend fun quickMixEditor(): QuickMixEditor? = try { library?.quickMixEditor() }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { connection.runAction { throw error }; null }
    /** Appends a copy of the smart playlist `objectId` to Quick mix; the saved settings then show it. */
    fun addQuickMixPlaylist(objectId: String) = connection.runAction { library?.addQuickMixPlaylist(objectId) }
    fun radio(item: BrowseItem, placement: QueuePlacement) {
        library?.radioSeed(item.row)?.let { radio(it, placement) }
    }
    /** Plays the radio `seed`, as a row's menu offers it. */
    fun radio(seed: RadioSeed, placement: QueuePlacement) = connection.runAction {
        connection.connectedService().playRequest {
            library?.playRadio(seed, placement)
        }
    }
    fun pin(item: BrowseItem, pinned: Boolean) { item.row.pin?.let { pin(it, pinned) } }
    fun pin(pin: SidebarPin, pinned: Boolean) = connection.runAction {
        withContext(Dispatchers.IO) { library?.setPin(pin, pinned) }
    }
    fun unpin(pins: Collection<SidebarPin>) = connection.runAction {
        withContext(Dispatchers.IO) { pins.forEach { library?.setPin(it, false) } }
    }
    /** Moves pins one at a time next to `target`, so a block keeps its order: top first when
     *  moving up, bottom first when moving down. */
    fun movePins(pins: List<SidebarPin>, target: SidebarPin) = connection.runAction {
        withContext(Dispatchers.IO) { pins.forEach { library?.reorderPin(it, target) } }
    }
    /** Share: sends the link to [target] on its server through the system share sheet. */
    fun share(context: Context, target: ShareTarget, options: ShareOptions) = connection.runAction {
        val url = library?.share(target, options) ?: return@runAction
        context.startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain")
            .putExtra(Intent.EXTRA_TEXT, url), translate("Share")))
    }
    fun download(item: BrowseItem, remove: Boolean = false) = connection.runAction {
        library?.downloadTarget(item.row.route, item.row.mediaUri, remove)
    }
    /** Delete permanently: the files of the row's track, or of the collection it opens. */
    fun delete(item: BrowseItem) = connection.runAction {
        library?.deleteTarget(item.row.route, item.row.mediaUri)
    }
    fun refreshLabels(version: Int) {
        val previous = translationVersion
        translationVersion = version
        if (previous == null || previous == version) return
        val bridge = library ?: return
        connection.runAction {
            loadDescriptors(bridge)
            artistAlbumsDisplay = null
            labelsVersion++
        }
    }
}

/** A Search page's results of one category, read a page at a time. */
private class SearchPagingSource(
    private val kind: SearchKind,
    /** Holds the rows it reads, so committed changes patch them. */
    private val hold: (List<BrowseItem>) -> Unit,
    /** Shows what committed while it read in the rows held. */
    private val missed: suspend (Changed) -> Unit,
    /** The search's changes so far, which the rows it reads show. */
    private val revision: () -> Int,
) : PagingSource<Int, BrowseItem>() {
    override val jumpingSupported = true
    override suspend fun load(params: LoadParams<Int>): LoadResult<Int, BrowseItem> = try {
        withContext(Dispatchers.Default) {
            val offset = params.key ?: 0
            val seeded = offset == 0 && (kind.rows.size >= params.loadSize || !kind.more && kind.rows.size >= kind.count)
            val items = if (seeded) kind.rows.take(params.loadSize) else {
                val shown = revision()
                val read = kind.view.searchRows(kind.category, offset.toULong(), params.loadSize.toUInt())
                val rows = read.rows.mapIndexed { index, row ->
                    BrowseItem(row, (offset + index).toULong(), kind.view, searchResult = true, contextTitle = kind.text,
                        downloads = shown)
                }
                hold(rows)
                read.reading.missed()?.let { missed(it) }
                rows
            }
            // Past the results found so far the server's next page follows, until one comes short.
            val end = offset + items.size
            val last = end >= kind.count && (!kind.more || items.size < params.loadSize)
            LoadResult.Page(items,
                if (offset == 0) null else (offset - params.loadSize).coerceAtLeast(0),
                if (last || items.isEmpty()) null else end,
                itemsBefore = offset,
                itemsAfter = (kind.count - end).coerceAtLeast(0))
        }
    } catch (cancelled: CancellationException) { throw cancelled }
    catch (error: Exception) { LoadResult.Error(error) }

    override fun getRefreshKey(state: PagingState<Int, BrowseItem>): Int? = state.anchorPosition?.let {
        (it - state.config.initialLoadSize / 2).coerceAtLeast(0)
    }
}
