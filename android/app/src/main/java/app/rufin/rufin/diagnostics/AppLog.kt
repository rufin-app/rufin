package app.rufin.rufin.diagnostics

import android.util.Log
import app.rufin.rufin.core.crash
import app.rufin.rufin.core.log
import app.rufin.rufin.shared.rufin_core.DiagnosticLevel

/** What the app's own code logs: a record in Rufin's log once the runtime has started it, and a line
 *  in Android's log before that and for a detailed message while debug logging is off. */
internal object AppLog {
    /** Set once this process runs the shared runtime, whose log the records go to. */
    @Volatile var started = false

    fun error(origin: String, message: String, cause: Throwable? = null) = write(DiagnosticLevel.ERROR, Log.ERROR, origin, message, cause)
    fun warn(origin: String, message: String, cause: Throwable? = null) = write(DiagnosticLevel.WARNING, Log.WARN, origin, message, cause)
    fun info(origin: String, message: String) = write(DiagnosticLevel.INFO, Log.INFO, origin, message, null)
    fun debug(origin: String, message: String, cause: Throwable? = null) = write(DiagnosticLevel.DEBUG, Log.DEBUG, origin, message, cause)

    private fun write(level: DiagnosticLevel, priority: Int, origin: String, message: String, cause: Throwable?) {
        val text = if (cause == null) message else "$message\n${cause.stackTraceToString().trimEnd()}"
        if (!(started && log(level, origin, text))) Log.println(priority, "Rufin", text)
    }

    /** Records an exception nothing caught, then lets Android end the process as it does. */
    fun recordCrashes() {
        val ends = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, failure ->
            if (started) runCatching { crash("thread ${thread.name}\n${failure.stackTraceToString().trimEnd()}") }
            ends?.uncaughtException(thread, failure)
        }
    }
}
