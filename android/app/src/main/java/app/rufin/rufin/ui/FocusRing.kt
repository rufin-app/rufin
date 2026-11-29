package app.rufin.rufin.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** A ring around what a D-pad or a keyboard has focused; what holds the focus while touch drives the app
 *  (a seekbar, a field) shows none. Goes before the click. It runs along the inside of the edge, or `outset`
 *  outside it where the content reaches the edge, as a cover tile's title does. */
internal fun Modifier.focusRing(shape: Shape, outset: Dp = 0.dp): Modifier = composed {
    var focused by remember { mutableStateOf(false) }
    val color = MaterialTheme.colorScheme.onSurface
    val keys = LocalInputModeManager.current.inputMode == InputMode.Keyboard
    onFocusChanged { focused = it.isFocused }.then(if (focused && keys) Modifier.drawWithContent {
        drawContent()
        val stroke = 3.dp.toPx()
        val grow = outset.toPx() - stroke / 2
        val outline = shape.createOutline(Size(size.width + 2 * grow, size.height + 2 * grow), layoutDirection, this)
        translate(-grow, -grow) { drawOutline(outline, color, style = Stroke(stroke)) }
    } else Modifier)
}
