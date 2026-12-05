package app.rufin.rufin.player

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.ui.unit.IntSize
import androidx.compose.animation.expandVertically
import androidx.compose.foundation.horizontalScroll
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import app.rufin.rufin.browse.OnBand
import app.rufin.rufin.shared.rufin_core.Share
import app.rufin.rufin.shared.rufin_core.ShareExpiry
import app.rufin.rufin.shared.rufin_core.ShareOptions
import app.rufin.rufin.browse.showcaseBand
import app.rufin.rufin.core.AndroidLyricsDocument
import app.rufin.rufin.core.AndroidLyricsLine
import app.rufin.rufin.core.translate
import app.rufin.rufin.settings.LocalReduceMotion
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.Cover
import app.rufin.rufin.ui.CoverShape
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.SegmentedChoice
import app.rufin.rufin.ui.PagerTabs
import androidx.compose.animation.core.Animatable
import app.rufin.rufin.ui.rememberArtwork
import app.rufin.rufin.ui.RufinSheet
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import kotlin.math.absoluteValue

/** What a share sends: a card of the item, a card of lines of its lyrics, or its link on its server. */
internal enum class ShareKind { SONG, LYRICS, LINK }

/** What the share sheet shares: the item's card, its link when its server has one, and the playing
 *  track's lyrics. `card` names the card: Song, Album, Artist or Playlist. */
internal class ShareSubject(val title: String, val subtitle: String, val artwork: ByteArray?, val card: String,
    val share: Share?, val lyrics: Boolean)

/** Where a card takes its colours: the track's cover, the app theme, or a fixed colour. */
internal enum class CardColours {
    DYNAMIC, THEME, STATIC;

    val title get() = when (this) { DYNAMIC -> translate("Dynamic"); THEME -> translate("Theme"); STATIC -> translate("Static") }
}

/** The cards' colours, kept while the sheet closes to pick lyrics lines. */
internal class ShareCardStyle {
    var colours by mutableStateOf(CardColours.DYNAMIC)
    var fixed by mutableStateOf(staticColours.first())
}

/** The fixed colours Static offers. */
private val staticColours = listOf(Color(0xFF3F6FD8), Color(0xFF2E9E62), Color(0xFFE0A100),
    Color(0xFFD9483B), Color(0xFF7E57C2), Color(0xFFD65DB1))

/** A card fits about this many characters before its text gets too small. */
private const val SHARE_CHARACTERS = 150

/** The selection after a tap on line `index`: lines stay one run, as on a card. A tap next to the run
 *  extends it, on its end shortens it, and anywhere else starts again there. */
internal fun lyricsSelectionAfterTap(lines: List<String>, selection: List<Int>, index: Int): List<Int> {
    val characters = { picked: List<Int> -> picked.sumOf { lines[it].length } }
    val next = when {
        selection.isEmpty() -> listOf(index)
        index == selection.first() || index == selection.last() -> selection - index
        index in selection -> listOf(index)
        index == selection.first() - 1 -> listOf(index) + selection
        index == selection.last() + 1 -> selection + index
        else -> listOf(index)
    }
    return if (characters(next) <= SHARE_CHARACTERS || next.size == 1) next else selection
}

/** The text of a lyrics line: its own, or its voices' lines one under the other. */
internal fun lyricsShareText(line: AndroidLyricsLine): String =
    line.text.ifBlank { line.cueLines.joinToString("\n") { it.text } }

/** The lines a lyrics card starts with: the playing line and those after it that fit the card. */
internal fun defaultShareLines(document: AndroidLyricsDocument, positionMillis: ULong): List<Int> {
    val texts = document.lines.map(::lyricsShareText)
    val playing = document.lines.indexOfLast { it.startMillis != null && it.startMillis!! <= positionMillis }.coerceAtLeast(0)
    val first = (playing until texts.size).firstOrNull { texts[it].isNotBlank() } ?: return emptyList()
    var picked = listOf(first)
    while (picked.size < 4) {
        val next = picked.last() + 1
        if (next >= texts.size || texts[next].isBlank()) break
        val longer = lyricsSelectionAfterTap(texts, picked, next)
        if (longer.size == picked.size) break
        picked = longer
    }
    return picked
}

/** The share sheet: the item's card, a lyrics card when the playing track has lyrics, and its link when
 *  its server has one, side by side. Every Share opens it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ShareSheet(player: PlayerConnection, subject: ShareSubject, initial: ShareKind, style: ShareCardStyle,
    chosenLines: List<Int>?, onEditLyrics: ((List<Int>) -> Unit)?, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val reduceMotion = LocalReduceMotion.current
    val duration = if (reduceMotion) 0 else 280
    if (subject.lyrics) LaunchedEffect(player.currentId, player.bridge) { player.requestLyrics() }
    val document = player.currentLyrics?.document?.takeIf { subject.lyrics && it.lines.isNotEmpty() }
    val selection = remember(document, chosenLines) { document?.let { chosenLines ?: defaultShareLines(it, player.positionNow()) }.orEmpty() }
    val lines = selection.mapNotNull { document?.lines?.getOrNull(it)?.let(::lyricsShareText) }
    val kinds = listOfNotNull(ShareKind.SONG, ShareKind.LYRICS.takeIf { lines.isNotEmpty() }, ShareKind.LINK.takeIf { subject.share != null })
    val pager = rememberPagerState(kinds.indexOf(initial).coerceAtLeast(0)) { kinds.size }
    val fade = remember { Animatable(1f) }
    val link = remember { LinkChoices() }
    val layers = listOf(rememberGraphicsLayer(), rememberGraphicsLayer())
    val artwork = rememberArtwork(subject.artwork, player, with(LocalDensity.current) { 320.dp.roundToPx() })
    val scheme = MaterialTheme.colorScheme
    val fill by animateColorAsState(when (style.colours) { CardColours.THEME -> scheme.primary; CardColours.STATIC -> style.fixed
        CardColours.DYNAMIC -> Color.Transparent }, tween(duration), label = "shareCardFill")
    val content by animateColorAsState(when (style.colours) {
        CardColours.DYNAMIC -> OnBand
        CardColours.THEME -> scheme.onPrimary
        CardColours.STATIC -> if (style.fixed.luminance() > .5f) Color.Black.copy(alpha = .87f) else Color.White
    }, tween(duration), label = "shareCardContent")
    val shown = kinds[pager.targetPage]
    RufinSheet(onDismissRequest = onDismiss, sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).imePadding().padding(bottom = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            // The kinds name their cards over the pager; the other card peeks in beside the one shown and grows as
            // it comes in.
            if (kinds.size > 1) PagerTabs(pager, kinds.map { kind -> when (kind) { ShareKind.SONG -> translate(subject.card)
                ShareKind.LYRICS -> translate("Lyrics"); ShareKind.LINK -> translate("Link") } }, fade,
                Modifier.widthIn(max = 480.dp).padding(bottom = 16.dp))
            HorizontalPager(pager, Modifier.fillMaxWidth().widthIn(max = 480.dp).graphicsLayer { alpha = fade.value }, contentPadding = PaddingValues(horizontal = 44.dp),
                pageSpacing = 12.dp, verticalAlignment = Alignment.CenterVertically) { page ->
                val scaled = Modifier.graphicsLayer {
                    val away = ((pager.currentPage - page) + pager.currentPageOffsetFraction).absoluteValue.coerceIn(0f, 1f)
                    val scale = 1f - .08f * away
                    scaleX = scale
                    scaleY = scale
                }
                when (kinds[page]) {
                    ShareKind.SONG -> ShareCard(layers[0], artwork, fill, content, false, scaled) { SongCardContent(subject, artwork, content) }
                    ShareKind.LYRICS -> ShareCard(layers[1], artwork, fill, content, true, scaled) { LyricsCardContent(subject, artwork, lines, content) }
                    ShareKind.LINK -> LinkPage(subject, artwork, link, scaled)
                }
            }
            Spacer(Modifier.height(8.dp))
            AnimatedVisibility(shown != ShareKind.LINK, enter = expandVertically(tween(duration)) + fadeIn(tween(duration)),
                exit = shrinkVertically(tween(duration)) + fadeOut(tween(duration / 2))) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Spacer(Modifier.height(12.dp))
                    ColourChoice(style)
                }
            }
            AnimatedVisibility(shown == ShareKind.LYRICS && onEditLyrics != null,
                enter = expandVertically(tween(duration)) + fadeIn(tween(duration)),
                exit = shrinkVertically(tween(duration)) + fadeOut(tween(duration / 2))) {
                FilledTonalButton({ onEditLyrics?.invoke(selection) }, Modifier.padding(top = 12.dp)) {
                    RufinIcon("rufin-document-edit-symbolic", null, Modifier.size(18.dp))
                    Spacer(Modifier.width(8.dp))
                    Text(translate("Edit Lyrics"))
                }
            }
            Spacer(Modifier.height(20.dp))
            Button({
                val share = subject.share
                if (kinds[pager.currentPage] == ShareKind.LINK && share != null) {
                    player.model.browse.share(context, share.target, link.options())
                    onDismiss()
                } else scope.launch {
                    shareImage(context, layers[if (kinds[pager.currentPage] == ShareKind.SONG) 0 else 1],
                        if (kinds[pager.currentPage] == ShareKind.SONG) "song.png" else "lyrics.png")
                    onDismiss()
                }
            }, Modifier.fillMaxWidth().padding(horizontal = 24.dp).height(52.dp)) {
                RufinIcon("rufin-share-symbolic", null, Modifier.size(20.dp))
                Spacer(Modifier.width(8.dp))
                Text(translate("Share"), style = MaterialTheme.typography.titleMedium)
            }
        }
    }
}

/** The Link page's choices, kept while the pager moves. */
private class LinkChoices {
    var expiry by mutableStateOf(ShareExpiry.SERVER_DEFAULT)
    var description by mutableStateOf("")
    var downloadable by mutableStateOf(false)

    fun options() = ShareOptions(expiry, description, downloadable)
}

/** Expires' choices, in GTK's order. */
private val expiries = listOf(ShareExpiry.SERVER_DEFAULT to "Server default", ShareExpiry.DAY to "1 day",
    ShareExpiry.WEEK to "1 week", ShareExpiry.MONTH to "1 month", ShareExpiry.YEAR to "1 year")

/** The Link page: the item, and when its server makes the link, how long it lasts, what it says and,
 *  where the server lets Rufin say so, whether it downloads. */
@Composable
private fun LinkPage(subject: ShareSubject, artwork: Cover, link: LinkChoices, modifier: Modifier) {
    val dialog = subject.share?.dialog
    Surface(modifier.fillMaxWidth(), RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainer) {
        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Artwork(artwork, Modifier.size(56.dp))
                Column(Modifier.weight(1f)) {
                    Text(subject.title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold, maxLines = 2)
                    Text(subject.subtitle, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
            if (dialog != null) {
                // How long the link lasts, picked from a menu as a form's field, over its description.
                var choosing by remember { mutableStateOf(false) }
                ExposedDropdownMenuBox(choosing, { choosing = it }) {
                    OutlinedTextField(translate(expiries.first { it.first == link.expiry }.second), {},
                        Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable).fillMaxWidth(),
                        readOnly = true, singleLine = true, label = { Text(translate("Expires")) },
                        trailingIcon = { RufinIcon("rufin-pan-down-symbolic", null, Modifier.size(16.dp)) })
                    ExposedDropdownMenu(choosing, { choosing = false }) {
                        expiries.forEach { (expiry, title) ->
                            DropdownMenuItem({ Text(translate(title)) }, { link.expiry = expiry; choosing = false },
                                leadingIcon = {
                                    if (expiry == link.expiry) RufinIcon("rufin-object-select-symbolic", null, Modifier.size(18.dp))
                                    else Spacer(Modifier.size(18.dp))
                                })
                        }
                    }
                }
                OutlinedTextField(link.description, { link.description = it }, Modifier.fillMaxWidth(),
                    label = { Text(translate("Description")) }, singleLine = true)
                if (dialog.downloadable) Row(Modifier.fillMaxWidth().clickable { link.downloadable = !link.downloadable },
                    verticalAlignment = Alignment.CenterVertically) {
                    Text(translate("Allow downloading"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                    Switch(link.downloadable, { link.downloadable = it })
                }
            }
        }
    }
}

/** Dynamic, Theme and Static as segmented buttons; picked, Static opens its colours under them. */
@Composable
private fun ColourChoice(style: ShareCardStyle) {
    val reduceMotion = LocalReduceMotion.current
    val duration = if (reduceMotion) 0 else 280
    val grow = if (reduceMotion) snap() else spring(dampingRatio = .9f, stiffness = Spring.StiffnessMediumLow,
        visibilityThreshold = IntSize.VisibilityThreshold)
    Column(Modifier.padding(horizontal = 24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        SegmentedChoice(CardColours.entries, style.colours, { style.colours = it }) { option -> Text(option.title, maxLines = 1) }
        // Static's colours open under the choices while it is picked.
        AnimatedVisibility(style.colours == CardColours.STATIC, enter = expandVertically(grow) + fadeIn(tween(duration, delayMillis = duration / 4)),
            exit = shrinkVertically(grow) + fadeOut(tween(duration / 2))) {
            Row(Modifier.padding(top = 14.dp).horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                staticColours.forEachIndexed { index, colour ->
                    val chosen = colour == style.fixed
                    Box(Modifier.size(32.dp)
                        .animateEnterExit(enter = scaleIn(if (reduceMotion) snap() else spring(dampingRatio = .6f,
                            stiffness = Spring.StiffnessMediumLow), initialScale = .4f) + fadeIn(tween(duration, delayMillis = index * 35)))
                        .clip(CircleShape).background(colour)
                        .border(if (chosen) BorderStroke(2.dp, MaterialTheme.colorScheme.onSurface) else BorderStroke(0.dp, Color.Transparent), CircleShape)
                        .semantics { selected = chosen }.clickable { style.fixed = colour })
                }
            }
        }
    }
}

/** A card in the chosen colours, drawn into `layer` for sharing. */
@Composable
private fun ShareCard(layer: GraphicsLayer, artwork: Cover, fill: Color, content: Color, portrait: Boolean, modifier: Modifier,
    body: @Composable ColumnScope.() -> Unit) {
    // Lyrics take a 4:5 card; a song card is as tall as its full-width cover and text.
    Box(modifier.fillMaxWidth().then(if (portrait) Modifier.aspectRatio(4f / 5f) else Modifier).drawWithContent {
        layer.record { this@drawWithContent.drawContent() }
        drawLayer(layer)
    }.clip(RoundedCornerShape(24.dp)).then(showcaseBand(artwork.image?.band)).background(fill)) {
        CompositionLocalProvider(LocalContentColor provides content) {
            Column(Modifier.fillMaxWidth().then(if (portrait) Modifier.fillMaxHeight() else Modifier).padding(24.dp), content = body)
        }
    }
}

@Composable
private fun ColumnScope.SongCardContent(subject: ShareSubject, artwork: Cover, content: Color) {
    Artwork(artwork, Modifier.fillMaxWidth().aspectRatio(1f))
    Spacer(Modifier.height(16.dp))
    Text(subject.title, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold, maxLines = 2)
    Text(subject.subtitle, style = MaterialTheme.typography.bodyLarge, maxLines = 1, color = content.copy(alpha = .8f))
    Spacer(Modifier.height(12.dp))
    ShareMark()
}

@Composable
private fun ColumnScope.LyricsCardContent(subject: ShareSubject, artwork: Cover, lines: List<String>, content: Color) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Artwork(artwork, Modifier.size(44.dp))
        Column {
            Text(subject.title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold, maxLines = 1)
            Text(subject.subtitle, style = MaterialTheme.typography.bodySmall, maxLines = 1, color = content.copy(alpha = .8f))
        }
    }
    Box(Modifier.weight(1f).fillMaxWidth().padding(vertical = 16.dp), contentAlignment = Alignment.CenterStart) {
        BasicText(lines.joinToString("\n"), Modifier.fillMaxWidth(),
            style = TextStyle(color = content, fontWeight = FontWeight.Bold, lineHeight = 1.3.em),
            autoSize = TextAutoSize.StepBased(12.sp, 36.sp, 1.sp))
    }
    ShareMark()
}

@Composable
private fun ShareMark() {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        RufinIcon("rufin-cover-fallback-symbolic", null, Modifier.size(18.dp), LocalContentColor.current)
        Text("Rufin", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
    }
}

/** Saves the card as a PNG and opens Android's share sheet with it. */
private suspend fun shareImage(context: Context, layer: GraphicsLayer, name: String) {
    val image = layer.toImageBitmap().asAndroidBitmap().let {
        // A hardware bitmap cannot be compressed; a plain copy can.
        if (it.config != Bitmap.Config.ARGB_8888) it.copy(Bitmap.Config.ARGB_8888, false) else it
    }
    sharePng(context, name) { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
}

/** Writes a PNG named `name` and opens Android's share sheet with it. */
internal suspend fun sharePng(context: Context, name: String, write: (java.io.OutputStream) -> Unit) {
    val uri = withContext(Dispatchers.IO) {
        val file = File(File(context.cacheDir, "shared").apply { mkdirs() }, name)
        file.outputStream().use(write)
        FileProvider.getUriForFile(context, "${context.packageName}.share", file)
    }
    // The clip carries the read grant to the chooser's preview as well as to the app picked.
    val send = Intent(Intent.ACTION_SEND).setType("image/png").putExtra(Intent.EXTRA_STREAM, uri)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    send.clipData = ClipData.newRawUri(null, uri)
    context.startActivity(Intent.createChooser(send, translate("Share")))
}
