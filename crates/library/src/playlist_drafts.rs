//! Playlist orders an editor changes before it saves them. While a draft is open, the
//! playlist's page lists the draft's order; nothing reaches the Store or a server until the
//! editor saves it, and closing it lets the changes go.

use std::collections::HashSet;
use std::sync::{Arc, PoisonError};

use crate::{Catalog, PlaylistEntryKey, PlaylistKey, PlaylistMove, moved_order};

impl Catalog {
    /// Opens a draft of the playlist's order, or keeps the one open.
    pub fn open_playlist_draft(&self, playlist: PlaylistKey) {
        let order = self.saved_order(playlist);
        self.drafts()
            .entry(playlist.raw())
            .or_insert_with(|| order.into());
        self.views().forget_orders();
    }

    /// Lets go of the playlist's draft and what it changed.
    pub fn close_playlist_draft(&self, playlist: PlaylistKey) {
        if self.drafts().remove(&playlist.raw()).is_some() {
            self.views().forget_orders();
        }
    }

    /// The draft's order, entry keys first to last; None while no draft is open.
    pub fn playlist_draft(&self, playlist: PlaylistKey) -> Option<Vec<PlaylistEntryKey>> {
        self.playlist_draft_keys(playlist).map(|order| {
            order
                .iter()
                .map(|key| PlaylistEntryKey::from_raw(*key))
                .collect()
        })
    }

    /// Whether the draft differs from the saved order: entries moved or removed.
    pub fn playlist_draft_changed(&self, playlist: PlaylistKey) -> bool {
        self.playlist_draft_keys(playlist)
            .is_some_and(|draft| *draft != *self.saved_order(playlist))
    }

    /// Moves `entries` in the draft to `to`, as `moved_order` moves them. Returns whether the
    /// draft's order changed.
    pub fn move_in_playlist_draft(
        &self,
        playlist: PlaylistKey,
        entries: &[PlaylistEntryKey],
        to: PlaylistMove,
    ) -> bool {
        let picked = entries
            .iter()
            .map(|entry| entry.raw())
            .collect::<HashSet<_>>();
        self.change_draft(playlist, |order| moved_order(order, &picked, to))
    }

    /// Takes `entries` out of the draft. Returns whether the draft changed.
    pub fn remove_from_playlist_draft(
        &self,
        playlist: PlaylistKey,
        entries: &[PlaylistEntryKey],
    ) -> bool {
        let removed = entries
            .iter()
            .map(|entry| entry.raw())
            .collect::<HashSet<_>>();
        self.change_draft(playlist, |order| {
            order
                .iter()
                .copied()
                .filter(|key| !removed.contains(key))
                .collect()
        })
    }

    pub(crate) fn playlist_draft_keys(&self, playlist: PlaylistKey) -> Option<Arc<[i64]>> {
        self.drafts().get(&playlist.raw()).cloned()
    }

    fn change_draft(&self, playlist: PlaylistKey, change: impl FnOnce(&[i64]) -> Vec<i64>) -> bool {
        let mut drafts = self.drafts();
        let Some(order) = drafts.get_mut(&playlist.raw()) else {
            return false;
        };
        let changed = change(order);
        if *changed == **order {
            return false;
        }
        *order = changed.into();
        drop(drafts);
        self.views().forget_orders();
        true
    }

    fn saved_order(&self, playlist: PlaylistKey) -> Vec<i64> {
        self.playlist_entry_order(playlist)
            .into_iter()
            .map(|entry| entry.raw())
            .collect()
    }

    fn drafts(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<i64, Arc<[i64]>>> {
        self.drafts_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
