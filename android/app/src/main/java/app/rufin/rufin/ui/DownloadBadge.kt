package app.rufin.rufin.ui

import app.rufin.rufin.browse.*
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.rufin.rufin.core.translate

internal val LocalShowDownloadedBadges = staticCompositionLocalOf { true }
/** The Show video setting: rows mark their videos while it is on. */
internal val LocalShowVideo = staticCompositionLocalOf { true }

/** The mark of a track with a video. */
@Composable
internal fun VideoMark(modifier: Modifier = Modifier) {
    if (LocalShowVideo.current) RufinIcon("rufin-video-x-generic-symbolic", translate("Video"), modifier.size(16.dp),
        MaterialTheme.colorScheme.onSurfaceVariant)
}

/** The downloaded badge of a row, as `item` shows its downloads. */
@Composable
internal fun DownloadBadge(item: BrowseItem, modifier: Modifier = Modifier) {
    val row = item.row
    if (!LocalShowDownloadedBadges.current || row.mediaUri.startsWith("file:") || row.mediaUri.startsWith("rufin:cue/")) return
    if (row.downloaded) RufinIcon("rufin-emblem-default-symbolic", translate("Downloaded"),
        modifier.size(16.dp), MaterialTheme.colorScheme.primary)
}

/** A row's line under its title, led by the row's downloaded badge and the mark of its video. */
@Composable
internal fun DownloadedLine(item: BrowseItem, modifier: Modifier = Modifier, line: @Composable RowScope.() -> Unit) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        DownloadBadge(item)
        if (item.row.video) VideoMark()
        line()
    }
}
