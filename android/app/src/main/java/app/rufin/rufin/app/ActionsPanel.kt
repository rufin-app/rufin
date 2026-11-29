package app.rufin.rufin.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.rufin.rufin.controller.ControllerConnection
import app.rufin.rufin.controller.remote
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.room.RoomAvatar
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.shared.playback.SleepTimerChoice
import app.rufin.rufin.shared.rufin_core.Action as ConnectAction
import app.rufin.rufin.shared.rufin_core.RoomAction
import app.rufin.rufin.shared.rufin_core.SleepTimerRequest
import app.rufin.rufin.shared.rufin_core.sleepTimerText
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.focusRing
import kotlinx.coroutines.delay

/** The Actions panel: whether it is open, and its button, where a D-pad returns as it closes. */
internal class ActionsState {
    var open by mutableStateOf(false)
    val button = FocusRequester()
}

/** The bottom bar's own height, over the system's: the panel rises from its top edge. */
private val BarHeight = 64.dp

/** The Actions button's icon: the rocket turns a quarter and fades into the arrow that closes the panel. */
@Composable
internal fun ActionsIcon(open: Boolean, modifier: Modifier = Modifier.size(24.dp), tint: Color = LocalContentColor.current) {
    val turn by animateFloatAsState(if (open) 1f else 0f, tween(if (LocalReduceMotion.current) 0 else 280), label = "actionsIcon")
    Box(modifier) {
        RufinIcon("rufin-rocket-symbolic", null, Modifier.matchParentSize().graphicsLayer { rotationZ = 90f * turn; alpha = 1f - turn }, tint)
        RufinIcon("rufin-go-down-symbolic", null, Modifier.matchParentSize().graphicsLayer { rotationZ = 90f * turn - 90f; alpha = turn }, tint)
    }
}

/** What Actions opens: Mix, the sleep timer, Rooms, the Controller and Rufin Connect as tiles, and the ones
 *  that are running as cards over them. A phone's rises from its bottom bar over a scrim; a wide window's
 *  opens beside its button. The button, a tap outside or Back closes it. */
@Composable
internal fun ActionsPanel(state: ActionsState, model: RufinConnection, player: PlayerConnection,
    /** The panel spans the screen over the bottom bar, which stays in reach under the scrim. */
    phone: Boolean,
    /** In a wide window: the width of the rail or sidebar it opens beside, and how far up its button is. */
    start: Dp, bottom: Dp,
    onMix: () -> Unit, onSleepTimer: () -> Unit, onConnect: () -> Unit,
) {
    val time = if (LocalReduceMotion.current) 0 else 250
    val focusManager = LocalFocusManager.current
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    // A D-pad or a keyboard moves into the panel as it opens and back to its button as it closes; touch
    // focuses nothing.
    LaunchedEffect(state.open) {
        if (state.open) { withFrameNanos { }; runCatching { focus.requestFocus() } }
        else if (focused && !runCatching { state.button.requestFocus() }.getOrDefault(false)) focusManager.clearFocus()
    }
    // Added as the panel opens, so it comes before the page's own ways back.
    if (state.open) BackHandler { state.open = false }
    val rise = with(LocalDensity.current) { 32.dp.roundToPx() }
    val ease = CubicBezierEasing(.2f, 0f, 0f, 1f)
    Box(Modifier.fillMaxSize()) {
        AnimatedVisibility(state.open, enter = fadeIn(tween(time)), exit = fadeOut(tween(time))) {
            // A tap outside closes; a D-pad stays in the panel.
            Box(Modifier.fillMaxSize()
                .then(if (phone) Modifier.navigationBarsPadding().padding(bottom = BarHeight)
                    .background(MaterialTheme.colorScheme.scrim.copy(alpha = .5f)) else Modifier)
                .focusProperties { canFocus = false }
                .clickable(remember { MutableInteractionSource() }, indication = null, onClickLabel = translate("Close")) { state.open = false })
        }
        val place = if (phone) Modifier.align(Alignment.BottomCenter).navigationBarsPadding()
            .padding(start = 8.dp, end = 8.dp, bottom = BarHeight + 8.dp).statusBarsPadding().fillMaxWidth()
        else Modifier.align(Alignment.BottomStart).navigationBarsPadding()
            .padding(start = start + 8.dp, end = 8.dp, bottom = bottom).statusBarsPadding().padding(top = 8.dp).widthIn(max = 380.dp)
        AnimatedVisibility(state.open, place,
            enter = fadeIn(tween(time * 4 / 5)) + slideInVertically(tween(time * 6 / 5, easing = ease)) { rise },
            exit = fadeOut(tween(time * 4 / 5)) + slideOutVertically(tween(time * 6 / 5, easing = ease)) { rise }) {
            Surface(Modifier.focusRequester(focus).onFocusChanged { focused = it.hasFocus }.focusGroup(),
                shape = RoundedCornerShape(28.dp), color = MaterialTheme.colorScheme.surfaceContainer, shadowElevation = 8.dp) {
                Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    ActionsContent(model, player, { run -> state.open = false; run() }, onMix, onSleepTimer, onConnect)
                }
            }
        }
    }
}

/** The cards of what runs, then the tiles of the rest in two columns; an odd last tile spans both. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ColumnScope.ActionsContent(model: RufinConnection, player: PlayerConnection,
    /** Closes the panel for what opens over the app. */
    leave: (() -> Unit) -> Unit, onMix: () -> Unit, onSleepTimer: () -> Unit, onConnect: () -> Unit) {
    val context = LocalContext.current
    val rooms = model.room
    val room = rooms.room
    val continuation = model.connect.state?.continuation
    val (timer, timerText) = app.rufin.rufin.player.rememberSleepTimer(player)
    val controller = remember(model) { ControllerConnection(model) }
    LaunchedEffect(controller) { controller.observe() }
    val status = controller.state
    // The Controller's tile turns into its card, which turns nothing on; a Controller that is on shows as one.
    var controllerOpen by remember { mutableStateOf(false) }

    timer?.let { running ->
        val left = when (val choice = running.choice) {
            is SleepTimerChoice.Minutes -> running.endsAtUnixMillis?.let { (it - System.currentTimeMillis()) / (choice.minutes.toFloat() * 60_000f) }
            is SleepTimerChoice.Tracks -> running.tracksLeft.toFloat() / choice.tracks.toFloat()
        }?.coerceIn(0f, 1f) ?: 0f
        ActionCard("rufin-sleep-timer-symbolic", translate("Sleep timer"), timerText?.countdown, { leave(onSleepTimer) },
            trailing = { CardButton(translate("Cancel")) { player.sleepTimer(SleepTimerRequest.Off) } }) {
            LinearProgressIndicator(progress = { left }, Modifier.fillMaxWidth().height(4.dp), drawStopIndicator = {}, gapSize = 0.dp,
                trackColor = LocalContentColor.current.copy(alpha = .16f))
        }
    }
    room?.let { joined ->
        var ending by remember { mutableStateOf(false) }
        if (ending) app.rufin.rufin.room.EndRoomDialog(rooms, { ending = false })
        val card = MaterialTheme.colorScheme.secondaryContainer
        ActionCard("rufin-people-symbolic", translate("Rooms"),
            listOfNotNull(translate("{count} listening").replace("{count}", joined.members.size.toString()),
                translate("Host").takeIf { joined.hosting }).joinToString(" · "), { leave { rooms.sheet = true } },
            trailing = {
                Row(horizontalArrangement = Arrangement.spacedBy((-8).dp)) {
                    joined.members.take(5).forEach { RoomAvatar(it.name, 26.dp, Modifier.border(2.dp, card, CircleShape)) }
                }
            }) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                CardButton(translate("Share invite")) {
                    context.startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain")
                        .putExtra(Intent.EXTRA_TEXT, joined.invite), translate("Share invite")))
                }
                CardButton(translate(if (joined.hosting) "End room" else "Leave room")) {
                    if (joined.hosting) ending = true else rooms.action(RoomAction.Leave)
                }
            }
        }
    }
    continuation?.let { offer ->
        ActionCard("rufin-network-hotspot-symbolic", translate("Rufin Connect"),
            translate("Continue from {device}").replace("{device}", offer.name), { leave(onConnect) },
            trailing = { CardButton(translate("Continue"), accent = true) { leave { model.connect.action(ConnectAction.Continue(offer.device)) } } })
    }
    val controllerCard = controllerOpen || status?.settings?.enabled == true
    if (controllerCard) {
        val links = controller.links
        val link = links.firstOrNull()
        // Reachable at several addresses, Open and Copy link ask which, as the desktop's do.
        var asking by remember { mutableStateOf<Pair<String, (String) -> Unit>?>(null) }
        fun withLink(title: String, act: (String) -> Unit) { if (links.size > 1) asking = title to act else link?.let(act) }
        asking?.let { (title, act) ->
            app.rufin.rufin.settings.ChoiceSheet<String?>(translate(title), null, links.map { it to it.substringBefore('#') }, { asking = null }) { picked ->
                asking = null
                picked?.let(act)
            }
        }
        fun copy(text: String, label: String) {
            (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager)
                .setPrimaryClip(ClipData.newPlainText(translate("Controller"), text))
            model.showFeedback(translate(label))
        }
        ActionCard("rufin-phonelink-symbolic", translate("Controller"),
            (link?.substringBefore('#') ?: status?.address?.let { "http://$it/" })?.takeIf { status?.settings?.enabled == true }, null) {
            Column {
                CardSwitch(translate("Enable Controller"), status?.settings?.enabled == true, status != null, controller::enable)
                CardSwitch(translate("Allow remote connections"), status?.settings?.remote == true, status != null, controller::remote)
            }
            if (status?.settings?.enabled == true) FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                CardButton(translate("Open"), enabled = link != null) {
                    withLink("Open") { controller.action("Open Controller") { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(it))) } }
                }
                CardButton(translate("Copy link"), enabled = link != null) { withLink("Copy link") { copy(it, "Copy link") } }
                CardButton(translate("Copy access token")) { controller.copyToken { copy(it, "Copy access token") } }
            }
        }
    }

    val tiles = buildList<Triple<String, String, () -> Unit>> {
        add(Triple("rufin-mix-symbolic", "Mix") { leave(onMix) })
        if (timer == null) add(Triple("rufin-sleep-timer-symbolic", "Sleep timer") { leave(onSleepTimer) })
        if (room == null) add(Triple("rufin-people-symbolic", "Rooms") { leave { rooms.sheet = true } })
        if (!controllerCard) add(Triple("rufin-phonelink-symbolic", "Controller") { controllerOpen = true })
        if (continuation == null) add(Triple("rufin-network-hotspot-symbolic", "Rufin Connect") { leave(onConnect) })
    }
    tiles.chunked(2).forEach { pair ->
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            pair.forEach { (icon, label, open) -> ActionTile(icon, translate(label), Modifier.weight(1f), open) }
        }
    }
}

/** A tile of the panel: the icon and the name of what it opens. */
@Composable
private fun ActionTile(icon: String, label: String, modifier: Modifier, onClick: () -> Unit) {
    val shape = RoundedCornerShape(20.dp)
    Surface(onClick, modifier.height(56.dp).focusRing(shape), shape = shape, color = MaterialTheme.colorScheme.surfaceContainerHighest) {
        Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            RufinIcon(icon, null, Modifier.size(24.dp))
            Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold)
        }
    }
}

/** Something that runs, over the tiles: its icon, its name and its state, what acts on it at the end, and
 *  more under them. Its name opens what its tile opened. */
@Composable
private fun ActionCard(icon: String, title: String, summary: String?, onOpen: (() -> Unit)?,
    trailing: @Composable () -> Unit = {}, content: @Composable ColumnScope.() -> Unit = {}) {
    Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                val shape = RoundedCornerShape(12.dp)
                Row(Modifier.weight(1f).focusRing(shape).clip(shape)
                    .then(if (onOpen != null) Modifier.clickable(role = Role.Button, onClick = onOpen) else Modifier),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    RufinIcon(icon, null, Modifier.size(24.dp), MaterialTheme.colorScheme.primary)
                    Column(Modifier.weight(1f)) {
                        Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.SemiBold)
                        summary?.let {
                            Text(it, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall,
                                color = LocalContentColor.current.copy(alpha = .7f))
                        }
                    }
                }
                trailing()
            }
            content()
        }
    }
}

/** A card's button: a pill on the card's shade, or in the accent for the one a card is there for. */
@Composable
private fun CardButton(label: String, accent: Boolean = false, enabled: Boolean = true, onClick: () -> Unit) {
    val content = LocalContentColor.current
    Surface(onClick, Modifier.height(36.dp).alpha(if (enabled) 1f else .38f).focusRing(CircleShape), enabled = enabled, shape = CircleShape,
        color = if (accent) MaterialTheme.colorScheme.primary else content.copy(alpha = .12f),
        contentColor = if (accent) MaterialTheme.colorScheme.onPrimary else content) {
        Box(Modifier.padding(horizontal = 14.dp), contentAlignment = Alignment.Center) {
            Text(label, maxLines = 1, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
        }
    }
}

/** A switch of a card, as its settings page names it. */
@Composable
private fun CardSwitch(label: String, checked: Boolean, enabled: Boolean, onChange: (Boolean) -> Unit) {
    val shape = RoundedCornerShape(12.dp)
    Row(Modifier.fillMaxWidth().heightIn(min = 44.dp).focusRing(shape).clip(shape)
        .toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(label, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        Switch(checked, null, enabled = enabled)
    }
}
