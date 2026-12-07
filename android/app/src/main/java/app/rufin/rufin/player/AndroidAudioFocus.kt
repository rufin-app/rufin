package app.rufin.rufin.player

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.annotation.RequiresApi

internal class AndroidAudioFocus(
    context: Context,
    private val isPlayingLocally: () -> Boolean,
    private val pause: () -> Unit,
    private val duck: (Boolean) -> Unit,
    private val resume: () -> Unit,
    /** Rufin holds its output for bit-perfect playback, which Android can't lower: ducking pauses instead. */
    private val holdsOutput: () -> Boolean,
) : AutoCloseable {
    private val manager = context.getSystemService(AudioManager::class.java)
    var hasFocus = false
        private set
    var resumeOnGain = false
        private set
    private var hasRequest = false
    private val listener = AudioManager.OnAudioFocusChangeListener { change ->
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> {
                duck(false)
                hasFocus = true
                val shouldResume = resumeOnGain
                resumeOnGain = false
                if (shouldResume) resume()
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> pauseUntilGain()
            // Android 8 and later lower the track themselves and do not ask, unless it is held.
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> if (holdsOutput()) pauseUntilGain() else duck(true)
            AudioManager.AUDIOFOCUS_LOSS -> {
                abandon()
                if (isPlayingLocally()) pause()
            }
        }
    }
    private var request: AudioFocusRequest? = null

    private fun pauseUntilGain() {
        hasFocus = false
        resumeOnGain = resumeOnGain || isPlayingLocally()
        if (isPlayingLocally()) pause()
    }

    @RequiresApi(26)
    private fun request() = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .build())
        .setWillPauseWhenDucked(holdsOutput())
        .setOnAudioFocusChangeListener(listener, Handler(Looper.getMainLooper()))
        .build()
        .also { request = it }

    /** Asks again while Rufin has focus, as it holds its output or gives it back. */
    fun refresh() {
        if (hasFocus && Build.VERSION.SDK_INT >= 26) manager.requestAudioFocus(request())
    }

    @Suppress("DEPRECATION")
    fun acquire(): Boolean {
        resumeOnGain = false
        if (hasFocus) return true
        hasFocus = (if (Build.VERSION.SDK_INT >= 26) {
            manager.requestAudioFocus(request())
        } else {
            manager.requestAudioFocus(listener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN)
        }) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
        hasRequest = hasFocus
        return hasFocus
    }

    @Suppress("DEPRECATION")
    fun abandon() {
        duck(false)
        hasFocus = false
        resumeOnGain = false
        if (!hasRequest) return
        hasRequest = false
        if (Build.VERSION.SDK_INT >= 26) manager.abandonAudioFocusRequest(request!!)
        else manager.abandonAudioFocus(listener)
    }

    override fun close() = abandon()
}
