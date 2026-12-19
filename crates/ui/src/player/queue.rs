use crate::favorites::{favorite_button_is_active, set_favorite_button_active};
use crate::widgets::{
    artwork::ArtworkTileWeak,
    interactions::install_context_menu_openers,
    library_fields::TrackPresentation,
    media_drag::{
        MediaDragPreviewBinding, MediaDragSource, media_drag_content_provider, media_drag_source,
    },
    recycled_cells::{
        RecycledMergedCell, TrackRowPlayingIndicator, set_track_row_index_text,
        track_list_row_index_cell,
    },
    view_model::{RowItem, connect_row_bind},
};
use adw::prelude::*;
use gtk::{gio, glib};
use library::QueueRow;
use localization::{tr, tr_with};
use rufin_core::artwork::ArtworkBinding;
use rufin_core::playback::{QueueReorderTarget, QueueSelection};
use rufin_core::settings::layout::{LibraryField, LibraryListKey};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

pub struct QueueState {
    pub window: RefCell<Vec<Arc<QueueRow>>>,
    pub rows: RefCell<Vec<Arc<QueueRow>>>,
    pub model: gio::ListStore,
    pub selection: RefCell<Option<gtk::MultiSelection>>,
    pub filter: RefCell<String>,
    pub current: RefCell<Option<usize>>,
    pub playing: TrackRowPlayingIndicator,
    pub render_queued: Cell<bool>,
    reveal_current: [Cell<bool>; 2],
    /// The row the user played from the queue, until it plays.
    activated: Cell<Option<usize>>,
}

impl QueueState {
    pub fn new() -> Self {
        let model = gio::ListStore::new::<RowItem>();
        Self {
            window: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            model,
            selection: RefCell::new(None),
            filter: RefCell::new(String::new()),
            current: RefCell::new(None),
            playing: TrackRowPlayingIndicator::new(),
            render_queued: Cell::new(false),
            reveal_current: Default::default(),
            activated: Cell::new(None),
        }
    }

    pub fn selection_model(&self) -> gtk::MultiSelection {
        if let Some(selection) = self.selection.borrow().as_ref() {
            return selection.clone();
        }
        let selection = gtk::MultiSelection::new(Some(self.model.clone()));
        self.selection.replace(Some(selection.clone()));
        selection
    }

    pub fn install(&self, rows: Vec<Arc<QueueRow>>) {
        let current_appeared = self.current.borrow().is_some_and(|current| {
            !self
                .window
                .borrow()
                .iter()
                .any(|row| row.position == current)
                && rows.iter().any(|row| row.position == current)
        });
        if current_appeared {
            for pending in &self.reveal_current {
                pending.set(true);
            }
        }
        let mut previous = self
            .window
            .take()
            .into_iter()
            .map(|row| (row.position, row))
            .collect::<HashMap<_, _>>();
        self.window.replace(
            rows.into_iter()
                .map(|row| {
                    previous
                        .remove(&row.position)
                        .filter(|previous| previous.as_ref() == row.as_ref())
                        .unwrap_or(row)
                })
                .collect(),
        );
        self.apply_filter();
    }

    pub fn apply_filter(&self) {
        let filter = self.filter.borrow().clone();
        let rows = filter_queue_window(&self.window.borrow(), &filter);
        let selected =
            self.selection.borrow().as_ref().map(|selection| {
                queue_rows_at_positions(&self.rows.borrow(), &selection.selection())
            });
        let previous = (0..self.model.n_items())
            .map(|position| {
                self.model
                    .item(position)
                    .and_downcast::<RowItem>()
                    .expect("Queue row object")
            })
            .collect::<Vec<_>>();
        let mut existing = previous
            .iter()
            .map(|object| {
                let row = object.value::<Arc<QueueRow>>().expect("Queue row");
                (row.position, object.clone())
            })
            .collect::<HashMap<_, _>>();
        let reserved = rows
            .iter()
            .map(|row| existing.remove(&row.position))
            .collect::<Vec<_>>();
        let mut retired = previous.iter().filter(|object| {
            let row = object.value::<Arc<QueueRow>>().expect("Queue row");
            existing.contains_key(&row.position)
        });
        let objects = rows
            .iter()
            .zip(reserved)
            .map(|(row, object)| {
                let object = object
                    .or_else(|| retired.next().cloned())
                    .unwrap_or_else(|| RowItem::new(Arc::clone(row), true));
                let previous = object.value::<Arc<QueueRow>>().expect("Queue row");
                if !Arc::ptr_eq(&previous, row) {
                    object.replace(Arc::clone(row), true);
                }
                object
            })
            .collect::<Vec<_>>();
        let prefix = previous
            .iter()
            .zip(&objects)
            .take_while(|(left, right)| left == right)
            .count();
        let suffix = previous
            .len()
            .saturating_sub(prefix)
            .min(objects.len().saturating_sub(prefix));
        let suffix = previous
            .iter()
            .rev()
            .zip(objects.iter().rev())
            .take(suffix)
            .take_while(|(left, right)| left == right)
            .count();
        let old_middle = previous.len().saturating_sub(prefix + suffix);
        let next_end = objects.len().saturating_sub(suffix);
        if old_middle != 0 || prefix != next_end {
            self.model
                .splice(prefix as u32, old_middle as u32, &objects[prefix..next_end]);
        }
        self.rows.replace(rows);
        if let Some(selected) = selected {
            let selection = self.selection.borrow().as_ref().cloned().unwrap();
            let positions = gtk::Bitset::new_empty();
            for (position, row) in self.rows.borrow().iter().enumerate() {
                if selected.iter().any(|previous| {
                    match (row.occurrence_id, previous.occurrence_id) {
                        (Some(id), Some(previous)) => id == previous,
                        (None, None) => {
                            row.position == previous.position
                                && row.track.media_uri == previous.track.media_uri
                        }
                        _ => false,
                    }
                }) {
                    positions.add(position as u32);
                }
            }
            selection.set_selection(&positions, &gtk::Bitset::new_range(0, self.model.n_items()));
        }
    }

    pub fn update_current(&self, current: Option<usize>) -> bool {
        let changed = self.current.replace(current) != current;
        let media_uri = current.and_then(|current| {
            self.window
                .borrow()
                .iter()
                .find(|row| row.position == current)
                .map(|row| row.track.media_uri.clone())
        });
        self.playing.set_current(
            media_uri.as_deref(),
            current.map_or(gtk::INVALID_LIST_POSITION, |current| current as u32),
        );
        changed
    }

    pub fn selected_rows_for(&self, clicked: &usize) -> Option<QueueSelectionSnapshot> {
        let positions = self.selection.borrow().as_ref()?.selection();
        let rows = queue_rows_at_positions(&self.rows.borrow(), &positions);
        (rows.len() > 1 && rows.iter().any(|row| &row.position == clicked))
            .then(|| QueueSelectionSnapshot::new(rows))
    }

    pub fn dragged_rows_for(&self, clicked: &usize) -> Option<QueueSelectionSnapshot> {
        self.selected_rows_for(clicked).or_else(|| {
            self.rows
                .borrow()
                .iter()
                .find(|row| &row.position == clicked)
                .cloned()
                .map(|row| QueueSelectionSnapshot::new(vec![row]))
        })
    }

    pub fn selected_rows(&self) -> Option<QueueSelectionSnapshot> {
        let positions = self.selection.borrow().as_ref()?.selection();
        let rows = queue_rows_at_positions(&self.rows.borrow(), &positions);
        (!rows.is_empty()).then(|| QueueSelectionSnapshot::new(rows))
    }
}

#[derive(Clone)]
pub struct QueueSelectionSnapshot {
    pub selection: QueueSelection,
    pub media_uris: Arc<[String]>,
}

impl QueueSelectionSnapshot {
    pub fn new(rows: Vec<Arc<QueueRow>>) -> Self {
        let selection = if let Some(ids) = rows.iter().map(|row| row.occurrence_id).collect() {
            QueueSelection::Occurrences(ids)
        } else {
            QueueSelection::Positions(rows.iter().map(|row| row.position).collect())
        };
        let media_uris = rows
            .iter()
            .map(|row| row.track.media_uri.clone())
            .collect::<Vec<_>>()
            .into();
        Self {
            selection,
            media_uris,
        }
    }
}

fn queue_rows_at_positions(rows: &[Arc<QueueRow>], positions: &gtk::Bitset) -> Vec<Arc<QueueRow>> {
    let Some((iter, first)) = gtk::BitsetIter::init_first(positions) else {
        return Vec::new();
    };
    queue_rows_for_indexes(rows, std::iter::once(first).chain(iter))
}

pub fn queue_rows_for_indexes(
    rows: &[Arc<QueueRow>],
    positions: impl Iterator<Item = u32>,
) -> Vec<Arc<QueueRow>> {
    positions
        .filter_map(|position| rows.get(position as usize).cloned())
        .collect()
}

fn filter_queue_window(rows: &[Arc<QueueRow>], filter: &str) -> Vec<Arc<QueueRow>> {
    let filter: String = filter.trim().chars().take(256).collect();
    if filter.is_empty() {
        return rows.to_vec();
    }
    let pattern = regex::RegexBuilder::new(&regex::escape(&filter))
        .case_insensitive(true)
        .build()
        .expect("Literal queue search");
    rows.iter()
        .filter(|row| {
            [
                &row.track.metadata.title,
                &row.track.metadata.artist,
                &row.track.metadata.album,
            ]
            .iter()
            .any(|text| pattern.is_match(text))
        })
        .cloned()
        .collect()
}

fn queue_row_from_item(item: &glib::WeakRef<gtk::ListItem>) -> Option<Arc<QueueRow>> {
    item.upgrade()?
        .item()?
        .downcast::<RowItem>()
        .ok()
        .and_then(|object| object.value::<Arc<QueueRow>>())
}

fn install_queue_row_interactions(
    root: &gtk::Widget,
    shell: &Rc<crate::player::PlayerUi>,
    item: &gtk::ListItem,
    cover: Option<ArtworkTileWeak>,
) {
    install_queue_row_pick(root, item);
    let source = gtk::DragSource::builder()
        .actions(gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE)
        .build();
    let preview = MediaDragPreviewBinding::default();
    preview.connect(&source);
    let drag_preview = preview.clone();
    let weak_cover = cover;
    let source_item = item.downgrade();
    let source_shell = Rc::downgrade(shell);
    source.connect_prepare(move |_, _, _| {
        drag_preview.clear();
        let shell = source_shell.upgrade()?;
        let row = queue_row_from_item(&source_item)?;
        let position = row.position;
        let selection = shell.selected_queue()?.dragged_rows_for(&position)?;
        let artwork = weak_cover
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .and_then(|tile| tile.drag_paintable_source().paintable());
        drag_preview.prepare(row.track.metadata.title.clone(), artwork);
        Some(media_drag_content_provider(MediaDragSource::Queue {
            selection: selection.selection,
            media_uris: selection.media_uris,
        }))
    });
    root.add_controller(source);

    let media_drop = gtk::DropTarget::new(
        glib::BoxedAnyObject::static_type(),
        gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
    );
    let media_shell = Rc::downgrade(shell);
    let media_item = item.downgrade();
    let media_root = root.downgrade();
    media_drop.connect_drop(move |_, value, _, y| {
        let Some(row) = queue_row_from_item(&media_item) else {
            return false;
        };
        let Some(root) = media_root.upgrade() else {
            return false;
        };
        let queue_target = queue_row_drop_target(&row, y, root.height());
        enqueue_media_drop(&media_shell, value, queue_target)
    });
    crate::widgets::media_drag::style_order_drop_target(&media_drop, true, |_| true);
    root.add_controller(media_drop);

    install_context_menu_openers(root, queue_menu_opener(shell, item));
}

/// Opens the row's menu: the queue's actions for the row, or for the rows picked with it.
fn queue_menu_opener(
    shell: &Rc<crate::player::PlayerUi>,
    item: &gtk::ListItem,
) -> crate::widgets::interactions::ContextMenuOpen {
    let context_shell = Rc::downgrade(shell);
    let context_item = item.downgrade();
    Rc::new(move |target, position| {
        let Some(shell) = context_shell.upgrade() else {
            return;
        };
        let Some(row) = queue_row_from_item(&context_item) else {
            return;
        };
        let queue_position = row.position;
        let selection = shell
            .selected_queue()
            .and_then(|queue| queue.selected_rows_for(&queue_position));
        shell.open_queue_menu(target, row, selection, position);
    })
}

/// In Select mode a click on a row picks it or lets it go, keeping the rest picked.
fn install_queue_row_pick(root: &gtk::Widget, item: &gtk::ListItem) {
    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    let item = item.downgrade();
    click.connect_pressed(move |gesture, _, _, _| {
        let Some(widget) = gesture.widget() else {
            return;
        };
        let selecting = std::iter::successors(widget.parent(), |widget| widget.parent())
            .find(|widget| widget.has_css_class("queue-panel"))
            .is_some_and(|panel| panel.has_css_class("selecting"));
        if !selecting {
            return;
        }
        let Some(item) = item.upgrade() else {
            return;
        };
        let Some(selection) = widget
            .ancestor(gtk::ColumnView::static_type())
            .and_downcast::<gtk::ColumnView>()
            .and_then(|table| table.model())
        else {
            return;
        };
        let position = item.position();
        if item.is_selected() {
            selection.unselect_item(position);
        } else {
            selection.select_item(position, false);
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    root.add_controller(click);
}

/// Select mode's round mark, which shows whether the row is picked.
fn queue_mark_column(shell: &Rc<crate::player::PlayerUi>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let mark = gtk::CheckButton::builder()
            .can_target(false)
            .can_focus(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["selection-mode"])
            .build();
        item.bind_property("selected", &mark, "active")
            .sync_create()
            .build();
        let cell = gtk::Box::builder().hexpand(true).build();
        cell.append(&mark);
        cell.set_halign(gtk::Align::Fill);
        mark.set_hexpand(true);
        if let Some(shell) = setup_shell.upgrade() {
            install_queue_row_interactions(cell.upcast_ref(), &shell, item, None);
        }
        item.set_child(Some(&cell));
    });
    let column = gtk::ColumnViewColumn::new(None, Some(factory));
    column.set_fixed_width(40);
    column
}

fn queue_row_drop_target(row: &QueueRow, y: f64, height: i32) -> QueueReorderTarget {
    match (row.occurrence_id, y < f64::from(height) / 2.0) {
        (Some(id), true) => QueueReorderTarget::BeforeOccurrence(id),
        (Some(id), false) => QueueReorderTarget::AfterOccurrence(id),
        (None, true) => QueueReorderTarget::Before(row.position),
        (None, false) => QueueReorderTarget::After(row.position),
    }
}

fn enqueue_media_drop(
    shell: &std::rc::Weak<crate::player::PlayerUi>,
    value: &glib::Value,
    target: QueueReorderTarget,
) -> bool {
    let Some(source) = media_drag_source(value) else {
        return false;
    };
    let Some(shell) = shell.upgrade() else {
        return false;
    };
    let Some(window) = shell.shell() else {
        return false;
    };
    let queue = window.products.playback.clone();
    if let MediaDragSource::Queue { selection, .. } = source {
        let within_selection = match (&selection, &target) {
            (
                QueueSelection::Positions(positions),
                QueueReorderTarget::Before(position) | QueueReorderTarget::After(position),
            ) => positions.contains(position),
            (
                QueueSelection::Occurrences(ids),
                QueueReorderTarget::BeforeOccurrence(id) | QueueReorderTarget::AfterOccurrence(id),
            ) => ids.contains(id),
            _ => false,
        };
        if within_selection {
            return true;
        }
        if matches!(&selection, QueueSelection::Positions(_))
            && let Some(state) = shell.selected_queue()
            && let Some(selection) = state.selection.borrow().as_ref()
        {
            selection.unselect_all();
        }
        queue.reorder(selection, target);
        return true;
    }
    let owner = window.products.source.clone();
    window.products.runtime.spawn(async move {
        let Ok(input) = source
            .track_selection(&owner, rufin_core::view::SelectionScope::Page)
            .await
        else {
            return;
        };
        queue.insert(input, target);
    });
    true
}

fn queue_index_column(shell: &Rc<crate::player::PlayerUi>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = track_list_row_index_cell(item);
        item.connect_position_notify(|item| {
            if let Some(cell) = item
                .child()
                .and_downcast::<crate::widgets::recycled_cells::TrackRowIndexCell>()
            {
                let text = item
                    .position()
                    .checked_add(1)
                    .map(|position| position.to_string());
                set_track_row_index_text(&cell, text.as_deref().unwrap_or_default());
            }
        });
        if let Some(shell) = setup_shell.upgrade() {
            install_queue_row_interactions(cell.upcast_ref(), &shell, item, None);
        }
        item.set_child(Some(&cell));
    });
    let playing = shell.queue.borrow().playing.clone();
    let bind_playing = playing.clone();
    connect_row_bind(&factory, move |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(cell) = item
            .child()
            .and_downcast::<crate::widgets::recycled_cells::TrackRowIndexCell>()
        else {
            return;
        };
        set_track_row_index_text(&cell, &(item.position() + 1).to_string());
        match queue_row_from_item(&item.downgrade()) {
            Some(row) => {
                bind_playing.bind(cell.upcast_ref(), row.position as u32, &row.track.media_uri);
            }
            None => bind_playing.unbind(cell.upcast_ref()),
        }
    });
    factory.connect_unbind(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(cell) = item
                .child()
                .and_downcast::<crate::widgets::recycled_cells::TrackRowIndexCell>()
        {
            playing.unbind(cell.upcast_ref());
            set_track_row_index_text(&cell, "");
        }
    });
    let column = gtk::ColumnViewColumn::new(
        Some(rufin_core::settings::presentation::library_field_title(
            LibraryField::RowIndex,
        )),
        Some(factory),
    );
    column.set_fixed_width(crate::widgets::library_fields::column_width(
        LibraryField::RowIndex,
    ));
    column
}

fn queue_title_column(shell: &Rc<crate::player::PlayerUi>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(shell) = setup_shell.upgrade() else {
            return;
        };
        let cell = RecycledMergedCell::without_downloads(shell.route_navigation(), 48);
        let title = cell.title();
        title.add_css_class("track-list-title");
        title.add_css_class("queue-title");
        let subtitle = cell.subtitle();
        subtitle.add_css_class("artist-label");
        subtitle.add_css_class("table-link-label");
        install_queue_row_interactions(
            cell.upcast_ref(),
            &shell,
            item,
            Some(cell.cover().downgrade()),
        );
        item.set_child(Some(&cell));
    });
    let playing = shell.queue.borrow().playing.clone();
    let bind_playing = playing.clone();
    let bind_shell = Rc::downgrade(shell);
    connect_row_bind(&factory, move |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(cell) = item.child().and_downcast::<RecycledMergedCell>() else {
            return;
        };
        let Some(object) = item.item().and_then(|item| item.downcast::<RowItem>().ok()) else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        let Some(shell) = bind_shell.upgrade() else {
            return;
        };
        let title = cell.title();
        title.set_text(&row.track.metadata.title);
        bind_playing.bind(
            title.upcast_ref(),
            row.position as u32,
            &row.track.media_uri,
        );
        let subtitle = cell.subtitle();
        // A room's song this library has no copy of: nothing to hear.
        let lacking = row.track.media_uri.starts_with("rufin-room:");
        cell.set_opacity(if lacking { 0.5 } else { 1.0 });
        if lacking {
            cell.clear_subtitle();
            subtitle.set_visible(true);
            subtitle.set_text(&tr("Not in your library"));
        } else {
            subtitle.set_visible(!row.track.metadata.artist.is_empty());
            cell.bind_subtitle(row.links(LibraryField::Artist));
        }
        cell.set_video(
            !lacking && (row.track.metadata.video || row.track.access.video_uri.is_some()),
        );
        let cover = cell.cover();
        let Some(window) = shell.shell() else {
            return;
        };
        window.artwork.bind_artwork_tile(
            &cover,
            row.track
                .artwork_binding
                .as_deref()
                .map(ArtworkBinding::opaque)
                .unwrap_or_default(),
            48,
        );
    });
    let unbind_shell = Rc::downgrade(shell);
    factory.connect_unbind(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(cell) = item.child().and_downcast::<RecycledMergedCell>()
        {
            cell.title().set_text("");
            playing.unbind(cell.title().upcast_ref());
            cell.clear_subtitle();
            cell.set_video(false);
            if let Some(window) = unbind_shell.upgrade().and_then(|shell| shell.shell()) {
                window.artwork.clear_artwork_tile(&cell.cover());
            }
        }
    });
    let column = gtk::ColumnViewColumn::new(Some(&tr("Title")), Some(factory));
    column.set_fixed_width(crate::widgets::library_fields::column_width(
        LibraryField::TitleMerged,
    ));
    column
}

/// Shows one row of a room: how many members have its song, when not all do, and who added it.
fn show_room_cell(cell: &gtk::Box, room: &rufin_core::room::RoomView, position: usize) {
    let (Some(have), Some(by)) = (
        cell.first_child().and_downcast::<gtk::Label>(),
        cell.last_child().and_downcast::<adw::Avatar>(),
    ) else {
        return;
    };
    let members = room.members.len() as u32;
    let count = room.counts.get(position).copied().unwrap_or(members);
    have.set_visible(count < members);
    have.set_text(&format!("{count}/{members}"));
    have.set_tooltip_text(Some(&tr_with(
        "{count} of {members} can play this",
        &[
            ("count", &count.to_string()),
            ("members", &members.to_string()),
        ],
    )));
    let name = room.added_by.get(position).map(String::as_str);
    by.set_visible(name.is_some_and(|name| !name.is_empty()));
    let avatar = room
        .added_by_avatar
        .get(position)
        .map_or("", String::as_str);
    crate::preferences::preferences::rooms::show_avatar(&by, name.unwrap_or_default(), avatar);
    by.set_tooltip_text(
        name.map(|name| tr_with("Added by {name}", &[("name", name)]))
            .as_deref(),
    );
}

/// In a room: how many members have a row's song and who added it.
fn queue_room_column(shell: &Rc<crate::player::PlayerUi>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        cell.set_halign(gtk::Align::End);
        cell.set_valign(gtk::Align::Center);
        let have = gtk::Label::new(None);
        have.add_css_class("room-have");
        cell.append(&have);
        cell.append(&adw::Avatar::new(22, None, true));
        if let Some(shell) = setup_shell.upgrade() {
            install_queue_row_interactions(cell.upcast_ref(), &shell, item, None);
        }
        item.set_child(Some(&cell));
    });
    let bind_shell = Rc::downgrade(shell);
    connect_row_bind(&factory, move |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(cell), Some(shell)) = (
            item.child().and_downcast::<gtk::Box>(),
            bind_shell.upgrade(),
        ) else {
            return;
        };
        let Some(object) = item.item().and_then(|item| item.downcast::<RowItem>().ok()) else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        if let Some(room) = shell.room.borrow().as_ref() {
            show_room_cell(&cell, room, row.position);
        }
        let mut cells = shell.room_cells.borrow_mut();
        cells.retain(|(known, _)| known.upgrade().is_some_and(|known| known != cell));
        cells.push((cell.downgrade(), row.position));
    });
    let unbind_shell = Rc::downgrade(shell);
    factory.connect_unbind(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(cell) = item.child().and_downcast::<gtk::Box>()
            && let Some(shell) = unbind_shell.upgrade()
        {
            (shell.room_cells.borrow_mut())
                .retain(|(known, _)| known.upgrade().is_some_and(|known| known != cell));
        }
    });
    gtk::ColumnViewColumn::new(None, Some(factory))
}

/// The row's duration. In the fullscreen queue the row's hover-only tools (Favorite, the menu)
/// show over it, so they take no width while hidden.
fn queue_duration_column(
    shell: &Rc<crate::player::PlayerUi>,
    tools: Vec<LibraryField>,
) -> gtk::ColumnViewColumn {
    use crate::widgets::recycled_cells::RecycledTextCell;
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(shell) = setup_shell.upgrade() else {
            return;
        };
        let cell = RecycledTextCell::new();
        if tools.is_empty() {
            install_queue_row_interactions(cell.upcast_ref(), &shell, item, None);
            item.set_child(Some(&cell));
            return;
        }
        // The duration ends the row, at the count row's tool edge.
        cell.add_css_class("queue-row-end-duration");
        cell.label().set_hexpand(true);
        cell.label().set_halign(gtk::Align::End);
        cell.label().set_xalign(1.0);
        let end = gtk::Overlay::new();
        end.set_child(Some(&cell));
        let row_tools = queue_end_tools(&tools);
        for tool in std::iter::successors(row_tools.first_child(), |tool| tool.next_sibling()) {
            if let Some(button) = tool.downcast_ref::<gtk::Button>() {
                connect_queue_favorite(button, &shell, item);
            } else if let Some(actions) =
                tool.downcast_ref::<crate::widgets::recycled_cells::RowActions>()
            {
                let open = queue_menu_opener(&shell, item);
                actions
                    .menu()
                    .connect_clicked(move |button| open(button.upcast_ref(), None));
            }
        }
        end.add_overlay(&row_tools);
        install_queue_row_interactions(end.upcast_ref(), &shell, item, None);
        item.set_child(Some(&end));
    });
    connect_row_bind(&factory, |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (label, favorite) = queue_duration_parts(item);
        let Some(label) = label else {
            return;
        };
        let Some(object) = item.item().and_then(|item| item.downcast::<RowItem>().ok()) else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        // A radio station has no duration.
        let text = if library::station_stream(&row.track.media_uri).is_some() {
            tr("LIVE")
        } else {
            rufin_core::settings::presentation::format_duration(
                (row.track.metadata.duration_millis.max(0) / 1000) as u32,
            )
        };
        label.label().set_text(&text);
        if let Some(favorite) = favorite {
            set_favorite_button_active(&favorite, row.track.state.favorite);
        }
    });
    factory.connect_unbind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let (label, favorite) = queue_duration_parts(item);
            if let Some(label) = label {
                label.label().set_text("");
            }
            if let Some(favorite) = favorite {
                set_favorite_button_active(&favorite, false);
            }
        }
    });
    let column = gtk::ColumnViewColumn::new(Some("◷"), Some(factory));
    column.set_fixed_width(crate::widgets::library_fields::column_width(
        LibraryField::Duration,
    ));
    column
}

/// The duration cell's label, and the Favorite button that shows over it.
fn queue_duration_parts(
    item: &gtk::ListItem,
) -> (
    Option<crate::widgets::recycled_cells::RecycledTextCell>,
    Option<gtk::Button>,
) {
    let child = item.child();
    if let Some(label) = child
        .clone()
        .and_downcast::<crate::widgets::recycled_cells::RecycledTextCell>()
    {
        return (Some(label), None);
    }
    let Some(end) = child.and_downcast::<gtk::Overlay>() else {
        return (None, None);
    };
    let label = end
        .child()
        .and_downcast::<crate::widgets::recycled_cells::RecycledTextCell>();
    let favorite = end.last_child().and_then(|tools| {
        std::iter::successors(tools.first_child(), |tool| tool.next_sibling())
            .find_map(|tool| tool.downcast::<gtk::Button>().ok())
    });
    (label, favorite)
}

/// The row's hover-only tools, in the order the row's fields give them.
fn queue_end_tools(tools: &[LibraryField]) -> gtk::Box {
    let row_tools = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    row_tools.set_halign(gtk::Align::End);
    row_tools.set_valign(gtk::Align::Center);
    row_tools.add_css_class("queue-row-end-tools");
    for field in tools {
        row_tools.append(&crate::widgets::recycled_cells::row_action_cell(
            *field,
            "Favorite track",
        ));
    }
    row_tools
}

/// A click on the row's heart favorites its track, or stops.
fn connect_queue_favorite(
    button: &gtk::Button,
    shell: &Rc<crate::player::PlayerUi>,
    item: &gtk::ListItem,
) {
    let click_item = item.downgrade();
    let click_shell = Rc::downgrade(shell);
    button.connect_clicked(move |button| {
        let Some(click_shell) = click_shell.upgrade() else {
            return;
        };
        let Some(row) = queue_row_from_item(&click_item) else {
            return;
        };
        let favorite = !favorite_button_is_active(button);
        click_shell.set_track_favorite(row.track.media_uri.clone(), favorite);
    });
}

fn queue_actions_column(
    shell: &Rc<crate::player::PlayerUi>,
    field: LibraryField,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(shell) = setup_shell.upgrade() else {
            return;
        };
        let actions = crate::widgets::recycled_cells::row_action_cell(field, "Favorite track");
        install_queue_row_interactions(&actions, &shell, item, None);
        item.set_child(Some(&actions));
        if let Some(button) = crate::widgets::recycled_cells::row_favorite_button(item) {
            connect_queue_favorite(&button, &shell, item);
        }
    });
    connect_row_bind(&factory, |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(button) = crate::widgets::recycled_cells::row_favorite_button(item) else {
            return;
        };
        let Some(object) = item.item().and_then(|item| item.downcast::<RowItem>().ok()) else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        set_favorite_button_active(&button, row.track.state.favorite);
    });
    factory.connect_unbind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(button) = crate::widgets::recycled_cells::row_favorite_button(item)
        {
            set_favorite_button_active(&button, false);
        }
    });
    crate::widgets::recycled_cells::row_action_column(field, &factory)
}

fn queue_year_column(shell: &Rc<crate::player::PlayerUi>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_shell = Rc::downgrade(shell);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::new(None);
        label.add_css_class("muted");
        label.add_css_class("tabular-numeric");
        label.add_css_class("queue-year");
        label.set_xalign(1.0);
        label.set_hexpand(true);
        if let Some(shell) = setup_shell.upgrade() {
            install_queue_row_interactions(label.upcast_ref(), &shell, item, None);
        }
        item.set_child(Some(&label));
    });
    connect_row_bind(&factory, |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(label) = item.child().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(object) = item.item().and_then(|item| item.downcast::<RowItem>().ok()) else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        label.set_text(
            &row.track
                .metadata
                .year
                .map(|y| y.to_string())
                .unwrap_or_default(),
        );
    });
    factory.connect_unbind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(label) = item.child().and_downcast::<gtk::Label>()
        {
            label.set_text("");
        }
    });
    let column = gtk::ColumnViewColumn::new(Some(&tr("Year")), Some(factory));
    column.set_fixed_width(62);
    column
}

fn build_queue_table(
    shell: &Rc<crate::player::PlayerUi>,
    model: &gio::ListStore,
    selection: &gtk::MultiSelection,
    fullscreen: bool,
) -> (
    gtk::ColumnView,
    crate::widgets::table_sizing::ColumnViewWidthFit,
) {
    let table = gtk::ColumnView::new(Some(selection.clone()));
    table.add_css_class("track-table");
    table.add_css_class("track-list");
    table.add_css_class("queue-list");
    table.add_css_class("external-header");
    table.set_single_click_activate(false);
    let row_factory = gtk::SignalListItemFactory::new();
    row_factory.connect_setup(|_, row| {
        if let Some(row) = row.downcast_ref::<gtk::ColumnViewRow>() {
            row.set_activatable(true);
        }
    });
    table.set_row_factory(Some(&row_factory));
    table.set_vscroll_policy(gtk::ScrollablePolicy::Minimum);
    table.set_hexpand(true);
    table.set_vexpand(true);

    let key = if fullscreen {
        LibraryListKey::FullscreenTracks
    } else {
        LibraryListKey::Queue
    };
    let width_fit = crate::widgets::table_sizing::install_column_view_width_fit(
        &table,
        configure_queue_columns(shell, &table, key),
        1,
    );

    let activate = Rc::downgrade(shell);
    let activate_model = model.clone();
    table.connect_activate(move |_, position| {
        let Some(object) = activate_model
            .item(position)
            .and_then(|item| item.downcast::<RowItem>().ok())
        else {
            return;
        };
        let row = object.value::<Arc<QueueRow>>().expect("Queue row");
        let Some(player) = activate.upgrade() else {
            return;
        };
        if let Some(queue) = player.selected_queue() {
            queue.activated.set(Some(row.position));
        }
        let Some(window) = player.shell() else {
            return;
        };
        let activate = window.products.playback.clone();
        glib::idle_add_local_once(move || match row.occurrence_id {
            Some(id) => activate.activate_occurrence(id),
            None => activate.activate(row.position),
        });
    });

    let end_drop = gtk::DropTarget::new(
        glib::BoxedAnyObject::static_type(),
        gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
    );
    let end_shell = Rc::downgrade(shell);
    end_drop.connect_drop(move |_, value, _, _| {
        enqueue_media_drop(&end_shell, value, QueueReorderTarget::End)
    });
    table.add_controller(end_drop);

    (table, width_fit)
}

pub(super) fn configure_queue_columns(
    shell: &Rc<crate::player::PlayerUi>,
    table: &gtk::ColumnView,
    key: LibraryListKey,
) -> Vec<(gtk::ColumnViewColumn, i32)> {
    let Some(window) = shell.shell() else {
        return Vec::new();
    };
    let settings = window.settings.current.borrow().library_list(key);
    crate::widgets::display::apply(table, &settings.display);
    while let Some(column) = table
        .columns()
        .item(0)
        .and_downcast::<gtk::ColumnViewColumn>()
    {
        table.remove_column(&column);
    }
    let hover_only =
        |field: &LibraryField| matches!(field, LibraryField::Favorite | LibraryField::Tools);
    // The fullscreen queue's rows end with the duration: the hover-only tools show over it.
    let end_tools = if key == LibraryListKey::FullscreenTracks
        && settings.row_fields.contains(&LibraryField::Duration)
    {
        settings
            .row_fields
            .iter()
            .copied()
            .filter(hover_only)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let row_fields = settings
        .row_fields
        .iter()
        .copied()
        .filter(|field| end_tools.is_empty() || !hover_only(field))
        .collect::<Vec<_>>();
    let mut fields = row_fields.iter().copied().map(Some).collect::<Vec<_>>();
    let mut columns: Vec<_> = row_fields
        .iter()
        .map(|field| {
            let column = match field {
                LibraryField::TitleMerged => queue_title_column(shell),
                LibraryField::RowIndex => queue_index_column(shell),
                LibraryField::Duration => queue_duration_column(shell, end_tools.clone()),
                LibraryField::Favorite | LibraryField::Tools => queue_actions_column(shell, *field),
                LibraryField::Year => queue_year_column(shell),
                _ => queue_text_column(shell, *field),
            };
            let width = if *field == LibraryField::TitleMerged {
                crate::widgets::library_fields::column_fit_width(
                    *field,
                    crate::widgets::library_fields::column_width(*field),
                )
            } else if key == LibraryListKey::FullscreenTracks {
                let width = crate::widgets::library_fields::column_fit_width(
                    *field,
                    crate::widgets::library_fields::column_width(*field),
                );
                if *field == LibraryField::Duration && !end_tools.is_empty() {
                    width.max(
                        queue_end_tools(&end_tools)
                            .measure(gtk::Orientation::Horizontal, -1)
                            .1,
                    )
                } else {
                    width
                }
            } else if *field == LibraryField::Tools {
                crate::widgets::recycled_cells::ROW_ACTIONS_WIDTH
            } else if *field == LibraryField::Year {
                62
            } else {
                crate::widgets::library_fields::column_width(*field)
            };
            table.append_column(&column);
            (column, width)
        })
        .collect();
    // Select mode's round marks lead the row.
    let marks = queue_mark_column(shell);
    let panel = shell.queue_panel(key == LibraryListKey::FullscreenTracks);
    marks.set_visible(panel.selecting());
    table.insert_column(0, &marks);
    columns.insert(0, (marks.clone(), 40));
    fields.insert(0, None);
    panel.marks.replace(Some(marks));
    // A room adds who added each song and how many have it, before the row's tools.
    if shell.room.borrow().is_some() {
        let column = queue_room_column(shell);
        let place = fields
            .iter()
            .position(|field| {
                *field == Some(LibraryField::Tools)
                    || (!end_tools.is_empty() && *field == Some(LibraryField::Duration))
            })
            .unwrap_or(fields.len());
        table.insert_column(place as u32, &column);
        columns.insert(place, (column, 76));
        fields.insert(place, None);
    }
    let header = queue_header(shell, key);
    header.replace(
        &columns
            .iter()
            .zip(&fields)
            .map(|((column, _), field)| (column.clone(), *field))
            .collect::<Vec<_>>(),
    );
    header.set_visible(settings.display.show_header && table.is_visible());
    table.update_relation(&[gtk::accessible::Relation::Owns(&[header
        .widget()
        .upcast_ref()])]);
    columns
}

fn queue_header(
    shell: &crate::player::PlayerUi,
    key: LibraryListKey,
) -> &crate::widgets::table_header::ColumnViewHeader {
    &shell
        .queue_panel(key == LibraryListKey::FullscreenTracks)
        .header
}

fn queue_text_column(
    shell: &Rc<crate::player::PlayerUi>,
    field: LibraryField,
) -> gtk::ColumnViewColumn {
    use crate::widgets::recycled_cells::RecycledTextCell;
    let factory = gtk::SignalListItemFactory::new();
    let weak = Rc::downgrade(shell);
    factory.connect_setup(move |_, object| {
        let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = RecycledTextCell::new();
        if let Some(shell) = weak.upgrade() {
            cell.enable_links(shell.route_navigation());
            install_queue_row_interactions(cell.upcast_ref(), &shell, item, None);
        }
        item.set_child(Some(&cell));
    });
    connect_row_bind(&factory, move |item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(cell) = item.child().and_downcast::<RecycledTextCell>() else {
            return;
        };
        let Some(row) = queue_row_from_item(&item.downgrade()) else {
            return;
        };
        cell.bind_links(row.links(field));
    });
    factory.connect_unbind(|_, object| {
        if let Some(item) = object.downcast_ref::<gtk::ListItem>()
            && let Some(cell) = item.child().and_downcast::<RecycledTextCell>()
        {
            cell.clear();
        }
    });
    gtk::ColumnViewColumn::new(
        Some(&tr(
            rufin_core::settings::presentation::library_field_title(field),
        )),
        Some(factory),
    )
}

impl crate::player::PlayerUi {
    /// Builds the queue panel's columns again from the queue's list settings.
    pub(crate) fn refresh_queue_columns(self: &Rc<Self>) {
        let Some(table) = queue_panel_scroller(&self.right_panel.queue.list)
            .and_then(|scroller| scroller.child())
            .and_downcast::<gtk::ColumnView>()
        else {
            return;
        };
        let columns = configure_queue_columns(self, &table, LibraryListKey::Queue);
        if let Some(fit) = self.right_panel.queue.width_fit.borrow().as_ref() {
            fit.replace(columns);
        }
    }

    fn present_queue_settings(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        let window = shell.chrome.window.clone();
        let resource = "player/queue_settings.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            dialog: adw::PreferencesDialog,
            page: adw::PreferencesPage,
            fields_group: adw::PreferencesGroup,
            reset: gtk::Button,
        });
        dialog.set_content_width(crate::widgets::layout::large_popup_content_width(560));
        dialog.set_content_height(crate::widgets::layout::large_popup_content_height(
            window.height(),
            640,
        ));
        let rows = Rc::new(RefCell::new(Vec::new()));
        let weak = Rc::downgrade(self);
        let changed: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(player) = weak.upgrade() {
                player.refresh_queue_columns();
            }
        });
        crate::widgets::library_field_editor::populate_library_field_rows(
            &shell.settings,
            Rc::clone(&changed),
            LibraryListKey::Queue,
            &fields_group,
            &rows,
        );
        let settings = Rc::clone(&shell.settings);
        let display_settings = Rc::clone(&shell.settings);
        let display_changed = Rc::clone(&changed);
        let display = crate::widgets::display::DisplayEditor::new(
            &shell
                .settings
                .current
                .borrow()
                .library_list(LibraryListKey::Queue)
                .display,
            move |display| {
                if display_settings
                    .update_library_list_settings(LibraryListKey::Queue, |settings| {
                        settings.display = display.clone()
                    })
                {
                    display_changed();
                }
            },
        );
        display.set_layout(Some(rufin_core::settings::LibraryLayout::Row));
        page.remove(&fields_group);
        page.add(&display.group);
        page.add(&fields_group);
        display.group.set_header_suffix(Some(&reset));
        let shown = reset.downgrade();
        shell.settings.refresh_while_mapped(&page, move |settings| {
            let list = settings.library_list(LibraryListKey::Queue);
            display.sync(&list.display);
            if let Some(reset) = shown.upgrade() {
                reset.set_visible(!list.display_is_default(LibraryListKey::Queue));
            }
        });
        let fields_group = fields_group.downgrade();
        crate::widgets::settings::connect_confirmed_reset(&reset, None, move || {
            let Some(fields_group) = fields_group.upgrade() else {
                return;
            };
            if !settings.update_library_list_settings(LibraryListKey::Queue, |settings| {
                settings.reset_display(LibraryListKey::Queue);
            }) {
                return;
            }
            changed();
            crate::widgets::library_field_editor::populate_library_field_rows(
                &settings,
                Rc::clone(&changed),
                LibraryListKey::Queue,
                &fields_group,
                &rows,
            );
        });
        crate::widgets::popup::present_light_dismiss_dialog(&dialog, &window);
    }

    pub(super) fn apply_fullscreen_queue_display(self: &Rc<Self>) {
        if let Some(table) = queue_panel_scroller(&self.views.fullscreen_player.queue.list)
            .and_then(|scroller| scroller.child())
            .and_downcast::<gtk::ColumnView>()
        {
            let columns = configure_queue_columns(self, &table, LibraryListKey::FullscreenTracks);
            if let Some(fit) = self
                .views
                .fullscreen_player
                .queue
                .width_fit
                .borrow()
                .as_ref()
            {
                fit.replace(columns);
            }
        }
    }
}

fn queue_overlay_empty_label(
    scroller: &gtk::ScrolledWindow,
    shell: &Rc<crate::player::PlayerUi>,
) -> Option<gtk::Label> {
    let overlay = scroller.parent().and_downcast::<gtk::Overlay>()?;
    let mut child = overlay.first_child();
    while let Some(widget) = child {
        if widget.has_css_class("queue-empty-label") {
            return widget.downcast::<gtk::Label>().ok();
        }
        child = widget.next_sibling();
    }
    let empty = gtk::Label::new(Some(&tr("Nothing queued")));
    empty.add_css_class("dim-label");
    empty.add_css_class("queue-empty-label");
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);
    let empty_drop = gtk::DropTarget::new(
        glib::BoxedAnyObject::static_type(),
        gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
    );
    let empty_shell = Rc::downgrade(shell);
    empty_drop.connect_drop(move |_, value, _, _| {
        enqueue_media_drop(&empty_shell, value, QueueReorderTarget::End)
    });
    empty.add_css_class("media-drop-target");
    empty.add_controller(empty_drop);
    overlay.add_overlay(&empty);
    Some(empty)
}

impl crate::player::PlayerUi {
    pub fn clear_queue(&self) {
        let Some(shell) = self.shell() else {
            return;
        };
        let include_current = shell
            .settings
            .current
            .borrow()
            .player_display
            .clear_queue_includes_current;
        shell.products.playback.clear(include_current);
    }

    pub fn schedule_queue_panel_render(self: &Rc<Self>) {
        let Some(queue) = self.selected_queue() else {
            return;
        };
        if queue.render_queued.replace(true) {
            return;
        }
        drop(queue);
        let shell = Rc::clone(self);
        glib::idle_add_local_once(move || {
            if let Some(queue) = shell.selected_queue() {
                queue.render_queued.set(false);
            }
            shell.render_queue_panel();
        });
    }

    pub fn render_queue_panel(self: &Rc<Self>) {
        if !self.queue_is_mapped() {
            return;
        }
        let current = self
            .selected_playback()
            .as_deref()
            .and_then(|player| player.queue.current_index);
        let Some(queue) = self.selected_queue() else {
            for panel in self.queue_panels() {
                clear_queue_panel_children(&panel.list, &panel.header);
            }
            return;
        };
        let loading = self
            .selected_playback()
            .is_some_and(|player| player.queue_loading);
        self.set_queue_loading(false, loading);
        self.set_queue_loading(true, loading);
        if loading && queue.window.borrow().is_empty() {
            return;
        }
        if queue.update_current(current) {
            for pending in &queue.reveal_current {
                pending.set(true);
            }
        }
        let reorderable = queue.filter.borrow().trim().is_empty();
        let selection = queue.selection_model();
        render_panel(
            self,
            &self.right_panel.queue.list,
            &queue.model,
            &selection,
            false,
            reorderable,
        );
        // The player's queue panel, or the video's Up next pane that borrows it.
        let fullscreen_list = &self.views.fullscreen_player.queue.list;
        if self.fullscreen_player_visible() || fullscreen_list.is_mapped() {
            render_panel(
                self,
                fullscreen_list,
                &queue.model,
                &selection,
                true,
                reorderable,
            );
        }
    }

    pub fn refresh_queue_window(self: &Rc<Self>) {
        self.show_queue_count();
        let Some(queue) = self.selected_queue() else {
            return;
        };
        if !self.queue_is_mapped() {
            return;
        }
        let loading = self.selected_playback().is_some_and(|player| {
            player.queue_loading || (player.queue.total > 0 && !self.queue_has_current())
        });
        self.set_queue_loading(false, loading);
        self.set_queue_loading(true, loading);
        if self
            .selected_playback()
            .is_some_and(|player| player.queue_loading)
        {
            drop(queue);
            self.render_queue_panel();
            return;
        }
        let window = self
            .selected_playback()
            .as_deref()
            .map(|player| player.queue_window.clone())
            .unwrap_or_default();
        // The rows on screen stay where they are while rows come or go around them, and when
        // a row the user played starts. When playback moves on by itself, or by Next or
        // Previous, the view keeps its offset, so the playing row takes the place of the one
        // before it.
        let current = self
            .selected_playback()
            .and_then(|player| player.queue.current_index);
        let previous = *queue.current.borrow();
        let follow = current != previous && queue.activated.get() != current;
        if current != previous {
            queue.activated.set(None);
        }
        let held = [
            &self.right_panel.queue.list,
            &self.views.fullscreen_player.queue.list,
        ]
        .map(|panel| {
            queue_panel_scroller(panel)
                .filter(|scroller| !follow && scroller.is_mapped())
                .and_then(|scroller| {
                    let top = queue_view_top(&scroller, &queue.rows.borrow())?;
                    Some((scroller, top))
                })
        });
        queue.install(window);
        for (scroller, top) in held.into_iter().flatten() {
            hold_queue_view_top(&scroller, &queue.rows.borrow(), top);
        }
        drop(queue);
        self.render_queue_panel();
    }

    fn queue_loading_icon(&self, fullscreen: bool) -> &adw::Spinner {
        &self.queue_panel(fullscreen).loading
    }

    fn queue_is_mapped(&self) -> bool {
        self.right_panel.queue.list.is_mapped()
            || self.views.fullscreen_player.queue.list.is_mapped()
    }

    fn set_queue_loading(&self, fullscreen: bool, loading: bool) {
        self.queue_loading_icon(fullscreen).set_visible(loading);
        if let Some(scroller) = queue_panel_scroller(&self.queue_panel(fullscreen).list) {
            let replacing = loading && !self.queue_has_current();
            scroller.set_opacity(if replacing { 0.0 } else { 1.0 });
            scroller.set_sensitive(!replacing);
        }
    }

    fn queue_has_current(&self) -> bool {
        let current = self
            .selected_playback()
            .and_then(|player| player.queue.current_index);
        self.selected_queue().is_some_and(|queue| {
            let rows = queue.window.borrow();
            current.as_ref().map_or(!rows.is_empty(), |current| {
                rows.iter().any(|row| &row.position == current)
            })
        })
    }

    /// Scrolls a pending current row into view, or to the top when `top`; true once it did.
    fn reveal_queue_current(
        self: &Rc<Self>,
        scroller: &gtk::ScrolledWindow,
        fullscreen: bool,
        top: bool,
    ) -> bool {
        let Some(queue) = self.selected_queue() else {
            return false;
        };
        let pending = &queue.reveal_current[usize::from(fullscreen)];
        let loading = self.queue_loading_icon(fullscreen).is_visible();
        if !pending.get() {
            return false;
        }
        let Some(position) = *queue.current.borrow() else {
            pending.set(false);
            self.set_queue_loading(fullscreen, false);
            return false;
        };
        let Some(position) = queue
            .rows
            .borrow()
            .iter()
            .position(|row| row.position == position)
        else {
            pending.set(false);
            self.set_queue_loading(fullscreen, loading);
            return false;
        };
        if !reveal_queue_current_row(scroller, position, top) {
            return false;
        }
        pending.set(false);
        self.set_queue_loading(fullscreen, loading);
        true
    }
}

fn render_panel(
    shell: &Rc<crate::player::PlayerUi>,
    panel: &gtk::Box,
    model: &gio::ListStore,
    selection: &gtk::MultiSelection,
    fullscreen: bool,
    reorderable: bool,
) {
    if !panel.is_mapped() {
        return;
    }
    let Some(scroller) = queue_panel_scroller(panel) else {
        return;
    };
    let table = if let Some(table) = scroller.child().and_downcast::<gtk::ColumnView>() {
        table
    } else {
        let (table, width_fit) = build_queue_table(shell, model, selection, fullscreen);
        shell
            .queue_panel(fullscreen)
            .width_fit
            .replace(Some(width_fit.clone()));
        crate::widgets::layout::configure_fill_width_clip(&scroller, gtk::PolicyType::Automatic);
        scroller.set_child(Some(&table));
        let overlay = scroller
            .parent()
            .and_downcast::<gtk::Overlay>()
            .expect("queue overlay");
        panel.remove(&overlay);
        let key = if fullscreen {
            LibraryListKey::FullscreenTracks
        } else {
            LibraryListKey::Queue
        };
        // The header copies the column widths, so it is allocated after the fit below.
        let frame = crate::widgets::table_header::TableFrame::new(
            &overlay,
            Some(&queue_header(shell, key).widget()),
        );
        let weak = scroller.downgrade();
        let previous_height = Cell::new(0);
        let resize_offset = Rc::new(Cell::new(None));
        let before_offset = Rc::clone(&resize_offset);
        let owner =
            crate::widgets::layout::allocation_owner(&frame.widget(), move |width, height| {
                if let Some(scroller) = weak.upgrade() {
                    let previous = previous_height.replace(height);
                    before_offset.set(
                        (previous > 0 && previous != height)
                            .then(|| scroller.vadjustment().value()),
                    );
                    width_fit.fit_scroller_allocation(&scroller, width);
                }
            });
        let weak = scroller.downgrade();
        let weak_shell = Rc::downgrade(shell);
        // The table's first reveal shows the playing row at the top, whether the queue
        // rows arrive before or after the panel's layout settles; later reveals keep it in view.
        let opening = Cell::new(true);
        owner.set_after_allocate_callback(move || {
            let Some(scroller) = weak.upgrade() else {
                return;
            };
            if let Some(value) = resize_offset.take() {
                // GtkColumnView otherwise keeps a row at a fractional viewport
                // position, which slides the tracks when a divider changes height.
                let adjustment = scroller.vadjustment();
                let maximum = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
                adjustment.set_value(value.clamp(adjustment.lower(), maximum));
            }
            if let Some(shell) = weak_shell.upgrade()
                && shell.reveal_queue_current(&scroller, fullscreen, opening.get())
            {
                opening.set(false);
            }
        });
        panel.append(&owner);
        table
    };

    let has_rows = model.n_items() != 0;
    table.set_visible(has_rows);
    let key = if fullscreen {
        LibraryListKey::FullscreenTracks
    } else {
        LibraryListKey::Queue
    };
    queue_header(shell, key).set_visible(
        has_rows
            && shell.shell().is_some_and(|window| {
                window
                    .settings
                    .current
                    .borrow()
                    .library_list(key)
                    .display
                    .show_header
            }),
    );
    if let Some(empty) = queue_overlay_empty_label(&scroller, shell) {
        empty.set_visible(!has_rows && !shell.controls.restoring.get());
        empty.set_text(&tr(if reorderable {
            "Nothing queued"
        } else {
            "No matching tracks"
        }));
    }

    if shell
        .selected_queue()
        .is_some_and(|queue| queue.reveal_current[usize::from(fullscreen)].get())
    {
        scroller
            .ancestor(crate::widgets::layout::AllocationOwner::static_type())
            .expect("queue allocation owner")
            .queue_allocate();
    }
}

fn queue_panel_scroller(panel: &gtk::Box) -> Option<gtk::ScrolledWindow> {
    let mut child = panel.first_child();
    while let Some(widget) = child {
        if let Some(scroller) = queue_scroller_in(&widget) {
            return Some(scroller);
        }
        child = widget.next_sibling();
    }
    None
}

fn queue_scroller_in(widget: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if widget.has_css_class("queue-scroller") {
        return widget.clone().downcast::<gtk::ScrolledWindow>().ok();
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(scroller) = queue_scroller_in(&widget) {
            return Some(scroller);
        }
        child = widget.next_sibling();
    }
    None
}

/// The queue position of the first row `scroller` shows whole.
fn queue_view_top(scroller: &gtk::ScrolledWindow, rows: &[Arc<QueueRow>]) -> Option<usize> {
    let adjustment = scroller.vadjustment();
    if rows.is_empty() || adjustment.upper() <= 0.0 {
        return None;
    }
    // Queue rows share one height.
    let height = adjustment.upper() / rows.len() as f64;
    let index = ((adjustment.value() / height).ceil() as usize).min(rows.len() - 1);
    Some(rows[index].position)
}

/// Anchors the row at queue position `top` where it shows, after rows came or went around it.
/// GtkColumnView keeps the scroll offset instead, which slides every row on screen; until its
/// next layout the row is still drawn where it was, so scrolling to it pins it there.
fn hold_queue_view_top(scroller: &gtk::ScrolledWindow, rows: &[Arc<QueueRow>], top: usize) {
    let Some(table) = scroller.child().and_downcast::<gtk::ColumnView>() else {
        return;
    };
    if let Some(index) = rows.iter().position(|row| row.position == top) {
        table.scroll_to(index as u32, None, gtk::ListScrollFlags::NONE, None);
    }
}

fn reveal_queue_current_row(scroller: &gtk::ScrolledWindow, position: usize, top: bool) -> bool {
    let Some(table) = scroller.child().and_downcast::<gtk::ColumnView>() else {
        return false;
    };
    let adjustment = scroller.vadjustment();
    if adjustment.page_size() <= 0.0 {
        return false;
    }
    if top {
        // Scrolled into view from below, a row lines its top up with the viewport's.
        adjustment.set_value(adjustment.upper());
    }
    table.scroll_to(position as u32, None, gtk::ListScrollFlags::NONE, None);
    true
}

pub fn clear_queue_panel_children(
    panel: &gtk::Box,
    header: &crate::widgets::table_header::ColumnViewHeader,
) {
    header.set_visible(false);
    if let Some(scroller) = queue_panel_scroller(panel) {
        if let Some(table) = scroller.child().and_downcast::<gtk::ColumnView>() {
            table.set_visible(false);
        }
        if let Some(overlay) = scroller.parent().and_downcast::<gtk::Overlay>() {
            let mut child = overlay.first_child();
            while let Some(widget) = child {
                if widget.has_css_class("queue-empty-label") {
                    widget.set_visible(false);
                }
                child = widget.next_sibling();
            }
        }
    }
}

impl crate::player::PlayerUi {
    /// Shows the room this player follows in the queue: its name over what the listener has in
    /// the count row, its chat's tab, and in each row who added the song and how many have it.
    fn show_room(self: &Rc<Self>, room: Option<rufin_core::room::RoomView>) {
        self.right_panel.room_chat.show(room.as_ref());
        if let Some(room) = &room {
            self.room_cells.borrow_mut().retain(|(cell, position)| {
                let cell = cell.upgrade();
                if let Some(cell) = &cell {
                    show_room_cell(cell, room, *position);
                }
                cell.is_some()
            });
        }
        // Votes and control change the player's buttons.
        let ruled = |room: &Option<rufin_core::room::RoomView>| {
            (room.as_ref())
                .map(|room| (room.can_control, room.votes, room.votes_needed, room.voted))
        };
        let controls = ruled(&room);
        // Entering or leaving a room changes what the queue's rows show.
        let entered = room.is_some();
        let before = self.room.replace(room);
        self.show_queue_count();
        if ruled(&before) != controls {
            self.update_bottom_player_transport();
        }
        if before.is_some() == entered {
            return;
        }
        self.update_bottom_player_transport();
        for (panel, key) in [
            (&self.right_panel.queue.list, LibraryListKey::Queue),
            (
                &self.views.fullscreen_player.queue.list,
                LibraryListKey::FullscreenTracks,
            ),
        ] {
            let Some(table) = queue_panel_scroller(panel)
                .and_then(|scroller| scroller.child())
                .and_downcast::<gtk::ColumnView>()
            else {
                continue;
            };
            let columns = configure_queue_columns(self, &table, key);
            let fit = (self.queue_panel(key == LibraryListKey::FullscreenTracks))
                .width_fit
                .borrow()
                .clone();
            if let Some(fit) = fit {
                fit.replace(columns);
            }
        }
    }
}

pub fn connect_queue_panel_controls(shell: &Rc<crate::player::PlayerUi>) {
    if let Some(window) = shell.shell() {
        let mut rooms = window.products.room.subscribe();
        let weak = Rc::downgrade(shell);
        glib::spawn_future_local(async move {
            loop {
                let room = rooms.borrow_and_update().room.clone();
                let Some(shell) = weak.upgrade() else {
                    break;
                };
                shell.show_room(room);
                drop(shell);
                if rooms.changed().await.is_err() {
                    break;
                }
            }
        });
        crate::player::room_chat::connect(shell, &window);
    }
    let selection = shell.queue.borrow().selection_model();
    let weak = Rc::downgrade(shell);
    selection.connect_selection_changed(move |_, _, _| {
        if let Some(shell) = weak.upgrade() {
            shell.show_queue_selection();
        }
    });
    for fullscreen in [false, true] {
        let panel = shell.queue_panel(fullscreen);
        let weak = Rc::downgrade(shell);
        panel.list.connect_map(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.refresh_queue_window();
            }
        });
        let weak = Rc::downgrade(shell);
        panel.tabs.connect_active_name_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.show_queue_tab(fullscreen);
            }
        });
        let weak = Rc::downgrade(shell);
        panel.root.connect_map(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.show_queue_tab(fullscreen);
            }
        });
        if let Some(window) = shell.shell() {
            let (room, runtime) = (
                window.products.room.clone(),
                window.products.runtime.clone(),
            );
            panel.undo.connect_clicked(move |_| {
                let room = room.clone();
                runtime.spawn(async move {
                    let _ = (room.execute(rufin_core::room::RoomAction::Undo)).await;
                });
            });
        }
        let weak = Rc::downgrade(shell);
        panel.customize_button.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.present_queue_settings();
            }
        });
        let weak = Rc::downgrade(shell);
        panel.search.connect_search_changed(move |entry| {
            let Some(shell) = weak.upgrade() else {
                return;
            };
            if let Some(queue) = shell.selected_queue() {
                queue.filter.replace(entry.text().trim().to_string());
                queue.apply_filter();
            }
            if let Some(scroller) = queue_panel_scroller(&shell.queue_panel(fullscreen).list) {
                scroller.vadjustment().set_value(0.0);
            }
            shell.render_queue_panel();
        });
        let weak = Rc::downgrade(shell);
        panel.clear_button.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.clear_queue();
            }
        });
        let weak = Rc::downgrade(shell);
        panel.select_action.connect_activate(move |_, _| {
            if let Some(shell) = weak.upgrade() {
                shell.set_queue_selecting(fullscreen, true);
            }
        });
        let weak = Rc::downgrade(shell);
        panel.scroll_action.connect_activate(move |_, _| {
            let Some(shell) = weak.upgrade() else {
                return;
            };
            // The playing row among the rows the panel lists, scrolled into view where they are.
            let index = shell.selected_queue().and_then(|queue| {
                let current = (*queue.current.borrow())?;
                queue
                    .rows
                    .borrow()
                    .iter()
                    .position(|row| row.position == current)
            });
            if let (Some(index), Some(scroller)) = (
                index,
                queue_panel_scroller(&shell.queue_panel(fullscreen).list),
            ) {
                reveal_queue_current_row(&scroller, index, false);
            }
        });
        let weak = Rc::downgrade(shell);
        panel.leave_select.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.set_queue_selecting(fullscreen, false);
            }
        });
        let select_all = selection.downgrade();
        panel.select_all.connect_clicked(move |_| {
            if let Some(selection) = select_all.upgrade() {
                selection.select_all();
            }
        });
        let weak = Rc::downgrade(shell);
        panel.move_up.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.move_queue_selection(true);
            }
        });
        let weak = Rc::downgrade(shell);
        panel.move_down.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.move_queue_selection(false);
            }
        });
        let weak = Rc::downgrade(shell);
        panel.add_to.connect_clicked(move |_| {
            let Some(shell) = weak.upgrade() else {
                return;
            };
            let (Some(window), Some(picked)) = (
                shell.shell(),
                shell
                    .selected_queue()
                    .and_then(|queue| queue.selected_rows()),
            ) else {
                return;
            };
            crate::playlists::picker::present(
                &window,
                MediaDragSource::media_uris(picked.media_uris.iter().cloned()),
            );
        });
        let weak = Rc::downgrade(shell);
        panel.remove.connect_clicked(move |_| {
            let Some(shell) = weak.upgrade() else {
                return;
            };
            let (Some(window), Some(picked)) = (
                shell.shell(),
                shell
                    .selected_queue()
                    .and_then(|queue| queue.selected_rows()),
            ) else {
                return;
            };
            window.products.playback.remove_many(picked.selection);
        });
    }
    shell.show_queue_selection();
}

impl crate::player::PlayerUi {
    /// The sidebar's queue panel, or the fullscreen player's.
    pub(crate) fn queue_panel(&self, fullscreen: bool) -> &crate::player::queue_panel::QueuePanel {
        if fullscreen {
            &self.views.fullscreen_player.queue
        } else {
            &self.right_panel.queue
        }
    }

    pub(crate) fn queue_panels(&self) -> [&crate::player::queue_panel::QueuePanel; 2] {
        [self.queue_panel(false), self.queue_panel(true)]
    }

    /// Up next, in each panel: where a restored queue shows.
    pub(crate) fn show_up_next(&self) {
        for panel in self.queue_panels() {
            panel.set_tab(crate::player::queue_panel::QueueTab::UpNext);
        }
    }

    /// A panel's tab changed or came on screen: the chat and the queues' list, which the panels
    /// share, move to it, and the queues' list is read anew.
    fn show_queue_tab(self: &Rc<Self>, fullscreen: bool) {
        use crate::player::queue_panel::QueueTab;
        let panel = self.queue_panel(fullscreen);
        if !panel.root.is_mapped() {
            return;
        }
        let tab = panel.tab();
        let chat = &self.right_panel.room_chat;
        match tab {
            QueueTab::Chat => {
                panel.host_shared(
                    chat.chat.upcast_ref(),
                    self.right_panel.history.root.upcast_ref(),
                );
                chat.opened();
                self.show_queue_count();
            }
            QueueTab::Queues => {
                panel.host_shared(
                    chat.chat.upcast_ref(),
                    self.right_panel.history.root.upcast_ref(),
                );
                if let Some(window) = self.shell() {
                    crate::player::queue_history::open(&window);
                }
            }
            QueueTab::UpNext => {}
        }
    }

    /// The count row and the chat's tab in each panel.
    pub(crate) fn show_queue_count(&self) {
        let total = self
            .selected_playback()
            .map_or(0, |player| player.queue.total);
        let room = self.room.borrow();
        let unread = self.right_panel.room_chat.unread();
        for panel in self.queue_panels() {
            panel.show_count(total, room.as_ref());
            panel.set_chat(room.is_some(), unread);
        }
    }

    /// Select mode in one panel; the other leaves it, and leaving it lets the selection go.
    fn set_queue_selecting(self: &Rc<Self>, fullscreen: bool, selecting: bool) {
        self.queue_panel(!fullscreen).set_selecting(false);
        self.queue_panel(fullscreen).set_selecting(selecting);
        if !selecting
            && let Some(selection) = self
                .selected_queue()
                .and_then(|queue| queue.selection.borrow().clone())
        {
            selection.unselect_all();
        }
        self.show_queue_selection();
    }

    fn show_queue_selection(&self) {
        let (picked, first, last) = self.selected_queue().map_or((0, false, false), |queue| {
            let Some(selection) = queue.selection.borrow().clone() else {
                return (0, false, false);
            };
            let positions = selection.selection();
            let picked = positions.size() as u32;
            let count = queue.model.n_items();
            (
                picked,
                picked > 0 && positions.minimum() == 0,
                picked > 0 && count > 0 && positions.maximum() == count - 1,
            )
        });
        for panel in self.queue_panels() {
            panel.show_selection(picked, first, last);
        }
    }

    /// Moves the picked rows one place up or down, past the row before the first or after the
    /// last of them.
    fn move_queue_selection(&self, up: bool) {
        let Some(window) = self.shell() else {
            return;
        };
        let target = {
            let Some(queue) = self.selected_queue() else {
                return;
            };
            let Some(selection) = queue.selection.borrow().clone() else {
                return;
            };
            let positions = selection.selection();
            if positions.size() == 0 {
                return;
            }
            let rows = queue.rows.borrow();
            let neighbour = if up {
                positions.minimum().checked_sub(1)
            } else {
                Some(positions.maximum() + 1)
            };
            let Some(row) = neighbour.and_then(|index| rows.get(index as usize)) else {
                return;
            };
            match (row.occurrence_id, up) {
                (Some(id), true) => QueueReorderTarget::BeforeOccurrence(id),
                (Some(id), false) => QueueReorderTarget::AfterOccurrence(id),
                (None, true) => QueueReorderTarget::Before(row.position),
                (None, false) => QueueReorderTarget::After(row.position),
            }
        };
        let Some(picked) = self
            .selected_queue()
            .and_then(|queue| queue.selected_rows())
        else {
            return;
        };
        window.products.playback.reorder(picked.selection, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(position: usize, title: &str) -> Arc<QueueRow> {
        Arc::new(QueueRow {
            occurrence_id: None,
            position,
            track: library::TrackView {
                track_key: library::TrackKey::from_raw(position as i64 + 1),
                source_key: None,
                source_id: None,
                object_id: None,
                media_uri: format!("https://example.test/{position}"),
                metadata: library::TrackMetadata {
                    title: title.to_string(),
                    ..Default::default()
                },
                state: Default::default(),
                access: Default::default(),
                links: Default::default(),
                artwork_binding: None,
            },
            provenance: library::QueueProvenance::Manual,
        })
    }

    #[test]
    fn queue_search_filters_the_retained_window_and_keeps_duplicate_entries() {
        let state = QueueState::new();
        let mut first = row(0, "Été [live]");
        Arc::make_mut(&mut first).track.metadata.artist = "Artist".to_string();
        let mut second = first.clone();
        Arc::make_mut(&mut second).position = 1;
        let mut third = row(2, "Other");
        Arc::make_mut(&mut third).track.metadata.album = "Summer".to_string();
        state.install(vec![first.clone(), second.clone(), third.clone()]);
        state.filter.replace("  ÉTÉ [live]  ".to_string());
        state.apply_filter();
        assert_eq!(*state.rows.borrow(), vec![first, second]);
        for position in 0..2 {
            let window = state.window.borrow();
            let rows = state.rows.borrow();
            let object = state
                .model
                .item(position as u32)
                .and_downcast::<RowItem>()
                .unwrap();
            let payload = object.value::<Arc<QueueRow>>().unwrap();
            assert!(Arc::ptr_eq(&window[position], &rows[position]));
            assert!(Arc::ptr_eq(&rows[position], &payload));
        }
        state.filter.replace("SUMMER".to_string());
        state.apply_filter();
        assert_eq!(*state.rows.borrow(), vec![third]);
        state.filter.replace(String::new());
        state.apply_filter();
        assert_eq!(state.rows.borrow().len(), 3);
    }

    #[test]
    fn changing_the_queue_window_keeps_the_playing_row_without_another_reveal() {
        let state = QueueState::new();
        let current = row(10, "Playing");
        state.install(vec![current.clone()]);
        state.update_current(Some(current.position));
        let object = state.model.item(0).unwrap();
        for pending in &state.reveal_current {
            pending.set(false);
        }

        let mut window = (0..10).map(|i| row(i, "Previous")).collect::<Vec<_>>();
        window.push(current);
        state.install(window);
        assert!(!state.reveal_current[0].get());
        assert!(!state.reveal_current[1].get());
        assert_eq!(object, state.model.item(10).unwrap());

        let mut window = state.window.borrow().iter().cloned().collect::<Vec<_>>();
        window.extend((11..16).map(|i| row(i, "Upcoming")));
        state.install(window);
        assert!(!state.reveal_current[0].get());
        assert!(!state.reveal_current[1].get());
        assert_eq!(object, state.model.item(10).unwrap());
    }
}

pub(crate) fn connect_queue_playlist_button(shell: &Rc<crate::shell::shell::Shell>) {
    for panel in shell.player_ui.queue_panels() {
        let weak = Rc::downgrade(shell);
        panel.playlist_action.connect_activate(move |_, _| {
            let Some(shell) = weak.upgrade() else {
                return;
            };
            let queue = shell.products.playback.clone();
            let weak = Rc::downgrade(&shell);
            gtk::glib::spawn_future_local(async move {
                let result = queue.selection().await;
                let Some(shell) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(tracks) => {
                        shell.new_playlist_dialog_with(String::new(), tracks.as_ref().clone())
                    }
                    Err(error) => shell
                        .control_feedback
                        .show_feedback_toast(error.to_string()),
                }
            });
        });
    }
}
pub(crate) fn present_queue_selection_context_menu(
    target: &gtk::Widget,
    shell: &Rc<crate::shell::shell::Shell>,
    selection: QueueSelectionSnapshot,
    position: Option<(f64, f64)>,
) {
    let surface =
        crate::widgets::interactions::ContextMenuSurface::new(target, "queue-selection", position);
    let menu = rufin_core::menu::selection(&shell.settings.current.borrow());
    let queue = shell.products.playback.clone();
    let remove = selection.selection.clone();
    surface.append_fixed_action(
        localization::msgid("Remove from Queue"),
        crate::widgets::controls::REMOVE_ICON,
        move || queue.remove_many(remove.clone()),
    );
    let queue = shell.products.playback.clone();
    let play = selection.selection.clone();
    if menu.play {
        surface.append_configurable_action(
            rufin_core::settings::ContextMenuItem::Play,
            localization::msgid("Play"),
            crate::widgets::controls::PLAY_ICON,
            move || {
                crate::menus::media_menus::place_queue_selection(
                    &queue,
                    play.clone(),
                    rufin_core::playback::QueuePlacement::Now,
                )
            },
        );
    }
    if menu.add_to_playlist {
        crate::playlists::picker::append_to_menu(
            &surface,
            shell,
            crate::widgets::media_drag::MediaDragSource::media_uris(
                selection.media_uris.iter().cloned(),
            ),
        );
    }
    surface.popup();
}
