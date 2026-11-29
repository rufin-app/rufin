package app.rufin.rufin.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LocalReduceMotion
import kotlinx.coroutines.delay

/** What a page lists, for the shapes that stand in for it while it reads. */
internal enum class PageShape {
    /** Lines of text: a settings page, a report. */
    Lines,
    /** Rows with a cover. */
    Rows,
    /** Cover cards. */
    Grid,
    /** Home's shelves of cards. */
    Home,
    /** Under a detail page's header: its facts, its buttons and its tracks. */
    Tracks,
    /** Under a header that holds its facts: its buttons and its tracks. */
    ButtonsAndTracks,
    /** A detail page's tracks alone. */
    TrackRows,
}

/** A page's place while it reads: the shapes of what it will show, shimmering. They show only once the
 *  read is slow enough to notice, so a quick page draws once, with its content. */
@Composable
internal fun PageLoading(modifier: Modifier = Modifier.fillMaxSize(), shape: PageShape = PageShape.Lines) {
    val reduceMotion = LocalReduceMotion.current
    var slow by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { delay(120); slow = true }
    val shown by animateFloatAsState(if (slow) 1f else 0f, tween(if (reduceMotion) 0 else 160), label = "placeholders")
    val sweep = if (reduceMotion || !slow) null else rememberInfiniteTransition(label = "placeholderShimmer")
        .animateFloat(0f, 1f, infiniteRepeatable(tween(1300, easing = LinearEasing)), label = "placeholderShimmer")
    val base = MaterialTheme.colorScheme.onSurface.copy(alpha = .08f)
    val light = MaterialTheme.colorScheme.onSurface.copy(alpha = .17f)
    val loading = translate("Loading...")
    Canvas(modifier.graphicsLayer { alpha = shown }.semantics { contentDescription = loading }) {
        // The light passes over every shape at once, left to right.
        val brush = sweep?.value?.let { at ->
            val centre = (at * 2f - .5f) * size.width
            Brush.horizontalGradient(0f to base, .5f to light, 1f to base, startX = centre - size.width / 2f, endX = centre + size.width / 2f)
        } ?: SolidColor(base)
        placeholders(shape) { left, top, width, height, radius ->
            drawRoundRect(brush, Offset(left, top), Size(width, height), CornerRadius(radius))
        }
    }
}

private val WIDTHS = floatArrayOf(.62f, .46f, .7f, .4f, .56f, .5f)

/** Calls [draw] with each shape of [shape] that fits: left, top, width, height and corner radius. */
private fun DrawScope.placeholders(shape: PageShape, draw: (Float, Float, Float, Float, Float) -> Unit) {
    val edge = 16.dp.toPx()
    val bar = 12.dp.toPx()
    val thin = 10.dp.toPx()
    val round = 6.dp.toPx()
    val cover = 8.dp.toPx()
    val room = size.width - edge * 2
    fun rows(from: Float) {
        val step = 64.dp.toPx()
        val side = 48.dp.toPx()
        var top = from
        var index = 0
        while (top + side <= size.height) {
            val text = edge + side + 14.dp.toPx()
            draw(edge, top + (step - side) / 2f, side, side, cover)
            draw(text, top + 18.dp.toPx(), (room - side) * WIDTHS[index % WIDTHS.size], bar, round)
            draw(text, top + 38.dp.toPx(), (room - side) * WIDTHS[(index + 2) % WIDTHS.size] * .7f, thin, round)
            top += step
            index++
        }
    }
    fun tracks(from: Float) {
        val step = 56.dp.toPx()
        var top = from
        var index = 0
        while (top + step <= size.height) {
            draw(edge + 6.dp.toPx(), top + 22.dp.toPx(), 12.dp.toPx(), bar, round)
            draw(edge + 40.dp.toPx(), top + 22.dp.toPx(), (room - 96.dp.toPx()) * WIDTHS[index % WIDTHS.size], bar, round)
            draw(size.width - edge - 28.dp.toPx(), top + 22.dp.toPx(), 28.dp.toPx(), bar, round)
            top += step
            index++
        }
    }
    /** A row of cards from [left], as many as [columns], each [side] wide; returns where the row ends. */
    fun cards(top: Float, left: Float, side: Float, gap: Float, columns: Int): Float {
        repeat(columns) { column ->
            val x = left + column * (side + gap)
            draw(x, top, side, side, cover)
            draw(x, top + side + 10.dp.toPx(), side * .8f, bar, round)
            draw(x, top + side + 30.dp.toPx(), side * .5f, thin, round)
        }
        return top + side + 56.dp.toPx()
    }
    when (shape) {
        PageShape.Lines -> {
            val step = 56.dp.toPx()
            var top = 12.dp.toPx()
            var index = 0
            while (top + step <= size.height) {
                draw(edge, top + 12.dp.toPx(), room * WIDTHS[index % WIDTHS.size], bar, round)
                draw(edge, top + 32.dp.toPx(), room * WIDTHS[(index + 3) % WIDTHS.size] * .8f, thin, round)
                top += step
                index++
            }
        }
        PageShape.Rows -> rows(4.dp.toPx())
        PageShape.Grid -> {
            val gap = 12.dp.toPx()
            val columns = ((room + gap) / (128.dp.toPx() + gap)).toInt().coerceAtLeast(2)
            val side = (room - gap * (columns - 1)) / columns
            var top = 8.dp.toPx()
            while (top + side <= size.height) top = cards(top, edge, side, gap, columns)
        }
        PageShape.Home -> {
            val side = 128.dp.toPx()
            val gap = 12.dp.toPx()
            val columns = ((size.width - edge) / (side + gap)).toInt() + 1
            var top = 72.dp.toPx()
            repeat(2) {
                if (top + side > size.height) return@repeat
                draw(edge, top, 148.dp.toPx(), 16.dp.toPx(), round)
                top = cards(top + 34.dp.toPx(), edge, side, gap, columns)
            }
            rows(top)
        }
        PageShape.Tracks, PageShape.ButtonsAndTracks -> {
            val facts = shape == PageShape.Tracks
            if (facts) {
                val pill = 13.dp.toPx()
                draw(edge, 14.dp.toPx(), 52.dp.toPx(), 26.dp.toPx(), pill)
                draw(edge + 58.dp.toPx(), 14.dp.toPx(), 78.dp.toPx(), 26.dp.toPx(), pill)
            }
            val buttons = if (facts) 54.dp.toPx() else 12.dp.toPx()
            val tall = 44.dp.toPx()
            draw(edge, buttons, 116.dp.toPx(), tall, tall / 2f)
            draw(edge + 124.dp.toPx(), buttons, 100.dp.toPx(), tall, tall / 2f)
            draw(edge + 232.dp.toPx(), buttons, tall, tall, tall / 2f)
            tracks(buttons + tall + 20.dp.toPx())
        }
        PageShape.TrackRows -> tracks(0f)
    }
}

/** How much of a page's content shows: all of it, unless the page was [waiting] behind its placeholders,
 *  over which the content then fades in. */
@Composable
internal fun rememberArrival(waiting: Boolean): () -> Float {
    val reduceMotion = LocalReduceMotion.current
    val shown = remember { androidx.compose.animation.core.Animatable(1f) }
    LaunchedEffect(waiting) {
        if (waiting) shown.snapTo(0f) else if (shown.value < 1f) shown.animateTo(1f, tween(if (reduceMotion) 0 else 180))
    }
    return { shown.value }
}
