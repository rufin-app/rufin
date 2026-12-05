package app.rufin.rufin.player

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.border
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.SpanStyle
import androidx.compose.foundation.text.input.OutputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.ui.unit.em
import app.rufin.rufin.shared.lyrics.untimedLyricsLines
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.*
import app.rufin.rufin.shared.lyrics.lyricsTimeText
import app.rufin.rufin.shared.lyrics.parseLyricsTime
import app.rufin.rufin.shared.lyrics.shiftLrcTextTimestamps
import app.rufin.rufin.shared.playback.CurrentMediaId
import app.rufin.rufin.shared.rufin_core.LyricsEditing
import app.rufin.rufin.shared.playback.TransportStatus
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.settings.settingsTextFieldColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor

/**
 * Edit lyrics: the text, and the timing of its lines and words against the song. Core keeps the edit while the sheet
 * shows; Save writes it where Save Lyrics would, and leaving any other way puts the lyrics back.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LyricsEditSheet(player: PlayerConnection, token: CurrentMediaId, onDismiss: () -> Unit) {
    val field = rememberSaveable(token, saver = TextFieldState.Saver) { TextFieldState() }
    var appliedOffset by rememberSaveable(token) { mutableLongStateOf(player.lyricsOffset) }
    var loaded by rememberSaveable(token) { mutableStateOf(false) }
    var timing by rememberSaveable(token) { mutableStateOf(true) }
    /** The text as it was loaded: Timing gets the text only once it was changed. */
    var loadedText by rememberSaveable(token) { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    val saved = remember(token) { booleanArrayOf(false) }
    DisposableEffect(token) {
        player.editBegin(token)
        onDispose { if (!saved[0]) player.editEnd(token, false) }
    }
    suspend fun load() {
        try {
            // The track may have played again since the editor opened.
            loadedText = player.lyricsText(player.lyricsToken?.takeIf { it.mediaUri == token.mediaUri } ?: token)
            field.setTextAndPlaceCursorAtEnd(loadedText)
            appliedOffset = player.lyricsOffset
            loaded = true
        }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { player.reportError(error) }
    }
    LaunchedEffect(token) { if (!timing && !loaded) load() }
    // Timing works on the text as it stands, and the text shows what timing changed.
    fun show(timingTab: Boolean) {
        if (timingTab == timing) return
        if (!timingTab) { loaded = false; scope.launch { load() } }
        else if (loaded && field.text.toString() != loadedText) player.editText(token, field.text.toString())
        timing = timingTab
    }
    fun save() {
        saved[0] = true
        if (!timing && field.text.toString() != loadedText) player.editText(token, field.text.toString())
        player.editEnd(token, true)
        onDismiss()
    }
    RufinSheet(onDismissRequest = onDismiss, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().fillMaxHeight(.92f).imePadding().padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                EditorIconButton("rufin-window-close-symbolic", translate("Close"), onClick = onDismiss)
                Text(translate("Edit lyrics"), Modifier.weight(1f).padding(start = 4.dp), style = MaterialTheme.typography.titleLarge)
                TextButton(::save, enabled = player.lyricsToken?.mediaUri == token.mediaUri && (timing || loaded && field.text.isNotBlank())) {
                    Text(translate("Save"))
                }
            }
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                SegmentedButton(timing, { show(true) }, SegmentedButtonDefaults.itemShape(0, 2)) { Text(translate("Timing")) }
                SegmentedButton(!timing, { show(false) }, SegmentedButtonDefaults.itemShape(1, 2)) { Text(translate("Text")) }
            }
            if (timing) LyricsTimingEditor(player, token, Modifier.fillMaxWidth().weight(1f))
            else LyricsTextEditor(field, loaded, appliedOffset, Modifier.fillMaxWidth().weight(1f)) { offset ->
                // The ruler shifts the text's times by its change, and the lines show at it meanwhile.
                val delta = (offset.toBigInteger() - appliedOffset.toBigInteger()).coerceIn(Long.MIN_VALUE.toBigInteger(), Long.MAX_VALUE.toBigInteger()).toLong()
                val shifted = shiftLrcTextTimestamps(field.text.toString(), delta)
                field.edit { replace(0, length, shifted) }
                appliedOffset = offset
                player.lyricsOffset = offset
            }
        }
    }
}

/** LRC times in the text: line times at half the text's strength, word times fainter and smaller. */
private class LrcTimes(private val color: Color) : OutputTransformation {
    override fun TextFieldBuffer.transformOutput() {
        val text = asCharSequence()
        Regex("""\[[^\]\n]*]""").findAll(text).toList().forEach {
            addStyle(SpanStyle(color = color.copy(alpha = color.alpha * .5f)), it.range.first, it.range.last + 1)
        }
        Regex("""<[^>\n]*>""").findAll(text).toList().forEach {
            addStyle(SpanStyle(color = color.copy(alpha = color.alpha * .35f), fontSize = .85.em), it.range.first, it.range.last + 1)
        }
    }
    override fun equals(other: Any?) = other is LrcTimes && other.color == color
    override fun hashCode() = color.hashCode()
}

/** The Text tab: the LRC text in a card, the lines it leaves untimed, and the offset on the lyrics pane's ruler. */
@Composable
private fun LyricsTextEditor(field: TextFieldState, loaded: Boolean, offset: Long, modifier: Modifier, onOffset: (Long) -> Unit) {
    val ink = MaterialTheme.colorScheme.onSurface
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (!loaded) LinearProgressIndicator(Modifier.fillMaxWidth())
        BasicTextField(field, Modifier.fillMaxWidth().weight(1f).clip(RoundedCornerShape(14.dp)).background(ink.copy(alpha = .04f)),
            enabled = loaded,
            textStyle = MaterialTheme.typography.bodyMedium.copy(color = ink, fontFeatureSettings = "tnum", lineHeight = 1.5.em),
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
            outputTransformation = remember(ink) { LrcTimes(ink) },
            cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
            decorator = { inner -> Box(Modifier.padding(horizontal = 14.dp, vertical = 12.dp)) { inner() } })
        val text = field.text.toString()
        val untimed = remember(text) { untimedLyricsLines(text).toInt() }
        if (untimed > 0) Text(translate("{n} lines have no time yet").replace("{n}", untimed.toString()),
            Modifier.padding(horizontal = 4.dp), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Surface(Modifier.fillMaxWidth().padding(bottom = 12.dp), shape = RoundedCornerShape(20.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(translate("Later"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Row(Modifier.weight(1f), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                        Text(offsetText(offset), style = MaterialTheme.typography.titleMedium.copy(fontFeatureSettings = "tnum"), fontWeight = FontWeight.Bold)
                        EditorIconButton("rufin-view-refresh-symbolic", translate("Reset"), loaded && offset != 0L) { onOffset(0L) }
                    }
                    Text(translate("Earlier"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                OffsetRuler(offset, MaterialTheme.colorScheme.primary) { if (loaded) onOffset(it) }
            }
        }
    }
}

@Composable
private fun EditorIconButton(icon: String, label: String, enabled: Boolean = true, onClick: () -> Unit) {
    IconButton(onClick, enabled = enabled) { RufinIcon(icon, label, Modifier.size(20.dp)) }
}

/** A word of a line as Words shows it: its start once it is timed. */
private class LineWord(val text: String, val startMillis: ULong?)

/** The words of a line: those timed, then the rest of its text, which Time word gives starts to in turn. */
private fun lineWords(line: AndroidLyricsLine): List<LineWord> {
    val cueLine = line.cueLines.firstOrNull()
    val text = cueLine?.text ?: line.text
    val cues = cueLine?.cues.orEmpty()
    val after = (cues.lastOrNull()?.utf16End?.toInt() ?: 0).coerceAtMost(text.length)
    return cues.map { LineWord(it.text, it.startMillis) } +
        text.substring(after).split(Regex("\\s+")).filter { it.isNotEmpty() }.map { LineWord(it, null) }
}

/** The Timing tab: the waveform, the lines with their times, and the dock that times them. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LyricsTimingEditor(player: PlayerConnection, token: CurrentMediaId, modifier: Modifier) {
    val current = player.currentLyrics?.takeIf { it.mediaId?.mediaUri == token.mediaUri }
    val document = current?.document
    if (document == null) {
        Box(modifier) { CircularProgressIndicator(Modifier.align(Alignment.Center)) }
        return
    }
    val editing = current.editing
    val frame by rememberLyricsFrame(player, current.snapshot, false)
    val lines = document.lines
    val active = frame?.activeLine?.toInt()
    val next = editing?.nextLine?.toInt()
    var selected by rememberSaveable(token) { mutableStateOf<Int?>(null) }
    var wordLine by rememberSaveable(token) { mutableStateOf<Int?>(null) }
    var entry by remember(token) { mutableStateOf<Int?>(null) }
    // A line an undo or new text took away leaves the tools.
    val shownWords = wordLine?.takeIf { it < lines.size }
    val focus = (selected ?: shownWords ?: active)?.takeIf { it < lines.size }
    val words = shownWords?.let { lineWords(lines[it]) }
    val list = rememberLazyListState()
    // The time chips are one width, so the lines start together.
    val chipStyle = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum", fontWeight = FontWeight.Bold)
    val chipMeasurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val chipWidth = remember(chipStyle, density) {
        with(density) { listOf("00:00.00", "--:--.--").maxOf { chipMeasurer.measure(it, chipStyle).size.width }.toDp() + 16.dp }
    }
    val follow = next ?: active
    LaunchedEffect(follow) {
        val line = follow ?: return@LaunchedEffect
        val visible = list.layoutInfo.visibleItemsInfo
        if (visible.none { it.index == line && it.offset >= 0 && it.offset + it.size <= list.layoutInfo.viewportEndOffset })
            list.animateScrollToItem((line - 2).coerceAtLeast(0))
    }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        TimingWaveform(player, token, document, active) { selected = it }
        LazyColumn(Modifier.fillMaxWidth().weight(1f), list) {
            items(lines.size) { index ->
                val line = lines[index]
                val playing = index == active
                val accent = MaterialTheme.colorScheme.primary
                Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                    .background(if (playing) accent.copy(alpha = .12f) else Color.Transparent)
                    .drawBehind { if (index == next) drawRect(accent, size = Size(3.dp.toPx(), size.height)) }
                    .clickable { selected = if (selected == index) null else index }
                    .padding(horizontal = 8.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Surface({ entry = index }, Modifier.width(chipWidth), shape = RoundedCornerShape(8.dp),
                        color = if (playing) accent else MaterialTheme.colorScheme.onSurface.copy(alpha = .1f),
                        contentColor = if (playing) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurface) {
                        Text(line.startMillis?.let(::lyricsTimeText) ?: "--:--.--",
                            Modifier.padding(vertical = 4.dp).then(if (line.startMillis == null) Modifier.alpha(.5f) else Modifier),
                            style = chipStyle, textAlign = TextAlign.Center, maxLines = 1)
                    }
                    Column(Modifier.weight(1f)) {
                        Text(line.text.ifBlank { "♪" }, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.onSurface.copy(alpha = when {
                                playing -> 1f
                                index == next -> .85f
                                else -> .55f
                            }))
                        if (index == shownWords && words != null) FlowRow(Modifier.padding(top = 6.dp),
                            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            val upcoming = words.indexOfFirst { it.startMillis == null }
                            words.forEachIndexed { wordIndex, word ->
                                Surface(shape = RoundedCornerShape(8.dp), color = MaterialTheme.colorScheme.onSurface.copy(alpha = .1f),
                                    contentColor = if (word.startMillis != null) accent else MaterialTheme.colorScheme.onSurface,
                                    border = if (wordIndex == upcoming) BorderStroke(2.dp, accent) else null) {
                                    Row(Modifier.padding(horizontal = 8.dp, vertical = 3.dp), verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                        Text(word.text, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.Bold)
                                        Text(word.startMillis?.let(::lyricsTimeText) ?: "--:--.--", Modifier.alpha(.6f),
                                            style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"))
                                    }
                                }
                            }
                        }
                    }
                    if (index == next) Text(translate("Next"), Modifier.border(1.dp, accent, RoundedCornerShape(50)).padding(horizontal = 8.dp, vertical = 1.dp),
                        style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.Bold, color = accent)
                    if (index == focus || index == shownWords) {
                        FilledIconToggleButton(index == shownWords, { wordLine = if (it) index else null }, Modifier.size(36.dp)) {
                            RufinIcon("rufin-rich-text-symbolic", translate("Words"), Modifier.size(18.dp))
                        }
                        IconButton({ player.editLineStart(token, index, null) }, Modifier.size(36.dp), enabled = line.startMillis != null) {
                            RufinIcon("rufin-edit-clear-symbolic", translate("Clear the time"), Modifier.size(18.dp))
                        }
                    }
                }
            }
        }
        // What to do next, and the lines still without a time.
        Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val dim = MaterialTheme.colorScheme.onSurfaceVariant
            RufinIcon("rufin-info-symbolic", null, Modifier.padding(top = 1.dp).size(14.dp), dim)
            Text(when {
                shownWords != null -> translate("Press Time word as each word starts; a word ends where the next one starts")
                lines.none { it.startMillis != null } -> translate("Play the song and press Time line as the line marked Next starts")
                else -> translate("Drag a marker on the waveform to move its line, or pick a line to time it word by word")
            }, Modifier.weight(1f), style = MaterialTheme.typography.labelMedium, color = dim)
            val untimed = lines.count { it.startMillis == null && it.text.isNotBlank() }
            if (untimed > 0) Text(translate("{n} lines have no time yet").replace("{n}", untimed.toString()),
                style = MaterialTheme.typography.labelMedium, color = dim)
        }
        TimingDock(player, token, editing, if (shownWords != null) words?.any { it.startMillis == null } == true else next != null,
            shownWords)
    }
    entry?.let { index ->
        val line = lines.getOrNull(index) ?: return@let
        LineTimeDialog(line.text, line.startMillis, player.lyricsPositionNow(), { entry = null }) { millis ->
            player.editLineStart(token, index, millis)
        }
    }
}

/** A line's time typed in, or cleared. Untimed, it starts from where playback is. */
@Composable
private fun LineTimeDialog(title: String, start: ULong?, position: ULong, onDismiss: () -> Unit, onSet: (ULong?) -> Unit) {
    var value by remember { mutableStateOf(lyricsTimeText(start ?: position)) }
    val parsed = parseLyricsTime(value)
    AlertDialog(onDismissRequest = onDismiss,
        title = { Text(title.ifBlank { "♪" }, maxLines = 2, overflow = TextOverflow.Ellipsis) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(value, { value = it }, singleLine = true, isError = parsed == null, colors = settingsTextFieldColors(),
                    textStyle = MaterialTheme.typography.bodyLarge.copy(fontFeatureSettings = "tnum"),
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false), modifier = Modifier.fillMaxWidth())
                TextButton({ onSet(null); onDismiss() }, enabled = start != null) {
                    RufinIcon("rufin-edit-clear-symbolic", null, Modifier.size(18.dp))
                    Spacer(Modifier.width(8.dp))
                    Text(translate("Clear the time"))
                }
            }
        },
        confirmButton = { TextButton({ onSet(parsed); onDismiss() }, enabled = parsed != null) { Text(translate("Done")) } },
        dismissButton = { TextButton(onDismiss) { Text(translate("Cancel")) } })
}

/** The dock: back, play or pause, forward, the speed, undo and redo, and the button that times. */
@Composable
private fun TimingDock(player: PlayerConnection, token: CurrentMediaId, editing: LyricsEditing?,
    canTime: Boolean, wordLine: Int?) {
    val transport = player.playback?.transport
    val playing = transport?.desiredPlaying == true
    val seekable = transport?.canSeek == true && !player.held
    fun jump(delta: Long) {
        val duration = transport?.durationMillis?.toLong() ?: 0L
        val target = (player.positionNow().toLong() + delta).coerceAtLeast(0L)
        player.seek((if (duration > 0L) target.coerceAtMost(duration) else target).toULong())
    }
    Surface(Modifier.fillMaxWidth().padding(bottom = 12.dp), shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surfaceContainerHigh) {
        Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically) {
                EditorIconButton("rufin-media-skip-backward-symbolic", translate("Back 2 s"), seekable) { jump(-2_000L) }
                FilledIconButton(player::togglePlayback) {
                    RufinIcon(if (playing) "rufin-media-playback-pause-symbolic" else "rufin-media-playback-start-symbolic",
                        if (playing) translate("Pause") else translate("Play"), Modifier.size(20.dp))
                }
                EditorIconButton("rufin-media-skip-forward-symbolic", translate("Forward 2 s"), seekable) { jump(2_000L) }
                SpeedButton(player)
                EditorIconButton("rufin-edit-undo-symbolic", translate("Undo"), editing?.canUndo == true) { player.editUndo(token) }
                EditorIconButton("rufin-edit-redo-symbolic", translate("Redo"), editing?.canRedo == true) { player.editRedo(token) }
            }
            Button({ if (wordLine != null) player.editTimeWord(token, wordLine) else player.editTimeLine(token, null) },
                Modifier.fillMaxWidth().height(52.dp), enabled = canTime && editing != null) {
                RufinIcon("rufin-keyboard-enter-symbolic", null, Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text(if (wordLine != null) translate("Time word") else translate("Time line"))
            }
        }
    }
}

/** The playback speed, from half to normal speed. */
@Composable
private fun SpeedButton(player: PlayerConnection) {
    val rate = player.settings?.playback?.playbackRate ?: 1.0
    val options = player.preferenceOptions
    val rates = listOf(.5, .75, 1.0).filter { options == null || it in options.minPlaybackRate..options.maxPlaybackRate }
    var open by remember { mutableStateOf(false) }
    val label = translate("Playback speed")
    Box {
        Surface({ open = true }, Modifier.semantics { contentDescription = label }, shape = RoundedCornerShape(8.dp),
            color = MaterialTheme.colorScheme.onSurface.copy(alpha = .1f)) {
            Text(speedText(rate), Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"), fontWeight = FontWeight.Bold)
        }
        DropdownMenu(open, { open = false }) {
            rates.forEach { choice ->
                DropdownMenuItem({ Text(speedText(choice)) }, { open = false; player.editPreferences { setPlaybackRate(choice) } })
            }
        }
    }
}

private fun speedText(rate: Double) = String.format(Locale.ROOT, "%.2f", rate).trimEnd('0').trimEnd('.') + "×"

/**
 * The song under a playhead fixed in the middle, each timed line a labelled marker: dragging a marker moves its line,
 * dragging elsewhere seeks, and a pinch or the zoom buttons change how many seconds show.
 */
@Composable
private fun TimingWaveform(player: PlayerConnection, token: CurrentMediaId, document: AndroidLyricsDocument, active: Int?,
    onPick: (Int) -> Unit) {
    val transport = player.playback?.transport
    val duration = transport?.durationMillis?.toLong() ?: 0L
    val amplitudes = player.waveform?.takeIf { it.first?.mediaUri == token.mediaUri }?.second.orEmpty()
    val offset = player.lyricsOffset
    var position by remember { mutableLongStateOf(player.positionNow().toLong()) }
    val playing = transport?.state == TransportStatus.PLAYING
    LaunchedEffect(playing, transport?.positionMillis) {
        do {
            withFrameNanos { }
            position = player.positionNow().toLong()
        } while (playing)
    }
    /** Where a drag on the waveform seeks to, until playback gets there. */
    var seeking by remember { mutableStateOf<Long?>(null) }
    LaunchedEffect(seeking, position) {
        val target = seeking ?: return@LaunchedEffect
        if (abs(position - target) < 400L) seeking = null
    }
    /** The marker being dragged and the lyrics time it is at, until the lyrics move it there. */
    var moving by remember { mutableStateOf<Pair<Int, Long>?>(null) }
    LaunchedEffect(document) { moving = null }
    var seconds by rememberSaveable { mutableFloatStateOf(12f) }
    val shown = seeking ?: position
    val latestShown by rememberUpdatedState(shown)
    val lines by rememberUpdatedState(document.lines)
    val markers = remember { ArrayList<Pair<Int, Rect>>() }
    val measurer = rememberTextMeasurer()
    val accent = MaterialTheme.colorScheme.primary
    val onAccent = MaterialTheme.colorScheme.onPrimary
    val ink = MaterialTheme.colorScheme.onSurface
    val pill = MaterialTheme.colorScheme.surfaceContainerHighest
    val labelStyle = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold)
    val clockStyle = MaterialTheme.typography.labelSmall.copy(color = accent, fontWeight = FontWeight.Bold, fontFeatureSettings = "tnum")
    val description = translate("Playback position")
    Box(Modifier.fillMaxWidth().height(96.dp).clip(RoundedCornerShape(14.dp)).background(MaterialTheme.colorScheme.surfaceContainerHigh)) {
        Canvas(Modifier.fillMaxSize().semantics { contentDescription = description }.pointerInput(token) {
            awaitEachGesture {
                val down = awaitFirstDown()
                val hit = markers.lastOrNull { it.second.contains(down.position) }?.first
                val startPosition = latestShown
                val startMarker = hit?.let { lines.getOrNull(it)?.startMillis?.toLong() }
                var travel = 0f
                var dragging = false
                var pinched = false
                while (true) {
                    val event = awaitPointerEvent()
                    val pressed = event.changes.count { it.pressed }
                    if (pressed == 0) break
                    if (pressed > 1) {
                        pinched = true
                        seconds = (seconds / event.calculateZoom()).coerceIn(3f, 60f)
                        event.changes.forEach { it.consume() }
                        continue
                    }
                    if (pinched) continue
                    travel += event.calculatePan().x
                    if (!dragging && abs(travel) > viewConfiguration.touchSlop) dragging = true
                    if (!dragging) continue
                    event.changes.forEach { it.consume() }
                    val scale = seconds * 1000f / size.width
                    if (startMarker != null) moving = hit to (startMarker + (travel * scale).toLong()).coerceAtLeast(0L)
                    else seeking = (startPosition - (travel * scale).toLong()).coerceIn(0L, duration.coerceAtLeast(0L))
                }
                when {
                    pinched -> { moving = null; seeking = null }
                    hit != null && !dragging -> onPick(hit)
                    hit != null -> moving?.let { (line, millis) ->
                        if (millis == startMarker) moving = null else player.editLineStart(token, line, millis.toULong())
                    }
                    dragging -> seeking?.let { player.seek(it.toULong()) }
                }
            }
        }) {
            val centre = size.width / 2
            val scale = seconds * 1000f / size.width
            val top = 26.dp.toPx()
            if (amplitudes.isNotEmpty() && duration > 0L) {
                val step = 3.dp.toPx() * scale
                val first = floor((shown - centre * scale) / step).toLong()
                val last = ceil((shown + centre * scale) / step).toLong()
                for (bar in first..last) {
                    val time = bar * step
                    if (time < 0f || time > duration) continue
                    val amplitude = amplitudes[(time / duration * amplitudes.size).toInt().coerceIn(0, amplitudes.size - 1)].toFloat().coerceIn(0f, 1f)
                    val x = centre + (time - shown) / scale
                    val middle = (top + size.height) / 2
                    val height = (amplitude * (size.height - top - 8.dp.toPx()) / 2).coerceAtLeast(1.dp.toPx())
                    drawLine(ink.copy(alpha = if (time < shown) .5f else .3f), Offset(x, middle - height), Offset(x, middle + height),
                        strokeWidth = 2.dp.toPx())
                }
            }
            markers.clear()
            val reach = 10.dp.toPx()
            // Each pill takes the room up to the next marker, at most 160 dp; with less than 28 dp only the line shows.
            val shownMarkers = lines.mapIndexedNotNull { index, line ->
                val lyricsTime = moving?.takeIf { it.first == index }?.second ?: line.startMillis?.toLong() ?: return@mapIndexedNotNull null
                val x = centre + (lyricsTime - offset - shown) / scale
                if (x < -160.dp.toPx() || x > size.width + reach) null else index to x
            }.sortedBy { it.second }
            shownMarkers.forEachIndexed { order, (index, x) ->
                val current = index == active || moving?.first == index
                drawRect(if (current) accent else ink.copy(alpha = .5f), Offset(x - 1.dp.toPx(), 0f), Size(2.dp.toPx(), size.height))
                markers += index to Rect(x - reach, 0f, x + reach, size.height)
                val room = minOf((shownMarkers.getOrNull(order + 1)?.second ?: Float.POSITIVE_INFINITY) - x - 2.dp.toPx(), 160.dp.toPx())
                if (room < 28.dp.toPx()) return@forEachIndexed
                val label = measurer.measure(lines[index].text.ifBlank { "♪" }, labelStyle.copy(color = if (current) onAccent else ink),
                    TextOverflow.Ellipsis, maxLines = 1, constraints = Constraints(maxWidth = (room - 12.dp.toPx()).toInt().coerceAtLeast(0)))
                val box = Rect(Offset(x, 4.dp.toPx()), Size(label.size.width + 12.dp.toPx(), label.size.height + 4.dp.toPx()))
                drawRoundRect(if (current) accent else pill, box.topLeft, box.size, CornerRadius(box.height / 2))
                drawText(label, topLeft = Offset(box.left + 6.dp.toPx(), box.top + 2.dp.toPx()))
                markers += index to Rect(x - reach, 0f, box.right, box.bottom + reach)
            }
            drawRect(accent, Offset(centre - 1.dp.toPx(), 0f), Size(2.dp.toPx(), size.height))
            val clock = measurer.measure(lyricsTimeText((shown + offset).coerceAtLeast(0L).toULong()), clockStyle)
            drawText(clock, topLeft = Offset(centre + 6.dp.toPx(), size.height - clock.size.height - 4.dp.toPx()))
        }
        Row(Modifier.align(Alignment.BottomEnd)) {
            IconButton({ seconds = (seconds * 1.5f).coerceAtMost(60f) }, Modifier.size(32.dp)) {
                RufinIcon("rufin-zoom-out-symbolic", translate("Zoom out"), Modifier.size(16.dp), ink.copy(alpha = .7f))
            }
            IconButton({ seconds = (seconds / 1.5f).coerceAtLeast(3f) }, Modifier.size(32.dp)) {
                RufinIcon("rufin-zoom-in-symbolic", translate("Zoom in"), Modifier.size(16.dp), ink.copy(alpha = .7f))
            }
        }
    }
}
