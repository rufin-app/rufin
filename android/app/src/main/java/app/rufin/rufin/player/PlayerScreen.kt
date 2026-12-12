package app.rufin.rufin.player

import app.rufin.rufin.ui.FavoriteHeart
import app.rufin.rufin.ui.rememberFavoriteMotion
import app.rufin.rufin.ui.clockText
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.Cover
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.ToolButton
import app.rufin.rufin.ui.MediaNavigationSheet
import app.rufin.rufin.settings.LocalTranslationRevision
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.settings.PreferencesConnection

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import app.rufin.rufin.ui.rufinMarquee
import androidx.compose.foundation.clickable
import androidx.compose.foundation.Image
import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.rufin.rufin.ui.focusRing
import app.rufin.rufin.ui.CoverShape
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.background
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.positionInRoot
import kotlin.math.roundToInt
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.text.style.TextOverflow
import app.rufin.rufin.shared.library.QueueRepeatMode
import app.rufin.rufin.shared.playback.TransportStatus
import app.rufin.rufin.shared.rufin_core.waveformBars
import app.rufin.rufin.core.AndroidPlaybackUpdate
import app.rufin.rufin.core.seekPreviewMatchesPosition
import app.rufin.rufin.core.translate
import app.rufin.rufin.core.trackCountText
import androidx.compose.animation.Crossfade
import androidx.compose.animation.ExperimentalAnimationApi
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.updateTransition
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.draw.drawBehind
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection

private enum class PlayerSurface { LYRICS, VISUALIZER }

/** What the pane beside a wide player shows. */
private enum class PlayerPane(val title: String) { LYRICS("Lyrics"), VISUALIZER("Visualizer"), QUEUE("Queue") }

@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
internal fun PlayerScreen(player: PlayerConnection, preferences: PreferencesConnection,
    onNavigate: (app.rufin.rufin.shared.rufin_core.Route, String, String?) -> Unit, onMore: () -> Unit,
    /** Opens the Radio page, from the station that plays. */
    onRadio: () -> Unit,
    onSettings: (app.rufin.rufin.more.MoreDestination) -> Unit, tiny: Boolean,
    /** A pull down moves the player by each move, then says whether it went far enough to close it. */
    onPull: (Float) -> Unit, onPullEnd: (Boolean) -> Unit, onClose: () -> Unit) {
    val reduceMotion = LocalReduceMotion.current
    val scope = rememberCoroutineScope()
    // The player shows pictures while it is open, also over its lyrics and visualizer. While it closes it keeps its
    // own, and the mini player it uncovers takes the picture over from it.
    val picture = rememberPicture(player, PicturePlace.PLAYER, player.pictures.covered)
        ?: player.picture.takeIf { !player.pictures.covered && !player.pictures.fullscreen }
    var surface by remember { mutableStateOf<PlayerSurface?>(null) }
    var output by remember { mutableStateOf(false) }
    // The queue under a phone's player: a swipe up opens it, another expands it.
    val lift = remember(scope) { QueueLift(scope) }
    var settings by remember { mutableStateOf(false) }
    // The tab the settings open on, then the one they show.
    var settingsPage by remember { mutableStateOf(PlayerSettingsPage.PLAYER) }
    fun openSettings(page: PlayerSettingsPage) { settingsPage = page; settings = true }
    val lyricsTools = remember { LyricsTools() }
    // Sharing: the card the share sheet shows (null while it is closed), the lines its lyrics card shows
    // (null for those around the playing line), and the lines picked while their selection is open.
    var sharing by remember { mutableStateOf<ShareKind?>(null) }
    var shareLines by remember { mutableStateOf<List<Int>?>(null) }
    var lyricsSelection by remember { mutableStateOf<List<Int>?>(null) }
    val shareStyle = remember { ShareCardStyle() }
    // Picking lines ends back in the share sheet, with the picked lines when they were kept.
    fun finishSelection(keep: Boolean) {
        if (keep) shareLines = lyricsSelection
        lyricsSelection = null
        sharing = ShareKind.LYRICS
    }
    var navigation by remember { mutableStateOf<String?>(null) }
    val lyricsScroll = rememberLazyListState()
    val application = player.settings
    var artworkPixels by remember { mutableIntStateOf(0) }
    // Flip covers have no room for the cover: it becomes the player's blurred background.
    val artwork = rememberArtwork(player.currentItem?.artworkBinding, player, if (tiny) 256 else artworkPixels, animated = true)
    val lyricsEnabled = application?.display?.fullscreenLyricsVisible != false
    val currentLineEnabled = application?.display?.fullscreenCurrentLyricsLineVisible != false
    val visualizerEnabled = application?.display?.fullscreenVisualizerVisible == true
    val combined = lyricsEnabled && visualizerEnabled && application.rightPanel.combined
    // Foldables, tablets and TVs: the player keeps to the left, and a pane beside it holds the lyrics, the
    // visualizer or the queue, so the cover is never stretched to fill a wide screen.
    val window = androidx.compose.ui.platform.LocalWindowInfo.current.containerDpSize
    val wide = !tiny && window.width >= 600.dp && window.height >= 480.dp
    val panes = listOfNotNull(PlayerPane.LYRICS.takeIf { lyricsEnabled }, PlayerPane.VISUALIZER.takeIf { visualizerEnabled && !combined },
        PlayerPane.QUEUE)
    var pickedPane by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(PlayerPane.LYRICS) }
    val pane = pickedPane.takeIf { it in panes } ?: panes.first()
    val short = tiny || window.height < 560.dp
    SideEffect { lift.short = short; lift.reduceMotion = reduceMotion }
    // A wide player shows the queue in its pane; a short one has no stop under a squeezed player.
    LaunchedEffect(wide, short) { if (wide) lift.stage.snapTo(0f) else if (short && lift.stage.value == 1f) lift.stage.snapTo(2f) }
    // Chat asked for from outside the player: the queue opens, where its Chat tab takes the request.
    LaunchedEffect(player.model.room.chatAsked) {
        if (player.model.room.chatAsked) if (wide) pickedPane = PlayerPane.QUEUE else { surface = null; lift.expand() }
    }
    val density = LocalDensity.current
    val statusTop = WindowInsets.statusBars.getTop(density)
    // Where the cover's box and the player's own stand, for the cover's way into the bar.
    var coverArea by remember { mutableStateOf<androidx.compose.ui.geometry.Rect?>(null) }
    var playerOrigin by remember { mutableStateOf(Offset.Zero) }
    val base = MaterialTheme.colorScheme
    val palette = rememberPlayerPalette(player, artwork)
    val top = palette.top
    val bottom = palette.bottom
    val scheme = palette.scheme
    // Play keeps the app's accent over the cover's colours, as the queue's Play does.
    val play = IconButtonDefaults.filledIconButtonColors(containerColor = base.primary, contentColor = base.onPrimary)
    // The covers either side follow the finger while a swipe changes the track.
    val currentIndex by remember(player) { derivedStateOf { player.playback?.queue?.currentIndex } }
    val queueRevision by remember(player) { derivedStateOf { player.playback?.queue?.revision } }
    // Read for the index they stand beside: a track that changes shows none until its own are read.
    var read by remember { mutableStateOf<Pair<ULong, Pair<ByteArray?, ByteArray?>>?>(null) }
    LaunchedEffect(currentIndex, queueRevision) {
        val index = currentIndex ?: return@LaunchedEffect
        read = index to runCatching {
            val before = if (index > 0UL) player.queuePage(index - 1UL)?.rows?.firstOrNull()?.track()?.artworkBinding else null
            val after = player.queuePage(index + 1UL)?.rows?.firstOrNull()?.track()?.artworkBinding
            before to after
        }.getOrDefault(null to null)
    }
    val threshold = with(LocalDensity.current) { 48.dp.toPx() }
    // A pull down closes the lyrics or the visualizer back to the player as it closes the player.
    val surfaceOffset = remember { Animatable(0f) }
    fun releaseSurface(distance: Float) {
        scope.launch {
            if (distance > threshold) {
                surface = null
                // The view keeps its place while it fades out.
                kotlinx.coroutines.delay(if (reduceMotion) 0L else 200L)
                surfaceOffset.snapTo(0f)
            } else surfaceOffset.animateTo(0f, tween(if (reduceMotion) 0 else 180))
        }
    }
    // Inside the lyrics a pull past their top does the same.
    val surfacePull = remember(scope) { object : NestedScrollConnection {
        override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
            val current = surfaceOffset.value
            if (current <= 0f || available.y >= 0f || source != NestedScrollSource.UserInput) return Offset.Zero
            val next = (current + available.y).coerceAtLeast(0f)
            scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { surfaceOffset.snapTo(next) }
            return Offset(0f, next - current)
        }
        override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
            if (available.y <= 0f || source != NestedScrollSource.UserInput) return Offset.Zero
            scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { surfaceOffset.snapTo(surfaceOffset.value + available.y) }
            return Offset(0f, available.y)
        }
        override suspend fun onPreFling(available: Velocity): Velocity {
            if (surfaceOffset.value <= 0f) return Velocity.Zero
            releaseSurface(surfaceOffset.value)
            return available
        }
    } }
    val trackOffset = remember { Animatable(0f) }
    // How far from the cover its neighbour stands: a swipe's track comes from there.
    val trackStep = remember { floatArrayOf(0f) }
    // A swipe that changed the track until the new one is current: from which track, which way, and the covers beside it then.
    var swipe by remember { mutableStateOf<Triple<app.rufin.rufin.shared.playback.CurrentMediaId?, Float, Pair<ByteArray?, ByteArray?>>?>(null) }
    // The track a swipe brought: its cover stands where it came in until its picture shows.
    var swiped by remember { mutableStateOf<app.rufin.rufin.shared.playback.CurrentMediaId?>(null) }
    // The queue moves on before the track does: a swipe keeps the covers it brought in until its track is current.
    val neighbours = swipe?.third ?: read?.takeIf { it.first == currentIndex }?.second ?: (null to null)
    LaunchedEffect(player.currentId) {
        val (from, direction) = swipe ?: return@LaunchedEffect
        if (from == player.currentId) return@LaunchedEffect
        swipe = null
        swiped = player.currentId
        // The new track's cover takes over from its neighbour's place, and goes on from there.
        trackOffset.snapTo(trackOffset.value - direction * trackStep[0])
        trackOffset.animateTo(0f, tween(if (reduceMotion) 0 else 220))
    }
    // Picking lines to share shows the lyrics even where the player hides them.
    LaunchedEffect(lyricsEnabled, visualizerEnabled) {
        if (surface == PlayerSurface.LYRICS && !lyricsEnabled && lyricsSelection == null || surface == PlayerSurface.VISUALIZER && !visualizerEnabled) surface = null
    }
    // The settings keep the spectrum running above the Visualizer tab.
    val visualizing = surface == PlayerSurface.VISUALIZER || surface == PlayerSurface.LYRICS && combined ||
        wide && surface == null && (pane == PlayerPane.VISUALIZER || pane == PlayerPane.LYRICS && combined) ||
        settings && settingsPage == PlayerSettingsPage.VISUALIZER
    LaunchedEffect(visualizing, player.playback?.controls?.playbackOutput) { player.visualizer(visualizing) }
    DisposableEffect(player) { onDispose { player.visualizer(false) } }
    LaunchedEffect(player.currentId) { shareLines = null; lyricsSelection = null; lyricsTools.done() }
    LaunchedEffect(surface) { if (surface != PlayerSurface.LYRICS) lyricsSelection = null }
    // The sync mode belongs to the lyrics in view, and gives way to picking lines to share.
    val lyricsShown = surface == PlayerSurface.LYRICS || wide && surface == null && pane == PlayerPane.LYRICS
    LaunchedEffect(lyricsShown, lyricsSelection != null) { if (!lyricsShown || lyricsSelection != null) lyricsTools.done() }
    BackHandler {
        if (lyricsSelection != null) finishSelection(false) else if (lyricsTools.syncing) lyricsTools.cancel(player)
        else if (surface != null) surface = null else if (lift.shown) lift.close() else onClose()
    }
    MaterialTheme(colorScheme = scheme) {
    Surface(Modifier.fillMaxSize()
        .drawBehind { drawRect(Brush.verticalGradient(listOf(top, bottom))) }
        .pointerInput(surface, threshold, reduceMotion, wide) {
            // The lyrics or the visualizer follow the finger down; the player itself goes with the shell. On a
            // phone's player a drag up raises the queue, and one that began on the queue moves it either way.
            val open = surface != null
            var distance = 0f
            var onQueue: Boolean? = null
            var queueFrom = 0f
            detectVerticalDragGestures(onDragStart = { distance = 0f; onQueue = null; queueFrom = lift.stage.value }, onVerticalDrag = { change, amount ->
                change.consume()
                if (!open && onQueue == null) onQueue = !wide && (lift.shown || amount < 0f)
                if (!open && onQueue == true) lift.dragBy(amount)
                else {
                    val next = (distance + amount).coerceAtLeast(0f)
                    if (open) scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { surfaceOffset.snapTo(next) }
                    else onPull(next - distance)
                    distance = next
                }
            }, onDragEnd = {
                if (open) releaseSurface(distance) else if (onQueue == true) lift.settle(queueFrom) else onPullEnd(distance > threshold)
            }, onDragCancel = {
                if (open) scope.launch { surfaceOffset.animateTo(0f, tween(if (reduceMotion) 0 else 180)) }
                else if (onQueue == true) lift.settle(queueFrom) else onPullEnd(false)
            })
        }.pointerInput(surface, threshold, reduceMotion, lyricsEnabled, visualizerEnabled) {
            // Over the player a swipe changes the track; over the lyrics and the visualizer it moves between them.
            val shown = surface
            var distance = 0f
            detectHorizontalDragGestures(onDragStart = {
                distance = 0f
                scope.launch { trackOffset.stop() }
            }, onHorizontalDrag = { change, amount ->
                change.consume()
                distance += amount
                scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { trackOffset.snapTo(distance) }
            }, onDragEnd = {
                // Not over the expanded queue, where no cover shows the track change.
                val direction = if (shown != null || lift.folding) 0f
                    else if (distance < -threshold && player.playback?.queue?.canNext == true) -1f
                    else if (distance > threshold && player.currentId != null && !player.live && !player.held) 1f else 0f
                // The cover waits where the finger left it for the new track; a Previous that restarts the track brings it back.
                val from = player.currentId
                if (direction != 0f) swipe = Triple(from, direction, read?.takeIf { it.first == currentIndex }?.second ?: (null to null))
                when (shown) {
                    null -> if (direction < 0f) player.next() else if (direction > 0f) player.previous()
                    PlayerSurface.LYRICS -> if (distance < -threshold && visualizerEnabled && lyricsSelection == null && !lyricsTools.syncing)
                        surface = PlayerSurface.VISUALIZER
                    PlayerSurface.VISUALIZER -> if (distance > threshold && lyricsEnabled) surface = PlayerSurface.LYRICS
                }
                scope.launch {
                    if (direction != 0f) kotlinx.coroutines.withTimeoutOrNull(400) {
                        snapshotFlow { player.currentId }.first { it != from }
                    }?.let { return@launch }
                    if (swipe?.first == from) swipe = null
                    trackOffset.animateTo(0f, tween(if (reduceMotion) 0 else 180))
                }
            }, onDragCancel = { scope.launch { trackOffset.animateTo(0f, tween(if (reduceMotion) 0 else 180)) } })
        }, color = Color.Transparent, contentColor = MaterialTheme.colorScheme.onSurface) {
        Box(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxSize().onGloballyPositioned { playerOrigin = it.positionInRoot() }.onSizeChanged {
            lift.openPx = it.height * .44f
            lift.fullPx = it.height - statusTop - with(density) { 64.dp.toPx() }
        }) {
            // The cover over the dynamic background's dark colours, at GTK's strength for a dark one.
            val backgroundImage = application?.display?.let { it.fullscreenDynamicBackground && it.fullscreenBackgroundImage } == true
            val blur = application?.display?.fullscreenBackgroundBlur?.toFloat() ?: 0f
            if (tiny || backgroundImage) artwork.image?.let { artwork ->
                Image(artwork.bitmap.asImageBitmap(), null, Modifier.matchParentSize().graphicsLayer {
                    // The setting is the blur's deviation as a share of the cover's drawn size, which spans the longer
                    // side. Android takes a radius, which Skia turns into a deviation of radius × 0.57735 + 0.5.
                    val radius = ((blur * maxOf(size.width, size.height) - .5f) / .57735f).coerceAtLeast(0f)
                    renderEffect = if (radius > 0f) BlurEffect(radius, radius, TileMode.Clamp) else null
                    clip = true
                    alpha = if (tiny) .35f else .25f
                }, contentScale = ContentScale.Crop)
            }
            AnimatedContent(surface, Modifier.fillMaxSize(), transitionSpec = {
                val towardsVisualizer = targetState == PlayerSurface.VISUALIZER
                // Between the lyrics and the visualizer the views slide sideways, as the swipe went.
                if (initialState != null && targetState != null) (slideInHorizontally(tween(if (reduceMotion) 0 else 260)) { if (towardsVisualizer) it / 3 else -it / 3 } +
                    fadeIn(tween(if (reduceMotion) 0 else 200))) togetherWith (slideOutHorizontally(tween(if (reduceMotion) 0 else 260)) {
                        if (towardsVisualizer) -it / 3 else it / 3 } + fadeOut(tween(if (reduceMotion) 0 else 140)))
                else (if (targetState == null) fadeIn(tween(if (reduceMotion) 0 else 180))
                else slideInVertically(tween(if (reduceMotion) 0 else 240)) { it / 8 } + fadeIn(tween(if (reduceMotion) 0 else 180))) togetherWith
                    fadeOut(tween(if (reduceMotion) 0 else 120))
            }, label = "playerSurface") { visible ->
                Column(Modifier.fillMaxSize().then(if (visible == null) Modifier.aboveQueue(lift) else Modifier.nestedScroll(surfacePull).graphicsLayer {
                    translationY = surfaceOffset.value
                    alpha = 1f - (surfaceOffset.value / size.height * 1.5f).coerceIn(0f, .6f)
                }.safeDrawingPadding())) {
                    val header: @Composable () -> Unit = { Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        val picked = lyricsSelection.takeIf { visible == PlayerSurface.LYRICS }
                        if (picked != null) PlayerIconButton("rufin-window-close-symbolic", "Cancel", { finishSelection(false) })
                        else PlayerIconButton("rufin-go-down-symbolic", "Close", { if (visible == null) onClose() else surface = null })
                        if (picked != null) Text(translate("{count} selected").replace("{count}", picked.size.toString()),
                            Modifier.weight(1f), textAlign = TextAlign.Center, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                        else if (visible == null) PlayerContext(player, Modifier.weight(1f).padding(horizontal = 8.dp))
                        else Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                            Text(player.currentItem?.metadata?.title.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                            Text(player.currentItem?.metadata?.artist.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
                        }
                        // The track's menu: its details, favorite, playlists and the rest.
                        if (visible == null) PlayerIconButton("rufin-view-more-symbolic", "More actions", onMore)
                        else if (picked != null) PlayerIconButton("rufin-object-select-symbolic", "Done", { finishSelection(true) }, enabled = picked.isNotEmpty())
                        // The view's settings, on its own tab.
                        else PlayerIconButton("rufin-mixer-sliders-symbolic", "Settings", {
                            openSettings(if (visible == PlayerSurface.LYRICS) PlayerSettingsPage.LYRICS else PlayerSettingsPage.VISUALIZER)
                        })
                    } }
                    // Beside the pane the bar sits over the player's own column, and the pane takes the full height.
                    if (visible != null || !wide) header()
                    if (visible == null) {
                        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                            val viewportHeight = maxHeight
                            // The line under the cover is the phone's; beside the pane the lyrics show in full.
                            // Tapping it opens the lyrics, as their button does.
                            val content: @Composable (Modifier) -> Unit = { MainPlayerArtwork(player, artwork, picture, lift.folding, !lyricsShown, currentLineEnabled && !wide && !lift.shown,
                                { surface = PlayerSurface.LYRICS }.takeIf { lyricsEnabled }, it.clipToBounds(),
                                trackOffset.value, neighbours, swiped == player.currentId, { trackStep[0] = it }) { artworkPixels = it } }
                            val controls: @Composable () -> Unit = {
                                PlayerMetadata(player, Modifier.fillMaxWidth().padding(vertical = 12.dp), onRadio) { navigation = it }
                                PlayerControls(player, Modifier.fillMaxWidth(), play, lift::squeeze)
                            }
                            if (tiny) Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp)
                                .graphicsLayer { translationX = trackOffset.value }, verticalArrangement = Arrangement.Center,
                                horizontalAlignment = Alignment.CenterHorizontally) {
                                // Title, seekbar and transport only; the format chips would push the transport off screen.
                                // A station has no seekbar: its chips, Live first, stand there.
                                PlayerMetadata(player, Modifier.fillMaxWidth(), onRadio) { navigation = it }
                                if (player.live) PlayerSourceInfo(player)
                                else Box(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) { PlayerProgress(player) }
                                PlayerTransport(player, play)
                            }
                            else if (wide) Row(Modifier.fillMaxSize().padding(start = 8.dp, end = 16.dp)) {
                                Column(Modifier.weight(1f).fillMaxHeight(), horizontalAlignment = Alignment.CenterHorizontally) {
                                    header()
                                    content(Modifier.weight(1f).fillMaxWidth().padding(horizontal = 8.dp))
                                    Column(Modifier.padding(horizontal = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) { controls() }
                                    PlayerActions(player, { output = true }, { sharing = ShareKind.SONG }, null, {}, {
                                        // The settings of what the pane shows.
                                        openSettings(when (pane) {
                                            PlayerPane.LYRICS -> PlayerSettingsPage.LYRICS
                                            PlayerPane.VISUALIZER -> PlayerSettingsPage.VISUALIZER
                                            PlayerPane.QUEUE -> PlayerSettingsPage.PLAYER
                                        })
                                    }, null)
                                }
                                Spacer(Modifier.width(16.dp))
                                // The pane's box, a shade away from the text: darker under light text, lighter under dark text.
                                val paneBox = application?.display?.takeIf { it.fullscreenPaneBoxes }?.let {
                                    (if (MaterialTheme.colorScheme.onSurface.luminance() > .5f) Color.Black else Color.White)
                                        .copy(alpha = it.fullscreenPaneBoxOpacity.toFloat())
                                } ?: Color.Transparent
                                Surface(Modifier.weight(1.15f).fillMaxHeight().padding(top = 8.dp, bottom = 16.dp), shape = RoundedCornerShape(24.dp),
                                    color = paneBox) {
                                    Column {
                                        val syncing = pane == PlayerPane.LYRICS && lyricsTools.syncing
                                        Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 10.dp, top = 6.dp).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                                            panes.forEach { entry ->
                                                Surface({ pickedPane = entry }, Modifier.focusRing(RoundedCornerShape(16.dp)), shape = RoundedCornerShape(16.dp),
                                                    color = if (entry == pane) MaterialTheme.colorScheme.onSurface.copy(alpha = .14f) else Color.Transparent,
                                                    contentColor = if (entry == pane) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant) {
                                                    Text(translate(entry.title), Modifier.padding(horizontal = 14.dp, vertical = 7.dp),
                                                        style = MaterialTheme.typography.labelLarge)
                                                }
                                            }
                                            Spacer(Modifier.weight(1f))
                                            // On the pane's own fill the tools take the tabs' shade.
                                            if (pane == PlayerPane.LYRICS) MaterialTheme(MaterialTheme.colorScheme.copy(
                                                surfaceContainerHigh = MaterialTheme.colorScheme.onSurface.copy(alpha = .14f))) {
                                                LyricsToolButtons(player, lyricsTools)
                                            }
                                        }
                                        Box(Modifier.weight(1f).fillMaxWidth().padding(bottom = 8.dp).clipToBounds()) {
                                            when (pane) {
                                                PlayerPane.LYRICS -> {
                                                    if (combined) VisualizerView(player, Modifier.matchParentSize(),
                                                        player.settings?.visualizer?.appearance?.fullscreenLyricsOpacity?.toFloat() ?: 1f)
                                                    LyricsPanel(player, lyricsScroll, tools = lyricsTools)
                                                }
                                                PlayerPane.VISUALIZER -> VisualizerPresets(player, Modifier.matchParentSize())
                                                PlayerPane.QUEUE -> CompositionLocalProvider(LocalToolIconSize provides 20.dp) {
                                                    PlayerQueue(player, Modifier.fillMaxSize(),
                                                        onAutoDjSettings = { onSettings(app.rufin.rufin.more.MoreDestination.Playback) }, onNavigate = onNavigate)
                                                }
                                            }
                                        }
                                        if (syncing) MaterialTheme(MaterialTheme.colorScheme.copy(
                                            surfaceContainerHigh = MaterialTheme.colorScheme.onSurface.copy(alpha = .08f))) {
                                            LyricsSyncDock(player, lyricsTools, base.primary, Modifier.padding(horizontal = 10.dp).padding(bottom = 10.dp))
                                        }
                                    }
                                }
                            // Cover beside the controls only when each half has room for the transport.
                            } else if (maxWidth > maxHeight && maxWidth >= 600.dp) Row(Modifier.fillMaxSize().padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                                content(Modifier.weight(1f).fillMaxHeight())
                                Column(Modifier.weight(1f).verticalScroll(rememberScrollState()), horizontalAlignment = Alignment.CenterHorizontally) { controls() }
                            // Squeezed over the open queue, which takes the drags, the cover gives the controls their room.
                            } else if (lift.squeeze() > 0f || maxHeight >= 360.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)) {
                                Column(Modifier.fillMaxSize().padding(horizontal = 16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                                    content(Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { coverArea = it.boundsInRoot() })
                                    controls()
                                }
                            } else Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp),
                                horizontalAlignment = Alignment.CenterHorizontally) {
                                content(Modifier.fillMaxWidth().height(viewportHeight * .5f))
                                controls()
                            }
                        }
                        // The open queue takes the actions' place.
                        if (!wide) Box(Modifier.givingWay(lift::squeeze)) {
                            PlayerActions(player, { output = true }, { sharing = ShareKind.SONG },
                                // Lyrics, or the visualizer while the lyrics are hidden.
                                if (lyricsEnabled) PlayerSurface.LYRICS else PlayerSurface.VISUALIZER.takeIf { visualizerEnabled },
                                { surface = it }, { openSettings(PlayerSettingsPage.PLAYER) }, lift::open)
                        }
                    } else {
                        Box(Modifier.weight(1f).fillMaxWidth().padding(top = 8.dp, bottom = 20.dp)
                            .clipToBounds().graphicsLayer { translationX = trackOffset.value }) {
                            if (visible == PlayerSurface.VISUALIZER) VisualizerPresets(player, Modifier.matchParentSize())
                            else if (combined) VisualizerView(player, Modifier.matchParentSize(),
                                player.settings?.visualizer?.appearance?.fullscreenLyricsOpacity?.toFloat() ?: 1f)
                            if (visible == PlayerSurface.LYRICS) {
                                LyricsPanel(player, lyricsScroll, lyricsSelection, { lyricsSelection = it }, lyricsTools)
                                // The lyrics' tools keep to their corner, over the dimmed lines.
                                if (lyricsSelection == null && !lyricsTools.syncing) Row(Modifier.align(Alignment.BottomEnd).padding(end = 10.dp)) {
                                    LyricsToolButtons(player, lyricsTools)
                                }
                            }
                        }
                        if (visible == PlayerSurface.LYRICS && lyricsTools.syncing)
                            LyricsSyncDock(player, lyricsTools, base.primary, Modifier.padding(horizontal = 16.dp))
                        if (player.live) Box(Modifier.fillMaxWidth().padding(top = 8.dp)) { PlayerSourceInfo(player) }
                        else Box(Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(top = 8.dp)) { PlayerProgress(player) }
                        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp).padding(top = 16.dp, bottom = 24.dp), verticalAlignment = Alignment.CenterVertically) {
                            ToolButton("rufin-speaker-front-symbolic", "Output") { output = true }
                            Spacer(Modifier.weight(1f))
                            PlayerIconButton("rufin-media-skip-backward-symbolic", "Previous Track", player::previous,
                                Modifier.size(48.dp), enabled = player.currentId != null && !player.live && !player.held, iconSize = 24.dp, glyph = true)
                            Spacer(Modifier.width(12.dp))
                            PlayerPlayPause(player, play)
                            Spacer(Modifier.width(12.dp))
                            PlayerNextButton(player, player.playback?.queue?.canNext == true, Modifier.size(48.dp), iconSize = 24.dp, glyph = true)
                            Spacer(Modifier.weight(1f))
                            ToolButton("rufin-queue-symbolic", "Queue") { surface = null; lift.open() }
                        }
                    }
                }
            }
            if (!wide && lift.shown) {
                PlayerQueueLift(player, lift, { onSettings(app.rufin.rufin.more.MoreDestination.Playback) }, onNavigate)
                if (lift.folding) PlayerBar(player, artwork, picture, lift, play, coverArea?.translate(-playerOrigin), statusTop)
            }
        }
        }
    }
    }
    // The lyrics' sheets take the player's colours, as its other sheets.
    MaterialTheme(colorScheme = scheme) { LyricsSheets(player, lyricsTools) }
    if (output) PlayerOutputSheet(player) { output = false }
    AnimatedVisibility(settings, enter = slideInHorizontally(tween(if (reduceMotion) 0 else 240)) { it / 4 } + fadeIn(tween(if (reduceMotion) 0 else 180)),
        exit = slideOutHorizontally(tween(if (reduceMotion) 0 else 200)) { it / 4 } + fadeOut(tween(if (reduceMotion) 0 else 140))) {
        PlayerSettingsScreen(player, settingsPage, { settingsPage = it }) { settings = false }
    }
    sharing?.let { kind ->
        val item = player.currentItem
        val links = player.metadataLinks?.takeIf { it.mediaUri == player.currentId?.mediaUri }
        ShareSheet(player, ShareSubject(item?.metadata?.title.orEmpty(), item?.metadata?.artist.orEmpty(), item?.artworkBinding,
            "Song", links?.share, lyrics = true), kind, shareStyle, shareLines, onEditLyrics = { lines ->
            sharing = null
            lyricsSelection = lines
            surface = PlayerSurface.LYRICS
        }) { sharing = null }
    }
    navigation?.let { uri -> MediaNavigationSheet(player.metadataLinks?.takeIf { it.mediaUri == uri }, player,
        mediaUri = uri, onNavigate = { route, title, source -> navigation = null; onNavigate(route, title, source) },
        onDismiss = { navigation = null }) }
}

/** Gives up its height and fades as [fraction] goes to 1. */
private fun Modifier.givingWay(fraction: () -> Float) = graphicsLayer { alpha = 1f - fraction() }.clipToBounds().layout { measurable, constraints ->
    val placeable = measurable.measure(constraints)
    layout(placeable.width, (placeable.height * (1f - fraction())).roundToInt()) { placeable.place(0, 0) }
}

/** The player above its queue: it keeps clear of the open sheet, then fades as it folds into its bar. */
@Composable
private fun Modifier.aboveQueue(lift: QueueLift): Modifier {
    val bottom = WindowInsets.safeDrawing.getBottom(LocalDensity.current)
    return graphicsLayer {
        alpha = (1f - lift.fold() * 2.5f).coerceIn(0f, 1f)
    }.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)).layout { measurable, constraints ->
        // The actions' row, which kept the transport off the screen's end, has given way: a gap keeps it off the sheet.
        val covered = maxOf(bottom.toFloat(), (lift.openPx + 20.dp.toPx()) * lift.squeeze()).roundToInt()
        val placeable = measurable.measure(constraints.offset(vertical = -covered))
        layout(placeable.width, constraints.maxHeight) { placeable.place(0, 0) }
    }
}

/** The player folded over its expanded queue: the cover, or a playing video's picture, which travels here from its
 *  place at [from], the names and Play. A tap brings the player back. */
@Composable
private fun BoxScope.PlayerBar(player: PlayerConnection, artwork: Cover, picture: app.rufin.rufin.shared.playback.PictureSize?,
    lift: QueueLift, play: IconButtonColors, from: androidx.compose.ui.geometry.Rect?, statusTop: Int) {
    val ratio = picture?.let { it.width.toFloat() / it.height.toFloat() }
    // The cover, or the picture in its own shape: one view that moves from the player's cover to the bar.
    val shown: @Composable (Modifier) -> Unit = { modifier -> if (ratio == null) Artwork(artwork, modifier) else VideoPicture(modifier) }
    val playing by remember(player) { derivedStateOf { player.playback?.transport?.desiredPlaying == true } }
    Row(Modifier.align(Alignment.TopCenter).fillMaxWidth().padding(top = with(LocalDensity.current) { statusTop.toDp() }).height(64.dp)
        // The names wait for the cover to pass over their place.
        .graphicsLayer { alpha = ((lift.fold() - .7f) / .3f).coerceIn(0f, 1f) }
        .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null, onClickLabel = translate("Close")) { lift.close() }
        .padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        val slot = Modifier.size(44.dp * (ratio ?: 1f), 44.dp)
        if (from == null) shown(slot.clip(RoundedCornerShape(8.dp))) else Spacer(slot)
        Column(Modifier.weight(1f)) {
            Text(player.currentItem?.metadata?.title.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
            Text(player.currentItem?.metadata?.artist.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        FilledIconButton(player::togglePlayback, Modifier.size(40.dp).focusRing(CircleShape), shape = CircleShape, colors = play) {
            RufinIcon(if (playing) "rufin-media-playback-pause-symbolic" else "rufin-media-playback-start-symbolic",
                translate(if (playing) "Pause" else "Play"), Modifier.size(20.dp), glyph = true)
        }
    }
    if (from != null) {
        val wide = if (ratio == null) minOf(from.width, from.height) else minOf(from.width, from.height * ratio)
        val high = wide / (ratio ?: 1f)
        shown(Modifier.size(with(LocalDensity.current) { wide.toDp() }, with(LocalDensity.current) { high.toDp() }).graphicsLayer {
            val fold = lift.fold()
            val scale = 1f + (44.dp.toPx() / high - 1f) * fold
            val left = from.left + (from.width - wide) / 2f
            val top = from.top + (from.height - high) / 2f
            transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
            scaleX = scale
            scaleY = scale
            translationX = left + (16.dp.toPx() - left) * fold
            translationY = top + (statusTop + 10.dp.toPx() - top) * fold
            shape = RoundedCornerShape(8.dp.toPx() / scale)
            clip = true
        })
    }
}

@Composable
private fun MainPlayerArtwork(player: PlayerConnection, artwork: Cover, picture: app.rufin.rufin.shared.playback.PictureSize?,
    /** The picture travels with the player folding into its bar: its place here stays empty. */
    pictureAway: Boolean,
    /** The lyrics show nowhere else on the screen: a picture carries the sung line. */
    subtitles: Boolean, currentLine: Boolean,
    onCurrentLine: (() -> Unit)?, modifier: Modifier, offset: Float, neighbours: Pair<ByteArray?, ByteArray?>,
    /** A swipe brought this track: its cover stands until its picture shows. */
    swiped: Boolean,
    /** How far from the cover's middle its neighbours' middles stand. */
    onStep: (Float) -> Unit, onArtworkSize: (Int) -> Unit) {
    val reduceMotion = LocalReduceMotion.current
    // The line keeps its place until the new track's lyrics are known, so a track change moves
    // the cover once, not away and back.
    // A picture that carries the sung line leaves none to show under it.
    val showCurrentLine = currentLine && !(picture != null && subtitles && player.settings?.playback?.lyricsOnVideo != false)
    val lyrics = player.currentLyrics
    // Only timed lyrics have a line to show here.
    val known = if (lyrics == null || lyrics.loading) null else lyrics.document?.lines?.any { it.startMillis != null } == true
    var held by remember { mutableStateOf(false) }
    LaunchedEffect(known) { if (known != null) held = known }
    val hasLyrics = showCurrentLine && (known ?: held)
    // The preview's height: its tallest line, with the readings, translation and voices the track's lyrics have.
    var preview by remember { mutableStateOf(0.dp) }
    val density = LocalDensity.current
    BoxWithConstraints(modifier) {
        // The line needs the preview's height and, above it, the gap the title keeps above itself. A square cover on a
        // tall screen already leaves room under itself: only what that room lacks is taken from the cover.
        val room = preview + 12.dp
        val space by animateDpAsState(if (hasLyrics) (room * 2 - (maxHeight - maxWidth)).coerceIn(0.dp, room) else 0.dp,
            tween(if (reduceMotion) 0 else 260), label = "lyricsPreviewSpace")
        val under = ((maxHeight - space - minOf(maxWidth, maxHeight - space)) / 2).coerceAtLeast(0.dp)
        Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                val side = minOf(maxWidth, maxHeight)
                val pixels = with(LocalDensity.current) { side.roundToPx() }
                // A video plays where its cover stands, in its own shape; a tap gives it the screen.
                val shown = rememberCoverSlot(player, picture, artwork, keep = !swiped)
                val slot = shown.slot
                val (held, drawn) = if (slot is CoverSlot.Picture) rememberCoverUntilDrawn(shown.before) else null to {}
                val shape = if (slot is CoverSlot.Picture && held == null) slot.shape else 1f
                val width = if (slot is CoverSlot.Picture) minOf(maxWidth, maxHeight * shape) else side
                // The previous and next covers sit a gap beside the cover or the picture and slide in with the drag.
                val step = with(LocalDensity.current) { ((width + side) / 2 + 24.dp).toPx() }
                SideEffect { onStep(step) }
                if (offset > 0f) neighbours.first?.let { binding ->
                    Artwork(rememberArtwork(binding, player, pixels), Modifier.size(side).graphicsLayer { translationX = offset - step })
                }
                if (offset < 0f) neighbours.second?.let { binding ->
                    Artwork(rememberArtwork(binding, player, pixels), Modifier.size(side).graphicsLayer { translationX = offset + step })
                }
                when (slot) {
                    is CoverSlot.Picture -> {
                        val full = minOf(maxWidth, maxHeight * slot.shape)
                        Box(Modifier.size(width, width / shape).graphicsLayer { translationX = offset }.clip(CoverShape),
                            contentAlignment = Alignment.BottomCenter) {
                            if (!pictureAway) {
                                VideoPicture(Modifier.fillMaxSize().clickable(onClickLabel = translate("Fullscreen")) { player.pictures.fullscreen = true },
                                    held, drawn, androidx.compose.ui.unit.DpSize(full, full / slot.shape))
                                if (subtitles) PictureLyricsLine(player, Modifier.padding(horizontal = 12.dp, vertical = 8.dp), MaterialTheme.typography.titleMedium)
                            }
                        }
                    }
                    is CoverSlot.Art -> PlayerCover(player, slot.cover, Modifier.size(side).graphicsLayer { translationX = offset }
                        .onSizeChanged { onArtworkSize(maxOf(it.width, it.height)) })
                }
            }
            Spacer(Modifier.height(space))
        }
        // From the cover's own edge down: the line stands midway between the cover and the title.
        Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(under + space).clickable(interactionSource = remember { MutableInteractionSource() },
            indication = null, enabled = hasLyrics && onCurrentLine != null) { onCurrentLine?.invoke() }.padding(top = 12.dp),
            contentAlignment = Alignment.CenterStart) {
            if (showCurrentLine) CurrentLyricsPreview(player, Modifier.fillMaxWidth().wrapContentHeight(unbounded = true)
                .onSizeChanged { preview = with(density) { it.height.toDp() } })
        }
    }
}

@Composable
private fun PlayerContext(player: PlayerConnection, modifier: Modifier) {
    val context by remember(player) { derivedStateOf { player.currentContext } }
    val title = context?.first ?: when (context?.second) {
        "manual" -> translate("Queue")
        "mix" -> translate("Mix")
        "radio" -> translate("Radio")
        "auto_dj" -> translate("Auto DJ")
        else -> null
    }
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        title?.let {
            val heading = context?.third?.let { category -> translate("Playing from {}").replace("{}", translate(category)) }
                ?: translate("Playing from")
            Text(heading, style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(it, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

/** The output pill on the left; a video's toggle, Share, Lyrics (or the visualizer), Settings and Queue on the right. Beside
 *  a wide player's pane, which holds the lyrics, the visualizer and the queue, only Share and Settings. */
@Composable
private fun PlayerActions(player: PlayerConnection, onOutput: () -> Unit, onShare: () -> Unit, view: PlayerSurface?,
    onView: (PlayerSurface) -> Unit, onSettings: () -> Unit, onQueue: (() -> Unit)?) {
    val routes = player.service?.outputs?.routes?.collectAsState()?.value.orEmpty()
    val outputName = routes.firstOrNull { it.selected }?.name ?: translate("Audio output")
    // The pill gives way to the buttons when they leave it no room.
    Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, top = 24.dp, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween) {
        Surface(onOutput, Modifier.weight(1f, fill = false).padding(end = 8.dp).height(36.dp).widthIn(max = 220.dp), shape = RoundedCornerShape(18.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Row(Modifier.padding(start = 12.dp, end = 16.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                RufinIcon("rufin-speaker-front-symbolic", translate("Audio output"), Modifier.size(18.dp), glyph = true)
                Text(outputName, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge)
            }
        }
        Row {
            // A track with a video plays it, or its sound alone.
            player.videoToggle?.let { on -> ToolButton("rufin-video-x-generic-symbolic", "Video", selected = on, action = player::toggleVideo) }
            ToolButton("rufin-share-symbolic", "Share", action = onShare)
            when (view) {
                PlayerSurface.LYRICS -> ToolButton("rufin-text-center-symbolic", "Lyrics") { onView(view) }
                PlayerSurface.VISUALIZER -> ToolButton("rufin-sound-symbolic", "Visualizer") { onView(view) }
                null -> Unit
            }
            ToolButton("rufin-mixer-sliders-symbolic", "Settings", action = onSettings)
            onQueue?.let { ToolButton("rufin-queue-symbolic", "Queue", action = it) }
        }
    }
}

/** The player's boxes on the cover's colours: a shade darker than the background, not a lighter grey. */
private val PlayerShade = Color.Black.copy(alpha = .24f)

/** The player's colours: the two ends of its background and the scheme its content takes. */
internal class PlayerPalette(val top: Color, val bottom: Color, val scheme: ColorScheme)

/** With the dynamic background on, the player takes its cover's colours (the band's dark stops),
 *  white content and boxes a shade darker than the background; off, the theme's, its boxes in
 *  the secondary container. Its accent stays the app's: a tint of the cover reads fainter than the white
 *  content, so what is on would look switched off. */
@Composable
internal fun rememberPlayerPalette(player: PlayerConnection, artwork: Cover): PlayerPalette {
    val reduceMotion = LocalReduceMotion.current
    val base = MaterialTheme.colorScheme
    // A cover still being read keeps the last one's colours, so a track change recolours the player once, not
    // to the theme's and then to the cover's.
    val read = artwork.image?.band
    val known = artwork.image != null || artwork.missing
    var held by remember { mutableStateOf(read) }
    LaunchedEffect(read, known) { if (known) held = read }
    val stops = (if (known) read else held)?.takeIf { player.settings?.display?.fullscreenDynamicBackground != false }
    val colourTime = tween<Color>(if (reduceMotion) 0 else 320)
    val top by animateColorAsState(stops?.get(0) ?: base.surface, colourTime, label = "playerTop")
    val middle by animateColorAsState(stops?.get(1) ?: base.surface, colourTime, label = "playerMiddle")
    val bottom by animateColorAsState(stops?.get(2) ?: base.surface, colourTime, label = "playerBottom")
    val scheme = if (stops == null) base.copy(surfaceContainerHigh = base.secondaryContainer)
        // Its menus and sheets take a darker shade of the cover too, so their white text reads; they change
        // colour with the background, not in a step.
        else base.copy(surface = middle, onSurface = app.rufin.rufin.browse.OnBand,
            background = middle, surfaceContainerLowest = bottom, surfaceContainerLow = lerp(middle, Color.Black, .3f),
            surfaceContainer = lerp(middle, Color.Black, .22f),
            onSurfaceVariant = app.rufin.rufin.browse.OnBand.copy(alpha = .72f),
            surfaceContainerHigh = PlayerShade, surfaceContainerHighest = PlayerShade,
            secondaryContainer = PlayerShade, onSecondaryContainer = app.rufin.rufin.browse.OnBand,
            outlineVariant = Color.White.copy(alpha = .28f))
    return PlayerPalette(top, bottom, scheme)
}


@OptIn(ExperimentalAnimationApi::class)
@Composable
private fun PlayerCover(player: PlayerConnection, artwork: Cover, modifier: Modifier) {
    val duration = if (LocalReduceMotion.current) 0 else 240
    val binding = player.currentItem?.artworkBinding?.toList()
    val identity = remember(player.bridge, binding, player.artworkGeneration) {
        binding?.let { player.bridge?.artworkIdentity(it.toByteArray()) }
    }
    val cover = identity to artwork
    updateTransition(cover, label = "playerArtwork").Crossfade(modifier.aspectRatio(1f),
        animationSpec = tween(if (duration == 0) 0 else 220), contentKey = { it.first }) { (_, artwork) ->
        Artwork(artwork, Modifier.fillMaxSize())
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun PlayerMetadata(player: PlayerConnection, modifier: Modifier, onRadio: () -> Unit, onGoTo: (String) -> Unit) {
    val reduceMotion = LocalReduceMotion.current
    val metadata by remember(player) { derivedStateOf {
        player.playback?.let { state ->
            val links = player.metadataLinks?.takeIf { it.mediaUri == state.transport.current?.id?.mediaUri }
            // A station's row names the announced song and leads to no album or artist: its last line names
            // the station, and leads to the Radio page.
            PlayerMetadataText(state.transport.current?.id?.mediaUri.takeUnless { player.live }, player.currentItem?.metadata?.title.orEmpty(), links?.artistText ?: player.currentItem?.metadata?.artist.orEmpty(), links?.albumText ?: player.currentItem?.metadata?.album.orEmpty(), player.live)
        }
    } }
    val current = metadata ?: return
    // The names change in their place; the cover above carries the track change.
    AnimatedContent(current, modifier, transitionSpec = {
        fadeIn(tween(if (reduceMotion) 0 else 180)) togetherWith fadeOut(tween(if (reduceMotion) 0 else 100))
    }, label = "playerMetadata") { displayed ->
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).clickable(interactionSource = remember { MutableInteractionSource() },
                indication = null, enabled = displayed.uri != null) { displayed.uri?.let(onGoTo) },
                horizontalAlignment = Alignment.Start, verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(displayed.title, Modifier.fillMaxWidth().rufinMarquee(), style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold, color = MaterialTheme.colorScheme.onSurface, maxLines = 1, overflow = TextOverflow.Ellipsis)
                val subtitle = listOf(displayed.artist, displayed.album).filter(String::isNotBlank).joinToString(" · ")
                if (displayed.station && displayed.album.isNotBlank()) StationLine(displayed.artist, displayed.album, onRadio)
                else if (subtitle.isNotBlank()) Text(subtitle, Modifier.fillMaxWidth().rufinMarquee(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            val favorite by remember(player) { derivedStateOf {
                val state = player.playback
                state?.transport?.current?.id?.mediaUri != null && player.favorite
            } }
            val motion = rememberFavoriteMotion()
            IconButton({ motion.clicked(favorite); player.favorite() }, Modifier.size(48.dp).focusRing(CircleShape), enabled = !player.live) {
                FavoriteHeart(favorite, motion, translate("Favorite current track"), Modifier.size(24.dp), glyph = true)
            }
        }
    }
}

private data class PlayerMetadataText(val uri: String?, val title: String, val artist: String, val album: String, val station: Boolean)

/** The line under a station's announced song: the artist, then the radio icon and the station, which
 *  together open the Radio page as a track's line opens its album. */
@Composable
private fun StationLine(artist: String, station: String, onRadio: () -> Unit) {
    val style = MaterialTheme.typography.bodyLarge
    val color = MaterialTheme.colorScheme.onSurfaceVariant
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        if (artist.isNotBlank()) Text("$artist · ", Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis,
            style = style, color = color)
        // Beside an artist the station keeps to its share of the line, so a long name leaves the artist in view.
        Row(Modifier.then(if (artist.isNotBlank()) Modifier.widthIn(max = 180.dp) else Modifier).focusRing(RoundedCornerShape(6.dp))
            .clip(RoundedCornerShape(6.dp)).clickable(onClickLabel = translate("Radio"), onClick = onRadio),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            RufinIcon("rufin-radio-station-symbolic", null, Modifier.size(18.dp), color)
            Text(station, maxLines = 1, overflow = TextOverflow.Ellipsis, style = style, color = color)
        }
    }
}

@Composable
private fun PlayerControls(player: PlayerConnection, modifier: Modifier, play: IconButtonColors,
    /** How far the open queue squeezes the player: the format chips give their room to the cover. */
    squeeze: () -> Float) {
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.givingWay(squeeze)) { PlayerSourceInfo(player) }
        // A station has nothing to seek: no seekbar and no times.
        if (!player.live) {
            Spacer(Modifier.height(8.dp))
            Box(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) { PlayerProgress(player) }
        }
        Spacer(Modifier.height(16.dp))
        PlayerTransport(player, play)
    }
}

@Composable
private fun PlayerSourceInfo(player: PlayerConnection) {
    val labels by remember(player) { derivedStateOf { player.sourceLabels } }
    // One line, centered while it fits and scrolling sideways when it doesn't.
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        Row(Modifier.horizontalScroll(rememberScrollState()).widthIn(min = maxWidth).padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)) {
            // Filled like the player's other boxes, so a chip reads as one against any background.
            if (player.live) Surface(shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
                Box(Modifier.padding(horizontal = 10.dp, vertical = 2.dp)) { LiveMark(MaterialTheme.typography.bodySmall) }
            }
            labels.forEach { label ->
                Surface(shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
                    Text(label, Modifier.padding(horizontal = 10.dp, vertical = 2.dp), maxLines = 1, softWrap = false,
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface)
                }
            }
        }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun PlayerProgress(player: PlayerConnection) {
    val current = player.playback ?: return
    var seeking by remember(current.transport.current?.id) { mutableStateOf<Float?>(null) }
    var dragging by remember(current.transport.current?.id) { mutableStateOf(false) }
    var committed by remember(current.transport.current?.id) { mutableStateOf<AndroidPlaybackUpdate?>(null) }
    var position by remember(current.transport.current?.id) { mutableStateOf(current.transport.positionMillis) }
    val playing = (current.transport.state == TransportStatus.PLAYING)
    val interpolate = playing && !LocalReduceMotion.current
    val duration = current.transport.durationMillis.toFloat()
    val translation = LocalTranslationRevision.current
    val positionLabel = remember(translation) { translate("Playback position") }
    LaunchedEffect(player, current.transport.current?.id, interpolate) {
        if (interpolate) while (true) {
            withFrameNanos { }
            position = player.positionNow()
        }
    }
    LaunchedEffect(current.transport.positionMillis, current.transport.state, current.transport.canSeek, current.transport.error) {
        val target = seeking?.toLong()?.toULong() ?: return@LaunchedEffect
        if (!dragging && (!current.transport.canSeek || current.transport.state == TransportStatus.FAILED ||
            (current.transport.positionMillis != committed?.transport?.positionMillis && seekPreviewMatchesPosition(target, current.transport.positionMillis)))) {
            position = current.transport.positionMillis
            seeking = null
            committed = null
        }
    }
    val displayedPosition = seeking?.toLong()?.toULong() ?: if (interpolate) position else current.transport.positionMillis
    val waveform = player.waveform?.takeIf { it.first == current.transport.current?.id }?.second.orEmpty()
    // Core says how tall each bar is, for as many bars as the track's width holds.
    var barCount by remember { mutableIntStateOf(0) }
    val bars = remember(waveform, barCount) { if (waveform.isEmpty()) emptyList() else waveformBars(waveform, barCount.toUInt()) }
    val barStep = with(LocalDensity.current) { 4.dp.toPx() }
    val activeWaveform = MaterialTheme.colorScheme.primary
    val inactiveWaveform = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.35f)
    val thumbWidth = if (waveform.isEmpty()) 14.dp else 2.dp
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val focusManager = androidx.compose.ui.platform.LocalFocusManager.current
    val range = 0f..duration.coerceAtLeast(1f)
    val slider = remember(range) { SliderState(trackRange = range) }
    slider.value = displayedPosition.toFloat().coerceIn(range)
    val seekable = current.transport.canSeek && duration > 0f && !player.held
    Column(Modifier.fillMaxWidth()) {
        if (dragging) seeking?.let { SeekPreview(player, it.toLong().toULong(), it / duration.coerceAtLeast(1f)) }
        Slider(slider,
            onValueChange = { dragging = true; seeking = it }, onValueChangeFinished = {
                committed = current
                dragging = false
                seeking?.let { player.seek(it.toLong().toULong()) }
            }, enabled = seekable,
            thumb = {
                val color = if (seekable) MaterialTheme.colorScheme.primary
                    else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f)
                Canvas(Modifier.width(thumbWidth).height(24.dp)) {
                    if (waveform.isEmpty()) drawCircle(color, radius = 7.dp.toPx(), center = center)
                    else drawLine(color, Offset(center.x, 0f), Offset(center.x, size.height),
                        strokeWidth = 2.dp.toPx(), cap = StrokeCap.Round)
                }
            },
            track = { state ->
                Canvas(Modifier.fillMaxWidth().height(24.dp).onSizeChanged { barCount = (it.width / barStep).toInt().coerceAtLeast(1) }) {
                    val fraction = (state.value / duration.coerceAtLeast(1f)).coerceIn(0f, 1f)
                    if (bars.isEmpty()) {
                        val start = Offset(if (rtl) size.width else 0f, center.y)
                        val end = Offset(if (rtl) 0f else size.width, center.y)
                        drawLine(inactiveWaveform, start, end, strokeWidth = 3.5.dp.toPx(), cap = StrokeCap.Round)
                        if (fraction > 0f) drawLine(activeWaveform, start,
                            Offset(size.width * if (rtl) 1f - fraction else fraction, center.y),
                            strokeWidth = 5.5.dp.toPx(), cap = StrokeCap.Round)
                    } else {
                        val count = bars.size
                        for (i in 0 until count) {
                            val amplitude = bars[i].toFloat()
                            val x = (if (rtl) count - i - 0.5f else i + 0.5f) * size.width / count
                            val height = (amplitude * size.height / 2).coerceAtLeast(1.dp.toPx())
                            drawLine(if (i.toDouble() / count < fraction) activeWaveform else inactiveWaveform,
                                Offset(x, size.height / 2 - height), Offset(x, size.height / 2 + height), strokeWidth = 2.dp.toPx(), cap = StrokeCap.Round)
                        }
                    }
                }
            },
            // Left and right seek; up and down leave the seekbar, so a D-pad reaches what is above and below it.
            modifier = Modifier.fillMaxWidth().height(24.dp).focusRing(RoundedCornerShape(12.dp)).onPreviewKeyEvent { event ->
                val direction = when (event.key) {
                    androidx.compose.ui.input.key.Key.DirectionUp -> androidx.compose.ui.focus.FocusDirection.Up
                    androidx.compose.ui.input.key.Key.DirectionDown -> androidx.compose.ui.focus.FocusDirection.Down
                    else -> return@onPreviewKeyEvent false
                }
                if (event.type == androidx.compose.ui.input.key.KeyEventType.KeyDown) focusManager.moveFocus(direction)
                true
            }.layout { measurable, constraints ->
                // Extend the slider's thumb inset so the track spans the same width as the timestamps.
                val inset = thumbWidth.roundToPx()
                val placeable = measurable.measure(constraints.offset(horizontal = inset))
                layout(placeable.width - inset, placeable.height) { placeable.placeRelative(-inset / 2, 0) }
            }.semantics { contentDescription = positionLabel })
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(clockText(displayedPosition), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(clockText(current.transport.durationMillis), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

private data class PlayerTransportState(val shuffle: Boolean, val repeat: QueueRepeatMode,
    val desiredPlaying: Boolean, val canPrevious: Boolean, val canNext: Boolean)

@Composable
private fun PlayerTransport(player: PlayerConnection, play: IconButtonColors) {
    val transport by remember(player) { derivedStateOf {
        player.playback?.let { PlayerTransportState(it.controls.shuffleEnabled, it.controls.repeatMode, it.transport.desiredPlaying,
            it.transport.current != null && !player.live && !player.held, it.queue.canNext) }
    } }
    val current = transport ?: return
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            PlayerIconButton("rufin-shuffle-symbolic", "Shuffle", player::shuffle,
                Modifier.size(48.dp).semantics { selected = current.shuffle }, selected = current.shuffle,
                iconSize = 24.dp, glyph = true)
        }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            PlayerIconButton("rufin-media-skip-backward-symbolic", "Previous Track", player::previous,
                Modifier.size(48.dp), enabled = current.canPrevious, iconSize = 24.dp, glyph = true)
        }
        Box(Modifier.weight(1.25f), contentAlignment = Alignment.Center) {
            PlayerPlayPause(player, play)
        }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            PlayerNextButton(player, current.canNext, Modifier.size(48.dp), iconSize = 24.dp, glyph = true)
        }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            PlayerIconButton(if (current.repeat == QueueRepeatMode.ONE) "rufin-repeat-one-symbolic" else "rufin-repeat-symbolic",
                when (current.repeat) { QueueRepeatMode.ONE -> "Repeat one"; QueueRepeatMode.ALL -> "Repeat all"; else -> "Repeat off" },
                player::repeat, Modifier.size(48.dp), selected = current.repeat != QueueRepeatMode.OFF,
                iconSize = 24.dp, glyph = true)
        }
    }
}

/** What a D-pad or a keyboard lands on as the player opens: Play, not the first button in reading order. */
internal val LocalPlayerEntryFocus = androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.ui.focus.FocusRequester?> { null }

@Composable
private fun PlayerPlayPause(player: PlayerConnection, play: IconButtonColors) {
    val playing by remember(player) { derivedStateOf { player.playback?.transport?.desiredPlaying == true } }
    // The box is the button's size, so the ring just outside it does not move the layout.
    Box(Modifier.size(64.dp), contentAlignment = Alignment.Center) {
        if (player.refilling) RefillSpinner(72.dp, play.containerColor)
        // Play is an accent circle at the size of the transport, not oversized.
        val entry = LocalPlayerEntryFocus.current
        FilledIconButton(player::togglePlayback, Modifier.size(64.dp).then(if (entry != null) Modifier.focusRequester(entry) else Modifier)
            .focusRing(CircleShape), shape = CircleShape, colors = play) {
            Crossfade(playing, animationSpec = tween(if (LocalReduceMotion.current) 0 else 140), label = "fullPlayerTransport") { active ->
                RufinIcon(if (active) "rufin-media-playback-pause-symbolic" else "rufin-media-playback-start-symbolic",
                    translate(if (active) "Pause" else "Play"), Modifier.size(28.dp), glyph = true)
            }
        }
    }
}

// Matches the desktop refill ring: an unbroken faint track and a round arc, a 2 dp line 2 dp outside the
// button. Its size is 8 dp over the button's and exceeds the box it sits in, so showing it measures and
// moves nothing. It shows once a refill lasts half a second, so the short wait of an ordinary start or
// seek never flashes it.
@Composable
internal fun RefillSpinner(size: Dp, color: Color) {
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { kotlinx.coroutines.delay(500); shown = true }
    if (shown) CircularProgressIndicator(Modifier.requiredSize(size).semantics { contentDescription = translate("Loading...") },
        color, 2.dp, color.copy(alpha = .15f), StrokeCap.Round, gapSize = 0.dp)
}
