package app.rufin.rufin.ui

import androidx.compose.runtime.Composable
import app.rufin.rufin.player.PlayerIconButton

/** A tool beside a page's content: a plain glyph in a round target, as a top bar's buttons, in the accent
 *  while what it toggles is on. */
@Composable
internal fun ToolButton(icon: String, label: String, enabled: Boolean = true, selected: Boolean = false, action: () -> Unit) {
    PlayerIconButton(icon, label, action, enabled = enabled, selected = selected, glyph = true)
}
