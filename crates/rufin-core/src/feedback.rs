//! What an operation did, as every client's operation toast shows it: a title, up to four of its
//! tracks' artwork and a line saying what happened.

use crate::downloads::{DownloadFeedback, DownloadFeedbackKind, download_subject_title};
use crate::source::SourceOwner;
use library::{Catalog, MemberSelection, ReadCancellation};
use localization::{tr, track_count_text};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OperationFeedback {
    pub title: String,
    pub subtitle: String,
    pub preview_uris: Vec<String>,
    /// Whether opening the toast shows the downloads queue.
    pub opens_downloads: bool,
}

/// What a selection is called and up to four of its tracks, read before an operation changes it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OperationPreview {
    pub title: String,
    pub preview_uris: Vec<String>,
}

impl OperationFeedback {
    pub fn download(feedback: &DownloadFeedback) -> Self {
        let count = track_count_text(feedback.item_count as u64);
        let done = match feedback.kind {
            DownloadFeedbackKind::Started => tr("Download started"),
            DownloadFeedbackKind::Queued => tr("Download queued"),
        };
        Self {
            title: download_subject_title(&feedback.subject),
            subtitle: format!("{done} · {count}"),
            preview_uris: feedback.preview_uris.clone(),
            opens_downloads: true,
        }
    }
}

/// The toast for `count` tracks of `preview` added to or removed from the playlist `destination`.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn playlist_feedback(
    preview: OperationPreview,
    count: u64,
    destination: String,
    removed: bool,
) -> OperationFeedback {
    let done = if removed {
        tr("Removed from")
    } else {
        tr("Added to")
    };
    OperationFeedback {
        title: preview.title,
        subtitle: format!("{done} {destination} · {}", track_count_text(count)),
        preview_uris: preview.preview_uris,
        opens_downloads: false,
    }
}

pub async fn operation_preview(
    catalog: &Catalog,
    selection: &MemberSelection,
) -> Result<OperationPreview, String> {
    let title =
        crate::downloads::selection_title(catalog, selection).unwrap_or_else(|| tr("Selection"));
    let preview_uris = catalog
        .selected_track_uris(selection, Some(4), &ReadCancellation::new())
        .await
        .map_err(|error| error.to_string())?;
    Ok(OperationPreview {
        title,
        preview_uris,
    })
}

/// `songs`' preview for its operation's toast; an unreadable preview shows none.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub async fn selection_preview(
    owner: &SourceOwner,
    songs: Arc<MemberSelection>,
) -> OperationPreview {
    let catalog = owner.shared.catalog.clone();
    owner
        .shared
        .runtime
        .spawn(async move { operation_preview(&catalog, &songs).await })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| OperationPreview {
            title: tr("Selection"),
            preview_uris: Vec::new(),
        })
}
