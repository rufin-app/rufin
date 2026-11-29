package app.rufin.rufin.ui

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.platform.LocalDensity
import app.rufin.rufin.player.PlayerConnection
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.shared.rufin_core.Route

/** The page change a tapped cover travels through: from its tile to the header of the page it opens, and
 *  back. [opened] is the tile that was tapped, the only one of a page that travels. */
@OptIn(ExperimentalSharedTransitionApi::class)
internal class CoverTravel(val pages: SharedTransitionScope, val page: AnimatedVisibilityScope, val opened: Any?)

/** Set where a page change carries the cover along; elsewhere a cover stays in its page. */
internal val LocalCoverTravel = compositionLocalOf<CoverTravel?> { null }

/** The cover of [route]'s page, in a tile or in that page's header: one cover on both pages. */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
internal fun Modifier.travellingCover(route: Route?): Modifier {
    val travel = LocalCoverTravel.current
    if (travel == null || route == null) return this
    // It lands as the page change ends: a spring would settle long after, and the page waits for it.
    val flight = tween<Rect>(if (LocalReduceMotion.current) 0 else PAGE_CHANGE_MILLIS, easing = FastOutSlowInEasing)
    return with(travel.pages) { sharedElement(rememberSharedContentState(route), travel.page, boundsTransform = { _, _ -> flight }) }
}

/** Where the covers on screen stand, by their tile: a page opened from a tile takes its cover from there. */
internal object CoverPlaces {
    private val places = HashMap<Any, () -> Rect?>()
    fun of(tile: Any): Rect? = places[tile]?.invoke()
    fun put(tile: Any, place: () -> Rect?) { places[tile] = place }
    fun remove(tile: Any, place: () -> Rect?) { if (places[tile] === place) places.remove(tile) }
}

/** Tells [CoverPlaces] where the cover of [tile] stands. */
@Composable
internal fun Modifier.coverPlace(tile: Any): Modifier {
    val placed = remember { arrayOfNulls<LayoutCoordinates>(1) }
    DisposableEffect(tile) {
        val place = { placed[0]?.takeIf { it.isAttached }?.boundsInWindow() }
        CoverPlaces.put(tile, place)
        onDispose { CoverPlaces.remove(tile, place) }
    }
    return onPlaced { placed[0] = it }
}

/** A cover on its way from the tile that opened [route]'s page to that page's header, where the page change
 *  does not carry it itself: the pages of search are no part of the library's. */
internal class CoverArrival(val route: Route, val from: Rect, val identity: ByteArray?) {
    /** Where the header's cover stands. */
    var to by mutableStateOf<Rect?>(null)
    var landed by mutableStateOf(false)
}

/** The cover arriving at the page shown, if one is. */
internal val LocalCoverArrival = compositionLocalOf<CoverArrival?> { null }

/** The header cover of [route]'s page: a cover arriving there lands on it, and it shows once that has. */
@Composable
internal fun Modifier.arrivingCover(route: Route?): Modifier {
    val arrival = LocalCoverArrival.current?.takeIf { it.route == route } ?: return this
    return onGloballyPositioned { arrival.to = Rect(it.positionInWindow(), it.size.toSize()) }
        .graphicsLayer { alpha = if (arrival.landed) 1f else 0f }
}

/** Flies what it is on from [from] to [to] as [progress] goes to 1, whatever size that is laid out with. */
private fun Modifier.flying(from: Rect, to: () -> Rect?, progress: () -> Float): Modifier = graphicsLayer {
    val to = to()
    if (to == null || to.width <= 0f || from.width <= 0f || size.width <= 0f) { alpha = 0f; return@graphicsLayer }
    val at = progress()
    val scale = (from.width + (to.width - from.width) * at) / size.width
    transformOrigin = TransformOrigin(0f, 0f)
    scaleX = scale
    scaleY = scale
    translationX = from.left + (to.left - from.left) * at
    translationY = from.top + (to.top - from.top) * at
}

/** Draws [arrival]'s cover over the shell, which fills the window: where its tile had it, then on its way to
 *  the header of the page it opened once that says where its cover stands. A page without one lets it go. */
@Composable
internal fun ArrivingCover(arrival: CoverArrival, player: PlayerConnection) {
    val flight = remember(arrival) { Animatable(0f) }
    val reduceMotion = LocalReduceMotion.current
    LaunchedEffect(arrival) {
        try {
            val placed = withTimeoutOrNull(450) { snapshotFlow { arrival.to }.first { it != null } }
            if (placed != null && !reduceMotion) flight.animateTo(1f, spring(dampingRatio = .9f, stiffness = Spring.StiffnessMediumLow))
        } finally { arrival.landed = true }
    }
    if (arrival.landed) return
    val side = (arrival.to ?: arrival.from).width
    val artwork = rememberArtwork(arrival.identity, player, side.toInt())
    val still = remember(artwork) { artwork.copy(plays = null) }
    var origin by remember { mutableStateOf(Offset.Zero) }
    Box(Modifier.fillMaxSize().onGloballyPositioned { origin = it.positionInWindow() }) {
        Artwork(still, Modifier.size(with(LocalDensity.current) { side.toDp() })
            .flying(arrival.from.translate(-origin), { (arrival.to ?: arrival.from).translate(-origin) }) { flight.value })
    }
}
