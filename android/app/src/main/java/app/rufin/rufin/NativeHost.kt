package app.rufin.rufin

import app.rufin.rufin.platform.AndroidDocuments
import app.rufin.rufin.platform.AndroidPermissions

import android.content.Context
import android.content.ContextWrapper
import android.system.Os
import java.io.File
import org.freedesktop.gstreamer.GStreamer

internal object NativeHost {
    private var initialized = false
    private var gstreamerInitialized = false
    init {
        System.loadLibrary("gstreamer_android")
        System.loadLibrary("rufin_android")
    }

    external fun initialize(context: Context, documents: AndroidDocuments)
    private external fun configureGstreamer()
    /** The surface a video's picture draws into. */
    external fun setPictureSurface(surface: android.view.Surface)
    /** Draws the picture again at the surface's size, which a paused video does not do by itself. */
    external fun redrawPicture()

    @Synchronized
    fun startGStreamer(context: Context, process: String = "playback") {
        if (!gstreamerInitialized) {
            // Shared file operations stage working copies in this process's temp directory.
            Os.setenv("TMPDIR", context.cacheDir.absolutePath, true)
            // Each process owns the SDK's certificate copy and registry files.
            val files = File(context.filesDir, "gstreamer/$process")
            val cache = File(context.cacheDir, "gstreamer/$process")
            check(files.mkdirs() || files.isDirectory) { "Could not create GStreamer files directory" }
            check(cache.mkdirs() || cache.isDirectory) { "Could not create GStreamer cache directory" }
            // GStreamer looks for fonts where its files are: typeset subtitles are drawn in the device's own.
            File(files, "fontconfig").apply { mkdirs() }.resolve("fonts.conf").writeText("""
                <?xml version="1.0"?>
                <!DOCTYPE fontconfig SYSTEM "fonts.dtd">
                <fontconfig><dir>/system/fonts</dir><dir>/product/fonts</dir><cachedir>${File(cache, "fontconfig").absolutePath}</cachedir></fontconfig>
            """.trimIndent())
            GStreamer.init(object : ContextWrapper(context.applicationContext) {
                override fun getFilesDir(): File = files
                override fun getCacheDir(): File = cache
            })
            configureGstreamer()
            gstreamerInitialized = true
        }
    }

    @Synchronized
    fun start(context: Context) {
        if (!initialized) {
            startGStreamer(context)
            initialize(context.applicationContext,
                AndroidDocuments(context.applicationContext, AndroidPermissions::request,
                    AndroidPermissions::request))
            initialized = true
        }
    }
}
