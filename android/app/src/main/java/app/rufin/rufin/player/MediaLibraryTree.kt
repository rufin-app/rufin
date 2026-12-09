package app.rufin.rufin.player

import android.net.Uri
import android.os.Bundle
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.LibraryResult
import androidx.media3.session.MediaConstants
import androidx.media3.session.MediaLibraryService.LibraryParams
import androidx.media3.session.SessionError
import app.rufin.rufin.RufinService
import app.rufin.rufin.browse.album
import app.rufin.rufin.browse.artist
import app.rufin.rufin.browse.showsReleases
import app.rufin.rufin.browse.subtitle
import app.rufin.rufin.browse.title
import app.rufin.rufin.browse.track
import app.rufin.rufin.core.AndroidBrowseRow
import app.rufin.rufin.core.AndroidHomeSection
import app.rufin.rufin.core.AndroidHomeSectionKind
import app.rufin.rufin.core.AndroidPlayer
import app.rufin.rufin.core.AndroidRuntime
import app.rufin.rufin.core.AndroidSearch
import app.rufin.rufin.core.AndroidView
import app.rufin.rufin.core.mediaIdRoute
import app.rufin.rufin.core.routeMediaId
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.library.QueuePlacement
import app.rufin.rufin.shared.library.SearchMode
import app.rufin.rufin.shared.rufin_core.CollectionCategory
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.shared.rufin_core.Station
import com.google.common.collect.ImmutableList
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** What a media browser (Android Auto, a car's media app, the system's media controls) lists of the library and
 *  plays from it, through the operations the app's pages use: the sidebar's pages at the root, a page's rows as
 *  its children, and a row plays as a tap on it does. A page's id is its route; a row's id names the page it
 *  shows on and its place there. */
@UnstableApi
internal class MediaLibraryTree(private val service: RufinService, private val core: AndroidRuntime) {
    private val library = core.library()
    private val radio = core.radio()
    private val player: AndroidPlayer = core.player()
    /** The pages read last, which their rows play from: a browser reads a page, then plays one of its rows. */
    private val views = object : LinkedHashMap<String, AndroidView>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, AndroidView>) = size > 8
    }
    /** Home as the browser was shown it last: its page, its sections and their titles, which its rows play from. */
    @Volatile private var home: Triple<AndroidView, List<AndroidHomeSection>, List<String>>? = null
    /** The last search a browser made, whose results it shows and plays from. */
    @Volatile private var searched: Triple<String, AndroidSearch, List<MediaItem>>? = null

    suspend fun children(id: String, page: Int, pageSize: Int): LibraryResult<ImmutableList<MediaItem>> = withContext(Dispatchers.IO) {
        val offset = page.toLong() * pageSize
        val limit = pageSize.coerceAtMost(LIMIT)
        try {
            LibraryResult.ofItemList(when (id) {
                ROOT, MORE -> rootChildren(id == MORE) ?: return@withContext LibraryResult.ofError(
                    SessionError(SessionError.ERROR_SESSION_SETUP_REQUIRED, translate("No sources configured")))
                RECENT -> listOfNotNull(withContext(Dispatchers.Main) { service.recentItem() })
                else -> when (val route = mediaIdRoute(id)) {
                    null -> return@withContext LibraryResult.ofError(SessionError.ERROR_BAD_VALUE)
                    is Route.Radio -> stations()
                    else -> pageChildren(route, offset, limit)
                }
            }, null)
        } catch (error: Exception) {
            LibraryResult.ofError(SessionError(SessionError.ERROR_UNKNOWN, error.message.orEmpty()))
        }
    }

    /** The sidebar's pages in its order, Search aside, which the browser has its own of; None without a source. */
    private suspend fun rootChildren(more: Boolean): List<MediaItem>? {
        if (!service.hasSelectedSource()) return null
        val routes = library.configuredRoutes().filter { it.route !is Route.Search }
        val limit = rootLimit
        val shown = if (routes.size <= limit) routes else routes.take(limit - 1)
        val items = (if (more) routes.drop(shown.size) else shown).map { route ->
            folder(routeMediaId(route.route), translate(route.title), route.route, null)
        }
        return if (!more && shown.size < routes.size) items + folder(MORE, translate("More"), null, null)
        else items
    }

    private suspend fun pageChildren(route: Route, offset: Long, limit: Int): List<MediaItem> {
        val key = routeMediaId(route)
        val opened = library.open(route, if (route.showsReleases) CollectionCategory.ALBUMS else CollectionCategory.TRACKS,
            "", null, false, app.rufin.rufin.browse.noFilters, null, null, false)
        synchronized(views) { views[key] = opened.view }
        if (route is Route.Home) {
            val titles = opened.view.homeTitles()
            home = Triple(opened.view, opened.home, titles)
            return opened.home.flatMapIndexed { section, home ->
                val group = titles.getOrNull(section) ?: home.title
                if (home.kind == AndroidHomeSectionKind.QUICK_MIX) home.quickMix.map { tile ->
                    playable("$QUICK_MIX${tile.entry}", translate(tile.title), null, null, group)
                } else home.rows.mapIndexed { index, row -> rowItem(row, "$HOME$section:$index", group) }
            }
        }
        val end = (offset + limit).coerceAtMost(opened.count.toLong())
        val rows = buildList {
            addAll(opened.rows.drop(offset.toInt()).take((end - offset).toInt().coerceAtLeast(0)))
            while (offset + size < end) {
                val read = opened.view.rows((offset + size).toULong(), (end - offset - size).toUInt(), false).rows
                if (read.isEmpty()) break
                addAll(read)
            }
        }
        return rows.mapIndexed { index, row -> rowItem(row, "$ROW${offset + index}:$key", null) }
    }

    private suspend fun stations(): List<MediaItem> {
        val page = radio.page()
        fun item(station: Station, group: String?) = playable(stationId(station),
            station.name, station.description.ifEmpty { null }, station.artworkBinding?.let(::artwork), group)
        return page.stations.map { item(it, null) } + page.suggested.map { item(it, translate("Suggested")) }
    }

    /** A row opens its page where it has one, as a tap on it does in the app, and plays otherwise. */
    private fun rowItem(row: AndroidBrowseRow, playId: String, group: String?): MediaItem {
        val artwork = row.artworkIdentity?.let(::artwork)
        val route = row.route?.takeIf { row.station == null && it !is Route.QuickMix }
        val subtitle = row.subtitle.ifEmpty { null }
        if (route == null) return playable(playId, row.title, subtitle, artwork, group, row)
        return folder(routeMediaId(route), row.title, route, artwork, group, subtitle)
    }

    private fun folder(id: String, title: String, route: Route?, artwork: Uri?, group: String? = null,
        subtitle: String? = null): MediaItem {
        val children = if (route?.listsCovers == true) MediaConstants.EXTRAS_VALUE_CONTENT_STYLE_GRID_ITEM
            else MediaConstants.EXTRAS_VALUE_CONTENT_STYLE_LIST_ITEM
        return MediaItem.Builder().setMediaId(id).setMediaMetadata(MediaMetadata.Builder().setTitle(title)
            .setSubtitle(subtitle).setArtworkUri(artwork).setIsBrowsable(true).setIsPlayable(false)
            .setMediaType(MediaMetadata.MEDIA_TYPE_FOLDER_MIXED)
            .setExtras(Bundle().apply {
                putInt(MediaConstants.EXTRAS_KEY_CONTENT_STYLE_BROWSABLE, children)
                putInt(MediaConstants.EXTRAS_KEY_CONTENT_STYLE_PLAYABLE, children)
                group?.let { putString(MediaConstants.EXTRAS_KEY_CONTENT_STYLE_GROUP_TITLE, it) }
            }).build()).build()
    }

    private fun playable(id: String, title: String, subtitle: String?, artwork: Uri?, group: String?,
        row: AndroidBrowseRow? = null): MediaItem = MediaItem.Builder().setMediaId(id).setMediaMetadata(
        MediaMetadata.Builder().setTitle(title).setSubtitle(subtitle).setArtworkUri(artwork)
            .setArtist(row?.artist?.ifEmpty { null }).setAlbumTitle(row?.album?.ifEmpty { null })
            .setIsBrowsable(false).setIsPlayable(true)
            .setMediaType(if (row?.track != null) MediaMetadata.MEDIA_TYPE_MUSIC else MediaMetadata.MEDIA_TYPE_MIXED)
            .apply { group?.let { setExtras(Bundle().apply { putString(MediaConstants.EXTRAS_KEY_CONTENT_STYLE_GROUP_TITLE, it) }) } }
            .build()).build()

    /** What a search for `query` finds: the last search's results while it is the same one, which its rows play. */
    suspend fun search(query: String, again: Boolean = false): List<MediaItem> = withContext(Dispatchers.IO) {
        searched?.takeIf { !again && it.first == query }?.let { return@withContext it.third }
        val found = library.search(query, SearchMode.TITLE)
        found.kinds.flatMapIndexed { kind, results ->
            val group = translate(when (results.category) {
                CollectionCategory.TRACKS -> "Tracks"
                CollectionCategory.ALBUMS -> "Albums"
                CollectionCategory.ARTISTS -> "Artists"
            })
            results.rows.mapIndexed { index, row -> rowItem(row, "$SEARCH$kind:$index:$query", group) }
        }.also { searched = Triple(query, found, it) }
    }

    /** Plays the item `id` names, as a tap on it plays in the app; a spoken request plays what a search for it finds
     *  first. A page, a saved list and a track or album by its address keep their ids for as long as they exist, so
     *  the home screen's widgets and shortcuts name what they play by them; a page and a saved list play [shuffled]
     *  when asked. False when the id names nothing that plays. */
    suspend fun play(id: String, query: String?, shuffled: Boolean = false): Boolean = withContext(Dispatchers.IO) {
        val placement = QueuePlacement.Replace(0UL)
        when {
            id.startsWith(PAGE) -> {
                val route = mediaIdRoute(id.removePrefix(PAGE)) ?: return@withContext false
                library.open(route, if (route.showsReleases) CollectionCategory.ALBUMS else CollectionCategory.TRACKS,
                    "", null, false, app.rufin.rufin.browse.noFilters, null, null, true).view.playAll(placement, shuffled, null)
            }
            id.startsWith(SAVED) -> {
                val saved = pinned { it.saved?.id == id.removePrefix(SAVED) }?.saved ?: return@withContext false
                library.open(saved.list.route, saved.list.category, "", null, false, saved.list.filters, null, null, true)
                    .view.playAll(placement, shuffled, saved.name)
            }
            id.startsWith(ADDRESS) -> library.playUri(id.removePrefix(ADDRESS), null)
            id.isEmpty() && !query.isNullOrBlank() -> {
                val found = library.search(query, SearchMode.TITLE)
                val row = found.kinds.firstOrNull { it.rows.isNotEmpty() }?.rows?.first() ?: return@withContext false
                library.play(row, found.view, false, 0UL, placement, false, query)
            }
            id.startsWith(QUICK_MIX) -> if (library.playQuickMix(id.removePrefix(QUICK_MIX).toUInt(), placement))
                throw IllegalStateException(translate("No matching tracks found"))
            // A station Rufin keeps, with the channel of it a Saved entry pins, or one of the suggested.
            id.startsWith(STATION) -> id.removePrefix(STATION).let { station ->
                if (station.startsWith("k:")) station.removePrefix("k:").split('/', limit = 2).let { radio.play(it[0].toLong(), null, it.getOrNull(1)) }
                else radio.play(null, station.removePrefix("l:"), null)
            }
            id.startsWith(HOME) -> {
                val (section, index) = id.removePrefix(HOME).split(':').map { it.toInt() }
                val (view, sections, titles) = home ?: return@withContext false
                val shown = sections.getOrNull(section) ?: return@withContext false
                library.play(shown.rows.getOrNull(index) ?: return@withContext false, view, false, index.toULong(), placement,
                    false, titles.getOrNull(section) ?: shown.title)
            }
            id.startsWith(SEARCH) -> {
                val (kind, index, text) = id.removePrefix(SEARCH).split(':', limit = 3)
                val found = searched?.takeIf { it.first == text }?.second ?: return@withContext false
                val row = found.kinds.getOrNull(kind.toInt())?.rows?.getOrNull(index.toInt()) ?: return@withContext false
                library.play(row, found.view, false, index.toULong(), placement, false, text)
            }
            id.startsWith(ROW) -> {
                val (index, key) = id.removePrefix(ROW).split(':', limit = 2)
                val route = mediaIdRoute(key) ?: return@withContext false
                val view = view(route)
                val row = view.rows(index.toULong(), 1u, false).rows.firstOrNull() ?: return@withContext false
                library.play(row, view, false, index.toULong(), placement, false, null)
            }
            else -> return@withContext false
        }
        true
    }

    /** The Saved entry `match` finds, among all of them. */
    private suspend fun pinned(match: (AndroidBrowseRow) -> Boolean): AndroidBrowseRow? {
        var offset: ULong? = 0UL
        while (offset != null) {
            val page = library.pins(offset, 256u)
            page.rows.firstOrNull(match)?.let { return it }
            offset = page.nextOffset
        }
        return null
    }

    /** The page `route` as the browser read it last, or read again. */
    private suspend fun view(route: Route): AndroidView = synchronized(views) { views[routeMediaId(route)] }
        ?: library.open(route, if (route.showsReleases) CollectionCategory.ALBUMS else CollectionCategory.TRACKS,
            "", null, false, app.rufin.rufin.browse.noFilters, null, null, false).view.also { synchronized(views) { views[routeMediaId(route)] = it } }

    fun artwork(binding: ByteArray): Uri = ArtworkProvider.uri(service, player, binding)

    fun close() {
        library.destroy(); radio.destroy(); player.destroy()
    }

    companion object {
        /** How many pages the browser shows at its root, as tabs; the rest go under More. */
        @Volatile private var rootLimit = Int.MAX_VALUE

        /** The root a browser opens. It answers at once: a browser asks for it on the main thread and waits. */
        fun root(params: LibraryParams?): MediaItem {
            params?.extras?.getInt(MediaConstants.EXTRAS_KEY_ROOT_CHILDREN_LIMIT, 0)?.takeIf { it > 0 }?.let { rootLimit = it }
            return MediaItem.Builder().setMediaId(if (params?.isRecent == true) RECENT else ROOT).setMediaMetadata(
                MediaMetadata.Builder().setTitle(translate("Library")).setIsBrowsable(true).setIsPlayable(false)
                    .setMediaType(MediaMetadata.MEDIA_TYPE_FOLDER_MIXED).build()).build()
        }

        private const val ROOT = "root"
        private const val RECENT = "recent"
        private const val MORE = "more"
        private const val ROW = "row:"
        private const val HOME = "home:"
        private const val SEARCH = "search:"
        private const val STATION = "station:"
        private const val QUICK_MIX = "quick-mix:"
        private const val PAGE = "page:"
        private const val SAVED = "saved:"
        private const val ADDRESS = "address:"

        /** The id that plays `row` from the home screen, which lasts as long as the row's item does; None for a row
         *  that names nothing of its own to play. */
        fun playId(row: AndroidBrowseRow): String? = row.station?.let(::stationId) ?: row.saved?.let { SAVED + it.id }
            ?: row.route?.let { route -> if (route is Route.QuickMix) QUICK_MIX + route.v1 else PAGE + routeMediaId(route) }
            ?: row.track?.let { ADDRESS + it.mediaUri }

        fun playId(route: Route): String = PAGE + routeMediaId(route)
        fun addressId(mediaUri: String): String = ADDRESS + mediaUri
        fun savedId(id: String): String = SAVED + id
        fun quickMixId(entry: UInt): String = "$QUICK_MIX$entry"
        fun stationId(station: Station): String = STATION + (station.key?.let { key -> "k:$key" + station.channel?.let { "/$it" }.orEmpty() }
            ?: "l:${station.listed}")
        /** The rows a page lists at most in the car, past which its search finds them. */
        private const val LIMIT = 500

        /** A page of albums or artists, which shows their covers in a grid. */
        private val Route.listsCovers get() = this is Route.Home || this is Route.Albums || this is Route.Artists ||
            this is Route.AlbumArtists || this is Route.Genres || this is Route.Moods || showsReleases
    }
}
