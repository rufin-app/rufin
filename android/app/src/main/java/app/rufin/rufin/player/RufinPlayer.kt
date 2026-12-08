package app.rufin.rufin.player

import app.rufin.rufin.RufinService

import android.os.Looper
import android.os.SystemClock
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.DeviceInfo
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.common.util.UnstableApi
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import kotlin.math.roundToInt
import app.rufin.rufin.shared.playback.*
import app.rufin.rufin.core.AndroidPlaybackUpdate
import app.rufin.rufin.shared.library.TrackView
import app.rufin.rufin.shared.library.QueueRepeatMode
import app.rufin.rufin.shared.rufin_core.PreparedQueuePage

/** Maps shared playback state and commands to Android media controls. */
@UnstableApi
internal class RufinPlayer(private val service: RufinService) : SimpleBasePlayer(Looper.getMainLooper()) {
    private var playback: AndroidPlaybackUpdate? = null
    private var item: TrackView? = null
    private var artworkBinding: List<Byte>? = null
    /** The queue from the current track on, which the browsers' queue lists: its first place and its other
     *  tracks' items, the current one's built anew from the playing track. */
    private var queueOffset = 0UL
    private var queueItems = emptyList<MediaItem>()
    private var positionObservedAt = SystemClock.elapsedRealtime()
    private val positionSupplier = PositionSupplier { positionNow().toLong() }
    private var commandError: PlaybackException? = null
    private var playbackError: PlaybackException? = null
    private var metadata = MediaMetadata.EMPTY

    fun update(value: AndroidPlaybackUpdate?) {
        val previous = playback
        val transport = value?.transport
        val before = previous?.transport
        if (transport?.positionObservedAtMillis != before?.positionObservedAtMillis ||
            transport?.positionMillis != before?.positionMillis ||
            (transport?.state == TransportStatus.PLAYING) != (before?.state == TransportStatus.PLAYING) ||
            transport?.playbackRate != before?.playbackRate || transport?.current?.id != before?.current?.id ||
            value?.controls?.playbackOutput != previous?.controls?.playbackOutput) {
            positionObservedAt = SystemClock.elapsedRealtime()
        }
        val row = value?.transport?.current?.row
        val previousRow = previous?.transport?.current?.row
        val rowChanged = if (row == null) previousRow != null else previousRow == null ||
            row !== previousRow && !row.sameRow(previousRow)
        val nextItem = if (rowChanged) row?.track() else item
        val nextBinding = if (rowChanged) nextItem?.artworkBinding?.toList() else artworkBinding
        if (nextBinding != artworkBinding || nextItem?.metadata?.title != item?.metadata?.title || nextItem?.metadata?.artist != item?.metadata?.artist || nextItem?.metadata?.album != item?.metadata?.album) {
            metadata = metadata(nextItem)
        }
        if (value?.transport?.error != previous?.transport?.error) {
            playbackError = value?.transport?.error?.let { PlaybackException(it, null, PlaybackException.ERROR_CODE_UNSPECIFIED) }
        }
        item = nextItem
        artworkBinding = nextBinding
        playback = value
        invalidateState()
    }

    fun positionNow(): ULong {
        val current = playback ?: return 0UL
        // A local handoff reports zero before the new audio reaches the output.
        val elapsed = if ((current.transport.state == TransportStatus.PLAYING) &&
            (current.controls.playbackOutput !is PlaybackOutput.Local || current.transport.positionObservedAtMillis == 0UL || current.transport.positionMillis != 0UL))
            (SystemClock.elapsedRealtime() - positionObservedAt).coerceAtLeast(0) else 0L
        val position = (current.transport.positionMillis.toDouble() + elapsed * current.transport.playbackRate).toULong()
        return if (current.transport.durationMillis > 0UL) position.coerceAtMost(current.transport.durationMillis) else position
    }

    private fun metadata(track: TrackView?) = MediaMetadata.Builder().setTitle(track?.metadata?.title)
        .setArtist(track?.metadata?.artist).setAlbumTitle(track?.metadata?.album)
        .setArtworkUri(track?.artworkBinding?.let(service::artworkUri)).build()

    fun updateQueue(page: PreparedQueuePage) {
        queueOffset = page.windowOffset
        queueItems = page.rows.mapIndexed { index, row ->
            MediaItem.Builder().setMediaId("$QUEUE${page.windowOffset + index.toULong()}").setMediaMetadata(metadata(row.track())).build()
        }
        invalidateState()
    }

    /** The current track's index among the queue's items; None while they do not hold it. */
    private fun currentQueueIndex(): Int? = playback?.queue?.currentIndex
        ?.takeIf { it >= queueOffset && it < queueOffset + queueItems.size.toULong() }?.let { (it - queueOffset).toInt() }

    fun clearCommandError() {
        if (commandError == null) return
        commandError = null
        invalidateState()
    }

    fun failed(error: Exception) {
        commandError = PlaybackException(error.message, error, PlaybackException.ERROR_CODE_UNSPECIFIED)
        invalidateState()
    }

    override fun getState(): State {
        val current = playback
        val stream = current?.transport?.current?.stream
        // A USB output Rufin holds plays nothing through Android, so Android's volume doesn't reach it: Rufin's does.
        val remote = current?.controls?.playbackOutput is PlaybackOutput.Remote || stream?.heldFormat != null
        val commands = Player.Commands.Builder().add(Player.COMMAND_RELEASE)
        if (current != null) {
            commands.addAll(
                Player.COMMAND_PLAY_PAUSE,
                Player.COMMAND_STOP,
                Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
                Player.COMMAND_GET_TIMELINE,
                Player.COMMAND_GET_METADATA,
                Player.COMMAND_GET_AUDIO_ATTRIBUTES,
                Player.COMMAND_GET_VOLUME,
                Player.COMMAND_SET_VOLUME,
                Player.COMMAND_SET_REPEAT_MODE,
                Player.COMMAND_SET_SHUFFLE_MODE,
            )
            // A speaker's or a held output's volume is Rufin's own, which the system's volume keys and panel change; a
            // held output with no level of its own shows as fixed.
            if (remote && stream?.fixedVolume != true) commands.addAll(
                Player.COMMAND_GET_DEVICE_VOLUME,
                Player.COMMAND_SET_DEVICE_VOLUME_WITH_FLAGS,
                Player.COMMAND_ADJUST_DEVICE_VOLUME_WITH_FLAGS,
            )
            if (current.transport.canSeek) commands.addAll(
                Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM,
                Player.COMMAND_SEEK_TO_DEFAULT_POSITION,
                Player.COMMAND_SEEK_BACK,
                Player.COMMAND_SEEK_FORWARD,
            )
            // A browser plays one of its items, or one of the queue's, through the item it sets.
            commands.add(Player.COMMAND_SET_MEDIA_ITEM)
            if (currentQueueIndex() != null) commands.add(Player.COMMAND_SEEK_TO_MEDIA_ITEM)
            if (current.queue.canNext) commands.addAll(Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM)
            // A radio station plays alone and live: nothing to go back to.
            if (current.transport.current?.let { it.live == null } == true) commands.addAll(Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM)
        }
        val error = playbackError ?: commandError
        val state = State.Builder()
            .setAvailableCommands(commands.build())
            .setAudioAttributes(AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build())
            .setDeviceInfo(if (remote) DeviceInfo.Builder(DeviceInfo.PLAYBACK_TYPE_REMOTE).setMaxVolume(DEVICE_VOLUME_STEPS).build()
                else DeviceInfo.Builder(DeviceInfo.PLAYBACK_TYPE_LOCAL).build())
            .setDeviceVolume(deviceVolume())
            .setIsDeviceMuted(remote && current.controls.muted)
            .setPlayWhenReady(current?.transport?.desiredPlaying == true, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            .setPlaybackState(if (error != null || current?.transport?.current?.id?.mediaUri == null) Player.STATE_IDLE else when {
                current.transport.state == TransportStatus.STOPPED || current.transport.state == TransportStatus.FAILED -> Player.STATE_IDLE
                !current.transport.desiredPlaying || current.transport.state == TransportStatus.PLAYING -> Player.STATE_READY
                else -> Player.STATE_BUFFERING
            })
            .setPlayerError(error)
            .setPlaybackParameters(PlaybackParameters(current?.transport?.playbackRate?.toFloat() ?: 1f))
            .setVolume(current?.controls?.volume?.toFloat()?.coerceIn(0f, 1f) ?: 1f)
            .setShuffleModeEnabled(current?.controls?.shuffleEnabled == true)
            .setRepeatMode(when (current?.controls?.repeatMode) {
                QueueRepeatMode.ALL -> Player.REPEAT_MODE_ALL
                QueueRepeatMode.ONE -> Player.REPEAT_MODE_ONE
                else -> Player.REPEAT_MODE_OFF
            })
        current?.transport?.current?.let { media ->
            val index = currentQueueIndex()
            val id = index?.let { queueItems[it].mediaId } ?: media.id.run?.let { "run:$it" } ?: "track:${item?.trackKey}"
            val playing = MediaItemData.Builder(id)
                .setMediaItem(MediaItem.Builder().setMediaId(id).setMediaMetadata(metadata).build())
                .setIsSeekable(current.transport.canSeek)
                .setDurationUs(if (current.transport.durationMillis == 0UL) C.TIME_UNSET else current.transport.durationMillis.toLong() * 1000)
                .build()
            state.setPlaylist(if (index == null) listOf(playing) else queueItems.mapIndexed { place, queued ->
                if (place == index) playing else MediaItemData.Builder(queued.mediaId).setMediaItem(queued).build()
            })
                .setCurrentMediaItemIndex(index ?: 0)
                .setContentPositionMs(positionSupplier)
        }
        return state.build()
    }

    private inline fun command(action: () -> Unit): ListenableFuture<*> = try {
        commandError = null
        action()
        Futures.immediateVoidFuture()
    } catch (error: Exception) {
        failed(error)
        Futures.immediateFailedFuture<Void>(error)
    }

    override fun handleSetPlayWhenReady(playWhenReady: Boolean) = command {
        if (playWhenReady) service.play() else service.pause()
    }

    override fun handleStop() = command { service.stop() }

    override fun handleRelease(): ListenableFuture<*> = Futures.immediateVoidFuture()

    override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int) = command {
        // Rust owns queue navigation, including restart-versus-previous behavior.
        when {
            seekCommand == Player.COMMAND_SEEK_TO_NEXT || seekCommand == Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> service.next()
            seekCommand == Player.COMMAND_SEEK_TO_PREVIOUS || seekCommand == Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> service.previous()
            // A browser's queue picked another of its tracks.
            currentQueueIndex()?.let { it != mediaItemIndex && mediaItemIndex in queueItems.indices } == true ->
                service.activateQueue(queueOffset + mediaItemIndex.toULong())
            else -> service.seekMillis(if (positionMs == C.TIME_UNSET) 0UL else positionMs.coerceAtLeast(0).toULong())
        }
    }

    /** The tree has played what a browser asked for as it resolved the item; a queue item plays its place. */
    override fun handleSetMediaItems(mediaItems: MutableList<MediaItem>, startIndex: Int, startPositionMs: Long) = command {
        val position = mediaItems.firstOrNull()?.mediaId?.takeIf { it.startsWith(QUEUE) }?.removePrefix(QUEUE)?.toULongOrNull()
        if (position != null && position != playback?.queue?.currentIndex) service.activateQueue(position)
    }

    override fun handleSetVolume(volume: Float, volumeOperationType: Int) = command { service.setVolume(volume.toDouble()) }

    private fun deviceVolume() = ((playback?.controls?.volume ?: 0.0).coerceIn(0.0, 1.0) * DEVICE_VOLUME_STEPS).roundToInt()

    override fun handleSetDeviceVolume(deviceVolume: Int, flags: Int) = command {
        service.setVolume(deviceVolume.coerceIn(0, DEVICE_VOLUME_STEPS).toDouble() / DEVICE_VOLUME_STEPS)
    }

    override fun handleIncreaseDeviceVolume(flags: Int) = handleSetDeviceVolume(deviceVolume() + 1, flags)

    override fun handleDecreaseDeviceVolume(flags: Int) = handleSetDeviceVolume(deviceVolume() - 1, flags)

    override fun handleSetDeviceMuted(muted: Boolean, flags: Int) = command { service.setMuted(muted) }

    override fun handleSetShuffleModeEnabled(shuffleModeEnabled: Boolean) = command { service.setShuffle(shuffleModeEnabled) }

    override fun handleSetRepeatMode(repeatMode: Int) = command {
        service.setRepeat(when (repeatMode) {
            Player.REPEAT_MODE_ALL -> QueueRepeatMode.ALL
            Player.REPEAT_MODE_ONE -> QueueRepeatMode.ONE
            else -> QueueRepeatMode.OFF
        })
    }

    companion object {
        /** The system's volume steps for a speaker: Rufin's volume in fives. */
        private const val DEVICE_VOLUME_STEPS = 20
        /** A queue item's id: its place in the queue. */
        const val QUEUE = "queue:"
    }
}
