package app.rufin.rufin.controller

import androidx.compose.runtime.*
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.shared.web.Controller
import app.rufin.rufin.shared.web.ControllerStatus
import app.rufin.rufin.shared.web.QuickConnectDevice
import app.rufin.rufin.shared.web.controllerAddresses
import app.rufin.rufin.shared.rufin_core.ControllerSettings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import app.rufin.rufin.core.translate
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.isActive

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class ControllerConnection(private val model: RufinConnection) {
    var state by mutableStateOf<ControllerStatus?>(null)
        private set
    var links by mutableStateOf<List<String>>(emptyList())
        private set
    var addressError by mutableStateOf<String?>(null)
        private set
    private var bridge: Controller? = null

    suspend fun observe() {
        snapshotFlow { model.ready to model.service }.collectLatest { (ready, service) ->
            state = null; links = emptyList(); addressError = null
            if (!ready || service == null) return@collectLatest
            val owner = service.runtime.value?.getOrNull()?.controller() ?: return@collectLatest
            val changes = owner.subscribe()
            bridge = owner
            try {
                while (currentCoroutineContext().isActive) {
                    val next = withContext(Dispatchers.Default) { changes.next() }
                    val previousError = state?.error ?: addressError
                    addressError = null
                    links = try {
                        withContext(Dispatchers.IO) { controllerAddresses(next).map { "http://$it/#token=${next.token}" } }
                    } catch (cancelled: CancellationException) { throw cancelled }
                    catch (failure: Exception) { addressError = failure.message; emptyList() }
                    (next.error ?: addressError)?.takeIf { it != previousError }?.let { model.showFeedback(it) }
                    state = next
                }
            } catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { action { throw error } }
            finally { bridge = null; changes.destroy(); owner.destroy() }
        }
    }

    fun action(message: String? = null, action: suspend () -> Unit) = model.runAction {
        try {
            action()
            message?.let { model.showFeedback(translate(it)) }
        } catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) {
            error.message?.let { model.showFeedback(it) }
            throw error
        }
    }

    private suspend fun withSettings(action: (app.rufin.rufin.shared.rufin_core.SettingsOwner) -> Unit) = withContext(Dispatchers.IO) {
        model.connectedService().runtime.value!!.getOrThrow().settings().use(action)
    }

    fun enable(enabled: Boolean) = action {
        val permissionDenied = enabled && state?.settings?.remote == true && !model.connectedService().requestLocalNetworkAccess()
        withSettings { it.setControllerEnabled(enabled) }
        if (permissionDenied) error(translate("Local network permission is required for remote connections"))
    }

    fun remote(remote: Boolean) = action {
        if (remote && !model.connectedService().requestLocalNetworkAccess()) {
            error(translate("Local network permission is required for remote connections"))
        }
        withSettings { it.setControllerRemote(remote) }
    }

    fun port(port: UShort) = action("Saved") { withSettings { it.setControllerPort(port) } }
    fun copyToken(copy: (String) -> Unit) = action { bridge?.token(false)?.let(copy) }
    fun regenerateToken() = action { bridge?.token(true)?.let { model.showFeedback(translate("Saved")) } }
    /** The browser waiting with a Quick Connect code, to show before it is approved. */
    fun lookUp(code: String, found: (QuickConnectDevice) -> Unit) = action {
        withContext(Dispatchers.IO) { bridge?.quickConnectDevice(code) }?.let(found)
    }
    fun approve(code: String) = action("Device approved") { withContext(Dispatchers.IO) { bridge?.approveQuickConnect(code) } }
    fun removeSession(id: String) = action { withContext(Dispatchers.IO) { bridge?.removeSession(id) } }
}

internal val ControllerSettings.remote get() = !address.startsWith("127.") && address != "::1"
