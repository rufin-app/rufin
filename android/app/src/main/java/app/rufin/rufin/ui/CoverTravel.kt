package app.rufin.rufin.ui

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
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
    return with(travel.pages) { sharedElement(rememberSharedContentState(route), travel.page) }
}

/** Where the covers on screen stand, by their tile: what a tile opens over the page takes its cover from there. */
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

/** The cover in a sheet's header. Opened from a tile whose cover stands at [from], that cover flies here as the
 *  sheet rises: it is drawn over the sheet, in a window of its own, until it lands. */
@Composable
internal fun LandingCover(artwork: Cover, from: Rect?, size: Dp) {
    val flight = remember { Animatable(if (from == null) 1f else 0f) }
    val reduceMotion = LocalReduceMotion.current
    LaunchedEffect(Unit) {
        if (reduceMotion) flight.snapTo(1f) else flight.animateTo(1f, spring(dampingRatio = .9f, stiffness = Spring.StiffnessMediumLow))
    }
    val flying by remember { derivedStateOf { flight.value < 1f } }
    var place by remember { mutableStateOf<Rect?>(null) }
    // Where it stands whole, also while the rising sheet still has it below the screen's edge.
    Artwork(artwork, Modifier.size(size).onGloballyPositioned { place = Rect(it.positionInWindow(), it.size.toSize()) }
        .graphicsLayer { alpha = if (flight.value < 1f) 0f else 1f })
    if (!flying || from == null) return
    val still = remember(artwork) { artwork.copy(plays = null) }
    val wholeWindow = remember { object : PopupPositionProvider {
        override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize) = IntOffset.Zero
    } }
    Popup(wholeWindow, properties = PopupProperties(focusable = false, clippingEnabled = false)) {
        Box(Modifier.fillMaxSize()) {
            Artwork(still, Modifier.size(size).graphicsLayer {
                val to = place
                if (to == null || to.width <= 0f || from.width <= 0f) { alpha = 0f; return@graphicsLayer }
                val progress = flight.value
                val scale = from.width / to.width + (1f - from.width / to.width) * progress
                transformOrigin = TransformOrigin(0f, 0f)
                scaleX = scale
                scaleY = scale
                translationX = from.left + (to.left - from.left) * progress
                translationY = from.top + (to.top - from.top) * progress
                shape = RoundedCornerShape(8.dp.toPx() / scale)
                clip = true
            })
        }
    }
}
