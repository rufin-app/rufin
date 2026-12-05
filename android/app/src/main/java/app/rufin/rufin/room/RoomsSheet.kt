package app.rufin.rufin.room

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.PlayerIconButton
import app.rufin.rufin.settings.ReachRow
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.settingsTextFieldColors
import app.rufin.rufin.shared.rufin_core.RoomAction
import app.rufin.rufin.shared.rufin_core.RoomStatus
import app.rufin.rufin.shared.rufin_core.RoomView
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import kotlinx.coroutines.delay

/** A listener's mark: the avatar they picked, or the first letter of the name on the accent where they picked
 *  none or this Rufin lacks theirs. */
@Composable
internal fun RoomAvatar(rooms: RoomConnection, name: String, avatar: String, size: Dp = 24.dp, modifier: Modifier = Modifier) {
    val pixels = with(LocalDensity.current) { size.roundToPx() }
    val picture by produceState(rooms.drawnAvatar(avatar, pixels), avatar, pixels, rooms.ready) {
        value = rooms.avatarPicture(avatar, pixels)
    }
    val drawn = picture
    if (drawn != null) Image(drawn, null, modifier.size(size).clip(CircleShape))
    else Box(modifier.size(size).background(MaterialTheme.colorScheme.primary, CircleShape), contentAlignment = Alignment.Center) {
        val initial = name.trim().take(1).uppercase()
        if (initial.isEmpty()) RufinIcon("rufin-people-symbolic", null, Modifier.size(size * .5f), MaterialTheme.colorScheme.onPrimary)
        else Text(initial, color = MaterialTheme.colorScheme.onPrimary, fontSize = (size.value * .46f).sp,
            lineHeight = (size.value * .46f).sp, fontWeight = FontWeight.SemiBold)
    }
}

/** The listener's own mark, which opens the avatar picker. */
@Composable
private fun YourAvatar(rooms: RoomConnection, name: String, size: Dp) {
    var picking by remember { mutableStateOf(false) }
    val label = translate("Choose avatar")
    RoomAvatar(rooms, name, rooms.state?.yourAvatar.orEmpty(), size, Modifier.clip(CircleShape)
        .clickable(rooms.ready, role = Role.Button) { picking = true }.semantics { contentDescription = label })
    if (picking) AvatarPicker(rooms, name) { picking = false }
}

/** Your initials, then each of Rufin's avatar sets; the one you show is marked. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun AvatarPicker(rooms: RoomConnection, name: String, onDismiss: () -> Unit) {
    val sets = remember(rooms.ready) { rooms.avatarSets() }
    val current = rooms.state?.yourAvatar.orEmpty()
    val pick = { avatar: String -> onDismiss(); if (avatar != current) rooms.action(RoomAction.Avatar(avatar)) }
    @Composable
    fun Choice(avatar: String, label: String) {
        val chosen = avatar == current
        RoomAvatar(rooms, name, avatar, 56.dp, Modifier.border(3.dp, if (chosen) MaterialTheme.colorScheme.primary else Color.Transparent, CircleShape)
            .padding(5.dp).clip(CircleShape).clickable(role = Role.Button) { pick(avatar) }
            .semantics { contentDescription = label; selected = chosen })
    }
    RufinSheet(onDismissRequest = onDismiss, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(translate("Choose avatar"), Modifier.align(Alignment.CenterHorizontally), style = MaterialTheme.typography.titleLarge)
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Choice("", translate("Initials"))
                Text(translate("Initials"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            sets.forEach { set ->
                Text(set.title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    set.avatars.forEach { Choice(it, it.substringAfter('/')) }
                }
            }
        }
    }
}

/** Ending a room stops it for everyone, so it asks first, and offers the room to another member instead;
 *  `onEnd` runs as the room ends or is handed over. */
@Composable
internal fun EndRoomDialog(rooms: RoomConnection, onDismiss: () -> Unit, onEnd: () -> Unit = {}) {
    val heir = rooms.room?.members?.firstOrNull { !it.you }
    AlertDialog(onDismissRequest = onDismiss,
        title = { Text(translate("End the room?")) },
        text = { Text(translate("Everyone stops listening together")) },
        confirmButton = {
            Column(horizontalAlignment = Alignment.End) {
                heir?.let { member ->
                    TextButton({ onDismiss(); onEnd(); rooms.action(RoomAction.Handover(member.id, true)) }) {
                        Text(translate("Make {name} host and leave").replace("{name}", member.name))
                    }
                }
                Row {
                    TextButton(onDismiss) { Text(translate("Cancel")) }
                    TextButton({ onDismiss(); onEnd(); rooms.action(RoomAction.Leave) },
                        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(translate("End room")) }
                }
            }
        })
}

/** What a member without control asked the host for, one request at a time. */
@Composable
internal fun RoomRequestDialog(rooms: RoomConnection) {
    val request = rooms.room?.request ?: return
    key(request.id) {
        val count = request.songs.toString()
        AlertDialog(onDismissRequest = {},
            title = { Text(translate(if (request.now) "{name} wants to play {count} songs now" else "{name} wants to add {count} songs")
                .replace("{name}", request.name).replace("{count}", count)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(translate(if (request.now) "This replaces the room's queue." else "They go at the end of the queue."))
                    if (request.more > 0u) Text(translate("{count} more waiting").replace("{count}", request.more.toString()),
                        color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
                }
            },
            confirmButton = { TextButton({ rooms.action(RoomAction.Answer(request.id, true)) }) { Text(translate("Allow")) } },
            dismissButton = { TextButton({ rooms.action(RoomAction.Answer(request.id, false)) }) { Text(translate("Decline")) } })
    }
}

/** A row of the room's own settings, with its switch where the listener can change it. */
@Composable
private fun RoomSwitchRow(title: String, summary: String?, checked: Boolean? = null, enabled: Boolean = true,
    change: (Boolean) -> Unit = {}) {
    Surface(Modifier.alpha(if (enabled) 1f else .38f), color = MaterialTheme.colorScheme.surfaceContainer, shape = RoundedCornerShape(18.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(start = 16.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.bodyLarge)
                summary?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
            if (checked != null) Switch(checked, change, enabled = enabled)
        }
    }
}

/** An invite link opened the app: asks whether to join its room, and under which name. */
@Composable
internal fun RoomInviteDialog(rooms: RoomConnection) {
    val invite = rooms.offered ?: return
    // Core reads the invite: until it answers, the question waits.
    if (!rooms.ready) return
    val room = remember(invite) { rooms.inviteRoom(invite) }
    if (room.isEmpty()) {
        LaunchedEffect(invite) { rooms.offerAnswered(invalid = true) }
        return
    }
    val known = rooms.state?.yourName.orEmpty()
    var name by rememberSaveable(known) { mutableStateOf(known) }
    AlertDialog(onDismissRequest = { rooms.offerAnswered() },
        title = { Text(translate("Join {room}?").replace("{room}", room)) },
        text = {
            OutlinedTextField(name, { name = it.take(40) }, Modifier.fillMaxWidth(), singleLine = true,
                label = { Text(translate("Your name")) }, colors = settingsTextFieldColors())
        },
        confirmButton = { TextButton({ rooms.offerAnswered(); rooms.action(RoomAction.Join(invite, name)) }) { Text(translate("Join")) } },
        dismissButton = { TextButton({ rooms.offerAnswered() }) { Text(translate("Cancel")) } })
}

/** The Rooms sheet: creating or joining a room, and who is in the room this device listens in. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RoomsSheet(model: RufinConnection, onRelay: () -> Unit, onDismiss: () -> Unit) {
    val rooms = model.room
    val status = rooms.state
    val room = status?.room
    val close = { rooms.dismissFailure(); onDismiss() }
    RufinSheet(onDismissRequest = close, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (room == null) RoomsStart(rooms, status, onRelay) else RoomMembers(rooms, room, close)
        }
    }
}

@Composable
private fun RoomsStart(rooms: RoomConnection, status: RoomStatus?, onRelay: () -> Unit) {
    val caption = MaterialTheme.colorScheme.onSurfaceVariant
    var name by rememberSaveable(status?.yourName) { mutableStateOf(status?.yourName.orEmpty()) }
    var invite by rememberSaveable { mutableStateOf("") }
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        RufinIcon("rufin-people-symbolic", null, Modifier.size(32.dp), MaterialTheme.colorScheme.primary)
        Text(translate("Rooms"), style = MaterialTheme.typography.titleLarge)
    }
    SettingsGroup {
        SettingsRow(translate("Shares your queue"), summary = translate("Your music keeps playing"),
            leading = { RufinIcon("rufin-music-queue-symbolic", null) })
        ReachRow(status?.reach.orEmpty(), onRelay)
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        YourAvatar(rooms, name, 48.dp)
        OutlinedTextField(name, { name = it.take(40) }, Modifier.weight(1f), singleLine = true,
            label = { Text(translate("Your name")) }, colors = settingsTextFieldColors())
        Button({ rooms.action(RoomAction.Create(name)) }, enabled = rooms.ready && !rooms.pending) { Text(translate("Create a room")) }
    }
    // A join under way is given up from where it was started.
    val joining = status?.joining == true
    Text(translate("Join a room"), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedTextField(invite, { invite = it }, Modifier.weight(1f), enabled = !joining, singleLine = true,
            label = { Text(translate("Invite link")) }, colors = settingsTextFieldColors())
        if (joining) FilledTonalButton({ rooms.action(RoomAction.Leave) }) { Text(translate("Cancel")) }
        else FilledTonalButton({ rooms.action(RoomAction.Join(invite.trim(), name)) },
            enabled = invite.isNotBlank() && rooms.ready && !rooms.pending) { Text(translate("Join")) }
    }
    if (rooms.pending) LinearProgressIndicator(Modifier.fillMaxWidth())
    rooms.failure?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
}

@Composable
private fun RoomMembers(rooms: RoomConnection, room: RoomView, close: () -> Unit) {
    val context = LocalContext.current
    val caption = MaterialTheme.colorScheme.onSurfaceVariant
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) { if (copied) { delay(1500); copied = false } }
    var ending by remember { mutableStateOf(false) }
    if (ending) EndRoomDialog(rooms, { ending = false }, close)
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(room.name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleLarge)
        Text(translate("{count} listening").replace("{count}", room.members.size.toString()),
            style = MaterialTheme.typography.bodySmall, color = caption)
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button({
            context.startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, room.invite), translate("Share invite")))
        }, Modifier.weight(1f)) {
            RufinIcon("rufin-share-symbolic", null, Modifier.size(18.dp))
            Text(translate("Share invite"), Modifier.padding(start = 8.dp), maxLines = 1)
        }
        FilledTonalButton({
            (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager)
                .setPrimaryClip(ClipData.newPlainText(translate("Invite link"), room.invite))
            copied = true
        }, Modifier.weight(1f)) {
            RufinIcon(if (copied) "rufin-object-select-symbolic" else "rufin-edit-copy-symbolic", null, Modifier.size(18.dp))
            Text(translate("Copy link"), Modifier.padding(start = 8.dp), maxLines = 1)
        }
    }
    // Three labels do not fit a phone's row: the host's own action goes under them.
    if (room.hosting) FilledTonalButton({ rooms.action(RoomAction.NewInvite) }, Modifier.fillMaxWidth()) {
        RufinIcon("rufin-view-refresh-symbolic", null, Modifier.size(18.dp))
        Text(translate("New invite link"), Modifier.padding(start = 8.dp), maxLines = 1)
    }
    // The room's chat, on the player's queue.
    Surface({ rooms.openChat() }, Modifier.fillMaxWidth(), shape = RoundedCornerShape(18.dp), color = MaterialTheme.colorScheme.surfaceContainer) {
        Row(Modifier.heightIn(min = 56.dp).padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            RufinIcon("rufin-chat-bubble-symbolic", null, Modifier.size(20.dp))
            Text(translate("Chat"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
            rooms.unread.takeIf { it > 0 }?.let { Badge { Text(it.toString()) } }
        }
    }
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(18.dp)), verticalArrangement = Arrangement.spacedBy(3.dp)) {
        room.members.forEach { member ->
            Surface(color = MaterialTheme.colorScheme.surfaceContainer) {
                Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 12.dp, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    if (member.you) YourAvatar(rooms, member.name, 32.dp) else RoomAvatar(rooms, member.name, member.avatar, 32.dp)
                    Column(Modifier.weight(1f)) {
                        Text(member.name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
                        Text(if (member.sittingOut) translate("Sitting this one out") else translate("Listening"),
                            style = MaterialTheme.typography.bodySmall, color = caption)
                    }
                    (if (member.host) translate("Host") else if (member.you) translate("You") else null)?.let {
                        Text(it, Modifier.padding(end = 4.dp), style = MaterialTheme.typography.labelMedium, color = caption)
                    }
                    if (room.hosting && !member.you) Box {
                        var menu by remember { mutableStateOf(false) }
                        IconButton({ menu = true }) { RufinIcon("rufin-view-more-symbolic", translate("More actions"), Modifier.size(20.dp)) }
                        DropdownMenu(menu, { menu = false }) {
                            // Its icon would be the desktop's to add first; the space keeps the labels in line.
                            DropdownMenuItem(text = { Text(translate("Make host")) }, leadingIcon = { Spacer(Modifier.size(24.dp)) },
                                onClick = { menu = false; rooms.action(RoomAction.Handover(member.id, false)) })
                            DropdownMenuItem(text = { Text(translate("Remove from room")) },
                                leadingIcon = { RufinIcon("rufin-list-remove-symbolic", null) },
                                onClick = { menu = false; rooms.action(RoomAction.Remove(member.id)) })
                        }
                    }
                }
            }
        }
    }
    // Without control a member adds a few songs and votes to skip; the host decides which.
    if (room.hosting) RoomSwitchRow(translate("Members can control playback"), translate("Off: they add up to 50 songs and vote to skip"),
        room.control) { rooms.action(RoomAction.Control(it)) }
    else if (!room.canControl) RoomSwitchRow(translate("The host controls playback"),
        translate("Add up to 50 songs at once and vote to skip. More asks the host."))
    // A room on this network only is reached at addresses that do not last.
    if (room.hosting) RoomSwitchRow(translate("Keep room link persistent"),
        if (room.localOnly) translate("Not for rooms on this network only")
        else translate("Creating a room opens it at this link again"),
        room.kept, enabled = !room.localOnly) { rooms.action(RoomAction.Keep(it)) }
    if (room.hosting && room.kept) RoomSwitchRow(translate("Open room when Rufin starts"), null, room.starts) {
        rooms.action(RoomAction.Start(it))
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
        Text(room.reach, Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodySmall, color = caption)
    }
    TextButton({ if (room.hosting) ending = true else { close(); rooms.action(RoomAction.Leave) } }, Modifier.fillMaxWidth(),
        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
        RufinIcon("rufin-application-exit-symbolic", null, Modifier.size(18.dp))
        Text(if (room.hosting) translate("End room") else translate("Leave room"), Modifier.padding(start = 8.dp))
    }
}
