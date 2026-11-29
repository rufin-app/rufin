package app.rufin.rufin.controller

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.web.QuickConnectDevice

/** Asks for the code a new browser shows, then which browser it is before approving it; the Controller page
 *  and the Actions panel open the same one. */
@Composable
internal fun QuickConnectDialog(connection: ControllerConnection, onDismiss: () -> Unit) {
    var code by rememberSaveable { mutableStateOf("") }
    var device by remember { mutableStateOf<QuickConnectDevice?>(null) }
    val found = device
    if (found == null) AlertDialog(onDismissRequest = onDismiss, title = { Text(translate("Quick Connect")) },
        text = {
            Column {
                Text(translate("Enter the code shown on the new device."))
                OutlinedTextField(code, { typed -> code = typed.filter(Char::isDigit).take(6) }, Modifier.padding(top = 12.dp),
                    singleLine = true, label = { Text(translate("Quick Connect code")) },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
            }
        },
        confirmButton = { TextButton({ connection.lookUp(code) { device = it } }, enabled = code.length == 6) { Text(translate("Continue")) } },
        dismissButton = { TextButton(onDismiss) { Text(translate("Cancel")) } })
    else AlertDialog(onDismissRequest = onDismiss, title = { Text(translate("Approve this device?")) },
        text = {
            Text(translate("{name} at {address} will be able to control Rufin and manage your library.")
                .replace("{name}", found.name).replace("{address}", found.address))
        },
        confirmButton = { TextButton({ connection.approve(code); onDismiss() }) { Text(translate("Approve")) } },
        dismissButton = { TextButton(onDismiss) { Text(translate("Cancel")) } })
}
