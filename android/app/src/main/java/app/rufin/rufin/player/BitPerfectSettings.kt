package app.rufin.rufin.player

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.noHoldableOutputText
import app.rufin.rufin.core.outputHoldingText
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LinkRow
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsSliderNumber
import app.rufin.rufin.settings.SettingsSwitch
import app.rufin.rufin.shared.playback.BitPerfectOptions
import app.rufin.rufin.shared.playback.BitPerfectOutputView
import app.rufin.rufin.shared.playback.ReceiverCodec
import app.rufin.rufin.ui.ChoiceChip
import app.rufin.rufin.ui.RufinIcon
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.math.BigDecimal
import kotlin.math.roundToInt

/** Where Rufin's documentation explains bit-perfect playback. */
private const val BIT_PERFECT_DOCS_URL = "https://rufin.app/docs/playback/bit-perfect/"

/** The outputs Rufin can hold, each with how it plays held, as on every client, or a note while there is none, then the
 *  documentation's link. Changes apply at once. */
@Composable
internal fun BitPerfectSettings(player: PlayerConnection, preferences: PreferencesConnection) {
    val outputs = rememberBitPerfectOutputs(player)
    val note = remember(outputs.isEmpty()) { if (outputs.isEmpty()) noHoldableOutputText() else outputHoldingText() }
    SettingsGroup(translate("Bit-perfect playback")) {
        outputs.forEach { output -> key(output.output) { HeldOutputSettings(player, output) } }
        Text(note, Modifier.padding(horizontal = 8.dp, vertical = 4.dp), style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        LinkRow(preferences, translate("How bit-perfect playback works"), null, BIT_PERFECT_DOCS_URL)
    }
}

/** An output's switch, and while it is on or checked its rows: the test tone, its mode, its rates, the lock delay and
 *  what its receiver decodes. */
@Composable
private fun HeldOutputSettings(player: PlayerConnection, output: BitPerfectOutputView) {
    val scope = rememberCoroutineScope()
    fun run(action: suspend () -> Unit) {
        scope.launch {
            try { action() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { player.reportError(error) }
        }
    }
    fun save(edit: (BitPerfectOptions) -> BitPerfectOptions) = run { player.saveBitPerfectOptions(edit(output.options)) }
    SettingsSwitch(output.name, output.on, output.status, enabled = !output.checking) { on -> run { player.setBitPerfect(output.output, on) } }
    val motion = if (LocalReduceMotion.current) 0 else 160
    AnimatedVisibility(output.on || output.checking, enter = expandVertically(tween(motion)) + fadeIn(tween(motion)),
        exit = shrinkVertically(tween(motion)) + fadeOut(tween(motion))) {
        Column {
            SettingsRow(translate("Test tone"), summary = output.result ?: translate("Plays a quiet tone through it, pausing what plays"),
                trailing = {
                    if (output.checking) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                    else TextButton({ run { player.checkOutput(output.options) } }) {
                        Text(if (output.options.checked == null) translate("Check") else translate("Play again"))
                    }
                })
            // Another mode plays other rates: the output is checked again in it.
            output.fullMode?.let { full ->
                SettingsSwitch(translate("Full mode"), full, translate("More rates, such as 44.1 kHz. Some phones then need the device replugged."),
                    enabled = !output.checking) { wanted -> save { it.copy(fullMode = wanted) } }
            }
            if (output.rates.isNotEmpty()) Rates(output.rates, output.options.leftOutRates) { left -> save { it.copy(leftOutRates = left) } }
            SettingsSliderNumber(translate("Lock delay"), output.options.lockDelayMs.toDouble(), 0.0..5000.0, 50.0, unit = "ms", default = 0.0,
                summary = translate("Silence before playback, for receivers slow to lock")) { delay ->
                save { it.copy(lockDelayMs = delay.roundToInt().toUInt()) }
            }
            // S/PDIF can't carry Dolby Digital Plus.
            if (output.asksReceiver) listOf(ReceiverCodec.AC3, ReceiverCodec.DTS).forEach { codec ->
                SettingsSwitch(codecName(codec), codec in output.options.receiverCodecs, translate("Your receiver decodes")) { decodes ->
                    save { it.copy(receiverCodecs = if (decodes) it.receiverCodecs + codec else it.receiverCodecs - codec) }
                }
            }
            if (output.receiverDecodes.isNotEmpty())
                SettingsRow(translate("Your receiver decodes"), summary = output.receiverDecodes.joinToString(", ", transform = ::codecName))
            output.volume?.let { SettingsRow(translate("Volume"), summary = it) }
        }
    }
}

/** The rates the output offered at its last check, each on unless left out; the last one on stays, as leaving out
 *  every rate plays them all. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Rates(offered: List<UInt>, leftOut: List<UInt>, change: (List<UInt>) -> Unit) {
    val kept = offered.count { it !in leftOut }
    Column(Modifier.fillMaxWidth().padding(8.dp)) {
        Text(translate("Rates"), style = MaterialTheme.typography.bodyLarge)
        Text(translate("Tap a rate to leave it out; tracks at it are converted"), style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        FlowRow(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            offered.forEach { rate ->
                val plays = rate !in leftOut
                ChoiceChip(plays, { change(if (plays) leftOut + rate else leftOut - rate) }, { Text(kilohertz(rate)) },
                    enabled = !plays || kept > 1,
                    leadingIcon = if (plays) { { RufinIcon("rufin-object-select-symbolic", null, Modifier.size(18.dp)) } } else null)
            }
        }
    }
}

/** A rate as core words it: "44.1 kHz". */
private fun kilohertz(rate: UInt) = BigDecimal.valueOf(rate.toLong()).movePointLeft(3).stripTrailingZeros().toPlainString() + " kHz"

private fun codecName(codec: ReceiverCodec) = when (codec) {
    ReceiverCodec.AC3 -> "Dolby Digital"
    ReceiverCodec.EAC3 -> "Dolby Digital Plus"
    ReceiverCodec.DTS -> "DTS"
}
