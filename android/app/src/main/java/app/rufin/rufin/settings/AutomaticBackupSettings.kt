package app.rufin.rufin.settings

import app.rufin.rufin.shared.rufin_core.BackupFrequency

import android.app.Activity
import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.ui.unit.dp
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.sources.hasDocumentPicker
import app.rufin.rufin.core.translate
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The Automatic Backups group and the contents a backup takes, on the Backups page; a failed
 *  scheduled backup heads the group. */
@Composable
internal fun AutomaticBackupSettings(model: RufinConnection, preferences: PreferencesConnection, scheduleError: String?) {
    val settings = preferences.applicationSettings?.backup ?: return
    var enable by remember { mutableStateOf(false) }
    var encrypting by remember { mutableStateOf(false) }
    fun setEncryption(passphrase: String?) = model.runAction {
        model.connectedService().runtime.value!!.getOrThrow().backups().use { it.setEncryption(passphrase) }
    }
    val password = remember { TextFieldState() }
    val context = LocalContext.current
    val picker = remember(context) { context.hasDocumentPicker() }
    val schedule = settings.schedule
    val destination = settings.destinationUri
    val chooseFolder = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        if (result.resultCode == Activity.RESULT_OK) result.data?.data?.let { uri -> model.runAction {
            val granted = result.data!!.flags
            val read = granted and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0
            val write = granted and Intent.FLAG_GRANT_WRITE_URI_PERMISSION != 0
            when {
                read && write -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                read -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                write -> context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
            withContext(Dispatchers.IO) { preferences.nativeSettings().setBackupPreferences(settings.copy(destinationUri = uri.toString())) }
        } }
    }
    SettingsGroup(translate("Automatic Backups")) {
        scheduleError?.let { SettingsRow(translate("Scheduled Backup Failed"), summary = it) }
        SettingsSwitch(translate("Enable automatic backups"), settings.enabled) {
            if (it) enable = true else preferences.changePreference { setBackupPreferences(settings.copy(enabled = false)) }
        }
        // The row opens the folder picker; a chosen folder adds the way back to Rufin's own.
        SettingsRow(translate("Backup Folder"), summary = destination ?: translate("Rufin data folder"),
            trailing = destination?.let { {
                IconButton({ preferences.changePreference { setBackupPreferences(settings.copy(destinationUri = null)) } }) {
                    app.rufin.rufin.ui.RufinIcon("rufin-view-refresh-symbolic", translate("Use Rufin data folder"), Modifier.size(20.dp))
                }
            } },
            modifier = Modifier.clickable(enabled = picker) { chooseFolder.launch(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)) })
        SettingsNumber(translate("Number of backups"), settings.retentionCount.toDouble(), 1.0..4294967295.0) {
            preferences.changePreference { setBackupPreferences(settings.copy(retentionCount = (it as Number).toLong().toUInt())) }
        }
        val frequency = schedule.frequency.takeUnless { it == BackupFrequency.OFF } ?: BackupFrequency.DAILY
        PreferenceChoice(translate("Schedule"), frequency.name, listOf("DAILY" to translate("Daily"), "WEEKLY" to translate("Weekly")),
            select = { preferences.changePreference { setBackupPreferences(settings.copy(schedule = schedule.copy(frequency = BackupFrequency.valueOf(it)))) } })
        if (frequency == BackupFrequency.WEEKLY) PreferenceChoice(translate("Weekday"), schedule.weekday.toString(),
            listOf("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday").mapIndexed { index, day -> index.toString() to translate(day) },
            select = { preferences.changePreference { setBackupPreferences(settings.copy(schedule = schedule.copy(weekday = it.toUByte()))) } })
        SettingsNumber(translate("Hour"), schedule.hour.toDouble(), 0.0..23.0) {
            preferences.changePreference { setBackupPreferences(settings.copy(schedule = schedule.copy(hour = (it as Number).toInt().toUByte()))) }
        }
        // Encryption takes a password: turning it on asks for one, and it stays off without it.
        SettingsSwitch(translate("Encrypt backups"), settings.encrypt) { if (it) encrypting = true else setEncryption(null) }
        if (settings.encrypt) {
            Column(Modifier.padding(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedSecureTextField(password, Modifier.fillMaxWidth(), label = { Text(translate("Password")) },
                    colors = settingsTextFieldColors())
                OutlinedButton({ model.runAction {
                    model.connectedService().runtime.value!!.getOrThrow().backups().use { it.saveSchedulePassword(password.text.toString()) }
                    password.clearText()
                    model.showFeedback(translate("Scheduled backup password saved"))
                } }, enabled = password.text.isNotEmpty(), colors = settingsButtonColors()) { Text(translate("Save")) }
            }
        }
    }
    BackupContentsControls(settings.contents) { preferences.changePreference { setBackupPreferences(applicationPreferences().backup.copy(contents = it)) } }
    if (enable) BackupPasswordDialog(false, dismiss = { enable = false }) { passphrase ->
        enable = false
        model.runAction {
            model.connectedService().runtime.value!!.getOrThrow().backups().use { it.setEncryption(passphrase) }
            withContext(Dispatchers.IO) { preferences.nativeSettings().setBackupPreferences(preferences.nativeSettings().applicationPreferences().backup.copy(enabled = true)) }
        }
    }
    if (encrypting) BackupPasswordDialog(false, unencrypted = false, dismiss = { encrypting = false }) { passphrase ->
        encrypting = false
        if (passphrase != null) setEncryption(passphrase)
    }
}
