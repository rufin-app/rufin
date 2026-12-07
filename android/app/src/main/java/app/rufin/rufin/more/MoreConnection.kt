package app.rufin.rufin.more

import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.ui.userMessage

import androidx.compose.runtime.*
import app.rufin.rufin.core.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.Calendar
import java.util.Locale
import app.rufin.rufin.shared.rufin_core.*
import app.rufin.rufin.shared.library.ActivityOverview
import app.rufin.rufin.shared.library.CalendarActivityPeriod

internal enum class ReleaseCheck { Idle, Checking, Success, Error }

internal data class OverviewPeriod(val year: Int, val month: Int?) {
    val native get() = month?.let { CalendarActivityPeriod.Month(year, it.toUByte()) } ?: CalendarActivityPeriod.Year(year)
    val key get() = if (month == null) year.toString() else String.format(Locale.ROOT, "%04d-%02d", year, month)
}

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class MoreConnection(private val connection: RufinConnection, scope: CoroutineScope) {
    var bridge by mutableStateOf<AndroidMore?>(null)
        private set
    var releases by mutableStateOf<ReleaseHistory?>(null)
        private set
    var report by mutableStateOf<ActivityOverview?>(null)
        private set
    var releaseCheck by mutableStateOf(ReleaseCheck.Idle)
        private set
    var sharing by mutableStateOf(false)
        private set
    /** Whether the report could not be read; the toast says why, with Retry. */
    var reportFailed by mutableStateOf(false)
        private set
    var reportLoading by mutableStateOf(false)
        private set
    val preferences by derivedStateOf(structuralEqualityPolicy()) { connection.preferences?.player?.application?.activityOverview }
    private var releasesOwner: ReleaseUpdateOwner? = null
    private var settingsOwner: SettingsOwner? = null
    var reportPeriod by mutableStateOf<OverviewPeriod?>(null)
        private set
    val reportTitle get() = reportPeriod?.let { periodLabel(it.native) }.orEmpty()
    private val now = Calendar.getInstance()
    private val currentMonth = OverviewPeriod(now.get(Calendar.YEAR), now.get(Calendar.MONTH) + 1)
    var periods by mutableStateOf(listOf(currentMonth))
        private set
    var yearly by mutableStateOf(false)
        private set
    var overviewVisible by mutableStateOf(false)
    var selectedPeriod by mutableStateOf(currentMonth)
    /** A release newer than the installed one, not offered before: the app opens its notes in full. */
    var newRelease by mutableStateOf(false)
    /** The overview startup loaded, ready to be shown whole. */
    var startupPeriod by mutableStateOf<OverviewPeriod?>(null)
        private set
    /** Startup loads the report before the page opens, so it shows the overview whole. */
    private var startupLoading by mutableStateOf(false)
    private var reportRevision by mutableIntStateOf(0)
    private var initializedPeriods = false
    private var overviewPrepared by mutableStateOf(false)
    private var autoplayPending = false
    /** The top track the page plays in the background once it shows. */
    var preview by mutableStateOf<app.rufin.rufin.shared.library.TrackRow?>(null)
        private set
    fun takePreview() = preview.also { preview = null }
    private val preferenceEdits = Mutex()

    init {
        scope.launch {
            snapshotFlow { connection.ready to connection.service }.collectLatest { (ready, service) ->
                bridge = null
                startupPeriod = null
                startupLoading = false
                if (!ready || service == null) return@collectLatest
                val runtime = service.runtime.value?.getOrNull() ?: return@collectLatest
                val owner = runtime.more()
                val releaseOwner = runtime.releaseUpdates()
                val settings = runtime.settings()
                val changes = runtime.releaseEvents()
                val periodicChecks = releaseOwner.checkPeriodically()
                releasesOwner = releaseOwner
                settingsOwner = settings
                try {
                    releaseCheck = ReleaseCheck.Idle
                    bridge = owner
                    when (val period = owner.startupActivityPeriod()) {
                        is CalendarActivityPeriod.Month -> OverviewPeriod(period.year, period.month.toInt())
                        is CalendarActivityPeriod.Year -> OverviewPeriod(period.v1, null)
                        else -> null
                    }?.let(::loadStartupOverview)
                    releaseOwner.check()
                    while (currentCoroutineContext().isActive) {
                        val next = withContext(Dispatchers.Default) { changes.next() }
                        when (next) {
                            is ReleaseUpdate.Refreshed -> {
                                releases = next.history
                                next.notificationVersion?.let { version ->
                                    newRelease = true
                                    withContext(Dispatchers.IO) { releaseOwner.markSeen(version) }
                                }
                            }
                            is ReleaseUpdate.Failed -> connection.showFeedback(
                                translate("Could not update Rufin to {version}").replace("{version}", next.version))
                            is ReleaseUpdate.Updated -> releases = releases?.copy(installedVersion = next.version, availableVersion = null)
                            else -> Unit
                        }
                    }
                } catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { connection.runAction { throw error } }
                finally { bridge = null; releasesOwner = null; settingsOwner = null; periodicChecks.destroy(); changes.destroy(); owner.destroy(); releaseOwner.destroy(); settings.destroy() }
            }
        }
        scope.launch {
            snapshotFlow { Triple(bridge, selectedPeriod, reportRevision) to ((overviewVisible || startupLoading) && overviewPrepared) }.collectLatest { (request, visible) ->
                val (owner, period) = request
                if (owner == null || !visible) return@collectLatest
                val autoplay = autoplayPending
                autoplayPending = false
                reportLoading = true
                reportFailed = false
                try {
                    val loaded = withContext(Dispatchers.Default) { owner.activityOverview(period.year, period.month?.toUByte()) }
                    report = loaded
                    reportPeriod = period
                    if (autoplay && preferences?.autoplayFirstTrack != false) {
                        preview = loaded.tracks.firstOrNull()
                    }
                }
                catch (cancelled: CancellationException) { throw cancelled }
                catch (error: Exception) { overviewFailed(error) }
                finally { reportLoading = false }
                if (startupLoading) startupPeriod = period
            }
        }
    }

    fun prepareOverview(autoplay: Boolean = true) {
        overviewPrepared = false
        reportLoading = true
        reportFailed = false
        connection.runAction {
            try {
                val owner = bridge ?: return@runAction
                val keys = owner.activityMonths().filter { it.matches(Regex("[0-9]{4}-[0-9]{2}")) }.toSet()
                val earliest = keys.minOrNull()?.let { OverviewPeriod(it.substring(0, 4).toInt(), it.substring(5).toInt()) } ?: currentMonth
                val months = mutableListOf<OverviewPeriod>()
                var year = currentMonth.year
                var month = currentMonth.month!!
                while (year > earliest.year || (year == earliest.year && month >= earliest.month!!)) {
                    months += OverviewPeriod(year, month)
                    if (month == 1) { year--; month = 12 } else month--
                }
                periods = if (yearly) months.map { OverviewPeriod(it.year, null) }.distinct() else months
                if (!initializedPeriods) {
                    val previous = months.getOrNull(1)
                    selectedPeriod = if (previous != null && previous.key in keys) previous else currentMonth
                    initializedPeriods = true
                }
                if (yearly) selectedPeriod = OverviewPeriod(selectedPeriod.year, null)
                else if (selectedPeriod.month == null) selectedPeriod = months.firstOrNull { it.year == selectedPeriod.year } ?: currentMonth
                autoplayPending = autoplay
                overviewPrepared = true
                reportRevision++
            } catch (cancelled: CancellationException) { reportLoading = false; throw cancelled }
            catch (error: Exception) { reportLoading = false; overviewFailed(error) }
        }
    }

    private fun overviewFailed(error: Exception) {
        reportFailed = true
        connection.showFeedback(error.userMessage(), action = RufinConnection.FeedbackAction(translate("Retry"), ::retryOverview))
    }

    private fun loadStartupOverview(period: OverviewPeriod) {
        selectedPeriod = period
        yearly = period.month == null
        initializedPeriods = true
        startupLoading = true
        prepareOverview()
        connection.runAction { withContext(Dispatchers.IO) { settingsOwner?.markActivityOpened(period.native) } }
    }

    /** The page opened: it shows the report startup loaded, or loads one. */
    fun showOverview() {
        if (startupLoading) { startupLoading = false; startupPeriod = null } else prepareOverview()
    }

    fun retryOverview() { if (overviewPrepared) reportRevision++ else prepareOverview(autoplay = false) }
    fun chooseYearly(value: Boolean) { yearly = value; prepareOverview(autoplay = false) }
    fun movePeriod(older: Boolean) {
        val index = periods.indexOf(selectedPeriod)
        periods.getOrNull(index + if (older) 1 else -1)?.let { selectedPeriod = it }
    }
    fun choosePeriod(period: OverviewPeriod) { selectedPeriod = period }
    fun updatePreferences(update: (ActivityOverviewSettings) -> ActivityOverviewSettings) = connection.runAction {
        preferenceEdits.withLock {
            val owner = settingsOwner ?: return@withLock
            withContext(Dispatchers.IO) { owner.setActivityPreferences(update(owner.activityPreferences())) }
        }
    }
    fun checkReleases() {
        if (releaseCheck == ReleaseCheck.Checking || bridge == null) return
        releaseCheck = ReleaseCheck.Checking
        connection.runAction {
            try { releaseCheck = if (releasesOwner?.checkNow() == true) ReleaseCheck.Success else ReleaseCheck.Error }
            catch (cancelled: CancellationException) { releaseCheck = ReleaseCheck.Idle; throw cancelled }
            catch (error: Exception) { releaseCheck = ReleaseCheck.Error; throw error }
        }
    }
    fun shareOverview(context: android.content.Context, dark: Boolean, foreground: Int, background: Int, accent: Int) {
        if (sharing || reportLoading || reportFailed || reportPeriod != selectedPeriod) return
        val owner = bridge ?: return
        val period = selectedPeriod
        sharing = true
        connection.runAction {
            try {
                val png = withContext(Dispatchers.Default) {
                    owner.exportOverviewPng(period.year, period.month?.toUByte(), dark,
                        foreground.toUInt(), background.toUInt(), accent.toUInt())
                }
                app.rufin.rufin.player.sharePng(context, "rufin-${period.key}.png") { it.write(png) }
            } finally { sharing = false }
        }
    }
}
