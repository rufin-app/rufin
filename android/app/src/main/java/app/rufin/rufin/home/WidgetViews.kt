package app.rufin.rufin.home

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffColorFilter
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import android.os.Build
import android.util.LruCache
import android.util.SizeF
import android.view.View
import android.widget.RemoteViews
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.toArgb
import androidx.core.graphics.ColorUtils
import app.rufin.rufin.R
import app.rufin.rufin.core.AndroidPlayer
import app.rufin.rufin.core.AndroidPreferencesState
import app.rufin.rufin.rufinIconResources
import app.rufin.rufin.settings.themeScheme
import app.rufin.rufin.ui.playerArtwork
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlin.math.max
import kotlin.math.roundToInt

/** A widget's colors: its surface, what is written on it, and the accent of its primary control. */
internal data class WidgetColors(val fill: Int, val text: Int, val muted: Int, val accent: Int, val onAccent: Int,
    val transparent: Boolean) {
    /** What fills a control or a picked row on the surface. */
    val control: Int get() = ColorUtils.setAlphaComponent(text, 0x18)
    val line: Int get() = ColorUtils.setAlphaComponent(text, 0x26)

    /** The surface tinted by a cover's color, as the mini player's bar is. */
    fun over(cover: Int?): WidgetColors = if (cover == null) this else copy(fill = ColorUtils.blendARGB(fill, cover, .24f))

    companion object {
        /** The colors the settings choose: the app's theme, or Android's from the wallpaper where it has them. */
        fun of(context: Context, theme: AndroidPreferencesState?, settings: HomeSettings): WidgetColors {
            val dark = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
            if (settings.palette == WidgetPalette.Wallpaper && Build.VERSION.SDK_INT >= 31)
                return of(if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context), settings.transparent)
            // Before the theme is read, the theme's colors as Rufin last read them.
            val kept = if (theme == null) settings.themeColors(dark) else null
            return kept?.copy(transparent = settings.transparent) ?: of(themeScheme(theme, dark, context).first, settings.transparent)
        }

        fun of(scheme: ColorScheme, transparent: Boolean = false) = WidgetColors(scheme.surfaceContainer.toArgb(), scheme.onSurface.toArgb(),
            scheme.onSurfaceVariant.compositeOver(scheme.surfaceContainer).toArgb(), scheme.primary.toArgb(),
            scheme.onPrimary.toArgb(), transparent)
    }
}

/** The covers widgets show, in the app's cover shape, at the pixels each is drawn at. A widget's pictures cross to
 *  the launcher's process whole, so each is read at its own size and kept while it is shown. */
internal class WidgetCovers(private val context: Context, private val player: AndroidPlayer?) {
    private val density = context.resources.displayMetrics.density
    private val shown = LruCache<String, Pair<Bitmap, Int>>(64)
    private val fallbacks = LruCache<String, Bitmap>(16)

    /** The cover `binding` shows, `width` by `height` dp with corners of `radius` dp, and its color; None without one. */
    suspend fun cover(binding: ByteArray?, width: Float, height: Float = width, radius: Float = COVER_RADIUS): Pair<Bitmap, Int>? {
        if (binding == null || player == null) return null
        val (w, h) = (width * density).roundToInt().coerceAtLeast(1) to (height * density).roundToInt().coerceAtLeast(1)
        val key = "${player.artworkIdentity(binding)}:$w:$h:$radius"
        shown.get(key)?.let { return it }
        val read = withContext(Dispatchers.Default) {
            try { player.artwork(binding, max(w, h).toUInt())?.let(::playerArtwork) } catch (_: Exception) { null }
        } ?: return null
        val shaped = shaped(read.bitmap, w, h, radius * density)
        read.bitmap.recycle()
        return (shaped to read.color.toArgb()).also { shown.put(key, it) }
    }

    /** A picture kept as a file, `side` dp square in the cover's shape; `name` tells one from another. */
    suspend fun picture(bytes: ByteArray, name: String, side: Float): Bitmap? {
        val pixels = (side * density).roundToInt().coerceAtLeast(1)
        val key = "picture:$name:${bytes.size}:$pixels"
        shown.get(key)?.let { return it.first }
        val read = withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(bytes, 0, bytes.size) } ?: return null
        val shaped = shaped(read, pixels, pixels, COVER_RADIUS * density)
        read.recycle()
        return shaped.also { shown.put(key, it to 0) }
    }

    /** What stands where a cover is missing: `glyph` at `share` of the frame, on a control's fill. */
    fun fallback(colors: WidgetColors, width: Float, height: Float = width, radius: Float = COVER_RADIUS,
        glyph: String = "rufin-cover-fallback-symbolic", share: Float = .75f): Bitmap {
        val (w, h) = (width * density).roundToInt().coerceAtLeast(1) to (height * density).roundToInt().coerceAtLeast(1)
        val key = "$glyph:$w:$h:$radius:${colors.fill}:${colors.text}:${colors.muted}"
        fallbacks.get(key)?.let { return it }
        val bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        paint.color = ColorUtils.compositeColors(ColorUtils.setAlphaComponent(colors.text, 0x1C), colors.fill)
        canvas.drawRoundRect(RectF(0f, 0f, w.toFloat(), h.toFloat()), radius * density, radius * density, paint)
        val icon = BitmapFactory.decodeResource(context.resources, rufinIconResources.getValue(glyph).drawable)
        val side = (minOf(w, h) * share).roundToInt()
        paint.colorFilter = PorterDuffColorFilter(colors.muted, PorterDuff.Mode.SRC_IN)
        canvas.drawBitmap(icon, null, Rect((w - side) / 2, (h - side) / 2, (w + side) / 2, (h + side) / 2), paint)
        return bitmap.also { fallbacks.put(key, it) }
    }

    private fun shaped(source: Bitmap, width: Int, height: Int, radius: Float): Bitmap {
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val scale = max(width.toFloat() / source.width, height.toFloat() / source.height)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        paint.shader = BitmapShader(source, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
            setLocalMatrix(Matrix().apply {
                setScale(scale, scale)
                postTranslate((width - source.width * scale) / 2f, (height - source.height * scale) / 2f)
            })
        }
        Canvas(bitmap).drawRoundRect(RectF(0f, 0f, width.toFloat(), height.toFloat()), radius, radius, paint)
        return bitmap
    }

    companion object {
        /** The app's cover shape. */
        const val COVER_RADIUS = 8f
    }
}

/** The widget's corners, in dp. */
internal fun widgetRadius(context: Context): Float =
    context.resources.getDimension(R.dimen.widget_radius) / context.resources.displayMetrics.density

/** The views of the widget `id` for each size its launcher shows it at: one for each from Android 12, where the
 *  launcher picks the one that fits, and before it the one for the size it has now. */
internal inline fun sized(context: Context, manager: AppWidgetManager, id: Int, draw: (SizeF) -> RemoteViews): RemoteViews {
    val options = manager.getAppWidgetOptions(id)
    if (Build.VERSION.SDK_INT >= 31) {
        @Suppress("DEPRECATION")
        val sizes = options.getParcelableArrayList<SizeF>(AppWidgetManager.OPTION_APPWIDGET_SIZES)
        if (!sizes.isNullOrEmpty()) return RemoteViews(sizes.distinct().associateWith { draw(it) })
    }
    val portrait = context.resources.configuration.orientation != Configuration.ORIENTATION_LANDSCAPE
    val width = options.getInt(if (portrait) AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH else AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH)
    val height = options.getInt(if (portrait) AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT else AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT)
    return draw(SizeF(if (width > 0) width.toFloat() else 250f, if (height > 0) height.toFloat() else 76f))
}

internal fun views(context: Context, layout: Int) = RemoteViews(context.packageName, layout)

/** A shape or a glyph in `color`, which may be see-through. */
internal fun RemoteViews.tint(view: Int, color: Int) {
    setInt(view, "setColorFilter", color or (0xFF shl 24))
    setInt(view, "setImageAlpha", Color.alpha(color))
}

internal fun RemoteViews.glyph(view: Int, icon: String, color: Int) {
    setImageViewResource(view, rufinIconResources.getValue(icon).drawable)
    tint(view, color)
}

internal fun RemoteViews.text(view: Int, text: CharSequence?, color: Int) {
    setTextViewText(view, text)
    setTextColor(view, color)
    setViewVisibility(view, if (text.isNullOrEmpty()) View.GONE else View.VISIBLE)
}

/** The widget's surface, which the Transparent setting takes away. */
internal fun RemoteViews.surface(colors: WidgetColors) {
    if (colors.transparent) setViewVisibility(R.id.widget_fill, View.GONE) else tint(R.id.widget_fill, colors.fill)
}

/** A button of `layout`: its glyph in `color`, or on the accent when it is the `primary` one. Without a `tap` it is
 *  dimmed and does nothing. */
internal fun button(context: Context, layout: Int, icon: String, label: String, colors: WidgetColors, tap: PendingIntent?,
    primary: Boolean = false, active: Boolean = false): RemoteViews = views(context, layout).apply {
    if (primary) {
        setViewVisibility(R.id.widget_button_fill, View.VISIBLE)
        tint(R.id.widget_button_fill, colors.accent)
    }
    val color = if (primary) colors.onAccent else if (active) colors.accent else colors.text
    glyph(R.id.widget_button_icon, icon, if (tap == null) ColorUtils.setAlphaComponent(color, 0x60) else color)
    setContentDescription(R.id.widget_button, label)
    if (tap != null) setOnClickPendingIntent(R.id.widget_button, tap)
}

/** Whether chips naming `labels` fit side by side with their glyphs in a widget `width` dp wide: each chip as wide
 *  as its name at 13 sp, its 16 dp glyph and 6 dp gap, 6 dp padding and 4 dp margins each side, in a row 8 dp in
 *  from the widget's edges. */
internal fun chipGlyphsFit(context: Context, labels: List<String>, width: Float): Boolean {
    val metrics = context.resources.displayMetrics
    val paint = Paint().apply {
        typeface = android.graphics.Typeface.create(androidx.core.content.res.ResourcesCompat.getFont(context, R.font.adwaita_sans),
            android.graphics.Typeface.BOLD)
        textSize = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP, 13f, metrics)
    }
    val names = labels.sumOf { paint.measureText(it).toDouble() }.toFloat() / metrics.density
    return 2 * 8f + labels.size * (16f + 6f + 2 * 6f + 2 * 4f) + names <= width
}

/** A chip of `layout`: a glyph and a word on a control's fill, in the accent while `active`. */
internal fun chip(context: Context, layout: Int, icon: String, label: CharSequence, colors: WidgetColors, tap: PendingIntent?,
    active: Boolean = false, glyph: Boolean = true): RemoteViews = views(context, layout).apply {
    tint(R.id.widget_chip_fill, colors.control)
    if (glyph) glyph(R.id.widget_chip_icon, icon, colors.accent) else {
        // A name alone, a size smaller: three share a narrow widget's width.
        setViewVisibility(R.id.widget_chip_icon, View.GONE)
        setTextViewTextSize(R.id.widget_chip_text, android.util.TypedValue.COMPLEX_UNIT_SP, 12f)
    }
    text(R.id.widget_chip_text, label, if (active) colors.accent else colors.text)
    if (tap != null) setOnClickPendingIntent(R.id.widget_chip, tap)
}
