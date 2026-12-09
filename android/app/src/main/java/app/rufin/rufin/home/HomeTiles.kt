package app.rufin.rufin.home

import android.graphics.drawable.Icon
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import app.rufin.rufin.R
import app.rufin.rufin.RufinService
import app.rufin.rufin.diagnostics.AppLog
import app.rufin.rufin.rufinIconResources
import app.rufin.rufin.shared.rufin_core.sleepTimerText

/** A Quick Settings tile. It shows the running Rufin's state, read again when [HomeTiles.refresh] says it
 *  changed, and its press is a home screen command. Without Rufin running it is off, and a press starts it;
 *  its words are Android's own resources, which are there before Rufin's catalogs are read. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal abstract class HomeTile : TileService() {
    protected val playback get() = RufinService.running?.playback?.value

    /** Whether the tile is on, its label under its name, and its glyph. */
    protected abstract fun shown(): Triple<Boolean, String, String>
    protected abstract val command: String

    override fun onStartListening() {
        listening += this
        show()
    }

    override fun onStopListening() {
        listening -= this
    }

    /** Shows the state as it is now. */
    fun show() {
        val tile = qsTile ?: return
        val (on, caption, icon) = shown()
        tile.state = if (on) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.icon = Icon.createWithResource(this, rufinIconResources.getValue(icon).drawable)
        if (Build.VERSION.SDK_INT >= 29) tile.subtitle = caption
        if (Build.VERSION.SDK_INT >= 30) tile.stateDescription = caption
        tile.updateTile()
    }

    override fun onClick() {
        // Android may refuse a start from the background; the tile then stays as it is.
        try { HomeIntents.send(this, command) }
        catch (error: IllegalStateException) { AppLog.warn("home", "Could not start Rufin from a tile", error) }
    }
}

/** Plays and pauses, under the name of what plays. */
internal class PlayTile : HomeTile() {
    override val command get() = if (playback?.transport?.desiredPlaying == true) HomeIntents.PAUSE else HomeIntents.PLAY
    override fun shown(): Triple<Boolean, String, String> {
        val playing = playback?.transport?.desiredPlaying == true
        val title = playback?.transport?.current?.row?.track()?.metadata?.title
        return Triple(playing, title ?: getString(R.string.tile_nothing),
            if (playing) "rufin-media-playback-pause-symbolic" else "rufin-media-playback-start-symbolic")
    }
}

/** Starts the sleep timer started last, or turns the running one off; it shows what is left. */
internal class SleepTimerTile : HomeTile() {
    override val command get() = HomeIntents.SLEEP_TIMER
    override fun shown(): Triple<Boolean, String, String> {
        val timer = playback?.controls?.sleepTimer
        return Triple(timer != null, timer?.let(::sleepTimerLeft) ?: getString(R.string.tile_off),
            "rufin-sleep-timer-symbolic")
    }
}

/** Turns Auto DJ on and off. */
internal class AutoDjTile : HomeTile() {
    override val command get() = HomeIntents.AUTO_DJ
    override fun shown(): Triple<Boolean, String, String> {
        val on = playback?.controls?.autoDjEnabled == true
        return Triple(on, getString(if (on) R.string.tile_on else R.string.tile_off), "rufin-auto-dj-symbolic")
    }
}

/** What is left of a running sleep timer, as a tile and a widget say it: its minutes, which hold for a while
 *  where the app's own clock counts seconds, or its tracks. */
internal fun sleepTimerLeft(timer: app.rufin.rufin.shared.playback.SleepTimerView): String = timer.endsAtUnixMillis?.let { ends ->
    val minutes = ((ends - System.currentTimeMillis() + 59_999) / 60_000).coerceAtLeast(1)
    app.rufin.rufin.core.translate("{minutes} min").replace("{minutes}", minutes.toString())
} ?: sleepTimerText(timer, System.currentTimeMillis()).short

/** The tiles the Quick Settings panel shows now. */
private val listening = mutableSetOf<HomeTile>()

internal object HomeTiles {
    /** Has the tiles that show read their state again; one that does not show reads it when the panel opens. */
    fun refresh() = listening.toList().forEach(HomeTile::show)
}
