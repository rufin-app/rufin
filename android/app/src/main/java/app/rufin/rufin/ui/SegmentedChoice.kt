package app.rufin.rufin.ui

import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier

/** One of a few choices as Material's segmented buttons: joined outlined segments, the picked one filled and
 *  checked. Given a width, the segments share it equally; otherwise each is as wide as the widest. */
@Composable
internal fun <T> SegmentedChoice(options: List<T>, selected: T, onSelect: (T) -> Unit, modifier: Modifier = Modifier,
    enabled: Boolean = true, label: @Composable (T) -> Unit) {
    SingleChoiceSegmentedButtonRow(modifier) {
        options.forEachIndexed { index, option ->
            SegmentedButton(option == selected, { onSelect(option) }, SegmentedButtonDefaults.itemShape(index, options.size),
                enabled = enabled, label = { label(option) })
        }
    }
}
