//! Position-only multi-selection for sparse Track and playlist-entry routes.
//!
//! Selected positions are resolved when an action needs them. Selecting off-screen rows does not
//! hydrate their widgets or prepare a complete collection order.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use library::PlaylistEntryKey;

use crate::widgets::view_model::Rows;
use library::{PlaylistKey, Row};

#[derive(Clone)]
pub struct TrackSelection {
    rows: Rows<Row>,
    selection: PositionSelectionModel,
}

impl TrackSelection {
    pub fn new(rows: &Rows<Row>) -> Self {
        Self {
            rows: rows.clone(),
            selection: PositionSelectionModel::new(rows.list_model()),
        }
    }

    /// Whether row `position` of these rows shows the track `media_uri`.
    fn shows(&self, position: u32, media_uri: &str) -> bool {
        self.rows
            .ready(position as usize)
            .is_some_and(|row| match row.as_ref() {
                Row::Track(track) | Row::AlbumTrack { track, .. } => track.media_uri == media_uri,
                _ => false,
            })
    }

    pub fn selection_model(&self) -> gtk::SelectionModel {
        self.selection.clone().upcast()
    }

    pub fn connect_changed(&self, changed: impl Fn(&PositionSelectionModel) + 'static) {
        self.selection
            .connect_selection_changed(move |selection, _, _| changed(selection));
    }

    pub fn clear(&self) {
        self.selection.unselect_all();
    }

    pub fn uses_selection(&self, selection: &PositionSelectionModel) -> bool {
        self.selection == *selection
    }

    /// The selection a click on row `position`, showing `media_uri`, acts on when it is part
    /// of a larger one.
    pub fn selected_tracks_for(
        &self,
        position: u32,
        media_uri: &str,
    ) -> Option<TrackSelectionSnapshot> {
        let positions = self.selection.selection();
        (positions.size() > 1 && positions.contains(position) && self.shows(position, media_uri))
            .then(|| TrackSelectionSnapshot {
                input: self.rows.selection(&positions),
                count: positions.size() as usize,
            })
    }

    pub fn selected_tracks(&self) -> Option<TrackSelectionSnapshot> {
        let positions = self.selection.selection();
        (positions.size() > 0).then(|| TrackSelectionSnapshot {
            input: self.rows.selection(&positions),
            count: positions.size() as usize,
        })
    }

    /// What dragging row `position`, showing `media_uri`, carries.
    pub fn dragged_tracks_for(&self, position: u32, media_uri: &str) -> TrackSelectionSnapshot {
        self.selected_tracks_for(position, media_uri)
            .unwrap_or_else(|| {
                let positions = gtk::Bitset::new_empty();
                if self.shows(position, media_uri) {
                    positions.add(position);
                }
                TrackSelectionSnapshot {
                    input: self.rows.selection(&positions),
                    count: positions.size() as usize,
                }
            })
    }
}

#[derive(Clone)]
pub struct PlaylistEntrySelection {
    rows: Rows<Row>,
    playlist: PlaylistKey,
    selection: PositionSelectionModel,
    playlist_name: Arc<str>,
    writable: bool,
    /// Where a click on a row puts the picked entries, while the page's Move to… waits for
    /// one.
    placing: Rc<RefCell<Option<Rc<dyn Fn(library::PlaylistMove)>>>>,
    /// While the page edits the playlist, its move, which a drop on a row makes so the picks
    /// stay on their tracks. A click on a row then picks it or leaves it, and the menus leave
    /// Remove from Playlist to the page.
    editing: Rc<RefCell<Option<Rc<dyn Fn(PlaylistEntrySelectionSnapshot, library::PlaylistMove)>>>>,
    /// The positions the picked tracks move to, picked again once the list shows them there.
    landing: Rc<RefCell<Option<gtk::Bitset>>>,
}

impl PlaylistEntrySelection {
    pub fn new(
        rows: &Rows<Row>,
        playlist: PlaylistKey,
        playlist_name: String,
        writable: bool,
    ) -> Self {
        let selection = PositionSelectionModel::new(rows.list_model());
        Self {
            rows: rows.clone(),
            playlist,
            selection,
            playlist_name: playlist_name.into(),
            writable,
            placing: Rc::default(),
            editing: Rc::default(),
            landing: Rc::default(),
        }
    }

    pub fn selection_model(&self) -> gtk::SelectionModel {
        self.selection.clone().upcast()
    }

    pub fn set_placing(&self, place: Option<Rc<dyn Fn(library::PlaylistMove)>>) {
        self.placing.replace(place);
    }

    pub fn placing(&self) -> Option<Rc<dyn Fn(library::PlaylistMove)>> {
        self.placing.borrow().clone()
    }

    pub fn set_editing(
        &self,
        moving: Option<Rc<dyn Fn(PlaylistEntrySelectionSnapshot, library::PlaylistMove)>>,
    ) {
        self.selection.set_pick(if moving.is_some() {
            Pick::Keep
        } else {
            Pick::Replace
        });
        self.editing.replace(moving);
    }

    /// While the page edits, a click on a row picks it or leaves it, and the keyboard moving
    /// along the rows keeps the picks: `pointer` is whether the input now is a click.
    pub fn note_input(&self, pointer: bool) {
        if self.is_editing() {
            self.selection
                .set_pick(if pointer { Pick::Toggle } else { Pick::Keep });
        }
    }

    pub fn editing(
        &self,
    ) -> Option<Rc<dyn Fn(PlaylistEntrySelectionSnapshot, library::PlaylistMove)>> {
        self.editing.borrow().clone()
    }

    pub fn is_editing(&self) -> bool {
        self.editing.borrow().is_some()
    }

    /// Whether a search filters the rows, which then do not show the playlist's order.
    pub fn filtered(&self) -> bool {
        self.rows
            .view()
            .is_some_and(|view| !view.options().filter.is_empty())
    }

    /// The picked positions.
    pub fn positions(&self) -> gtk::Bitset {
        self.selection.selection()
    }

    /// Picks `positions` once the rows are read again, where the picked tracks land.
    pub fn set_landing(&self, positions: Option<gtk::Bitset>) {
        self.landing.replace(positions);
    }

    /// Picks the moved tracks again where the rows read now show them.
    pub fn pick_landed(&self) {
        if let Some(positions) = self.landing.take() {
            let mask = gtk::Bitset::new_range(0, self.selection.n_items());
            self.selection.set_selection(&positions, &mask);
        }
    }

    pub fn selected_entries_for(
        &self,
        clicked: PlaylistEntryKey,
    ) -> Option<PlaylistEntrySelectionSnapshot> {
        let positions = self.selection.selection();
        let position = self.rows.ready_position(|row| {
            matches!(row, Row::Track(track) if track.entry.as_ref().is_some_and(|entry| entry.key == clicked))
        })?;
        (positions.size() > 1 && positions.contains(position)).then(|| self.snapshot(&positions))
    }

    pub fn selected_entries(&self) -> Option<PlaylistEntrySelectionSnapshot> {
        let positions = self.selection.selection();
        (positions.size() > 0).then(|| self.snapshot(&positions))
    }

    pub fn single_entry(&self, entry: library::PlaylistEntry) -> PlaylistEntrySelectionSnapshot {
        PlaylistEntrySelectionSnapshot {
            writable: self.writable,
            playlist: self.playlist,
            playlist_name: Arc::clone(&self.playlist_name),
            count: 1,
            input: library::MemberSelection::Entries(vec![entry.key].into()),
            menu_removes: !self.is_editing(),
        }
    }

    fn snapshot(&self, positions: &gtk::Bitset) -> PlaylistEntrySelectionSnapshot {
        PlaylistEntrySelectionSnapshot {
            writable: self.writable,
            playlist: self.playlist,
            playlist_name: Arc::clone(&self.playlist_name),
            input: self.rows.selection(positions),
            count: positions.size() as usize,
            menu_removes: !self.is_editing(),
        }
    }
}

use crate::widgets::selection::{
    Pick, PlaylistEntrySelectionSnapshot, PositionSelectionModel, TrackSelectionSnapshot,
};

use crate::widgets::media_drag::{
    MediaDragPreviewBinding, MediaDragSource, media_drag_content_provider,
};
use rufin_core::artwork::ArtworkBinding;
pub fn install_track_drag_source(
    target: &impl IsA<gtk::Widget>,
    artwork: &Rc<crate::widgets::artwork::ArtworkState>,
    selection: TrackSelection,
    current_track: impl Fn() -> Option<(u32, String, String, ArtworkBinding)> + 'static,
) {
    target.as_ref().set_valign(gtk::Align::Fill);
    let preview = MediaDragPreviewBinding::default();
    let source = gtk::DragSource::builder()
        .actions(gtk::gdk::DragAction::COPY)
        .build();
    source.set_propagation_phase(gtk::PropagationPhase::Capture);
    let prepare_preview = preview.clone();
    let preview_shell = Rc::downgrade(artwork);
    source.connect_prepare(move |_, _, _| {
        prepare_preview.clear();
        let artwork_state = preview_shell.upgrade()?;
        let (position, track, title, artwork) = current_track()?;
        prepare_preview.prepare_cache_only(&artwork_state, title, artwork);
        Some(media_drag_content_provider(MediaDragSource::selection(
            selection.dragged_tracks_for(position, &track),
        )))
    });
    preview.connect(&source);
    target.as_ref().add_controller(source);
}
