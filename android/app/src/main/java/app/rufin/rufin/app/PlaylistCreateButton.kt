package app.rufin.rufin.app

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.focusRing

/** One of the things the playlists' + makes: its icon, its name, and what it opens. */
internal class CreateAction(val icon: String, val label: String, val run: () -> Unit)

/** The round + floating over the playlists: it opens to what it makes, each by name, and turns into the ✕
 *  that folds them away. [focus] is where a D-pad lands on it. */
@Composable
internal fun PlaylistCreateButton(actions: List<CreateAction>, focus: FocusRequester, modifier: Modifier = Modifier) {
    var open by remember { mutableStateOf(false) }
    if (open) BackHandler { open = false }
    val time = if (LocalReduceMotion.current) 0 else 180
    Column(modifier, horizontalAlignment = Alignment.End) {
        AnimatedVisibility(open, enter = fadeIn(tween(time)) + expandVertically(tween(time), expandFrom = Alignment.Bottom),
            exit = fadeOut(tween(time)) + shrinkVertically(tween(time), shrinkTowards = Alignment.Bottom)) {
            Column(Modifier.padding(bottom = 16.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                actions.forEach { action ->
                    ExtendedFloatingActionButton(text = { Text(translate(action.label)) },
                        icon = { RufinIcon(action.icon, null, Modifier.size(24.dp)) }, onClick = { open = false; action.run() },
                        modifier = Modifier.focusRing(CircleShape), shape = CircleShape,
                        containerColor = MaterialTheme.colorScheme.secondaryContainer,
                        contentColor = MaterialTheme.colorScheme.onSecondaryContainer)
                }
            }
        }
        FloatingActionButton({ open = !open }, Modifier.focusRequester(focus).focusRing(CircleShape), shape = CircleShape,
            containerColor = MaterialTheme.colorScheme.primary, contentColor = MaterialTheme.colorScheme.onPrimary) {
            RufinIcon(if (open) "rufin-window-close-symbolic" else "rufin-list-add-symbolic", translate(if (open) "Close" else "Create"),
                Modifier.size(24.dp))
        }
    }
}
