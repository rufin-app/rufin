package app.rufin.rufin.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.min
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import android.view.Gravity
import android.view.ViewGroup
import android.view.WindowManager
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.browse.CoverMosaic
import app.rufin.rufin.player.PlayerConnection

/** The app's one toast, `bottom` above the navigation bar. It is a window of its own, opened again for each new
 *  toast, so it shows over the sheets and dialogs open then; it takes no focus and no taps outside itself. A tap on
 *  it dismisses it; an operation's card that `opensDownloads` opens Downloads with it. */
@Composable
internal fun ToastHost(model: RufinConnection, player: PlayerConnection, bottom: Dp, openDownloads: () -> Unit) {
    val notice = model.toast ?: return
    // The window keeps clear of the navigation bar by itself. Its width is set: a window that wraps its
    // content is measured at a dialog's width first.
    val density = LocalDensity.current
    val lift = with(density) { (bottom + 8.dp).roundToPx() }
    val width = with(density) { min(LocalWindowInfo.current.containerDpSize.width - 32.dp, 480.dp).roundToPx() }
    key(model.toastKey) {
        Dialog({}, DialogProperties(dismissOnBackPress = false, dismissOnClickOutside = false, usePlatformDefaultWidth = false)) {
            val window = (LocalView.current.parent as DialogWindowProvider).window
            SideEffect {
                window.addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL)
                window.clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
                window.setLayout(width, ViewGroup.LayoutParams.WRAP_CONTENT)
                window.attributes = window.attributes.apply {
                    gravity = Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
                    y = lift
                    windowAnimations = android.R.style.Animation_Toast
                }
            }
            Toast(notice, model, player, Modifier.fillMaxWidth(), onClick = {
                model.dismissToast()
                if (notice.operation?.opensDownloads == true) openDownloads()
            }, onAction = { model.dismissToast(); notice.action?.run?.invoke() })
        }
    }
}

/** Rufin's toast: Material's snackbar in the accent's tint, with the action at its end and
 *  work in progress along its bottom edge. An operation shows up to four of its tracks' covers, its title and what
 *  happened. */
@Composable
private fun Toast(notice: RufinConnection.Notice, model: RufinConnection, player: PlayerConnection, modifier: Modifier,
    onClick: () -> Unit, onAction: () -> Unit) {
    Box(modifier.clip(SnackbarDefaults.shape).clickable(onClick = onClick)) {
        val scheme = MaterialTheme.colorScheme
        Snackbar(action = notice.action?.let { action -> {
            TextButton(onAction, colors = ButtonDefaults.textButtonColors(contentColor = scheme.primary)) { Text(action.label) }
        } }, containerColor = scheme.primaryContainer, contentColor = scheme.onPrimaryContainer) {
            val operation = notice.operation
            if (operation == null) Text(notice.message)
            else Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                val covers by produceState<List<ByteArray>?>(null, operation.previewUris, model.browse.library) {
                    value = model.browse.library?.trackArtworkBindings(operation.previewUris.take(4)).orEmpty()
                }
                covers?.let { CoverMosaic(it, player, 48.dp) } ?: Artwork(Cover.Pending, Modifier.size(48.dp))
                Column(Modifier.weight(1f)) {
                    Text(operation.title, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleSmall)
                    Text(operation.subtitle, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        if (notice.working) {
            val color = scheme.primary
            val track = scheme.primary.copy(alpha = .24f)
            val edge = Modifier.align(Alignment.BottomCenter).fillMaxWidth()
            val progress = notice.progress
            if (progress != null) LinearProgressIndicator({ progress }, edge, color, track, StrokeCap.Butt, gapSize = 0.dp, drawStopIndicator = {})
            else LinearProgressIndicator(edge, color, track, StrokeCap.Butt, gapSize = 0.dp)
        }
    }
}
