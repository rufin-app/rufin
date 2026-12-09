package app.rufin.rufin.home

import android.app.PendingIntent
import android.content.Context
import android.util.SizeF
import android.view.View
import android.widget.RemoteViews
import androidx.core.graphics.ColorUtils
import app.rufin.rufin.R
import app.rufin.rufin.core.AndroidPlayer
import app.rufin.rufin.core.translate
import app.rufin.rufin.player.MediaLibraryTree
import app.rufin.rufin.shared.rufin_core.Route

/** What plays, as the Now Playing widget shows it. */
internal class Now(val title: String, val subtitle: String, val info: String, val binding: ByteArray?, val playing: Boolean,
    val favorite: Boolean, val shuffle: Boolean,
    /** A radio station: nothing to skip, shuffle or favorite. */
    val live: Boolean,
    val autoDj: Boolean,
    /** The sleep timer's time or tracks left, while one runs. */
    val sleep: String?,
    val room: Boolean)

/** A queue entry from the current one on. */
internal class QueueLine(val position: ULong, val title: String, val subtitle: String, val end: String, val binding: ByteArray?,
    val current: Boolean)

/** An item of a Shelf: what it plays, and the place it opens. */
internal class Tile(val title: String, val binding: ByteArray?, val playId: String?, val place: String, val argument: String?,
    /** A saved list's own picture, as its file holds it. */
    val picture: ByteArray? = null)

/** A Quick mix entry: its name and glyph, and its place among them, which its tap plays. */
internal class Mix(val entry: UInt, val title: String, val icon: String)

/** The listening overview's tops for a period. */
internal class Listening(val period: String, val artist: Tile?, val tracks: List<QueueLine>, val trackIds: List<String>)

/** The three lines a Lyrics widget shows, the middle one being sung; None of them without lyrics. */
internal class LyricLines(val before: String, val now: String, val after: String)

/** Draws the widgets: each a view tree of the app's own shapes, glyphs and covers, laid out for the size the
 *  launcher gives it. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class WidgetPainter(private val context: Context, player: AndroidPlayer?,
    /** Draws the widgets at rest, before Rufin runs, with `wake` what their tap asks: each as it shows while Rufin
     *  runs, with bars for its words. Its own command, Play for the player, is the one button that works. */
    private val wake: String? = null) {
    private val covers = WidgetCovers(context, player)
    private val radius = widgetRadius(context)

    /** The views of `layout` with nothing in the `holders` a draw fills: the launcher applies a widget's new views
     *  over the ones it shows, so what the last draw added would stay beside what this one adds. */
    private fun fresh(layout: Int, vararg holders: Int): RemoteViews = views(context, layout).apply { holders.forEach(::removeAllViews) }

    private fun command(name: String, argument: String? = null, shuffled: Boolean = false): PendingIntent? =
        if (wake != null && name != wake) null else HomeIntents.pendingCommand(context, name, argument, shuffled)
    private fun open(place: String, argument: String? = null, title: String? = null): PendingIntent? =
        if (wake != null) null else HomeIntents.pendingOpen(context, place, argument, title)

    /** `text` as the widget shows it: at rest, a bar about as long in its place. */
    private fun words(text: CharSequence?, color: Int): CharSequence? = if (wake == null || text.isNullOrEmpty()) text
        else android.text.SpannableString("\u2003".repeat(text.length.coerceIn(2, 16))).apply {
            // Em spaces at 60 % run about as long as the words, and the line is as tall as they are.
            setSpan(android.text.style.RelativeSizeSpan(.6f), 0, length, android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            setSpan(android.text.style.BackgroundColorSpan(ColorUtils.setAlphaComponent(color, 0x30)), 0, length,
                android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }

    private fun RemoteViews.write(view: Int, value: CharSequence?, color: Int) = text(view, words(value, color), color)

    /** A widget at rest, drawn by `draw`: a tap anywhere starts Rufin. */
    private inline fun resting(draw: () -> RemoteViews): RemoteViews =
        draw().apply { setOnClickPendingIntent(R.id.widget_root, HomeIntents.pendingCommand(context, wake!!, null, false)) }

    // What a resting widget stands for: the lengths of the words its bars take the place of.
    private val placeholder = Now("x".repeat(16), "x".repeat(10), "x".repeat(26), null, playing = false, favorite = false,
        shuffle = false, live = false, autoDj = false, sleep = null, room = false)
    private fun placeholderLines(count: Int) = List(count) { index ->
        QueueLine(index.toULong(), "x".repeat(10 + index * 5 % 8), "x".repeat(7 + index * 3 % 5), "x".repeat(4), null, current = false)
    }

    suspend fun restingNowPlaying(colors: WidgetColors, size: SizeF) = resting {
        nowPlaying(placeholder, colors, false, size) { placeholderLines(it) }
    }

    suspend fun restingLyrics(colors: WidgetColors, size: SizeF) = resting {
        lyrics(placeholder, LyricLines("x".repeat(18), "x".repeat(24), "x".repeat(15)), colors, false, size) { placeholderLines(it) }
    }

    suspend fun restingShelf(shelf: Shelf, colors: WidgetColors, size: SizeF) = resting {
        shelf(shelf, List(8) { Tile("x".repeat(8 + it * 3 % 5), null, null, "", null) }, colors, size, null)
    }

    fun restingQuickMix(colors: WidgetColors, size: SizeF) = resting {
        quickMix(List(6) { Mix(it.toUInt(), "x".repeat(10 + it * 3 % 5), "rufin-dice-symbolic") }, colors, size)
    }

    suspend fun restingListening(colors: WidgetColors, size: SizeF) = resting {
        listening(Listening("x".repeat(6), Tile("x".repeat(12), null, null, "", null), placeholderLines(5), List(5) { "" }), colors, size)
    }

    private suspend fun cover(tile: Tile, colors: WidgetColors, side: Float, glyph: String, share: Float) =
        tile.picture?.let { covers.picture(it, tile.argument.orEmpty(), side) } ?: cover(tile.binding, colors, side, glyph = glyph, share = share)

    private suspend fun cover(binding: ByteArray?, colors: WidgetColors, width: Float, height: Float = width,
        corner: Float = WidgetCovers.COVER_RADIUS, glyph: String = "rufin-cover-fallback-symbolic", share: Float = .75f) =
        covers.cover(binding, width, height, corner)?.first ?: covers.fallback(colors, width, height, corner, glyph, share)

    /** The transport: Play alone where there is no room, the skips beside it in a bar, and Favorite and Shuffle
     *  around them where the media notification has them too. With nothing playing, Shuffle all. */
    private fun transport(now: Now?, colors: WidgetColors, layout: Int, skips: Boolean, modes: Boolean): List<RemoteViews> {
        if (now == null) return listOf(button(context, layout, "rufin-shuffle-symbolic", translate("Shuffle all"), colors,
            command(HomeIntents.TARGET, MediaLibraryTree.playId(Route.Tracks), shuffled = true), primary = true))
        val track = !now.live
        val play = if (now.playing) button(context, layout, "rufin-media-playback-pause-symbolic", translate("Pause"), colors,
            command(HomeIntents.PAUSE), primary = true)
            // At rest, Rufin's catalogs are not read: the label is Android's own resource.
            else button(context, layout, "rufin-media-playback-start-symbolic",
                if (wake != null) context.getString(R.string.widget_play) else translate("Play"), colors, command(HomeIntents.PLAY), primary = true)
        if (!skips) return listOf(play)
        val previous = button(context, layout, "rufin-media-skip-backward-symbolic", translate("Previous Track"), colors,
            command(HomeIntents.PREVIOUS).takeIf { track })
        val next = button(context, layout, "rufin-media-skip-forward-symbolic", translate("Next Track"), colors,
            command(HomeIntents.NEXT).takeIf { track })
        if (!modes) return listOf(previous, play, next)
        return listOf(
            button(context, layout, if (now.favorite) "rufin-heart-filled-symbolic" else "rufin-heart-outline-symbolic",
                translate("Favorite current track"), colors, command(HomeIntents.FAVORITE).takeIf { track }, active = now.favorite),
            previous, play, next,
            button(context, layout, "rufin-shuffle-symbolic", translate("Shuffle"), colors, command(HomeIntents.SHUFFLE).takeIf { track },
                active = now.shuffle))
    }

    /** The buttons of a row that spans its widget, spread evenly from one edge to the other. */
    private fun RemoteViews.spread(buttons: List<RemoteViews>) = buttons.forEachIndexed { index, button ->
        if (index > 0) addView(R.id.widget_buttons, views(context, R.layout.widget_spacer))
        addView(R.id.widget_buttons, button)
    }

    /** The rows of a list that share its height, `lines` of them: where it has fewer, empty ones keep theirs. */
    private fun RemoteViews.rows(lines: Int, rows: List<RemoteViews>) {
        rows.take(lines).forEach { addView(R.id.widget_rows, it) }
        repeat(lines - rows.size) { addView(R.id.widget_rows, views(context, R.layout.widget_row).apply { setViewVisibility(R.id.widget_row, View.INVISIBLE) }) }
    }

    private fun RemoteViews.texts(now: Now?, colors: WidgetColors, info: Boolean) {
        write(R.id.widget_title, now?.title ?: translate("Nothing playing"), colors.text)
        write(R.id.widget_subtitle, if (now == null) translate("Shuffle all") else now.subtitle, colors.muted)
        if (info) write(R.id.widget_info, now?.info, colors.muted)
    }

    /** The Now Playing widget at `size`: a bar in one launcher row, the cover whole where it is narrow, the cover
     *  beside the transport in two rows, and the queue under them where it is taller. */
    suspend fun nowPlaying(now: Now?, base: WidgetColors, tint: Boolean, size: SizeF, queue: suspend (Int) -> List<QueueLine>): RemoteViews {
        val (width, height) = size.width to size.height
        val shown = if (tint) covers.cover(now?.binding, 8f)?.second else null
        val colors = base.over(shown)
        val player = open(HomeIntents.PLAYER)
        return when {
            height < 110f -> fresh(R.layout.widget_bar, R.id.widget_buttons).apply {
                surface(colors)
                setImageViewBitmap(R.id.widget_cover, cover(now?.binding, colors, 56f))
                texts(now, colors, false)
                if (width < 150f) setViewVisibility(R.id.widget_texts, View.GONE)
                transport(now, colors, R.layout.widget_button_fixed, skips = width >= 250f, modes = false).forEach { addView(R.id.widget_buttons, it) }
                setOnClickPendingIntent(R.id.widget_root, player)
            }
            width < 250f -> fresh(R.layout.widget_square, R.id.widget_buttons).apply {
                val picture = covers.cover(now?.binding, width, height, radius)?.first
                setViewVisibility(R.id.widget_fill, View.GONE)
                setImageViewBitmap(R.id.widget_cover, picture ?: cover(null, colors, width, height, radius))
                // The words are white on the picture's shaded foot, a cover's and the fallback's alike.
                texts(now, colors.copy(text = 0xFFFFFFFF.toInt(), muted = 0xD9FFFFFF.toInt()), false)
                transport(now, colors, R.layout.widget_button_fixed, skips = false, modes = false).forEach { addView(R.id.widget_buttons, it) }
                setOnClickPendingIntent(R.id.widget_root, player)
            }
            height < 250f -> fresh(R.layout.widget_player, R.id.widget_buttons).apply {
                surface(colors)
                val side = (height - 24f).coerceAtMost(160f)
                setImageViewBitmap(R.id.widget_cover, cover(now?.binding, colors, side))
                texts(now, colors, true)
                // Favorite and Shuffle join the transport where the five have room between them.
                spread(transport(now, colors, R.layout.widget_button_fixed, skips = true, modes = width - side - 36f >= 5 * 44f - 20f + 4 * 4f))
                setOnClickPendingIntent(R.id.widget_root, player)
            }
            else -> fresh(R.layout.widget_tall, R.id.widget_buttons, R.id.widget_modes, R.id.widget_rows).apply {
                surface(colors)
                setImageViewBitmap(R.id.widget_cover, cover(now?.binding, colors, 72f))
                texts(now, colors, true)
                spread(transport(now, colors, R.layout.widget_button_fixed, skips = true, modes = width >= 250f))
                // The queue sheet's modes, by their names alone where three with their glyphs would cut them short.
                val autoDj = translate("Auto DJ")
                val sleep = now?.sleep ?: translate("Sleep timer")
                val room = translate("Room")
                val glyphs = chipGlyphsFit(context, listOf(autoDj, sleep, room), width)
                addView(R.id.widget_modes, chip(context, R.layout.widget_chip, "rufin-auto-dj-symbolic", words(autoDj, colors.text)!!, colors,
                    command(HomeIntents.AUTO_DJ), active = now?.autoDj == true, glyph = glyphs))
                addView(R.id.widget_modes, chip(context, R.layout.widget_chip, "rufin-sleep-timer-symbolic",
                    words(sleep, colors.text)!!, colors, open(HomeIntents.SLEEP_TIMER_SHEET), active = now?.sleep != null, glyph = glyphs))
                addView(R.id.widget_modes, chip(context, R.layout.widget_chip, "rufin-people-symbolic", words(room, colors.text)!!, colors,
                    open(HomeIntents.ROOMS), active = now?.room == true, glyph = glyphs))
                tint(R.id.widget_divider, colors.line)
                // Under the cover, the transport and the modes, each 12 dp from the last, and the divider.
                val lines = ((height - 201f) / 44f).toInt().coerceIn(0, 12)
                rows(lines, (if (lines > 0) queue(lines) else emptyList()).map { line ->
                    row(line, colors, command(HomeIntents.QUEUE, line.position.toString()))
                })
                setOnClickPendingIntent(R.id.widget_root, player)
            }
        }
    }

    private suspend fun row(line: QueueLine, colors: WidgetColors, tap: PendingIntent?, rank: Int? = null): RemoteViews =
        views(context, R.layout.widget_row).apply {
            if (line.current) {
                setViewVisibility(R.id.widget_row_fill, View.VISIBLE)
                tint(R.id.widget_row_fill, colors.control)
            }
            if (rank != null) write(R.id.widget_row_rank, rank.toString(), colors.muted)
            setImageViewBitmap(R.id.widget_row_cover, cover(line.binding, colors, 32f))
            write(R.id.widget_row_title, line.title, colors.text)
            write(R.id.widget_row_subtitle, line.subtitle, colors.muted)
            write(R.id.widget_row_end, line.end, colors.muted)
            if (tap != null) setOnClickPendingIntent(R.id.widget_row, tap)
        }

    private fun RemoteViews.head(icon: String, title: String, colors: WidgetColors, tap: PendingIntent?) {
        glyph(R.id.widget_head_icon, icon, colors.text)
        write(R.id.widget_head_title, title, colors.text)
        glyph(R.id.widget_head_more, "rufin-go-next-symbolic", colors.muted)
        setOnClickPendingIntent(R.id.widget_head, tap)
    }

    /** A line under a head that has nothing to list. */
    private fun RemoteViews.nothing(colors: WidgetColors) = addView(R.id.widget_rows, views(context, R.layout.widget_row).apply {
        setViewVisibility(R.id.widget_row_cover, View.GONE)
        write(R.id.widget_row_subtitle, translate("Nothing here yet"), colors.muted)
    })

    private fun tap(tile: Tile, shelf: Shelf): PendingIntent? = when {
        shelf.tap == ShelfTap.Open || tile.playId == null -> open(tile.place, tile.argument, tile.title)
        else -> command(HomeIntents.TARGET, tile.playId, shuffled = shelf.tap == ShelfTap.Shuffle)
    }

    /** A Shelf: its list's name over lines of covers, as many as fit; in one launcher row, its glyph and covers alone. */
    suspend fun shelf(shelf: Shelf, tiles: List<Tile>, colors: WidgetColors, size: SizeF, page: PendingIntent?): RemoteViews {
        val (width, height) = size.width to size.height
        val fallback = if (shelf.content == ShelfContent.Radio) "rufin-radio-station-symbolic" else "rufin-cover-fallback-symbolic"
        val share = if (shelf.content == ShelfContent.Radio) .5f else .75f
        if (height < 110f) return fresh(R.layout.widget_shelf_bar, R.id.widget_tiles).apply {
            surface(colors)
            tint(R.id.widget_head_fill, colors.control)
            glyph(R.id.widget_head_icon, shelf.content.icon, colors.accent)
            setContentDescription(R.id.widget_head, shelf.content.title)
            setOnClickPendingIntent(R.id.widget_head, page)
            val side = (height - 20f).coerceAtLeast(24f)
            tiles.take(((width - 64f) / (side + 8f)).toInt().coerceAtLeast(0)).forEach { tile ->
                addView(R.id.widget_tiles, views(context, R.layout.widget_cover).apply {
                    setImageViewBitmap(R.id.widget_tile_cover, cover(tile, colors, side, fallback, share))
                    setContentDescription(R.id.widget_tile_cover, tile.title)
                    setOnClickPendingIntent(R.id.widget_tile_cover, tap(tile, shelf))
                })
            }
        }
        return fresh(R.layout.widget_shelf, R.id.widget_rows).apply {
            surface(colors)
            head(shelf.content.icon, shelf.content.title, colors, page)
            if (tiles.isEmpty()) { nothing(colors); return@apply }
            val columns = if (width >= 250f) 4 else 2
            val side = (width - 16f) / columns - 8f
            val lines = ((height - 44f) / (side + 28f)).toInt().coerceAtLeast(1)
            tiles.take(columns * lines).chunked(columns).forEach { line ->
                addView(R.id.widget_rows, views(context, R.layout.widget_line).apply {
                    line.forEach { tile ->
                        addView(R.id.widget_line, views(context, R.layout.widget_tile).apply {
                            setImageViewBitmap(R.id.widget_tile_cover, cover(tile, colors, side, fallback, share))
                            write(R.id.widget_tile_title, tile.title, colors.text)
                            setOnClickPendingIntent(R.id.widget_tile, tap(tile, shelf))
                        })
                    }
                    // A short line keeps its tiles the width of a full one's.
                    repeat(columns - line.size) { addView(R.id.widget_line, views(context, R.layout.widget_tile)) }
                })
            }
        }
    }

    /** Quick mix: Home's entries as its chips, each playing its mix. */
    fun quickMix(entries: List<Mix>, colors: WidgetColors, size: SizeF): RemoteViews = fresh(R.layout.widget_shelf, R.id.widget_rows).apply {
        val (width, height) = size.width to size.height
        surface(colors)
        if (height < 110f) setViewVisibility(R.id.widget_head, View.GONE)
        else head("rufin-dice-symbolic", translate("Quick Mix"), colors, open(HomeIntents.PAGE, app.rufin.rufin.core.routeMediaId(Route.Home)))
        if (entries.isEmpty()) { nothing(colors); return@apply }
        val columns = if (width >= 250f) 2 else 1
        val lines = (if (height < 110f) 1 else ((height - 44f) / 48f).toInt()).coerceAtLeast(1)
        entries.take(columns * lines).chunked(columns).forEach { line ->
            addView(R.id.widget_rows, views(context, R.layout.widget_line).apply {
                line.forEach { entry ->
                    addView(R.id.widget_line, chip(context, R.layout.widget_mix_chip, entry.icon, words(translate(entry.title), colors.text)!!, colors,
                        command(HomeIntents.TARGET, MediaLibraryTree.quickMixId(entry.entry))))
                }
                repeat(columns - line.size) { addView(R.id.widget_line, views(context, R.layout.widget_mix_chip).apply {
                    setViewVisibility(R.id.widget_chip, View.INVISIBLE)
                }) }
            })
        }
    }

    /** The line being sung between its neighbours, under what plays; too low for lines, and with nothing playing,
     *  the player at `size`. */
    suspend fun lyrics(now: Now?, lines: LyricLines?, base: WidgetColors, tint: Boolean, size: SizeF,
        queue: suspend (Int) -> List<QueueLine>): RemoteViews {
        if (now == null || lines == null || size.height < 150f) return nowPlaying(now, base, tint, size, queue)
        return lyrics(now, lines, base, tint)
    }

    private suspend fun lyrics(now: Now, lines: LyricLines, base: WidgetColors, tint: Boolean): RemoteViews = fresh(R.layout.widget_lyrics, R.id.widget_buttons).apply {
        val colors = base.over(if (tint) covers.cover(now.binding, 8f)?.second else null)
        surface(colors)
        setImageViewBitmap(R.id.widget_cover, cover(now.binding, colors, 32f))
        write(R.id.widget_title, listOf(now.title, now.subtitle).filter(String::isNotEmpty).joinToString(" · "), colors.text)
        transport(now, colors, R.layout.widget_button_fixed, skips = false, modes = false).forEach { addView(R.id.widget_buttons, it) }
        write(R.id.widget_line_before, lines.before, colors.muted)
        write(R.id.widget_line_now, lines.now, colors.text)
        write(R.id.widget_line_after, lines.after, colors.muted)
        setOnClickPendingIntent(R.id.widget_root, open(HomeIntents.PLAYER))
    }

    /** The listening overview's first artist of the period and, where there is room, its first tracks. */
    suspend fun listening(report: Listening, colors: WidgetColors, size: SizeF): RemoteViews = fresh(R.layout.widget_listening, R.id.widget_rows).apply {
        val (width, height) = size.width to size.height
        surface(colors)
        val overview = open(HomeIntents.OVERVIEW)
        glyph(R.id.widget_head_icon, "rufin-activity-overview-symbolic", colors.text)
        write(R.id.widget_head_title, translate("Your {period}").replace("{period}", report.period), colors.text)
        val artist = report.artist
        if (artist == null) {
            setViewVisibility(R.id.widget_cover, View.GONE)
            write(R.id.widget_subtitle, translate("No listening activity in this period"), colors.muted)
            setTextViewText(R.id.widget_title, "")
        } else {
            setImageViewBitmap(R.id.widget_cover, cover(artist.binding, colors, 64f))
            write(R.id.widget_subtitle, translate("Top artist"), colors.muted)
            write(R.id.widget_title, artist.title, colors.text)
        }
        if (width >= 250f && report.tracks.isNotEmpty()) {
            setViewVisibility(R.id.widget_side, View.VISIBLE)
            glyph(R.id.widget_side_icon, "rufin-trophy-symbolic", colors.text)
            write(R.id.widget_side_title, translate("Top tracks"), colors.text)
            val lines = ((height - 48f) / 44f).toInt().coerceAtLeast(1)
            rows(lines, report.tracks.take(lines).mapIndexed { index, line ->
                row(line, colors, command(HomeIntents.TARGET, report.trackIds[index]), rank = index + 1)
            })
        }
        setOnClickPendingIntent(R.id.widget_root, overview)
    }
}
