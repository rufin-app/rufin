package app.rufin.rufin.player

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import app.rufin.rufin.core.AndroidBurstFormat
import app.rufin.rufin.core.AndroidUsbOutput
import app.rufin.rufin.core.setAudioOutputs
import app.rufin.rufin.core.setBurstFormats
import app.rufin.rufin.core.setUsbMediaLevel
import app.rufin.rufin.core.usbOutputFor
import app.rufin.rufin.shared.playback.ReceiverCodec
import androidx.mediarouter.app.SystemOutputSwitcherDialogController
import androidx.mediarouter.media.MediaRouteSelector
import androidx.mediarouter.media.MediaRouter
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.util.Locale

data class AndroidOutputRoute(
    val id: String,
    val name: String,
    /** Android's own route: its speaker, or the output plugged into it, such as a USB one Rufin lists. */
    val isDefault: Boolean,
    val selected: Boolean,
    val enabled: Boolean,
)

/**
 * Android owns device routing; Rufin's Cast and Connect outputs keep their own owners. Rufin's engine also hears from
 * here of the USB audio outputs it can drive itself for bit-perfect playback: for each one Android lets Rufin use, it
 * gets the open connection's descriptor, and Android plays to the output until the engine takes it. It hears as well
 * which compressed formats the route media takes now passes undecoded to a receiver.
 */
class AndroidOutputRoutes(private val context: Context) : AutoCloseable {
    private val router = MediaRouter.getInstance(context.applicationContext)
    private val usb = context.getSystemService(UsbManager::class.java)
    private val audio = context.getSystemService(AudioManager::class.java)
    private val mutableRoutes = MutableStateFlow<List<AndroidOutputRoute>>(emptyList())
    val routes = mutableRoutes.asStateFlow()
    private val mutableHoldable = MutableStateFlow<List<AndroidUsbOutput>>(emptyList())
    /** The outputs Rufin can hold, as its engine last heard of them. */
    val holdable = mutableHoldable.asStateFlow()
    /** The open connection of each USB output Rufin may use, by its device name. */
    private val connections = mutableMapOf<String, UsbDeviceConnection>()
    /** The output the engine holds or is to hold, by the engine's id. */
    private var held: String? = null
    /** What [allow] waits for: Android's answer for each device it asked about, by its device name. */
    private val answers = mutableMapOf<String, CompletableDeferred<Unit>>()

    private val callback = object : MediaRouter.Callback() {
        override fun onRouteAdded(router: MediaRouter, route: MediaRouter.RouteInfo) = refresh()
        override fun onRouteRemoved(router: MediaRouter, route: MediaRouter.RouteInfo) = refresh()
        override fun onRouteChanged(router: MediaRouter, route: MediaRouter.RouteInfo) = refresh()
        override fun onRouteSelected(router: MediaRouter, route: MediaRouter.RouteInfo, reason: Int) = refresh()
        override fun onRouteUnselected(router: MediaRouter, route: MediaRouter.RouteInfo, reason: Int) = refresh()
    }
    /** Android keeps its volumes in its settings. */
    private val volumes = object : ContentObserver(Handler(Looper.getMainLooper())) {
        override fun onChange(selfChange: Boolean) = publishMediaLevel()
    }
    private val devices = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val device = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java)
                else @Suppress("DEPRECATION") intent.getParcelableExtra(UsbManager.EXTRA_DEVICE)
            if (intent.action == UsbManager.ACTION_USB_DEVICE_DETACHED && device != null) {
                connections.remove(device.deviceName)?.close()
            }
            publish()
            // Answered once the engine has the connection Android allowed, or the device is gone.
            if (intent.action != UsbManager.ACTION_USB_DEVICE_ATTACHED && device != null) answers.remove(device.deviceName)?.complete(Unit)
        }
    }

    init {
        router.addCallback(MediaRouteSelector.EMPTY, callback, MediaRouter.CALLBACK_FLAG_UNFILTERED_EVENTS)
        refresh()
        ContextCompat.registerReceiver(context, devices, IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
            addAction(PERMISSION)
        }, ContextCompat.RECEIVER_NOT_EXPORTED)
        context.contentResolver.registerContentObserver(Settings.System.CONTENT_URI, true, volumes)
        publish()
    }

    /** Android let Rufin use a USB output that connected, through its own dialog or as remembered. */
    fun allowed() = publish()

    /** The USB outputs Rufin can drive, each with its connection once Android lets Rufin use it. */
    private fun publish() {
        val outputs = usb.deviceList.values.filter(::playsAudio).map { device ->
            val connection = if (!usb.hasPermission(device)) null else connections[device.deviceName]
                ?: usb.openDevice(device)?.also { opened ->
                    rebindAudio(device, opened)
                    connections[device.deviceName] = opened
                }
            AndroidUsbOutput(usbOutputId(device), device.productName ?: device.deviceName, connection?.fileDescriptor)
        }
        setAudioOutputs(outputs)
        mutableHoldable.value = outputs
    }

    /**
     * Holds the engine's output [id] for bit-perfect playback, or none. While one is held Rufin claims USB audio
     * outputs as they connect, so Android's permission dialog can remember Rufin for the device.
     */
    fun hold(id: String?) {
        if (id == held) return
        held = id
        context.packageManager.setComponentEnabledSetting(ComponentName(context, UsbAttachActivity::class.java),
            if (id != null) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DEFAULT,
            PackageManager.DONT_KILL_APP)
    }

    /**
     * Asks Android to let Rufin use the engine's output [id] unless it does, and waits for its answer. Android shows
     * the question only over an app in front, so the app asks as the person acts: turning the output on, checking it,
     * or opening the app while it is held.
     */
    suspend fun allow(id: String) {
        val device = usbDevice(id)?.takeUnless(usb::hasPermission) ?: return
        answers.getOrPut(device.deviceName) { CompletableDeferred<Unit>().also { request(device) } }.await()
    }

    private fun request(device: UsbDevice) {
        val reply = Intent(PERMISSION).setPackage(context.packageName)
        usb.requestPermission(device, PendingIntent.getBroadcast(context, 0, reply,
            if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0))
    }

    /** The connected USB device the engine's output [id] names. */
    private fun usbDevice(id: String) = usbOutputFor(id)?.let { usbId -> usb.deviceList.values.firstOrNull { usbOutputId(it) == usbId } }

    private fun refresh() {
        mutableRoutes.value = router.routes.filter { it.isSystemRoute }.map {
            AndroidOutputRoute(it.id, it.name, it.isDefault, it.isSelected, it.isEnabled)
        }
        if (Build.VERSION.SDK_INT >= 29) setBurstFormats(burstFormats())
        publishMediaLevel()
    }

    /**
     * Tells the engine how far Android's media volume turns down the output media takes, as a USB output plugged in
     * is: one the engine holds starts that far below its own level, as loud as Android played it.
     */
    private fun publishMediaLevel() {
        val index = audio.getStreamVolume(AudioManager.STREAM_MUSIC)
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        setUsbMediaLevel(when {
            index <= 0 || max <= 0 -> Double.NEGATIVE_INFINITY
            Build.VERSION.SDK_INT >= 28 -> {
                val usb = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
                    .firstOrNull { it.type == AudioDeviceInfo.TYPE_USB_HEADSET || it.type == AudioDeviceInfo.TYPE_USB_DEVICE }
                audio.getStreamVolumeDb(AudioManager.STREAM_MUSIC, index, usb?.type ?: AudioDeviceInfo.TYPE_USB_DEVICE).toDouble()
            }
            else -> defaultMediaDb(index.toDouble() / max)
        })
    }

    /**
     * The compressed formats a connected output lists, at each rate whose IEC 61937 bursts play direct on the route
     * media takes now: E-AC-3's bursts run at four times its rate.
     */
    @RequiresApi(29)
    private fun burstFormats(): List<AndroidBurstFormat> {
        val listed = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).flatMap { it.encodings.toList() }.toSet()
        return listOf(
            ReceiverCodec.AC3 to AudioFormat.ENCODING_AC3,
            ReceiverCodec.EAC3 to AudioFormat.ENCODING_E_AC3,
            ReceiverCodec.DTS to AudioFormat.ENCODING_DTS,
        ).filter { (_, encoding) -> encoding in listed }.flatMap { (codec, _) ->
            listOf(32_000, 44_100, 48_000)
                .map { rate -> if (codec == ReceiverCodec.EAC3) rate * 4 else rate }
                .filter(::playsBursts)
                .map { rate -> AndroidBurstFormat(codec, rate.toUInt()) }
        }
    }

    @RequiresApi(29)
    private fun playsBursts(rate: Int): Boolean {
        val format = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_IEC61937)
            .setSampleRate(rate)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
            .build()
        val attributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .build()
        return if (Build.VERSION.SDK_INT >= 33) {
            (AudioManager.getDirectPlaybackSupport(format, attributes) and AudioManager.DIRECT_PLAYBACK_BITSTREAM_SUPPORTED) != 0
        } else {
            @Suppress("DEPRECATION")
            AudioTrack.isDirectPlaybackSupported(format, attributes)
        }
    }

    fun select(id: String) {
        router.selectRoute(router.routes.first { it.id == id && it.isSystemRoute })
    }

    // The system acts on the user's selection. This does not scan or connect Bluetooth devices itself.
    fun showSystemDialog(context: Context): Boolean = SystemOutputSwitcherDialogController.showDialog(context)

    fun openBluetoothSettings(context: Context) {
        context.startActivity(Intent(Settings.ACTION_BLUETOOTH_SETTINGS))
    }

    override fun close() {
        router.removeCallback(callback)
        context.unregisterReceiver(devices)
        context.contentResolver.unregisterContentObserver(volumes)
        connections.values.forEach(UsbDeviceConnection::close)
        connections.clear()
        answers.values.forEach { it.complete(Unit) }
        answers.clear()
    }

    private companion object {
        const val PERMISSION = "app.rufin.rufin.USB_PERMISSION"
    }
}

/**
 * The dB of Android's default media volume curve at [share] of its steps, as Android before 9, which doesn't say, plays
 * it (frameworks/av audiopolicy, sDefaultMediaVolumeCurve).
 */
private fun defaultMediaDb(share: Double): Double {
    val curve = listOf(0.01 to -58.0, 0.20 to -40.0, 0.60 to -17.0, 1.0 to 0.0)
    val (low, high) = curve.zipWithNext().firstOrNull { (_, high) -> share <= high.first } ?: return 0.0
    return low.second + (high.second - low.second) * ((share - low.first) / (high.first - low.first)).coerceIn(0.0, 1.0)
}

/** An output's identity: Android names the device anew each time it connects, while its IDs stay. */
private fun usbOutputId(device: UsbDevice) = "usb:%04x:%04x".format(Locale.ROOT, device.vendorId, device.productId)

/**
 * Gives [device]'s audio back to Android's driver when a Rufin that stopped while holding it left it without one: only
 * an interface no driver has can be claimed, and releasing it lets the kernel bind its driver again.
 */
private fun rebindAudio(device: UsbDevice, connection: UsbDeviceConnection) =
    (0 until device.interfaceCount).map(device::getInterface)
        .filter { it.interfaceClass == UsbConstants.USB_CLASS_AUDIO && it.interfaceSubclass == 1 }
        .distinctBy { it.id }
        .forEach { if (connection.claimInterface(it, false)) connection.releaseInterface(it) }

/** Whether [device] has an audio streaming interface that plays: one with an isochronous OUT endpoint. */
private fun playsAudio(device: UsbDevice) = (0 until device.interfaceCount).map(device::getInterface).any { usbInterface ->
    usbInterface.interfaceClass == UsbConstants.USB_CLASS_AUDIO && usbInterface.interfaceSubclass == 2 &&
        (0 until usbInterface.endpointCount).map(usbInterface::getEndpoint).any {
            it.type == UsbConstants.USB_ENDPOINT_XFER_ISOC && it.direction == UsbConstants.USB_DIR_OUT
        }
}
