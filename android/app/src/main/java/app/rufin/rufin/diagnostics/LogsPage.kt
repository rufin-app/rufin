package app.rufin.rufin.diagnostics

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsSwitch
import app.rufin.rufin.shared.rufin_core.DiagnosticEntry
import app.rufin.rufin.shared.rufin_core.DiagnosticLevel
import app.rufin.rufin.shared.rufin_core.DiagnosticSession
import app.rufin.rufin.ui.ChoiceChip
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import app.rufin.rufin.ui.RufinIcon
import kotlinx.coroutines.*
import java.text.DateFormat
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** The app's log as entries under their session's heading: when, from where, the message, and its values
 *  under it. Warnings and errors are named and tinted; a level keeps what is at least as serious.
 *  The bar copies, saves and shares the log as text, which starts with the
 *  system information while its switch is on. */
@Composable
internal fun LogsPage(model: RufinConnection) {
    val state = rememberLazyListState()
    var entries by remember { mutableStateOf<List<DiagnosticEntry>>(emptyList()) }
    var level by rememberSaveable { mutableStateOf<DiagnosticLevel?>(null) }
    var system by remember { mutableStateOf<String?>(null) }
    // Where the log ended when entries last reached a reader who was at its end.
    var followed by remember { mutableStateOf(0uL) }
    val shows by rememberUpdatedState { entry: DiagnosticEntry ->
        entry.session != null || when (level) {
            DiagnosticLevel.WARNING -> entry.level == DiagnosticLevel.WARNING || entry.level == DiagnosticLevel.ERROR
            DiagnosticLevel.ERROR -> entry.level == DiagnosticLevel.ERROR
            else -> true
        }
    }
    LaunchedEffect(model.service, model.ready) {
        val runtime = model.service?.runtime?.value?.getOrNull() ?: return@LaunchedEffect
        entries = emptyList()
        var cursor = 0uL
        while (isActive) {
            val update = withContext(Dispatchers.IO) { runtime.diagnosticUpdates(cursor) }
            if (update.end != cursor) {
                // New entries keep the end in view once the reader has scrolled to it; the page opens on
                // its switches.
                val follow = state.canScrollBackward &&
                    state.layoutInfo.visibleItemsInfo.lastOrNull()?.index == state.layoutInfo.totalItemsCount - 1
                val kept = entries
                entries = withContext(Dispatchers.Default) { kept.dropWhile { it.position < update.start } + update.entries }
                cursor = update.end
                if (follow) followed = update.end
            }
            delay(250)
        }
    }
    val shown = remember(entries, level) { entries.filter(shows) }
    // A scroll the reader is making cancels this one, which is why it is not part of the reading above.
    LaunchedEffect(followed) { if (followed != 0uL) state.scrollToItem(shown.size) }
    val clock = remember { SimpleDateFormat("HH:mm:ss", Locale.ROOT) }
    val day = remember { DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT) }
    val head: @Composable () -> Unit = {
        Column(Modifier.padding(bottom = 12.dp)) {
            SettingsGroup {
                SettingsSwitch(translate("Debug logging"), model.debugLogging, translate("Include detailed Rufin diagnostics"),
                    enabled = model.ready, change = model::changeDebugLogging)
                SettingsRow(translate("Include system information"),
                    Modifier.toggleable(model.logSystemInformation, role = Role.Switch) { model.logSystemInformation = it },
                    summary = translate("Copied and saved logs start with Rufin’s version, the system, playback settings and library size"),
                    trailing = {
                        IconButton({ model.runAction { system = model.systemInformation() } },
                            enabled = model.ready && model.logSystemInformation) {
                            RufinIcon("rufin-help-about-symbolic", translate("Show System Information"), Modifier.size(22.dp))
                        }
                        Switch(model.logSystemInformation, null)
                    })
            }
            Text(translate("Logs have secrets and absolute folder paths redacted, but you may still want to review the logs before sharing them"),
                Modifier.padding(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 6.dp), style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                val errors = entries.count { it.level == DiagnosticLevel.ERROR }
                val warnings = errors + entries.count { it.level == DiagnosticLevel.WARNING }
                listOf(Triple(translate("All"), null, 0), Triple(translate("Warnings"), DiagnosticLevel.WARNING, warnings),
                    Triple(translate("Errors"), DiagnosticLevel.ERROR, errors)).forEach { (title, choice, count) ->
                    ChoiceChip(level == choice, { level = choice }, { Text(if (count > 0) "$title $count" else title) },
                        leadingIcon = if (level == choice) { { RufinIcon("rufin-object-select-symbolic", null, Modifier.size(18.dp)) } } else null)
                }
            }
        }
    }
    // The switches and the chips lead the list and scroll with it: kept over the log they
    // leave a phone two entries.
    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp), state = state,
        contentPadding = PaddingValues(top = 8.dp, bottom = 16.dp + LocalPlayerBottomPadding.current)) {
        item { head() }
        itemsIndexed(shown, key = { _, entry -> entry.position.toLong() }) { index, entry ->
            val corner = { edge: Boolean -> if (edge) 18.dp else 0.dp }
            Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(topStart = corner(index == 0), topEnd = corner(index == 0),
                bottomStart = corner(index == shown.lastIndex), bottomEnd = corner(index == shown.lastIndex)))
                .background(MaterialTheme.colorScheme.surfaceContainer)) {
                if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = .09f))
                val session = entry.session
                if (session == null) LogEntry(entry, clock) else LogSession(day.format(Date(entry.timeMillis.toLong())), session)
            }
        }
    }
    system?.let { text ->
        AlertDialog(onDismissRequest = { system = null },
            text = {
                SelectionContainer {
                    Text(text, Modifier.verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState()),
                        style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
                }
            },
            confirmButton = { TextButton({ system = null }) { Text(translate("Close")) } })
    }
}

/** A session's heading over its entries: when it started, how it ended if it did not shut down, and the
 *  build that ran when that is still known. */
@Composable
private fun LogSession(started: String, session: DiagnosticSession) {
    val scheme = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().background(scheme.onSurface.copy(alpha = .07f)).padding(horizontal = 12.dp, vertical = 9.dp)) {
        Text(if (session.cutShort) "$started · ${translate("Ended without shutdown")}" else started,
            style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Bold)
        if (session.build.isNotEmpty()) Text(session.build, style = MaterialTheme.typography.labelSmall, color = scheme.onSurfaceVariant)
    }
}

@Composable
private fun LogEntry(entry: DiagnosticEntry, clock: SimpleDateFormat) {
    val scheme = MaterialTheme.colorScheme
    val dark = scheme.surface.luminance() < .5f
    // The warning and error text colours of the desktop's Adwaita.
    val (name, color) = when (entry.level) {
        DiagnosticLevel.ERROR -> "ERROR" to if (dark) Color(0xFFFF938C) else Color(0xFFC30000)
        DiagnosticLevel.WARNING -> "WARN" to if (dark) Color(0xFFFFC252) else Color(0xFF905400)
        DiagnosticLevel.DEBUG -> "DEBUG" to scheme.onSurfaceVariant
        DiagnosticLevel.TRACE -> "TRACE" to scheme.onSurfaceVariant
        DiagnosticLevel.INFO, null -> null to scheme.onSurfaceVariant
    }
    val tinted = entry.level == DiagnosticLevel.ERROR || entry.level == DiagnosticLevel.WARNING
    val quiet = entry.level == DiagnosticLevel.DEBUG || entry.level == DiagnosticLevel.TRACE
    // A row shows the start of its entry, as the desktop's does; a tap opens it to all of it.
    var open by rememberSaveable(entry.position) { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().background(if (tinted) color.copy(alpha = .12f) else Color.Transparent).clickable { open = !open }
        .padding(start = 12.dp, end = 14.dp, top = 9.dp, bottom = 9.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Column(Modifier.width(54.dp).padding(top = 2.dp)) {
            if (entry.level != null) Text(clock.format(Date(entry.timeMillis.toLong())), maxLines = 1, softWrap = false,
                style = MaterialTheme.typography.labelSmall, fontFamily = FontFamily.Monospace, color = scheme.onSurfaceVariant)
            name?.let { Text(it, style = MaterialTheme.typography.labelSmall, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Bold, color = color) }
        }
        Column(Modifier.weight(1f)) {
            if (entry.level == null) Text(entry.message, maxLines = if (open) Int.MAX_VALUE else 6, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
            else {
                Text(entry.origin, style = MaterialTheme.typography.labelSmall, color = scheme.onSurfaceVariant)
                if (entry.message.isNotEmpty()) Text(entry.message, maxLines = if (open) Int.MAX_VALUE else 6, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodyMedium, color = if (quiet) scheme.onSurfaceVariant else scheme.onSurface)
                if (entry.fields.isNotEmpty()) Text(entry.fields, Modifier.padding(top = 2.dp), maxLines = if (open) Int.MAX_VALUE else 3,
                    overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                    color = scheme.onSurfaceVariant)
            }
        }
    }
}
