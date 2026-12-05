package app.rufin.rufin.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.foundation.pager.PagerState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.PrimaryTabRow
import androidx.compose.material3.Tab
import androidx.compose.material3.TabIndicatorScope
import androidx.compose.material3.TabRowDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.rufin.rufin.settings.LocalReduceMotion
import kotlinx.coroutines.launch

/** Tabs over a pager, Material's: the indicator follows the pages while they are dragged, and a tab shows its
 *  page, a far one by fading where the pager is (`fade` is the pager's alpha). Many or long names scroll. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PagerTabs(pager: PagerState, titles: List<String>, fade: Animatable<Float, AnimationVector1D>,
    modifier: Modifier = Modifier, scrollable: Boolean = false) {
    val selected by remember(pager) { derivedStateOf { pager.targetPage } }
    val scope = rememberCoroutineScope()
    val reduceMotion = LocalReduceMotion.current
    val tabs: @Composable () -> Unit = {
        titles.forEachIndexed { index, title ->
            Tab(selected == index, { scope.launch { pager.showPage(index, fade, reduceMotion) } },
                text = { Text(title, maxLines = 1) }, unselectedContentColor = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
    if (scrollable) PrimaryScrollableTabRow(selected, modifier, containerColor = Color.Transparent, edgePadding = 12.dp,
        indicator = { PagerTabIndicator(pager) }, tabs = tabs)
    else PrimaryTabRow(selected, modifier, containerColor = Color.Transparent, indicator = { PagerTabIndicator(pager) }, tabs = tabs)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TabIndicatorScope.PagerTabIndicator(pager: PagerState) {
    TabRowDefaults.PrimaryIndicator(Modifier.tabIndicatorLayout { measurable, constraints, tabs ->
        if (tabs.isEmpty()) layout(0, 0) {} else {
            val position = (pager.currentPage + pager.currentPageOffsetFraction).coerceIn(0f, tabs.lastIndex.toFloat())
            val from = position.toInt()
            val to = (from + 1).coerceAtMost(tabs.lastIndex)
            val fraction = position - from
            val start = tabs[from].left.value + (tabs[from].width.value - tabs[from].contentWidth.value) / 2
            val end = tabs[to].left.value + (tabs[to].width.value - tabs[to].contentWidth.value) / 2
            val left = (start + (end - start) * fraction).dp.roundToPx()
            val width = (tabs[from].contentWidth.value + (tabs[to].contentWidth.value - tabs[from].contentWidth.value) * fraction).dp.roundToPx()
            val placed = measurable.measure(constraints.copy(minWidth = width, maxWidth = width))
            layout(constraints.maxWidth, placed.height) { placed.placeRelative(left, 0) }
        }
    }, height = 3.dp, width = Dp.Unspecified)
}
