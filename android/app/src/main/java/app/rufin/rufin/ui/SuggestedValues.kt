package app.rufin.rufin.ui

import androidx.compose.foundation.layout.height
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenu
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuBoxScope
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import app.rufin.rufin.shared.library.SmartPlaylistValueChoice
import kotlinx.coroutines.CancellationException

/** The height of [count] values in the menu: 48 dp each, up to 280 dp, scrolling past that. */
private fun menuHeight(count: Int) = (48 * count).dp.coerceAtMost(280.dp)

/** The library's values under an exposed field, in a lazy list: the core sends at most 200. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ExposedDropdownMenuBoxScope.ValueMenu(
    expanded: Boolean, dismiss: () -> Unit, width: Int, choices: List<SmartPlaylistValueChoice>, pick: (SmartPlaylistValueChoice) -> Unit,
) {
    ExposedDropdownMenu(expanded && choices.isNotEmpty(), dismiss) {
        // The menu measures its content's intrinsic size, which a lazy list gives only at a fixed size: the
        // anchor's width and the rows' height.
        LazyColumn(Modifier.width(with(LocalDensity.current) { width.toDp() }).height(menuHeight(choices.size))) {
            items(choices, key = { it.value }) { choice ->
                DropdownMenuItem(text = { Text(choice.name, maxLines = 1) },
                    trailingIcon = { Text(choice.tracks.toString(), style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant) },
                    onClick = { pick(choice) })
            }
        }
    }
}

/**
 * Under the text [field] draws, the values [read] gives for [text] while it is typed in. The field
 * takes the anchor modifier and calls `typed` as its text changes; a pick goes to [pick].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SuggestedValues(
    text: String,
    read: suspend (String) -> List<SmartPlaylistValueChoice>,
    pick: (SmartPlaylistValueChoice) -> Unit,
    field: @Composable (modifier: Modifier, typed: () -> Unit) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    var size by remember { mutableStateOf(IntSize.Zero) }
    var choices by remember { mutableStateOf(emptyList<SmartPlaylistValueChoice>()) }
    LaunchedEffect(expanded, text, read) {
        if (!expanded) return@LaunchedEffect
        choices = try { read(text) }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Exception) { emptyList() }
    }
    // The menu does not see the keyboard and opens under it, so the page scrolls the field and the
    // menu's room below it, with the menu's padding, into view above the keyboard.
    val requester = remember { BringIntoViewRequester() }
    val below = with(LocalDensity.current) { (menuHeight(choices.size) + 16.dp).toPx() }
    LaunchedEffect(expanded, choices.size) {
        if (expanded && choices.isNotEmpty()) requester.bringIntoView(Rect(0f, 0f, size.width.toFloat(), size.height + below))
    }
    ExposedDropdownMenuBox(expanded, { expanded = it }) {
        field(Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryEditable).bringIntoViewRequester(requester)
            .onSizeChanged { size = it }.onFocusChanged { if (!it.isFocused) expanded = false }) { expanded = true }
        ValueMenu(expanded, { expanded = false }, size.width, choices) { pick(it); expanded = false }
    }
}
