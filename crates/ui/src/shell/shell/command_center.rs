use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::widgets::artwork::ArtworkTile;
use adw::prelude::*;
use gtk::{gdk, glib, subclass::prelude::ObjectSubclassIsExt};
use rufin_core::route::{CollectionCategory, Route};
use rufin_core::settings::app::{RecentSearchKind, RecentSearchResult};

use super::Shell;

const SEARCH_COVER_SIZE: i32 = 48;

crate::composite_box!(
    pub SearchPreviewRow,
    search_preview_row_imp,
    "RufinSearchPreviewRow",
    "/app/rufin/rufin/ui/shell/search_row.ui",
    { cover_host: gtk::Box, title_row: gtk::Box, title: gtk::Label, subtitle: gtk::Label, lyrics: crate::widgets::lyrics_snippet::LyricsSnippetView, separator: gtk::Label, kind: gtk::Stack, remove: gtk::Button, play: gtk::Button, menu: gtk::Button }
);

struct PreviewRow {
    row: gtk::ListBoxRow,
    body: SearchPreviewRow,
    cover: ArtworkTile,
}

impl PreviewRow {
    fn new(history: bool) -> Self {
        crate::widgets::lyrics_snippet::LyricsSnippetView::ensure_type();
        let body = SearchPreviewRow::new();
        crate::widgets::recycled_cells::install_playing_indicator(
            &body.imp().title,
            &*body.imp().title_row,
        );
        let cover = ArtworkTile::new(SEARCH_COVER_SIZE);
        body.imp().cover_host.append(&cover.widget());
        let row = gtk::ListBoxRow::builder()
            .child(&body)
            .focusable(false)
            .build();
        body.imp().kind.set_visible(history);
        body.imp().menu.set_visible(!history);
        body.imp().remove.set_visible(history);
        row.add_css_class("search-result");
        row.add_css_class(crate::widgets::interactions::CONTEXT_MENU_HOVER_OWNER_CLASS);
        Self { row, body, cover }
    }

    fn set_playing(&self, current: bool, paused: bool) {
        let imp = self.body.imp();
        if imp.title.has_css_class("track-row-playing") == current
            && imp.title.has_css_class("track-row-paused") == (current && paused)
        {
            return;
        }
        crate::widgets::recycled_cells::set_track_playing(imp.title.upcast_ref(), current, paused);
        crate::widgets::recycled_cells::set_track_playing(self.row.upcast_ref(), current, paused);
        let playing = current && !paused;
        imp.play.set_icon_name(if playing {
            "rufin-media-playback-pause-symbolic"
        } else {
            "rufin-media-playback-start-symbolic"
        });
        crate::widgets::localization::bind_widget_tooltip(
            &*imp.play,
            if playing { "Pause" } else { "Play" },
        );
    }
}

/// What a row does on Enter.
#[derive(Clone)]
enum Action {
    Recent(RecentSearchResult),
    Result(CollectionCategory, usize),
    Category(CollectionCategory),
    /// Opens the search page for what is typed.
    Search,
    /// A command, a place, or something for the playing track.
    Run(Rc<dyn Fn()>),
    /// Lists a narrower set of rows in the panel.
    Narrow(Scope),
}

/// What the panel lists: everything, or one set the typed text filters.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    All,
    /// The app's commands.
    Commands,
    /// What can be done with one result.
    Entry,
    GoTo,
    Playlists,
}

/// Where the panel opens: over the header's field, or in the middle of the window.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Anchor {
    Field,
    Middle,
}

const PANEL_WIDTH: i32 = 660;
const PANEL_MAX_HEIGHT: i32 = 540;
/// How many settings a search lists; typing more narrows them.
const SETTINGS_SHOWN: usize = 8;
/// How long the panel takes to fade as it closes.
const LEAVE_MS: u64 = 120;

type EntryActions = (String, Vec<(String, Option<String>, Rc<dyn Fn()>)>);

type Playlists = (
    Vec<(library::PlaylistKey, String)>,
    Rc<dyn Fn(library::PlaylistKey, String)>,
);

/// One panel for search, places and commands. It opens over the header's field on a click and
/// in the middle of the window on the shortcut, also in the fullscreen player.
pub(super) struct CommandCenter {
    shell: Weak<Shell>,
    entry: gtk::SearchEntry,
    /// The header's field: it shows the query and opens the panel.
    host: gtk::Overlay,
    field_label: gtk::Label,
    parent: gtk::Box,
    session: Rc<crate::library::SearchSession>,
    popover: gtk::Popover,
    /// Dims the app behind the open panel.
    scrim: gtk::Box,
    /// Everything under the first row; it unfolds when the panel opens from the field.
    body: gtk::Revealer,
    widening: RefCell<Option<adw::TimedAnimation>>,
    scroller: gtk::ScrolledWindow,
    list: gtk::ListBox,
    error: gtk::Label,
    empty_results: gtk::Label,
    search_modes: gtk::Box,
    scope_chip: gtk::Label,
    lyrics_cache_prompt: gtk::Box,
    download_lyrics: gtk::Button,
    modes: [gtk::ToggleButton; 2],
    enter_hint: gtk::Stack,
    shift_hint: gtk::Box,
    tab_hint: gtk::Box,
    back_hint: gtk::Box,
    mode_hint: gtk::Box,
    mode_label: gtk::Stack,
    commands_hint: gtk::Box,
    history_heading: gtk::ListBoxRow,
    headings: [gtk::ListBoxRow; 3],
    more: [gtk::Button; 3],
    history: Vec<PreviewRow>,
    previews: [Vec<PreviewRow>; 3],
    actions: RefCell<Vec<(gtk::ListBoxRow, Action)>>,
    /// The rows made for this drawing: commands, places and their headings.
    made: RefCell<Vec<gtk::ListBoxRow>>,
    scope: Cell<Scope>,
    anchor: Cell<Anchor>,
    /// The settings Preferences can find, read when something is first typed.
    settings: RefCell<Option<Vec<crate::preferences::preferences::SettingEntry>>>,
    /// The result Tab was pressed on and what its menu offers.
    entry_actions: RefCell<Option<EntryActions>>,
    /// The playlists the playing track can go to, once read.
    playlists: RefCell<Option<Playlists>>,
    /// What had the keyboard before the panel opened, and takes it back.
    focus_before: RefCell<Option<gtk::glib::WeakRef<gtk::Widget>>>,
    /// What the list was last drawn for; the selection stays while it is the same.
    drawn: RefCell<Option<(Scope, String)>>,
    observer: RefCell<Option<Rc<dyn Fn()>>>,
    entry_handlers: RefCell<Vec<glib::SignalHandlerId>>,
}

impl CommandCenter {
    pub fn new(
        shell: &Rc<Shell>,
        host: &gtk::Overlay,
        field: &gtk::Button,
        field_label: &gtk::Label,
    ) -> Rc<Self> {
        let resource = "shell/command_center.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            popover: gtk::Popover, input: gtk::Box, scope_chip: gtk::Label, body: gtk::Revealer,
            scroller: gtk::ScrolledWindow, list: gtk::ListBox,
            error: gtk::Label,
            search_modes: gtk::Box, by_title: gtk::ToggleButton, by_lyrics: gtk::ToggleButton,
            lyrics_cache_prompt: gtk::Box, download_lyrics: gtk::Button, dismiss_lyrics_cache_prompt: gtk::Button,
            empty_results: gtk::Label, history_heading: gtk::ListBoxRow,
            clear_history: gtk::Button,
            tracks_heading: gtk::ListBoxRow, albums_heading: gtk::ListBoxRow, artists_heading: gtk::ListBoxRow,
            tracks_more: gtk::Button, albums_more: gtk::Button, artists_more: gtk::Button,
            enter_hint: gtk::Stack, shift_hint: gtk::Box, tab_hint: gtk::Box,
            commands_hint: gtk::Box, mode_hint: gtk::Box, mode_label: gtk::Stack,
            back_hint: gtk::Box,
        });
        let entry = shell.chrome.topbar.search.clone();
        // The row has its own search icon, ahead of the scope.
        if let Some(icon) = entry.first_child() {
            icon.set_visible(false);
        }
        entry.set_hexpand(true);
        input.insert_child_after(&entry, Some(&scope_chip));
        let parent = shell.chrome.topbar.window_content.clone();
        popover.set_parent(&parent);
        // A widget over the app and a class on the header: a class on the window would
        // restyle everything in it.
        let scrim = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        scrim.add_css_class("command-scrim");
        scrim.set_can_target(false);
        scrim.set_visible(false);
        scrim.set_accessible_role(gtk::AccessibleRole::Presentation);
        shell.chrome.app_root_overlay.add_overlay(&scrim);
        let popup = Rc::new(Self {
            shell: Rc::downgrade(shell),
            entry,
            host: host.clone(),
            field_label: field_label.clone(),
            parent,
            session: Rc::clone(&shell.search_session),
            popover,
            scrim,
            body,
            widening: RefCell::new(None),
            scroller,
            list,
            error,
            empty_results,
            search_modes,
            scope_chip,
            lyrics_cache_prompt,
            download_lyrics,
            modes: [by_title, by_lyrics],
            enter_hint,
            shift_hint,
            tab_hint,
            back_hint,
            mode_hint,
            mode_label,
            commands_hint,
            history_heading,
            headings: [tracks_heading, albums_heading, artists_heading],
            more: [tracks_more, albums_more, artists_more],
            history: (0..20).map(|_| PreviewRow::new(true)).collect(),
            previews: std::array::from_fn(|_| {
                (0..crate::library::SEARCH_PREVIEW_LIMIT)
                    .map(|_| PreviewRow::new(false))
                    .collect()
            }),
            actions: RefCell::new(Vec::new()),
            made: RefCell::new(Vec::new()),
            scope: Cell::new(Scope::All),
            anchor: Cell::new(Anchor::Middle),
            settings: RefCell::new(None),
            entry_actions: RefCell::new(None),
            playlists: RefCell::new(None),
            focus_before: RefCell::new(None),
            drawn: RefCell::new(None),
            observer: RefCell::new(None),
            entry_handlers: RefCell::new(Vec::new()),
        });
        popup.list.append(&popup.history_heading);
        for row in &popup.history {
            popup.list.append(&row.row);
        }
        for category in CollectionCategory::ALL {
            let index = category as usize;
            popup.list.append(&popup.headings[index]);
            for row in &popup.previews[index] {
                if category == CollectionCategory::Artists {
                    row.row.add_css_class("artist-search-result");
                }
                popup.list.append(&row.row);
            }
        }
        let weak = Rc::downgrade(&popup);
        field.connect_clicked(move |_| {
            if let Some(popup) = weak.upgrade() {
                popup.open(Anchor::Field);
            }
        });
        popup.connect(&clear_history, &dismiss_lyrics_cache_prompt);
        popup
    }

    fn connect(self: &Rc<Self>, clear: &gtk::Button, dismiss_prompt: &gtk::Button) {
        let weak = Rc::downgrade(self);
        dismiss_prompt.connect_clicked(move |_| {
            if let Some(popup) = weak.upgrade()
                && let Some(shell) = popup.shell.upgrade()
            {
                shell
                    .settings
                    .set_app_setting("dismiss lyrics cache prompt", true, |settings| {
                        &mut settings.application.lyrics_cache_prompt_dismissed
                    });
                popup.refresh_cache_prompt();
            }
        });
        let weak = Rc::downgrade(self);
        self.download_lyrics.connect_clicked(move |_| {
            if let Some(popup) = weak.upgrade()
                && let Some(shell) = popup.shell.upgrade()
            {
                shell
                    .settings
                    .set_app_setting("automatic lyrics download", true, |settings| {
                        &mut settings.application.download_lyrics_automatically
                    });
                popup.refresh_cache_prompt();
            }
        });
        for (button, mode) in self
            .modes
            .iter()
            .zip([library::SearchMode::Title, library::SearchMode::Lyrics])
        {
            let session = Rc::downgrade(&self.session);
            button.connect_toggled(move |button| {
                if button.is_active()
                    && let Some(session) = session.upgrade()
                {
                    session.set_mode(mode);
                }
            });
        }
        let actions = gtk::gio::SimpleActionGroup::new();
        let dismiss = gtk::gio::SimpleAction::new("dismiss", None);
        let weak = Rc::downgrade(self);
        dismiss.connect_activate(move |_, _| {
            if let Some(popup) = weak.upgrade() {
                popup.close();
            }
        });
        actions.add_action(&dismiss);
        self.popover
            .insert_action_group("context-menu", Some(&actions));
        for category in CollectionCategory::ALL {
            let index = category as usize;
            let weak = Rc::downgrade(self);
            self.more[index].connect_clicked(move |_| {
                if let Some(popup) = weak.upgrade() {
                    popup.activate(Some(Action::Category(category)), false);
                }
            });
            for (position, row) in self.previews[index].iter().enumerate() {
                let weak = Rc::downgrade(self);
                row.body.imp().play.connect_clicked(move |button| {
                    if let Some(popup) = weak.upgrade() {
                        if popup.previews[index][position]
                            .body
                            .imp()
                            .title
                            .has_css_class("track-row-playing")
                        {
                            let _ = button.activate_action("win.play-pause", None);
                            return;
                        }
                        if let Some(catalog) = popup.catalog() {
                            popup.session.play(category, position, &catalog);
                        }
                    }
                });
                let weak = Rc::downgrade(self);
                row.body.imp().menu.connect_clicked(move |button| {
                    if let Some(popup) = weak.upgrade() {
                        if let Some(catalog) = popup.catalog() {
                            popup.session.present_context(
                                category,
                                position,
                                button.upcast_ref(),
                                &catalog,
                            );
                        }
                    }
                });
            }
        }
        self.entry
            .update_relation(&[gtk::accessible::Relation::Controls(&[self
                .list
                .upcast_ref()])]);
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            if let Some(popup) = weak.upgrade() {
                if let Some(row) = row {
                    popup
                        .entry
                        .update_relation(&[gtk::accessible::Relation::ActiveDescendant(
                            row.upcast_ref(),
                        )]);
                } else {
                    popup
                        .entry
                        .reset_relation(gtk::AccessibleRelation::ActiveDescendant);
                }
                popup.sync_hints();
            }
        });
        let weak = Rc::downgrade(self);
        let mode = Cell::new(self.session.mode());
        self.observer.replace(Some(self.session.observe(move || {
            let Some(popup) = weak.upgrade() else { return };
            let mode_changed = mode.replace(popup.session.mode()) != popup.session.mode();
            popup.sync_field();
            if popup.popover.is_visible() {
                popup.render();
            }
            if mode_changed && let Some(shell) = popup.shell.upgrade() {
                let searching = shell.navigation.routes.borrow().current() == &Route::Search;
                if searching {
                    shell.replace_current_route_when_ready();
                }
            }
        })));
        let weak = Rc::downgrade(self);
        self.entry_handlers
            .borrow_mut()
            .push(self.entry.connect_text_notify(move |entry| {
                let Some(popup) = weak.upgrade() else { return };
                let text = entry.text();
                if popup.scope.get() != Scope::All {
                    popup.render();
                } else if let Some(rest) = text.strip_prefix('>') {
                    // A leading > lists the app's commands. Changing the text here runs this
                    // handler again, in the new scope.
                    popup.scope.set(Scope::Commands);
                    popup.session.set_query("");
                    entry.set_text(rest);
                    entry.set_position(-1);
                } else {
                    popup.session.set_query(&text);
                }
            }));
        let weak = Rc::downgrade(self);
        self.entry_handlers
            .borrow_mut()
            .push(self.entry.connect_activate(move |_| {
                if let Some(popup) = weak.upgrade() {
                    let action = popup.list.selected_row().and_then(|row| popup.action(&row));
                    popup.activate(action, true);
                }
            }));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(popup) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let tab = matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab);
            // Ctrl+Tab switches By Title and By Lyrics.
            if tab
                && modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && popup.scope.get() == Scope::All
            {
                let lyrics = popup.session.mode() == library::SearchMode::Lyrics;
                popup.modes[usize::from(!lyrics)].set_active(true);
                return glib::Propagation::Stop;
            }
            if modifiers.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::META_MASK,
            ) {
                return glib::Propagation::Proceed;
            }
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::Escape => popup.close(),
                gdk::Key::Down | gdk::Key::Up => popup.move_selection(key == gdk::Key::Down),
                gdk::Key::Return | gdk::Key::KP_Enter if shift => {
                    let action = popup.list.selected_row().and_then(|row| popup.action(&row));
                    popup.activate(action, false);
                }
                // Tab lists what can be done with the selected result.
                gdk::Key::Tab if !shift => {
                    let action = popup.list.selected_row().and_then(|row| popup.action(&row));
                    if let Some(Action::Result(category, index)) = action {
                        popup.list_actions(category, index);
                    }
                }
                // The keyboard stays in the entry.
                gdk::Key::ISO_Left_Tab | gdk::Key::Tab => {}
                gdk::Key::BackSpace
                    if popup.scope.get() != Scope::All && popup.entry.text().is_empty() =>
                {
                    popup.set_scope(Scope::All);
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.entry.add_controller(keys);
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(popup) = weak.upgrade() {
                popup.activate(popup.action(row), false);
            }
        });
        let weak = Rc::downgrade(self);
        self.popover.connect_closed(move |_| {
            if let Some(popup) = weak.upgrade() {
                popup.closed();
            }
        });
        let weak = Rc::downgrade(self);
        clear.connect_clicked(move |_| {
            if let Some(popup) = weak.upgrade() {
                if let Some(shell) = popup.shell.upgrade() {
                    if let Err(error) = shell.settings.persistence.clear_search_results() {
                        tracing::warn!(%error, "failed to clear recent searches");
                    }
                    shell.settings.sync();
                    popup.render();
                }
            }
        });
        for row in &self.history {
            let weak = Rc::downgrade(self);
            let target = row.row.downgrade();
            row.body.imp().remove.connect_clicked(move |_| {
                if let (Some(popup), Some(row)) = (weak.upgrade(), target.upgrade()) {
                    let Some(Action::Recent(result)) = popup.action(&row) else {
                        return;
                    };
                    if let Some(shell) = popup.shell.upgrade() {
                        let settings = &shell.settings;
                        if let Err(error) = settings
                            .persistence
                            .remove_search_result(result.kind, &result.media_uri)
                        {
                            tracing::warn!(%error, "failed to remove a recent search");
                        }
                        settings.sync();
                        popup.render();
                    }
                }
            });
            let weak = Rc::downgrade(self);
            let target = row.row.downgrade();
            row.body.imp().play.connect_clicked(move |button| {
                if let (Some(popup), Some(row)) = (weak.upgrade(), target.upgrade()) {
                    if row.has_css_class("track-row-playing") {
                        let _ = button.activate_action("win.play-pause", None);
                        return;
                    }
                    if let (Some(Action::Recent(result)), Some(catalog)) =
                        (popup.action(&row), popup.catalog())
                    {
                        crate::library::SearchSession::play_recent(
                            &result,
                            &catalog,
                            rufin_core::playback::QueuePlacement::Now,
                        );
                        popup.render();
                    }
                }
            });
        }
        // The panel takes no grab: a compositor can refuse one asked for from a key press, and
        // the shortcuts keep working. A press outside it closes it and goes no further.
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.set_button(0);
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, _, _| {
            let Some(popup) = weak.upgrade() else { return };
            if !popup.popover.is_visible() {
                return;
            }
            let inside = gesture
                .current_event()
                .and_then(|event| event.surface())
                .and_then(|surface| gtk::Native::for_surface(&surface))
                .is_some_and(|native| {
                    native.upcast_ref::<gtk::Widget>() == popup.popover.upcast_ref::<gtk::Widget>()
                        || native.is_ancestor(&popup.popover)
                });
            if !inside {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                popup.close();
            }
        });
        if let Some(shell) = self.shell.upgrade() {
            shell.chrome.window.add_controller(click);
        }
        self.sync_field();
    }

    /// Whether `focus` is in the panel.
    pub fn contains(&self, focus: &gtk::Widget) -> bool {
        focus.is_ancestor(&self.popover)
    }

    /// The header's field shows the query, or its placeholder.
    fn sync_field(&self) {
        let query = self.session.query();
        if query.is_empty() {
            self.host.remove_css_class("has-query");
            self.field_label.set_label(&localization::tr("Search"));
        } else {
            self.host.add_css_class("has-query");
            self.field_label.set_label(&query);
        }
    }

    /// Opens the panel at `anchor`; the shortcut on an open panel closes it.
    pub fn open(self: &Rc<Self>, anchor: Anchor) {
        if self.popover.is_visible() {
            if anchor == Anchor::Middle {
                self.close();
            }
            return;
        }
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        self.anchor.set(anchor);
        self.focus_before
            .replace(GtkWindowExt::focus(&shell.chrome.window).map(|focus| focus.downgrade()));
        self.scope.set(Scope::All);
        let query = self.session.query();
        if self.entry.text() != query {
            self.entry.set_text(&query);
        }
        self.entry.set_position(-1);
        self.drawn.replace(None);
        self.place();
        self.render();
        self.scrim.set_visible(true);
        crate::player::fullscreen::arrive(&self.scrim, "arriving");
        shell.chrome.topbar.header.add_css_class("command-dimmed");
        match anchor {
            // The field widens into the panel and the list unfolds under it.
            Anchor::Field => {
                self.host.add_css_class("command-center-open");
                let width = self.popover.width_request();
                let popover = self.popover.downgrade();
                let widening = adw::TimedAnimation::new(
                    &self.popover,
                    f64::from(self.host.width().min(width)),
                    f64::from(width),
                    360,
                    adw::CallbackAnimationTarget::new(move |width| {
                        if let Some(popover) = popover.upgrade() {
                            popover.set_width_request(width as i32);
                        }
                    }),
                );
                widening.set_easing(adw::Easing::EaseOutCubic);
                self.body.set_transition_duration(0);
                self.body.set_reveal_child(false);
                self.popover.popup();
                self.body.set_transition_duration(360);
                self.body.set_reveal_child(true);
                widening.play();
                self.widening.replace(Some(widening));
            }
            // In the middle it fades in while it settles.
            Anchor::Middle => {
                self.body.set_transition_duration(0);
                self.body.set_reveal_child(true);
                self.popover.popup();
                crate::player::fullscreen::arrive(&self.popover, "arriving");
            }
        }
        self.entry.grab_focus();
        self.entry
            .update_state(&[gtk::accessible::State::Expanded(Some(true))]);
    }

    pub fn present(&self) {
        if self.popover.is_visible() {
            self.place();
            self.popover.present();
        }
    }

    pub fn refresh_playback(
        &self,
        current: Option<&crate::widgets::mounted_route::RouteCurrentTrack>,
    ) {
        if !self.popover.is_visible() {
            return;
        }
        let actions = self.actions.borrow();
        for (row, action) in actions.iter() {
            let preview = match action {
                Action::Result(category, position) => &self.previews[*category as usize][*position],
                Action::Recent(_) => {
                    let Some(preview) = self.history.iter().find(|preview| preview.row == *row)
                    else {
                        continue;
                    };
                    preview
                }
                _ => continue,
            };
            let playing = current.is_some_and(|current| match action {
                Action::Result(category, position) => {
                    self.session.preview_matches(*category, *position, current)
                }
                Action::Recent(result) => {
                    crate::library::SearchSession::recent_matches(result, current)
                }
                _ => false,
            });
            preview.set_playing(playing, current.is_some_and(|current| current.paused));
        }
    }

    /// Puts the panel over the header's field or a little above the window's middle, as wide
    /// and as tall as the window leaves it.
    fn place(&self) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let window = &shell.chrome.window;
        let width = PANEL_WIDTH.min((window.width() - 24).max(1));
        let widening = (self.widening.borrow().as_ref())
            .is_some_and(|widening| widening.state() == adw::AnimationState::Playing);
        if !widening {
            self.popover.set_width_request(width);
        }
        let field = (self.anchor.get() == Anchor::Field)
            .then(|| self.host.compute_bounds(&self.parent))
            .flatten();
        let (x, y) = match field {
            // The panel's first row lies over the field.
            Some(field) => (
                (field.x() + field.width() / 2.0) as i32,
                (field.y() - 4.0) as i32,
            ),
            None => (self.parent.width() / 2, self.parent.height() * 15 / 100),
        };
        self.popover
            .set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, 1)));
        let fixed = [
            self.entry.upcast_ref::<gtk::Widget>(),
            self.lyrics_cache_prompt.upcast_ref(),
            self.enter_hint.upcast_ref(),
        ]
        .iter()
        .map(|widget| widget.measure(gtk::Orientation::Vertical, width).1 + 16)
        .sum::<i32>();
        let room = (self.parent.height() - y - 24).min(PANEL_MAX_HEIGHT);
        self.scroller.set_max_content_height((room - fixed).max(1));
    }

    /// The panel fades before it goes: GTK hides a popover the moment it is told to.
    pub(super) fn close(&self) {
        if !self.popover.is_visible() || self.popover.has_css_class("leaving") {
            return;
        }
        if !self.popover.settings().is_gtk_enable_animations() {
            self.popover.popdown();
            return;
        }
        self.popover.add_css_class("leaving");
        self.scrim.add_css_class("leaving");
        let popover = self.popover.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(LEAVE_MS), move || {
            if let Some(popover) = popover
                .upgrade()
                .filter(|popover| popover.has_css_class("leaving"))
            {
                popover.popdown();
            }
        });
    }

    fn closed(&self) {
        self.popover.remove_css_class("leaving");
        self.scrim.remove_css_class("leaving");
        self.scrim.set_visible(false);
        if let Some(shell) = self.shell.upgrade() {
            shell
                .chrome
                .topbar
                .header
                .remove_css_class("command-dimmed");
        }
        self.host.remove_css_class("command-center-open");
        if let Some(focus) = (self.focus_before.take()).and_then(|focus| focus.upgrade())
            && focus.is_mapped()
        {
            focus.grab_focus();
        }
        self.entry
            .update_state(&[gtk::accessible::State::Expanded(Some(false))]);
        self.list.unselect_all();
        for row in self.previews.iter().flatten().chain(&self.history) {
            row.cover.cancel_artwork_request();
            row.set_playing(false, false);
        }
        // The field keeps the query, not what filtered a narrower list.
        self.scope.set(Scope::All);
        self.playlists.replace(None);
        self.entry_actions.replace(None);
        self.settings.replace(None);
        let query = self.session.query();
        if self.entry.text() != query {
            self.entry.set_text(&query);
        }
    }

    fn set_scope(self: &Rc<Self>, scope: Scope) {
        self.scope.set(scope);
        if scope == Scope::Playlists
            && self.playlists.borrow().is_none()
            && let Some(shell) = self.shell.upgrade()
            && let Some(track) = crate::player::state::current_playback_track(
                shell.player_ui.selected_playback().as_deref(),
            )
        {
            let weak = Rc::downgrade(self);
            crate::playlists::picker::destinations(
                &shell,
                crate::widgets::media_drag::MediaDragSource::MediaUris(
                    vec![track.media_uri].into(),
                ),
                move |playlists, add| {
                    if let Some(popup) = weak.upgrade() {
                        popup.playlists.replace(Some((playlists, add)));
                        if popup.popover.is_visible() {
                            popup.render();
                        }
                    }
                },
            );
        }
        // A narrower list starts unfiltered; the whole one shows the query again.
        let text = if scope == Scope::All {
            self.session.query()
        } else {
            String::new()
        };
        if self.entry.text() != text {
            self.entry.set_text(&text);
            self.entry.set_position(-1);
        }
        self.render();
    }

    /// Lists what the menu of a result offers, in place of the results.
    fn list_actions(self: &Rc<Self>, category: CollectionCategory, index: usize) {
        let (Some(shell), Some(row)) = (self.shell.upgrade(), self.session.row(category, index))
        else {
            return;
        };
        let rows = crate::menus::media_menus::row_actions(self.parent.upcast_ref(), &shell, &row);
        if rows.is_empty() {
            return;
        }
        let title = (self.session.previews()[category as usize].get(index))
            .map(|preview| preview.title.clone())
            .unwrap_or_default();
        self.entry_actions.replace(Some((title, rows)));
        self.set_scope(Scope::Entry);
    }

    fn move_selection(&self, down: bool) {
        let rows: Vec<_> = self
            .actions
            .borrow()
            .iter()
            .map(|(row, _)| row.clone())
            .collect();
        let current = self
            .list
            .selected_row()
            .and_then(|selected| rows.iter().position(|row| row == &selected));
        let next = match (current, down) {
            (None, true) => rows.first(),
            (None, false) => rows.last(),
            (Some(index), true) => rows.get(index + 1).or(rows.last()),
            (Some(index), false) => rows.get(index.saturating_sub(1)),
        };
        self.select(next);
    }

    fn select(&self, row: Option<&gtk::ListBoxRow>) {
        self.list.select_row(row);
        if let Some(row) = row
            && let Some(bounds) = row.compute_bounds(&self.list)
        {
            self.scroller
                .vadjustment()
                .clamp_page(bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
        }
    }

    /// The hint bar names what the keys do for the selected row.
    fn sync_hints(&self) {
        let action = self.list.selected_row().and_then(|row| self.action(&row));
        let collection = |kind: RecentSearchKind| kind != RecentSearchKind::Track;
        // Enter plays a result; Shift+Enter opens the page of an album or an artist.
        let (enter, shift) = match &action {
            Some(Action::Result(category, _)) => ("play", *category != CollectionCategory::Tracks),
            Some(Action::Recent(result)) => ("play", collection(result.kind)),
            Some(Action::Run(_)) => ("run", false),
            _ => ("open", false),
        };
        self.enter_hint.set_visible_child_name(enter);
        self.shift_hint.set_visible(shift);
        self.tab_hint
            .set_visible(matches!(action, Some(Action::Result(..))));
        let all = self.scope.get() == Scope::All;
        // Backspace leaves a narrowed list once its filter is empty.
        self.back_hint.set_visible(!all);
        self.commands_hint.set_visible(all);
        self.mode_hint.set_visible(all);
        self.mode_label.set_visible_child_name(
            if self.session.mode() == library::SearchMode::Lyrics {
                "title"
            } else {
                "lyrics"
            },
        );
    }

    fn action(&self, row: &gtk::ListBoxRow) -> Option<Action> {
        self.actions
            .borrow()
            .iter()
            .find(|(candidate, _)| candidate == row)
            .map(|(_, action)| action.clone())
    }

    /// Adds a made row at `index` of the list; `None` puts it last.
    fn add(&self, row: gtk::ListBoxRow, index: &mut Option<i32>, action: Option<Action>) {
        match index {
            Some(index) => {
                self.list.insert(&row, *index);
                *index += 1;
            }
            None => self.list.append(&row),
        }
        if let Some(action) = action {
            self.actions.borrow_mut().push((row.clone(), action));
        }
        self.made.borrow_mut().push(row);
    }

    /// The rows of a narrower list whose labels hold what is typed.
    fn add_filtered(
        self: &Rc<Self>,
        heading: &str,
        rows: impl IntoIterator<Item = (Option<String>, String, Option<String>, Rc<dyn Fn()>)>,
    ) {
        let needle = self.entry.text().trim().to_lowercase();
        let mut index = Some(0);
        self.add(heading_row(heading), &mut index, None);
        for (icon, label, accelerator, run) in rows {
            if needle.is_empty() || label.to_lowercase().contains(&needle) {
                self.add(
                    command_row(icon.as_deref(), &label, accelerator.as_deref(), false),
                    &mut index,
                    Some(Action::Run(run)),
                );
            }
        }
    }

    fn render(self: &Rc<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let scope = self.scope.get();
        let kept = self
            .list
            .selected_row()
            .and_then(|selected| {
                (self.actions.borrow().iter()).position(|(row, _)| row == &selected)
            })
            .filter(|_| {
                self.drawn.borrow().as_ref() == Some(&(scope, self.entry.text().to_string()))
            });
        self.drawn
            .replace(Some((scope, self.entry.text().to_string())));
        self.actions.borrow_mut().clear();
        for row in self.made.borrow_mut().drain(..) {
            self.list.remove(&row);
        }
        let lyrics = self.session.mode() == library::SearchMode::Lyrics;
        self.modes[usize::from(lyrics)].set_active(true);
        let query = if scope == Scope::All {
            self.session.query()
        } else {
            String::new()
        };
        self.search_modes.set_visible(scope == Scope::All);
        self.scope_chip.set_visible(scope != Scope::All);
        let entry_title = (self.entry_actions.borrow().as_ref())
            .map(|(title, _)| title.clone())
            .unwrap_or_default();
        self.scope_chip.set_label(&match scope {
            Scope::All | Scope::Entry => entry_title.clone(),
            Scope::Commands => localization::tr("Commands"),
            Scope::GoTo => localization::tr("Go to"),
            Scope::Playlists => localization::tr("Add to Playlist"),
        });
        self.refresh_cache_prompt();
        let track = crate::player::state::current_playback_track(
            shell.player_ui.selected_playback().as_deref(),
        );
        let application = shell.chrome.application.clone();
        let accelerator = move |action: &str, target: Option<&glib::Variant>| {
            application
                .accels_for_action(&gtk::gio::Action::print_detailed_name(action, target))
                .first()
                .map(ToString::to_string)
        };
        match scope {
            Scope::All if query.is_empty() => {
                if let Some(track) = &track {
                    // What can be done with the playing track comes first.
                    let mut index = Some(0);
                    let favorite = crate::favorites::favorite_button_is_active(
                        &shell.player_ui.views.player_controls.favorite_button,
                    );
                    let favorite_shell = Rc::downgrade(&shell);
                    self.add(
                        command_row(
                            Some(if favorite {
                                crate::favorites::FAVORITE_REMOVE_ICON
                            } else {
                                crate::favorites::FAVORITE_ADD_ICON
                            }),
                            &localization::tr(if favorite {
                                "Remove from Favorites"
                            } else {
                                "Add to Favorites"
                            }),
                            accelerator("win.toggle-favorite", None).as_deref(),
                            false,
                        ),
                        &mut index,
                        Some(Action::Run(Rc::new(move || {
                            if let Some(shell) = favorite_shell.upgrade() {
                                shell.toggle_current_track_favorite();
                            }
                        }))),
                    );
                    self.add(
                        command_row(
                            Some(crate::widgets::interactions::ADD_TO_PLAYLIST_ICON),
                            &localization::tr("Add to Playlist"),
                            None,
                            true,
                        ),
                        &mut index,
                        Some(Action::Narrow(Scope::Playlists)),
                    );
                    self.add(
                        command_row(
                            Some(crate::widgets::interactions::GO_TO_ICON),
                            &localization::tr("Go to"),
                            None,
                            true,
                        ),
                        &mut index,
                        Some(Action::Narrow(Scope::GoTo)),
                    );
                    let playback = shell.products.playback.clone();
                    let seed = library::RadioSeed::Track(track.media_uri.clone());
                    self.add(
                        command_row(
                            Some(crate::widgets::interactions::RADIO_ICON),
                            &localization::tr("Track radio"),
                            None,
                            false,
                        ),
                        &mut index,
                        Some(Action::Run(Rc::new(move || {
                            playback.play_radio(rufin_core::playback::RadioPlayRequest::now(
                                seed.clone(),
                            ))
                        }))),
                    );
                }
            }
            Scope::All => {
                let label = localization::tr_with("Search for \"{query}\"", &[("query", &query)]);
                self.add(
                    command_row(Some("rufin-search-symbolic"), &label, None, false),
                    &mut Some(0),
                    Some(Action::Search),
                );
            }
            Scope::Commands => self.add_filtered(
                &localization::tr("Commands"),
                super::actions::commands(&shell)
                    .into_iter()
                    .map(|command| command_parts(&shell, command)),
            ),
            Scope::Entry => {
                let rows = (self.entry_actions.borrow().as_ref())
                    .map(|(_, rows)| rows.clone())
                    .unwrap_or_default();
                self.add_filtered(
                    &entry_title,
                    rows.into_iter()
                        .map(|(label, icon, run)| (icon, label, None, run)),
                );
            }
            Scope::GoTo => {
                let entries = track.as_ref().map_or_else(Vec::new, |track| {
                    crate::menus::media_menus::go_to_entries(
                        &shell,
                        &library::Row::Track(track.clone().into()),
                    )
                });
                self.add_filtered(
                    &localization::tr("Go to"),
                    entries
                        .into_iter()
                        .map(|(label, icon, open)| (Some(icon.to_owned()), label, None, open)),
                );
            }
            Scope::Playlists => {
                let playlists = self.playlists.borrow().clone();
                let (playlists, add) = playlists.unzip();
                self.add_filtered(
                    &localization::tr("Add to Playlist"),
                    playlists.into_iter().flatten().map(|(key, name)| {
                        let (add, destination) = (add.clone(), name.clone());
                        let run: Rc<dyn Fn()> = Rc::new(move || {
                            if let Some(add) = &add {
                                add(key, destination.clone());
                            }
                        });
                        (
                            Some(crate::widgets::interactions::ADD_TO_PLAYLIST_ICON.to_owned()),
                            name,
                            None,
                            run,
                        )
                    }),
                );
            }
        }
        let history = if scope == Scope::All && query.is_empty() {
            shell
                .settings
                .current
                .borrow()
                .recent_search_results
                .clone()
        } else {
            Vec::new()
        };
        let status = self.session.status();
        let loading = !query.is_empty() && status == "loading";
        self.list
            .update_state(&[gtk::accessible::State::Busy(loading)]);
        self.error.set_visible(
            !query.is_empty() && (status == "error" || (status == "initial" && !lyrics)),
        );
        self.history_heading.set_visible(!history.is_empty());
        for (index, row) in self.history.iter().enumerate() {
            row.set_playing(false, false);
            let recent = history.get(index);
            row.row.set_visible(recent.is_some());
            if let Some(result) = recent {
                row.body.imp().title.set_text(&result.title);
                row.body.imp().subtitle.set_text(&result.subtitle);
                row.body
                    .imp()
                    .separator
                    .set_visible(!result.subtitle.is_empty());
                row.body
                    .imp()
                    .subtitle
                    .set_visible(!result.subtitle.is_empty());
                row.body
                    .imp()
                    .kind
                    .set_visible_child_name(match result.kind {
                        RecentSearchKind::Track => "track",
                        RecentSearchKind::Album => "album",
                        RecentSearchKind::Artist => "artist",
                    });
                if result.kind == RecentSearchKind::Artist {
                    row.row.add_css_class("artist-search-result");
                } else {
                    row.row.remove_css_class("artist-search-result");
                }
                let artwork = result
                    .artwork_binding
                    .as_deref()
                    .map(rufin_core::artwork::ArtworkBinding::opaque)
                    .unwrap_or_default();
                shell
                    .artwork
                    .bind_artwork_tile(&row.cover, artwork, SEARCH_COVER_SIZE);
                self.actions
                    .borrow_mut()
                    .push((row.row.clone(), Action::Recent(result.clone())));
            } else {
                shell.artwork.clear_artwork_tile(&row.cover);
            }
        }
        let mut count = 0;
        let previews = self.session.previews();
        for category in CollectionCategory::ALL {
            let index = category as usize;
            let previews = &previews[index];
            self.headings[index].set_visible(!query.is_empty() && !previews.is_empty());
            for (position, row) in self.previews[index].iter().enumerate() {
                row.set_playing(false, false);
                let preview = previews.get(position).filter(|_| !query.is_empty());
                let skeleton = loading && category == CollectionCategory::Tracks && position < 3;
                row.row.set_visible(preview.is_some() || skeleton);
                row.row.set_selectable(!skeleton);
                row.row.set_activatable(!skeleton);
                row.body.imp().play.set_visible(!skeleton);
                row.body.imp().menu.set_visible(!skeleton);
                row.body
                    .imp()
                    .lyrics
                    .bind(preview.and_then(|preview| preview.lyrics.as_ref()));
                if skeleton {
                    row.body.add_css_class("search-preview-loading");
                    row.body.imp().title.set_text("");
                    row.body.imp().subtitle.set_text("");
                    row.body.imp().subtitle.set_visible(true);
                } else {
                    row.body.remove_css_class("search-preview-loading");
                }
                if let Some(preview) = preview {
                    row.body.imp().title.set_text(&preview.title);
                    row.body.imp().subtitle.set_text(&preview.subtitle);
                    row.body
                        .imp()
                        .subtitle
                        .set_visible(!preview.subtitle.is_empty());
                    shell.artwork.bind_artwork_tile(
                        &row.cover,
                        preview.artwork.clone(),
                        SEARCH_COVER_SIZE,
                    );
                    self.actions
                        .borrow_mut()
                        .push((row.row.clone(), Action::Result(category, position)));
                    count += 1;
                } else {
                    shell.artwork.clear_artwork_tile(&row.cover);
                }
            }
        }
        // After the music: the sidebar's places with their shortcuts, and once something is
        // typed the app's commands, each where its name holds it.
        let mut named = 0;
        if scope == Scope::All {
            let needle = query.trim().to_lowercase();
            let holds = |label: &str| needle.is_empty() || label.to_lowercase().contains(&needle);
            let mut last = None;
            let items = shell.settings.current.borrow().sidebar.route_items.clone();
            let places: Vec<_> = items
                .iter()
                .filter(|item| item.visible)
                .map(|item| rufin_core::route::sidebar_route_descriptor(item.item))
                .enumerate()
                .filter(|(_, place)| holds(&localization::tr(place.title)))
                .collect();
            if !places.is_empty() {
                self.add(heading_row(&localization::tr("Go to")), &mut last, None);
            }
            named += places.len();
            for (position, place) in places {
                let target = (position as u32 + 1).to_variant();
                let (weak, route) = (Rc::downgrade(&shell), place.root_route.clone());
                self.add(
                    command_row(
                        Some(place.icon_name),
                        &localization::tr(place.title),
                        accelerator("win.navigate-sidebar", Some(&target)).as_deref(),
                        false,
                    ),
                    &mut last,
                    Some(Action::Run(Rc::new(move || {
                        if let Some(shell) = weak.upgrade() {
                            shell.navigate(route.clone());
                        }
                    }))),
                );
            }
            let commands: Vec<_> = if needle.is_empty() {
                Vec::new()
            } else {
                super::actions::commands(&shell)
                    .into_iter()
                    .filter(|command| holds(&command.label))
                    .collect()
            };
            if !commands.is_empty() {
                self.add(heading_row(&localization::tr("Commands")), &mut last, None);
            }
            named += commands.len();
            for command in commands {
                let (icon, label, keys, run) = command_parts(&shell, command);
                self.add(
                    command_row(icon.as_deref(), &label, keys.as_deref(), false),
                    &mut last,
                    Some(Action::Run(run)),
                );
            }
        }
        // And the settings: Enter opens Preferences on one.
        if scope == Scope::All && !query.trim().is_empty() {
            if self.settings.borrow().is_none() {
                let entries = crate::preferences::preferences::setting_entries(&shell);
                self.settings.replace(Some(entries));
            }
            let settings = self.settings.borrow();
            let found: Vec<_> = (settings.iter().flatten())
                .filter(|setting| setting.matches(&query))
                .take(SETTINGS_SHOWN)
                .collect();
            let mut last = None;
            if !found.is_empty() {
                self.add(
                    heading_row(&localization::tr("Preferences")),
                    &mut last,
                    None,
                );
            }
            named += found.len();
            for setting in found {
                let row = command_row(Some(setting.icon), &setting.title, None, false);
                if let Some(content) = row.child().and_downcast::<gtk::Box>() {
                    let place = gtk::Label::new(Some(&setting.context));
                    place.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    place.add_css_class("dim-label");
                    content.append(&place);
                }
                self.add(row, &mut last, Some(Action::Run(Rc::clone(&setting.open))));
            }
        }
        let empty = !query.is_empty() && status == "results" && count == 0 && named == 0;
        if empty {
            self.empty_results.set_text(&localization::tr_with(
                "No results for \"{query}\"",
                &[("query", &query)],
            ));
        }
        self.empty_results.set_visible(empty);
        let row = {
            let actions = self.actions.borrow();
            kept.and_then(|index| actions.get(index))
                .or(actions.first())
                .map(|(row, _)| row.clone())
        };
        self.select(row.as_ref());
        self.sync_hints();
        self.refresh_playback(
            crate::widgets::mounted_route::route_current_track(
                shell.player_ui.selected_playback().as_deref(),
            )
            .as_ref(),
        );
    }

    pub(super) fn refresh_cache_prompt(&self) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let show = self.scope.get() == Scope::All
            && self.session.mode() == library::SearchMode::Lyrics
            && !self.session.query().is_empty()
            && rufin_core::runtime::source::shows_lyrics_cache_prompt(
                shell.settings.current.borrow().application.clone(),
                shell.source.configured.borrow().sources.clone(),
            );
        self.lyrics_cache_prompt.set_visible(show);
        self.place();
    }

    fn catalog(&self) -> Option<Rc<crate::library::CatalogUi>> {
        let shell = self.shell.upgrade()?;
        Some(crate::library::CatalogUi::new(&shell))
    }

    /// Runs a row. Enter plays a result (`play`); Shift+Enter and a click open the page of an
    /// album or an artist instead.
    fn activate(self: &Rc<Self>, action: Option<Action>, play: bool) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        if let Some(Action::Narrow(scope)) = action {
            self.set_scope(scope);
            return;
        }
        self.close();
        match action {
            Some(Action::Recent(result)) => {
                if let Some(catalog) = self.catalog() {
                    if play {
                        crate::library::SearchSession::play_recent(
                            &result,
                            &catalog,
                            rufin_core::playback::QueuePlacement::Now,
                        );
                    } else {
                        crate::library::SearchSession::activate_recent(&result, &catalog);
                    }
                }
            }
            Some(Action::Result(category, index)) => {
                if let Some(catalog) = self.catalog() {
                    if play {
                        self.session.play(category, index, &catalog);
                    } else {
                        self.session.activate(category, index, &catalog);
                    }
                }
            }
            Some(Action::Run(run)) => run(),
            other => {
                if let Some(Action::Category(category)) = other {
                    self.session.set_category(category);
                }
                self.session.submit();
                if shell.navigation.routes.borrow().current() != &Route::Search {
                    shell.navigate(Route::Search);
                }
            }
        }
    }
}

/// A command as a row's icon, name and shortcut, and what runs it.
fn command_parts(
    shell: &Rc<Shell>,
    command: super::actions::Command,
) -> (Option<String>, String, Option<String>, Rc<dyn Fn()>) {
    let keys = shell
        .chrome
        .application
        .accels_for_action(&gtk::gio::Action::print_detailed_name(
            &command.action,
            command.target.as_ref(),
        ))
        .first()
        .map(ToString::to_string);
    let window = shell.chrome.window.clone();
    let (action, target) = (command.action, command.target);
    let run: Rc<dyn Fn()> = Rc::new(move || {
        let _ = gtk::prelude::WidgetExt::activate_action(&window, &action, target.as_ref());
    });
    (command.icon, command.label, keys, run)
}

/// The title of a set of rows.
fn heading_row(title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.add_css_class("heading");
    gtk::ListBoxRow::builder()
        .child(&label)
        .selectable(false)
        .activatable(false)
        .focusable(false)
        .build()
}

/// A command, a place or an action: its icon, its name, its shortcut, and a mark where it
/// lists more rows.
fn command_row(
    icon: Option<&str>,
    title: &str,
    accelerator: Option<&str>,
    more: bool,
) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let image = gtk::Image::new();
    image.set_icon_name(icon);
    image.set_pixel_size(16);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    content.append(&image);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    content.append(&label);
    if let Some(accelerator) = accelerator {
        let keys = adw::ShortcutLabel::new(accelerator);
        keys.set_valign(gtk::Align::Center);
        content.append(&keys);
    }
    if more {
        let mark = gtk::Image::from_icon_name("rufin-go-next-symbolic");
        mark.set_accessible_role(gtk::AccessibleRole::Presentation);
        mark.add_css_class("dim-label");
        content.append(&mark);
    }
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .focusable(false)
        .build();
    row.add_css_class("command-row");
    row
}

impl Drop for CommandCenter {
    fn drop(&mut self) {
        for handler in self.entry_handlers.get_mut().drain(..) {
            self.entry.disconnect(handler);
        }
        self.popover.unparent();
    }
}
