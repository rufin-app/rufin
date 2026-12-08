package app.rufin.rufin.ui

import app.rufin.rufin.player.PlayerConnection

import android.graphics.Bitmap
import app.rufin.rufin.diagnostics.AppLog
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import kotlin.math.roundToInt
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import app.rufin.rufin.core.AndroidException
import app.rufin.rufin.core.AndroidArtwork
import app.rufin.rufin.core.decodeArtwork
import java.nio.ByteBuffer
import app.rufin.rufin.core.AndroidPlayer
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import app.rufin.rufin.settings.LocalFitCovers
import app.rufin.rufin.settings.LocalReduceMotion
import java.util.TreeMap

/** `animated` lets the cover play when it is an animated image: a showcase's, a pin's, the player's. */
@Composable
internal fun rememberArtwork(identityBytes: ByteArray?, player: PlayerConnection, pixels: Int, animated: Boolean = false): Cover {
    val binding = remember(identityBytes) { identityBytes?.toList() } ?: return Cover.Missing
    val bridge = player.bridge
    val identity = remember(bridge, binding, player.artworkGeneration) { bridge?.artworkIdentity(binding.toByteArray()) }
        ?: return Cover.Pending
    return key(identity) {
        // A smaller copy already read, such as the grid's for a detail page's cover, shows at once
        // while this size decodes, so the cover never passes through a plain tile or the preview.
        val cached = remember(bridge, pixels) { player.artworkCache.nearest(identity, pixels) }
        val loaded by produceState(cached?.let { Cover(it, false) } ?: Cover.Pending, bridge, pixels, binding) {
            if (cached != null) value = Cover(cached, false)
            if (bridge != null && pixels > 0) {
                try {
                    if (value.image == null) withContext(Dispatchers.Default) {
                        bridge.artworkPreview(binding.toByteArray())?.let(::playerArtwork)
                    }?.let { value = Cover(it, false) }
                    val image = player.artworkCache.load(bridge, identity, binding.toByteArray(), pixels)
                    value = Cover(image ?: value.image, image == null)
                }
                catch (cancelled: CancellationException) { throw cancelled }
                catch (_: Exception) { value = Cover(value.image, true); AppLog.debug("artwork", "Could not load artwork") }
            }
        }
        val plays = if (animated && bridge != null && pixels > 0) remember(bridge, pixels) { CoverAnimation(bridge, binding.toByteArray(), pixels) } else null
        if (plays == null) loaded else loaded.copy(plays = plays)
    }
}

/** Where a cover that may play reads its frames: the original image, at the size it is shown. */
internal class CoverAnimation(val player: AndroidPlayer, val binding: ByteArray, val pixels: Int)

/** The frame an animated cover shows now; none for a still cover, or with motion reduced. Frames are
 *  decoded only while the screen is up, and start over when it comes back. */
@Composable
private fun rememberCoverFrame(plays: CoverAnimation?): ImageBitmap? {
    if (plays == null || LocalReduceMotion.current) return null
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    return produceState<ImageBitmap?>(null, plays, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            try {
                (plays.player.artworkAnimation(plays.binding, plays.pixels.toUInt()) ?: return@repeatOnLifecycle).use { animation ->
                    // Two bitmaps take the frames in turn, so the one on screen is never written to.
                    val buffers = arrayOfNulls<Bitmap>(2)
                    var turn = 0
                    while (true) {
                        val frame = withContext(Dispatchers.Default) { animation.nextFrame() } ?: break
                        val (width, height) = frame.width.toInt() to frame.height.toInt()
                        val bitmap = buffers[turn]?.takeIf { it.width == width && it.height == height }
                            ?: Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { buffers[turn] = it }
                        bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(frame.rgba))
                        value = bitmap.asImageBitmap()
                        turn = 1 - turn
                        delay(frame.milliseconds.toLong())
                    }
                }
            }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Exception) { AppLog.debug("artwork", "Could not play artwork") }
        }
    }.value
}

/** A cover as a tile shows it: its image or preview once read, and whether it has none. Until one of
 *  them is known the tile stays plain, as GTK's pending tile does, so the fallback never precedes a cover. */
internal data class Cover(val image: PlayerArtwork?, val missing: Boolean, val plays: CoverAnimation? = null) {
    /** A decoded image, where none means the item has no cover. */
    constructor(image: PlayerArtwork?) : this(image, image == null)
    companion object {
        val Pending = Cover(null, false)
        val Missing = Cover(null, true)
    }
}

/** A decoded cover, its average colour, and the three stops of the showcase band it heads. */
internal data class PlayerArtwork(val bitmap: Bitmap, val color: Color, val band: List<Color>)

internal class ArtworkCache {
    private data class Key(val identity: String, val pixels: Int)
    private class Load(val mutex: Mutex = Mutex(), var readers: Int = 0)
    private val loads = HashMap<Key, Load>()
    private val sizes = HashMap<String, TreeMap<Int, Key>>()
    private val decoded = object : LruCache<Key, PlayerArtwork>(32 * 1024 * 1024) {
        override fun sizeOf(key: Key, value: PlayerArtwork) = value.bitmap.allocationByteCount
        override fun entryRemoved(evicted: Boolean, key: Key, oldValue: PlayerArtwork, newValue: PlayerArtwork?) {
            if (newValue != null) return
            synchronized(this) {
                sizes[key.identity]?.let { available ->
                    available.remove(key.pixels)
                    if (available.isEmpty()) sizes.remove(key.identity)
                }
            }
        }
    }

    fun peek(identity: String, pixels: Int): PlayerArtwork? = synchronized(decoded) {
        decoded.get(Key(identity, pixels)) ?: sizes[identity]?.ceilingEntry(pixels)?.value?.let(decoded::get)
    }

    /** `peek`'s copy, or else the largest smaller one. */
    fun nearest(identity: String, pixels: Int): PlayerArtwork? = synchronized(decoded) {
        peek(identity, pixels) ?: sizes[identity]?.floorEntry(pixels)?.value?.let(decoded::get)
    }

    suspend fun load(player: AndroidPlayer, identity: String, binding: ByteArray, pixels: Int): PlayerArtwork? {
        val key = Key(identity, pixels)
        peek(identity, pixels)?.let { return it }
        val load = synchronized(loads) { loads.getOrPut(key) { Load() }.also { it.readers++ } }
        try {
            return load.mutex.withLock {
                peek(identity, pixels)?.let { return@withLock it }
                val artwork = withContext(Dispatchers.Default) {
                    player.artwork(binding, pixels.toUInt())?.let(::playerArtwork)
                } ?: return@withLock null
                synchronized(decoded) {
                    sizes.getOrPut(identity) { TreeMap() }[pixels] = key
                    decoded.put(key, artwork)
                    artwork
                }
            }
        } finally {
            synchronized(loads) { if (--load.readers == 0) loads.remove(key) }
        }
    }
}

// Decode with the shared image reader to preserve formats and orientation.
internal suspend fun decodePlayerArtwork(bytes: ByteArray, maxDimension: Int = 2048): PlayerArtwork? = withContext(Dispatchers.Default) {
    try { playerArtwork(decodeArtwork(bytes, maxDimension.toUInt())) } catch (_: AndroidException) { null }
}

internal fun playerArtwork(image: AndroidArtwork): PlayerArtwork {
    val bitmap = Bitmap.createBitmap(image.width.toInt(), image.height.toInt(), Bitmap.Config.ARGB_8888)
    bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(image.rgba))
    val sample = Bitmap.createScaledBitmap(bitmap, 8, 8, true)
    var red = 0L
    var green = 0L
    var blue = 0L
    var count = 0
    for (y in 0 until sample.height) for (x in 0 until sample.width) {
        val pixel = sample.getPixel(x, y)
        if (android.graphics.Color.alpha(pixel) >= 128) {
            red += android.graphics.Color.red(pixel)
            green += android.graphics.Color.green(pixel)
            blue += android.graphics.Color.blue(pixel)
            count++
        }
    }
    if (sample !== bitmap) sample.recycle()
    val color = if (count == 0) Color.Gray else Color(
        (red / count).toInt(), (green / count).toInt(), (blue / count).toInt(),
    )
    return PlayerArtwork(bitmap, color, image.band.map { Color(it.red, it.green, it.blue) })
}

internal val CoverShape = RoundedCornerShape(8.dp)

/** The widest and the tallest a cover's frame gets; a cover past it shows whole inside that frame. */
private const val SHAPE_LIMIT = 2f

/** Shown whole, a cover's frame takes its picture's shape in the middle of the square the cover has: what
 *  follows this (the frame's shadow, its clip, what is drawn over it) takes that shape with it. */
@Composable
internal fun Modifier.hugging(cover: Cover): Modifier {
    val bitmap = cover.image?.bitmap
    if (!LocalFitCovers.current || bitmap == null || bitmap.width == bitmap.height) return this
    val shape = (bitmap.width.toFloat() / bitmap.height).coerceIn(1f / SHAPE_LIMIT, SHAPE_LIMIT)
    return layout { measurable, constraints ->
        if (!constraints.hasBoundedWidth || !constraints.hasBoundedHeight) {
            val placeable = measurable.measure(constraints)
            return@layout layout(placeable.width, placeable.height) { placeable.place(0, 0) }
        }
        val (width, height) = constraints.maxWidth to constraints.maxHeight
        val wide = width > height * shape
        val frameWidth = if (wide) (height * shape).roundToInt() else width
        val frameHeight = if (wide) height else (width / shape).roundToInt()
        val placeable = measurable.measure(Constraints.fixed(frameWidth.coerceAtLeast(1), frameHeight.coerceAtLeast(1)))
        layout(width, height) { placeable.place((width - placeable.width) / 2, (height - placeable.height) / 2) }
    }
}

/** A cover in its frame, [shape]; a mosaic's quarter has none and fills its square. */
@Composable
internal fun Artwork(cover: Cover, modifier: Modifier = Modifier, description: String? = null, shape: Shape? = CoverShape) {
    val artwork = cover.image
    val frame = rememberCoverFrame(cover.plays)
    val opacity = animateFloatAsState(if (artwork == null) 0f else 1f,
        tween(if (LocalReduceMotion.current) 0 else 160), label = "artworkOpacity").value
    val backdrop = artwork?.color ?: MaterialTheme.colorScheme.surfaceContainerHighest
    val framed = if (shape == null) modifier else modifier.hugging(cover).clip(shape)
    Box(framed.background(backdrop), contentAlignment = Alignment.Center) {
        if (artwork == null && cover.missing) FallbackCover(Modifier.fillMaxSize())
        if (artwork != null) {
            Image(frame ?: artwork.bitmap.asImageBitmap(), description, Modifier.fillMaxSize().graphicsLayer { alpha = opacity },
                contentScale = if (LocalFitCovers.current) ContentScale.Fit else ContentScale.Crop)
        }
    }
}
