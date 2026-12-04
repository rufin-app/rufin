package app.rufin.rufin.browse

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.paging.Pager
import androidx.paging.PagingConfig
import androidx.paging.compose.collectAsLazyPagingItems
import androidx.paging.compose.itemKey
import app.rufin.rufin.core.*
import app.rufin.rufin.settings.SettingsGroup
import app.rufin.rufin.settings.SettingsRow
import app.rufin.rufin.settings.SettingsSwitch
import app.rufin.rufin.shared.library.Fidelity
import app.rufin.rufin.shared.rufin_core.ListFilter
import app.rufin.rufin.shared.rufin_core.ListFilters
import app.rufin.rufin.shared.rufin_core.RatingFilter
import app.rufin.rufin.ui.ChoiceChip
import app.rufin.rufin.ui.RufinIcon

/** A page with no filter on. */
internal val noFilters = ListFilters(false, false, false, emptyList(), null, null, null, null, null)

/** The Filter tab of a page's sheet: a switch or a value for each filter the page offers. */
@Composable
internal fun FilterTab(browse: BrowseConnection, page: BrowsePage, options: BrowseOptions) {
    val support = page.filters?.support ?: return
    val set = options.filters
    var picking by remember { mutableStateOf<ListFilter?>(null) }
    if (set != noFilters) Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
        TextButton({ options.filters = noFilters }) { Text(translate("Reset")) }
    }
    if (support.favorites || support.downloaded || support.videos) SettingsGroup {
        if (support.favorites) SettingsSwitch(translate("Favorites"), set.favorites) { options.filters = set.copy(favorites = it) }
        if (support.downloaded) SettingsSwitch(translate("Downloaded"), set.downloaded) { options.filters = set.copy(downloaded = it) }
        if (support.videos) SettingsSwitch(translate("Videos"), set.videos) { options.filters = set.copy(videos = it) }
    }
    val values = listOf(
        Triple(ListFilter.GENRE, "Genre", support.genres), Triple(ListFilter.YEAR, "Year", support.years),
        Triple(ListFilter.RATING, "Rating", support.rating), Triple(ListFilter.ADDED, "Added", support.added),
        Triple(ListFilter.FIDELITY, "Quality", support.fidelity)).filter { it.third }
    if (values.isNotEmpty()) SettingsGroup {
        values.forEach { (kind, title) ->
            // The value a filter keeps shows in the accent; one that keeps anything is plain.
            val on = filtersWithout(set, kind) != set
            SettingsRow(translate(title), modifier = Modifier.clickable { picking = kind }, trailing = {
                val color = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
                val rating = set.rating
                if (kind == ListFilter.RATING && rating != null) CompositionLocalProvider(LocalContentColor provides color) {
                    FilterRating(rating, filterValue(set, kind), MaterialTheme.typography.titleMedium)
                } else Text(filterValue(set, kind), Modifier.widthIn(max = 200.dp), maxLines = 1, color = color,
                    style = MaterialTheme.typography.titleMedium)
            })
        }
    }
    // A list with a filter on can be kept among Saved.
    var saving by remember { mutableStateOf(false) }
    page.filters?.saved?.let { list ->
        SettingsGroup {
            SettingsRow(translate("Add to Saved"), titleColor = MaterialTheme.colorScheme.primary,
                leading = { RufinIcon("rufin-bookmark-symbolic", null, Modifier.size(24.dp)) },
                modifier = Modifier.clickable { saving = true })
        }
        if (saving) SavedFilterSheet(browse, null, null, list, page.filters?.chips.orEmpty()) { saving = false }
    }
    picking?.let { FilterPicker(browse, it, options) { picking = null } }
}

/** A filter's own picker: its genres, its years, or the values it offers. The Filter tab's rows and the
 *  chips open it. */
@Composable
private fun FilterPicker(browse: BrowseConnection, kind: ListFilter, options: BrowseOptions, close: () -> Unit) {
    val set = options.filters
    when (kind) {
        ListFilter.GENRE -> FilterGenres(browse, set.genres, { options.filters = options.filters.copy(genres = it) }, close)
        ListFilter.YEAR -> FilterYears(set, { from, to -> options.filters = options.filters.copy(yearFrom = from, yearTo = to) }, close)
        ListFilter.RATING -> FilterRatings(set.rating, { options.filters = options.filters.copy(rating = it) }, close)
        ListFilter.ADDED -> {
            val days = remember { listOf<UInt?>(null) + filterAddedDays() }
            FilterChoices(translate("Added"), days.map(::filterAddedTitle), days.indexOf(set.addedDays).coerceAtLeast(0),
                { options.filters = options.filters.copy(addedDays = days[it]) }, close)
        }
        ListFilter.FIDELITY -> {
            val choices = listOf(null, Fidelity.LOSSLESS, Fidelity.HI_RES)
            FilterChoices(translate("Quality"), choices.map(::filterFidelityTitle), choices.indexOf(set.fidelity),
                { options.filters = options.filters.copy(fidelity = choices[it]) }, close)
        }
        else -> close()
    }
}

/** One of a filter's values, picked from a list. */
@Composable
private fun FilterChoices(title: String, titles: List<String>, selected: Int, choose: (Int) -> Unit, dismiss: () -> Unit) {
    AlertDialog(onDismissRequest = dismiss, title = { Text(title) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            titles.forEachIndexed { index, text ->
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp)
                    .selectable(index == selected, role = Role.RadioButton) { choose(index); dismiss() },
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    RadioButton(index == selected, null)
                    Text(text)
                }
            }
        }
    }, confirmButton = { TextButton(dismiss) { Text(translate("Cancel")) } })
}

/** The first and last year a list keeps; an empty field leaves that end open. Under the dialog's title each
 *  field only says which end it is, on one line, so the two boxes match. */
@Composable
private fun FilterYears(set: ListFilters, save: (Short?, Short?) -> Unit, dismiss: () -> Unit) {
    var from by remember { mutableStateOf(set.yearFrom?.toString().orEmpty()) }
    var to by remember { mutableStateOf(set.yearTo?.toString().orEmpty()) }
    val year = { text: String -> text.trim().takeIf { it.length == 4 }?.toShortOrNull() }
    val valid = { text: String -> text.isBlank() || year(text) != null }
    AlertDialog(onDismissRequest = dismiss, title = { Text(translate("Year")) }, text = {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(from, { from = it.take(4) }, Modifier.weight(1f), label = { Text(translate("Minimum"), maxLines = 1) },
                placeholder = { Text(translate("Any")) }, singleLine = true, isError = !valid(from),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
            OutlinedTextField(to, { to = it.take(4) }, Modifier.weight(1f), label = { Text(translate("Maximum"), maxLines = 1) },
                placeholder = { Text(translate("Any")) }, singleLine = true, isError = !valid(to),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
        }
    }, confirmButton = { TextButton({ save(year(from), year(to)); dismiss() }, enabled = valid(from) && valid(to)) { Text(translate("Save")) } },
        dismissButton = { TextButton(dismiss) { Text(translate("Cancel")) } })
}

/** The selected library's genres, each with a check: a list keeps rows in any checked one. */
@Composable
private fun FilterGenres(browse: BrowseConnection, chosen: List<String>, change: (List<String>) -> Unit, dismiss: () -> Unit) {
    var filter by remember { mutableStateOf("") }
    val library = browse.library
    val route = browse.routes.firstOrNull { it.id == "Genres" }?.route
    val rows = remember(library, route, filter) {
        Pager(PagingConfig(pageSize = 64, initialLoadSize = 64, prefetchDistance = 24,
            maxSize = 192, enablePlaceholders = true)) { BrowseChoiceSource(library, route, filter) }.flow
    }.collectAsLazyPagingItems()
    val on = { name: String -> chosen.any { it.equals(name, ignoreCase = true) } }
    AlertDialog(onDismissRequest = dismiss, title = { Text(translate("Genre")) }, text = {
        Column {
            OutlinedTextField(filter, { filter = it }, Modifier.fillMaxWidth().padding(bottom = 8.dp),
                label = { Text(translate("Search")) }, singleLine = true)
            LazyColumn(Modifier.fillMaxWidth().heightIn(max = 360.dp)) {
                items(rows.itemCount, key = rows.itemKey { it.row.key }) { index ->
                    val name = rows[index]?.row?.title
                    if (name == null) Spacer(Modifier.height(48.dp))
                    else Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(on(name), role = Role.Checkbox) { checked ->
                        change(chosen.filterNot { it.equals(name, ignoreCase = true) } + listOfNotNull(name.takeIf { checked }))
                    }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        Checkbox(on(name), null)
                        Text(name)
                    }
                }
            }
        }
    }, confirmButton = { TextButton(dismiss) { Text(translate("Done")) } })
}

/** The ratings a list keeps, compared as a smart playlist's rule compares them: above or below a rating, or
 *  from one to another, each rating picked as stars. Any rating closes the dialog, with nothing left to pick. */
@Composable
private fun FilterRatings(rating: RatingFilter?, change: (RatingFilter?) -> Unit, dismiss: () -> Unit) {
    val titles = remember { filterRatingOperators() }
    val selected = when (rating) {
        null -> 0
        is RatingFilter.Above -> 1
        is RatingFilter.Below -> 2
        is RatingFilter.Between -> 3
    }
    AlertDialog(onDismissRequest = dismiss, title = { Text(translate("Rating")) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            titles.forEachIndexed { index, text ->
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).selectable(index == selected, role = Role.RadioButton) {
                    change(filterRatingCompared(rating, index.toUInt()))
                    if (index == 0) dismiss()
                }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    RadioButton(index == selected, null)
                    Text(text)
                }
            }
            if (rating != null) {
                val field: @Composable (UByte, Boolean) -> Unit = { halves, second ->
                    MenuRating(halves, true, modifier = Modifier.fillMaxWidth()) { change(filterRatingRated(rating, it ?: 0u, second)) }
                }
                when (rating) {
                    is RatingFilter.Above -> field(rating.halves, false)
                    is RatingFilter.Below -> field(rating.halves, false)
                    is RatingFilter.Between -> {
                        field(rating.low, false)
                        Text(translate("to"), color = MaterialTheme.colorScheme.onSurfaceVariant)
                        field(rating.high, true)
                    }
                }
            }
        }
    }, confirmButton = { TextButton(dismiss) { Text(translate("Done")) } })
}

/** A rating as stars; none is one empty star. */
@Composable
private fun FilterStars(halves: UByte) {
    Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for (left in halves.toInt() downTo 1 step 2)
            RufinIcon(if (left == 1) "rufin-star-half-symbolic" else "rufin-starred-symbolic", null, Modifier.size(18.dp))
        if (halves.toInt() == 0) RufinIcon("rufin-star-outline-symbolic", null, Modifier.size(18.dp))
    }
}

/** The ratings a list keeps as its row and its chip show them: how they are compared, then the stars. `label`
 *  is how core words them, which is what is read out. */
@Composable
private fun FilterRating(rating: RatingFilter, label: String, style: androidx.compose.ui.text.TextStyle) {
    val titles = remember { filterRatingOperators() }
    Row(Modifier.clearAndSetSemantics { contentDescription = label }, verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        when (rating) {
            is RatingFilter.Above -> { Text(titles[1], style = style, maxLines = 1); FilterStars(rating.halves) }
            is RatingFilter.Below -> { Text(titles[2], style = style, maxLines = 1); FilterStars(rating.halves) }
            is RatingFilter.Between -> {
                FilterStars(rating.low)
                Text(translate("to"), style = style, maxLines = 1)
                FilterStars(rating.high)
            }
        }
    }
}

/** A chip for each filter the page has on: a tap opens its picker, and its end turns it off. A switch has
 *  nothing to pick, so its chip only turns it off. Reset turns them all off. */
@Composable
internal fun FilterChipRow(browse: BrowseConnection, page: BrowsePage, options: BrowseOptions) {
    val chips = page.filters?.chips.orEmpty()
    if (chips.isEmpty()) return
    var picking by remember { mutableStateOf<ListFilter?>(null) }
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        chips.forEach { chip ->
            val rating = page.filters?.set?.rating
            val toggle = chip.kind == ListFilter.FAVORITES || chip.kind == ListFilter.DOWNLOADED || chip.kind == ListFilter.VIDEOS
            ChoiceChip(true, { if (!toggle) picking = chip.kind }, label = {
                if (chip.kind == ListFilter.RATING && rating != null) FilterRating(rating, chip.label, LocalTextStyle.current)
                else Text(chip.label, maxLines = 1)
            }, trailingIcon = {
                Box(Modifier.size(24.dp).clip(CircleShape).clickable { options.filters = filtersWithout(options.filters, chip.kind) },
                    contentAlignment = Alignment.Center) {
                    RufinIcon("rufin-window-close-symbolic", translate("Remove"), Modifier.size(InputChipDefaults.IconSize))
                }
            })
        }
        TextButton({ options.filters = noFilters }) { Text(translate("Reset")) }
    }
    picking?.let { FilterPicker(browse, it, options) { picking = null } }
}
