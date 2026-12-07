package app.rufin.rufin.player

import android.app.Activity
import android.os.Bundle
import app.rufin.rufin.RufinService

/**
 * Claims USB audio outputs as they connect, while an output plays bit-perfect, so Android's permission dialog can
 * remember Rufin for a device and grant it again on every connection. It shows nothing.
 */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
class UsbAttachActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Android grants the device before starting this; a running Rufin opens it now.
        RufinService.running?.outputs?.allowed()
        finish()
    }
}
