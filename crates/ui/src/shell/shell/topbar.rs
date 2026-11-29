use std::rc::Rc;

use adw::prelude::*;

use super::{Shell, layout::ResolvedLeftSidebarMode};

pub(crate) struct Topbar {
    pub window_content: gtk::Box,
    pub content_host: adw::Bin,
    pub header: gtk::HeaderBar,
    /// The fullscreen player's background behind the header.
    pub backdrop: crate::player::fullscreen_background::FullscreenBackground,
    /// Where the query is typed: the command center's entry.
    pub search: gtk::SearchEntry,
    command_center: std::cell::RefCell<Option<Rc<super::command_center::CommandCenter>>>,
    /// The header's field, which shows the query and opens the command center.
    search_host: gtk::Overlay,
    search_field: gtk::Button,
    search_label: gtk::Label,
    search_shortcut: adw::ShortcutLabel,
    pub menu: gtk::MenuButton,
    sidebar: gtk::Button,
    navigation: gtk::Box,
    /// Holds the fullscreen player's own buttons, ahead of the library's.
    player_host: gtk::Box,
    back: gtk::Button,
    forward: gtk::Button,
    actions: gtk::Box,
    source: gtk::MenuButton,
    controller: gtk::MenuButton,
    rooms: gtk::MenuButton,
    room_offer: std::cell::RefCell<Option<Box<dyn Fn(&str)>>>,
    playback_targets: gtk::Box,
    pub casting_host: gtk::Box,
    mini_title: adw::WindowTitle,
    /// Stands in for the title while the fullscreen player shows what is playing itself.
    no_title: gtk::Box,
    mini: std::cell::Cell<bool>,
    narrow: std::cell::Cell<bool>,
    /// Whether the fullscreen player is open, and whether the header names what is playing.
    player: std::cell::Cell<(bool, bool)>,
}

impl Topbar {
    pub fn contains_search_focus(&self, focus: &gtk::Widget) -> bool {
        (self.command_center.borrow().as_ref()).is_some_and(|center| center.contains(focus))
    }

    /// Opens the command center: over the header's field, or in the middle of the window where
    /// the header shows none. The mini player has no room for it.
    pub fn open_command_center(&self, at_field: bool) {
        use super::command_center::Anchor;
        if self.mini.get() {
            return;
        }
        let field = self.header.title_widget().as_ref() == Some(self.search_host.upcast_ref());
        let center = self.command_center.borrow().clone();
        if let Some(center) = center {
            center.open(if at_field && field {
                Anchor::Field
            } else {
                Anchor::Middle
            });
        }
    }

    pub fn allocate_search_popup(&self) {
        if let Some(popup) = self.command_center.borrow().as_ref() {
            popup.present();
        }
    }

    pub fn close_search_popup(&self) {
        if let Some(popup) = self.command_center.borrow().as_ref() {
            popup.close();
        }
    }

    /// Marks the source button while the selected source's server does not answer.
    pub fn set_source_unreachable(&self, unreachable: bool) {
        if unreachable {
            self.source.add_css_class("source-unreachable");
        } else {
            self.source.remove_css_class("source-unreachable");
        }
        let tooltip = if unreachable {
            localization::tr("Server is unreachable")
        } else {
            localization::tr("Select Source")
        };
        self.source.set_tooltip_text(Some(&tooltip));
    }

    pub fn refresh_lyrics_cache_prompt(&self) {
        if let Some(popup) = self.command_center.borrow().as_ref() {
            popup.refresh_cache_prompt();
        }
    }

    pub fn refresh_search_playback(
        &self,
        current: Option<&crate::widgets::mounted_route::RouteCurrentTrack>,
    ) {
        if let Some(popup) = self.command_center.borrow().as_ref() {
            popup.refresh_playback(current);
        }
    }

    pub fn new() -> Self {
        let resource = "shell/topbar.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            window_content: gtk::Box,
            content_host: adw::Bin,
            header: gtk::HeaderBar,
            search_host: gtk::Overlay,
            search_field: gtk::Button,
            search_label: gtk::Label,
            search_shortcut: adw::ShortcutLabel,
            menu: gtk::MenuButton,
            sidebar: gtk::Button,
            navigation: gtk::Box,
            player_host: gtk::Box,
            back: gtk::Button,
            forward: gtk::Button,
            actions: gtk::Box,
            source: gtk::MenuButton,
            controller: gtk::MenuButton,
            rooms: gtk::MenuButton,
            playback_targets: gtk::Box,
            casting_host: gtk::Box,
            mini_title: adw::WindowTitle,
        });
        // The field asks for its usual width and gives way as the header narrows.
        search_host.set_child(None::<&gtk::Widget>);
        search_host.set_child(Some(&crate::widgets::layout::preferred_width_owner(
            &search_field,
            324,
        )));
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(&localization::tr("Search")));
        search.update_property(&[gtk::accessible::Property::Label(&localization::tr(
            "Search",
        ))]);
        crate::widgets::controls::configure_search_entry(&search);
        window_content.remove(&header);
        let backdrop = crate::player::fullscreen_background::FullscreenBackground::new();
        backdrop.set_visible(false);
        let header_layers = gtk::Overlay::new();
        header_layers.set_child(Some(&backdrop));
        header_layers.add_overlay(&header);
        header_layers.set_measure_overlay(&header, true);
        // The header, free to be narrower than its current buttons while the window shrinks.
        let titlebar = super::layout::ShellAllocationOwner::new(&header_layers);
        titlebar.set_vexpand(false);
        titlebar.set_minimum_size(Some(0), None);
        window_content.prepend(&titlebar);
        Self {
            window_content,
            content_host,
            header,
            backdrop,
            search,
            command_center: std::cell::RefCell::new(None),
            search_host,
            search_field,
            search_label,
            search_shortcut,
            menu,
            sidebar,
            navigation,
            player_host,
            back,
            forward,
            actions,
            source,
            controller,
            rooms,
            room_offer: std::cell::RefCell::new(None),
            playback_targets,
            casting_host,
            mini_title,
            no_title: gtk::Box::new(gtk::Orientation::Horizontal, 0),
            mini: std::cell::Cell::new(false),
            narrow: std::cell::Cell::new(false),
            player: std::cell::Cell::new((false, false)),
        }
    }

    /// An invite link was opened: the app asks whether to join its room.
    pub fn offer_room(&self, invite: &str) {
        if let Some(offer) = self.room_offer.borrow().as_ref() {
            offer(invite);
        }
    }

    /// What the mini player shows in place of search.
    pub fn set_now_playing(&self, title: &str, artist: &str) {
        self.mini_title.set_title(title);
        self.mini_title.set_subtitle(artist);
    }

    /// A narrow window keeps navigation and search; the controller and output buttons move to the
    /// fullscreen player's bar. The mini player keeps only the window controls and what is playing.
    pub fn apply_window_size(&self, narrow: bool, mini: bool, playback_targets_host: &gtk::Box) {
        if narrow {
            self.header.add_css_class("narrow");
        } else {
            self.header.remove_css_class("narrow");
        }
        self.narrow.set(narrow);
        let targets_host = if narrow || mini {
            playback_targets_host
        } else {
            &self.navigation
        };
        if self.playback_targets.parent().as_ref() != Some(targets_host.upcast_ref()) {
            if let Some(parent) = self.playback_targets.parent().and_downcast::<gtk::Box>() {
                parent.remove(&self.playback_targets);
            }
            targets_host.append(&self.playback_targets);
        }
        self.mini.set(mini);
        self.sync_mode();
    }

    /// Puts the fullscreen player's own buttons at the start of the header.
    pub fn host_player_buttons(&self, buttons: &gtk::Box) {
        self.player_host.append(buttons);
    }

    /// While the fullscreen player is open the header holds the player's buttons in place of the
    /// library's; `title` names what is playing there when the player shows no cover.
    pub fn apply_player(&self, open: bool, title: bool) {
        if self.player.replace((open, title)) != (open, title) {
            self.sync_mode();
        }
    }

    /// The header shows the library's controls, the fullscreen player's, or the mini player's.
    fn sync_mode(&self) {
        let mini = self.mini.get();
        let (player, title) = self.player.get();
        let library = !player || mini;
        // A button hidden while it was pressed or under the pointer would fade out of that look
        // when shown again: the buttons take their look at once as the header changes.
        if self.sidebar.is_visible() != library {
            crate::player::fullscreen::arrive(&self.header, "settling");
        }
        self.sidebar.set_visible(library);
        self.back.set_visible(library);
        self.forward.set_visible(library && !self.narrow.get());
        self.source.set_visible(library);
        self.navigation.set_visible(!mini);
        self.actions.set_visible(!mini);
        let title_widget: &gtk::Widget = if mini || (player && title) {
            self.mini_title.upcast_ref()
        } else if player {
            self.no_title.upcast_ref()
        } else {
            self.search_host.upcast_ref()
        };
        if self.header.title_widget().as_ref() != Some(title_widget) {
            if title_widget != self.search_host.upcast_ref::<gtk::Widget>() {
                self.close_search_popup();
            }
            self.header.set_title_widget(Some(title_widget));
        }
    }

    pub fn bind(&self, shell: &Rc<Shell>) {
        self.search_shortcut
            .set_accelerator(if cfg!(target_os = "macos") {
                "<Meta>k"
            } else {
                "<Control>k"
            });
        self.command_center
            .replace(Some(super::command_center::CommandCenter::new(
                shell,
                &self.search_host,
                &self.search_field,
                &self.search_label,
            )));
        super::navigation::install_primary_menu(&self.menu, shell);
        crate::preferences::preferences::controller::bind_popover(&shell, &self.controller);
        let offer = crate::preferences::preferences::rooms::bind_popover(shell, &self.rooms);
        self.room_offer.replace(Some(Box::new(offer)));
        let weak = Rc::downgrade(shell);
        self.source.set_create_popup_func(move |button| {
            if let Some(shell) = weak.upgrade() {
                let (_, _, model) =
                    crate::preferences::preferences::source::selector::source_submenu(&shell);
                let popover = gtk::PopoverMenu::from_model(Some(&model));
                popover.connect_show(crate::widgets::interactions::align_topbar_popup);
                button.set_popover(Some(&popover));
                crate::widgets::interactions::show_native_menu_icons(&popover);
                crate::widgets::interactions::replace_native_menu_checkmarks(&popover);
            }
        });

        let weak = Rc::downgrade(shell);
        self.sidebar.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                if shell.left_sidebar_mode() == ResolvedLeftSidebarMode::Hidden {
                    let split = &shell.navigation_view.split_view;
                    split.set_show_sidebar(!split.shows_sidebar());
                } else {
                    gtk::prelude::ActionGroupExt::activate_action(
                        &shell.chrome.window,
                        "toggle-left-sidebar",
                        None,
                    );
                }
            }
        });
    }

    pub fn update_sidebar(&self, mode: ResolvedLeftSidebarMode) {
        let label = match mode {
            ResolvedLeftSidebarMode::Full => "Collapse sidebar",
            ResolvedLeftSidebarMode::Compact => "Expand sidebar",
            ResolvedLeftSidebarMode::Hidden => "Show sidebar",
        };
        let label = localization::tr(label);
        self.sidebar.set_tooltip_text(Some(&label));
        self.sidebar
            .update_property(&[gtk::accessible::Property::Label(&label)]);
    }
}
