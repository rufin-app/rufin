use std::collections::BTreeMap;

use async_channel::Receiver;
use library::{Catalog, MemberSelection, Playable, ReadCancellation, SourceId, TrackKey};

use super::SourceOwner;

impl SourceOwner {
    /// Delete permanently: the files of the tracks of `selection`, by each source that holds
    /// them or, for opened files, where they were opened from; then the downloads of what was
    /// deleted. The queue drops what was deleted.
    pub fn delete_selection(&self, selection: MemberSelection) -> Receiver<Result<(), String>> {
        self.reply(move |owner, catalog| async move {
            let settings = owner.shared.settings.load();
            if !settings.ui.application.allow_permanent_delete {
                return Err("Preferences do not allow permanently deleting tracks".to_owned());
            }
            let uris = catalog
                .selected_track_uris(&selection, None, &ReadCancellation::new())
                .await
                .map_err(|error| error.to_string())?;
            let tracks = catalog
                .playables_by_uri(&uris)
                .await
                .map_err(|error| error.to_string())?;
            let mut deleted = Vec::new();
            let result = owner.delete_tracks(&catalog, tracks, &mut deleted).await;
            if !deleted.is_empty() {
                let _ = owner.shared.deleted.0.try_send(deleted);
            }
            result
        })
    }

    /// Deletes `tracks`, adding each one deleted to `deleted`, until a deletion fails.
    async fn delete_tracks(
        &self,
        catalog: &Catalog,
        tracks: Vec<Playable>,
        deleted: &mut Vec<TrackKey>,
    ) -> Result<(), String> {
        let mut sources = BTreeMap::<SourceId, Vec<_>>::new();
        for track in tracks {
            match track.source_id.clone() {
                Some(source) => sources.entry(source).or_default().push(track),
                None => {
                    sources::delete_opened_track(&track)
                        .await
                        .map_err(|error| error.to_string())?;
                    deleted.push(track.track);
                }
            }
        }
        for (id, tracks) in sources {
            let source = self.client(&id)?;
            let (uris, deletion) = source.delete_tracks(catalog, &tracks).await;
            deleted.extend(
                (tracks.iter())
                    .filter(|track| uris.contains(&track.media_uri))
                    .map(|track| track.track),
            );
            self.remove_download_media(uris);
            deletion.map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}
