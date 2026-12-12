package app.rufin.rufin.player


import app.rufin.rufin.ui.PagerTabs
import app.rufin.rufin.shared.rufin_core.AnalysisForm
import app.rufin.rufin.shared.rufin_core.SettingsOwner
import app.rufin.rufin.shared.rufin_core.analysisTexts
import app.rufin.rufin.shared.rufin_core.transitionTexts
import app.rufin.rufin.shared.rufin_core.SettingsSection
import app.rufin.rufin.settings.LocalSettingsSections
import app.rufin.rufin.settings.sectionChanged
import app.rufin.rufin.settings.confirmedReset
import app.rufin.rufin.settings.analysisFirst
import app.rufin.rufin.shared.rufin_core.SourceSummary
import app.rufin.rufin.shared.rufin_core.showsServerRecommendations
import app.rufin.rufin.shared.library.SameArtist
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.showPage
import androidx.activity.compose.BackHandler
import app.rufin.rufin.settings.PreferenceChoice
import app.rufin.rufin.settings.InfoTip
import app.rufin.rufin.settings.SettingsPage
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsSwitch
import app.rufin.rufin.settings.PreferencesConnection
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.settings.SettingsSliderNumber
import app.rufin.rufin.settings.SettingsText
import app.rufin.rufin.settings.SettingsTab
import app.rufin.rufin.settings.SearchedTab

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.Animatable
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.material3.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.*
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import app.rufin.rufin.shared.playback.PlaybackTransitionMode
import app.rufin.rufin.shared.playback.PlaybackOutput
import app.rufin.rufin.shared.playback.LoudnessNormalization
import app.rufin.rufin.shared.playback.LoudnessNormalizationScope
import app.rufin.rufin.shared.playback.VolumeScale
import app.rufin.rufin.downloads.AudioQualityControls
import app.rufin.rufin.shared.rufin_core.VisualizerStyle
import app.rufin.rufin.shared.rufin_core.VisualizerFrequencyScale
import app.rufin.rufin.shared.rufin_core.VisualizerWeighting
import app.rufin.rufin.settings.SettingsNumber
import app.rufin.rufin.core.translate
import app.rufin.rufin.shared.lyrics.LyricsAlignment
import app.rufin.rufin.shared.lyrics.LyricsTranslations
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.ui.LocalPlayerBottomPadding
import kotlinx.coroutines.launch
import kotlinx.coroutines.CancellationException
import java.util.Locale

internal enum class PlayerSettingsPage(val title: String) {
    PLAYER("Player"), EQUALIZER("Equalizer"), LYRICS("Lyrics"), VISUALIZER("Visualizer")
}

/** The player's settings page, as tabs: GTK's player settings over the fullscreen player's own switches, then
 *  the equalizer and the lyrics and visualizer settings. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PlayerSettingsScreen(player: PlayerConnection, initial: PlayerSettingsPage, onPage: (PlayerSettingsPage) -> Unit, onClose: () -> Unit) {
    val pager = rememberPagerState(initial.ordinal) { PlayerSettingsPage.entries.size }
    var visited by remember { mutableStateOf(setOf(initial.ordinal)) }
    val settledPage by remember { derivedStateOf { pager.settledPage } }
    LaunchedEffect(settledPage) { visited = visited + settledPage; onPage(PlayerSettingsPage.entries[settledPage]) }
    val fade = remember { Animatable(1f) }
    BackHandler(onBack = onClose)
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClose) { RufinIcon("rufin-go-previous-symbolic", translate("Back")) }
                Text(translate("Settings"), Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.titleLarge)
            }
            PagerTabs(pager, PlayerSettingsPage.entries.map { translate(it.title) }, fade)
            HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f).graphicsLayer { alpha = fade.value }, verticalAlignment = Alignment.Top,
                beyondViewportPageCount = PlayerSettingsPage.entries.size - 1) { index ->
                Box(Modifier.fillMaxSize()) {
                    if (index in visited) CompositionLocalProvider(LocalPlayerBottomPadding provides 0.dp) {
                        PlayerSettingsContent(player, PlayerSettingsPage.entries[index], active = index == settledPage, stage = true)
                    }
                }
            }
        }
    }
}

@Composable
internal fun PlayerSettingsContent(player: PlayerConnection, page: PlayerSettingsPage, active: Boolean = true,
    /** Whether the lyrics and the visualizer stand above their settings; their owner keeps the spectrum running. */
    stage: Boolean = false) {
    Column(Modifier.fillMaxSize()) {
    if (stage && active && player.currentId != null && (page == PlayerSettingsPage.LYRICS || page == PlayerSettingsPage.VISUALIZER))
        SettingsStage(player, page)
    SettingsPage(Modifier.weight(1f)) {
        if (player.settings == null) Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        else when (page) {
            PlayerSettingsPage.PLAYER -> {
                PlayerPlaybackSettings(player)
                app.rufin.rufin.settings.PlayerDisplaySettings(player)
            }
            PlayerSettingsPage.EQUALIZER -> EqualizerSettings(player, active)
            PlayerSettingsPage.LYRICS -> LyricsSettings(player)
            PlayerSettingsPage.VISUALIZER -> VisualizerSettings(player)
        }
    }
    }
}

/** The view a tab's settings change, kept above them in the player's colours: the playing lines, or the
 *  running spectrum. */
@Composable
private fun SettingsStage(player: PlayerConnection, page: PlayerSettingsPage) {
    val palette = rememberPlayerPalette(player, rememberArtwork(player.currentItem?.artworkBinding, player, 256, animated = true))
    // On the theme's own colours the stage is a box as the settings' rows are; on the cover's, the player's background.
    val surface = MaterialTheme.colorScheme.surface
    val box = MaterialTheme.colorScheme.surfaceContainer
    val ends = listOf(palette.top, palette.bottom).map { if (it == surface) box else it }
    MaterialTheme(colorScheme = palette.scheme) {
        Surface(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 2.dp).height(148.dp)
            .clip(RoundedCornerShape(18.dp)).drawBehind { drawRect(Brush.verticalGradient(ends)) },
            color = Color.Transparent, contentColor = MaterialTheme.colorScheme.onSurface) {
            if (page == PlayerSettingsPage.LYRICS) LyricsPanel(player, rememberLazyListState())
            else VisualizerView(player)
        }
    }
}

/** As GTK's player settings popover: audio processing stays with the receiver while casting, and speed and pitch
 *  are off while a bit-perfect output takes every sample unchanged. */
@Composable
private fun PlayerPlaybackSettings(player: PlayerConnection) {
    val local = player.playback?.controls?.playbackOutput !is PlaybackOutput.Remote
    val off = if (local) player.playbackRows?.processingOff else translate("Audio processing is unavailable while casting")
    SettingsGroup(description = off) {
        Transition(player, local, sameAlbum = false)
        Speed(player, off == null)
        PictureInPictureSwitch()
    }
}

/** The crossfade behavior, with a tip that says what each one does. Adaptive fits each overlap to what
 *  analysis measured and stays chosen without it: chosen while analysis is off, the dialog that turns it on follows. */
@Composable
internal fun TransitionMode(player: PlayerConnection, enabled: Boolean = true) {
    val playback = player.settings?.playback ?: return
    val mode = playback.transitionMode
    val texts = remember(mode) { transitionTexts(mode) }
    val withAnalysis = analysisFirst(player)
    PreferenceChoice(texts.title, mode.name,
        listOf(PlaybackTransitionMode.OFF.name to texts.off, PlaybackTransitionMode.FIXED.name to texts.fixed,
            PlaybackTransitionMode.ADAPTIVE.name to texts.adaptive),
        tip = {
            InfoTip(texts.tipLabel) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    texts.tip.forEach { behavior ->
                        Column {
                            Text(behavior.name, fontWeight = FontWeight.Bold)
                            Text(behavior.text)
                        }
                    }
                    Text(texts.tipNote)
                }
            }
        },
        enabled = { enabled }, select = {
            val chosen = PlaybackTransitionMode.valueOf(it)
            player.editPreferences { setTransitionMode(chosen) }
            if (chosen == PlaybackTransitionMode.ADAPTIVE && chosen != mode) withAnalysis {}
        })
}

/** Crossfade behavior, its options and the silence switch: the first rows of both GTK's playback page and its
 *  player settings. The same-album switch is among the options only where `sameAlbum` asks for it: the player's
 *  settings leave it to the playback page. */
@Composable
private fun Transition(player: PlayerConnection, enabled: Boolean = true, sameAlbum: Boolean = true) {
    val playback = player.settings?.playback ?: return
    val options = player.preferenceOptions ?: return
    val transitionDuration = if (LocalReduceMotion.current) 0 else 180
    fun change(edit: SettingsOwner.() -> Unit) { player.editPreferences(edit) }
    TransitionMode(player, enabled)
    val rows = player.playbackRows ?: return
    val texts = remember(playback.transitionMode) { transitionTexts(playback.transitionMode) }
    // The options and the silence switch slide in and out together, so a behavior that swaps them moves the rows
    // under them once. The seconds keep their title while they slide away.
    val enter = expandVertically(tween(transitionDuration)) + fadeIn(tween(transitionDuration))
    val exit = shrinkVertically(tween(transitionDuration)) + fadeOut(tween(transitionDuration))
    val secondsTitle = remember { arrayOf(texts.secondsTitle) }
    if (rows.crossfade) secondsTitle[0] = texts.secondsTitle
    AnimatedVisibility(rows.crossfade, enter = enter, exit = exit) {
        Column {
            SettingsSliderNumber(secondsTitle[0], playback.crossfadeSeconds.toDouble(),
                options.minCrossfadeSeconds.toDouble()..options.maxCrossfadeSeconds.toDouble(), 1.0, unit = "s",
                default = options.defaultCrossfadeSeconds.toDouble(), marks = options.crossfadeMarks, enabled = enabled) {
                change { setCrossfadeSeconds(it.toInt().toUByte()) }
            }
            if (sameAlbum) PreferenceSwitch("Skip same-album crossfade", playback.skipSameAlbumCrossfade, enabled) { change { setSkipSameAlbumCrossfade(it) } }
        }
    }
    AnimatedVisibility(rows.skipSilence, enter = enter, exit = exit) {
        SettingsSwitch(texts.skipSilenceTitle, playback.skipSilenceBetweenTracks, texts.skipSilenceSubtitle, enabled) {
            change { setSkipSilenceBetweenTracks(it) }
        }
    }
}

/** Speed and pitch: in the player settings, and under Speed on the playback page's Audio tab. */
@Composable
private fun Speed(player: PlayerConnection, enabled: Boolean = true) {
    val playback = player.settings?.playback ?: return
    val options = player.preferenceOptions ?: return
    fun change(edit: SettingsOwner.() -> Unit) { player.editPreferences(edit) }
    SettingsSliderNumber(translate("Playback speed"), playback.playbackRate, options.minPlaybackRate..options.maxPlaybackRate, .05,
        unit = "×", default = options.defaultPlaybackRate, marks = options.playbackRateMarks, enabled = enabled) { change { setPlaybackRate(it) } }
    PreferenceSwitch("Preserve pitch", playback.preservePitch, enabled) { change { setPreservePitch(it) } }
}

internal enum class PlaybackTab(override val title: String) : SettingsTab { Queue("Queue"), AutoDj("Auto DJ"), Audio("Audio"), Video("Video") }

@Composable
internal fun PlaybackPreferences(player: PlayerConnection, preferences: PreferencesConnection, sources: List<SourceSummary>, output: () -> Unit) {
    val state = player.settings ?: return
    val options = player.preferenceOptions ?: return
    val playback = state.playback
    val pager = rememberPagerState { PlaybackTab.entries.size }
    val fade = remember { Animatable(1f) }
    val scope = rememberCoroutineScope()
    val reduceMotion = LocalReduceMotion.current
    SearchedTab<PlaybackTab> { scope.launch { pager.showPage(it.ordinal, fade, reduceMotion) } }
    fun change(edit: SettingsOwner.() -> Unit) { player.editPreferences(edit) }
    // A bit-perfect output leaves the rows that change the sound off, their settings kept, and says why.
    val off = player.playbackRows?.processingOff
    Column(Modifier.fillMaxSize()) {
        PagerTabs(pager, PlaybackTab.entries.map { translate(it.title) }, fade)
        HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f).graphicsLayer { alpha = fade.value }, verticalAlignment = Alignment.Top) { index ->
        SettingsPage(Modifier.fillMaxSize()) {
            when (PlaybackTab.entries[index]) {
                PlaybackTab.Queue -> {
                    SettingsGroup {
                        Transition(player)
                        PreferenceSwitch("Skip unplayable tracks", playback.skipUnplayableTracks) { change { setSkipUnplayableTracks(it) } }
                        PreferenceSwitch("Clearing queue also clears the current song", state.display.clearQueueIncludesCurrent) { change { setClearQueueIncludesCurrent(it) } }
                    }
                    SettingsGroup(translate("Stream quality")) {
                        AudioQualityControls(playback.streamQuality) { quality -> quality?.let { change { setStreamQuality(it) } } }
                    }
                    preferences.applicationSettings?.let { application ->
                        SettingsGroup(translate("Stream quality on mobile data")) {
                            AudioQualityControls(application.mobileDataStreamQuality, follows = true) { quality ->
                                preferences.changePreference { setMobileDataStreamQuality(quality) }
                            }
                        }
                    }
                    SettingsGroup(translate("Stream cache")) {
                        val enabled = playback.streamCacheEnabled
                        val unbounded = 0.0..UInt.MAX_VALUE.toDouble()
                        SettingsSwitch(translate("Cache streamed tracks"), enabled,
                            summary = translate("Fetches the next tracks before they play and keeps played ones")) { change { setStreamCacheEnabled(it) } }
                        SettingsNumber(translate("Size in gigabytes"), playback.streamCacheGigabytes.toDouble(), 1.0..UInt.MAX_VALUE.toDouble(), enabled = enabled) {
                            change { setStreamCacheGigabytes((it as Number).toLong().toUInt()) }
                        }
                        preferences.applicationSettings?.let { application ->
                            SettingsNumber(translate("Tracks ahead on mobile data"), application.mobileDataStreamCacheAhead.toDouble(), unbounded, enabled = enabled) {
                                preferences.changePreference { setMobileDataStreamCacheAhead((it as Number).toLong().toUInt()) }
                            }
                        }
                        SettingsSwitch(translate("Skip on the local network"), playback.streamCacheSkipsLocal,
                            summary = translate("A server reached at its local address is not cached"), enabled = enabled) { skips ->
                            // No source says where its server is on this network, as GTK tells.
                            val refusal = if (skips) player.playbackOwner?.streamCacheLocalRefusal() else null
                            if (refusal != null) preferences.showFeedback(refusal)
                            else change { setStreamCacheSkipsLocal(skips) }
                        }
                    }
                }
                PlaybackTab.AutoDj -> {
                    preferences.applicationSettings?.let { application ->
                        SettingsGroup(description = translate("What Auto DJ and radio pick"), reset = SettingsSection.AUTO_DJ) {
                            // The share shows where a configured server recommends; unset reads as none.
                            if (showsServerRecommendations(sources)) SettingsSliderNumber(translate("Server recommendations"),
                                (application.serverRecommendationShare?.toInt() ?: 0).toDouble(), 0.0..100.0, options.serverRecommendationShareStep,
                                unit = "%", default = preferences.defaultServerRecommendationShare(), marks = options.serverRecommendationShareMarks,
                                summary = translate("Share of the picks that come from the server; Rufin picks the rest")) {
                                preferences.changePreference { setServerRecommendationShare(it.toInt().toUByte()) }
                            }
                            SimilarArtistsSwitch(preferences)
                            SettingsNumber(translate("Auto DJ refill threshold"), application.autoDjRefillThreshold.toDouble(),
                                options.minAutoDjRefillThreshold.toDouble()..options.maxAutoDjRefillThreshold.toDouble()) {
                                preferences.changePreference { setAutoDjRefillThreshold((it as Number).toInt().toUByte()) }
                            }
                            SettingsNumber(translate("Tracks per refill"), application.autoDjRefillCount.toDouble(),
                                options.minAutoDjRefillCount.toDouble()..options.maxAutoDjRefillCount.toDouble()) {
                                preferences.changePreference { setAutoDjRefillCount((it as Number).toInt().toUByte()) }
                            }
                            PreferenceChoice(translate("Same artist"), application.autoDjSameArtist.name,
                                listOf(SameArtist.FEW.name to translate("Few"), SameArtist.SOME.name to translate("Some"), SameArtist.MANY.name to translate("Many")),
                                select = { preferences.changePreference { setAutoDjSameArtist(SameArtist.valueOf(it)) } })
                            SettingsSwitch(translate("Skip low-rated tracks"), application.autoDjSkipLowRated,
                                summary = translate("Leave out tracks rated two stars or lower")) { preferences.changePreference { setAutoDjSkipLowRated(it) } }
                            SettingsSwitch(translate("Keep a steady tempo"), application.autoDjSteadyTempo,
                                summary = translate("Prefer tracks near the tempo of the one before; tracks without a tempo are unaffected")) { preferences.changePreference { setAutoDjSteadyTempo(it) } }
                        }
                    }
                }
                PlaybackTab.Audio -> {
                    SettingsGroup(description = off) {
                        SettingsRow(translate("Audio output"), modifier = Modifier.clickable(onClick = output))
                        LoudnessNormalizationChoice(player, off == null)
                        val rows = player.playbackRows
                        if (rows?.normalizationScope == true) PreferenceChoice(translate("Normalization scope"), playback.loudnessNormalizationScope.name,
                            listOf(LoudnessNormalizationScope.TRACK.name to translate("Track"), LoudnessNormalizationScope.ALBUM.name to translate("Album")),
                            enabled = { off == null }, select = { change { setLoudnessNormalizationScope(LoudnessNormalizationScope.valueOf(it)) } })
                        if (rows?.targetLoudness == true) SettingsSliderNumber(translate("Target loudness"), playback.ebuR128TargetLufs,
                            options.minEbuR128TargetLufs..options.maxEbuR128TargetLufs, .1, unit = "LUFS",
                            default = options.defaultEbuR128TargetLufs, marks = options.ebuR128TargetMarks, enabled = off == null) { change { setEbuR128TargetLufs(it) } }
                        val analysis = remember { analysisTexts() }
                        val form = state.application.analysisForm
                        PreferenceChoice(analysis.title, form.name,
                            listOf(AnalysisForm.OFF.name to analysis.off, AnalysisForm.AS_YOU_PLAY.name to analysis.asYouPlay,
                                AnalysisForm.WHOLE_LIBRARY.name to analysis.wholeLibrary),
                            summary = analysis.subtitle, select = { change { setAnalysisForm(AnalysisForm.valueOf(it)) } })
                        if (form == AnalysisForm.WHOLE_LIBRARY) {
                            SettingsSwitch(analysis.chargingTitle, state.application.analysisWhileCharging, analysis.chargingSubtitle) { change { setAnalysisWhileCharging(it) } }
                        }
                        PreferenceChoice(translate("Volume scale"), playback.volumeScale.name,
                            listOf(VolumeScale.PERCEPTUAL.name to translate("Perceptual"), VolumeScale.LINEAR.name to translate("Linear")),
                            select = { change { setVolumeScale(VolumeScale.valueOf(it)) } })
                        PreferenceSwitch("Audio fade on play/pause", playback.audioFadeOnStatusChange, off == null) { change { setAudioFadeOnStatusChange(it) } }
                    }
                    BitPerfectSettings(player, preferences)
                    SettingsGroup(translate("Speed"), description = off) { Speed(player, off == null) }
                }
                PlaybackTab.Video -> SettingsGroup {
                    SettingsSwitch(translate("Show video"), playback.showVideo,
                        summary = translate("Off plays videos as audio and hides the pairing entries")) { change { setShowVideo(it) } }
                    SettingsSwitch(translate("Lyrics on the picture"), playback.lyricsOnVideo,
                        summary = translate("A track's synced lyrics show as the subtitle on its video")) { change { setLyricsOnVideo(it) } }
                    SettingsText(translate("Preferred subtitle language"), playback.subtitleLanguage,
                        playback.subtitleLanguage.ifBlank { translate("A video plays its subtitles in this language, as its file names it: en, eng, ja") }) {
                        value -> change { setSubtitleLanguage(value.trim()) }
                    }
                    PictureInPictureSwitch()
                }
            }
        }
        }
    }
}

@Composable
internal fun SimilarArtistsSwitch(preferences: PreferencesConnection) {
    val application = preferences.applicationSettings ?: return
    SettingsSwitch(translate("Similar artists from ListenBrainz"), application.autoDjSimilarArtists,
        summary = translate("Look up the artists that listeners play alongside the current one")) { preferences.changePreference { setAutoDjSimilarArtists(it) } }
}

/** Loudness normalization. EBU R128 needs analysis: while it is off, the dialog that turns it on comes first. */
@Composable
internal fun LoudnessNormalizationChoice(player: PlayerConnection, enabled: Boolean = true) {
    val playback = player.settings?.playback ?: return
    val withAnalysis = analysisFirst(player)
    PreferenceChoice(translate("Loudness normalization"), playback.loudnessNormalization.name,
        listOf(LoudnessNormalization.OFF.name to translate("Off"), LoudnessNormalization.REPLAY_GAIN.name to "ReplayGain", LoudnessNormalization.EBU_R128.name to "EBU R128"),
        enabled = { enabled }, select = {
            val mode = LoudnessNormalization.valueOf(it)
            val apply = { player.editPreferences { setLoudnessNormalization(mode) } }
            if (mode == LoudnessNormalization.EBU_R128 && playback.loudnessNormalization != mode) withAnalysis(apply) else apply()
        })
}

@Composable
internal fun KaraokeModeSwitch(player: PlayerConnection, summary: String? = null) {
    val lyrics = player.settings?.lyrics ?: return
    SettingsSwitch(translate("Karaoke mode"), lyrics.karaokeMode, summary) { player.lyricsPreference { setKaraokeMode(it) } }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LyricsSettings(player: PlayerConnection) {
    val settings = player.settings ?: return
    val lyrics = settings.lyrics
    val options = player.preferenceOptions ?: return
    val defaults = options.defaultLyrics
    val fontSize = options.defaultLyricsFontSize.toDouble()
    var highlightEdit by remember { mutableStateOf(false) }
    val accent = MaterialTheme.colorScheme.primary
    fun change(edit: SettingsOwner.() -> Unit) { player.lyricsPreference(edit) }
    SettingsGroup(translate("Language and readings")) {
    PreferenceChoice(translate("Translations"), lyrics.translations, listOf(LyricsTranslations.OFF to translate("Off"),
        LyricsTranslations.INSTEAD to translate("In place of the lyrics"), LyricsTranslations.BELOW to translate("Below each line")),
        select = { change { setTranslations(it) } })
    SettingsText(translate("Translation language"), lyrics.preferredTranslationLanguage, lyrics.preferredTranslationLanguage.ifBlank { translate("System default") },
        enabled = lyrics.translations != LyricsTranslations.OFF) { change { setPreferredTranslationLanguage(it) } }
    PreferenceSwitch("Furigana", lyrics.showFurigana) { change { setShowFurigana(it) } }
    PreferenceSwitch("Romanization", lyrics.showRomanization) { change { setShowRomanization(it) } }
    }
    SettingsGroup(translate("Karaoke Playback")) {
    KaraokeModeSwitch(player)
    val highlightColor = lyrics.lyricsHighlightColor?.let(::playerLyricsColor) ?: accent
    ColorSetting("Karaoke highlight color", highlightColor) { highlightEdit = true }
    }
    SettingsGroup(translate("Typography")) {
    SettingsText(translate("Font family"), lyrics.fullscreenLyricsFontFamily.orEmpty(), lyrics.fullscreenLyricsFontFamily.orEmpty().ifBlank { translate("System default") }) {
        change { setFullscreenLyricsFontFamily(it.ifBlank { null }) }
    }
    val sizes = options.minLyricsFontSize.toDouble()..options.maxLyricsFontSize.toDouble()
    PreferenceSlider("Font size (px)", lyrics.fullscreenLyricsFontSize?.toDouble() ?: fontSize, sizes, 1.0, fontSize,
        listOf(sizes.start, 24.0, 36.0, 48.0, sizes.endInclusive).filter { it in sizes }.distinct()) {
        change { setFullscreenLyricsFontSize(it.toInt().toUShort()) }
    }
    }
    SettingsGroup(translate("Layout")) {
    PreferenceChoice(translate("Alignment"), lyrics.lyricsAlignment, listOf(LyricsAlignment.START to translate("Start"),
        LyricsAlignment.CENTER to translate("Center"), LyricsAlignment.END to translate("End")),
        select = { change { setLyricsAlignment(it) } })
    PreferenceSlider("Other lines opacity (%)", lyrics.inactiveLyricsOpacity * 100, 0.0..100.0, 1.0, defaults.inactiveLyricsOpacity * 100,
        listOf(0.0, 50.0, 100.0)) { change { setInactiveLyricsOpacity(it / 100.0) } }
    val scales = options.minInactiveLyricsScale * 100..options.maxInactiveLyricsScale * 100
    PreferenceSlider("Other lines size (%)", lyrics.inactiveLyricsScale * 100, scales, 1.0, defaults.inactiveLyricsScale * 100,
        listOf(scales.start, (scales.start + scales.endInclusive) / 2, scales.endInclusive)) { change { setInactiveLyricsScale(it / 100.0) } }
    val spacings = options.minLyricsLineSpacing.toDouble()..options.maxLyricsLineSpacing.toDouble()
    PreferenceSlider("Line spacing (px)", lyrics.lyricsLineSpacing.toDouble(), spacings, 1.0, defaults.lyricsLineSpacing.toDouble(),
        listOf(spacings.start, (spacings.start + spacings.endInclusive) / 2, spacings.endInclusive)) { change { setLyricsLineSpacing(it.toInt().toUShort()) } }
    }
    SettingsGroup(translate("Lyrics storage")) {
    PreferenceSwitch("Save lyrics automatically", lyrics.saveLyricsAutomatically) { change { setSaveLyricsAutomatically(it) } }
    PreferenceChoice(translate("Lyrics storage"), if (lyrics.saveLyricsAsSidecar) "sidecar" else "embedded",
        listOf("sidecar" to translate("Save in folder"), "embedded" to translate("Embed in track")),
        select = { change { setSaveLyricsAsSidecar(it == "sidecar") } })
    }
    SectionResetRow("Reset lyrics display", SettingsSection.LYRICS_DISPLAY)
    if (highlightEdit) PlayerColorDialog("Karaoke highlight color",
        lyrics.lyricsHighlightColor?.let(::playerLyricsColor) ?: accent,
        { highlightEdit = false },
        followAccent = lyrics.lyricsHighlightColor?.let { { change { setLyricsHighlightColor(null) }; highlightEdit = false } }) { color ->
        change { setLyricsHighlightColor(String.format(Locale.ROOT, "#%02x%02x%02x", (color.red * 255).toInt(), (color.green * 255).toInt(), (color.blue * 255).toInt())) }
        highlightEdit = false
    }
}

internal fun playerLyricsColor(value: String): Color {
    val red = value.substring(1, 3).toInt(16) / 255f
    val green = value.substring(3, 5).toInt(16) / 255f
    val blue = value.substring(5, 7).toInt(16) / 255f
    val alpha = if (value.length == 9) value.substring(7, 9).toInt(16) / 255f else 1f
    return Color(red, green, blue, alpha)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun VisualizerSettings(player: PlayerConnection) {
    val settings = player.settings ?: return
    val visualizer = settings.visualizer
    val appearance = visualizer.appearance
    val options = player.preferenceOptions ?: return
    val defaults = options.defaultVisualizerAppearance
    fun change(edit: SettingsOwner.() -> Unit) { player.visualizerAppearance(edit) }
    val slot = visualizer.selectedPreset?.toInt() ?: -1
    var colorEdit by remember { mutableStateOf<Int?>(null) }
    var nameAction by remember { mutableStateOf<String?>(null) }
    var presetName by remember { mutableStateOf("") }
    var importing by rememberSaveable { mutableStateOf<Boolean?>(null) }
    var transferText by rememberSaveable { mutableStateOf("") }
    var transferError by remember { mutableStateOf<String?>(null) }
    fun openTransfer(isImport: Boolean) {
        transferText = ""
        transferError = null
        importing = isImport
        if (!isImport) player.exportVisualizer { transferText = it }
    }
    val saveTarget = settings.visualizerSaveTarget
    val userPreset = saveTarget != null
    fun namePreset(action: String) {
        presetName = visualizer.presets.getOrNull(slot)
            ?.let { if (userPreset) it.name else translate(it.name) }.orEmpty()
        nameAction = action
    }
    fun savePreset() {
        if (saveTarget != null) player.visualizerPreset(saveTarget, true) else namePreset("Save")
    }
    val modified = visualizer.presets.getOrNull(slot)?.appearance != appearance
    SettingsGroup {
        PreferenceChoice(translate("Preset"), slot.toString(), (if (slot < 0) listOf("-1" to presetDisplayName(translate("Custom"), modified)) else emptyList()) + visualizer.presets.mapIndexed { index, preset ->
            val name = if (index < BuiltInPresets) translate(preset.name) else preset.name
            index.toString() to presetDisplayName(name, index == slot && modified)
        },
            select = { if (it != "-1") player.visualizerPreset(it.toULong(), false) })
        PresetActions(editEnabled = userPreset, saveEnabled = modified,
            save = ::savePreset,
            duplicate = { namePreset("Duplicate") }, rename = { namePreset("Rename") },
            importPreset = { openTransfer(true) }, exportPreset = { openTransfer(false) },
            delete = { saveTarget?.let { target -> change { deleteVisualizerPreset(target) } } },
        )
    }
    SettingsGroup(translate("Spectrum")) {
        PreferenceChoice(translate("FFT size"), settings.playback.visualizerFftSize.toString(),
            listOf(1024, 2048, 4096, 8192, 16384, 32768).map { it.toString() to it.toString() },
            select = { change { setVisualizerFftSize(it.toUInt()) } })
        PreferenceSwitch("Ignore playback volume", settings.playback.visualizerIgnoreVolume) { change { setVisualizerIgnoreVolume(it) } }
        PreferenceChoice(translate("Frequency scale"), appearance.frequencyScale.name,
            VisualizerFrequencyScale.entries.map { it.name to translate(when (it) {
                VisualizerFrequencyScale.ERB -> "ERB"
                VisualizerFrequencyScale.LOGARITHMIC -> "Logarithmic"
                VisualizerFrequencyScale.LINEAR -> "Linear"
            }) }, select = { change { setVisualizerFrequencyScale(VisualizerFrequencyScale.valueOf(it)) } })
        val minFrequencyRange = 20.0..appearance.maxFrequency - 1
        val maxFrequencyRange = appearance.minFrequency + 1..20000.0
        PreferenceSlider("Minimum frequency (Hz)", appearance.minFrequency, minFrequencyRange, 1.0, defaults.minFrequency,
            listOf(minFrequencyRange.start, (minFrequencyRange.start + minFrequencyRange.endInclusive) / 2, minFrequencyRange.endInclusive)) {
            change { setVisualizerMinFrequency(it) }
        }
        PreferenceSlider("Maximum frequency (Hz)", appearance.maxFrequency, maxFrequencyRange, 1.0, defaults.maxFrequency,
            listOf(maxFrequencyRange.start, (maxFrequencyRange.start + maxFrequencyRange.endInclusive) / 2, maxFrequencyRange.endInclusive)) {
            change { setVisualizerMaxFrequency(it) }
        }
        val minLevelRange = -120.0..appearance.maxDecibels - 1
        val maxLevelRange = appearance.minDecibels + 1..0.0
        PreferenceSlider("Minimum level (dB)", appearance.minDecibels, minLevelRange, 1.0, defaults.minDecibels,
            listOf(minLevelRange.start, -60.0, minLevelRange.endInclusive).distinct().filter { it in minLevelRange }) {
            change { setVisualizerMinDecibels(it) }
        }
        PreferenceSlider("Maximum level (dB)", appearance.maxDecibels, maxLevelRange, 1.0, defaults.maxDecibels,
            listOf(maxLevelRange.start, -40.0, maxLevelRange.endInclusive).distinct().filter { it in maxLevelRange }) {
            change { setVisualizerMaxDecibels(it) }
        }
        PreferenceChoice(translate("Weighting"), appearance.weighting.name,
            VisualizerWeighting.entries.map { it.name to when (it) {
                VisualizerWeighting.NONE -> translate("None")
                VisualizerWeighting.A -> "A"
                VisualizerWeighting.C -> "C"
            } }, select = { change { setVisualizerWeighting(VisualizerWeighting.valueOf(it)) } })
    }
    SettingsGroup(translate("Appearance")) {
    PreferenceChoice(translate("Style"), appearance.style.name, VisualizerStyle.entries.map { it.name to translate(when (it) {
        VisualizerStyle.SEGMENTED -> "Segmented bars"
        VisualizerStyle.SOLID -> "Solid bars"
        VisualizerStyle.ROUNDED -> "Rounded bars"
        VisualizerStyle.OUTLINE -> "Outline bars"
        VisualizerStyle.LINE -> "Spectrum line"
        VisualizerStyle.FILLED -> "Filled spectrum"
        VisualizerStyle.MIRRORED -> "Mirrored bars"
        VisualizerStyle.CIRCULAR -> "Circular spectrum"
        VisualizerStyle.RIBBON -> "Ribbon"
        VisualizerStyle.HALO -> "Halo"
    }) },
        select = { change { setVisualizerStyle(VisualizerStyle.valueOf(it)) } })
    PreferenceSlider("Bar count", appearance.barCount.toDouble(), 8.0..256.0, 1.0, defaults.barCount.toDouble(),
        listOf(8.0, 64.0, 128.0, 192.0, 256.0)) { change { setVisualizerBarCount(it.toUInt()) } }
    PreferenceSwitch("Mirrored", appearance.mirrored) { change { setVisualizerMirrored(it) } }
    PreferenceSwitch("Shadow", appearance.shadow) { change { setVisualizerShadow(it) } }
    if (appearance.shadow) {
        PreferenceSlider("Height (%)", appearance.shadowRatio * 100, 0.0..95.0, 1.0, defaults.shadowRatio * 100, listOf(0.0, 50.0, 95.0)) { change { setVisualizerShadowRatio(it / 100.0) } }
        PreferenceSlider("Opacity (%)", appearance.shadowOpacity * 100, 0.0..100.0, 1.0, defaults.shadowOpacity * 100, listOf(0.0, 50.0, 100.0)) { change { setVisualizerShadowOpacity(it / 100.0) } }
        PreferenceSlider("Brightness (%)", appearance.shadowBrightness * 100, 0.0..200.0, 1.0, defaults.shadowBrightness * 100, listOf(0.0, 100.0, 200.0)) { change { setVisualizerShadowBrightness(it / 100.0) } }
        PreferenceSwitch("Fit to height", appearance.shadowFit) { change { setVisualizerShadowFit(it) } }
    }
    val accent = MaterialTheme.colorScheme.primary
    PreferenceSwitch("Use accent color", (appearance.colors == null)) { enabled ->
        if (enabled) change { setVisualizerColors(null) }
        else {
            player.bridge?.defaultVisualizerColors(app.rufin.rufin.core.AndroidRgb(accent.red, accent.green, accent.blue))?.let { colors ->
                change { setVisualizerColors(colors.map { listOf(it.red, it.green, it.blue) }) }
            }
        }
    }
    if (appearance.colors != null) {
        val colors = appearance.colors!!
        for (index in 0..1) {
            val color = colors[index]
            ColorSetting(if (index == 0) "Gradient start" else "Gradient end",
                Color(color[0], color[1], color[2])) { colorEdit = index }
        }
    }
    PreferenceSlider("Bar spacing (px)", appearance.spacing, 0.0..12.0, .5, defaults.spacing, listOf(0.0, 6.0, 12.0)) { change { setVisualizerSpacing(it) } }
    PreferenceSlider("Opacity (%)", appearance.opacity * 100, 0.0..100.0, 1.0, defaults.opacity * 100, listOf(0.0, 50.0, 100.0)) { change { setVisualizerOpacity(it / 100.0) } }
    PreferenceSlider("Frame rate limit", visualizer.fpsLimit.toDouble(), 1.0..180.0, 1.0, options.defaultVisualizerFpsLimit.toDouble(),
        listOf(1.0, 30.0, 60.0, 120.0, 180.0)) { player.visualizerFrameLimit(it.toInt()) }
    }
    SettingsGroup(translate("Motion")) {
    PreferenceSlider("Rise speed (%)", appearance.rise * 100, 1.0..100.0, 1.0, defaults.rise * 100, listOf(1.0, 50.0, 100.0)) { change { setVisualizerRise(it / 100.0) } }
    PreferenceSlider("Fall speed (%)", appearance.fall * 100, 1.0..100.0, 1.0, defaults.fall * 100, listOf(1.0, 50.0, 100.0)) { change { setVisualizerFall(it / 100.0) } }
    PreferenceSwitch("Show peak markers", appearance.peaks) { change { setVisualizerPeaks(it) } }
    PreferenceSlider("Peak hold (seconds)", appearance.peakHold, 0.0..5.0, .1, defaults.peakHold, listOf(0.0, 2.5, 5.0)) { change { setVisualizerPeakHold(it) } }
    PreferenceSlider("Peak fall speed (% per second)", appearance.peakFall * 100, 1.0..200.0, 1.0, defaults.peakFall * 100, listOf(1.0, 100.0, 200.0)) { change { setVisualizerPeakFall(it / 100.0) } }
    }
    SettingsGroup { PreferenceSlider("Lyrics background opacity", appearance.fullscreenLyricsOpacity * 100, 0.0..100.0, 1.0, defaults.fullscreenLyricsOpacity * 100, listOf(0.0, 50.0, 100.0)) { change { setVisualizerFullscreenLyricsOpacity(it / 100.0) } } }
    SectionResetRow("Reset appearance", SettingsSection.VISUALIZER_APPEARANCE)
    nameAction?.let { action ->
        PresetNameDialog(action, presetName, { presetName = it }, { nameAction = null }) {
            change {
                if (action == "Rename") saveTarget?.let { renameVisualizerPreset(it, presetName) }
                else saveVisualizerPreset(presetName)
            }
            nameAction = null
        }
    }
    importing?.let { isImport ->
        val displayName = visualizer.presets.getOrNull(slot)?.let { if (userPreset) it.name else translate(it.name) } ?: translate("Custom")
        PresetTransferDialog(isImport, transferText, { transferText = it; transferError = null },
            transferError, { transferError = it }, "$displayName.json", "application/json", {
                player.model.runAction {
                    try { player.importVisualizer(transferText); importing = null }
                    catch (cancelled: CancellationException) { throw cancelled }
                    catch (error: Exception) { transferError = error.message }
                }
            }, { importing = null })
    }
    colorEdit?.let { endpoint ->
        val color = appearance.colors!![endpoint]
        PlayerColorDialog(if (endpoint == 0) "Gradient start" else "Gradient end", Color(color[0], color[1], color[2]),
            { colorEdit = null }) { selected ->
            val colors = appearance.colors!!.toMutableList()
            colors[endpoint] = listOf(selected.red, selected.green, selected.blue)
            change { setVisualizerColors(colors) }; colorEdit = null
        }
    }
}

/** A row that puts [section] back to its defaults, shown while it is off them. */
@Composable
private fun SectionResetRow(label: String, section: SettingsSection) {
    if (!sectionChanged(section)) return
    val sections = LocalSettingsSections.current
    val reset = confirmedReset { sections?.resetSection(section) }
    SettingsGroup {
        SettingsRow(translate(label),
            leading = { RufinIcon("rufin-edit-undo-symbolic", null, Modifier.size(24.dp)) },
            modifier = Modifier.clickable(onClick = reset))
    }
}

@Composable
private fun ColorSetting(label: String, color: Color, edit: () -> Unit) {
    SettingsRow(translate(label),
        leading = { Surface(Modifier.size(28.dp), RoundedCornerShape(8.dp), color = color) {} },
        modifier = Modifier.clickable(onClick = edit))
}

@Composable
private fun PreferenceSwitch(label: String, checked: Boolean, enabled: Boolean = true, change: (Boolean) -> Unit) {
    SettingsSwitch(translate(label), checked, enabled = enabled, change = change)
}

@Composable
private fun PreferenceSlider(label: String, value: Double, range: ClosedFloatingPointRange<Double>, step: Double, default: Double?,
    marks: List<Double> = emptyList(), change: (Double) -> Unit) {
    val open = range.endInclusive > range.start
    SettingsSliderNumber(translate(label), value, range, step, default = default?.takeIf { it in range },
        marks = if (open) marks else emptyList(), enabled = open, save = change)
}

@Composable
private fun PlayerColorDialog(label: String, initial: Color, onDismiss: () -> Unit,
    /** Drops the colour, so the accent shows again; none where it already does. */
    followAccent: (() -> Unit)? = null, save: (Color) -> Unit) {
    var red by remember { mutableFloatStateOf(initial.red) }
    var green by remember { mutableFloatStateOf(initial.green) }
    var blue by remember { mutableFloatStateOf(initial.blue) }
    AlertDialog(onDismissRequest = onDismiss, title = { Text(translate(label)) }, text = {
        Column {
            Surface(Modifier.fillMaxWidth().height(64.dp), color = Color(red, green, blue)) {}
            PreferenceSlider("Red", red * 255.0, 0.0..255.0, 1.0, null) { red = it.toFloat() / 255 }
            PreferenceSlider("Green", green * 255.0, 0.0..255.0, 1.0, null) { green = it.toFloat() / 255 }
            PreferenceSlider("Blue", blue * 255.0, 0.0..255.0, 1.0, null) { blue = it.toFloat() / 255 }
        }
    }, confirmButton = { TextButton({ save(Color(red, green, blue)) }) { Text(translate("Save")) } },
        dismissButton = {
            Row {
                followAccent?.let { TextButton(it) { Text(translate("Use accent color")) } }
                TextButton(onDismiss) { Text(translate("Cancel")) }
            }
        })
}
