package app.rufin.rufin.home

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.core.content.ContextCompat
import app.rufin.rufin.RufinActivity
import app.rufin.rufin.RufinService

/** What a tap on the home screen asks of Rufin: a widget's button, a launcher shortcut or a Quick Settings
 *  tile. A command goes to the playback service, which Android starts for it when it is not running; a place
 *  opens the app there. Each is one address, so two taps that ask different things are different intents.
 *
 *  The playback service is open to other apps, as media browsers need it, so a command it takes carries this
 *  install's key: only Rufin's own widgets, tiles and shortcut activity can send one. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal object HomeIntents {
    const val COMMAND = "app.rufin.rufin.home.COMMAND"
    const val OPEN = "app.rufin.rufin.home.OPEN"
    private const val SCHEME = "rufin-home"
    private const val ARGUMENT = "a"
    private const val SHUFFLED = "shuffled"
    private const val TITLE = "t"
    private const val KEY = "k"
    private const val STORED_KEY = "command_key"

    /** This install's key, made once. */
    private fun key(context: Context): String {
        val store = context.applicationContext.getSharedPreferences("appearance", Context.MODE_PRIVATE)
        store.getString(STORED_KEY, null)?.let { return it }
        val made = ByteArray(16).also(java.security.SecureRandom()::nextBytes).joinToString("") { "%02x".format(it) }
        store.edit().putString(STORED_KEY, made).apply()
        return made
    }

    // Commands.
    const val PLAY = "play"
    /** Pauses what plays, and plays on what is paused. */
    const val PLAY_PAUSE = "play-pause"
    const val PAUSE = "pause"
    const val NEXT = "next"
    const val PREVIOUS = "previous"
    const val FAVORITE = "favorite"
    const val SHUFFLE = "shuffle"
    const val AUTO_DJ = "auto-dj"
    const val SLEEP_TIMER = "sleep-timer"
    /** Plays what the argument names, a media id of [app.rufin.rufin.player.MediaLibraryTree]. */
    const val TARGET = "target"
    /** Plays the queue's entry at the argument's place. */
    const val QUEUE = "queue"
    /** Starts Rufin, which then draws its widgets. */
    const val WAKE = "wake"

    // Places.
    const val PLAYER = "player"
    const val SEARCH = "search"
    const val SLEEP_TIMER_SHEET = "sleep-timer"
    const val ROOMS = "rooms"
    /** The page the argument names, a route's media id. */
    const val PAGE = "page"
    /** The Saved page, and the saved list the argument names by its id. */
    const val SAVED = "saved"
    const val SAVED_LIST = "saved-list"
    const val OVERVIEW = "overview"

    private fun address(kind: String, name: String, argument: String?, shuffled: Boolean, title: String? = null): Uri =
        Uri.Builder().scheme(SCHEME).authority(kind).appendPath(name).apply {
            if (argument != null) appendQueryParameter(ARGUMENT, argument)
            if (shuffled) appendQueryParameter(SHUFFLED, "1")
            if (title != null) appendQueryParameter(TITLE, title)
        }.build()

    /** The place an [OPEN] intent names. */
    fun place(address: Uri) = HomePlace(name(address), argument(address), address.getQueryParameter(TITLE).orEmpty())

    /** Whether `address` is a command's: what an intent from outside the app is checked for. */
    fun isCommand(address: Uri?): Boolean = address?.scheme == SCHEME && address.authority == "command"

    /** Whether the command at `address` is one Rufin sent itself. */
    fun trusted(context: Context, address: Uri): Boolean = isCommand(address) && address.getQueryParameter(KEY) == key(context)

    /** A command's address as a shortcut keeps it, without the key: the shortcut activity sends it on. */
    fun commandAddress(command: String, argument: String? = null, shuffled: Boolean = false): Uri = address("command", command, argument, shuffled)

    fun name(address: Uri): String = address.lastPathSegment.orEmpty()
    fun argument(address: Uri): String? = address.getQueryParameter(ARGUMENT)
    fun shuffled(address: Uri): Boolean = address.getQueryParameter(SHUFFLED) != null

    fun command(context: Context, command: String, argument: String? = null, shuffled: Boolean = false): Intent =
        Intent(context, RufinService::class.java).setAction(COMMAND)
            .setData(address("command", command, argument, shuffled).buildUpon().appendQueryParameter(KEY, key(context)).build())

    /** The command as a widget's tap sends it. Android lets a tap on a widget start the service in the foreground. */
    fun pendingCommand(context: Context, command: String, argument: String? = null, shuffled: Boolean = false): PendingIntent {
        val intent = command(context, command, argument, shuffled)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return if (Build.VERSION.SDK_INT >= 26) PendingIntent.getForegroundService(context, 0, intent, flags)
            else PendingIntent.getService(context, 0, intent, flags)
    }

    /** Sends the command now, from something the user sees: an activity, a tile's press. */
    fun send(context: Context, command: String, argument: String? = null, shuffled: Boolean = false) {
        ContextCompat.startForegroundService(context, command(context, command, argument, shuffled))
    }

    /** Opens the app at `place`; a page opens under `title` until it has read its own. */
    fun open(context: Context, place: String, argument: String? = null, title: String? = null): Intent =
        Intent(context, RufinActivity::class.java).setAction(OPEN).setData(address("open", place, argument, false, title))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    fun pendingOpen(context: Context, place: String, argument: String? = null, title: String? = null): PendingIntent =
        PendingIntent.getActivity(context, 0, open(context, place, argument, title), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
}

/** Where a tap on the home screen opens the app. */
internal class HomePlace(val name: String, val argument: String?, val title: String)
