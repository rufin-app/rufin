mod activity;
mod advanced;
pub mod backup;
mod bit_perfect;
use crate::shell::shell::Shell;
use crate::widgets::layout::{
    LARGE_POPUP_BASE_HEIGHT, large_popup_content_height, text_scaled_width,
};
use crate::widgets::popup::present_light_dismiss_dialog;
use adw::prelude::*;
use localization::{language_option_index, language_options, tr};
use rufin_core::settings::{SettingsSection, SidebarRouteItem};
use std::{cell::RefCell, rc::Rc};

pub mod connect;
pub mod controller;
mod customization;
pub mod dialogs;
mod general;
mod integrations;
mod keyboard;
mod library;
pub mod persistence;
mod privacy;
pub(crate) mod renderers;
mod reorder_row;
pub mod rooms;
mod search;
pub mod source;
mod storage;
mod themes;

use general::{equalizer_page, playback_page};

/// Typed scrobbling credentials, kept while the page is built again until they are saved.
type ScrobblingCredentialDrafts = Rc<RefCell<rufin_core::runtime::ScrobblingPreferences>>;
pub use library::locate_local_folder;

fn show_discord_flatpak_help(row: &adw::SwitchRow) {
    if !row.is_active() || std::env::var_os("FLATPAK_ID").is_none() {
        return;
    }
    let resource = "preferences/dialogs/discord_flatpak.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        dialog: adw::AlertDialog,
        user_command: gtk::Label,
        system_command: gtk::Label,
        copy_user: gtk::Button,
        copy_system: gtk::Button,
        copy_user_icon: gtk::Image,
        copy_system_icon: gtk::Image,
    });
    for (button, icon, command) in [
        (copy_user, copy_user_icon, user_command),
        (copy_system, copy_system_icon, system_command),
    ] {
        let copy = crate::widgets::clipboard::copy_action(button.upcast_ref(), &icon);
        button.connect_clicked(move |_| {
            copy(&command.text());
        });
    }
    present_light_dismiss_dialog(&dialog, row);
}

pub struct PreferencesState {
    pub source_choice: RefCell<Option<sources::SourceId>>,
    /// The integration whose page Integrations opens next, where another surface asked.
    pub integration: RefCell<Option<String>>,
    pub connect_dialog: gtk::glib::WeakRef<adw::Dialog>,
    pub secret_storage_row: gtk::glib::WeakRef<adw::ComboRow>,
    pub dialog: gtk::glib::WeakRef<adw::Dialog>,
    pub release_history: RefCell<rufin_core::runtime::ReleaseHistory>,
    pub release_history_view: RefCell<Option<dialogs::release_notes::ReleaseHistoryView>>,
    /// Held so the periodic release checks keep running.
    pub _release_checks: std::sync::Arc<rufin_core::release_update::PeriodicReleaseChecks>,
    pub preview_windows_updates: bool,
    pub release_updating: RefCell<Option<String>>,
}

impl PreferencesState {
    pub fn active_dialog(&self) -> Option<adw::Dialog> {
        self.dialog.upgrade()
    }

    pub fn set_active_dialog(&self, dialog: &adw::Dialog) {
        self.dialog.set(Some(dialog));
    }
}

pub fn present_preferences_dialog(shell: &Rc<Shell>) {
    present_preferences_dialog_with_page(shell, PreferencesPageKind::General, false, false);
}
pub fn present_library_preferences_dialog(shell: &Rc<Shell>) {
    present_preferences_dialog_with_page(shell, PreferencesPageKind::Library, false, false);
}
pub fn present_add_server_preferences_dialog(shell: &Rc<Shell>) {
    if shell.source.configured.borrow().sources.is_empty() {
        shell.present_onboarding();
    } else {
        present_preferences_dialog_with_page(shell, PreferencesPageKind::Library, true, false);
    }
}
pub fn present_downloads_preferences_dialog(shell: &Rc<Shell>) {
    present_preferences_dialog_with_page(shell, PreferencesPageKind::Downloads, false, true);
}
pub fn present_lx_sources_preferences_dialog(shell: &Rc<Shell>) {
    shell
        .preferences
        .integration
        .replace(Some("lx_sources".to_owned()));
    present_preferences_dialog_with_page(shell, PreferencesPageKind::Integrations, false, false);
}

impl Shell {
    pub fn set_external_metadata_enabled(self: &Rc<Self>, enabled: bool) {
        if self
            .settings
            .set_app_setting("metadata setting", enabled, |settings| {
                &mut settings.application.external_metadata_enabled
            })
            .is_some()
        {
            if enabled {
                self.retry_external_artwork("metadata setting");
            } else {
                self.update_media_controls();
            }
        }
    }

    pub fn close_preferences_dialog(&self) {
        if let Some(dialog) = self.preferences.active_dialog() {
            dialog.close();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PreferencesPageKind {
    General,
    Customization,
    Theme,
    Playback,
    Equalizer,
    Library,
    Downloads,
    Storage,
    Integrations,
    Controller,
    Connect,
    Backups,
    Privacy,
    Keyboard,
    Advanced,
}

impl PreferencesPageKind {
    const ALL: [Self; 15] = [
        Self::General,
        Self::Customization,
        Self::Theme,
        Self::Integrations,
        Self::Playback,
        Self::Equalizer,
        Self::Library,
        Self::Downloads,
        Self::Connect,
        Self::Controller,
        Self::Storage,
        Self::Backups,
        Self::Privacy,
        Self::Keyboard,
        Self::Advanced,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Customization => "customization",
            Self::Theme => "theme",
            Self::Playback => "playback",
            Self::Equalizer => "equalizer",
            Self::Library => "library",
            Self::Downloads => "downloads",
            Self::Storage => "storage",
            Self::Integrations => "integrations",
            Self::Controller => "controller",
            Self::Connect => "connect",
            Self::Backups => "backups",
            Self::Privacy => "privacy",
            Self::Keyboard => "keyboard",
            Self::Advanced => "advanced",
        }
    }

    fn title(self) -> String {
        match self {
            Self::General => tr("General"),
            Self::Customization => tr("Customization"),
            Self::Theme => tr("Theme"),
            Self::Playback => tr("Playback"),
            Self::Equalizer => tr("Equalizer"),
            Self::Library => tr("Library"),
            Self::Downloads => tr("Downloads"),
            Self::Storage => tr("Storage"),
            Self::Integrations => tr("Integrations"),
            Self::Controller => tr("Controller"),
            Self::Connect => tr("Connect"),
            Self::Backups => tr("Backups"),
            Self::Privacy => tr("Privacy & Security"),
            Self::Keyboard => tr("Controls"),
            Self::Advanced => tr("Advanced"),
        }
    }

    fn icon_name(self) -> &'static str {
        match self {
            Self::General => "rufin-preferences-system-symbolic",
            Self::Customization => "rufin-sliders-2-symbolic",
            Self::Theme => "rufin-preferences-desktop-appearance-symbolic",
            Self::Playback => "rufin-music-queue-symbolic",
            Self::Equalizer => "rufin-sliders-vertical-symbolic",
            Self::Library => "rufin-library-symbolic",
            Self::Downloads => "rufin-download-symbolic",
            Self::Storage => "rufin-drive-harddisk-symbolic",
            Self::Integrations => "rufin-application-x-addon-symbolic",
            Self::Controller => "rufin-phonelink-symbolic",
            Self::Connect => "rufin-network-hotspot-symbolic",
            Self::Backups => "rufin-drawer-symbolic",
            Self::Privacy => "rufin-system-lock-screen-symbolic",
            Self::Keyboard => "rufin-input-keyboard-symbolic",
            Self::Advanced => "rufin-preferences-other-symbolic",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

#[derive(Clone)]
struct PreferencesSearchItem {
    page: PreferencesPageKind,
    title: String,
    context: String,
    searchable_text: String,
    /// The row that opens where this setting is, when it is not a row of the page: Sidebar
    /// items for a sidebar page.
    target: Option<String>,
}

#[derive(Clone)]
pub struct PreferencesNavigationControls {
    back: gtk::Button,
    navigation: Rc<gtk::glib::WeakRef<adw::NavigationView>>,
    categories: gtk::glib::WeakRef<adw::NavigationSplitView>,
}

impl PreferencesNavigationControls {
    fn new(back: gtk::Button, categories: &adw::NavigationSplitView) -> Self {
        back.update_property(&[gtk::accessible::Property::Label(&tr("Back"))]);
        set_preferences_back_visible(&back, false);

        let controls = Self {
            back,
            navigation: Rc::new(gtk::glib::WeakRef::new()),
            categories: categories.downgrade(),
        };
        let navigation = Rc::clone(&controls.navigation);
        controls.back.connect_clicked(move |button| {
            if let Some(navigation) = navigation.upgrade() {
                navigation.pop();
            }
            set_preferences_back_visible(button, false);
        });
        controls
    }

    pub fn set_navigation(&self, navigation: &adw::NavigationView) {
        self.navigation.set(Some(navigation));
        let controls = self.clone();
        navigation.connect_map(move |navigation| {
            controls.navigation.set(Some(navigation));
            controls.set_nested_page_visible(navigation.navigation_stack().n_items() > 1);
        });
    }

    /// The split between the categories and the page: collapsed on narrow windows.
    pub fn categories_split(&self) -> Option<adw::NavigationSplitView> {
        self.categories.upgrade()
    }

    pub fn set_nested_page_visible(&self, visible: bool) {
        set_preferences_back_visible(&self.back, visible);
    }

    fn return_to_root(&self) {
        if let Some(navigation) = self.navigation.upgrade() {
            while navigation.pop() {}
        }
        set_preferences_back_visible(&self.back, false);
    }
}

fn set_preferences_back_visible(button: &gtk::Button, visible: bool) {
    button.set_visible(visible);
    button.update_state(&[gtk::accessible::State::Hidden(!visible)]);
}

/// The categories as icons only: a row's icon with the list's and the row's own padding.
const COMPACT_CATEGORIES_WIDTH: f64 = 52.0;

/// Shows the saved update check interval on `row` and saves each choice; `saved` hears its
/// hours.
fn bind_release_check_interval(
    shell: &Rc<Shell>,
    row: &adw::ComboRow,
    saved: impl Fn(u32) + 'static,
) {
    let intervals = [0, 1, 6, 12, 24];
    let current = shell
        .settings
        .current
        .borrow()
        .application
        .release_check_interval_hours;
    row.set_selected(
        intervals
            .iter()
            .position(|hours| *hours == current)
            .unwrap_or(2) as u32,
    );
    let weak = Rc::downgrade(shell);
    row.connect_selected_notify(move |row| {
        let Some(shell) = weak.upgrade() else {
            return;
        };
        let Some(&hours) = intervals.get(row.selected() as usize) else {
            return;
        };
        saved(hours);
        shell
            .settings
            .set_app_setting("release check interval", hours, |settings| {
                &mut settings.application.release_check_interval_hours
            });
    });
}

fn present_preferences_dialog_with_page(
    shell: &Rc<Shell>,
    initial_page: PreferencesPageKind,
    open_add_server: bool,
    focus_download_queue: bool,
) {
    if !open_add_server {
        shell.clear_retained_add_server_form();
    }
    let dialog = shell.preferences.active_dialog().unwrap_or_else(|| {
        let dialog = adw::Dialog::builder()
            .title(tr("Preferences"))
            .content_width(text_scaled_width(900))
            .content_height(large_popup_content_height(
                shell.chrome.window.height(),
                LARGE_POPUP_BASE_HEIGHT,
            ))
            .build();
        dialog.add_css_class("preferences");
        shell.preferences.set_active_dialog(&dialog);
        let close_shell = Rc::downgrade(shell);
        dialog.connect_closed(move |dialog| {
            dialog.set_child(None::<&gtk::Widget>);
            dialog.insert_action_group("preferences", None::<&gtk::gio::SimpleActionGroup>);
            if let Some(shell) = close_shell.upgrade() {
                shell.preferences.dialog.set(None::<&adw::Dialog>);
                shell.release_inactive_add_server_form();
            }
        });
        build_preferences_dialog(shell, &dialog, initial_page);
        dialog
    });

    present_light_dismiss_dialog(&dialog, &shell.chrome.window);
    let _ = dialog.activate_action(
        "preferences.show",
        Some(&(initial_page.name(), open_add_server, focus_download_queue).to_variant()),
    );
}

/// A setting as another surface lists it: its name, where it is in Preferences, its page's icon
/// and what opens Preferences on it.
pub(crate) struct SettingEntry {
    pub title: String,
    pub context: String,
    pub icon: &'static str,
    searchable_text: String,
    pub open: Rc<dyn Fn()>,
}

impl SettingEntry {
    pub fn matches(&self, query: &str) -> bool {
        preferences_search_matches(&self.searchable_text, query)
    }
}

/// Every setting Preferences can find, for a search outside it.
pub(crate) fn setting_entries(shell: &Rc<Shell>) -> Vec<SettingEntry> {
    search::items(shell)
        .into_iter()
        .map(|item| {
            let weak = Rc::downgrade(shell);
            SettingEntry {
                title: item.title.clone(),
                context: item.context.clone(),
                icon: item.page.icon_name(),
                searchable_text: item.searchable_text.clone(),
                open: Rc::new(move || {
                    if let Some(shell) = weak.upgrade() {
                        present_preferences_on(&shell, &item);
                    }
                }),
            }
        })
        .collect()
}

/// Opens Preferences on the page of `item` and puts the keyboard on it.
fn present_preferences_on(shell: &Rc<Shell>, item: &PreferencesSearchItem) {
    fn page_stack(widget: &gtk::Widget) -> Option<adw::ViewStack> {
        if let Some(stack) = widget.downcast_ref::<adw::ViewStack>() {
            return Some(stack.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(stack) = page_stack(&widget) {
                return Some(stack);
            }
            child = widget.next_sibling();
        }
        None
    }
    present_preferences_dialog_with_page(shell, item.page, false, false);
    let Some(dialog) = shell.preferences.active_dialog() else {
        return;
    };
    let item = item.clone();
    gtk::glib::idle_add_local_once(move || {
        let page = dialog
            .child()
            .and_then(|content| page_stack(&content))
            .and_then(|stack| stack.visible_child());
        if let Some(page) = page {
            focus_preferences_search_item(&page, &item);
        }
    });
}

/// Opens `url` in the browser when `row` is activated: a row that links out of Rufin.
fn open_link(row: &adw::ActionRow, shell: &Rc<Shell>, url: &'static str) {
    let shell = Rc::downgrade(shell);
    row.connect_activated(move |_| {
        let Some(shell) = shell.upgrade() else {
            return;
        };
        gtk::UriLauncher::new(url).launch(
            Some(&shell.chrome.window),
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    });
}

/// Opens Preferences on the bit-perfect settings, as searching for them does.
pub fn present_bit_perfect_settings(shell: &Rc<Shell>) {
    let page = PreferencesPageKind::Playback;
    present_preferences_on(
        shell,
        &PreferencesSearchItem {
            page,
            title: localization::tr(bit_perfect::BIT_PERFECT_TITLE),
            context: page.title(),
            searchable_text: String::new(),
            target: None,
        },
    );
}

fn build_preferences_dialog(
    shell: &Rc<Shell>,
    dialog: &adw::Dialog,
    initial_page: PreferencesPageKind,
) {
    let credential_drafts = Rc::new(RefCell::new(shell.products.scrobbling.preferences()));
    let resource = "preferences/dialog.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        responsive: adw::BreakpointBin,
        split_view: adw::NavigationSplitView,
        categories: gtk::ListBox,
        content_page: adw::NavigationPage,
        page_header: adw::HeaderBar,
        page_title: gtk::Label,
        category_back: gtk::Button,
        stack: adw::ViewStack,
        back: gtk::Button,
        search_button: gtk::ToggleButton,
        search_entry: gtk::SearchEntry,
        header_content: gtk::Stack,
        search_results_group: adw::PreferencesGroup,
        content_stack: gtk::Stack,
    });
    crate::widgets::controls::configure_search_entry(&search_entry);
    crate::widgets::controls::configure_dialog_header(&page_header);
    let navigation_controls = PreferencesNavigationControls::new(back.clone(), &split_view);
    let update_header: Rc<dyn Fn()> = {
        let split = split_view.downgrade();
        let nested_back = back.downgrade();
        let category_back = category_back.downgrade();
        let title = page_title.downgrade();
        let content = content_page.downgrade();
        let nested = Rc::clone(&navigation_controls.navigation);
        Rc::new(move || {
            let (Some(split), Some(nested_back), Some(category_back), Some(title), Some(content)) = (
                split.upgrade(),
                nested_back.upgrade(),
                category_back.upgrade(),
                title.upgrade(),
                content.upgrade(),
            ) else {
                return;
            };
            category_back.set_visible(
                split.is_collapsed() && split.shows_content() && !nested_back.is_visible(),
            );
            let page_title = if split.is_collapsed() && !split.shows_content() {
                split.sidebar().unwrap().title()
            } else if nested_back.is_visible()
                && let Some(page) = nested.upgrade().and_then(|pages| pages.visible_page())
            {
                page.title()
            } else {
                content.title()
            };
            title.set_label(&page_title);
        })
    };
    let update = update_header.clone();
    split_view.connect_collapsed_notify(move |_| update());
    let update = update_header.clone();
    split_view.connect_show_content_notify(move |_| update());
    let update = update_header.clone();
    content_page.connect_title_notify(move |_| update());
    back.connect_visible_notify(move |_| update_header());
    let category_split = split_view.downgrade();
    let category_search = search_button.downgrade();
    category_back.connect_clicked(move |_| {
        if let Some(split) = category_split.upgrade() {
            split.set_show_content(false);
        }
        if let Some(search) = category_search.upgrade() {
            search.set_active(false);
        }
    });
    dialog
        .bind_property("can-close", &category_back, "sensitive")
        .sync_create()
        .build();
    search_button.update_property(&[gtk::accessible::Property::Label(&tr("Search"))]);
    dialog
        .bind_property("can-close", &categories, "sensitive")
        .sync_create()
        .build();
    dialog
        .bind_property("can-close", &search_button, "sensitive")
        .sync_create()
        .build();
    dialog
        .bind_property("can-close", &content_page, "can-pop")
        .sync_create()
        .build();
    // Shrinking the dialog first narrows the categories to their icons, then folds them away. The
    // last breakpoint that matches is the one applied.
    let compact = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 760sp").expect("preferences breakpoint"),
    );
    compact.add_setter(
        &split_view,
        "sidebar-width-unit",
        Some(&adw::LengthUnit::Px.to_value()),
    );
    for width in ["min-sidebar-width", "max-sidebar-width"] {
        compact.add_setter(
            &split_view,
            width,
            Some(&COMPACT_CATEGORIES_WIDTH.to_value()),
        );
    }
    for kind in PreferencesPageKind::ALL {
        let resource = "preferences/category_row.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            row: gtk::ListBoxRow,
            row_icon: gtk::Image,
            row_label: gtk::Label,
        });
        let title = kind.title();
        row_icon.set_icon_name(Some(kind.icon_name()));
        row_label.set_label(&title);
        row.update_property(&[gtk::accessible::Property::Label(&title)]);
        compact.add_setter(&row_label, "visible", Some(&false.to_value()));
        compact.add_setter(&row, "tooltip-text", Some(&title.to_value()));
        categories.append(&row);
    }
    responsive.add_breakpoint(compact);
    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 620sp").expect("preferences breakpoint"),
    );
    breakpoint.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    responsive.add_breakpoint(breakpoint);
    dialog.set_child(Some(&responsive));

    let page_slots = Rc::new(
        PreferencesPageKind::ALL
            .into_iter()
            .map(|kind| {
                let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
                slot.set_hexpand(true);
                slot.set_vexpand(true);
                if matches!(
                    kind,
                    PreferencesPageKind::Library
                        | PreferencesPageKind::Downloads
                        | PreferencesPageKind::Storage
                ) {
                    let changes = RefCell::new(shell.products.source.configuration_changes());
                    let weak = Rc::downgrade(shell);
                    let dialog = dialog.downgrade();
                    let controls = navigation_controls.clone();
                    let drafts = credential_drafts.clone();
                    slot.connect_map(move |slot| {
                        let changed = changes.borrow().has_changed().unwrap_or(false);
                        if !changed {
                            return;
                        }
                        changes.borrow_mut().borrow_and_update();
                        let (Some(shell), Some(dialog)) = (weak.upgrade(), dialog.upgrade()) else {
                            return;
                        };
                        controls.return_to_root();
                        while let Some(child) = slot.first_child() {
                            slot.remove(&child);
                        }
                        slot.append(&build_preferences_page(
                            &shell, &dialog, &controls, &drafts, kind,
                        ));
                    });
                }
                let title = kind.title();
                stack.add_titled_with_icon(&slot, Some(kind.name()), &title, kind.icon_name());
                (kind, slot)
            })
            .collect::<Vec<_>>(),
    );
    mount_preferences_page(
        shell,
        dialog,
        &page_slots,
        &navigation_controls,
        &credential_drafts,
        initial_page,
    );
    stack.set_visible_child_name(initial_page.name());
    content_page.set_title(&initial_page.title());
    categories.select_row(
        categories
            .row_at_index(
                PreferencesPageKind::ALL
                    .iter()
                    .position(|kind| *kind == initial_page)
                    .unwrap() as i32,
            )
            .as_ref(),
    );
    split_view.set_show_content(true);
    let category_stack = stack.downgrade();
    let category_split = split_view.downgrade();
    let category_search = search_button.downgrade();
    categories.connect_row_activated(move |_, row| {
        let Some(kind) = PreferencesPageKind::ALL.get(row.index() as usize) else {
            return;
        };
        if let Some(stack) = category_stack.upgrade() {
            stack.set_visible_child_name(kind.name());
        }
        if let Some(search) = category_search.upgrade() {
            search.set_active(false);
        }
        if let Some(split) = category_split.upgrade() {
            split.set_show_content(true);
        }
    });
    let selected_categories = categories.downgrade();
    let selected_content = content_page.downgrade();
    let selected_split = split_view.downgrade();
    let page_shell = Rc::clone(shell);
    let page_dialog = dialog.downgrade();
    let page_slots_for_switch = Rc::clone(&page_slots);
    let navigation_controls_for_switch = navigation_controls.clone();
    let credential_drafts_for_switch = credential_drafts.clone();
    stack.connect_visible_child_name_notify(move |stack| {
        let Some(page_dialog) = page_dialog.upgrade() else {
            return;
        };
        let Some(name) = stack.visible_child_name() else {
            return;
        };
        let Some(kind) = PreferencesPageKind::from_name(name.as_str()) else {
            return;
        };
        if let Some(content) = selected_content.upgrade() {
            content.set_title(&kind.title());
        }
        if let Some(categories) = selected_categories.upgrade() {
            categories.select_row(
                categories
                    .row_at_index(
                        PreferencesPageKind::ALL
                            .iter()
                            .position(|page| *page == kind)
                            .unwrap() as i32,
                    )
                    .as_ref(),
            );
        }
        if let Some(split) = selected_split.upgrade() {
            split.set_show_content(true);
        }
        mount_preferences_page(
            &page_shell,
            &page_dialog,
            &page_slots_for_switch,
            &navigation_controls_for_switch,
            &credential_drafts_for_switch,
            kind,
        );
    });

    let actions = gtk::gio::SimpleActionGroup::new();
    let show =
        gtk::gio::SimpleAction::new("show", Some(gtk::glib::VariantTy::new("(sbb)").unwrap()));
    let show_stack = stack.downgrade();
    let show_search = search_button.downgrade();
    let show_dialog = dialog.downgrade();
    let show_shell = Rc::downgrade(shell);
    let show_navigation = navigation_controls.clone();
    show.connect_activate(move |_, value| {
        let Some((name, add_server, downloads)) =
            value.and_then(|value| value.get::<(String, bool, bool)>())
        else {
            return;
        };
        let (Some(stack), Some(dialog), Some(shell)) = (
            show_stack.upgrade(),
            show_dialog.upgrade(),
            show_shell.upgrade(),
        ) else {
            return;
        };
        if let Some(search) = show_search.upgrade() {
            search.set_active(false);
        }
        show_navigation.return_to_root();
        stack.set_visible_child_name(&name);
        if add_server {
            if let Some(navigation) = show_navigation.navigation.upgrade() {
                navigation.push(&shell.add_server_navigation_page(&dialog));
                show_navigation.set_nested_page_visible(true);
            }
        } else if downloads {
            if let Some(slot) = stack.visible_child() {
                let slot = slot.downgrade();
                gtk::glib::idle_add_local_once(move || {
                    if let Some(slot) = slot.upgrade() {
                        focus_named_widget(&slot, "download-queue");
                    }
                });
            }
        }
    });
    actions.add_action(&show);
    // "Search this page": what the search button does.
    let search_action = gtk::gio::SimpleAction::new("search", None);
    let search_toggle = search_button.downgrade();
    let search_field = search_entry.downgrade();
    let search_split = split_view.downgrade();
    search_action.connect_activate(move |_, _| {
        let (Some(button), Some(entry), Some(split)) = (
            search_toggle.upgrade(),
            search_field.upgrade(),
            search_split.upgrade(),
        ) else {
            return;
        };
        if !button.is_sensitive() {
            return;
        }
        split.set_show_content(true);
        if button.is_active() {
            entry.grab_focus();
        } else {
            button.set_active(true);
        }
    });
    actions.add_action(&search_action);
    dialog.insert_action_group("preferences", Some(&actions));
    // The dialog is a window of its own, out of reach of the main window's keys. Bubbling, so a
    // Controls row listening for a key gets it first.
    let keys = gtk::EventControllerKey::new();
    let key_shell = Rc::downgrade(shell);
    keys.connect_key_pressed(move |keys, key, _, state| {
        let Some(shell) = key_shell.upgrade() else {
            return gtk::glib::Propagation::Proceed;
        };
        if !matches!(
            crate::shell::shell::shortcuts::pressed_action(&shell, key, state),
            Some((
                rufin_core::settings::shortcuts::ShortcutAction::FocusSearch,
                _
            ))
        ) || keys
            .widget()
            .is_none_or(|dialog| dialog.activate_action("preferences.search", None).is_err())
        {
            return gtk::glib::Propagation::Proceed;
        }
        gtk::glib::Propagation::Stop
    });
    dialog.add_controller(keys);

    let search_items = Rc::new(RefCell::new(Vec::<PreferencesSearchItem>::new()));
    let rendered_search_rows = Rc::new(RefCell::new(Vec::<gtk::Widget>::new()));
    let search_shell = Rc::clone(shell);
    let search_items_for_button = Rc::clone(&search_items);
    let search_entry_for_button = search_entry.downgrade();
    let header_for_search = header_content.downgrade();
    let content_for_search = content_stack.downgrade();
    search_button.connect_toggled(move |button| {
        let Some(search_entry) = search_entry_for_button.upgrade() else {
            return;
        };
        let enabled = button.is_active();
        if let Some(header) = header_for_search.upgrade() {
            header.set_visible_child_name(if enabled { "search" } else { "title" });
        }
        if !enabled {
            search_entry.set_text("");
            if let Some(content) = content_for_search.upgrade() {
                content.set_visible_child_name("pages");
            }
            return;
        }
        if search_items_for_button.borrow().is_empty() {
            *search_items_for_button.borrow_mut() = search::items(&search_shell);
        }
        search_entry.grab_focus();
    });

    let stop_search = search_button.downgrade();
    search_entry.connect_stop_search(move |_| {
        if let Some(button) = stop_search.upgrade() {
            button.set_active(false);
        }
    });

    let search_items_for_entry = Rc::clone(&search_items);
    let rendered_rows_for_entry = Rc::clone(&rendered_search_rows);
    let results_group_for_entry = search_results_group.clone();
    let page_stack_for_entry = stack.downgrade();
    let content_stack_for_entry = content_stack.downgrade();
    let search_button_for_entry = search_button.downgrade();
    let navigation_for_entry = navigation_controls.clone();
    search_entry.connect_search_changed(move |entry| {
        let Some(content_stack) = content_stack_for_entry.upgrade() else {
            return;
        };
        for row in rendered_rows_for_entry.borrow_mut().drain(..) {
            results_group_for_entry.remove(&row);
        }
        let query = entry.text();
        if query.trim().is_empty() {
            content_stack.set_visible_child_name("pages");
            return;
        }
        content_stack.set_visible_child_name("search");
        let mut matched = false;
        for item in search_items_for_entry
            .borrow()
            .iter()
            .filter(|item| preferences_search_matches(&item.searchable_text, query.as_str()))
        {
            matched = true;
            let row = adw::ActionRow::builder()
                .title(&item.title)
                .subtitle(&item.context)
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(item.page.icon_name()));
            row.add_suffix(&gtk::Image::from_icon_name("rufin-go-next-symbolic"));
            let page = item.page;
            let item = item.clone();
            let target_slot = page_slots
                .iter()
                .find(|(kind, _)| *kind == page)
                .map(|(_, slot)| slot.downgrade());
            let page_stack = page_stack_for_entry.clone();
            let search_button = search_button_for_entry.clone();
            let navigation = navigation_for_entry.clone();
            row.connect_activated(move |_| {
                let Some(page_stack) = page_stack.upgrade() else {
                    return;
                };
                let Some(search_button) = search_button.upgrade() else {
                    return;
                };
                navigation.return_to_root();
                page_stack.set_visible_child_name(page.name());
                search_button.set_active(false);
                let item = item.clone();
                let target_slot = target_slot.clone();
                gtk::glib::idle_add_local_once(move || {
                    if let Some(slot) = target_slot.and_then(|slot| slot.upgrade()) {
                        focus_preferences_search_item(slot.upcast_ref(), &item);
                    }
                });
            });
            results_group_for_entry.add(&row);
            rendered_rows_for_entry
                .borrow_mut()
                .push(row.upcast::<gtk::Widget>());
        }
        if !matched {
            let row = adw::ActionRow::builder()
                .title(tr(r"No results ¯\_(°╭╮°)_/¯"))
                .build();
            results_group_for_entry.add(&row);
            rendered_rows_for_entry
                .borrow_mut()
                .push(row.upcast::<gtk::Widget>());
        }
    });
}

fn focus_preferences_search_item(root: &gtk::Widget, item: &PreferencesSearchItem) {
    if let Some(target) = preferences_search_target(root, item, "", "") {
        target.grab_focus();
        // A tab opened on the way is laid out in the next frame; the row comes into view then.
        let frames = std::cell::Cell::new(0);
        target.add_tick_callback(move |target, _| {
            frames.set(frames.get() + 1);
            if frames.get() < 2 {
                return gtk::glib::ControlFlow::Continue;
            }
            let viewport = target
                .ancestor(gtk::Viewport::static_type())
                .and_downcast::<gtk::Viewport>();
            if let Some(viewport) = viewport {
                viewport.scroll_to(target, None);
            }
            gtk::glib::ControlFlow::Break
        });
    }
}

/// The control a search result names below `widget`: its row, or the entry of a preview such as
/// the item menu's. The expanders and tabs on the way to it open.
fn preferences_search_target(
    widget: &gtk::Widget,
    item: &PreferencesSearchItem,
    group_title: &str,
    page_title: &str,
) -> Option<gtk::Widget> {
    let titled = |title: String, inherited: &str| {
        if title.is_empty() {
            inherited.to_owned()
        } else {
            title
        }
    };
    let group_title = if let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>() {
        titled(group.title().to_string(), group_title)
    } else if let Some(row) = widget.downcast_ref::<adw::ExpanderRow>() {
        titled(row.title().to_string(), group_title)
    } else {
        group_title.to_owned()
    };
    let page_title = match widget.downcast_ref::<adw::PreferencesPage>() {
        Some(page) => titled(page.title().to_string(), page_title),
        None => page_title.to_owned(),
    };
    let in_context = || {
        item.context == item.page.title()
            || [&group_title, &page_title]
                .into_iter()
                .any(|title| format!("{} · {title}", item.page.title()) == item.context)
    };
    if let Some(row) = widget.downcast_ref::<adw::PreferencesRow>() {
        let title = row.title();
        let found = match &item.target {
            Some(target) => title == target.as_str(),
            None => title == item.title.as_str() && in_context(),
        };
        if found {
            return Some(widget.clone());
        }
    }
    // A group whose rows are made as it shows is found by its own title.
    if item.target.is_none()
        && let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>()
        && group.is_visible()
        && group.title() == item.title.as_str()
        && item.context == item.page.title()
    {
        return Some(widget.clone());
    }
    if item.target.is_none()
        && let Some(label) = widget.downcast_ref::<gtk::Label>()
        && label.label() == item.title.as_str()
        && in_context()
        && let Some(entry) = label.ancestor(gtk::Button::static_type())
    {
        return Some(entry);
    }

    let mut child = widget.first_child();
    while let Some(current) = child {
        child = current.next_sibling();
        if let Some(target) = preferences_search_target(&current, item, &group_title, &page_title) {
            if let Some(expander) = widget.downcast_ref::<adw::ExpanderRow>() {
                expander.set_expanded(true);
            } else if let Some(stack) = widget.downcast_ref::<gtk::Stack>() {
                stack.set_visible_child(&current);
            } else if let Some(stack) = widget.downcast_ref::<adw::ViewStack>() {
                stack.set_visible_child(&current);
            }
            return Some(target);
        }
    }
    None
}

fn preferences_search_matches(searchable_text: &str, query: &str) -> bool {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .all(|term| searchable_text.contains(&term))
}

#[cfg(test)]
mod search_tests {
    use super::preferences_search_matches;

    #[test]
    fn preference_search_matches_terms_across_row_context() {
        let searchable = "show tray icon app window general";

        assert!(preferences_search_matches(searchable, "tray general"));
        assert!(preferences_search_matches(searchable, "GENERAL ICON"));
        assert!(!preferences_search_matches(searchable, "tray playback"));
    }
}

fn mount_preferences_page(
    shell: &Rc<Shell>,
    dialog: &adw::Dialog,
    page_slots: &[(PreferencesPageKind, gtk::Box)],
    navigation_controls: &PreferencesNavigationControls,
    credential_drafts: &ScrobblingCredentialDrafts,
    kind: PreferencesPageKind,
) {
    navigation_controls.return_to_root();
    let Some((_, slot)) = page_slots.iter().find(|(slot_kind, _)| *slot_kind == kind) else {
        return;
    };
    if slot.first_child().is_some() {
        return;
    }
    slot.append(&build_preferences_page(
        shell,
        dialog,
        navigation_controls,
        credential_drafts,
        kind,
    ));
}

fn build_preferences_page(
    shell: &Rc<Shell>,
    dialog: &adw::Dialog,
    navigation_controls: &PreferencesNavigationControls,
    credential_drafts: &ScrobblingCredentialDrafts,
    kind: PreferencesPageKind,
) -> gtk::Widget {
    match kind {
        PreferencesPageKind::General => general_page(shell),
        PreferencesPageKind::Customization => customization::page(shell),
        PreferencesPageKind::Theme => themes::page(shell, false).upcast(),
        PreferencesPageKind::Backups => backup::page(shell).upcast(),
        PreferencesPageKind::Privacy => privacy::page(shell).upcast(),
        PreferencesPageKind::Keyboard => keyboard::page(shell),
        PreferencesPageKind::Advanced => advanced::page(shell, dialog, navigation_controls),
        PreferencesPageKind::Equalizer => equalizer_page(shell).upcast(),
        PreferencesPageKind::Downloads => library::downloads_page(shell, dialog).upcast(),
        PreferencesPageKind::Storage => storage::page(shell, navigation_controls),
        PreferencesPageKind::Controller => controller::page(shell).upcast(),
        PreferencesPageKind::Connect => connect::page(shell, dialog, false),
        PreferencesPageKind::Integrations => {
            integrations::page(shell, credential_drafts, navigation_controls)
        }
        PreferencesPageKind::Playback => playback_page(shell).upcast(),
        PreferencesPageKind::Library => library::library_page(shell, dialog, navigation_controls),
    }
}
/// Content size gives every page one size at once; a page sized on its own afterwards shows Custom.
fn page_size_controls(shell: &Rc<Shell>, row: &adw::ComboRow) {
    use rufin_core::settings::layout::DisplaySize;
    let syncing = Rc::new(std::cell::Cell::new(false));
    let (shown_row, shown_syncing) = (row.downgrade(), Rc::clone(&syncing));
    shell.settings.refresh_while_mapped(row, move |settings| {
        let Some(row) = shown_row.upgrade() else {
            return;
        };
        let size = settings.page_size();
        shown_syncing.set(true);
        row.set_selected(size.map_or(
            gtk::INVALID_LIST_POSITION,
            crate::widgets::display::size_index,
        ));
        shown_syncing.set(false);
        row.set_subtitle(&if size.is_some() {
            tr("Covers, rows and text on every page")
        } else {
            tr("Custom")
        });
    });
    let shell = Rc::clone(shell);
    row.connect_selected_notify(move |row| {
        if syncing.get() {
            return;
        }
        let Some(size) = DisplaySize::ALL.get(row.selected() as usize).copied() else {
            return;
        };
        match shell.settings.persistence.set_page_size(size) {
            Ok(true) => {
                shell.settings.sync();
                shell.refresh_page_displays();
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "failed to save page size"),
        }
    });
}

fn general_page(shell: &Rc<Shell>) -> gtk::Widget {
    let resource = "preferences/general.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        page: adw::PreferencesPage,
        prefer_distinct_track_covers_row: adw::SwitchRow,
        fit_covers_row: adw::SwitchRow,
        language_row: adw::ComboRow,
        reduce_motion: adw::SwitchRow,
        page_size: adw::ComboRow,
        starting_page_row: adw::ComboRow,
        window_group: adw::PreferencesGroup,
        tray_row: adw::SwitchRow,
        tray_icon_row: adw::ComboRow,
        keep_running_row: adw::SwitchRow,
        start_minimized_row: adw::SwitchRow,
        automatic_updates_row: adw::SwitchRow,
        release_check_interval_row: adw::ComboRow,
        behavior_group: adw::PreferencesGroup,
        behavior_reset: gtk::Button,
        control_notifications_row: adw::SwitchRow,
        notifications_row: adw::SwitchRow,
        release_notifications_row: adw::SwitchRow,
    });
    let settings = shell.settings.current.borrow().clone();
    let source = shell.products.source.clone();
    shell.settings.bind_switch(
        &prefer_distinct_track_covers_row,
        "track cover setting",
        |settings| &mut settings.application.prefer_distinct_track_covers,
        move |_| {
            if let Some(selected) = source.selected_library() {
                let source = source.clone();
                gtk::glib::spawn_future_local(async move {
                    let _ = source.refresh_source(selected.source_id, false).await;
                });
            }
        },
    );
    let motion_shell = Rc::clone(shell);
    shell.settings.bind_switch(
        &reduce_motion,
        "reduced motion",
        |settings| &mut settings.application.reduce_motion,
        move |settings| motion_shell.appearance.apply(settings),
    );
    page_size_controls(shell, &page_size);
    let fit_covers_shell = Rc::clone(shell);
    shell.settings.bind_switch(
        &fit_covers_row,
        "whole cover setting",
        |settings| &mut settings.application.fit_covers,
        move |settings| fit_covers_shell.appearance.apply(settings),
    );
    // The switches show the reset values; what their toggles would also do runs here.
    let reset_shell = Rc::downgrade(shell);
    shell.settings.bind_section_reset(
        &behavior_group,
        &behavior_reset,
        SettingsSection::Behavior,
        move || {
            let Some(shell) = reset_shell.upgrade() else {
                return;
            };
            shell
                .appearance
                .apply(&shell.settings.current.borrow().clone());
            let source = shell.products.source.clone();
            if let Some(selected) = source.selected_library() {
                gtk::glib::spawn_future_local(async move {
                    let _ = source.refresh_source(selected.source_id, false).await;
                });
            }
        },
    );

    let starting_pages = SidebarRouteItem::all();
    let starting_page_titles = starting_pages
        .iter()
        .map(|item| tr(rufin_core::route::sidebar_route_descriptor(*item).title))
        .collect::<Vec<_>>();
    starting_page_row.set_model(Some(&gtk::StringList::new(
        &starting_page_titles
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )));
    starting_page_row.set_selected(
        starting_pages
            .iter()
            .position(|item| *item == settings.application.starting_page)
            .unwrap() as u32,
    );
    let starting_page_shell = Rc::downgrade(shell);
    starting_page_row.connect_selected_notify(move |row| {
        let Some(shell) = starting_page_shell.upgrade() else {
            return;
        };
        let Some(&page) = starting_pages.get(row.selected() as usize) else {
            return;
        };
        shell
            .settings
            .set_app_setting("starting page", page, |settings| {
                &mut settings.application.starting_page
            });
    });
    let language_options = Rc::new(language_options());
    let language_titles = language_options
        .iter()
        .map(|option| option.title.as_str())
        .collect::<Vec<_>>();
    let language_model = gtk::StringList::new(&language_titles);
    language_row.set_model(Some(&language_model));
    language_row.set_selected(language_option_index(
        language_options.as_ref(),
        &settings.appearance.language,
    ));
    let language_shell = Rc::clone(shell);
    language_row.connect_selected_notify(move |row| {
        let Some(option) = language_options.get(row.selected() as usize) else {
            return;
        };
        language_shell.settings.set_app_setting(
            "language setting",
            option.id.clone(),
            |settings| &mut settings.appearance.language,
        );
    });

    {
        tray_row.set_active(settings.tray_enabled);
        tray_row.set_sensitive(!settings.keep_running_after_close);
        keep_running_row.set_active(settings.keep_running_after_close);
        start_minimized_row.set_active(settings.tray_enabled && settings.start_minimized);
        // The menu bar draws its items in its own color.
        #[cfg(target_os = "macos")]
        window_group.remove(&tray_icon_row);
        start_minimized_row.set_visible(settings.tray_enabled);
        #[cfg(not(target_os = "macos"))]
        tray_icon_row.set_visible(settings.tray_enabled);
        #[cfg(not(target_os = "macos"))]
        tray_icon_row.set_selected(u32::from(settings.symbolic_tray_icon));
        #[cfg(not(target_os = "macos"))]
        let tray_icon_shell = Rc::clone(shell);
        #[cfg(not(target_os = "macos"))]
        tray_icon_row.connect_selected_notify(move |row| {
            tray_icon_shell.set_symbolic_tray_icon(row.selected() == 1);
        });
        let tray_shell = Rc::clone(shell);
        let start_minimized_row_for_tray = start_minimized_row.clone();
        #[cfg(not(target_os = "macos"))]
        let tray_icon_row_for_tray = tray_icon_row.clone();
        tray_row.connect_active_notify(move |row| {
            let enabled = row.is_active();
            start_minimized_row_for_tray.set_visible(enabled);
            #[cfg(not(target_os = "macos"))]
            tray_icon_row_for_tray.set_visible(enabled);
            if !enabled {
                start_minimized_row_for_tray.set_active(false);
            }
            tray_shell.set_tray_enabled(enabled);
        });
        let keep_running_shell = Rc::clone(shell);
        let tray_row_for_keep_running = tray_row.clone();
        keep_running_row.connect_active_notify(move |row| {
            let enabled = row.is_active();
            keep_running_shell.set_keep_running_after_close(enabled);
            if enabled {
                tray_row_for_keep_running.set_active(true);
            }
            tray_row_for_keep_running.set_sensitive(!enabled);
        });
        let start_minimized_shell = Rc::clone(shell);
        start_minimized_row.connect_active_notify(move |row| {
            start_minimized_shell.set_start_minimized_enabled(row.is_active());
        });
        if shell
            .preferences
            .release_history
            .borrow()
            .automatic_updates_supported
            || shell.preferences.preview_windows_updates
        {
            shell.settings.bind_switch(
                &automatic_updates_row,
                "automatic update setting",
                |settings| &mut settings.automatic_updates_enabled,
                |_| {},
            );
        } else {
            window_group.remove(&automatic_updates_row);
        }
    }

    // Automatic updates install what a startup check finds; "Off" makes no such check.
    automatic_updates_row.set_sensitive(settings.application.release_check_interval_hours != 0);
    bind_release_check_interval(shell, &release_check_interval_row, move |hours| {
        automatic_updates_row.set_sensitive(hours != 0);
    });

    shell.settings.bind_switch(
        &control_notifications_row,
        "control notification setting",
        |settings| &mut settings.application.control_notifications_enabled,
        |_| {},
    );
    let notifications_shell = Rc::clone(shell);
    shell.settings.bind_switch(
        &notifications_row,
        "notification setting",
        |settings| &mut settings.application.notifications_enabled,
        move |settings| {
            if !settings.application.notifications_enabled {
                notifications_shell.withdraw_now_playing_notification();
            }
        },
    );
    shell.settings.bind_switch(
        &release_notifications_row,
        "release notification setting",
        |settings| &mut settings.application.release_notifications_enabled,
        |_| {},
    );
    page.upcast()
}
fn open_folder(shell: &Rc<Shell>, folder: gtk::gio::File) {
    let shell = Rc::clone(shell);
    gtk::glib::spawn_future_local(async move {
        let result = async {
            if let Err(error) = folder
                .make_directory_future(gtk::glib::Priority::DEFAULT)
                .await
            {
                if !error.matches(gtk::gio::IOErrorEnum::Exists) {
                    return Err(error);
                }
            }
            gtk::FileLauncher::new(Some(&folder))
                .launch_future(Some(&shell.chrome.window))
                .await
        }
        .await;
        if let Err(error) = result {
            if !error.matches(gtk::DialogError::Dismissed)
                && !error.matches(gtk::DialogError::Cancelled)
            {
                shell
                    .control_feedback
                    .show_feedback_toast(localization::tr_with(
                        "Could not open folder: {error}",
                        &[("error", &error.to_string())],
                    ));
            }
        }
    });
}

fn focus_named_widget(widget: &gtk::Widget, name: &str) -> bool {
    if widget.widget_name() == name {
        return widget.grab_focus();
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        child = current.next_sibling();
        if focus_named_widget(&current, name) {
            return true;
        }
    }
    false
}
