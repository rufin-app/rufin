use crate::player::outputs::warm_audio_output_cache;
use crate::player::right_panel::build_right_panel;
use crate::player::right_panel::{apply_sidebar_media_visibility, connect_sidebar_controls};
use crate::player::{
    PlayerDesktopWidgets, bottom::build_bottom_player, fullscreen::build_fullscreen_player,
    visualizer::build_visualizer,
};
use crate::player::{
    fullscreen::connect_fullscreen_player_controls, queue::connect_queue_panel_controls,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use app_identity::DISPLAY_NAME;
use tracing::info;

use crate::player::bottom::connect_player_controls;
use crate::player::lyrics::state::LyricsState;
use crate::player::state::PlaybackState;
use crate::preferences::preferences::PreferencesState;
use crate::preferences::preferences::dialogs::release_notes::check_for_release_update;
use crate::preferences::preferences::source::SourceState;
use crate::shell::player::desktop::DesktopState;
use crate::shell::player::desktop::lifecycle::install_application_quit;
use crate::shell::player::{install_desktop_lifecycle, present_initial_window};
use crate::widgets::settings::SettingsState;
use rufin_core::runtime::RuntimeInputs;

use super::Shell;
use super::actions::connect_shell_actions;
use crate::widgets::feedback::ControlFeedbackState;

use super::chrome::{WindowChrome, build_content_chrome};
use super::events::install_product_event_receivers;
use super::layout::{
    COMPACT_RAIL_WIDTH, NORMAL_SIDEBAR_WIDTH, SHELL_GUTTER_WIDTH, ShellLayoutState,
};
use super::navigation::{
    NavigationState, NavigationWidgets, build_compact_navigation, build_normal_navigation,
    install_normal_navigation_activation, install_sidebar_drop_feedback,
};
use super::route::RouteViewport;
use super::selected_ui::SelectedUiState;
use super::startup::StartupState;
use super::window_state::initial_window_size;
use crate::widgets::artwork::ArtworkState;

/// How long the Store may take to open before the bare window shows.
const SLOW_OPEN: std::time::Duration = std::time::Duration::from_secs(1);

pub async fn build(
    app: &adw::Application,
    settings: rufin_core::settings::Settings,
    bootstrap: impl std::future::Future<Output = Result<RuntimeInputs, String>>,
    quitting: Rc<Cell<bool>>,
    storage_reset: crate::shell::application::StorageResetResult,
    force_initial_presentation: bool,
    presented: Option<Box<dyn FnOnce()>>,
    window_bar_preview: Option<crate::shell::application::WindowBarPreview>,
    (open_commands, open_requests): (
        async_channel::Sender<crate::shell::application::Opening>,
        async_channel::Receiver<crate::shell::application::Opening>,
    ),
) -> Result<(), String> {
    let appearance = Rc::new(crate::preferences::appearance::ApplicationAppearance::install());

    appearance.apply(&settings);
    let (window_width, window_height) =
        initial_window_size(settings.window_width, settings.window_height);
    let topbar = super::topbar::Topbar::new();

    let shell_root_resource = "shell/root.ui";
    let shell_root_builder = crate::ui_resource::builder(shell_root_resource);
    crate::objects!(shell_root_builder, shell_root_resource, {
        root_stack: gtk::Stack,
        app_root_overlay: gtk::Overlay,
        app_root: gtk::Box,
        temporary_storage_banner: adw::Banner,
        app_content_overlay: gtk::Overlay,
        app_content_stack: gtk::Stack,
        upper: gtk::Box,
        split_view: adw::OverlaySplitView,
        content_row: gtk::Box,
        left_resize_handle: gtk::Box,
        notice: gtk::Box,
        notice_artwork: gtk::Box,
        notice_title: gtk::Label,
        notice_subtitle: gtk::Label,
        notice_action: gtk::Button,
        notice_progress: gtk::ProgressBar,
        secret_storage_fallback_dialog: adw::AlertDialog,
        startup_loading_host: gtk::Box,
    });
    left_resize_handle.set_cursor_from_name(Some("col-resize"));
    upper.set_margin_start(SHELL_GUTTER_WIDTH);
    upper.set_margin_end(SHELL_GUTTER_WIDTH);

    let layout_state = ShellLayoutState::new(&root_stack);
    topbar.content_host.set_child(Some(&layout_state.owner));
    let window = crate::shell::application::application_window(
        app,
        DISPLAY_NAME,
        window_width,
        window_height,
        &topbar.window_content,
        &topbar.header,
        window_bar_preview,
    );

    startup_loading_host.set_visible(true);
    let closing_app = app.clone();
    let closing = window.connect_close_request(move |_| {
        closing_app.quit();
        gtk::glib::Propagation::Proceed
    });
    // The window shows once it has its sidebar, player bar and queue. A Store that takes long to
    // open shows the bare window meanwhile, so the launch is never without one.
    let opening = Rc::new(Cell::new(true));
    if cfg!(target_os = "macos")
        || force_initial_presentation
        || !settings.tray_enabled
        || !settings.start_minimized
    {
        let (opening, window) = (Rc::clone(&opening), window.clone());
        gtk::glib::timeout_add_local_once(SLOW_OPEN, move || {
            if opening.get() {
                crate::shell::application::present_window(&window);
            }
        });
    }
    let inputs = bootstrap.await;
    opening.set(false);
    let inputs = match inputs {
        Ok(inputs) => inputs,
        Err(error) => {
            window.disconnect(closing);
            window.destroy();
            return Err(error);
        }
    };
    window.disconnect(closing);
    let loaded_at = std::time::Instant::now();
    let RuntimeInputs {
        temporary_store,
        secret_storage_fallbacks,
        products,
        receivers,
        release_history,
    } = inputs;
    products.diagnostics.describe_platform(crate::platform());
    temporary_storage_banner.set_revealed(temporary_store);
    let settings_handle = std::sync::Arc::clone(&products.settings);
    let settings = settings_handle.load();
    appearance.apply(&settings);
    info!(
        elapsed_ms = loaded_at.elapsed().as_millis(),
        "loaded music source presentation"
    );
    let configured_sources = products.source.list_sources();
    let defer_initial_route = configured_sources.selected_source_id.is_some();
    let settings_state = Rc::new(SettingsState::new(settings_handle));
    let navigation = NavigationState::new(
        rufin_core::route::sidebar_route_descriptor(settings.application.starting_page).root_route,
    );
    let selected_ui = SelectedUiState::new();
    let source = Rc::new(SourceState {
        configured: RefCell::new(configured_sources),
        operation: RefCell::new(products.source.operation().borrow().clone()),
        discovered_servers: RefCell::new(Vec::new()),
        discovery_status: RefCell::new(rufin_core::runtime::source::DiscoveryStatus::Idle),
        discovery_running: Cell::new(false),
        discovery_started: Cell::new(false),
        discovery_provider: Cell::new(rufin_core::runtime::source::DiscoveryProvider::Jellyfin),
        found_servers: RefCell::new(None),
        finding_servers: Cell::new(false),
        add_server: RefCell::new(None),
        refresh_fraction: Cell::new(0.0),
    });
    let startup = StartupState {
        route_revealed: Cell::new(!defer_initial_route),
        initial_launch: Cell::new(defer_initial_route),
        window_waits: Cell::new(None),
        restored: Cell::new(0),
    };
    let playback_state = PlaybackState {
        restoring: Cell::new(true),
        updating_controls: Cell::new(false),
        seek_pointer_active: Cell::new(false),
        volume_persist_source: RefCell::new(None),
        audio_outputs: RefCell::new(Vec::new()),
        audio_output_refresh_running: Default::default(),
        output_check: Default::default(),
        output_setup: Default::default(),
        audio_output_refreshed_at: Cell::new(None),
        remote_output_options: RefCell::new(Vec::new()),
    };
    let lyrics_state = LyricsState {
        panel_visible: Cell::new(settings.lyrics_panel_visible),
    };
    let preferences = PreferencesState {
        source_choice: RefCell::new(None),
        integration: RefCell::new(None),
        connect_dialog: gtk::glib::WeakRef::new(),
        secret_storage_row: gtk::glib::WeakRef::new(),
        dialog: gtk::glib::WeakRef::new(),
        release_history: RefCell::new(release_history),
        release_history_view: RefCell::new(None),
        _release_checks: products.release_updates.clone().check_periodically(),
        preview_windows_updates: window_bar_preview
            == Some(crate::shell::application::WindowBarPreview::Windows),
        release_updating: RefCell::new(None),
    };
    let downloads = crate::downloads::DownloadsState::new(Rc::clone(&settings_state));

    let desktop = DesktopState::new(app, products.playback.clone());

    let navigation_resource = "shell/navigation.ui";
    let navigation_builder = crate::ui_resource::builder(navigation_resource);
    crate::objects!(navigation_builder, navigation_resource, {
        normal_nav_panel: gtk::Box,
        sidebar_modes: gtk::Overlay,
        normal_nav: gtk::Box,
        normal_nav_routes: adw::Sidebar,
        normal_nav_pins: gtk::Box,
        compact_nav_slot: gtk::Box,
        compact_nav_scroller: gtk::ScrolledWindow,
        compact_nav: gtk::Box,
    });
    compact_nav_slot.set_width_request(COMPACT_RAIL_WIDTH);
    compact_nav_scroller.set_min_content_width(COMPACT_RAIL_WIDTH);
    compact_nav_scroller.set_max_content_width(COMPACT_RAIL_WIDTH);
    compact_nav.set_width_request(COMPACT_RAIL_WIDTH);
    let visualizer = build_visualizer();
    let content_chrome = build_content_chrome();
    let route_host = content_chrome.route_host;
    let route_loading = content_chrome.route_loading;
    let startup_loading_status = content_chrome.route_loading_status;
    let player_right_panel = build_right_panel(
        &visualizer.sidebar_area,
        &settings,
        content_chrome.right_split,
        content_chrome.right_panel_slot,
        content_chrome.right_resize_handle,
    );
    let fullscreen_player = build_fullscreen_player(&visualizer.fullscreen_area, &settings);
    topbar.host_player_buttons(&fullscreen_player.topbar);
    fullscreen_player.flight.attach(&app_root_overlay);
    let player_controls = build_bottom_player();
    topbar.casting_host.append(&player_controls.output_button);

    content_row.append(&content_chrome.root);

    split_view.set_min_sidebar_width(NORMAL_SIDEBAR_WIDTH as f64);
    split_view.set_max_sidebar_width(NORMAL_SIDEBAR_WIDTH as f64);
    // The sidebar's two shapes lie over each other, both laid out, and the layout shows one.
    sidebar_modes.set_child(Some(&normal_nav_panel));
    sidebar_modes.add_overlay(&compact_nav_slot);
    sidebar_modes.set_clip_overlay(&compact_nav_slot, true);
    let sidebar_layers = gtk::Overlay::new();
    sidebar_layers.set_child(Some(&sidebar_modes));
    let morph = super::sidebar_morph::SidebarMorph::new();
    sidebar_layers.add_overlay(&morph);
    sidebar_layers.set_clip_overlay(&morph, true);
    split_view.set_sidebar(Some(&sidebar_layers));
    app_content_overlay.add_overlay(&fullscreen_player.root);
    app_content_overlay.set_measure_overlay(&fullscreen_player.root, false);
    app_content_overlay.set_clip_overlay(&fullscreen_player.root, true);
    let fullscreen_overlay = fullscreen_player.root.clone();
    let fullscreen_slide_offset = Rc::clone(&fullscreen_player.slide_offset);
    app_content_overlay.connect_get_child_position(move |overlay, child| {
        if child != &fullscreen_overlay {
            return None;
        }
        let (width, height) = (
            overlay
                .width()
                .max(overlay.child().map_or(0, |c| c.width())),
            overlay
                .height()
                .max(overlay.child().map_or(0, |c| c.height())),
        );
        (width > 0 && height > 0)
            .then(|| gtk::gdk::Rectangle::new(0, fullscreen_slide_offset.get(), width, height))
    });

    app_root.append(&player_controls.root);

    let chrome = WindowChrome {
        application: app.clone(),
        window,
        topbar,
        root_stack,
        app_root_overlay,
        app_content_overlay,
        app_content_stack,
        startup_loading_host,
        startup_loading_status,
    };
    let navigation_view = NavigationWidgets {
        sidebar_modes,
        split_view,
        left_resize_handle,
        normal_nav_panel,
        normal_nav,
        normal_nav_routes,
        normal_nav_pins,
        compact_nav_slot,
        compact_nav,
        rail_shown: Cell::new(false),
        morph,
    };
    let route_viewport = RouteViewport::new(
        route_host,
        route_loading,
        content_chrome.route_placeholder,
        content_chrome.page_hold,
    );
    let player_view = PlayerDesktopWidgets {
        video: crate::player::video_fullscreen::build_video_parts(&fullscreen_player.cover),
        fullscreen_player,
        player_controls,
        visualizer,
    };

    let control_feedback = ControlFeedbackState::new(
        crate::widgets::feedback::NoticeWidgets {
            card: &notice,
            artwork: &notice_artwork,
            title: &notice_title,
            subtitle: &notice_subtitle,
            button: &notice_action,
            progress: &notice_progress,
        },
        Rc::clone(&settings_state),
    );
    let shell = Rc::new_cyclic(|weak: &std::rc::Weak<Shell>| {
        let artwork = ArtworkState::new(
            products.artwork.clone(),
            Rc::clone(&settings_state),
            {
                let window = chrome.window.downgrade();
                Box::new(move || {
                    window.upgrade().map_or(1.0, |window| {
                        window.surface().map_or_else(
                            || f64::from(window.scale_factor()),
                            |surface| surface.scale(),
                        )
                    })
                })
            },
            {
                let weak = weak.clone();
                Box::new(move || {
                    if let Some(shell) = weak.upgrade() {
                        let player = shell.player_ui.selected_playback().as_deref().cloned();
                        shell.refresh_now_playing_notification(player.as_ref());
                        shell.update_media_controls();
                    }
                })
            },
        );

        let player_ui = Rc::new(crate::player::PlayerUi::new(
            playback_state,
            lyrics_state,
            player_view,
            player_right_panel,
            Rc::clone(&control_feedback),
            weak.clone(),
            &chrome.app_content_stack,
        ));
        let web_controller = Rc::new(web::Controller::new(products.clone()));

        Shell {
            search_session: crate::library::SearchSession::new(
                products.source.clone(),
                products.runtime.clone(),
            ),
            shown_rows: Default::default(),
            playlist_edit_request: Default::default(),
            web_controller,
            quitting,
            storage_reset,
            appearance,
            settings: Rc::clone(&settings_state),
            navigation,
            source,
            startup,
            player_ui,
            preferences,
            activity: RefCell::new(None),
            downloads,
            control_feedback,
            desktop,
            artwork,
            selected_ui,
            products,
            chrome,
            layout_state,
            navigation_view,
            route_viewport,
        }
    });

    let mut settings_errors = shell.products.settings.persistence_errors();
    let weak = Rc::downgrade(&shell);
    let settings_errors_task = gtk::glib::spawn_future_local(async move {
        while settings_errors.changed().await.is_ok() {
            let Some(shell) = weak.upgrade() else { break };
            if let Some(error) = settings_errors.borrow_and_update().clone() {
                shell.control_feedback.show_feedback_toast(error);
            }
        }
    });
    shell.bind_controller_appearance();
    shell.follow_settings();
    let weak = Rc::downgrade(&shell);
    app.connect_shutdown(move |_| {
        settings_errors_task.abort();
        if let Some(shell) = weak.upgrade() {
            shell.web_controller.stop();
            shell.products.scrobbling.shutdown();
            if let Err(error) = shell.products.settings.flush() {
                tracing::warn!(%error, "could not finish saving settings");
            }
            shell.close_activity();
            if shell.storage_reset.borrow().is_none()
                && let Err(error) = shell.products.release_updates.install_on_exit()
            {
                tracing::warn!(%error, "could not start update on exit");
            }
        }
    });
    install_normal_navigation_activation(&shell);
    build_normal_navigation(&shell);
    build_compact_navigation(&shell);
    install_sidebar_drop_feedback(&shell);
    connect_shell_actions(&shell);
    super::drop_import::install(&shell);
    // A `rufin` command's files join the ones the desktop opens, and wait for the answer.
    let commands = web::Local::start(
        shell.products.clone(),
        std::sync::Arc::new(move |request: web::OpenRequest| {
            let open_commands = open_commands.clone();
            Box::pin(async move {
                let closing = || "Rufin is closing".to_owned();
                let (answer, answered) = tokio::sync::oneshot::channel();
                open_commands
                    .send(crate::shell::application::Opening {
                        files: request
                            .files
                            .iter()
                            .map(|address| gtk::gio::File::for_uri(address))
                            .collect(),
                        command: Some((request.activation, answer)),
                    })
                    .await
                    .map_err(|_| closing())?;
                answered.await.map_err(|_| closing())?
            })
        }),
    );
    let weak = Rc::downgrade(&shell);
    let open_task = gtk::glib::spawn_future_local(async move {
        let _commands = commands;
        while let Ok(opening) = open_requests.recv().await {
            let Some(shell) = weak.upgrade() else {
                break;
            };
            let answer = opening.command.map(|(activation, answer)| {
                // The desktop's opens come with the window already raised; a command's do not.
                if let Some(activation) = activation {
                    shell.chrome.window.set_startup_id(&activation);
                }
                shell.chrome.application.activate();
                answer
            });
            // A room's invite link asks whether to join; everything else is music to play.
            let (invites, files): (Vec<_>, Vec<_>) = opening
                .files
                .into_iter()
                .partition(|file| file.uri_scheme().as_deref() == Some("rufin"));
            if let Some(invite) = invites.last() {
                shell.chrome.topbar.offer_room(&invite.uri());
            }
            let mut opened = Ok(());
            if !files.is_empty() {
                let local = shell.products.settings.local_configuration();
                opened = rufin_core::open::files(
                    std::sync::Arc::clone(&shell.products.playback),
                    &shell.products.library,
                    local.as_ref(),
                    files,
                )
                .await;
                if let Err(error) = &opened {
                    shell.control_feedback.show_feedback_toast(error.clone());
                }
            }
            if let Some(answer) = answer {
                let _ = answer.send(opened);
            }
        }
    });
    app.connect_shutdown(move |_| open_task.abort());
    shell.chrome.topbar.bind(&shell);
    install_application_quit(&shell);
    install_desktop_lifecycle(&shell);
    connect_queue_panel_controls(&shell.player_ui);
    crate::player::queue::connect_queue_playlist_button(&shell);
    crate::player::queue_history::connect(&shell);
    connect_sidebar_controls(&shell.player_ui);
    shell.connect_route_keyboard();
    connect_transient_entry_focus_dismissal(&shell);
    connect_fullscreen_player_controls(&shell.player_ui);
    connect_player_controls(&shell);
    shell.attach_selected_ui_roots();
    warm_audio_output_cache(&shell);
    shell.update_layout();
    if defer_initial_route {
        shell.render_startup_loading_view();
    } else {
        shell.render_current_route();
    }
    shell.player_ui.render_lyrics_panel();
    shell.player_ui.update_bottom_player();
    shell.player_ui.update_right_panel_button();
    apply_sidebar_media_visibility(Rc::clone(&shell.player_ui));
    shell.player_ui.request_initial_lyrics_if_needed();
    install_product_event_receivers(&shell, receivers);
    crate::preferences::preferences::connect::install(&shell);
    let weak_shell = Rc::downgrade(&shell);
    #[cfg(all(unix, not(any(target_os = "android", target_vendor = "apple"))))]
    {
        let body: gtk::Label = crate::ui_resource::object(
            &shell_root_builder,
            shell_root_resource,
            "secret_storage_portal_body",
        );
        let body = gtk::glib::markup_escape_text(&body.label())
            .replace(
                "{link_start}",
                "<a href=\"https://github.com/rufin-app/rufin/issues/1055#issuecomment-5637922622\">",
            )
            .replace("{link_end}", "</a>");
        secret_storage_fallback_dialog.set_body_use_markup(true);
        secret_storage_fallback_dialog.set_body(&body);
    }
    gtk::glib::spawn_future_local(async move {
        while let Ok(storage) = secret_storage_fallbacks.recv().await {
            let Some(shell) = weak_shell.upgrade() else {
                break;
            };
            if secret_storage_fallback_dialog
                .clone()
                .choose_future(Some(&shell.chrome.window))
                .await
                != "save"
            {
                continue;
            }
            if let Err(error) = shell
                .products
                .scrobbling
                .save_credentials_to_file(storage)
                .recv()
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result)
            {
                tracing::warn!(%error, "could not save credentials to file");
                shell.control_feedback.show_feedback_toast(error);
                continue;
            }
            let mode = shell
                .settings
                .persistence
                .load()
                .application
                .secret_storage_mode;
            shell
                .settings
                .current
                .borrow_mut()
                .application
                .secret_storage_mode = mode;
            if let Some(row) = shell.preferences.secret_storage_row.upgrade() {
                row.set_selected(match mode {
                    rufin_core::settings::SecretStorageMode::ConfigFile => 0,
                    rufin_core::settings::SecretStorageMode::SystemKeyring => 1,
                });
            }
        }
    });

    check_for_release_update(&shell);
    if let Some(presented) = presented {
        if shell.chrome.window.is_mapped() {
            presented();
        } else {
            let presented = Rc::new(RefCell::new(Some(presented)));
            shell.chrome.window.connect_map(move |_| {
                if let Some(presented) = presented.borrow_mut().take() {
                    presented();
                }
            });
        }
    }
    if shell.source.configured.borrow().sources.is_empty() {
        if shell.chrome.window.is_mapped() {
            shell.present_onboarding();
        } else {
            let pending = Cell::new(true);
            let weak = Rc::downgrade(&shell);
            shell.chrome.window.connect_map(move |_| {
                if !pending.replace(false) {
                    return;
                }
                if let Some(shell) = weak.upgrade() {
                    shell.present_onboarding();
                }
            });
        }
    }
    if !shell.chrome.window.is_visible() {
        if defer_initial_route {
            shell.present_restored(force_initial_presentation);
        } else {
            present_initial_window(&shell, force_initial_presentation);
        }
    }
    if shell.chrome.window.is_mapped() {
        shell.open_startup_activity();
    } else {
        let pending = Cell::new(true);
        let weak = Rc::downgrade(&shell);
        shell.chrome.window.connect_map(move |_| {
            if pending.replace(false)
                && let Some(shell) = weak.upgrade()
            {
                shell.open_startup_activity();
            }
        });
    }
    if defer_initial_route && !shell.source.operation.borrow().blocks_library() {
        shell.prepare_startup_route_content();
    }
    Ok(())
}

pub(crate) fn connect_transient_entry_focus_dismissal(shell: &Shell) {
    install_focus_dismissal(
        &shell.chrome.window,
        vec![
            shell.player_ui.right_panel.queue_search.clone().upcast(),
            shell.player_ui.right_panel.lyrics_host.clone().upcast(),
            shell
                .player_ui
                .views
                .fullscreen_player
                .lyrics_host
                .clone()
                .upcast(),
        ],
    );
}

fn install_focus_dismissal(window: &gtk::ApplicationWindow, targets: Vec<gtk::Widget>) {
    let click_root = window.downgrade();
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(move |gesture, _, x, y| {
        gesture.set_state(gtk::EventSequenceState::Denied);
        let Some(click_root) = click_root.upgrade() else {
            return;
        };
        let Some(focus) = gtk::prelude::RootExt::focus(&click_root) else {
            return;
        };
        let Some(target) = focus.ancestor(gtk::SearchEntry::static_type()).or_else(|| {
            targets
                .iter()
                .find(|target| target.has_focus() || focus.is_ancestor(*target))
                .cloned()
        }) else {
            return;
        };
        if target.compute_bounds(&click_root).is_none_or(|bounds| {
            bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
        }) {
            return;
        }
        if let Some(root) = target.root() {
            root.set_focus(None::<&gtk::Widget>);
        }
    });
    window.add_controller(click);
}
