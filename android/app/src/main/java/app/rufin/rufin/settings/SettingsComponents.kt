package app.rufin.rufin.settings

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.platform.LocalContext
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.animateBounds
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.foundation.clickable
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.semantics.Role
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.key
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.launch
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.LookaheadScope
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.zIndex
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.ui.text.style.TextOverflow
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import app.rufin.rufin.core.translate
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.shared.rufin_core.SettingsSection
import app.rufin.rufin.shared.rufin_core.AnalysisForm
import app.rufin.rufin.shared.rufin_core.analysisTexts
import app.rufin.rufin.player.PlayerConnection
import androidx.compose.foundation.selection.selectable

@Composable
internal fun SettingsPage(modifier: Modifier = Modifier, embedded: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    if (embedded) {
        Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(24.dp), content = content)
        return
    }
    // A wide window keeps the rows a readable width: a switch stays near its label.
    Column(modifier.fillMaxSize().verticalScroll(rememberScrollState()).widthIn(max = 632.dp)
        .padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 24.dp + LocalPlayerBottomPadding.current),
        verticalArrangement = Arrangement.spacedBy(24.dp), content = content)
}

/** Who puts a settings section back to its defaults: the app's preferences. */
internal val LocalSettingsSections = staticCompositionLocalOf<PreferencesConnection?> { null }

/** Whether a Reset of [section] would change something; it follows the committed preferences. */
@Composable
internal fun sectionChanged(section: SettingsSection): Boolean {
    val sections = LocalSettingsSections.current ?: return false
    val changed by remember(sections, section) { derivedStateOf { !sections.sectionIsDefault(section) } }
    return changed
}

/** The Reset that ends a section's heading. */
@Composable
internal fun SettingsResetButton(section: SettingsSection? = null, reset: () -> Unit) {
    val description = translate("Reset to defaults")
    TextButton(confirmedReset(section, reset), Modifier.semantics { contentDescription = description }) { Text(translate("Reset")) }
}

/** A section Reset that asks first: the returned function asks, and confirming runs [reset]. */
@Composable
internal fun confirmedReset(section: SettingsSection? = null, reset: () -> Unit): () -> Unit {
    var asking by remember { mutableStateOf(false) }
    if (asking) AlertDialog(onDismissRequest = { asking = false }, title = { Text(translate("Reset to defaults?")) },
        text = { Text(if (section == SettingsSection.LIBRARY_READING)
            translate("Albums and artists are grouped again from your files' tags, which can take a while in a large library.")
            else translate("The settings in this section go back to their defaults.")) },
        confirmButton = { TextButton({ asking = false; reset() }) { Text(translate("Reset")) } },
        dismissButton = { TextButton({ asking = false }) { Text(translate("Cancel")) } })
    return { asking = true }
}

/** What uses a measurement waits for audio analysis: the returned function runs it at once while analysis is on,
 *  and otherwise asks for a form first, which confirming sets before it runs. Cancel leaves analysis off and it unrun. */
@Composable
internal fun analysisFirst(player: PlayerConnection): (() -> Unit) -> Unit {
    var waiting by remember { mutableStateOf<(() -> Unit)?>(null) }
    waiting?.let { then ->
        val texts = remember { analysisTexts() }
        var form by remember { mutableStateOf(AnalysisForm.AS_YOU_PLAY) }
        AlertDialog(onDismissRequest = { waiting = null }, title = { Text(texts.heading) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(texts.body)
                    listOf(Triple(AnalysisForm.AS_YOU_PLAY, texts.asYouPlay, texts.asYouPlaySubtitle),
                        Triple(AnalysisForm.WHOLE_LIBRARY, texts.wholeLibrary, texts.wholeLibrarySubtitle)).forEach { (choice, title, summary) ->
                        SettingsRow(title, summary = summary, leading = { RadioButton(form == choice, null) },
                            modifier = Modifier.selectable(form == choice, role = Role.RadioButton) { form = choice })
                    }
                }
            },
            confirmButton = { TextButton({ waiting = null; player.turnOnAnalysis(form, then) }) { Text(texts.confirm) } },
            dismissButton = { TextButton({ waiting = null }) { Text(translate("Cancel")) } })
    }
    return { then -> if (player.settings?.application?.analysisForm == AnalysisForm.OFF) waiting = then else then() }
}

@Composable
internal fun SettingsGroup(title: String? = null, description: String? = null,
    /** What ends the heading's line, such as the button that reads the group's rows again. */
    action: (@Composable () -> Unit)? = null,
    /** The section a Reset at the heading's end puts back; it shows while the section is off its defaults. */
    reset: SettingsSection? = null, content: @Composable ColumnScope.() -> Unit) {
    // A flat list on the page: a heading in the accent over plain rows, and a hairline between one group
    // and the next, drawn in the gap above every group but the page's first.
    val line = MaterialTheme.colorScheme.onSurface.copy(alpha = .12f)
    var first by remember { mutableStateOf(true) }
    val sections = LocalSettingsSections.current
    val trailing: (@Composable () -> Unit)? = action
        ?: if (reset != null && sectionChanged(reset)) ({ SettingsResetButton(reset) { sections?.resetSection(reset) } }) else null
    // A group without a title ends its description with the Reset.
    val heading = title ?: description?.takeIf { reset != null }
    Column(Modifier.fillMaxWidth().onPlaced { first = it.positionInParent().y < 1f }.drawBehind {
        if (!first) drawLine(line, Offset(0f, -12.dp.toPx()), Offset(size.width, -12.dp.toPx()), 1.dp.toPx())
    }) {
        heading?.let {
            // A heading with a Reset keeps the button's height, so rows don't move as it comes and goes.
            Row(Modifier.padding(start = 8.dp, end = if (trailing == null) 8.dp else 0.dp, top = 4.dp, bottom = 4.dp)
                .then(if (reset != null) Modifier.heightIn(min = 48.dp) else Modifier),
                verticalAlignment = Alignment.CenterVertically) {
                if (title != null) Text(it, Modifier.weight(1f), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
                else Text(it, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                trailing?.invoke()
            }
        }
        description?.takeIf { title != null || reset == null }?.let {
            Text(it, Modifier.padding(start = 8.dp, end = 8.dp, bottom = 4.dp), style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Column(Modifier.fillMaxWidth().then(searchHighlight(title)), content = content)
    }
}

/** The icon that leads a row of Settings' root and of About: bare, in the accent. */
@Composable
internal fun SettingsIcon(icon: String) {
    RufinIcon(icon, null, Modifier.size(24.dp), MaterialTheme.colorScheme.primary)
}

/** What ends a row that leads somewhere: an arrow for a page of the app, the link mark for one outside it. */
@Composable
internal fun SettingsLeads(outside: Boolean = false) {
    RufinIcon(if (outside) "rufin-external-link-symbolic" else "rufin-go-next-symbolic", null, Modifier.size(20.dp),
        MaterialTheme.colorScheme.onSurfaceVariant)
}

/** The information button beside a setting, named `label`: its tip says what the setting does and stays until it
 *  is dismissed, with `action` under the text where the tip leads somewhere. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun InfoTip(label: String, action: (@Composable (dismiss: () -> Unit) -> Unit)? = null, text: @Composable () -> Unit) {
    val state = rememberTooltipState(isPersistent = true)
    val scope = rememberCoroutineScope()
    TooltipBox(TooltipDefaults.rememberTooltipPositionProvider(TooltipAnchorPosition.Above), state = state, tooltip = {
        RichTooltip(action = action?.let { { it { state.dismiss() } } }, text = text)
    }) {
        IconButton({ scope.launch { state.show() } }) { RufinIcon("rufin-dialog-information-symbolic", label) }
    }
}

@Composable
internal fun SettingsRow(
    title: String,
    modifier: Modifier = Modifier,
    summary: String? = null,
    leading: (@Composable () -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
    shape: Shape? = null,
    selected: Boolean = false,
    /** An action's title takes the accent, or the error color for one that removes. */
    titleColor: Color = Color.Unspecified,
    /** A title in a narrow tile keeps to one line, ended by an ellipsis. */
    titleLines: Int = Int.MAX_VALUE,
) {
    // A plain row on the page: only the one picked is filled.
    Row(Modifier.fillMaxWidth().clip(shape ?: RoundedCornerShape(12.dp))
        .then(if (selected) Modifier.background(MaterialTheme.colorScheme.secondaryContainer) else Modifier)
        .then(searchHighlight(title)).then(modifier).heightIn(min = if (summary == null) 56.dp else 72.dp)
        .padding(horizontal = 8.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        leading?.let { CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant, content = it) }
        Column(Modifier.weight(1f)) {
            Text(title, color = titleColor, maxLines = titleLines, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
            summary?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        trailing?.let { CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant, content = it) }
    }
}

/** A text setting: the row shows `summary`, and opens a dialog that edits `value`. */
@Composable
internal fun SettingsText(title: String, value: String, summary: String, secret: Boolean = false, enabled: Boolean = true,
    /** Whether the dialog is open, for a page that opens it from elsewhere too. */
    editing: MutableState<Boolean> = remember { mutableStateOf(false) }, save: (String) -> Unit) {
    var open by editing
    val draft = remember(value) { TextFieldState(value) }
    SettingsRow(title, summary = summary, modifier = Modifier.clickable(enabled = enabled) { draft.setTextAndPlaceCursorAtEnd(value); open = true })
    if (open) AlertDialog(onDismissRequest = { open = false }, title = { Text(title) },
        text = {
            if (secret) OutlinedSecureTextField(draft, Modifier.fillMaxWidth(), colors = settingsTextFieldColors())
            else OutlinedTextField(draft, Modifier.fillMaxWidth(), lineLimits = TextFieldLineLimits.SingleLine, colors = settingsTextFieldColors())
        },
        confirmButton = { TextButton({ save(draft.text.toString()); open = false }) { Text(translate("Save")) } },
        dismissButton = { TextButton({ open = false }) { Text(translate("Cancel")) } })
}

/** What a secret's row shows: dots once one is set. */
internal fun secretSummary(value: String, empty: String) = if (value.isBlank()) empty else "••••••••••••"

@Composable
internal fun settingsTextFieldColors() = OutlinedTextFieldDefaults.colors(
    focusedContainerColor = MaterialTheme.colorScheme.surfaceContainer,
    unfocusedContainerColor = MaterialTheme.colorScheme.surfaceContainer,
    disabledContainerColor = MaterialTheme.colorScheme.surfaceContainer,
    errorContainerColor = MaterialTheme.colorScheme.surfaceContainer,
    unfocusedBorderColor = MaterialTheme.colorScheme.outline,
    focusedBorderColor = MaterialTheme.colorScheme.primary,
)

@Composable
internal fun settingsButtonColors() = ButtonDefaults.outlinedButtonColors(
    containerColor = MaterialTheme.colorScheme.surfaceContainer,
    contentColor = MaterialTheme.colorScheme.onSurface,
    disabledContainerColor = MaterialTheme.colorScheme.surfaceContainer,
)

/** A row of a reorderable list; `toggleable` is false where its switch cannot change, such as
 * the last visible Home block. */
internal data class SettingsReorderItem(val id: String, val title: String, val enabled: Boolean, val reorderable: Boolean = true,
    val toggleable: Boolean = true, val summary: String? = null,
    /** Whether the list's `details` show under the row. */
    val details: Boolean = false)

@Composable
internal fun SettingsReorderRows(items: List<SettingsReorderItem>,
    onReorder: (List<String>, String, String, Boolean) -> Unit,
    onToggle: (String, Boolean) -> Unit,
    onStep: ((String, Boolean) -> Unit)? = null,
    /** What a row with `details` shows under it. */
    details: (@Composable (String) -> Unit)? = null,
) {
    var order by remember(items) { mutableStateOf(items.map { it.id }) }
    var dragged by remember { mutableStateOf<String?>(null) }
    var distance by remember { mutableFloatStateOf(0f) }
    var original by remember { mutableStateOf<List<String>>(emptyList()) }
    val heights = remember { mutableMapOf<String, Int>() }
    val reduceMotion = LocalReduceMotion.current
    fun move(id: String, up: Boolean) {
        val from = order.indexOf(id)
        val to = from + if (up) -1 else 1
        if (to !in order.indices || !items.first { it.id == order[to] }.reorderable) return
        val target = order[to]
        order = order.toMutableList().apply { add(to, removeAt(from)) }
        if (onStep != null) onStep(id, up) else onReorder(order, id, target, !up)
    }
    LookaheadScope {
    val lookahead = this
    Column(Modifier.fillMaxWidth()) {
    order.forEachIndexed { index, id -> key(id) {
        val item = items.first { it.id == id }
        val up = item.reorderable && index > 0 && items.first { it.id == order[index - 1] }.reorderable
        val down = item.reorderable && index < order.lastIndex && items.first { it.id == order[index + 1] }.reorderable
        val dragOffset by animateFloatAsState(if (dragged == id) distance else 0f,
            animationSpec = tween(if (reduceMotion || dragged == id) 0 else 160), label = "settingDragOffset")
        Box(Modifier.animateBounds(lookahead, boundsTransform = { _, _ -> tween(if (reduceMotion || dragged == id) 0 else 160) })
            .onSizeChanged { heights[id] = it.height }.zIndex(if (dragged == id) 1f else 0f)
            .graphicsLayer { translationY = dragOffset }) {
        // Plain rows as the page's others; the one being dragged is filled, so it reads over those it passes.
        Column(if (dragged == id) Modifier.clip(RoundedCornerShape(12.dp)).background(MaterialTheme.colorScheme.surfaceContainerHigh) else Modifier) {
        SettingsRow(item.title, summary = item.summary,
            leading = {
                Box(Modifier.size(40.dp).pointerInput(id, item.reorderable, items) {
                    if (item.reorderable) detectVerticalDragGestures(
                        onDragStart = { dragged = id; distance = 0f; original = order },
                        onVerticalDrag = { change, amount ->
                            change.consume()
                            distance += amount
                            val downwards = amount > 0f
                            while (true) {
                                val from = order.indexOf(id)
                                val to = from + if (downwards) 1 else -1
                                if (to !in order.indices || !items.first { it.id == order[to] }.reorderable) break
                                val threshold = (heights.getValue(id) + heights.getValue(order[to])) / 2f
                                if ((if (downwards) distance else -distance) <= threshold) break
                                val displacement = heights.getValue(order[to])
                                order = order.toMutableList().apply { add(to, removeAt(from)) }
                                distance -= if (downwards) displacement else -displacement
                            }
                        },
                        onDragEnd = {
                            val from = original.indexOf(id)
                            val to = order.indexOf(id)
                            if (from != to) onReorder(order, id, original[to], to > from)
                            dragged = null; distance = 0f
                        },
                        onDragCancel = { order = original; dragged = null; distance = 0f },
                    )
                }, contentAlignment = Alignment.Center) {
                    RufinIcon("rufin-list-drag-handle-symbolic", null, Modifier.size(20.dp),
                        MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = if (item.reorderable) 1f else .38f))
                }
            }, trailing = {
                Switch(item.enabled, { onToggle(id, it) }, Modifier.semantics { contentDescription = item.title }, enabled = item.toggleable)
            // The handle drags; screen readers move a row a place at a time.
            }, modifier = Modifier.semantics {
                customActions = listOfNotNull(
                    CustomAccessibilityAction(translate("Move up")) { move(id, true); true }.takeIf { up },
                    CustomAccessibilityAction(translate("Move down")) { move(id, false); true }.takeIf { down })
            })
        if (details != null) AnimatedVisibility(item.details,
            enter = expandVertically(tween(if (reduceMotion) 0 else 160)) + fadeIn(tween(if (reduceMotion) 0 else 160)),
            exit = shrinkVertically(tween(if (reduceMotion) 0 else 160)) + fadeOut(tween(if (reduceMotion) 0 else 160))) { details(id) }
        }
        }
    } }
    }
    }
}

/** A row that opens [url] in the browser, its link mark at its end. */
@Composable
internal fun LinkRow(preferences: PreferencesConnection, title: String, summary: String?, url: String) {
    val context = LocalContext.current
    SettingsRow(title, summary = summary, trailing = { RufinIcon("rufin-external-link-symbolic", null, Modifier.size(20.dp)) },
        modifier = Modifier.clickable {
            try { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
            catch (error: Exception) { preferences.showFeedback(error.message ?: translate("Could not open browser")) }
        })
}
