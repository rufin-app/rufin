package app.rufin.rufin.more

import app.rufin.rufin.settings.CustomizationSettingsPage
import app.rufin.rufin.player.PlaybackPreferences
import app.rufin.rufin.settings.ThemeSettingsPage
import app.rufin.rufin.settings.StorageSettingsPage
import app.rufin.rufin.settings.OverviewSettingsPage
import app.rufin.rufin.settings.BackupsPage
import app.rufin.rufin.activity.ListeningOverviewPage
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.player.PlayerSettingsContent
import app.rufin.rufin.player.PlayerSettingsPage
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import app.rufin.rufin.BuildConfig
import app.rufin.rufin.ui.pageMotion
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.browse.BrowseConnection
import app.rufin.rufin.controller.ControllerPage
import app.rufin.rufin.connect.ConnectPage
import app.rufin.rufin.sources.SourcesPage
import app.rufin.rufin.settings.AppSettingsPage
import app.rufin.rufin.settings.IntegrationDetailPage
import app.rufin.rufin.settings.IntegrationPage
import app.rufin.rufin.settings.IntegrationsPage
import app.rufin.rufin.settings.relayPage
import app.rufin.rufin.settings.SettingsPage
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsIcon
import app.rufin.rufin.settings.SettingsLeads
import app.rufin.rufin.settings.SettingsHighlight
import app.rufin.rufin.settings.SettingsSearchItem
import app.rufin.rufin.settings.SettingsSearchResults
import app.rufin.rufin.settings.SettingsTarget
import app.rufin.rufin.settings.LocalSettingsHighlight
import app.rufin.rufin.settings.settingsSearchItems
import kotlinx.coroutines.delay
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.shared.playback.PlaybackTransitionMode
import app.rufin.rufin.shared.playback.LoudnessNormalization
import app.rufin.rufin.shared.rufin_core.transitionTexts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Alignment
import androidx.compose.ui.unit.dp
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.downloads.DownloadsPage
import app.rufin.rufin.downloads.DownloadSettingsPage
import app.rufin.rufin.diagnostics.LogsPage
import app.rufin.rufin.releases.VersionHistoryPage

import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Modifier
import app.rufin.rufin.core.translate

internal enum class MoreDestination(val title: String) {
    Root("Settings"), About("About Rufin"), Overview("Listening overview"), OverviewSettings("Listening overview"),
    Versions("Version History"), Logs("Logs"),
    General("General"), Customization("Customization"), Theme("Theme"),
    /** The launcher's home screen: widgets and the app icon's shortcuts. */
    Widgets(app.rufin.rufin.core.msgid("Widgets & Shortcuts")),
    Integrations("Integrations"), Integration("Integrations"),
    Playback("Playback"), Equalizer("Equalizer"), Library("Library"), Downloads("Downloads"),
    Connect("Connect"), Controller("Controller"), Storage("Storage"), Backups("Backups"), Privacy("Privacy & Security"),
    Advanced("Advanced"),
    DownloadSettings("Downloads");

    // The sidebar opens Settings and the Listening overview; About and Logs are pages of Settings.
    val parent get() = when (this) {
        Root, Overview -> null
        Versions -> About
        Integration -> Integrations
        OverviewSettings -> Advanced
        DownloadSettings -> Downloads
        else -> Root
    }
    val depth: Int get() = parent?.let { it.depth + 1 } ?: 0
    /** Which of the sidebar's two this page is under: the Listening overview or Settings. */
    val section: MoreDestination get() = parent?.section ?: this
    /** The page Settings' root lists that this one is under, or this one. */
    val category: MoreDestination get() = parent?.takeIf { it != Root }?.category ?: this
    /** The icon of a page on Settings' root, on About or at the sidebar's foot. */
    val icon: String? get() = when (this) {
        About -> "rufin-cover-fallback-symbolic"
        Overview -> "rufin-activity-overview-symbolic"
        Versions -> "rufin-appointment-new-symbolic"
        Logs -> "rufin-rich-text-symbolic"
        General -> "rufin-preferences-system-symbolic"
        Customization -> "rufin-sliders-2-symbolic"
        Theme -> "rufin-preferences-desktop-appearance-symbolic"
        Widgets -> "rufin-widget-banner-symbolic"
        Integrations -> "rufin-application-x-addon-symbolic"
        Playback -> "rufin-music-queue-symbolic"
        Equalizer -> "rufin-sliders-vertical-symbolic"
        Library -> "rufin-library-symbolic"
        Downloads -> "rufin-download-symbolic"
        Connect -> "rufin-network-hotspot-symbolic"
        Controller -> "rufin-phonelink-symbolic"
        Storage -> "rufin-drive-harddisk-symbolic"
        Backups -> "rufin-drawer-symbolic"
        Privacy -> "rufin-system-lock-screen-symbolic"
        Advanced -> "rufin-preferences-other-symbolic"
        else -> null
    }
}

@Composable
internal fun MoreContent(model: RufinConnection, preferences: PreferencesConnection, player: PlayerConnection, browse: BrowseConnection,
    destination: MoreDestination, navigate: (MoreDestination) -> Unit,
    /** The integration page Integration shows, and how one opens. */
    integration: IntegrationPage?, openIntegration: (IntegrationPage) -> Unit, back: () -> Unit,
    onAddSource: () -> Unit, onEditSource: (String) -> Unit, onOpen: () -> Unit, onOutput: () -> Unit,
    navigationDepth: Int,
    /** What Search on Settings' root looks for, while it is open there. */
    settingsQuery: String?,
    /** Opens the page a search result names; its row then shows itself. */
    openSearchResult: (SettingsSearchItem) -> Unit,
    /** The row a page opened for, from Search or from outside Settings. */
    highlight: SettingsHighlight,
    /** A wide window keeps Settings' list beside the page opened from it: lays the two out, each under its
     *  bar. Null where the list is a page of its own. */
    panes: (@Composable (list: @Composable () -> Unit, page: @Composable () -> Unit) -> Unit)? = null,
) {
    val more = model.more
    // A row the page no longer has, or one under a tab not shown, does not wait for a later visit.
    LaunchedEffect(highlight.target) {
        val target = highlight.target ?: return@LaunchedEffect
        delay(4000)
        if (highlight.target === target) highlight.target = null
    }
    // Read when Search opens, so it finds the sources and routes as they are then.
    val searchItems = remember(settingsQuery != null) {
        if (settingsQuery == null) emptyList() else settingsSearchItems(model, preferences, browse)
    }
    val reduceMotion = LocalReduceMotion.current
    val destinations = rememberSaveableStateHolder()
    LaunchedEffect(destination, more.bridge) {
        more.overviewVisible = destination == MoreDestination.Overview
        if (more.overviewVisible && more.bridge != null) more.showOverview()
    }
    DisposableEffect(more) { onDispose { more.overviewVisible = false } }
    // Settings' list: its pages, or what Search found in them. Beside a page it marks the one that is open.
    val list: @Composable () -> Unit = {
        CompositionLocalProvider(LocalSettingsHighlight provides highlight) {
        destinations.SaveableStateProvider(MoreDestination.Root.name) {
        if (!settingsQuery.isNullOrBlank()) SettingsSearchResults(searchItems, settingsQuery) { item ->
            highlight.target = if (item.target != null || item.tab != null) SettingsTarget(item.target, item.tab) else null
            openSearchResult(item)
        } else SettingsPage {
            // Each page's row says what is set on it, where one line can.
            val language = preferences.state?.let { state ->
                state.languages.firstOrNull { it.id == state.language && it.id != "system" }?.title ?: translate("System default")
            }
            val start = preferences.applicationSettings?.let { settings -> browse.routes.firstOrNull { it.item.name == settings.startingPage.name }?.title }
            val playback = player.settings?.playback?.let { playback ->
                val mode = playback.transitionMode
                val transition = remember(mode) { transitionTexts(mode) }
                val behavior = when (mode) {
                    PlaybackTransitionMode.OFF -> transition.off
                    PlaybackTransitionMode.FIXED -> transition.fixed
                    PlaybackTransitionMode.ADAPTIVE -> transition.adaptive
                }
                listOf("${transition.title}: $behavior",
                    when (playback.loudnessNormalization) {
                        LoudnessNormalization.OFF -> null
                        LoudnessNormalization.REPLAY_GAIN -> "ReplayGain"
                        LoudnessNormalization.EBU_R128 -> "EBU R128"
                    })
            }
            val open = destination.category.takeIf { panes != null }
            SettingsGroup {
                SettingsCategory(MoreDestination.General, navigate, open, listOfNotNull(language, start))
                SettingsCategory(MoreDestination.Customization, navigate, open)
                SettingsCategory(MoreDestination.Theme, navigate, open)
                SettingsCategory(MoreDestination.Widgets, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.Integrations, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.Playback, navigate, open, playback.orEmpty().filterNotNull())
                SettingsCategory(MoreDestination.Equalizer, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.Library, navigate, open, model.sources?.sources.orEmpty().map { it.name }.filter { it.isNotBlank() }, ", ")
                SettingsCategory(MoreDestination.Downloads, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.Connect, navigate, open)
                SettingsCategory(MoreDestination.Controller, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.Storage, navigate, open)
                SettingsCategory(MoreDestination.Backups, navigate, open)
                SettingsCategory(MoreDestination.Privacy, navigate, open)
                SettingsCategory(MoreDestination.Advanced, navigate, open)
            }
            SettingsGroup {
                SettingsCategory(MoreDestination.About, navigate, open, listOf("v${BuildConfig.VERSION_NAME}"))
                SettingsCategory(MoreDestination.Logs, navigate, open)
            }
        }
        }
        }
    }
    val pages: @Composable () -> Unit = {
    AnimatedContent(destination to navigationDepth, Modifier.fillMaxSize(), transitionSpec = {
        // Beside the list, a page takes the place of another the list opened: neither is further in.
        if (panes != null && targetState.second == initialState.second)
            fadeIn(tween(if (reduceMotion) 0 else 180)) togetherWith fadeOut(tween(if (reduceMotion) 0 else 180))
        else pageMotion(targetState.second > initialState.second, reduceMotion)
    }, contentKey = { it.first }, label = "moreNavigation") { location ->
    val visible = location.first
    // Beside its pages the list is on show already, and nothing is open yet.
    if (visible == MoreDestination.Root) { if (panes == null) list() }
    else CompositionLocalProvider(LocalSettingsHighlight provides highlight) {
    destinations.SaveableStateProvider(visible.name) {
    when (visible) {
        MoreDestination.Root -> {}
        MoreDestination.Library -> SourcesPage(model, onAddSource, onEditSource)
        MoreDestination.General,
        MoreDestination.Privacy,
        MoreDestination.Advanced -> AppSettingsPage(visible, model, preferences, player, browse, navigate)
        MoreDestination.Playback -> PlaybackPreferences(player, preferences, model.sources?.sources.orEmpty(), onOutput)
        MoreDestination.Integrations -> IntegrationsPage(model, preferences, player, openIntegration)
        MoreDestination.Integration -> integration?.let { page -> key(page.id) {
            IntegrationDetailPage(model, preferences, player, page, openIntegration, back)
        } } ?: LaunchedEffect(Unit) { back() }
        MoreDestination.Downloads -> DownloadsPage(model, player) { navigate(MoreDestination.DownloadSettings) }
        MoreDestination.DownloadSettings -> DownloadSettingsPage(model, preferences)
        MoreDestination.Backups -> BackupsPage(model, preferences)
        MoreDestination.OverviewSettings -> OverviewSettingsPage(preferences)
        MoreDestination.Customization -> CustomizationSettingsPage(preferences, browse, player)
        MoreDestination.Theme -> ThemeSettingsPage(preferences)
        MoreDestination.Widgets -> app.rufin.rufin.settings.WidgetSettingsPage()
        MoreDestination.Storage -> StorageSettingsPage(model, preferences)
        MoreDestination.Equalizer -> PlayerSettingsContent(player, PlayerSettingsPage.EQUALIZER)
        MoreDestination.Controller -> ControllerPage(model)
        MoreDestination.Connect -> ConnectPage(model, preferences, { openIntegration(relayPage()) })
        MoreDestination.Overview -> ListeningOverviewPage(model, more, player)
        MoreDestination.Versions -> VersionHistoryPage(more)
        MoreDestination.About -> AboutPage(model.buildVersion ?: BuildConfig.VERSION_NAME, navigate)
        MoreDestination.Logs -> LogsPage(model)
    }
    }
    }
    }
    }
    if (panes != null) panes(list, pages) else pages()
}

/** A page of Settings on its root: its icon, its name, and what is set there. Beside its pages, the one
 *  that is [open] is filled. */
@Composable
private fun SettingsCategory(page: MoreDestination, navigate: (MoreDestination) -> Unit, open: MoreDestination?,
    facts: List<String> = emptyList(), separator: String = " · ") {
    SettingsRow(translate(page.title), summary = facts.joinToString(separator).takeIf { it.isNotEmpty() },
        leading = { SettingsIcon(checkNotNull(page.icon)) }, trailing = { SettingsLeads() }, selected = page == open,
        modifier = Modifier.clickable { navigate(page) })
}
