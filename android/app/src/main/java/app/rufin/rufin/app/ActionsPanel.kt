package app.rufin.rufin.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.BoundsTransform
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.ExperimentalAnimationApi
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.updateTransition
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.horizontalScroll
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.isSpecified
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import app.rufin.rufin.controller.ControllerConnection
import app.rufin.rufin.controller.remote
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.room.RoomAvatar
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.shared.playback.SleepTimerChoice
import app.rufin.rufin.shared.playback.SleepTimerView
import app.rufin.rufin.shared.rufin_core.Action as ConnectAction
import app.rufin.rufin.shared.rufin_core.Continuation as ContinuationOffer
import app.rufin.rufin.shared.rufin_core.RoomAction
import app.rufin.rufin.shared.rufin_core.RoomView
import app.rufin.rufin.shared.rufin_core.SleepTimerRequest
import app.rufin.rufin.shared.rufin_core.SleepTimerText
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.focusRing
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

/** The Actions panel: whether it is open, and its button, where a D-pad returns as it closes. */
internal class ActionsState {
    var open by mutableStateOf(false)
    val button = FocusRequester()
    /** The centre of the button's icon in the window, which the panel grows out of. */
    var anchor = Offset.Unspecified
}

/** The bottom bar's own height, over the system's: the panel rises from its top edge. */
private val BarHeight = 64.dp

private val Standard = CubicBezierEasing(.2f, 0f, 0f, 1f)
private val Decelerate = CubicBezierEasing(.05f, .7f, .1f, 1f)
private val Accelerate = CubicBezierEasing(.3f, 0f, .8f, .15f)

/** The icon kit's shortcut on the 16 px grid: a head whose corner is at (15, 4), and a tail curving away from that
 *  corner. Its head is rufin-go-down's arrow turned back 135°, with arms 8 long instead of 8.49. */
private val ShortcutHead = listOf(Offset(15f, 12f), Offset(15f, 4f), Offset(7f, 4f))
private val ShortcutTail = Path().apply {
    moveTo(15f, 4f); lineTo(11.951028f, 7.48454f); cubicTo(9.440212f, 10.354044f, 5.812906f, 12f, 2f, 12f); lineTo(1f, 12f)
}

/** The Actions button's icon. Opening, the shortcut pulls its tail in and swings its head round and down into the
 *  arrow that closes the panel; closing, the arrow swings back and the tail grows out again. */
@Composable
internal fun ActionsIcon(state: ActionsState, modifier: Modifier = Modifier.size(24.dp), tint: Color = LocalContentColor.current) {
    val reduce = LocalReduceMotion.current
    val progress = remember { Animatable(if (state.open) 1f else 0f) }
    // Which motion plays is picked at rest, so a tap halfway runs the same one back.
    var closing by remember { mutableStateOf(state.open) }
    LaunchedEffect(state.open) {
        val target = if (state.open) 1f else 0f
        if (progress.value == 1f - target) closing = !state.open
        val millis = if (reduce) 0 else ((if (closing) 440 else 480) * abs(target - progress.value)).roundToInt()
        progress.animateTo(target, tween(millis, easing = LinearEasing))
    }
    val tail = remember { PathMeasure().apply { setPath(ShortcutTail, false) } }
    Box(modifier.onPlaced { state.anchor = it.boundsInRoot().center }) {
        when (val shown = progress.value) {
            0f -> RufinIcon("rufin-shortcut-symbolic", null, Modifier.matchParentSize(), tint)
            1f -> RufinIcon("rufin-go-down-symbolic", null, Modifier.matchParentSize(), tint)
            else -> Canvas(Modifier.matchParentSize()) { drawSwing(if (closing) 1f - shown else shown, closing, tail, tint) }
        }
    }
}

/** The icon [time] into its opening or closing motion, drawn with the icons' own 2 px round strokes. */
private fun DrawScope.drawSwing(time: Float, closing: Boolean, tail: PathMeasure, color: Color) {
    fun phase(from: Float, to: Float) = Standard.transform(((time - from) / (to - from)).coerceIn(0f, 1f))
    // Opening, the tail goes first and the arms reach the arrow's length last; closing runs the other way round.
    val pulled = if (closing) 1f - phase(.45f, 1f) else phase(0f, .5f)
    val turn = if (closing) 1f - phase(.1f, .9f) else phase(.1f, .9f)
    val reach = if (closing) 1f - phase(0f, .6f) else phase(.3f, 1f)
    val degrees = 135f * turn
    val radians = Math.toRadians(degrees.toDouble())
    val c = cos(radians).toFloat()
    val s = sin(radians).toFloat()
    val corner = Offset(lerp(15f, 8f, turn), lerp(4f, 11f, turn))
    val arm = lerp(1f, 8.4853f / 8f, reach)
    val stroke = Stroke(2f, cap = StrokeCap.Round, join = StrokeJoin.Round)
    scale(size.minDimension / 16f, Offset.Zero) {
        val head = Path()
        ShortcutHead.forEachIndexed { index, point ->
            val d = (point - ShortcutHead[1]) * arm
            val at = corner + Offset(c * d.x - s * d.y, s * d.x + c * d.y)
            if (index == 0) head.moveTo(at.x, at.y) else head.lineTo(at.x, at.y)
        }
        drawPath(head, color, style = stroke)
        if (pulled < .995f) {
            val kept = Path().also { tail.getSegment(0f, tail.length * (1f - pulled), it, true) }
            translate(corner.x, corner.y) { rotate(degrees, Offset.Zero) { translate(-15f, -4f) { drawPath(kept, color, style = stroke) } } }
        }
    }
}

/** Where the panel was last placed: what it scales about and how far a drag must take it. */
private class PanelPlacement {
    var origin = TransformOrigin(.5f, 1f)
    var height = 0f
}

/** What Actions opens: Mix, the sleep timer, Rooms, the Controller and Rufin Connect as tiles, and the ones
 *  that are running as cards over them. It grows out of its button: a phone's rises from its bottom bar over a
 *  scrim and goes back down when dragged; a wide window's opens beside its button. The button, a tap outside or
 *  Back closes it. */
@Composable
internal fun ActionsPanel(state: ActionsState, model: RufinConnection, player: PlayerConnection,
    /** The panel spans the screen over the bottom bar, which stays in reach under the scrim. */
    phone: Boolean,
    /** In a wide window: the width of the rail or sidebar it opens beside, and how far up its button is. */
    start: Dp, bottom: Dp,
    onMix: () -> Unit, onSleepTimer: () -> Unit, onConnect: () -> Unit,
) {
    val reduce = LocalReduceMotion.current
    fun ms(millis: Int) = if (reduce) 0 else millis
    val focusManager = LocalFocusManager.current
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    val placed = remember { PanelPlacement() }
    // Followed while the shell is up, so the panel opens on the Controller as it is instead of finding out after.
    val controller = remember(model) { ControllerConnection(model) }
    LaunchedEffect(controller) { controller.observe() }
    // How far a phone's panel is dragged down; let go far or fast enough, it carries on down as it closes.
    var dragged by remember { mutableFloatStateOf(0f) }
    var flung by remember { mutableStateOf(false) }
    // A D-pad or a keyboard moves into the panel as it opens and back to its button as it closes; touch
    // focuses nothing.
    LaunchedEffect(state.open) {
        if (state.open) { dragged = 0f; flung = false; withFrameNanos { }; runCatching { focus.requestFocus() } }
        else if (focused && !runCatching { state.button.requestFocus() }.getOrDefault(false)) focusManager.clearFocus()
    }
    // Added as the panel opens, so it comes before the page's own ways back.
    if (state.open) BackHandler { state.open = false }
    val density = LocalDensity.current
    val dragToClose = remember(state) {
        object : NestedScrollConnection {
            // Pushed back up, the panel returns before its content scrolls.
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (available.y >= 0f || dragged <= 0f) return Offset.Zero
                val used = maxOf(available.y, -dragged)
                dragged += used
                return Offset(0f, used)
            }
            // What the content cannot scroll down any further moves the panel.
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                if (source != NestedScrollSource.UserInput || available.y <= 0f) return Offset.Zero
                dragged += available.y
                return Offset(0f, available.y)
            }
            override suspend fun onPreFling(available: Velocity): Velocity {
                if (dragged <= 0f) return Velocity.Zero
                if (dragged > placed.height * .28f || available.y > with(density) { 550.dp.toPx() }) { flung = true; state.open = false }
                else animate(dragged, 0f, animationSpec = tween(ms(280), easing = Decelerate)) { value, _ -> dragged = value }
                return available
            }
        }
    }
    Box(Modifier.fillMaxSize()) {
        AnimatedVisibility(state.open, enter = fadeIn(tween(ms(250))), exit = fadeOut(tween(ms(250)))) {
            // A tap outside closes; a D-pad stays in the panel.
            Box(Modifier.fillMaxSize()
                .then(if (phone) Modifier.navigationBarsPadding().padding(bottom = BarHeight)
                    .graphicsLayer { alpha = 1f - (dragged / (placed.height + 60.dp.toPx())).coerceIn(0f, 1f) }
                    .background(MaterialTheme.colorScheme.scrim.copy(alpha = .5f)) else Modifier)
                .focusProperties { canFocus = false }
                .clickable(remember { MutableInteractionSource() }, indication = null, onClickLabel = translate("Close")) { state.open = false })
        }
        // A phone's panel covers the mini player over the bar exactly: its margins and its lower corners.
        val place = if (phone) Modifier.align(Alignment.BottomCenter).navigationBarsPadding()
            .padding(start = 8.dp, end = 8.dp, bottom = BarHeight + 4.dp).statusBarsPadding().fillMaxWidth()
        else Modifier.align(Alignment.BottomStart).navigationBarsPadding()
            .padding(start = start + 8.dp, end = 8.dp, bottom = bottom).statusBarsPadding().padding(top = 8.dp).widthIn(max = 380.dp)
        AnimatedVisibility(state.open, place,
            enter = fadeIn(tween(ms(140))) + slideInVertically(tween(ms(380), easing = Decelerate)) { with(density) { 20.dp.roundToPx() } },
            exit = fadeOut(tween(ms(200))) + slideOutVertically(tween(ms(200), easing = Accelerate)) {
                with(density) { (if (flung) 90.dp else 16.dp).roundToPx() }
            }) {
            val arriving = transition.targetState == EnterExitState.Visible
            val grown by transition.animateFloat({
                if (targetState == EnterExitState.Visible) tween(ms(380), easing = Decelerate) else tween(ms(200), easing = Accelerate)
            }, "actionsPanelGrowth") { if (it == EnterExitState.Visible) 1f else 0f }
            // A flung panel only slides; otherwise it grows from the button and shrinks back towards it.
            val least = if (arriving) .88f else if (flung) 1f else .94f
            Surface(Modifier
                .onPlaced { at ->
                    val corner = at.positionInRoot()
                    placed.height = at.size.height.toFloat()
                    placed.origin = if (state.anchor.isSpecified && at.size.width > 0 && at.size.height > 0) TransformOrigin(
                        (state.anchor.x - corner.x) / at.size.width, (state.anchor.y - corner.y) / at.size.height) else TransformOrigin(.5f, 1f)
                }
                .graphicsLayer {
                    transformOrigin = placed.origin
                    scaleX = lerp(least, 1f, grown)
                    scaleY = scaleX
                    translationY = dragged
                }
                .then(if (phone) Modifier.nestedScroll(dragToClose) else Modifier)
                .focusRequester(focus).onFocusChanged { focused = it.hasFocus }.focusGroup(),
                shape = if (phone) RoundedCornerShape(28.dp, 28.dp, 16.dp, 16.dp) else RoundedCornerShape(28.dp),
                color = MaterialTheme.colorScheme.surfaceContainer, shadowElevation = 8.dp) {
                Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())
                    .padding(start = 12.dp, end = 12.dp, bottom = 12.dp, top = if (phone) 8.dp else 12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    // The handle of a panel that a drag takes down.
                    if (phone) Box(Modifier.align(Alignment.CenterHorizontally).size(32.dp, 4.dp)
                        .background(MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = .4f), CircleShape))
                    ActionsContent(this@AnimatedVisibility, model, player, controller, { run -> state.open = false; run() }, onMix, onSleepTimer, onConnect)
                }
            }
        }
    }
}

/** What runs, as the panel shows it: what each card needs, and whether the Controller has a card. */
private data class Shown(val timer: SleepTimerView?, val timerText: SleepTimerText?, val room: RoomView?,
    val offer: ContinuationOffer?, val controller: Boolean) {
    val cards = listOfNotNull("timer".takeIf { timer != null }, "room".takeIf { room != null },
        "connect".takeIf { offer != null }, "controller".takeIf { controller })
    val tiles = listOfNotNull("mix", "timer".takeIf { timer == null }, "room".takeIf { room == null },
        "controller".takeIf { !controller }, "connect".takeIf { offer == null })
}

/** The cards of what runs, then the tiles of the rest in two columns; an odd last tile spans both. A tile grows
 *  into its card and a card shrinks back into its tile, and the rest slide to their new places. As the panel
 *  opens, its rows arrive from the bottom up. */
@OptIn(ExperimentalLayoutApi::class, ExperimentalSharedTransitionApi::class, ExperimentalAnimationApi::class)
@Composable
private fun ActionsContent(panel: AnimatedVisibilityScope, model: RufinConnection, player: PlayerConnection, controller: ControllerConnection,
    /** Closes the panel for what opens over the app. */
    leave: (() -> Unit) -> Unit, onMix: () -> Unit, onSleepTimer: () -> Unit, onConnect: () -> Unit) {
    val context = LocalContext.current
    val reduce = LocalReduceMotion.current
    fun ms(millis: Int) = if (reduce) 0 else millis
    val rooms = model.room
    val (timer, timerText) = app.rufin.rufin.player.rememberSleepTimer(player)
    val status = controller.state
    val on = status?.settings?.enabled == true
    // The Controller's tile turns into its card unfolded on its switches; one that is on shows folded to its
    // address and Open, and its name or arrow unfolds the rest. One switched off here keeps its card, and
    // folding a card that is off turns it back into the tile. Both last until the panel closes.
    var controllerKept by remember { mutableStateOf(false) }
    var unfolded by remember { mutableStateOf(false) }
    val fold: () -> Unit = { if (!on && unfolded) { controllerKept = false; unfolded = false } else { unfolded = !unfolded } }

    var ending by remember { mutableStateOf(false) }
    if (ending) app.rufin.rufin.room.EndRoomDialog(rooms, { ending = false })
    var quickConnect by remember { mutableStateOf(false) }
    if (quickConnect) app.rufin.rufin.controller.QuickConnectDialog(controller) { quickConnect = false }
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
    val tiles = mapOf<String, Triple<String, String, () -> Unit>>(
        "mix" to Triple("rufin-mix-symbolic", "Mix") { leave(onMix) },
        "timer" to Triple("rufin-sleep-timer-symbolic", "Sleep timer") { leave(onSleepTimer) },
        "room" to Triple("rufin-people-symbolic", "Rooms") { leave { rooms.sheet = true } },
        "controller" to Triple("rufin-phonelink-symbolic", "Controller") { controllerKept = true; unfolded = true },
        "connect" to Triple("rufin-network-hotspot-symbolic", "Rufin Connect") { leave(onConnect) },
    )

    val motion = ms(380)
    val bounds = BoundsTransform { _, _ -> tween(motion, easing = Standard) }
    val layout = updateTransition(Shown(timer, timerText, rooms.room, model.connect.state?.continuation, controllerKept || on), "actionsLayout")
    SharedTransitionLayout {
        layout.AnimatedContent(Modifier.fillMaxWidth(), transitionSpec = {
            fadeIn(tween(motion)) togetherWith fadeOut(tween(motion)) using SizeTransform(false) { _, _ -> tween(motion, easing = Standard) }
        }, contentKey = { it.cards to it.tiles }) { shown ->
            // The same place in the other layout: a tile or a card again only moves, one that changes shape
            // grows or shrinks into the other.
            val other = if (shown.cards == layout.targetState.cards) layout.currentState else layout.targetState
            @Composable fun Modifier.shared(key: String, card: Boolean): Modifier =
                if ((key in other.cards) == card) sharedElement(rememberSharedContentState(key), this@AnimatedContent, boundsTransform = bounds)
                // Laid out at each in-between size, so neither side's text is drawn stretched to the other's width.
                else sharedBounds(rememberSharedContentState(key), this@AnimatedContent, boundsTransform = bounds,
                    resizeMode = SharedTransitionScope.ResizeMode.RemeasureToBounds,
                    clipInOverlayDuringTransition = OverlayClip(RoundedCornerShape(20.dp)))
            val rows = shown.cards.size + (shown.tiles.size + 1) / 2
            val lift = with(LocalDensity.current) { 14.dp.roundToPx() }
            fun Modifier.arrives(row: Int): Modifier = with(panel) {
                val delay = ms(50 + (rows - 1 - row) * 28)
                animateEnterExit(enter = fadeIn(tween(ms(320), delay)) + slideInVertically(tween(ms(320), delay, Decelerate)) { lift },
                    exit = ExitTransition.None)
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                shown.cards.forEachIndexed { row, key ->
                    val place = Modifier.arrives(row).shared(key, true)
                    when (key) {
                        "timer" -> shown.timer?.let { running ->
                            val left = when (val choice = running.choice) {
                                is SleepTimerChoice.Minutes -> running.endsAtUnixMillis?.let { (it - System.currentTimeMillis()) / (choice.minutes.toFloat() * 60_000f) }
                                is SleepTimerChoice.Tracks -> running.tracksLeft.toFloat() / choice.tracks.toFloat()
                            }?.coerceIn(0f, 1f) ?: 0f
                            ActionCard("rufin-sleep-timer-symbolic", translate("Sleep timer"), shown.timerText?.countdown, { leave(onSleepTimer) }, place,
                                trailing = {
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        shown.timerText?.let { CardButton(it.extend) { player.sleepTimer(SleepTimerRequest.Extend) } }
                                        CardButton(translate("Cancel")) { player.sleepTimer(SleepTimerRequest.Off) }
                                    }
                                }) {
                                LinearProgressIndicator(progress = { left }, Modifier.padding(top = 10.dp).fillMaxWidth().height(4.dp),
                                    drawStopIndicator = {}, gapSize = 0.dp, trackColor = LocalContentColor.current.copy(alpha = .16f))
                            }
                        }
                        "room" -> shown.room?.let { joined ->
                            val card = MaterialTheme.colorScheme.secondaryContainer
                            ActionCard("rufin-people-symbolic", translate("Rooms"),
                                listOfNotNull(translate("{count} listening").replace("{count}", joined.members.size.toString()),
                                    translate("Host").takeIf { joined.hosting }).joinToString(" · "), { leave { rooms.sheet = true } }, place,
                                trailing = {
                                    Row(horizontalArrangement = Arrangement.spacedBy((-8).dp)) {
                                        joined.members.take(5).forEach { RoomAvatar(rooms, it.name, it.avatar, 26.dp, Modifier.border(2.dp, card, CircleShape)) }
                                    }
                                }) {
                                FlowRow(Modifier.padding(top = 10.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    CardButton(translate("Chat"), badge = rooms.unread) { leave(rooms::openChat) }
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
                        "connect" -> shown.offer?.let { offer ->
                            ActionCard("rufin-network-hotspot-symbolic", translate("Rufin Connect"),
                                translate("Continue from {device}").replace("{device}", offer.name), { leave(onConnect) }, place,
                                trailing = { CardButton(translate("Continue"), accent = true) { leave { model.connect.action(ConnectAction.Continue(offer.device)) } } })
                        }
                        "controller" -> ActionCard("rufin-phonelink-symbolic", translate("Controller"),
                            (link?.substringBefore('#') ?: status?.address?.let { "http://$it/" })?.takeIf { on }, fold, place, expanded = unfolded,
                            trailing = {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (on) CardButton(translate("Open"), enabled = link != null) {
                                        withLink("Open") { controller.action("Open Controller") { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(it))) } }
                                    }
                                    FoldArrow(unfolded, fold)
                                }
                            }) {
                            AnimatedVisibility(unfolded, enter = expandVertically(tween(ms(220))) + fadeIn(),
                                exit = shrinkVertically(tween(ms(180))) + fadeOut()) {
                                Column(Modifier.padding(top = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                    Column {
                                        CardSwitch(translate("Enable Controller"), on, status != null) { enable ->
                                            if (!enable) controllerKept = true
                                            controller.enable(enable)
                                        }
                                        CardSwitch(translate("Allow remote connections"), status?.settings?.remote == true, status != null, controller::remote)
                                    }
                                    // One row that scrolls sideways, so the card keeps its height.
                                    if (on) Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        CardButton(translate("Quick Connect")) { quickConnect = true }
                                        CardButton(translate("Copy link"), enabled = link != null) { withLink("Copy link") { copy(it, "Copy link") } }
                                        CardButton(translate("Copy access token")) { controller.copyToken { copy(it, "Copy access token") } }
                                    }
                                }
                            }
                        }
                    }
                }
                shown.tiles.chunked(2).forEachIndexed { row, pair ->
                    Row(Modifier.arrives(shown.cards.size + row), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        pair.forEach { key ->
                            val (icon, label, open) = tiles.getValue(key)
                            ActionTile(icon, translate(label), Modifier.weight(1f).shared(key, false), open)
                        }
                    }
                }
            }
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
 *  more under them. Its name opens what its tile opened, or unfolds the card when [expanded] says whether it is. */
@Composable
private fun ActionCard(icon: String, title: String, summary: String?, onOpen: (() -> Unit)?, modifier: Modifier,
    expanded: Boolean? = null, trailing: @Composable () -> Unit = {}, content: @Composable ColumnScope.() -> Unit = {}) {
    Surface(modifier, shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                val shape = RoundedCornerShape(12.dp)
                Row(Modifier.weight(1f).focusRing(shape).clip(shape)
                    .then(if (onOpen != null) Modifier.clickable(role = Role.Button, onClick = onOpen) else Modifier)
                    .then(if (expanded != null && onOpen != null) Modifier.semantics {
                        if (expanded) collapse { onOpen(); true } else expand { onOpen(); true }
                    } else Modifier),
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

/** The arrow at a folding card's end, which turns over as the card unfolds. Its name does the same for a
 *  screen reader, so the arrow is only for touch. */
@Composable
private fun FoldArrow(unfolded: Boolean, onClick: () -> Unit) {
    val turn by animateFloatAsState(if (unfolded) 180f else 0f, tween(if (LocalReduceMotion.current) 0 else 220), label = "foldTurn")
    Box(Modifier.size(36.dp).clip(CircleShape).clearAndSetSemantics { }.clickable(onClick = onClick), contentAlignment = Alignment.Center) {
        RufinIcon("rufin-go-down-symbolic", null, Modifier.size(20.dp).graphicsLayer { rotationZ = turn },
            LocalContentColor.current.copy(alpha = .7f))
    }
}

/** A card's button: a pill on the card's shade, or in the accent for the one a card is there for. */
@Composable
private fun CardButton(label: String, accent: Boolean = false, enabled: Boolean = true,
    /** A count beside the label, such as unread chat lines. */
    badge: Int = 0, onClick: () -> Unit) {
    val content = LocalContentColor.current
    Surface(onClick, Modifier.height(36.dp).alpha(if (enabled) 1f else .38f).focusRing(CircleShape), enabled = enabled, shape = CircleShape,
        color = if (accent) MaterialTheme.colorScheme.primary else content.copy(alpha = .12f),
        contentColor = if (accent) MaterialTheme.colorScheme.onPrimary else content) {
        Row(Modifier.padding(horizontal = 14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(label, maxLines = 1, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
            if (badge > 0) Badge { Text(badge.toString()) }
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
