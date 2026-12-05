package app.rufin.rufin.player

import android.app.Activity
import android.app.PictureInPictureParams
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.media.AudioManager
import android.os.Build
import android.os.SystemClock
import android.util.Rational
import android.view.Surface
import android.view.TextureView
import android.view.ViewGroup
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.graphics.toAndroidRect
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.roundToIntRect
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.rufin.rufin.NativeHost
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.settings.SettingsSwitch
import app.rufin.rufin.shared.playback.MediaTrack
import app.rufin.rufin.shared.playback.PictureSize
import app.rufin.rufin.shared.playback.TransportStatus
import app.rufin.rufin.ui.Cover
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.RufinSheet
import app.rufin.rufin.ui.clockText
import java.lang.ref.WeakReference
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** Where a video's picture plays. With several on screen the last of these plays it. */
internal enum class PicturePlace { MINI, PLAYER, FULLSCREEN }

/**
 * The surface a video's picture draws into, for as long as the process lives. One view shows
 * it at a time: a view that comes while another shows it takes it over once that one is gone.
 * A view takes the surface as its own becomes available, before it has drawn its own: its
 * layer shows only the first surface it drew.
 */
private object PictureSurface {
    private var texture: SurfaceTexture? = null
    private var surface: Surface? = null
    /** The view that shows the surface, and the view that waits for it. Neither is kept alive from here. */
    private var holder = WeakReference<TextureView>(null)
    private var next = WeakReference<TextureView>(null)
    private val again = Runnable { NativeHost.redrawPicture() }
    /**
     * The frame the view that shows the surface has now. A view that comes to take the surface
     * over shows it until it has drawn a frame of its own, so the picture does not blink.
     */
    fun frame(): ImageBitmap? = holder.get()?.takeIf { it.isAvailable }?.bitmap?.asImageBitmap()
    /** A view shows the picture now: one that comes takes it over, and starts from no cover. */
    val shown get() = holder.get()?.isAvailable == true

    /**
     * A paused picture draws no frame of its own. The surface takes a view's size with the view's
     * next frame and hands it on with the buffer after that, so the picture is drawn until it has it.
     */
    private fun redraw(view: TextureView) {
        view.removeCallbacks(again)
        NativeHost.redrawPicture()
        for (later in 1..3) view.postDelayed(again, later * 100L)
    }

    private fun take(view: TextureView) {
        val kept = texture
        if (kept == null) view.surfaceTexture?.let { texture = it; surface = Surface(it).also(NativeHost::setPictureSurface) }
        else if (view.surfaceTexture !== kept) view.setSurfaceTexture(kept)
        holder = WeakReference(view)
        redraw(view)
    }

    /** Gives a view that waited a new layer, by taking it out of its parent and putting it back: it takes the surface as that layer's own becomes available. */
    private fun renew(view: TextureView) {
        val parent = view.parent as? ViewGroup ?: return
        val at = parent.indexOfChild(view)
        parent.removeView(view)
        parent.addView(view, at)
    }

    /** [drawn] hears of the first frame the view draws once the surface is its own. */
    fun show(view: TextureView, drawn: () -> Unit) {
        view.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(offered: SurfaceTexture, width: Int, height: Int) {
                if (holder.get() == null) take(view) else next = WeakReference(view)
            }
            override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) {
                if (holder.get() === view) redraw(view)
            }
            override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                if (next.get() === view) next.clear()
                // A view that never showed the surface lets its own go.
                if (holder.get() !== view) return true
                holder.clear()
                val waiting = next.get()
                next.clear()
                // Not from inside this view's own leaving.
                waiting?.post { if (holder.get() == null) renew(waiting) }
                // The picture's surface outlives the view.
                return false
            }
            override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {
                if (holder.get() === view) drawn()
            }
        }
    }
}

/** Whether leaving the app during a video keeps its picture in a window, and what changes that. */
internal class PictureInPictureSetting(val on: Boolean, val change: (Boolean) -> Unit)
internal val LocalPictureInPictureSetting = staticCompositionLocalOf { PictureInPictureSetting(true) {} }

/** The setting's row, as the Playback page and the player's settings show it. */
@Composable
internal fun PictureInPictureSwitch() {
    val setting = LocalPictureInPictureSetting.current
    SettingsSwitch(translate("Picture-in-picture"), setting.on,
        summary = translate("Leaving the app during a video keeps its picture in a small window"), change = setting.change)
}

/** What leaving the app does with the video that plays: its shape, for a picture-in-picture window. */
internal object PictureInPicture {
    /** A picture plays on screen: leaving the app moves it into a window of its own. */
    var playing = false
    /** The activity is the picture-in-picture window: it shows the picture alone. */
    var shown by mutableStateOf(false)
    /** Where the picture is in the app's window, which its move into its own window starts from. */
    var bounds by mutableStateOf<Rect?>(null)
}

/** The places that show the picture of what plays, and the view over the whole screen. */
internal class VideoPictures {
    // Each view that shows pictures, by its place: one that takes another's place over enters
    // before the other has left.
    private var places by mutableStateOf(emptyList<PicturePlace>())
    /** The picture has the whole screen. */
    var fullscreen by mutableStateOf(false)
    /** The player is over the mini player, which then plays no picture. */
    var covered by mutableStateOf(false)
    /** The place that plays the picture. */
    val place by derivedStateOf { places.maxOrNull() }

    fun enter(place: PicturePlace) { places = places + place }
    fun leave(place: PicturePlace) { places = places - place }
}

/**
 * Tells the player whether the app shows itself, on screen or as its picture-in-picture window:
 * a video's picture is decoded while it does. Which view draws the picture, and whether one
 * does at the moment, changes nothing of that: a list that scrolls restarts no stream.
 */
@Composable
internal fun PictureShownState(player: PlayerConnection) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, player.bridge) {
        val bridge = player.bridge ?: return@DisposableEffect onDispose {}
        // A picture-in-picture window is started and not resumed.
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_START) bridge.setPictureShown(true)
            else if (event == Lifecycle.Event.ON_STOP) bridge.setPictureShown(false)
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
}

/**
 * The size of the picture this place plays now; null while another place plays it and until it
 * has a size.
 */
@Composable
internal fun rememberPicture(player: PlayerConnection, place: PicturePlace, visible: Boolean = true): PictureSize? {
    val pictures = player.pictures
    DisposableEffect(pictures, place, visible) {
        if (!visible) return@DisposableEffect onDispose {}
        pictures.enter(place)
        onDispose { pictures.leave(place) }
    }
    return player.picture.takeIf { pictures.place == place }
}

/** What stands where a track's cover stands: its video's picture in a shape, or a cover. */
internal sealed interface CoverSlot {
    data class Picture(val shape: Float) : CoverSlot
    data class Art(val cover: Cover) : CoverSlot
}

/** A cover slot's content, and the cover it showed last: a picture that comes stands on it until it has drawn. */
internal class CoverShown(val slot: CoverSlot, val before: Cover?)

/**
 * What a cover slot shows of what plays. A video that starts keeps what the slot showed
 * before, the cover or the picture of the track before it, until its own picture arrives: its
 * cover is not shown in between. A video that plays, is paused or failed without a picture
 * shows its cover, as a track does.
 */
@Composable
internal fun rememberCoverSlot(player: PlayerConnection, picture: PictureSize?, cover: Cover): CoverShown {
    val id = player.currentId
    val state = player.playback?.transport?.state
    // What the slot showed once this track or the one before it had settled, and for which.
    var settled by remember { mutableStateOf<Pair<Any?, CoverSlot>?>(null) }
    var before by remember { mutableStateOf<Cover?>(null) }
    // A video that follows another without a stop plays before its picture is known.
    val changed = remember(id) { SystemClock.elapsedRealtime() }
    var late by remember(id) { mutableStateOf(false) }
    LaunchedEffect(id) { delay(START_GRACE); late = true }
    val starting = picture == null && player.videoToggle == true && settled?.first != id && settled != null &&
        (state == TransportStatus.RESOLVING || state == TransportStatus.BUFFERING ||
            state == TransportStatus.PLAYING && !late && SystemClock.elapsedRealtime() - changed < START_GRACE)
    val slot = when {
        picture != null -> CoverSlot.Picture(picture.width.toFloat() / picture.height.toFloat())
        starting -> settled?.second ?: CoverSlot.Art(cover)
        else -> CoverSlot.Art(cover)
    }
    SideEffect {
        if (!starting) settled = id to slot
        if (slot is CoverSlot.Art) before = slot.cover
    }
    return CoverShown(slot, before)
}

/** How long a video that plays on from the one before may take to show its picture before its cover shows. */
private const val START_GRACE = 1_500L

/** Tells the activity which picture plays on screen, so leaving the app keeps it in a window. */
@Composable
internal fun PictureInPictureState(player: PlayerConnection) {
    val wanted = LocalPictureInPictureSetting.current.on
    val playing = player.picture.takeIf { wanted && player.pictures.place != null && player.playback?.transport?.desiredPlaying == true }
    val activity = LocalContext.current.activity()
    val bounds = PictureInPicture.bounds
    // The window closes once what plays has no picture to show, and playback goes on behind the app as when it
    // is left without one. Between two videos the next one's picture is only awaited.
    val state = player.playback?.transport?.state
    val ended = PictureInPicture.shown && (player.videoToggle != true || state == null || state == TransportStatus.STOPPED)
    LaunchedEffect(ended, activity) {
        if (!ended || activity == null) return@LaunchedEffect
        delay(500)
        activity.moveTaskToBack(true)
    }
    DisposableEffect(playing, bounds) {
        PictureInPicture.playing = playing != null
        if (activity != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            activity.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) {
            val window = PictureInPictureParams.Builder().setSourceRectHint(bounds)
            // The system takes shapes between 2.39:1 and 1:2.39.
            playing?.let {
                val shape = (it.width.toFloat() / it.height.toFloat()).coerceIn(1f / 2.39f, 2.39f)
                window.setAspectRatio(Rational((shape * 1000).toInt(), 1000))
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) window.setAutoEnterEnabled(playing != null)
            activity.setPictureInPictureParams(window.build())
        }
        onDispose { PictureInPicture.playing = false }
    }
}

/** The picture of what plays. Its caller gives it the picture's shape. */
@Composable
internal fun VideoPicture(modifier: Modifier = Modifier,
    /** The cover that stood here before the picture: it stays, over the picture, until the picture's first frame is drawn. */
    before: Cover? = null, onDrawn: () -> Unit = {},
    /** The picture's size once it shows, where the box is the cover's until then: the picture is drawn at it from the start. */
    full: DpSize? = null) {
    var drawn by remember { mutableStateOf(false) }
    // The frame of the view the picture comes from.
    var still by remember { mutableStateOf<ImageBitmap?>(null) }
    Box(modifier.onGloballyPositioned { PictureInPicture.bounds = it.boundsInWindow().roundToIntRect().toAndroidRect() }) {
        AndroidView({ context ->
            still = PictureSurface.frame()
            TextureView(context).also { PictureSurface.show(it) { drawn = true; still = null; onDrawn() } }
        },
            if (full == null) Modifier.fillMaxSize() else Modifier.wrapContentSize(unbounded = true).requiredSize(full))
        // Until the picture draws: the frame it comes from, or the cover before it.
        if (!drawn) still?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.FillBounds) }
            ?: before?.let { Artwork(it, Modifier.fillMaxSize(), shape = null) }
    }
}

/**
 * The cover a new picture's box keeps, in the cover's own shape, until the picture has drawn
 * its first frame, and what hears of that frame. A picture that draws none is not waited for.
 */
@Composable
internal fun rememberCoverUntilDrawn(before: Cover?): Pair<Cover?, () -> Unit> {
    // A picture taken over from another view is no new picture: its frame comes with it.
    var drawn by remember { mutableStateOf(PictureSurface.shown) }
    LaunchedEffect(Unit) { delay(1_000); drawn = true }
    return before.takeIf { !drawn } to { drawn = true }
}

private tailrec fun Context.activity(): Activity? = this as? Activity ?: (this as? ContextWrapper)?.baseContext?.activity()

/** How long the title and controls stay once the screen is left alone. */
private const val CONTROLS_REST = 3000L

/**
 * A video's picture over the whole screen: the title, the position and the transport show on a
 * tap and leave after a rest. A double tap at a side seeks ten seconds, a drag up or down at the
 * left sets the screen's brightness and at the right the volume, and a pinch fills the screen.
 */
@Composable
internal fun VideoFullscreen(player: PlayerConnection) {
    val pictures = player.pictures
    val picture = rememberPicture(player, PicturePlace.FULLSCREEN)
    val alone = PictureInPicture.shown
    val leave = { pictures.fullscreen = false }
    // The view leaves once what plays has no video: a video that follows another has none for a moment.
    LaunchedEffect(player.currentId, player.videoToggle) { if (player.videoToggle != true) { delay(500); leave() } }
    BackHandler(onBack = leave)
    val activity = LocalContext.current.activity()
    // The picture's shape, kept while the next video's picture is awaited: the screen turns and
    // the picture changes shape only once the new one is known.
    val held = remember { floatArrayOf(0f) }
    if (picture != null) held[0] = picture.width.toFloat() / picture.height.toFloat()
    // A picture-in-picture window keeps the last frame until it closes.
    val shape = held[0].takeIf { it > 0f && (picture != null || player.videoToggle == true || alone) }
    val wide = shape?.let { it >= 1f }
    // The phone turns to the picture, and back when the view leaves; the bars leave the screen to it.
    DisposableEffect(activity, alone) {
        if (activity == null || alone) return@DisposableEffect onDispose {}
        val turned = activity.requestedOrientation
        onDispose { activity.requestedOrientation = turned }
    }
    LaunchedEffect(activity, wide, alone) {
        if (activity != null && wide != null && !alone) activity.requestedOrientation =
            if (wide) ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
    }
    DisposableEffect(activity, alone) {
        val window = activity?.window?.takeIf { !alone } ?: return@DisposableEffect onDispose {}
        val bars = WindowCompat.getInsetsController(window, window.decorView)
        val behavior = bars.systemBarsBehavior
        val brightness = window.attributes.screenBrightness
        bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        bars.hide(WindowInsetsCompat.Type.systemBars())
        onDispose {
            bars.show(WindowInsetsCompat.Type.systemBars())
            bars.systemBarsBehavior = behavior
            window.attributes = window.attributes.also { it.screenBrightness = brightness }
        }
    }
    var controls by remember { mutableStateOf(true) }
    var touched by remember { mutableIntStateOf(0) }
    var choosing by remember { mutableStateOf(false) }
    // What a drag set, shown while it is set: "Volume 60%".
    var level by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(controls, touched, choosing) { if (controls && !choosing) { delay(CONTROLS_REST); controls = false } }
    LaunchedEffect(level) { if (level != null) { delay(900); level = null } }
    val audio = remember(activity) { activity?.getSystemService(Context.AUDIO_SERVICE) as? AudioManager }
    val duration = player.playback?.transport?.durationMillis ?: 0UL
    fun seekBy(millis: Long) {
        val target = (player.positionNow().toLong() + millis).coerceIn(0L, duration.toLong())
        player.seek(target.toULong())
    }
    Box(Modifier.fillMaxSize().background(Color.Black).clipToBounds()
        .pointerInput(alone) {
            if (alone) return@pointerInput
            detectTapGestures(onTap = { controls = !controls; touched++ }, onDoubleTap = { at ->
                when {
                    // A room's host keeps the position.
                    at.x < size.width / 3f -> if (!player.held) { seekBy(-10_000); level = "−10 s" }
                    at.x > size.width * 2f / 3f -> if (!player.held) { seekBy(10_000); level = "+10 s" }
                    else -> player.togglePlayback()
                }
            })
        }
        .pointerInput(alone, audio) {
            if (alone) return@pointerInput
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false)
                val left = down.position.x < size.width / 2f
                val window = activity?.window
                val loudest = audio?.getStreamMaxVolume(AudioManager.STREAM_MUSIC) ?: 0
                var volume = (audio?.getStreamVolume(AudioManager.STREAM_MUSIC) ?: 0).toFloat()
                var brightness = window?.attributes?.screenBrightness?.takeIf { it >= 0f } ?: .5f
                var dragged = 0f
                var sideways = 0f
                while (true) {
                    val event = awaitPointerEvent()
                    if (event.changes.none { it.pressed }) break
                    // Two fingers are no drag.
                    if (event.changes.size > 1) continue
                    val change = event.changes.first()
                    val moved = change.positionChange()
                    dragged += moved.y
                    sideways += moved.x
                    // A drag up or down, not the start of a swipe or a tap that slipped.
                    if (abs(dragged) < viewConfiguration.touchSlop || abs(sideways) > abs(dragged)) continue
                    change.consume()
                    val step = -moved.y / size.height
                    if (left && window != null) {
                        brightness = (brightness + step).coerceIn(.01f, 1f)
                        window.attributes = window.attributes.also { it.screenBrightness = brightness }
                        level = translate("Brightness {}").replace("{}", "${(brightness * 100).toInt()}%")
                    } else if (!left && audio != null && loudest > 0) {
                        volume = (volume + step * loudest).coerceIn(0f, loudest.toFloat())
                        audio.setStreamVolume(AudioManager.STREAM_MUSIC, volume.toInt(), 0)
                        level = translate("Volume {}").replace("{}", "${(volume / loudest * 100).toInt()}%")
                    }
                }
            }
        }, contentAlignment = Alignment.Center) {
        if (shape != null) BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            val ratio = shape
            val width = minOf(maxWidth, maxHeight * ratio)
            VideoPicture(Modifier.size(width, width / ratio))
        }
        val fade = if (LocalReduceMotion.current) 0 else 200
        // The sung line stands above the controls, and lower once they have left.
        val under by animateDpAsState(if (controls) 132.dp else 28.dp,
            androidx.compose.animation.core.tween(fade, delayMillis = if (controls) 0 else fade), label = "pictureLyricsLine")
        if (!alone) PictureLyricsLine(player, Modifier.align(Alignment.BottomCenter).navigationBarsPadding()
            .padding(start = 32.dp, end = 32.dp, bottom = under), MaterialTheme.typography.titleLarge)
        level?.let {
            Surface(shape = RoundedCornerShape(18.dp), color = Color.Black.copy(alpha = .6f), contentColor = Color.White) {
                Text(it, Modifier.padding(horizontal = 16.dp, vertical = 8.dp), style = MaterialTheme.typography.titleMedium)
            }
        }
        AnimatedVisibility(controls && !alone, Modifier.fillMaxSize(), enter = fadeIn(androidx.compose.animation.core.tween(fade)),
            exit = fadeOut(androidx.compose.animation.core.tween(fade))) {
            CompositionLocalProvider(LocalContentColor provides Color.White) {
                Box(Modifier.fillMaxSize()) {
                    Column(Modifier.align(Alignment.TopStart).fillMaxWidth()
                        .background(Brush.verticalGradient(listOf(Color.Black.copy(alpha = .6f), Color.Transparent)))
                        .statusBarsPadding().padding(start = 24.dp, end = 24.dp, top = 14.dp, bottom = 36.dp)) {
                        Text(player.currentItem?.metadata?.title.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                        Text(player.currentItem?.metadata?.artist.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodySmall, color = Color.White.copy(alpha = .75f))
                    }
                    Column(Modifier.align(Alignment.BottomStart).fillMaxWidth()
                        .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = .72f))))
                        .navigationBarsPadding().padding(start = 16.dp, end = 16.dp, top = 36.dp, bottom = 8.dp)) {
                        VideoPosition(player) { touched++ }
                        Box(Modifier.fillMaxWidth()) {
                            val playing = player.playback?.transport?.desiredPlaying == true
                            Row(Modifier.align(Alignment.Center), verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                PlayerIconButton("rufin-media-skip-backward-symbolic", "Previous Track", { touched++; player.previous() },
                                    Modifier.size(48.dp), enabled = !player.held, iconSize = 24.dp, glyph = true)
                                PlayerIconButton(if (playing) "rufin-media-playback-pause-symbolic" else "rufin-media-playback-start-symbolic",
                                    if (playing) "Pause" else "Play", { touched++; player.togglePlayback() }, Modifier.size(56.dp), iconSize = 30.dp, glyph = true)
                                PlayerNextButton(player, true, Modifier.size(48.dp), iconSize = 24.dp, glyph = true) { touched++; player.next() }
                            }
                            Row(Modifier.align(Alignment.CenterEnd), verticalAlignment = Alignment.CenterVertically) {
                                PlayerIconButton("rufin-media-view-subtitles-symbolic", "Subtitles and audio", { touched++; choosing = true },
                                    Modifier.size(44.dp), iconSize = 22.dp, glyph = true)
                                PlayerIconButton("rufin-view-restore-symbolic", "Leave fullscreen", leave, Modifier.size(44.dp),
                                    iconSize = 22.dp, glyph = true)
                            }
                        }
                    }
                }
            }
        }
    }
    if (choosing && !alone) VideoTracksSheet(player) { choosing = false }
}

/**
 * Subtitles and audio: the playing video's subtitles are off, the track's lyrics or one of the
 * file's subtitle tracks, and a file with several audio tracks plays one of them.
 */
@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun VideoTracksSheet(player: PlayerConnection, onDismiss: () -> Unit) {
    val tracks = player.tracks
    val lyrics = player.settings?.playback?.lyricsOnVideo != false
    fun named(index: Int, track: MediaTrack) =
        track.title ?: track.language ?: translate("Track {number}").replace("{number}", (index + 1).toString())
    // Off or the track's own lyrics, with no subtitle track of the file.
    fun lyricsShown(shown: Boolean) {
        player.editPreferences { setLyricsOnVideo(shown) }
        player.bridge?.setSubtitleTrack(null)
    }
    @Composable
    fun Choice(label: String, chosen: Boolean, choose: () -> Unit) {
        ListItem(leadingContent = { RadioButton(chosen, null) }, colors = ListItemDefaults.colors(containerColor = Color.Transparent),
            modifier = Modifier.selectable(chosen, role = Role.RadioButton) { choose(); onDismiss() }) { Text(label) }
    }
    RufinSheet(onDismissRequest = onDismiss) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
            Text(translate("Subtitles"), Modifier.padding(horizontal = 24.dp, vertical = 8.dp), style = MaterialTheme.typography.titleMedium)
            Choice(translate("Off"), tracks?.subtitlePlaying == null && !lyrics) { lyricsShown(false) }
            Choice(translate("Lyrics"), tracks?.subtitlePlaying == null && lyrics) { lyricsShown(true) }
            tracks?.subtitles?.forEachIndexed { index, track ->
                Choice(named(index, track), tracks.subtitlePlaying == track.id) { player.bridge?.setSubtitleTrack(track.id) }
            }
            if ((tracks?.audio?.size ?: 0) > 1) {
                Text(translate("Audio"), Modifier.padding(start = 24.dp, end = 24.dp, top = 16.dp, bottom = 8.dp),
                    style = MaterialTheme.typography.titleMedium)
                tracks?.audio?.forEachIndexed { index, track ->
                    Choice(named(index, track), tracks.audioPlaying == track.id) { player.bridge?.setAudioTrack(track.id) }
                }
            }
        }
    }
}

/** The position in the video and its length, either side of the line that seeks. */
@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun VideoPosition(player: PlayerConnection, onTouch: () -> Unit) {
    val transport = player.playback?.transport ?: return
    var seeking by remember(transport.current?.id) { mutableStateOf<Float?>(null) }
    var position by remember(transport.current?.id) { mutableStateOf(transport.positionMillis) }
    val playing = transport.state == TransportStatus.PLAYING
    LaunchedEffect(player, transport.current?.id, playing, transport.positionMillis) {
        position = transport.positionMillis
        if (playing) while (true) { withFrameNanos { }; position = player.positionNow() }
    }
    val duration = transport.durationMillis.toFloat().coerceAtLeast(1f)
    val shown = seeking ?: position.toFloat().coerceIn(0f, duration)
    val label = translate("Playback position")
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(clockText(shown.toLong().toULong()), style = MaterialTheme.typography.labelMedium)
        val range = 0f..duration
        val slider = remember(range) { SliderState(trackRange = range) }
        slider.value = shown
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            seeking?.let { SeekPreview(player, it.toLong().toULong(), it / duration) }
            Slider(slider, onValueChange = { seeking = it; onTouch() }, onValueChangeFinished = {
                seeking?.let { player.seek(it.toLong().toULong()); position = it.toLong().toULong() }
                seeking = null
            }, modifier = Modifier.semantics { contentDescription = label }, enabled = transport.canSeek && !player.held,
                colors = SliderDefaults.colors(thumbColor = Color.White, activeTrackColor = Color.White,
                    inactiveTrackColor = Color.White.copy(alpha = .3f)))
            // The file's chapters, each marked where it starts.
            val chapters = player.tracks?.chapters.orEmpty()
            if (chapters.isNotEmpty()) Canvas(Modifier.fillMaxWidth().height(12.dp)) {
                val rtl = layoutDirection == LayoutDirection.Rtl
                chapters.forEach { chapter ->
                    val along = (chapter.startMillis.toFloat() / duration).takeIf { it > 0f && it < 1f } ?: return@forEach
                    val x = size.width * if (rtl) 1f - along else along
                    drawLine(Color.Black.copy(alpha = .7f), Offset(x, 0f), Offset(x, size.height), strokeWidth = 2.dp.toPx())
                }
            }
        }
        Text(clockText(transport.durationMillis), style = MaterialTheme.typography.labelMedium)
    }
}

/**
 * The small picture of the playing video at the place a seek bar's drag is on, [fraction] of
 * the way along the bar and above it, with that place's time. Nothing for what has no such
 * pictures.
 */
@Composable
internal fun SeekPreview(player: PlayerConnection, millis: ULong, fraction: Float) {
    val file = player.bridge?.videoPreview(millis) ?: return
    // The chapter the place is in is named with its time.
    val chapter = player.tracks?.chapters?.lastOrNull { it.startMillis <= millis }?.title
    // The picture before stays until the next one is read.
    var picture by remember { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(file) {
        withContext(Dispatchers.IO) { BitmapFactory.decodeFile(file) }?.let { picture = it.asImageBitmap() }
    }
    val shown = picture ?: return
    val gap = with(androidx.compose.ui.platform.LocalDensity.current) { 12.dp.roundToPx() }
    Popup(remember(fraction, gap) {
        object : PopupPositionProvider {
            override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
                val along = if (layoutDirection == LayoutDirection.Rtl) 1f - fraction else fraction
                val x = (anchorBounds.left + anchorBounds.width * along - popupContentSize.width / 2f).roundToInt()
                return IntOffset(x.coerceIn(0, (windowSize.width - popupContentSize.width).coerceAtLeast(0)),
                    anchorBounds.top - popupContentSize.height - gap)
            }
        }
    }) {
        Box(Modifier.width(168.dp).aspectRatio(shown.width.toFloat() / shown.height.toFloat()).clip(RoundedCornerShape(10.dp))
            .background(Color.Black), contentAlignment = Alignment.BottomCenter) {
            Image(shown, null, Modifier.fillMaxSize())
            Text(listOfNotNull(clockText(millis), chapter).joinToString(" · "), Modifier.padding(bottom = 4.dp).background(Color.Black.copy(alpha = .6f), RoundedCornerShape(6.dp))
                .padding(horizontal = 6.dp, vertical = 1.dp), color = Color.White, style = MaterialTheme.typography.labelMedium,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}
