//! A saved playlist's page while it edits the playlist: its name, picture and options in the
//! header, which Done saves; its tracks picked, moved and removed in place, each change saved as
//! it is made.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use library::{PlaylistKey, PlaylistMove, PlaylistPathMode, Row};

use crate::editors::playlist_artwork::ArtworkEditor;
use crate::library::detail_showcase::{DetailShowcaseView, ShowcaseEditParts};
use crate::library::playlist_entries::PlaylistEntriesView;
use crate::library::routes::PageReads;
use crate::shell::shell::Shell;
use crate::widgets::view_model::Rows;
use rufin_core::playlist_files::PlaylistFileSettings;
use rufin_core::route::Route;

pub(crate) struct PlaylistPageEdit {
    shell: Weak<Shell>,
    playlist: PlaylistKey,
    /// Whether its tracks change here; a playlist that does not take changes edits its header
    /// alone.
    tracks: bool,
    showcase: DetailShowcaseView,
    header: ShowcaseEditParts,
    entries: Rc<PlaylistEntriesView>,
    /// Reads the page again where it is, in the order editing shows or the one its settings do.
    refresh: Box<dyn Fn()>,
    widgets: Widgets,
    session: RefCell<Option<Session>>,
    /// Whether it is reading what it edits, to edit it.
    entering: Cell<bool>,
}

/// What the page edits, while it does.
struct Session {
    artwork: Rc<ArtworkEditor>,
    /// The name and Public as last saved.
    saved: (String, Option<bool>),
    linked: bool,
}

struct Widgets {
    bar: gtk::Revealer,
    pick_actions: gtk::Box,
    /// Select All: the idle pill's, and beside Clear while the bar has room for it.
    select_all: gtk::Button,
    count: gtk::Label,
    number: gtk::Label,
    done: gtk::Button,
    place: gtk::ToggleButton,
    /// The hint Move to… shows in the bar, and its text where the bar has room for it.
    place_hint: gtk::Box,
    place_hint_text: gtk::Label,
    /// What the picked tracks show besides the moves, which the hint stands in for while Move
    /// to… waits.
    pick_lead: gtk::Box,
    pick_tail: gtk::Box,
    /// Top, Up, Down and Bottom. At the narrowest, Up and Down show, or while Move to… waits,
    /// Top and Bottom.
    moves: [gtk::Button; 4],
    fit: BarFit,
    grow: BarGrow,
    file_pill: gtk::MenuButton,
    file_pill_label: gtk::Label,
    linked_file: adw::ActionRow,
    file_name: adw::EntryRow,
    auto_refresh: adw::SwitchRow,
    auto_save: adw::ComboRow,
    path_mode: adw::ComboRow,
    file_error: gtk::Label,
    /// The rows a linked file has.
    linked_rows: [gtk::Widget; 5],
    public_options: gtk::Box,
    public: gtk::Switch,
}

/// How far the bar gives up room to stay on one line: none, its buttons' icons (Cancel, Move
/// to…, Remove and Save), the count's badge for "N selected" and Clear, and two moves for four.
/// Each is the page's breakpoint at the width where the one before it no longer fits, which the
/// bar measures as its picks change.
struct BarFit {
    page: glib::WeakRef<adw::BreakpointBin>,
    /// The breakpoints of the icons, the badge and the two moves.
    steps: [adw::Breakpoint; 3],
    selection_bar: gtk::Box,
    bar_middle: gtk::Box,
    icon_buttons: [gtk::Widget; 4],
    /// The labels that give way to icons, each with its icon.
    labels: [(gtk::Widget, gtk::Widget); 4],
    remove_label: gtk::Widget,
    clear: gtk::Widget,
    badge: gtk::Widget,
    two_moves: Cell<bool>,
    /// The count's digits the bar was measured with; a count as long measures the same.
    measured: Cell<Option<usize>>,
}

/// The bar's width as tracks come to be picked: a pill of Select All, Cancel and Save while none
/// are, which grows as wide as the page before the picks' actions fade in, and narrows back.
#[derive(Default)]
struct BarGrow {
    wide: Cell<bool>,
    /// While it widens, the picks' actions wait.
    growing: Cell<bool>,
    animation: RefCell<Option<adw::TimedAnimation>>,
}

impl PlaylistPageEdit {
    /// Edits `playlist` on its page, `content`, whose header is `showcase` and whose tracks are
    /// `entries`, read through `reads`; `tracks` is whether its tracks change. Answers the page
    /// with the bar the picked tracks' actions float in, and the edit, which the page holds.
    pub(crate) fn install(
        shell: &Rc<Shell>,
        playlist: PlaylistKey,
        tracks: bool,
        showcase: &DetailShowcaseView,
        entries: &Rc<PlaylistEntriesView>,
        reads: &PageReads,
        content: &gtk::Widget,
    ) -> (gtk::Widget, Rc<Self>) {
        let resource = "routes/playlist_edit.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            page: adw::BreakpointBin, icons: adw::Breakpoint, badge: adw::Breakpoint,
            two_moves: adw::Breakpoint, page_overlay: gtk::Overlay,
            selection_bar: gtk::Box, bar_middle: gtk::Box,
            cancel_label: gtk::Label, cancel_icon: gtk::Image,
            done_label: gtk::Label, done_icon: gtk::Image,
            place_selection_label: gtk::Label, place_selection_icon: gtk::Image,
            place_hint_short: gtk::Label, remove_selection_label: gtk::Label,
            bar_revealer: gtk::Revealer,
            pick_actions: gtk::Box, select_all_picks: gtk::Button,
            selection_count: gtk::Label, selection_number: gtk::Button,
            selection_number_label: gtk::Label,
            clear_selection: gtk::Button, cancel_edit: gtk::Button, done_edit: gtk::Button,
            move_top: gtk::Button, move_up: gtk::Button, move_down: gtk::Button,
            move_bottom: gtk::Button, place_selection: gtk::ToggleButton, place_hint: gtk::Box,
            place_hint_text: gtk::Label,
            remove_selection: gtk::Button, more_selection: gtk::Button,
            pick_lead: gtk::Box, pick_tail: gtk::Box,
            file_pill: gtk::MenuButton, file_pill_label: gtk::Label,
            linked_file: adw::ActionRow, file_name: adw::EntryRow, auto_refresh: adw::SwitchRow,
            auto_save: adw::ComboRow, path_mode: adw::ComboRow,
            link_file: gtk::Button, unlink_file: gtk::Button, save_file: gtk::Button,
            reload_file: gtk::Button, delete_file: gtk::Button, file_error: gtk::Label,
            file_actions: adw::WrapBox, public_options: gtk::Box, playlist_public: gtk::Switch,
        });
        page_overlay.set_child(Some(content));
        let header = showcase.edit_parts();
        header.options.append(&file_pill);
        header.options.append(&public_options);
        let edit = Rc::new(Self {
            shell: Rc::downgrade(shell),
            playlist,
            tracks,
            showcase: showcase.clone(),
            header,
            entries: Rc::clone(entries),
            refresh: Box::new(reads.weak(PageReads::refresh)),
            widgets: Widgets {
                bar: bar_revealer,
                pick_actions,
                select_all: select_all_picks.clone(),
                count: selection_count.clone(),
                number: selection_number_label,
                done: done_edit.clone(),
                place: place_selection.clone(),
                place_hint,
                place_hint_text: place_hint_text.clone(),
                pick_lead,
                pick_tail,
                moves: [
                    move_top.clone(),
                    move_up.clone(),
                    move_down.clone(),
                    move_bottom.clone(),
                ],
                fit: BarFit {
                    page: page.downgrade(),
                    steps: [icons, badge, two_moves],
                    selection_bar,
                    bar_middle,
                    icon_buttons: [
                        cancel_edit.clone().upcast(),
                        place_selection.clone().upcast(),
                        remove_selection.clone().upcast(),
                        done_edit.clone().upcast(),
                    ],
                    labels: [
                        (cancel_label.upcast(), cancel_icon.upcast()),
                        (done_label.upcast(), done_icon.upcast()),
                        (
                            place_selection_label.upcast(),
                            place_selection_icon.upcast(),
                        ),
                        (place_hint_text.clone().upcast(), place_hint_short.upcast()),
                    ],
                    remove_label: remove_selection_label.upcast(),
                    clear: clear_selection.clone().upcast(),
                    badge: selection_number.clone().upcast(),
                    two_moves: Cell::new(false),
                    measured: Cell::new(None),
                },
                grow: BarGrow::default(),
                file_pill,
                file_pill_label,
                linked_rows: [
                    auto_refresh.clone().upcast(),
                    file_name.clone().upcast(),
                    auto_save.clone().upcast(),
                    path_mode.clone().upcast(),
                    file_actions.upcast(),
                ],
                linked_file,
                file_name,
                auto_refresh,
                auto_save,
                path_mode,
                file_error,
                public_options,
                public: playlist_public,
            },
            session: RefCell::default(),
            entering: Cell::new(false),
        });
        edit.connect_header(
            &cancel_edit,
            &[
                (&link_file, "link"),
                (&unlink_file, "unlink"),
                (&save_file, "save"),
                (&reload_file, "reload"),
                (&delete_file, "delete"),
            ],
        );
        let clear = clear_selection.clone();
        selection_number.connect_clicked(move |_| clear.emit_clicked());
        let picks = edit.entries.selection.selection_model();
        select_all_picks.connect_clicked(move |_| {
            picks.select_all();
        });
        let weak = Rc::downgrade(&edit);
        page.connect_current_breakpoint_notify(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.fit_bar(edit.fit_step());
                edit.show_parts();
            }
        });
        let weak = Rc::downgrade(&edit);
        edit.widgets.fit.selection_bar.connect_map(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.widgets.fit.measured.set(None);
                edit.show_picked();
            }
        });
        edit.fit_bar(edit.fit_step());
        edit.show_parts();
        edit.connect_tracks(
            &[
                (&move_top, PlaylistMove::Start),
                (&move_up, PlaylistMove::Up),
                (&move_down, PlaylistMove::Down),
                (&move_bottom, PlaylistMove::End),
            ],
            &clear_selection,
            &remove_selection,
            &more_selection,
        );
        edit.install_shortcuts(&page);
        edit.release_name_focus(&page);
        (page.upcast(), edit)
    }

    fn connect_header(
        self: &Rc<Self>,
        cancel: &gtk::Button,
        file_actions: &[(&gtk::Button, &'static str)],
    ) {
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.cancel();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.done.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.apply("done");
            }
        });
        let weak = Rc::downgrade(self);
        self.header.name.connect_activate(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.apply("done");
            }
        });
        for (button, action) in file_actions {
            let weak = Rc::downgrade(self);
            let action = *action;
            button.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.apply(action);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.widgets.file_name.connect_apply(move |row| {
            if let Some(edit) = weak.upgrade() {
                edit.rename_file(row.text().to_string());
            }
        });
    }

    fn connect_tracks(
        self: &Rc<Self>,
        moves: &[(&gtk::Button, PlaylistMove)],
        clear: &gtk::Button,
        remove: &gtk::Button,
        more: &gtk::Button,
    ) {
        for (button, to) in moves {
            let weak = Rc::downgrade(self);
            let to = *to;
            button.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.move_picked(to);
                }
            });
        }
        let picks = self.entries.selection.selection_model();
        clear.connect_clicked(move |_| {
            picks.unselect_all();
        });
        let weak = Rc::downgrade(self);
        remove.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.remove_picked();
            }
        });
        let weak = Rc::downgrade(self);
        more.connect_clicked(move |button| {
            if let Some(edit) = weak.upgrade() {
                edit.present_menu(button.upcast_ref());
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.place.connect_toggled(move |toggle| {
            if let Some(edit) = weak.upgrade() {
                edit.set_placing(toggle.is_active());
            }
        });
        let weak = Rc::downgrade(self);
        self.entries
            .selection
            .selection_model()
            .connect_selection_changed(move |_, _, _| {
                if let Some(edit) = weak.upgrade() {
                    edit.show_picked();
                }
            });
    }

    /// Edits the playlist on its page, once it has read what it edits.
    pub(crate) fn enter(self: &Rc<Self>) {
        if self.session.borrow().is_some() || self.entering.replace(true) {
            return;
        }
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let playlist = self.playlist;
        glib::spawn_future_local(async move {
            let owner = &shell.products.source;
            let read = async {
                let settings = rufin_core::playlist_files::settings(owner, playlist)
                    .recv()
                    .await
                    .map_err(|error| error.to_string())??;
                let artwork = rufin_core::playlists::playlist_artwork_editing(owner, playlist)
                    .recv()
                    .await
                    .map_err(|error| error.to_string())??;
                let public = if settings.can_link {
                    None
                } else {
                    rufin_core::playlists::playlist_public(owner, playlist)
                        .recv()
                        .await
                        .map_err(|error| error.to_string())??
                };
                Ok::<_, String>((settings, artwork, public))
            }
            .await;
            let Some(edit) = weak.upgrade() else {
                return;
            };
            edit.entering.set(false);
            match read {
                Ok((settings, artwork, public)) => edit.begin(&shell, settings, artwork, public),
                Err(error) => shell.control_feedback.show_feedback_toast(error),
            }
        });
    }

    fn begin(
        self: &Rc<Self>,
        shell: &Rc<Shell>,
        settings: PlaylistFileSettings,
        editing: rufin_core::playlists::PlaylistArtworkEditing,
        public: Option<bool>,
    ) {
        let playlist = self.playlist;
        let artwork = ArtworkEditor::new(
            &shell.products.source,
            &shell.artwork,
            editing,
            &self.header.options,
            &self.widgets.done,
            Some(Box::new(move |owner| {
                rufin_core::playlists::regenerate_playlist_artwork(owner, playlist)
            })),
        );
        // The editor covers the cover, at its size.
        artwork.over_cover();
        artwork.overlay.set_size_request(1, 1);
        artwork.overlay.set_halign(gtk::Align::Fill);
        artwork.overlay.set_valign(gtk::Align::Fill);
        artwork.frame.set_valign(gtk::Align::Fill);
        self.header.options.append(&artwork.status);
        let name = self.showcase.title_text();
        self.header.name.set_text(&name);
        self.widgets.file_pill.set_visible(settings.can_link);
        self.widgets.public_options.set_visible(public.is_some());
        self.widgets.public.set_active(public.unwrap_or(false));
        let linked = settings.link.is_some();
        self.show_file_settings(&settings);
        self.showcase.set_editing(Some(artwork.frame.upcast_ref()));
        self.widgets.bar.set_reveal_child(true);
        self.session.replace(Some(Session {
            artwork,
            saved: (name, public),
            linked,
        }));
        if self.tracks {
            let weak = Rc::downgrade(self);
            self.entries
                .selection
                .set_editing(Some(Rc::new(move |dragged, to| {
                    if let Some(edit) = weak.upgrade() {
                        edit.move_dragged(dragged, to);
                    }
                })));
            rufin_core::playlists::open_playlist_draft(&shell.products.source, playlist);
            self.entries.set_editing(true);
            (self.refresh)();
        }
    }

    /// Shows the page as it was, letting go of what was not saved.
    fn leave(&self) {
        let Some(session) = self.session.take() else {
            return;
        };
        self.widgets.file_pill.popdown();
        self.header.options.remove(&session.artwork.status);
        self.showcase.set_editing(None);
        self.widgets.bar.set_reveal_child(false);
        if self.tracks {
            if let Some(shell) = self.shell.upgrade() {
                rufin_core::playlists::close_playlist_draft(&shell.products.source, self.playlist);
            }
            let selection = &self.entries.selection;
            selection.set_editing(None);
            selection.set_landing(None);
            self.widgets.place.set_active(false);
            selection.selection_model().unselect_all();
            self.entries.set_editing(false);
            (self.refresh)();
        }
    }

    /// Saves the name, the picture, Public, the file's options and the tracks' draft, then does
    /// `action`: Save leaves editing, Open links a file after, and the other file actions act
    /// on the file, editing on.
    fn apply(self: &Rc<Self>, action: &'static str) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let name = self.header.name.text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let Some((artwork, (saved_name, saved_public), linked)) =
            self.session.borrow().as_ref().map(|session| {
                (
                    Rc::clone(&session.artwork),
                    session.saved.clone(),
                    session.linked,
                )
            })
        else {
            return;
        };
        let change = artwork.change();
        artwork.set_busy(true);
        let auto_refresh = self.widgets.auto_refresh.is_active();
        let auto_save = match self.widgets.auto_save.selected() {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        };
        let path_mode = match self.widgets.path_mode.selected() {
            1 => PlaylistPathMode::Relative,
            2 => PlaylistPathMode::Absolute,
            _ => PlaylistPathMode::Automatic,
        };
        let public = saved_public.map(|_| self.widgets.public.is_active());
        let changed_public = public.filter(|_| public != saved_public);
        let changed_name = name != saved_name;
        let playlist = self.playlist;
        let tracks = self.tracks;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let owner = &shell.products.source;
            let saved_draft = {
                let source = owner.clone();
                shell.products.runtime.spawn(async move {
                    if tracks {
                        rufin_core::playlists::save_playlist_draft(&source, playlist).await
                    } else {
                        Ok(())
                    }
                })
            };
            let result: Result<(), String> = async {
                saved_draft.await.map_err(|error| error.to_string())??;
                if linked {
                    rufin_core::playlist_files::update(
                        owner,
                        playlist,
                        auto_refresh,
                        auto_save,
                        path_mode,
                    )
                    .recv()
                    .await
                    .map_err(|error| error.to_string())??;
                }
                if change.is_some() || changed_name || changed_public.is_some() {
                    rufin_core::playlists::update_playlist(
                        owner,
                        playlist,
                        changed_name.then(|| name.clone()),
                        changed_public,
                        change,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                }
                Ok(())
            }
            .await;
            artwork.set_busy(false);
            if let Err(error) = result {
                artwork.message(&error, true);
                return;
            }
            artwork.saved();
            let Some(edit) = weak.upgrade() else {
                return;
            };
            if let Some(session) = edit.session.borrow_mut().as_mut() {
                session.saved = (name, public);
            }
            if matches!(action, "done" | "link") {
                edit.leave();
                if action == "link" {
                    shell.link_playlist_file_dialog(playlist);
                }
                return;
            }
            let completed = shell.playlist_file_action(playlist, action).await;
            if action == "delete" && completed {
                edit.leave();
                return;
            }
            if tracks {
                rufin_core::playlists::open_playlist_draft(owner, playlist);
            }
            if let Ok(Ok(settings)) = rufin_core::playlist_files::settings(owner, playlist)
                .recv()
                .await
            {
                edit.show_file_settings(&settings);
                if let Some(session) = edit.session.borrow_mut().as_mut() {
                    session.linked = settings.link.is_some();
                }
            }
            // A reload can rename the playlist.
            if completed
                && let Ok(rows) = shell
                    .products
                    .library
                    .playlists(&[playlist], &library::ReadCancellation::new())
                    .await
                && let Some(row) = rows.first()
            {
                edit.header.name.set_text(&row.name);
                if let Some(session) = edit.session.borrow_mut().as_mut() {
                    session.saved.0 = row.name.clone();
                }
            }
        });
    }

    fn rename_file(self: &Rc<Self>, name: String) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let playlist = self.playlist;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let owner = &shell.products.source;
            match rufin_core::playlist_files::rename_file(owner, playlist, name)
                .recv()
                .await
            {
                Ok(Err(error)) => shell.control_feedback.show_feedback_toast(error),
                Ok(Ok(())) => {
                    if let Ok(Ok(settings)) = rufin_core::playlist_files::settings(owner, playlist)
                        .recv()
                        .await
                        && let Some(edit) = weak.upgrade()
                    {
                        edit.show_file_settings(&settings);
                    }
                }
                Err(_) => {}
            }
        });
    }

    /// Shows the linked file and its options.
    fn show_file_settings(&self, settings: &PlaylistFileSettings) {
        let widgets = &self.widgets;
        let unlinked = localization::tr("No file linked");
        widgets.linked_file.set_subtitle(
            settings
                .display_path
                .as_deref()
                .filter(|_| settings.link.is_some())
                .unwrap_or(&unlinked),
        );
        for row in &widgets.linked_rows {
            row.set_visible(settings.link.is_some());
        }
        let error = settings
            .link
            .as_ref()
            .and_then(|link| link.error.as_deref());
        widgets.file_error.set_text(error.unwrap_or(""));
        widgets.file_error.set_visible(error.is_some());
        let Some(link) = &settings.link else {
            widgets.file_pill_label.set_text(&unlinked);
            return;
        };
        let file = link.path.rsplit(['/', '\\']).next().unwrap_or(&link.path);
        widgets.file_pill_label.set_text(file);
        widgets.file_name.set_text(file);
        widgets.auto_refresh.set_active(link.auto_refresh);
        widgets.auto_save.set_selected(match link.auto_save {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        widgets.path_mode.set_selected(match link.path_mode {
            PlaylistPathMode::Automatic => 0,
            PlaylistPathMode::Relative => 1,
            PlaylistPathMode::Absolute => 2,
        });
    }

    /// Shows what is picked, and the actions for it while anything is.
    fn show_picked(self: &Rc<Self>) {
        let selection = &self.entries.selection;
        let count = selection.positions().size();
        let picked = selection.is_editing() && count > 0;
        self.widgets.count.set_text(&localization::trn_with(
            "{count} selected",
            "{count} selected",
            count,
            &[("count", &count.to_string())],
        ));
        self.widgets.number.set_text(&count.to_string());
        if count == 0 {
            self.widgets.place.set_active(false);
        }
        // With every track picked, a move has nowhere to take them.
        let movable = count < u64::from(selection.selection_model().n_items());
        for button in &self.widgets.moves {
            button.set_sensitive(movable);
        }
        self.widgets.place.set_sensitive(movable);
        let digits = count.to_string().len();
        if self.widgets.fit.measured.get() != Some(digits) {
            self.measure_bar();
        }
        self.show_parts();
        self.grow_bar(picked);
    }

    /// Shows the bar's parts for what is picked, Move to… and the bar's step: the count, Clear
    /// and the actions while tracks are picked and the bar is wide, the hint for Move to…, and
    /// Select All while it can add any.
    fn show_parts(&self) {
        let selection = &self.entries.selection;
        let count = selection.positions().size();
        let picked = selection.is_editing() && count > 0;
        self.show_parts_as(
            self.fit_step(),
            picked && !self.widgets.grow.growing.get(),
            self.widgets.place.is_active(),
            count >= u64::from(selection.selection_model().n_items()),
        );
    }

    fn show_parts_as(&self, step: usize, picks: bool, placing: bool, all: bool) {
        let widgets = &self.widgets;
        widgets.pick_lead.set_visible(picks && !placing);
        widgets.pick_actions.set_visible(picks);
        widgets.place_hint.set_visible(picks && placing);
        widgets.pick_tail.set_visible(!placing);
        // Beside Clear only while the whole bar fits; the idle pill keeps it at every width.
        widgets
            .select_all
            .set_visible(!placing && !all && (!picks || step == 0));
    }

    /// Grows the bar as wide as the page while tracks are picked, the picks' actions fading in
    /// once it is, or narrows it back to the pill; at once without animations.
    fn grow_bar(self: &Rc<Self>, wide: bool) {
        let grow = &self.widgets.grow;
        if grow.wide.get() == wide {
            return;
        }
        if let Some(animation) = grow.animation.take() {
            animation.skip();
        }
        grow.wide.set(wide);
        let bar = &self.widgets.bar;
        let content = self.widgets.fit.selection_bar.clone();
        let from = content.width();
        let room = bar.parent().map_or(0, |page| {
            page.width() - bar.margin_start() - bar.margin_end()
        });
        if wide {
            grow.growing.set(true);
            self.show_parts();
        } else {
            bar.set_halign(gtk::Align::Center);
        }
        let to = if wide {
            room
        } else {
            content.set_width_request(-1);
            content.measure(gtk::Orientation::Horizontal, -1).1
        };
        content.set_width_request(from);
        let target = adw::CallbackAnimationTarget::new({
            let content = content.clone();
            move |width| content.set_width_request(width.round() as i32)
        });
        let animation =
            adw::TimedAnimation::new(&content, f64::from(from), f64::from(to), 200, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        let weak = Rc::downgrade(self);
        animation.connect_done(move |_| {
            let Some(edit) = weak.upgrade() else {
                return;
            };
            edit.widgets.fit.selection_bar.set_width_request(-1);
            if wide {
                edit.widgets.bar.set_halign(gtk::Align::Fill);
                edit.widgets.grow.growing.set(false);
                edit.show_parts();
                edit.fade_in_picks();
            }
        });
        grow.animation.replace(Some(animation.clone()));
        if from <= 0 || room <= 0 || !content.is_mapped() {
            animation.skip();
        } else {
            animation.play();
        }
    }

    /// The picks' actions fade in on the grown bar.
    fn fade_in_picks(&self) {
        let parts: [gtk::Widget; 2] = [
            self.widgets.pick_lead.clone().upcast(),
            self.widgets.pick_actions.clone().upcast(),
        ];
        let target = adw::CallbackAnimationTarget::new({
            let parts = parts.clone();
            move |opacity| {
                for part in &parts {
                    part.set_opacity(opacity);
                }
            }
        });
        adw::TimedAnimation::new(&parts[1], 0.0, 1.0, 150, target).play();
    }

    /// Moves the picked tracks to `to`; they stay picked where they land.
    fn move_picked(&self, to: PlaylistMove) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let selection = &self.entries.selection;
        let Some(picked) = selection.selected_entries() else {
            return;
        };
        // The filtered list does not show the playlist's order, so picks do not follow it.
        if !selection.filtered() {
            selection.set_landing(landing(&self.entries.rows, &selection.positions(), to));
        }
        draft_move(&shell, self.playlist, picked.input, to);
    }

    /// Moves what a drag carried: the picked tracks, which stay picked, or a row that was not
    /// picked, after which nothing is.
    fn move_dragged(
        &self,
        dragged: crate::widgets::selection::PlaylistEntrySelectionSnapshot,
        to: PlaylistMove,
    ) {
        let selection = &self.entries.selection;
        // A drag from a picked row carries the picks; one pick comes as its own entry.
        let picks = selection.positions();
        let carries_picks = if picks.size() == 1 {
            let picked = self
                .entries
                .rows
                .ready(picks.nth(0) as usize)
                .and_then(|row| match row.as_ref() {
                    Row::Track(track) => track.entry.as_ref().map(|entry| entry.key),
                    _ => None,
                });
            matches!(&dragged.input, library::MemberSelection::Entries(keys)
                if keys.len() == 1 && picked == keys.first().copied())
        } else {
            picks.size() > 1 && dragged.count as u64 == picks.size()
        };
        if carries_picks {
            self.move_picked(to);
            return;
        }
        selection.selection_model().unselect_all();
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        draft_move(&shell, self.playlist, dragged.input, to);
    }

    /// Takes the picked tracks out of the draft; Save removes them from the playlist.
    fn remove_picked(&self) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let selection = &self.entries.selection;
        let Some(picked) = selection.selected_entries() else {
            return;
        };
        selection.selection_model().unselect_all();
        let source = shell.products.source.clone();
        let playlist = self.playlist;
        let task = shell.products.runtime.spawn(async move {
            rufin_core::playlists::remove_from_playlist_draft(&source, playlist, picked.input).await
        });
        glib::spawn_future_local(async move {
            if let Ok(Err(error)) = task.await {
                shell.control_feedback.show_feedback_toast(error);
            }
        });
    }

    /// Whether leaving now would let go of anything: the header's fields or the draft.
    fn changed(&self) -> bool {
        let Some(shell) = self.shell.upgrade() else {
            return false;
        };
        let session = self.session.borrow();
        let Some(session) = session.as_ref() else {
            return false;
        };
        let (saved_name, saved_public) = &session.saved;
        self.header.name.text().trim() != saved_name
            || session.artwork.change().is_some()
            || saved_public.is_some_and(|public| public != self.widgets.public.is_active())
            || self.tracks
                && rufin_core::playlists::playlist_draft_changed(
                    &shell.products.source,
                    self.playlist,
                )
    }

    /// Cancel: leaves at once when nothing changed, else after asking to discard the changes.
    fn cancel(self: &Rc<Self>) {
        if !self.changed() {
            self.leave();
            return;
        }
        let resource = "preferences/dialogs/playlist_name.ui";
        let dialog: adw::AlertDialog = crate::ui_resource::object(
            &crate::ui_resource::builder(resource),
            resource,
            "discard_changes",
        );
        crate::widgets::popup::install_light_dismiss(&dialog);
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("discard"), move |_, _| {
            if let Some(edit) = weak.upgrade() {
                edit.leave();
            }
        });
        dialog.present(Some(&self.showcase));
    }

    /// The picked tracks' menu: the one a right click on them opens.
    fn present_menu(&self, anchor: &gtk::Widget) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        if let Some(picked) = self.entries.selection.selected_entries() {
            crate::menus::media_menus::present_playlist_entry_selection_menu(
                anchor, &shell, picked, None,
            );
        }
    }

    /// The step the page's breakpoint stands for: 0 while the bar fits whole.
    fn fit_step(&self) -> usize {
        let fit = &self.widgets.fit;
        fit.page
            .upgrade()
            .and_then(|page| page.current_breakpoint())
            .and_then(|current| fit.steps.iter().position(|step| *step == current))
            .map_or(0, |index| index + 1)
    }

    /// Shows the bar as `step` leaves it; each step keeps the ones before it.
    fn fit_bar(&self, step: usize) {
        let widgets = &self.widgets;
        let fit = &widgets.fit;
        let icons = step >= 1;
        for button in &fit.icon_buttons {
            if icons {
                button.add_css_class("image-button");
            } else {
                button.remove_css_class("image-button");
            }
        }
        for (label, icon) in &fit.labels {
            label.set_visible(!icons);
            icon.set_visible(icons);
        }
        fit.remove_label.set_visible(!icons);
        let room = if icons { 4 } else { 6 };
        widgets.bar.set_margin_start(bar_margin(step));
        widgets.bar.set_margin_end(bar_margin(step));
        fit.selection_bar.set_spacing(room);
        fit.bar_middle.set_margin_start(room - 4);
        fit.bar_middle.set_margin_end(room - 4);
        widgets.pick_actions.set_spacing(room);
        let badge = step >= 2;
        widgets.count.set_visible(!badge);
        fit.clear.set_visible(!badge);
        fit.badge.set_visible(badge);
        fit.two_moves.set(step >= 3);
        self.show_moves();
    }

    /// Measures how wide the bar is with the tracks picked at each step, and moves each step's
    /// breakpoint to the width where the step before it no longer fits.
    fn measure_bar(&self) {
        let widgets = &self.widgets;
        let fit = &widgets.fit;
        if !fit.selection_bar.is_mapped() {
            return;
        }
        let count = self.entries.selection.positions().size();
        fit.measured.set(Some(count.to_string().len()));
        let request = fit.selection_bar.width_request();
        fit.selection_bar.set_width_request(-1);
        let needs = [0, 1, 2].map(|step| {
            self.fit_bar(step);
            self.show_parts_as(step, true, false, false);
            let (_, natural, _, _) = fit.selection_bar.measure(gtk::Orientation::Horizontal, -1);
            natural + bar_margin(step) * 2
        });
        fit.selection_bar.set_width_request(request);
        for (step, need) in fit.steps.iter().zip(needs) {
            step.set_condition(Some(&adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                f64::from(need - 1),
                adw::LengthUnit::Px,
            )));
        }
        self.fit_bar(self.fit_step());
        self.show_parts();
    }

    /// Shows the moves the bar has room for: all four, or at the narrowest, Up and Down, or Top
    /// and Bottom while Move to… waits.
    fn show_moves(&self) {
        let two = self.widgets.fit.two_moves.get();
        let placing = self.widgets.place.is_active();
        for (index, button) in self.widgets.moves.iter().enumerate() {
            let ends = index == 0 || index == 3;
            button.set_visible(!two || ends == placing);
        }
    }

    /// While Move to… is on, a click on a row puts the picked tracks above or below it.
    fn set_placing(self: &Rc<Self>, placing: bool) {
        let selection = &self.entries.selection;
        let count = selection.positions().size();
        self.widgets
            .place_hint_text
            .set_text(&localization::trn_with(
                "Click above or below a track to move the picked track there.",
                "Click above or below a track to move the {count} picked tracks there.",
                count,
                &[("count", &count.to_string())],
            ));
        self.show_parts();
        self.show_moves();
        let weak = Rc::downgrade(self);
        selection.set_placing(placing.then(|| {
            Rc::new(move |to| {
                if let Some(edit) = weak.upgrade() {
                    edit.move_picked(to);
                    edit.widgets.place.set_active(false);
                }
            }) as Rc<dyn Fn(PlaylistMove)>
        }));
    }

    /// Alt with the arrows, Home and End moves the picked tracks while the page edits.
    /// A press anywhere else lets go of the name field, as it does in a browser.
    fn release_name_focus(&self, page: &adw::BreakpointBin) {
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let name = self.header.name.downgrade();
        press.connect_pressed(move |gesture, _, x, y| {
            let (Some(page), Some(name)) = (gesture.widget(), name.upgrade()) else {
                return;
            };
            if !name.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                return;
            }
            let inside = page
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|picked| picked == name || picked.is_ancestor(&name));
            if !inside && let Some(root) = page.root() {
                root.set_focus(None::<&gtk::Widget>);
            }
        });
        page.add_controller(press);
    }

    fn install_shortcuts(self: &Rc<Self>, page: &adw::BreakpointBin) {
        let controller = gtk::ShortcutController::new();
        let alt = gtk::gdk::ModifierType::ALT_MASK;
        for (key, to) in [
            (gtk::gdk::Key::Up, PlaylistMove::Up),
            (gtk::gdk::Key::Down, PlaylistMove::Down),
            (gtk::gdk::Key::Home, PlaylistMove::Start),
            (gtk::gdk::Key::End, PlaylistMove::End),
        ] {
            let weak = Rc::downgrade(self);
            let action = gtk::CallbackAction::new(move |_, _| {
                let Some(edit) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let selection = &edit.entries.selection;
                if !selection.is_editing() || selection.positions().is_empty() {
                    return glib::Propagation::Proceed;
                }
                edit.move_picked(to);
                glib::Propagation::Stop
            });
            controller.add_shortcut(gtk::Shortcut::new(
                Some(gtk::KeyvalTrigger::new(key, alt)),
                Some(action),
            ));
        }
        page.add_controller(controller);
    }
}

/// The bar's room at the page's sides: less once it keeps to icons.
fn bar_margin(step: usize) -> i32 {
    if step >= 1 { 8 } else { 12 }
}

/// Moves what `selection` names to `to` in the playlist's draft.
fn draft_move(
    shell: &Rc<Shell>,
    playlist: PlaylistKey,
    selection: library::MemberSelection,
    to: PlaylistMove,
) {
    let source = shell.products.source.clone();
    let task = shell.products.runtime.spawn(async move {
        rufin_core::playlists::move_in_playlist_draft(&source, playlist, selection, to).await
    });
    let shell = Rc::clone(shell);
    glib::spawn_future_local(async move {
        if let Ok(Err(error)) = task.await {
            shell.control_feedback.show_feedback_toast(error);
        }
    });
}

/// A page that goes while it edits lets its draft go.
impl Drop for PlaylistPageEdit {
    fn drop(&mut self) {
        if self.tracks
            && self.session.get_mut().is_some()
            && let Some(shell) = self.shell.upgrade()
        {
            rufin_core::playlists::close_playlist_draft(&shell.products.source, self.playlist);
        }
    }
}

fn landing(rows: &Rows<Row>, picked: &gtk::Bitset, to: PlaylistMove) -> Option<gtk::Bitset> {
    let positions = (0..rows.len() as i64).collect::<Vec<_>>();
    let picked_set = (0..picked.size())
        .map(|index| picked.nth(index as u32) as i64)
        .collect::<HashSet<_>>();
    let position_of = |entry: library::PlaylistEntryKey| {
        rows.ready_position(|row| {
            matches!(row, Row::Track(track) if track.entry.as_ref().is_some_and(|own| own.key == entry))
        })
        .map(|position| library::PlaylistEntryKey::from_raw(i64::from(position)))
    };
    let to = match to {
        PlaylistMove::Before(entry) => PlaylistMove::Before(position_of(entry)?),
        PlaylistMove::After(entry) => PlaylistMove::After(position_of(entry)?),
        other => other,
    };
    let landed = gtk::Bitset::new_empty();
    for (index, position) in library::moved_order(&positions, &picked_set, to)
        .into_iter()
        .enumerate()
    {
        if picked_set.contains(&position) {
            landed.add(index as u32);
        }
    }
    Some(landed)
}

impl Shell {
    /// Edits `playlist` on its page, opening the page when another one shows.
    pub(crate) fn edit_playlist(self: &Rc<Self>, playlist: PlaylistKey) {
        let route = Route::PlaylistDetail(playlist);
        if let Some(edit) = self.mounted_route_edit(&route) {
            edit();
            return;
        }
        self.playlist_edit_request.set(Some(playlist));
        self.open_route(route);
    }

    async fn playlist_file_action(self: &Rc<Self>, key: PlaylistKey, action: &'static str) -> bool {
        let owner = &self.products.source;
        let resource = "preferences/dialogs/playlist_name.ui";
        if action == "delete" {
            let dialog: adw::AlertDialog = crate::ui_resource::object(
                &crate::ui_resource::builder(resource),
                resource,
                "file_delete_confirmation",
            );
            crate::widgets::popup::install_light_dismiss(&dialog);
            if dialog.choose_future(Some(&self.chrome.window)).await != "delete" {
                return false;
            }
        }
        let receiver = match action {
            "unlink" => rufin_core::playlist_files::unlink(owner, key),
            "reload" => rufin_core::playlist_files::reload(owner, key, false),
            "delete" => rufin_core::playlist_files::delete_file(owner, key),
            _ => rufin_core::playlist_files::save(owner, key, false),
        };
        let mut result = receiver.recv().await;
        if let Ok(Err(error)) = &result
            && matches!(action, "save" | "reload")
            && rufin_core::playlist_files::is_conflict(error)
        {
            let dialog: adw::AlertDialog = crate::ui_resource::object(
                &crate::ui_resource::builder(resource),
                resource,
                "file_conflict",
            );
            dialog.set_body(error);
            crate::widgets::popup::install_light_dismiss(&dialog);
            let receiver = match dialog
                .choose_future(Some(&self.chrome.window))
                .await
                .as_str()
            {
                "load" => rufin_core::playlist_files::reload(owner, key, true),
                "replace" => rufin_core::playlist_files::save(owner, key, true),
                _ => return false,
            };
            result = receiver.recv().await;
        }
        match result {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                self.control_feedback.show_feedback_toast(error);
                false
            }
            Err(_) => false,
        }
    }
}

pub(crate) fn delete_playlist_dialog(name: &str, delete: impl Fn() + 'static) -> adw::AlertDialog {
    let resource = "preferences/dialogs/playlist_delete.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, { dialog: adw::AlertDialog });
    dialog.set_body(&dialog.body().replace("{name}", name));
    dialog.connect_response(Some("delete"), move |_, _| delete());
    dialog
}

pub(crate) fn delete_playlists_dialog(
    count: usize,
    delete: impl Fn() + 'static,
) -> adw::AlertDialog {
    let resource = "preferences/dialogs/playlist_delete.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, { selection_dialog: adw::AlertDialog });
    selection_dialog.set_body(&localization::trn_with(
        "Delete {count} playlist?",
        "Delete {count} playlists?",
        count as u64,
        &[("count", &count.to_string())],
    ));
    selection_dialog.connect_response(Some("delete"), move |_, _| delete());
    selection_dialog
}
