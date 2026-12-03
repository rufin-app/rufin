package app.rufin.rufin.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.tween
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.SheetState
import androidx.compose.material3.SheetValue
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.dp
import app.rufin.rufin.settings.LocalReduceMotion

/** A sheet that comes up unhurried. Material 1.4 keeps a sheet's own motion to itself,
 *  so the sheet starts where it rests ([state]) and this brings it up from the window's edge. */
@OptIn(ExperimentalMaterial3Api::class)
internal class SheetRise(val state: SheetState, private val risen: Animatable<Float, *>, private val window: Int) {
    private var top = 0f
    private val shown = Animatable(1f)
    /** On the sheet: where it stands as it rises, and how much of it shows. */
    val place: Modifier = Modifier.onPlaced { top = it.positionInWindow().y }
        .graphicsLayer { translationY = (1f - risen.value) * (window - top).coerceAtLeast(0f); alpha = shown.value }
    /** The page's dim, which deepens as the sheet rises. */
    fun scrim(color: Color) = color.copy(alpha = color.alpha * risen.value * shown.value)
    /** The sheet fades where it stands, for what it leaves standing there. */
    suspend fun dissolve(reduceMotion: Boolean) = shown.animateTo(0f, tween(if (reduceMotion) 0 else 120))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun rememberSheetRise(skipPartiallyExpanded: Boolean): SheetRise {
    val density = LocalDensity.current
    val window = LocalWindowInfo.current.containerSize.height
    val reduceMotion = LocalReduceMotion.current
    val risen = remember { Animatable(if (reduceMotion) 1f else 0f) }
    LaunchedEffect(risen) { risen.animateTo(1f, tween(400, easing = CubicBezierEasing(.05f, .7f, .1f, 1f))) }
    // The value Material would rise to: starting there, it has nothing left to animate.
    val state = remember(skipPartiallyExpanded, density) {
        SheetState(if (skipPartiallyExpanded) setOf(SheetValue.Hidden, SheetValue.Expanded)
            else setOf(SheetValue.Hidden, SheetValue.PartiallyExpanded, SheetValue.Expanded), { with(density) { 56.dp.toPx() } }, { with(density) { 125.dp.toPx() } },
            if (skipPartiallyExpanded) SheetValue.Expanded else SheetValue.PartiallyExpanded)
    }
    return remember(state, window) { SheetRise(state, risen, window) }
}
