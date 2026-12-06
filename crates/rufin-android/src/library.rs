use std::sync::Arc;

use rufin_core::runtime::{ProductHandles, SourceHandle};

#[derive(uniffi::Object)]
pub struct AndroidLibrary {
    pub(crate) source: SourceHandle,
    pub(crate) playback: std::sync::Arc<rufin_core::playback::PlaybackOwner>,
    pub(crate) settings: rufin_core::SettingsHandle,
    pub(crate) catalog: Arc<library::Catalog>,
    pub(crate) runtime: tokio::runtime::Handle,
}

impl AndroidLibrary {
    pub(crate) fn new(products: &ProductHandles) -> Self {
        Self {
            source: products.source.clone(),
            playback: products.playback.clone(),
            settings: products.settings.clone(),
            catalog: products.library.clone(),
            runtime: products.runtime.clone(),
        }
    }
}

#[uniffi::export]
impl AndroidLibrary {
    pub async fn media_details(
        &self,
        item: rufin_core::metadata::MediaDetailsItem,
    ) -> Result<rufin_core::metadata::MediaDetails, crate::host::AndroidError> {
        rufin_core::metadata::media_details(self.source.clone(), self.playback.clone(), item)
            .await
            .map_err(crate::host::error)
    }

    /// The pictures of the tracks at `media_uris`, for an operation toast's covers; none when
    /// they cannot be read.
    pub async fn track_artwork_bindings(&self, media_uris: Vec<String>) -> Vec<Vec<u8>> {
        let catalog = self.catalog.clone();
        self.runtime
            .spawn(async move {
                catalog
                    .track_artwork_bindings(&media_uris, &library::ReadCancellation::new())
                    .await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    /// A queue track as a menu row. Menus show no columns.
    pub fn track_item(&self, track: library::TrackView) -> crate::browse::AndroidBrowseRow {
        library::Row::Track(track.into()).into()
    }
}
