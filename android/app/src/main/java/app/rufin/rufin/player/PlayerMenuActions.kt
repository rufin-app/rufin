package app.rufin.rufin.player

import app.rufin.rufin.ui.RufinSlider

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import app.rufin.rufin.shared.library.QueueRepeatMode
import app.rufin.rufin.ui.focusRing
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.rufin.rufin.browse.MediaMenuBackdrop
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.shared.playback.SleepTimerChoice
import app.rufin.rufin.shared.playback.SleepTimerView
import app.rufin.rufin.shared.rufin_core.SleepTimerRequest
import app.rufin.rufin.shared.rufin_core.SleepTimerText
import app.rufin.rufin.shared.rufin_core.sleepTimerPresets
import app.rufin.rufin.shared.rufin_core.sleepTimerText
import app.rufin.rufin.ui.ChoiceChip
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.SegmentedPill
import app.rufin.rufin.settings.settingsTextFieldColors
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

/** The running timer and its texts, counting a running time down every second. */
@Composable
internal fun rememberSleepTimer(player: PlayerConnection): Pair<SleepTimerView?, SleepTimerText?> {
    val timer by remember(player) { derivedStateOf { player.playback?.controls?.sleepTimer } }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(timer) {
        now = System.currentTimeMillis()
        while (timer?.endsAtUnixMillis != null) { delay(1_000 - now % 1_000); now = System.currentTimeMillis() }
    }
    return timer to timer?.let { sleepTimerText(it, now) }
}

/** The row atop the player's More sheet: Auto DJ, Mix and Sleep timer. */
@Composable
internal fun PlayerMenuActions(player: PlayerConnection, onMix: () -> Unit, onSleepTimer: () -> Unit, onAutoDjSettings: () -> Unit) {
    val autoDj by remember(player) { derivedStateOf { player.playback?.controls?.autoDjEnabled == true } }
    val (timer, text) = rememberSleepTimer(player)
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
        Row(Modifier.fillMaxWidth().padding(bottom = 8.dp)) {
            // A station plays alone: Mix and Auto DJ have no queue to fill. A room's Auto DJ is its host's.
            PlayerMenuTile("rufin-auto-dj-symbolic", translate("Auto DJ"), Modifier.weight(1f), active = autoDj,
                enabled = !player.live && player.model.room.room?.hosting != false,
                onClick = player::autoDj, onLongClick = onAutoDjSettings, longClickLabel = translate("Settings"))
            PlayerMenuTile("rufin-mix-symbolic", translate("Mix"), Modifier.weight(1f), enabled = !player.live, onClick = onMix)
            PlayerMenuTile("rufin-sleep-timer-symbolic", text?.short?.ifEmpty { null } ?: translate("Sleep timer"),
                Modifier.weight(1f), active = timer != null, onClick = onSleepTimer)
        }
        HorizontalDivider(Modifier.padding(top = 4.dp, bottom = 8.dp))
    }
}

/** The queue's bar: Auto DJ and Sleep timer by name, as the More sheet's tiles. Shuffle and Repeat stand
 *  either side of them by [transport], 0 while a transport beside the queue holds them and 1 once it does not. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun QueueModes(player: PlayerConnection, modifier: Modifier = Modifier, transport: () -> Float = { 0f }, onAutoDjSettings: () -> Unit) {
    val controls by remember(player) { derivedStateOf { player.playback?.controls } }
    val (timer, text) = rememberSleepTimer(player)
    var sleepTimer by remember { mutableStateOf(false) }
    val repeat = controls?.repeatMode ?: QueueRepeatMode.OFF
    val rooms = player.model.room
    // A station plays alone: it has no order to set.
    val ordered = !player.live
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        QueueModeSide(transport, start = true) {
            QueueMode("rufin-shuffle-symbolic", translate("Shuffle"), null, Modifier.size(44.dp), active = controls?.shuffleEnabled == true,
                enabled = ordered, onClick = player::shuffle)
        }
        QueueMode("rufin-auto-dj-symbolic", translate("Auto DJ"), translate("Auto DJ"), Modifier.weight(1f).height(44.dp),
            // A room's Auto DJ is its host's to turn on and off.
            active = controls?.autoDjEnabled == true, enabled = ordered && rooms.room?.hosting != false, onClick = player::autoDj,
            onLongClick = onAutoDjSettings, longClickLabel = translate("Settings"))
        Spacer(Modifier.width(6.dp))
        QueueMode("rufin-sleep-timer-symbolic", translate("Sleep timer"), text?.short?.ifEmpty { null } ?: translate("Sleep timer"),
            Modifier.weight(1f).height(44.dp), active = timer != null, onClick = { sleepTimer = true })
        Spacer(Modifier.width(6.dp))
        // Room by name while the bar has the width; its icon alone once Shuffle and Repeat join the bar.
        QueueMode("rufin-people-symbolic", translate("Room"), translate("Room"), Modifier.height(44.dp), active = rooms.room != null,
            fold = transport, onClick = { rooms.sheet = true })
        QueueModeSide(transport, start = false) {
            QueueMode(if (repeat == QueueRepeatMode.ONE) "rufin-repeat-one-symbolic" else "rufin-repeat-symbolic",
                translate(when (repeat) { QueueRepeatMode.ONE -> "Repeat one"; QueueRepeatMode.ALL -> "Repeat all"; else -> "Repeat off" }),
                null, Modifier.size(44.dp), active = repeat != QueueRepeatMode.OFF, enabled = ordered, onClick = player::repeat)
        }
    }
    if (sleepTimer) SleepTimerSheet(player) { sleepTimer = false }
}

/** Shuffle or Repeat beside the bar's named buttons: as wide as [shown] of its button and the gap to them. */
@Composable
private fun QueueModeSide(shown: () -> Float, start: Boolean, content: @Composable () -> Unit) {
    Box(Modifier.graphicsLayer { alpha = shown() }.clipToBounds().layout { measurable, constraints ->
        val placeable = measurable.measure(constraints)
        val width = (placeable.width * shown()).roundToInt()
        layout(width, placeable.height) { placeable.place(if (start) width - placeable.width else 0, 0) }
    }.padding(start = if (start) 0.dp else 6.dp, end = if (start) 6.dp else 0.dp)) { content() }
}

/** A button of the queue's bar: filled like the player's tools, in the accent while its mode is on. [text],
 *  where it has one, names it beside its icon. With [fold] the button is as wide as its name at 0 and a
 *  square of its icon at 1. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun QueueMode(icon: String, label: String, text: String?, modifier: Modifier, active: Boolean, enabled: Boolean = true,
    fold: (() -> Float)? = null, onClick: () -> Unit, onLongClick: (() -> Unit)? = null, longClickLabel: String? = null) {
    val time = tween<Color>(if (LocalReduceMotion.current) 0 else 180)
    val container by animateColorAsState(if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceContainerHigh, time, label = "queueMode")
    val content by animateColorAsState(if (active) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurface, time, label = "queueModeContent")
    val width = if (fold == null) Modifier else Modifier.layout { measurable, constraints ->
        val named = measurable.maxIntrinsicWidth(constraints.maxHeight)
        val square = 44.dp.roundToPx()
        val wide = (named + (square - named) * fold()).roundToInt().coerceIn(square, maxOf(square, constraints.maxWidth))
        val placeable = measurable.measure(constraints.copy(minWidth = wide, maxWidth = wide))
        layout(placeable.width, placeable.height) { placeable.place(0, 0) }
    }
    Surface(modifier.then(width).alpha(if (enabled) 1f else .38f).focusRing(RoundedCornerShape(14.dp)).clip(RoundedCornerShape(14.dp))
        .combinedClickable(enabled = enabled, onClick = onClick, onLongClick = onLongClick, onLongClickLabel = longClickLabel)
        // A folded button shows no name: it keeps one for a screen reader.
        .semantics { selected = active; if (fold != null) contentDescription = label }, color = container, contentColor = content) {
        // A folding button keeps its icon where the square holds it: 13 dp in.
        Row(Modifier.padding(horizontal = if (fold == null) 6.dp else 13.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = if (fold == null) Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally) else Arrangement.spacedBy(8.dp)) {
            RufinIcon(icon, label.takeIf { text == null }, Modifier.size(18.dp), tint = content, glyph = true)
            if (text != null) Text(text, Modifier.graphicsLayer { alpha = 1f - (fold?.invoke() ?: 0f) }
                .then(if (fold == null) Modifier else Modifier.clearAndSetSemantics { }), maxLines = 1, softWrap = false,
                overflow = if (fold == null) TextOverflow.Ellipsis else TextOverflow.Clip, style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold)
        }
    }
}

/** The sleep timer's own sheet, on the playing track's cover as the More sheet. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SleepTimerSheet(player: PlayerConnection, onDismiss: () -> Unit) {
    val (timer, text) = rememberSleepTimer(player)
    // Below the status bar, as the More sheet.
    ModalBottomSheet(onDismiss, Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top)),
        containerColor = Color.Transparent, contentColor = MaterialTheme.colorScheme.onSurface,
        contentWindowInsets = { WindowInsets(0, 0, 0, 0) }, dragHandle = null,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        MediaMenuBackdrop(player.currentItem?.artworkBinding, player) {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).windowInsetsPadding(WindowInsets.safeDrawing)
                .padding(top = 8.dp, bottom = 16.dp)) {
                BottomSheetDefaults.DragHandle(Modifier.align(Alignment.CenterHorizontally))
                Text(translate("Sleep timer"), Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                    style = MaterialTheme.typography.titleLarge)
                SleepTimerPanel(player, timer, text, onDismiss)
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun PlayerMenuTile(icon: String, label: String, modifier: Modifier, active: Boolean = false, enabled: Boolean = true,
    /** A fill for a tile on a plain sheet; the More sheet's stand on its cover unfilled. */
    container: Color = Color.Transparent,
    onClick: () -> Unit, onLongClick: (() -> Unit)? = null, longClickLabel: String? = null) {
    val tint by animateColorAsState(if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
        tween(if (LocalReduceMotion.current) 0 else 180), label = "playerMenuTile")
    Surface(modifier.alpha(if (enabled) 1f else .38f).clip(RoundedCornerShape(16.dp)).combinedClickable(enabled = enabled, onClick = onClick,
        onLongClick = onLongClick, onLongClickLabel = longClickLabel), color = container, contentColor = tint) {
        Column(Modifier.padding(vertical = 10.dp, horizontal = 4.dp), horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            RufinIcon(icon, null, Modifier.size(26.dp), tint = tint)
            Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge,
                fontWeight = if (active) FontWeight.SemiBold else null)
        }
    }
}

/** The running timer, then its kinds: a preset or the slider picks the value, Start starts it. */
@Composable
private fun SleepTimerPanel(player: PlayerConnection, timer: SleepTimerView?, text: SleepTimerText?, onDone: () -> Unit) {
    val presets = remember { sleepTimerPresets() }
    var tracks by remember(timer?.choice is SleepTimerChoice.Tracks) { mutableStateOf(timer?.choice is SleepTimerChoice.Tracks) }
    var finishTrack by remember(timer?.finishTrack) { mutableStateOf(timer?.finishTrack == true) }
    // The running timer's value, or 30 minutes or the end of this track; a preset fills it, Start starts it.
    var custom by remember(tracks) { mutableFloatStateOf(when (val choice = timer?.choice) {
        is SleepTimerChoice.Minutes -> if (tracks) 1f else choice.minutes.toFloat()
        is SleepTimerChoice.Tracks -> if (tracks) choice.tracks.toFloat() else 30f
        null -> if (tracks) 1f else 30f
    }) }
    fun start(choice: SleepTimerChoice) {
        player.sleepTimer(SleepTimerRequest.Start(choice, choice is SleepTimerChoice.Minutes && finishTrack))
        onDone()
    }
    // The sheet's backdrop is its cover under a tint of the surface's own shade: the buttons take the
    // content's, so they stand out from it.
    val shade = MaterialTheme.colorScheme.onSurface
    val most = if (tracks) 20f else 120f
    // The value as it is typed, while its box has the exact entry open.
    var entry by remember { mutableStateOf<String?>(null) }
    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (timer != null && text != null) {
            Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(text.countdown, fontSize = 44.sp, fontWeight = FontWeight.Light, textAlign = TextAlign.Center)
                if (text.caption.isNotEmpty()) Text(text.caption, style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
            }
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilledTonalButton({ player.sleepTimer(SleepTimerRequest.Extend) }, Modifier.weight(1f),
                    colors = ButtonDefaults.filledTonalButtonColors(containerColor = shade.copy(alpha = .14f),
                        contentColor = MaterialTheme.colorScheme.onSurface)) { Text(text.extend) }
                TextButton({ player.sleepTimer(SleepTimerRequest.Off); onDone() }, Modifier.weight(1f),
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(translate("Turn off")) }
            }
        }
        SegmentedPill(listOf(false, true), tracks, { tracks = it }, Modifier.fillMaxWidth(), equal = true) { kind, _ ->
            Text(translate(if (kind) "Tracks" else "Time"), style = MaterialTheme.typography.titleSmall, maxLines = 1)
        }
        val choices = if (tracks) presets.tracks.map { SleepTimerChoice.Tracks(it) to if (it == 1u) translate("End of this track") else it.toString() }
            else presets.minutes.map { SleepTimerChoice.Minutes(it) to translate("{minutes} min").replace("{minutes}", it.toString()) }
        // Four columns; End of this track takes two, as GTK's grid.
        val rows = choices.fold(mutableListOf<MutableList<Pair<SleepTimerChoice, String>>>()) { rows, choice ->
            val units = rows.lastOrNull()?.sumOf { if (it.first == SleepTimerChoice.Tracks(1u)) 2 else 1 } ?: 4
            if (units >= 4) rows.add(mutableListOf(choice)) else rows.last().add(choice)
            rows
        }
        Column(Modifier.padding(top = 4.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            rows.forEach { row -> Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                row.forEach { (choice, label) ->
                    val value = when (choice) { is SleepTimerChoice.Minutes -> choice.minutes; is SleepTimerChoice.Tracks -> choice.tracks }
                    ChoiceChip(custom.roundToInt().toUInt() == value, { custom = value.toFloat() },
                        label = { Text(label, Modifier.fillMaxWidth(), textAlign = TextAlign.Center, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                        modifier = Modifier.weight(if (choice == SleepTimerChoice.Tracks(1u)) 2f else 1f).height(40.dp))
                }
            } }
        }
        // The slider, and its value in a box that opens exact entry.
        Row(Modifier.padding(top = 12.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            RufinSlider(custom, { custom = it.roundToInt().toFloat() }, Modifier.weight(1f), valueRange = 1f..most)
            Surface({ entry = custom.roundToInt().toString() }, shape = MaterialTheme.shapes.small, color = shade.copy(alpha = .1f)) {
                Text(if (tracks) custom.roundToInt().toString() else translate("{minutes} min").replace("{minutes}", custom.roundToInt().toString()),
                    Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"))
            }
        }
        if (!tracks) Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).toggleable(finishTrack, role = Role.Switch) {
            finishTrack = it
            if (timer?.choice is SleepTimerChoice.Minutes) player.sleepTimer(SleepTimerRequest.FinishTrack(it))
        }, verticalAlignment = Alignment.CenterVertically) {
            Text(translate("Finish the last track"), Modifier.weight(1f))
            Switch(finishTrack, null)
        }
        Button({ start(if (tracks) SleepTimerChoice.Tracks(custom.roundToInt().toUInt()) else SleepTimerChoice.Minutes(custom.roundToInt().toUInt())) },
            Modifier.fillMaxWidth().height(48.dp)) { Text(translate("Start")) }
    }
    entry?.let { typing ->
        val typed = typing.toIntOrNull()?.takeIf { it in 1..most.toInt() }
        AlertDialog(onDismissRequest = { entry = null }, title = { Text(translate("Sleep timer")) }, text = {
            OutlinedTextField(typing, { entry = it.filter(Char::isDigit).take(3) }, label = { Text(translate(if (tracks) "Tracks" else "Time")) },
                singleLine = true, colors = settingsTextFieldColors(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
        }, confirmButton = { TextButton({ typed?.let { custom = it.toFloat() }; entry = null }, enabled = typed != null) { Text(translate("Apply")) } },
            dismissButton = { TextButton({ entry = null }) { Text(translate("Cancel")) } })
    }
}
