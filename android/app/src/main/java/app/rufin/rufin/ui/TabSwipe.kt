package app.rufin.rufin.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.rufin.rufin.settings.LocalReduceMotion
import kotlinx.coroutines.launch
import kotlin.math.abs

/** What sits under a row of tabs: a sideways swipe moves to the tab beside. The content follows the finger,
 *  and the tab picked comes in from the side it sits on. A slider or a row that takes the drag itself keeps it. */
internal fun <T> Modifier.tabSwipe(tabs: List<T>, picked: T, onPick: (T) -> Unit): Modifier = composed {
    if (tabs.size < 2) return@composed this
    val scope = rememberCoroutineScope()
    val reduceMotion = LocalReduceMotion.current
    val threshold = with(LocalDensity.current) { 56.dp.toPx() }
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    // The gesture outlives a composition, so it reads the tabs and the pick of the latest one.
    val index by rememberUpdatedState(tabs.indexOf(picked))
    val shown by rememberUpdatedState(tabs)
    val pick by rememberUpdatedState(onPick)
    val settled = remember { Animatable(0f) }
    var dragging by remember { mutableStateOf(false) }
    var dragged by remember { mutableFloatStateOf(0f) }
    // The tab a drag of this distance leads to: the next one against the reading direction, the previous along it.
    fun beside(distance: Float) = shown.getOrNull(index + if ((distance < 0f) != rtl) 1 else -1)
    // The content springs back to its place from `from`, where the drag left it or where the picked tab comes in.
    fun settle(from: Float) = scope.launch {
        settled.snapTo(from)
        dragging = false
        settled.animateTo(0f, spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow))
    }
    // Clipped, so the content slides under what stands beside it, a tablet's sidebar or an open page.
    clipToBounds().pointerInput(threshold, rtl) {
        detectHorizontalDragGestures(
            onDragStart = { dragged = 0f; dragging = true },
            onHorizontalDrag = { change, amount ->
                // The first and the last tab have nothing on their far side to drag towards.
                dragged = (dragged + amount).takeIf { beside(it) != null } ?: 0f
                if (dragged != 0f) change.consume()
            },
            onDragEnd = {
                val next = beside(dragged)?.takeIf { abs(dragged) > threshold }
                if (next == null) settle(dragged)
                else { pick(next); settle(if (dragged < 0f) threshold else -threshold) }
            },
            onDragCancel = { settle(dragged) })
    }.graphicsLayer {
        val distance = if (reduceMotion) 0f else if (dragging) dragged else settled.value
        translationX = distance
        alpha = 1f - (abs(distance) / (2 * threshold)).coerceIn(0f, .6f)
    }
}
