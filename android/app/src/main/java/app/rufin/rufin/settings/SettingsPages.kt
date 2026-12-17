package app.rufin.rufin.settings

import android.annotation.SuppressLint
import app.rufin.rufin.ui.PageLoading

import app.rufin.rufin.ui.RufinSlider

import app.rufin.rufin.ui.ChoiceChip


import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.clickable
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalConfiguration
import androidx.lifecycle.compose.LifecycleResumeEffect
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.PowerManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import app.rufin.rufin.R
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.platform.AppIcon
import app.rufin.rufin.shared.rufin_core.SettingsSection
import app.rufin.rufin.shared.rufin_core.DisplaySize
import app.rufin.rufin.shared.rufin_core.SecretStorageMode
import app.rufin.rufin.shared.rufin_core.SidebarRouteItem
import app.rufin.rufin.shared.rufin_core.StoredTagsRun
import app.rufin.rufin.shared.rufin_core.storedTagsSubtitle
import app.rufin.rufin.shared.rufin_core.tagWritesTexts
import app.rufin.rufin.more.MoreDestination
import app.rufin.rufin.core.translate
import app.rufin.rufin.core.AndroidCastNetwork
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.player.PlayerIconButton
import app.rufin.rufin.player.SliderMarks
import app.rufin.rufin.browse.BrowseConnection
import app.rufin.rufin.player.PlayerConnection
import kotlin.math.abs
import kotlin.math.round
import kotlin.math.roundToInt

@Composable
internal fun SettingsLink(icon: String?, title: String, summary: String? = null, open: () -> Unit) {
    SettingsRow(title, summary = summary,
        leading = icon?.let { { RufinIcon(it, null, Modifier.size(24.dp)) } },
        trailing = { RufinIcon("rufin-go-next-symbolic", null, Modifier.size(20.dp)) }, modifier = Modifier.clickable(onClick = open))
}

@Composable
internal fun SettingsSwitch(title: String, checked: Boolean, summary: String? = null, enabled: Boolean = true,
    /** An information button before the switch. */
    tip: (@Composable () -> Unit)? = null, change: (Boolean) -> Unit) {
    SettingsRow(title, summary = summary,
        trailing = { Row(verticalAlignment = Alignment.CenterVertically) { tip?.invoke(); Switch(checked, null, enabled = enabled) } },
        modifier = Modifier.alpha(if (enabled) 1f else .38f).toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = change))
}

@Composable
internal fun SettingsNumber(title: String, value: Double, range: ClosedFloatingPointRange<Double>, integer: Boolean = true, enabled: Boolean = true, save: (Any) -> Unit) {
    var edit by remember { mutableStateOf(false) }
    var text by remember(value) { mutableStateOf(if (integer) value.toLong().toString() else value.toString()) }
    // The row shows the number at its end, in the accent, and opens the dialog that changes it.
    SettingsRow(title, modifier = Modifier.alpha(if (enabled) 1f else .38f).clickable(enabled = enabled) { edit = true }, trailing = {
        Text(if (integer) value.toLong().toString() else value.toString(), color = MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.titleMedium.copy(fontFeatureSettings = "tnum"))
    })
    if (edit) AlertDialog(onDismissRequest = { edit = false }, title = { Text(title) }, text = {
        OutlinedTextField(text, { text = it }, singleLine = true, colors = settingsTextFieldColors(),
            keyboardOptions = KeyboardOptions(keyboardType = if (integer) KeyboardType.Number else KeyboardType.Decimal))
    }, confirmButton = { TextButton({ text.toDoubleOrNull()?.let { save(if (integer) it.toLong() else it) }; edit = false },
        enabled = text.toDoubleOrNull()?.let { it in range && (!integer || it % 1.0 == 0.0) } == true) { Text(translate("Save")) } },
        dismissButton = { TextButton({ edit = false }) { Text(translate("Cancel")) } })
}

/** A number on a slider: its value opens exact entry, Reset shows once it leaves [default], and the slider sticks
 *  to [marks], labelled under it, which jump to their value when tapped. [origin] fills a value that goes both ways
 *  from there. [summary] says under the title what it does. [preview] follows the drag; [save] gets the value it
 *  settles on. */
@Composable
internal fun SettingsSliderNumber(title: String, value: Double, range: ClosedFloatingPointRange<Double>, step: Double,
    unit: String? = null, default: Double? = null, marks: List<Double> = emptyList(), origin: Double? = null,
    enabled: Boolean = true, summary: String? = null, preview: (Double) -> Unit = {}, save: (Double) -> Unit) {
    var draft by remember(value) { mutableDoubleStateOf(value) }
    var editing by remember { mutableStateOf(false) }
    var text by remember { mutableStateOf("") }
    fun snap(raw: Double) = java.math.BigDecimal.valueOf(step).multiply(java.math.BigDecimal.valueOf(round(raw / step)))
        .toDouble().coerceIn(range)
    fun settle(next: Double) { draft = next; preview(next); save(next) }
    val numberFormat = remember(step) {
        java.text.NumberFormat.getNumberInstance().apply {
            maximumFractionDigits = java.math.BigDecimal.valueOf(step).stripTrailingZeros().scale().coerceAtLeast(0)
            isGroupingUsed = false
        }
    }
    val displayValue = numberFormat.format(draft) + unit?.let { " $it" }.orEmpty()
    val span = range.start.toFloat()..range.endInclusive.toFloat()
    val stops = remember(marks) { marks.map { it.toFloat() } }
    val count = ((range.endInclusive - range.start) / step).roundToInt()
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().then(searchHighlight(title)).padding(8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge,
                color = colors.onSurface.copy(alpha = if (enabled) 1f else .38f))
            if (enabled && default != null && abs(draft - default) > step / 2)
                PlayerIconButton("rufin-view-refresh-symbolic", "Reset", { settle(default) }, iconSize = 18.dp)
            Surface({ text = numberFormat.format(draft); editing = true }, enabled = enabled,
                color = if (enabled) colors.secondaryContainer else Color.Transparent, shape = MaterialTheme.shapes.small) {
                Text(displayValue, Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
                    color = if (enabled) colors.onSecondaryContainer else colors.onSurface.copy(alpha = .38f))
            }
        }
        summary?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant) }
        RufinSlider(draft.toFloat(), { draft = snap(it.toDouble()); preview(draft) },
            Modifier.fillMaxWidth().semantics { contentDescription = title; stateDescription = displayValue },
            enabled = enabled, valueRange = span,
            // A fine range drags freely and snaps to its step as it goes.
            steps = if (count > 1000) 0 else (count - 1).coerceAtLeast(0),
            onValueChangeFinished = { save(draft) }, marks = stops, origin = origin?.toFloat())
        if (stops.isNotEmpty()) SliderMarks(span, stops, default?.toFloat()) { if (enabled) settle(it.toDouble()) }
    }
    val parsed = text.replace(',', '.').toDoubleOrNull()?.takeIf { it.isFinite() && it in range }
    if (editing) AlertDialog(onDismissRequest = { editing = false }, title = { Text(title) }, text = {
        OutlinedTextField(text, { text = it }, singleLine = true, colors = settingsTextFieldColors(), suffix = unit?.let { { Text(it) } },
            keyboardOptions = KeyboardOptions(keyboardType = if (range.start < 0) KeyboardType.Text else KeyboardType.Decimal))
    }, confirmButton = { TextButton({ parsed?.let { settle(snap(it)) }; editing = false }, enabled = parsed != null) { Text(translate("Apply")) } },
        dismissButton = { TextButton({ editing = false }) { Text(translate("Cancel")) } })
}

@Composable
internal fun AppSettingsPage(destination: MoreDestination, model: RufinConnection, preferences: PreferencesConnection,
    player: PlayerConnection, browse: BrowseConnection, navigate: (MoreDestination) -> Unit) {
    var castNetworks by remember { mutableStateOf<List<AndroidCastNetwork>>(emptyList()) }
    LaunchedEffect(destination, model.ready, player.bridge) {
        if (destination == MoreDestination.Privacy && model.ready) castNetworks = player.castingNetworks()
    }
    val state = preferences.applicationSettings
    if (state == null) { PageLoading(); return }
    SettingsPage {
        when (destination) {
            MoreDestination.General -> {
                SettingsGroup {
                    PreferenceChoice(translate("Language"), preferences.state?.language ?: "system",
                        preferences.state?.languages.orEmpty().map { it.id to if (it.id == "system") translate("System default") else it.title }, select = preferences::selectLanguage)
                }
                SettingsGroup(translate("Accessibility")) {
                    SettingsSwitch(translate("Reduce motion"), preferences.reduceMotion) { preferences.changePreference { setReduceMotion(it) } }
                    // Content size gives every page one size; a page sized on its own afterwards shows Custom.
                    val pageSize = preferences.pageSize
                    PreferenceChoice(translate("Content size"), pageSize, DisplaySize.entries.map { it to displaySizeTitle(it) },
                        summary = if (pageSize == null) translate("Custom") else translate("Covers, rows and text on every page")) { size ->
                        if (size != null) preferences.changePreference { setPageSize(size) }
                    }
                }
                SettingsGroup(translate("App settings")) {
                    PreferenceChoice(translate("Starting page"), state.startingPage.name,
                        browse.routes.map { it.item.name to it.title },
                        select = { page -> preferences.changePreference { setStartingPage(SidebarRouteItem.valueOf(page)) } })
                    AppIconChoice()
                    KeepRunningInBackground(preferences)
                    UpdateCheckInterval(preferences)
                }
                SettingsGroup(translate("Notifications")) {
                    SettingsSwitch(translate("Control notifications"), state.controlNotificationsEnabled) { preferences.changePreference { setControlNotificationsEnabled(it) } }
                    SettingsSwitch(translate("Release notifications"), state.releaseNotificationsEnabled) { preferences.changePreference { setReleaseNotificationsEnabled(it) } }
                }
                SettingsGroup(translate("Behavior"), reset = SettingsSection.BEHAVIOR) {
                    SettingsSwitch(translate("Show whole covers"), state.fitCovers, translate("Fit wide and tall covers inside their frames instead of cropping them")) { preferences.changePreference { setFitCovers(it) } }
                    SettingsSwitch(translate("Prefer distinct track covers"), state.preferDistinctTrackCovers) { preferences.changePreference { setPreferDistinctTrackCovers(it) } }
                }
            }
            MoreDestination.Privacy -> {
                SettingsGroup {
                    PrivateModeSwitch(preferences)
                    SettingsSwitch(translate("Proxy casting through Rufin"), state.castProxyEnabled) { preferences.changePreference { setCastProxyEnabled(it) } }
                    PreferenceChoice(translate("Casting network"), preferences.castNetworkInterface.orEmpty(),
                        listOf("" to translate("Automatic")) + castNetworks.map { it.id to "${it.name} (${it.address})" },
                        select = { network -> preferences.changePreference { setCastNetworkInterface(network.takeIf { it.isNotEmpty() }) } })
                }
                RenderersGroup(player, preferences)
            }
            MoreDestination.Advanced -> {
                SettingsGroup(translate("Library"), reset = SettingsSection.LIBRARY_READING) {
                    SettingsSwitch(translate("Use sort tags"), state.useSortTags, translate("Sort artists and albums by their sort tags instead of their names")) { preferences.changePreference { setUseSortTags(it) } }
                    SettingsSwitch(translate("Group albums by folder"), state.folderAlbums, translate("Files without an album artist tag form one album per folder instead of one per artist")) { preferences.changePreference { setFolderAlbums(it) } }
                    SettingsSwitch(translate("Split featured artists"), state.splitFeaturedArtists, translate("Credit the artists a tag names after feat. or ft. as artists of their own")) { preferences.changePreference { setSplitFeaturedArtists(it) } }
                    SettingsLink(null, translate("Listening overview")) { navigate(MoreDestination.OverviewSettings) }
                }
                SettingsGroup(translate("Ratings")) {
                    SettingsSwitch(translate("Enable partial star ratings"), state.halfStars, translate("Sources that keep only whole stars get the rating rounded up")) { preferences.setHalfStars(it) }
                }
                SettingsGroup(translate("Files")) {
                    TagWrites(preferences, state.writeTags, model.sources?.ratingsWaiting ?: 0UL, model.sources?.storedTagsRun)
                    SettingsSwitch(translate("Allow permanently deleting tracks"), state.allowPermanentDelete) { preferences.changePreference { setAllowPermanentDelete(it) } }
                }
                // Other apps reach Rufin's commands through two entries Android keeps off until this turns them on.
                SettingsGroup(translate("Automation")) {
                    val context = androidx.compose.ui.platform.LocalContext.current
                    var automation by remember { mutableStateOf(app.rufin.rufin.home.Automation.enabled(context)) }
                    SettingsSwitch(translate("Let other apps control Rufin"), automation,
                        translate("Automation apps can play, pause and start what you pick for them")) {
                        app.rufin.rufin.home.Automation.enable(context, it)
                        automation = it
                    }
                }
                SettingsGroup(translate("Security")) {
                    PreferenceChoice(translate("Secret storage"), state.secretStorageMode, listOf(SecretStorageMode.SYSTEM_KEYRING to translate("System keyring"), SecretStorageMode.CONFIG_FILE to translate("Legacy")), select = preferences::changeSecretStorage)
                }
            }
            else -> Unit
        }
    }

}

/** The switch writes ratings and measured values into files as they change, and its tip says so; the row under
 *  it writes what Rufin already holds, asks first, and says how its last run ended. Core words both, with the
 *  ratings still to write. */
@Composable
private fun TagWrites(preferences: PreferencesConnection, on: Boolean, waiting: ULong, lastRun: StoredTagsRun?) {
    var asking by remember { mutableStateOf(false) }
    val texts = remember(waiting) { tagWritesTexts(waiting) }
    val stored = remember(lastRun) { storedTagsSubtitle(lastRun) }
    SettingsSwitch(texts.title, on, texts.subtitle, tip = { InfoTip(texts.tipLabel) { Text(texts.tip) } }) { preferences.setTagWrites(it) }
    SettingsRow(texts.storedTitle, summary = stored, modifier = Modifier.clickable { asking = true })
    if (asking) AlertDialog(onDismissRequest = { asking = false }, title = { Text(texts.heading) }, text = { Text(texts.body) },
        confirmButton = { TextButton({ asking = false; preferences.writeStoredTags() }) { Text(texts.confirm) } },
        dismissButton = { TextButton({ asking = false }) { Text(translate("Cancel")) } })
}

@Composable
internal fun PrivateModeSwitch(preferences: PreferencesConnection, summary: String? = null) {
    val state = preferences.applicationSettings ?: return
    SettingsSwitch(translate("Private mode"), state.privateMode, summary) { preferences.changePreference { setPrivateMode(it) } }
}

@Composable
internal fun UpdateCheckInterval(preferences: PreferencesConnection, summary: String? = null) {
    val state = preferences.applicationSettings ?: return
    PreferenceChoice(translate("Update check interval"), state.releaseCheckIntervalHours.toString(),
        listOf("0" to translate("Off"), "1" to translate("1 hour"), "6" to translate("6 hours"), "12" to translate("12 hours"), "24" to translate("24 hours")),
        summary = summary, select = { preferences.changePreference { setReleaseCheckIntervalHours(it.toUInt()) } })
}

/** Keeping Rufin running, and Android's prompt that lets it once that is on. */
@Composable
internal fun KeepRunningInBackground(preferences: PreferencesConnection) {
    val state = preferences.applicationSettings ?: return
    SettingsSwitch(translate("Keep running in the background"), state.keepRunningInBackground,
        translate("Rufin Connect stays reachable while the screen is off or Rufin is closed")) { preferences.changePreference { setKeepRunningInBackground(it) } }
    // A TV has no battery to spare and no prompt for it.
    if (state.keepRunningInBackground && LocalConfiguration.current.uiMode and Configuration.UI_MODE_TYPE_MASK != Configuration.UI_MODE_TYPE_TELEVISION) BatteryOptimizationRow()
}

/** While Android optimizes Rufin's battery use, which can stop it in the background: Android's own prompt to stop.
 *  Once allowed, it changes back only in Android's settings. */
// Background playback and sync need the exemption; the user asks for it from this row.
@SuppressLint("BatteryLife")
@Composable
private fun BatteryOptimizationRow() {
    val context = LocalContext.current
    val power = remember(context) { context.getSystemService(PowerManager::class.java) }
    var optimized by remember { mutableStateOf(!power.isIgnoringBatteryOptimizations(context.packageName)) }
    LifecycleResumeEffect(power) {
        optimized = !power.isIgnoringBatteryOptimizations(context.packageName)
        onPauseOrDispose { }
    }
    if (optimized) SettingsLink(null, translate("Disable battery optimization"), translate("Needed to keep running in the background")) {
        context.startActivity(Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
            Uri.fromParts("package", context.packageName, null)))
    }
}

/** The launcher icon; the symbolic tiles suit phone themes that leave the colored icon as is. */
@Composable
private fun AppIconChoice() {
    val context = LocalContext.current
    val icon = remember { AppIcon.current(context) }
    PreferenceChoice(translate("App icon"), icon,
        listOf(AppIcon.Colored to translate("Colored"), AppIcon.Dark to translate("Dark"), AppIcon.Light to translate("Light")),
        preview = { choice ->
            if (choice == AppIcon.Colored) Image(painterResource(R.drawable.app_icon), null, Modifier.size(24.dp))
            else Box(Modifier.size(24.dp).clip(RoundedCornerShape(6.dp)).background(if (choice == AppIcon.Dark) Color(0xFF252525) else Color.White),
                contentAlignment = Alignment.Center) {
                // The layer pads the glyph for launcher masks; the tile shows it at launcher size.
                Image(painterResource(if (choice == AppIcon.Dark) R.drawable.launcher_glyph_light else R.drawable.launcher_glyph_dark), null, Modifier.requiredSize(40.dp))
            }
        },
        rowPreview = false, select = { if (it != icon) AppIcon.select(context, it) })
}
