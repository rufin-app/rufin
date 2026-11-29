package app.rufin.rufin.browse

import app.rufin.rufin.ui.PageLoading

import app.rufin.rufin.shared.library.FavoriteTarget
import app.rufin.rufin.shared.rufin_core.MetadataItemId
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.rufin.rufin.ui.CoverShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.rufin.rufin.app.RufinConnection
import app.rufin.rufin.core.translate
import app.rufin.rufin.metadata.MetadataEditorScreen
import app.rufin.rufin.player.PlayerConnection
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.shared.rufin_core.MediaDetails
import app.rufin.rufin.shared.rufin_core.MediaDetailsItem
import app.rufin.rufin.shared.rufin_core.Route
import app.rufin.rufin.ui.Artwork
import app.rufin.rufin.ui.CopyIconButton
import app.rufin.rufin.ui.DetailLinkIcon
import app.rufin.rufin.ui.ErrorNotice
import app.rufin.rufin.ui.RufinIcon
import app.rufin.rufin.ui.rememberArtwork
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MediaDetailsDialog(
    model: RufinConnection, browse: BrowseConnection, item: BrowseItem,
    player: PlayerConnection, onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val initial = remember(item.row.target, item.row.route) {
        when (val target = item.row.target) {
            is FavoriteTarget.Album -> MediaDetailsItem.Album(target.v1)
            is FavoriteTarget.Artist -> MediaDetailsItem.Artist(target.v1, item.row.route is Route.AlbumArtistDetail)
            else -> MediaDetailsItem.Track(item.row.mediaUri)
        }
    }
    var target by remember(initial) { mutableStateOf(initial) }
    var history by remember(initial) { mutableStateOf(emptyList<MediaDetailsItem>()) }
    var revision by remember { mutableIntStateOf(0) }
    var editing by remember { mutableStateOf(false) }
    var data by remember(target, revision) { mutableStateOf<MediaDetails?>(null) }
    var failure by remember(target, revision) { mutableStateOf<Throwable?>(null) }
    LaunchedEffect(target, revision, browse.library) {
        try { data = withContext(Dispatchers.IO) { browse.library?.mediaDetails(target) } }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (error: Exception) { failure = error }
    }
    val editor = when (val id = target) {
        is MediaDetailsItem.Track -> MetadataItemId.Track(id.v1)
        is MediaDetailsItem.Album -> MetadataItemId.Album(id.v1)
        is MediaDetailsItem.Artist -> MetadataItemId.Artist(id.mediaUri)
    }
    val heading = data?.heading ?: translate(when (target) {
        is MediaDetailsItem.Album -> "Album details"; is MediaDetailsItem.Artist -> "Artist details"; is MediaDetailsItem.Track -> "Track details"
    })
    fun back() {
        if (history.isEmpty()) onDismiss()
        else { target = history.last(); history = history.dropLast(1) }
    }
    Dialog(onDismissRequest = ::back,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        Surface(Modifier.fillMaxSize()) {
            Scaffold(topBar = {
                TopAppBar(title = { Text(heading) }, navigationIcon = {
                    IconButton(::back) { RufinIcon("rufin-go-previous-symbolic", translate("Back")) }
                }, actions = {
                    if (data?.canEdit == true) IconButton({ editing = true }) {
                        RufinIcon("rufin-document-edit-symbolic", translate("Edit metadata"))
                    }
                })
            }) { padding ->
                if (failure != null) Column(Modifier.padding(padding).padding(24.dp)) {
                    ErrorNotice(failure!!)
                    TextButton({ revision++ }) { Text(translate("Retry")) }
                } else data?.let { details ->
                    val artwork = rememberArtwork(details.artworkBinding, player, with(LocalDensity.current) { 86.dp.roundToPx() })
                    Column(Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState())
                        .padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(24.dp)) {
                        Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                            Artwork(artwork, Modifier.size(72.dp))
                            Column(Modifier.weight(1f)) {
                                Text(details.title, style = MaterialTheme.typography.titleLarge)
                                if (details.subtitle.isNotBlank()) Text(details.subtitle,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
                            }
                        }
                        // The format at a glance is no row: the strip keeps a surface of its own.
                        if (details.audioSummary.isNotEmpty()) Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainer) {
                            Row(Modifier.fillMaxWidth().padding(vertical = 12.dp, horizontal = 8.dp)) {
                                details.audioSummary.forEach { field ->
                                    Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                                        Text(field.value, style = MaterialTheme.typography.titleSmall)
                                        Text(field.label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                        }
                        details.sections.forEach { section ->
                            SettingsGroup(section.title) {
                                // A field is a plain line: its name in a column of its own, then its value.
                                section.fields.forEach { field ->
                                    Row(Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(start = 8.dp, top = 4.dp, bottom = 4.dp),
                                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                                        Text(field.label, Modifier.width(112.dp), style = MaterialTheme.typography.bodyMedium,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                                        SelectionContainer(Modifier.weight(1f)) {
                                            val linkColor = MaterialTheme.colorScheme.primary
                                            Text(buildAnnotatedString {
                                                if (field.links.isEmpty()) append(field.value)
                                                else field.links.forEachIndexed { index, part ->
                                                    val next = part.target
                                                    if (next == null) append(part.text)
                                                    else withLink(LinkAnnotation.Clickable(index.toString(),
                                                        TextLinkStyles(SpanStyle(color = linkColor))) {
                                                        history = history + target
                                                        target = next
                                                    }) { append(part.text) }
                                                }
                                            }, style = MaterialTheme.typography.bodyMedium)
                                        }
                                        // Compact actions, so the value keeps the width.
                                        if (field.copy || field.musicbrainzUrl != null) Row(verticalAlignment = Alignment.CenterVertically) {
                                            if (field.copy) CopyIconButton("Copy", Modifier.size(36.dp), clipboardLabel = field.label, iconSize = 20.dp) { copy -> copy(field.value) }
                                            field.musicbrainzUrl?.let { url ->
                                                val openLabel = translate("Open on MusicBrainz")
                                                IconButton({ model.runAction {
                                                    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
                                                } }, Modifier.size(36.dp).semantics { contentDescription = openLabel }) {
                                                    DetailLinkIcon("app.rufin.rufin.external.musicbrainz", Modifier.size(20.dp))
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } ?: PageLoading(Modifier.fillMaxSize().padding(padding))
            }
        }
        if (editing) MetadataEditorScreen(model, editor) { editing = false; revision++ }
    }
}
