package app.rufin.rufin.ui

import androidx.compose.foundation.focusGroup
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester

/** The body of the page on screen: a D-pad lands in it when a page opens under it, and Down from the
 *  page's bar goes there. Null where no shell places the focus. */
internal val LocalPageBody = staticCompositionLocalOf<FocusRequester?> { null }

/** Marks a page's body; only the page on show takes the D-pad. */
internal fun Modifier.pageBody(shown: Boolean = true): Modifier = composed {
    val body = LocalPageBody.current
    if (body != null && shown) focusRequester(body).focusGroup() else this
}

/** A page's bar: Down leaves any of its buttons for the body under it, not for whatever lies nearest. */
internal fun Modifier.pageBar(): Modifier = composed {
    val body = LocalPageBody.current
    if (body != null) focusProperties { down = body } else this
}
