package app.rufin.rufin.settings

import app.rufin.rufin.ui.PageLoading

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate

@Composable
internal fun OverviewSettingsPage(preferences: PreferencesConnection) {
    val settings = preferences.applicationSettings?.activityOverview
    if (settings == null) {
        PageLoading()
        return
    }
    SettingsPage {
        listOf(true, false).forEach { monthly ->
            val enabled = if (monthly) settings.monthlyEnabled else settings.yearlyEnabled
            SettingsGroup(translate(if (monthly) "Monthly" else "Yearly")) {
                SettingsSwitch(translate("Open automatically"), enabled) { preferences.changePreference { setActivityPreferences(if (monthly) settings.copy(monthlyEnabled = it) else settings.copy(yearlyEnabled = it)) } }
                OpenBetween(translate(if (monthly) "Days before and after the month ends" else "Days before and after the year ends"),
                    if (monthly) settings.monthlyDaysBeforeEnd else settings.yearlyDaysBeforeEnd,
                    if (monthly) settings.monthlyDaysAfterEnd else settings.yearlyDaysAfterEnd, enabled) { before, after ->
                    preferences.changePreference {
                        setActivityPreferences(if (monthly) settings.copy(monthlyDaysBeforeEnd = before, monthlyDaysAfterEnd = after)
                            else settings.copy(yearlyDaysBeforeEnd = before, yearlyDaysAfterEnd = after))
                    }
                }
            }
        }
    }
}

/** The days around a period's end the overview opens on: both numbers at the row's end, changed together. */
@Composable
private fun OpenBetween(summary: String, before: UInt, after: UInt, enabled: Boolean, save: (UInt, UInt) -> Unit) {
    val title = translate("Open between")
    var edit by remember { mutableStateOf(false) }
    SettingsRow(title, Modifier.alpha(if (enabled) 1f else .38f).clickable(enabled = enabled) { edit = true }, summary = summary, trailing = {
        Text("$before – $after", color = MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.titleMedium.copy(fontFeatureSettings = "tnum"))
    })
    if (!edit) return
    var beforeText by remember { mutableStateOf(before.toString()) }
    var afterText by remember { mutableStateOf(after.toString()) }
    fun days(text: String) = text.toUIntOrNull()?.takeIf { it <= 31u }
    AlertDialog(onDismissRequest = { edit = false }, title = { Text(title) }, text = {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            listOf(translate("Days before") to beforeText, translate("Days after") to afterText).forEachIndexed { index, (label, text) ->
                OutlinedTextField(text, { if (index == 0) beforeText = it else afterText = it }, Modifier.weight(1f),
                    label = { Text(label) }, singleLine = true, colors = settingsTextFieldColors(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
            }
        }
    }, confirmButton = {
        TextButton({ save(days(beforeText)!!, days(afterText)!!); edit = false },
            enabled = days(beforeText) != null && days(afterText) != null) { Text(translate("Save")) }
    }, dismissButton = { TextButton({ edit = false }) { Text(translate("Cancel")) } })
}
