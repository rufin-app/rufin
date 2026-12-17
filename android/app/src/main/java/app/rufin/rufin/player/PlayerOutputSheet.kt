package app.rufin.rufin.player

import androidx.compose.animation.Crossfade
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.rufin.rufin.shared.playback.BitPerfectOutputView
import app.rufin.rufin.shared.playback.PlaybackOutput
import app.rufin.rufin.shared.playback.RemoteOutput
import app.rufin.rufin.shared.playback.RemoteOutputProtocol
import app.rufin.rufin.core.bitPerfectRowStatus
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.SettingsTarget
import app.rufin.rufin.settings.InfoTip
import app.rufin.rufin.settings.LocalOpenSettings
import app.rufin.rufin.more.MoreDestination
import app.rufin.rufin.core.bitPerfectTip
import app.rufin.rufin.core.playbackOutputKind
import app.rufin.rufin.core.playbackOutputShowsAs
import app.rufin.rufin.core.liveRouteText
import app.rufin.rufin.core.addedRendererTexts
import app.rufin.rufin.settings.RendererDialog
import app.rufin.rufin.shared.playback.StreamKind
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSlider
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.settings.LocalReduceMotion
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.roundToInt

@OptIn(ExperimentalMaterial3Api::class)
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@Composable
internal fun PlayerOutputSheet(player: PlayerConnection, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val service = player.service
    val routes = service?.outputs?.routes?.collectAsState()?.value.orEmpty()
    // Android plays its own route to a connected USB output, which it doesn't tell apart from its speaker.
    val usbConnected = service?.outputs?.holdable?.collectAsState()?.value.orEmpty().isNotEmpty()
    val scope = rememberCoroutineScope()
    val reduceMotion = LocalReduceMotion.current
    val outputs = player.outputChoices
    val connect = player.model.connect.state
    var loading by remember { mutableStateOf(true) }
    var pending by remember { mutableStateOf<String?>(null) }
    val playback = player.playback
    val selectedOutput = playback?.controls?.playbackOutput
    val selectedRemote = (selectedOutput as? PlaybackOutput.Remote)?.v1
    val remotes = (outputs + listOfNotNull(selectedRemote)).distinctBy { it.protocol to it.id }
    var volumePreview by remember(selectedOutput) { mutableStateOf<Float?>(null) }
    var added by remember { mutableStateOf(player.addedRenderers()) }
    var adding by remember { mutableStateOf(false) }
    // Bit-perfect playback beside the output played to: the held one, else the one Rufin can hold.
    val bitPerfectOutputs = rememberBitPerfectOutputs(player)
    val bitPerfect = bitPerfectOutputs.find { it.output == player.settings?.playback?.audioOutput } ?: bitPerfectOutputs.firstOrNull()
    val openSettings = LocalOpenSettings.current
    val volume = volumePreview ?: playback?.controls?.volume?.toFloat() ?: 1f
    // A held output without a level of its own plays at its fixed level: Rufin's volume leaves it as it is.
    val fixedVolume = playback?.transport?.current?.stream?.fixedVolume == true
    LaunchedEffect(playback?.controls?.volume, volumePreview) {
        val preview = volumePreview ?: return@LaunchedEffect
        if (playback != null && abs(playback.controls.volume - preview) < 0.0001) volumePreview = null
    }
    LaunchedEffect(player.bridge) {
        loading = true
        try { player.outputs(); added = player.addedRenderers() }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { player.reportError(error) }
        finally { loading = false }
    }
    fun select(key: String, action: suspend () -> Unit) {
        pending = key
        scope.launch {
            try { action() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { if (pending == key) player.reportError(error) }
            finally { if (pending == key) pending = null }
        }
    }
    if (adding) RendererDialog(player, added.map { it.entry }, null) {
        adding = false
        added = player.addedRenderers()
        scope.launch { player.outputs() }
    }
    RufinSheet(onDismissRequest = onDismiss,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        LazyColumn(Modifier.fillMaxWidth().fillMaxHeight(0.65f), contentPadding = PaddingValues(bottom = 24.dp)) {
            item {
                Text(translate("Audio output"), Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                    textAlign = TextAlign.Center, style = MaterialTheme.typography.titleLarge)
                // The volume: its icon by how loud it is, the slider, and the percent.
                val volumeName = translate("Volume")
                val fixedLevel = translate("Fixed level")
                Row(Modifier.fillMaxWidth().padding(top = 8.dp).padding(horizontal = 24.dp).height(56.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    RufinIcon(when {
                        volume <= 0f -> "rufin-audio-volume-muted-symbolic"
                        volume < 1f / 3 -> "rufin-audio-volume-low-symbolic"
                        volume < 2f / 3 -> "rufin-audio-volume-medium-symbolic"
                        else -> "rufin-audio-volume-high-symbolic"
                    }, null)
                    RufinSlider(volume.coerceIn(0f, 1f), { value -> volumePreview = value; player.volume(value.toDouble()) },
                        Modifier.weight(1f).semantics { contentDescription = volumeName; if (fixedVolume) stateDescription = fixedLevel },
                        enabled = playback != null && !fixedVolume)
                    Text(if (fixedVolume) fixedLevel else "${(volume * 100).roundToInt()}%", Modifier.widthIn(min = 44.dp),
                        textAlign = TextAlign.End, maxLines = 1,
                        style = MaterialTheme.typography.bodyMedium.copy(fontFeatureSettings = "tnum"),
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                HorizontalDivider(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), color = MaterialTheme.colorScheme.onSurface.copy(alpha = .12f))
                if (loading) Row(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.End) {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                }
            }
            // The output played to has its Bit-perfect row under it.
            val local = selectedOutput is PlaybackOutput.Local
            val selectedRoute = routes.find { it.selected }?.id?.takeIf { local }
            fun bitPerfectRow(output: BitPerfectOutputView) = item(key = "bit-perfect") {
                val key = "bit-perfect"
                BitPerfectRow(output, bitPerfectRowStatus(output, playback?.transport?.current), pending != key,
                    if (reduceMotion) Modifier else Modifier.animateItem(),
                    settings = { onDismiss(); openSettings(MoreDestination.Playback, SettingsTarget(translate("Bit-perfect playback"), PlaybackTab.Audio)) }) { on ->
                    select(key) { player.setBitPerfect(output.output, on) }
                }
            }
            routes.forEach { route ->
                item(key = "android:${route.id}") {
                    val key = "android:${route.id}"
                    val icon = if (route.isDefault && usbConnected) "rufin-usb-stick-symbolic" else "rufin-speaker-front-symbolic"
                    OutputRouteRow(route.name, icon, route.selected && local,
                        route.enabled && pending != key, pending == key, modifier = if (reduceMotion) Modifier else Modifier.animateItem()) { select(key) { player.selectAndroidOutput(route.id) } }
                }
                if (route.id == selectedRoute) bitPerfect?.let { bitPerfectRow(it) }
            }
            if (routes.isEmpty()) {
                item {
                    val key = "local"
                    OutputRouteRow(translate("This device"), "rufin-speaker-front-symbolic", local,
                        pending != key, pending == key) { select(key) { player.selectOutput(PlaybackOutput.Local) } }
                }
                if (local) bitPerfect?.let { bitPerfectRow(it) }
            }
            // The browser pages of the controller that have played, and the one that plays now.
            val streams = (player.streamOutputs + listOfNotNull((selectedOutput as? PlaybackOutput.Stream)?.v1))
                .filter { it.kind == StreamKind.BROWSER }.distinctBy { it.id }
            items(streams, key = { "stream:${it.id}" }) { output ->
                val key = "stream:${output.id}"
                OutputRouteRow(output.name, "rufin-waves-and-screen-symbolic", (selectedOutput as? PlaybackOutput.Stream)?.v1?.id == output.id,
                    pending != key, pending == key, modifier = if (reduceMotion) Modifier else Modifier.animateItem(),
                    detail = playbackOutputKind(PlaybackOutput.Stream(output))) {
                    select(key) { player.selectOutput(PlaybackOutput.Stream(output)) }
                }
            }
            items(remotes.filter { it.protocol != RemoteOutputProtocol.RUFIN_CONNECT },
                key = { "rufin:${it.protocol}:${it.id}" }) { output ->
                val key = "rufin:${output.protocol}:${output.id}"
                val selected = selectedOutput?.let { playbackOutputShowsAs(it, PlaybackOutput.Remote(output)) } == true
                Column(if (reduceMotion) Modifier else Modifier.animateItem()) {
                    OutputRouteRow(output.name, "rufin-waves-and-screen-symbolic", selected, pending != key, pending == key,
                        detail = protocolTitle(output.protocol)) {
                        select(key) { player.selectOutput(PlaybackOutput.Remote(output)) }
                    }
                    // The selected renderer's route: Play through Rufin, as a switch under it.
                    if (selected && output.protocol == RemoteOutputProtocol.UPNP) {
                        val routeKey = "live:${output.id}"
                        LiveRouteRow(player.playsLiveRoute(output), pending != routeKey) { on ->
                            select(routeKey) { player.chooseLiveRoute(output, on) }
                        }
                    }
                }
            }
            // Renderers added by address that this device can't reach: shown, not chosen; Add renderer by address
            // ends the casting devices.
            val texts = addedRendererTexts()
            items(added.filter { it.error != null }, key = { "added:${it.entry}" }) { renderer ->
                OutputRouteRow(renderer.entry, "rufin-waves-and-screen-symbolic", false, false, false,
                    detail = texts.unreachable) {}
            }
            item(key = "add-renderer") {
                OutputRow(texts.addByAddress, "rufin-list-add-symbolic", MaterialTheme.colorScheme.primary, true,
                    onClick = { adding = true })
            }
            val devices = connect?.devices.orEmpty()
            val connectOutputs = (devices.map { RemoteOutput(it.id, it.name, RemoteOutputProtocol.RUFIN_CONNECT) } +
                remotes.filter { it.protocol == RemoteOutputProtocol.RUFIN_CONNECT }).distinctBy { it.id }
            if (connectOutputs.isNotEmpty()) item {
                Text(translate("Rufin Connect"), Modifier.padding(horizontal = 24.dp, vertical = 8.dp), style = MaterialTheme.typography.titleMedium)
            }
            val continuation = connect?.continuation
            if (continuation != null) item(key = "connect-continue") {
                TextButton({ player.model.connect.restore(continuation.id); onDismiss() }, Modifier.fillMaxWidth()) {
                    RufinIcon("rufin-media-playback-start-symbolic", null)
                    Spacer(Modifier.width(8.dp))
                    Text(continuation.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            items(connectOutputs, key = { "connect:${it.id}" }) { output ->
                val key = "connect:${output.id}"
                val device = devices.find { it.id == output.id }
                val available = connect?.settings?.enabled == true && device?.enrolled == true && device.reachable
                val selected = selectedRemote?.let { it.protocol == output.protocol && it.id == output.id } == true
                OutputRouteRow(output.name, "rufin-phonelink-symbolic", selected, available && pending != key, pending == key,
                    modifier = if (reduceMotion) Modifier else Modifier.animateItem()) { select(key) { player.selectOutput(PlaybackOutput.Remote(output)) } }
            }
            // Connect a device ends the list as a row of it.
            item {
                OutputRow(translate("Connect a device"), "rufin-waves-and-screen-symbolic",
                    MaterialTheme.colorScheme.onSurface.copy(alpha = if (service != null) 1f else .38f), service != null,
                    onClick = { service?.outputs?.openBluetoothSettings(context) })
            }
        }
    }
}

/**
 * The Bit-perfect row under the output played to, indented to its name: what [output]'s check says while it runs or
 * after it failed, else what the playing stream gets while it is on ([verdict]), else what it plays unchanged. Set
 * up... opens its settings; the switch turns it on, checking it first when it never passed a check.
 */
@Composable
private fun BitPerfectRow(output: BitPerfectOutputView, detail: String?, enabled: Boolean, modifier: Modifier,
    settings: () -> Unit, turn: (Boolean) -> Unit) {
    val usable = enabled && !output.checking
    val color = MaterialTheme.colorScheme.onSurface.copy(alpha = if (usable) 1f else .38f)
    Row(modifier.fillMaxWidth().toggleable(output.on, enabled = usable, role = Role.Switch, onValueChange = turn)
        .heightIn(min = 64.dp).padding(start = 68.dp, end = 24.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Column(Modifier.weight(1f)) {
            Text(translate("Bit-perfect playback"), color = color, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyLarge)
            detail?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = color.alpha), style = MaterialTheme.typography.bodySmall) }
        }
        BitPerfectTip(settings)
        Switch(output.on, null, enabled = usable)
    }
}

/** Holding the output silences everything else on it: the tip beside the switch says so, and leads to the bit-perfect
 *  settings. */
@Composable
private fun BitPerfectTip(settings: () -> Unit) {
    val tip = remember { bitPerfectTip() }
    InfoTip(translate("About bit-perfect playback"), action = { dismiss ->
        TextButton({ dismiss(); settings() }) { Text(translate("Bit-perfect settings")) }
    }) { Text(tip) }
}

/** Play through Rufin, under the selected UPnP renderer: it plays Rufin's own stream. */
@Composable
private fun LiveRouteRow(on: Boolean, enabled: Boolean, turn: (Boolean) -> Unit) {
    val (title, subtitle) = remember { liveRouteText().let { it[0] to it[1] } }
    val color = MaterialTheme.colorScheme.onSurface.copy(alpha = if (enabled) 1f else .38f)
    Row(Modifier.fillMaxWidth().toggleable(on, enabled = enabled, role = Role.Switch, onValueChange = turn)
        .heightIn(min = 64.dp).padding(start = 68.dp, end = 24.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Column(Modifier.weight(1f)) {
            Text(title, color = color, style = MaterialTheme.typography.bodyLarge)
            Text(subtitle, color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = color.alpha),
                style = MaterialTheme.typography.bodySmall)
        }
        Switch(on, null, enabled = enabled)
    }
}

@Composable
private fun OutputRouteRow(name: String, icon: String, selected: Boolean, enabled: Boolean, pending: Boolean,
    modifier: Modifier = Modifier, detail: String? = null, select: () -> Unit) {
    val motionMillis = if (LocalReduceMotion.current) 0 else 120
    val color by animateColorAsState(when {
        selected -> MaterialTheme.colorScheme.primary
        enabled -> MaterialTheme.colorScheme.onSurface
        else -> MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f)
    }, animationSpec = tween(motionMillis), label = "outputSelection")
    OutputRow(name, icon, color, enabled, modifier, select, detail) {
        Crossfade(if (pending) 2 else if (selected) 1 else 0, Modifier.size(24.dp), tween(motionMillis), label = "outputStatus") { state ->
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                if (state == 2) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                else if (state == 1) RufinIcon("rufin-object-select-symbolic", null, Modifier.size(24.dp), color)
            }
        }
    }
}

/** A plain row of the sheet: its icon, its name over what it is, and what ends it. */
@Composable
private fun OutputRow(name: String, icon: String, color: Color, enabled: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit,
    detail: String? = null, trailing: @Composable () -> Unit = {}) {
    Row(modifier.fillMaxWidth().clickable(enabled = enabled, onClick = onClick).heightIn(min = 56.dp).padding(horizontal = 24.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(20.dp)) {
        RufinIcon(icon, null, Modifier.size(24.dp), color)
        Column(Modifier.weight(1f)) {
            Text(name, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
            if (detail != null) Text(detail, color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = color.alpha),
                maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
        }
        trailing()
    }
}

/** How a network output is reached, as the desktop player names it. */
private fun protocolTitle(protocol: RemoteOutputProtocol) = when (protocol) {
    RemoteOutputProtocol.UPNP -> translate("UPnP")
    RemoteOutputProtocol.GOOGLE_CAST -> translate("Google Cast")
    RemoteOutputProtocol.PLEX_COMPANION -> "Plex Companion"
    RemoteOutputProtocol.RUFIN_CONNECT -> translate("Rufin Connect")
}
