//! Navigation and the one mounted route.
//!
//! A route prepares one complete projection from the selected `Library`
//! away from GTK, then builds and mounts its GTK model. Home and playlist
//! detail have narrow point-update hooks because those operations are
//! intentionally visible without remounting the whole page.
use rufin_core::source::feed::Changed;
use rufin_core::view::{OpenOptions, Refresh};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use adw::prelude::*;
use gtk::glib;
use localization::{msgid, tr};
use tracing::{debug, warn};

use super::Shell;
use super::navigation::update_navigation_selection;
use super::route_position::{
    RoutePosition, RoutePositionKey, RoutePositionMemory, RouteSurface, mount_route_surface,
};
use crate::library::route_layout::{primary_route_scroll_adjustment, route_boundary};
use crate::widgets::mounted_route::*;
use crate::widgets::selection::{PlaylistEntrySelectionSnapshot, TrackSelectionSnapshot};
use rufin_core::route::{CollectionCategory, Route};

const SLOW_ROUTE_LOAD_MS: u64 = 250;

type RouteTiming = Option<Instant>;

#[cfg(test)]
mod route_stack_tests {
    use super::*;

    #[test]
    fn repeated_route_navigation_is_ignored() {
        let mut routes = RouteStack::new(Route::Home);
        routes.navigate(Route::Home);
        assert!(!routes.can_back());
    }

    #[test]
    fn initial_route_has_no_navigation_history() {
        for item in rufin_core::settings::SidebarRouteItem::all() {
            let initial = rufin_core::route::sidebar_route_descriptor(item).root_route;
            let mut routes = RouteStack::new(initial.clone());
            assert_eq!(routes.current(), &initial);
            assert!(!routes.can_back());
            assert!(routes.forward().is_none());
        }
    }

    #[test]
    fn route_track_history_preserves_both_directions() {
        let mut routes = RouteStack::new(Route::Home);
        routes.navigate(Route::Albums);
        routes.navigate(Route::Tracks);
        assert_eq!(routes.back(), Some(&Route::Albums));
        assert_eq!(routes.back(), Some(&Route::Home));
        assert_eq!(routes.forward(), Some(&Route::Albums));
        assert_eq!(routes.forward(), Some(&Route::Tracks));
    }

    #[test]
    fn folder_routes_keep_history() {
        let root = Route::Folders { path: Vec::new() };
        let child = Route::Folders {
            path: vec![rufin_core::route::FolderPathItem {
                id: "folder".to_string(),
                name: "Folder".to_string(),
            }],
        };
        let mut routes = RouteStack::new(root.clone());
        routes.navigate(child.clone());
        assert_eq!(routes.back(), Some(&root));
        assert_eq!(routes.forward(), Some(&child));
    }
}

/// Whether a page shows its scroll position again when it opens again: the lists, Home,
/// Search, Folders, the playlist lists, smart playlist and Quick mix pages.
fn remembers_position(route: &Route) -> bool {
    route.requires_selected_source(library::SearchMode::Title)
        || matches!(
            route,
            Route::Playlists
                | Route::SmartPlaylists
                | Route::PlaylistFolder { .. }
                | Route::SmartPlaylistDetail(_)
                | Route::QuickMix(_)
        )
}

/// How long a page may take before the cover with the spinner shows: a page that is ready
/// sooner replaces the one before it without anything in between.
const ROUTE_LOADING_DELAY_MS: u64 = 120;
/// How long the page before fades out over the new one.
const ROUTE_FADE_MS: u32 = 180;

/// How long after a press on a cover the page it opens may arrive and still take the cover.
const COVER_OPENS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether `route` is the page of one album, artist, genre or playlist, whose header shows
/// its cover.
fn is_detail(route: &Route) -> bool {
    matches!(
        route,
        Route::AlbumDetail(_)
            | Route::ArtistDetail(_)
            | Route::AlbumArtistDetail(_)
            | Route::GenreDetail(_)
            | Route::MoodDetail(_)
            | Route::PlaylistDetail(_)
            | Route::SmartPlaylistDetail(_)
    )
}

/// The first widget with `class` under `widget`, no deeper than `depth`. Of a stack's children
/// only the one it shows counts, so a cover group gives its single cover or its mosaic, whichever
/// is up.
fn descendant_with_class(widget: &gtk::Widget, class: &str, depth: u32) -> Option<gtk::Widget> {
    if widget.has_css_class(class) {
        return Some(widget.clone());
    }
    if depth == 0 {
        return None;
    }
    if let Some(stack) = widget.downcast_ref::<gtk::Stack>() {
        return descendant_with_class(&stack.visible_child()?, class, depth - 1);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = descendant_with_class(&widget, class, depth - 1) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// The pictures `cover` shows: its own, or a mosaic's in their order.
fn cover_pictures(cover: &gtk::Widget) -> Vec<rufin_core::artwork::ArtworkKey> {
    if let Some(picture) = crate::widgets::artwork::bound_cover(cover) {
        return vec![picture];
    }
    let mut pictures = Vec::new();
    let mut quadrant = cover.first_child();
    while let Some(widget) = quadrant {
        pictures.extend(
            descendant_with_class(&widget, "cover-tile", 4)
                .and_then(|tile| crate::widgets::artwork::bound_cover(&tile)),
        );
        quadrant = widget.next_sibling();
    }
    pictures
}

/// The cover of the card or row `picked` is part of: itself, or the one beside it.
fn cover_near(picked: &gtk::Widget) -> Option<gtk::Widget> {
    let mut widget = Some(picked.clone());
    for _ in 0..6 {
        let current = widget?;
        if let Some(cover) = descendant_with_class(&current, "cover-tile", 6) {
            return Some(cover);
        }
        widget = current.parent();
    }
    None
}

pub(crate) struct RouteViewport {
    pub(super) route_host: gtk::Stack,
    route_loading: gtk::Box,
    route_placeholder: crate::widgets::page_placeholder::PagePlaceholder,
    /// Keeps the page laid out at one width while a sidebar moves.
    pub(super) page_hold: crate::widgets::layout_hold::LayoutHold,
    /// Shows the cover once a page has taken its time.
    loading_delay: RefCell<Option<glib::SourceId>>,
    /// The cover last pressed in a page: it travels to the header of the detail page it opens.
    pressed_cover: Rc<RefCell<Option<(glib::WeakRef<gtk::Widget>, Instant)>>>,
    /// A picture of what was shown before, which fades out over the new page.
    fade: gtk::Picture,
    fading: RefCell<Option<adw::TimedAnimation>>,
    mounted_route: RefCell<Option<MountedRouteEntry>>,
    position_memory: RefCell<RoutePositionMemory>,
    catalog: RefCell<Option<Rc<crate::library::CatalogUi>>>,
    order_read_generation: Cell<u64>,
    pub(super) order_cancellation: RefCell<Option<(u64, library::ReadCancellation)>>,
}

struct MountedRouteEntry {
    route: Route,
    /// The library the route was opened for.
    selected: Option<rufin_core::runtime::SelectedLibrary>,
    load_failed: bool,
    view: MountedRoute,
    surface: RouteSurface,
    position_key: Option<RoutePositionKey>,
    scroll_adjustment: Option<gtk::Adjustment>,
}

impl RouteViewport {
    /// The launch shows the shapes of `route`'s page at once: there is no page before it to
    /// keep.
    pub(super) fn show_loading_now(&self, route: &Route) {
        self.route_placeholder.set_cards(*route == Route::Home);
        self.route_loading.set_visible(true);
    }

    pub(super) fn new(
        route_host: gtk::Stack,
        route_loading: gtk::Box,
        route_placeholder: crate::widgets::page_placeholder::PagePlaceholder,
        page_hold: crate::widgets::layout_hold::LayoutHold,
    ) -> Self {
        let fade = gtk::Picture::new();
        fade.set_can_target(false);
        fade.set_can_shrink(true);
        fade.set_content_fit(gtk::ContentFit::Fill);
        fade.set_visible(false);
        fade.set_accessible_role(gtk::AccessibleRole::Presentation);
        let well = route_host
            .ancestor(gtk::Overlay::static_type())
            .and_downcast::<gtk::Overlay>();
        if let Some(well) = well {
            well.add_overlay(&fade);
            well.set_measure_overlay(&fade, false);
        }
        // A press on a card or a row names its cover, also where the press was on its text.
        let pressed_cover = Rc::new(RefCell::new(None));
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (pressed, host) = (Rc::clone(&pressed_cover), route_host.downgrade());
        press.connect_pressed(move |_, _, x, y| {
            let cover = host
                .upgrade()
                .and_then(|host| host.pick(x, y, gtk::PickFlags::DEFAULT))
                .and_then(|picked| cover_near(&picked));
            pressed.replace(cover.map(|cover| (cover.downgrade(), Instant::now())));
        });
        route_host.add_controller(press);
        Self {
            route_host,
            route_loading,
            route_placeholder,
            page_hold,
            pressed_cover,
            loading_delay: RefCell::new(None),
            fade,
            fading: RefCell::new(None),
            mounted_route: RefCell::new(None),
            position_memory: RefCell::new(RoutePositionMemory::default()),
            catalog: RefCell::new(None),
            order_read_generation: Cell::new(0),
            order_cancellation: RefCell::new(None),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RouteStack {
    back: Vec<Route>,
    current: Route,
    forward: Vec<Route>,
}

impl RouteStack {
    pub(crate) fn new(initial: Route) -> Self {
        Self {
            back: Vec::new(),
            current: initial,
            forward: Vec::new(),
        }
    }

    pub(crate) fn current(&self) -> &Route {
        &self.current
    }

    #[cfg(test)]
    pub(crate) fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub(crate) fn navigate(&mut self, route: Route) {
        if self.current == route {
            return;
        }
        let previous = std::mem::replace(&mut self.current, route);
        self.back.push(previous);
        self.forward.clear();
    }

    pub(crate) fn back(&mut self) -> Option<&Route> {
        let previous = self.back.pop()?;
        let current = std::mem::replace(&mut self.current, previous);
        self.forward.push(current);
        Some(&self.current)
    }

    pub(crate) fn forward(&mut self) -> Option<&Route> {
        let next = self.forward.pop()?;
        let current = std::mem::replace(&mut self.current, next);
        self.back.push(current);
        Some(&self.current)
    }
}

impl Shell {
    fn route_seed_window(&self, route: &Route) -> library::RouteSeedWindow {
        let mounted = self.route_viewport.mounted_route.borrow();
        let current = mounted.as_ref().filter(|entry| entry.route == *route);
        let position = current
            .and_then(|entry| {
                entry.scroll_adjustment.as_ref().map(|adjustment| {
                    RoutePosition::capture(adjustment, entry.view.item_scroll().as_ref())
                })
            })
            .or_else(|| {
                self.route_viewport
                    .position_memory
                    .borrow_mut()
                    .restore(&RoutePositionKey::new(route.clone()))
            });
        position.map_or_else(library::RouteSeedWindow::top, RoutePosition::window)
    }

    fn queue_collection_route(
        self: &Rc<Self>,
        route: Route,
        selected: Option<rufin_core::runtime::SelectedLibrary>,
        options: OpenOptions,
        refresh_home: bool,
        render_started: RouteTiming,
    ) {
        let source = self.products.source.clone();
        let window = if refresh_home {
            library::RouteSeedWindow::top()
        } else {
            self.route_seed_window(&route)
        };
        let (generation, cancellation) = self.begin_root_order_read();
        let load_route = route.clone();
        let load_selected = selected.clone();
        let reading = self.products.source.opening();
        let task = self.products.runtime.spawn(async move {
            source
                .open(
                    load_route,
                    load_selected,
                    options,
                    window,
                    true,
                    &cancellation,
                )
                .await
        });
        let shell = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task.await;
            let Some(shell) = shell.upgrade() else { return };
            if !shell.finish_root_order_read(generation)
                || shell.navigation.routes.borrow().current() != &route
            {
                return;
            }
            let read = match result {
                Ok(Ok(read)) => read,
                Ok(Err(error)) => {
                    warn!(%error, ?route, "failed to open collection");
                    shell.show_route_load_error(route, selected, render_started);
                    return;
                }
                Err(error) => {
                    warn!(%error, ?route, "collection task failed");
                    shell.show_route_load_error(route, selected, render_started);
                    return;
                }
            };
            let apply_home = if refresh_home {
                shell
                    .route_viewport
                    .mounted_route
                    .borrow()
                    .as_ref()
                    .filter(|entry| !entry.load_failed)
                    .and_then(|entry| entry.view.home_page_apply.clone())
            } else {
                None
            };
            // A change committed while the route read reaches it as any other change; a route
            // that opens again in another library is not shown first.
            let missed = reading.missed();
            let current = shell.products.source.selected_library();
            if missed.as_ref().is_some_and(|missed| {
                read.view.refresh(current.as_ref(), missed) == Refresh::Reopen
            }) {
                shell.replace_current_route_when_ready();
                return;
            }
            match (read.view.home_sections(), apply_home) {
                (Some(_), Some(apply)) => apply(std::sync::Arc::clone(&read.view)),
                _ => shell.replace_mounted_route(route, selected, render_started, move |catalog| {
                    catalog.opened_collection_view(read)
                }),
            }
            if let Some(missed) = missed {
                shell.apply_to_mounted_route(&missed);
            }
        });
    }

    /// Restyles what shows at its display settings, after Size changed them together, without
    /// reading anything again; Home and other pages take theirs when they next open.
    pub(crate) fn refresh_page_displays(self: &Rc<Self>) {
        self.reconcile_mounted_route();
        self.player_ui.refresh_queue_columns();
        self.player_ui.apply_fullscreen_display_settings();
        self.player_ui.refresh_fullscreen_columns();
    }

    pub(crate) fn refresh_mounted_home(self: &Rc<Self>) {
        if self.navigation.routes.borrow().current() != &Route::Home {
            return;
        }
        let Some(selected) = self.selected_library().as_deref().cloned() else {
            return;
        };
        self.queue_collection_route(
            Route::Home,
            Some(selected),
            OpenOptions::default(),
            true,
            None,
        );
    }

    pub(crate) fn refresh_mounted_catalog(&self) {
        let refresh = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .map(|entry| Rc::clone(&entry.view.catalog_refresh));
        if let Some(refresh) = refresh {
            refresh();
        }
    }

    /// Reads the Radio page again while it is the mounted one: the station on air, the songs
    /// heard and the playing marks follow playback.
    pub(crate) fn refresh_mounted_radio(&self) {
        let refresh = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .filter(|entry| entry.route == Route::Radio)
            .map(|entry| Rc::clone(&entry.view.catalog_refresh));
        if let Some(refresh) = refresh {
            refresh();
        }
    }

    pub(crate) fn navigate_current_route_items(
        &self,
        direction: gtk::DirectionType,
    ) -> glib::Propagation {
        if let Some(entry) = self.route_viewport.mounted_route.borrow().as_ref() {
            entry.view.navigate_items(direction)
        } else {
            glib::Propagation::Stop
        }
    }

    pub(crate) fn current_route_search(&self) -> Option<MountedRouteSearchTarget> {
        self.route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .and_then(|entry| entry.view.search())
    }

    /// What edits the page mounted for `route`, while that page is the mounted one.
    pub(crate) fn mounted_route_edit(&self, route: &Route) -> Option<MountedRouteCommand> {
        self.route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .filter(|entry| &entry.route == route)
            .and_then(|entry| entry.view.edit.clone())
    }

    pub(crate) fn cycle_current_route_layout(&self) {
        if let Some(entry) = self.route_viewport.mounted_route.borrow().as_ref() {
            entry.view.cycle_layout();
        }
    }

    pub(crate) fn cycle_current_route_tabs(&self) {
        if let Some(entry) = self.route_viewport.mounted_route.borrow().as_ref() {
            entry.view.cycle_tabs();
        }
    }

    pub(crate) fn current_route_track_selection_snapshot(&self) -> Option<TrackSelectionSnapshot> {
        self.route_viewport
            .catalog
            .borrow()
            .as_ref()
            .and_then(|catalog| catalog.current_route_track_selection_snapshot())
    }

    pub(crate) fn current_playlist_entry_selection_snapshot(
        &self,
    ) -> Option<PlaylistEntrySelectionSnapshot> {
        self.route_viewport
            .catalog
            .borrow()
            .as_ref()
            .and_then(|catalog| catalog.current_playlist_entry_selection_snapshot())
    }

    pub(crate) fn refresh_current_route_now_playing_selections(&self) {
        self.refresh_activity_playback();
        let current = route_current_track(self.player_ui.selected_playback().as_deref());
        self.chrome.topbar.refresh_search_playback(current.as_ref());
        if let Some(queue) = self.player_ui.selected_queue() {
            queue
                .playing
                .set_paused(current.as_ref().is_none_or(|current| current.paused));
        }
        if let Some(catalog) = self.route_viewport.catalog.borrow().as_ref() {
            catalog.refresh_current_route_now_playing_selections(current);
        }
    }

    pub(crate) fn navigate(self: &Rc<Self>, route: Route) {
        self.close_activity();
        debug!(?route, "navigate");
        self.player_ui.close_fullscreen_player();
        self.player_ui.close_video_fullscreen();
        self.navigation.routes.borrow_mut().navigate(route);
        self.render_current_route();
    }

    /// Navigation from a page or a menu, which also closes the search popup it may be shown in.
    pub(crate) fn open_route(self: &Rc<Self>, route: Route) {
        self.chrome.topbar.close_search_popup();
        self.navigate(route);
    }

    pub(crate) fn set_favorite_category(self: &Rc<Self>, category: CollectionCategory) {
        if self.navigation.favorite_category.replace(category) == category
            || self.navigation.routes.borrow().current() != &Route::Favorites
        {
            return;
        }
        self.replace_current_route_when_ready();
    }

    pub(crate) fn go_back(self: &Rc<Self>) {
        if self.close_activity() {
            return;
        }
        let route = self.navigation.routes.borrow_mut().back().cloned();
        if let Some(route) = route {
            debug!(?route, "navigate back");
            gtk::prelude::RootExt::set_focus(&self.chrome.window, None::<&gtk::Widget>);
            self.render_current_route();
        }
    }

    pub(crate) fn go_forward(self: &Rc<Self>) {
        if self.close_activity() {
            return;
        }
        let route = self.navigation.routes.borrow_mut().forward().cloned();
        if let Some(route) = route {
            debug!(?route, "navigate forward");
            gtk::prelude::RootExt::set_focus(&self.chrome.window, None::<&gtk::Widget>);
            self.render_current_route();
        }
    }

    pub(crate) fn render_current_route(self: &Rc<Self>) {
        self.render_current_route_content_inner(false);
    }

    pub(crate) fn replace_current_route_when_ready(self: &Rc<Self>) {
        self.render_current_route_content_inner(true);
    }

    fn render_current_route_content_inner(self: &Rc<Self>, force: bool) {
        let route = self.navigation.routes.borrow().current().clone();
        update_navigation_selection(self);
        let mounted_current = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .is_some_and(|entry| entry.route == route && !entry.load_failed);
        if !force && mounted_current {
            self.cancel_root_order_read();
            self.cancel_route_loading();
            return;
        }

        // The launch shows its page's shapes from the start; any other page keeps what was
        // shown until its read takes long.
        if self.startup.route_revealed.get() {
            self.cancel_route_loading();
            self.show_route_loading();
        }
        let render_started = tracing::enabled!(tracing::Level::WARN).then(Instant::now);
        let selected = self.selected_library().as_deref().cloned();
        if route.requires_selected_source(self.search_session.mode()) && selected.is_none() {
            self.cancel_root_order_read();
            self.replace_mounted_route(route, None, render_started, |_| {
                MountedRoute::static_widget(crate::library::route_layout::route_empty_view(
                    localization::msgid("Nothing here yet"),
                ))
            });
            return;
        }
        if route == Route::Search {
            self.cancel_root_order_read();
            self.replace_mounted_route(route, selected, render_started, |catalog| {
                catalog.search_route()
            });
            return;
        }
        if route == Route::Radio {
            self.cancel_root_order_read();
            self.replace_mounted_route(route, selected, render_started, |catalog| {
                catalog.radio_route()
            });
            return;
        }
        if route == Route::Charts {
            self.cancel_root_order_read();
            self.replace_mounted_route(route, selected, render_started, |catalog| {
                catalog.musid_charts_route()
            });
            return;
        }
        if route == Route::DiscoverPlaylists {
            self.cancel_root_order_read();
            self.replace_mounted_route(route, selected, render_started, |catalog| {
                catalog.musid_discover_playlists_route()
            });
            return;
        }
        let options = self.route_options(&route);
        self.queue_collection_route(route, selected, options, false, render_started);
    }

    fn route_options(&self, route: &Route) -> OpenOptions {
        let category = if route == &Route::Favorites {
            self.navigation.favorite_category.get()
        } else if matches!(
            route,
            Route::Albums
                | Route::ArtistDetail(_)
                | Route::AlbumArtistDetail(_)
                | Route::ArtistDiscography(_)
                | Route::AlbumArtistDiscography(_)
        ) {
            CollectionCategory::Albums
        } else {
            CollectionCategory::Tracks
        };
        // A saved pin's filters go with the open that follows its press.
        let filters = self
            .navigation
            .route_filters
            .borrow_mut()
            .take_if(|(saved, _)| saved == route)
            .map(|(_, filters)| filters)
            .unwrap_or_default();
        OpenOptions {
            category,
            search_mode: self.search_session.mode(),
            filters,
            ..Default::default()
        }
    }

    /// Shows a committed change in the mounted route, and reads it again or opens it again
    /// when its View says the change means that. A route still loading hears of the change
    /// from its own read.
    pub(crate) fn apply_to_mounted_route(self: &Rc<Self>, changed: &Changed) {
        let route = self.navigation.routes.borrow().current().clone();
        let mounted = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .map(|entry| entry.view.clone());
        let Some(mounted) = mounted else {
            return;
        };
        mounted.show_changes(&self.products.source, changed);
        let current = self.products.source.selected_library();
        let Some(refresh) = self.mounted_refresh(&route, current.as_ref(), changed) else {
            return;
        };
        match refresh {
            Refresh::Nothing => {}
            Refresh::Reread if route == Route::Home => self.refresh_mounted_home(),
            Refresh::Reread => self.refresh_mounted_catalog(),
            Refresh::Reopen => self.replace_current_route_when_ready(),
        }
    }

    /// What `changed` means for the page mounted for `route` now that `current` is selected, as
    /// core decides it: its view's verdict, or for a page waiting for a source its route's;
    /// Search's results are its session's. None when another route or none is mounted.
    fn mounted_refresh(
        &self,
        route: &Route,
        current: Option<&rufin_core::runtime::SelectedLibrary>,
        changed: &Changed,
    ) -> Option<Refresh> {
        let mounted = self.route_viewport.mounted_route.borrow();
        let entry = mounted.as_ref().filter(|entry| &entry.route == route)?;
        Some(match entry.view.view() {
            Some(view) => view.refresh(current, changed),
            None if *route == Route::Search && entry.selected.is_some() => Refresh::Nothing,
            None => {
                rufin_core::view::refresh_unread(route, entry.selected.as_ref(), current, changed)
            }
        })
    }

    fn begin_root_order_read(&self) -> (u64, library::ReadCancellation) {
        self.cancel_root_order_read();
        let generation = self
            .route_viewport
            .order_read_generation
            .get()
            .wrapping_add(1);
        self.route_viewport.order_read_generation.set(generation);
        let cancellation = library::ReadCancellation::new();
        self.route_viewport
            .order_cancellation
            .replace(Some((generation, cancellation.clone())));
        (generation, cancellation)
    }

    fn finish_root_order_read(&self, generation: u64) -> bool {
        if self.route_viewport.order_read_generation.get() != generation
            || !self
                .route_viewport
                .order_cancellation
                .borrow()
                .as_ref()
                .is_some_and(|(owner, _)| *owner == generation)
        {
            return false;
        }
        self.route_viewport.order_cancellation.borrow_mut().take();
        true
    }

    fn cancel_root_order_read(&self) {
        self.route_viewport.order_read_generation.set(
            self.route_viewport
                .order_read_generation
                .get()
                .wrapping_add(1),
        );
        if let Some((_, cancellation)) = self.route_viewport.order_cancellation.borrow_mut().take()
        {
            cancellation.cancel();
        }
    }

    /// Mounts what `build` makes of `route`, read in `selected`.
    fn replace_mounted_route(
        self: &Rc<Self>,
        route: Route,
        selected: Option<rufin_core::runtime::SelectedLibrary>,
        render_started: RouteTiming,
        build: impl FnOnce(Rc<crate::library::CatalogUi>) -> MountedRoute,
    ) {
        let teardown_started = render_started.as_ref().map(|_| Instant::now());
        let previous = self.begin_mounted_route_replacement();
        let release_ms = teardown_started.map(elapsed_ms);
        let model_started = render_started.as_ref().map(|_| Instant::now());
        let catalog = crate::library::CatalogUi::new(self);
        catalog.refresh_current_route_now_playing_selections(route_current_track(
            self.player_ui.selected_playback().as_deref(),
        ));
        self.route_viewport
            .catalog
            .replace(Some(Rc::clone(&catalog)));
        let view = build(catalog);
        // What a later read of its rows misses reaches the route as any other change.
        for rows in &view.rows {
            let shell = Rc::downgrade(self);
            rows.on_missed(Rc::new(move |missed| {
                if let Some(shell) = shell.upgrade() {
                    shell.apply_to_mounted_route(missed);
                }
            }));
        }
        let model_ms = model_started.map(elapsed_ms);

        let removal_started = render_started.as_ref().map(|_| Instant::now());
        let widget = view.widget();
        // The cover pressed to open a detail page, as it stands, before its page goes.
        let opened_from = (self.route_viewport.pressed_cover.take())
            .filter(|(_, pressed)| pressed.elapsed() < COVER_OPENS_WITHIN)
            .and_then(|(cover, _)| cover.upgrade())
            .filter(|cover| cover.is_mapped() && is_detail(&route))
            .and_then(|cover| {
                let place = cover.compute_bounds(&self.chrome.app_root_overlay)?;
                let picture = gtk::WidgetPaintable::new(Some(&cover)).current_image();
                let pictures = cover_pictures(&cover);
                (!pictures.is_empty()).then_some((pictures, picture, place))
            });
        // Another page, or the cover over it, fades out over this one.
        if previous
            .as_ref()
            .is_some_and(|previous| previous.route != route)
            || self.route_viewport.route_loading.is_visible()
        {
            self.fade_from_shown_route();
        }
        if let Some(previous) = previous {
            if gtk::prelude::RootExt::focus(&self.chrome.window).is_some_and(|focus| {
                focus == *previous.surface.upcast_ref::<gtk::Widget>()
                    || focus.is_ancestor(&previous.surface)
            }) {
                // Clear focus before removal so GTK does not move it into the new page.
                gtk::prelude::RootExt::set_focus(&self.chrome.window, None::<&gtk::Widget>);
            }
            self.route_viewport.route_host.remove(&previous.surface);
            drop(previous);
        }
        let teardown_ms =
            removal_started.map(|started| elapsed_ms(started) + release_ms.unwrap_or(0));
        let mount_started = render_started.as_ref().map(|_| Instant::now());
        let scroll_adjustment = primary_route_scroll_adjustment(&widget);
        let position_key =
            (selected.is_some() && scroll_adjustment.is_some() && remembers_position(&route))
                .then(|| RoutePositionKey::new(route.clone()));
        let restore_position = position_key.as_ref().and_then(|key| {
            self.route_viewport
                .position_memory
                .borrow_mut()
                .restore(key)
        });
        let boundary = route_boundary(widget);
        let ready_view = view.clone();
        let surface = mount_route_surface(
            &boundary,
            scroll_adjustment.as_ref(),
            restore_position,
            view.item_scroll(),
            move || ready_view.resume_initial_demand(),
        );
        self.route_viewport.route_host.add_child(&surface);
        let displaced = self
            .route_viewport
            .mounted_route
            .replace(Some(MountedRouteEntry {
                route: route.clone(),
                selected,
                load_failed: false,
                view: view.clone(),
                surface: surface.clone(),
                position_key,
                scroll_adjustment,
            }));
        debug_assert!(displaced.is_none());
        self.route_viewport.route_host.set_visible_child(&surface);
        self.cancel_route_loading();
        // The cover travels only to a header that shows it too, a mosaic to the same mosaic: a
        // link on a card opens a page with another picture.
        if let Some((pressed, picture, from)) = opened_from
            && let Some(header_cover) =
                descendant_with_class(surface.upcast_ref(), "detail-showcase-cover", 24)
            && {
                let header = cover_pictures(&header_cover);
                header.len() == pressed.len()
                    && header.iter().zip(&pressed).all(|(a, b)| a.same_picture(b))
            }
        {
            self.player_ui.views.fullscreen_player.flight.fly(
                Some(picture),
                Some(from),
                &header_cover,
                None,
                None,
                false,
            );
        }
        self.finish_startup_route();
        if let (Some(render_started), Some(teardown_ms), Some(model_ms), Some(mount_started)) =
            (render_started, teardown_ms, model_ms, mount_started)
        {
            let mount_ms = elapsed_ms(mount_started);
            let total_ms = elapsed_ms(render_started);
            debug!(
                ?route,
                teardown_ms, model_ms, mount_ms, total_ms, "route render timing"
            );
            if total_ms >= SLOW_ROUTE_LOAD_MS {
                warn!(?route, total_ms, "slow route load");
            }
        }
    }

    fn show_route_load_error(
        self: &Rc<Self>,
        route: Route,
        selected: Option<rufin_core::runtime::SelectedLibrary>,
        render_started: RouteTiming,
    ) {
        let resource = "shell/route_error.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            root: gtk::Box,
            message: gtk::Label,
            refresh: gtk::Button,
        });
        if matches!(route, Route::Folders { .. }) {
            message.set_text(&tr(msgid("Couldn't load this folder")));
        }
        // A failed read again keeps what the page shows; one in another library does not.
        let reselected = Changed {
            scope: true,
            ..Changed::default()
        };
        let keep_content = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .is_some_and(|entry| !entry.load_failed)
            && self.mounted_refresh(&route, selected.as_ref(), &reselected)
                == Some(Refresh::Nothing);
        if keep_content {
            self.cancel_route_loading();
            self.control_feedback
                .show_feedback_toast(message.text().to_string());
            return;
        }
        let shell = Rc::downgrade(self);
        let reload: MountedRouteResume = Rc::new(move || {
            if let Some(shell) = shell.upgrade() {
                shell.replace_current_route_when_ready();
            }
        });
        let clicked = Rc::clone(&reload);
        refresh.connect_clicked(move |_| clicked());
        self.replace_mounted_route(route, selected, render_started, move |_| {
            MountedRoute::static_widget(root.upcast()).with_catalog_refresh(reload)
        });
        if let Some(entry) = self.route_viewport.mounted_route.borrow_mut().as_mut() {
            entry.load_failed = true;
        }
    }

    /// The page before stays while the next is read; the cover shows only once that takes long.
    fn show_route_loading(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let delay = glib::timeout_add_local_once(
            std::time::Duration::from_millis(ROUTE_LOADING_DELAY_MS),
            move || {
                let Some(shell) = weak.upgrade() else { return };
                shell.route_viewport.loading_delay.take();
                let home = *shell.navigation.routes.borrow().current() == Route::Home;
                shell.route_viewport.route_placeholder.set_cards(home);
                let cover = &shell.route_viewport.route_loading;
                cover.set_visible(true);
                crate::player::fullscreen::arrive(cover, "arriving");
            },
        );
        if let Some(pending) = self.route_viewport.loading_delay.replace(Some(delay)) {
            pending.remove();
        }
    }

    fn cancel_route_loading(&self) {
        if let Some(pending) = self.route_viewport.loading_delay.take() {
            pending.remove();
        }
        self.route_viewport.route_loading.set_visible(false);
    }

    /// Takes a picture of the main area as it is and fades it out over what comes next.
    fn fade_from_shown_route(&self) {
        let viewport = &self.route_viewport;
        let Some(well) = viewport.fade.parent() else {
            return;
        };
        if !well.is_mapped() || !well.settings().is_gtk_enable_animations() {
            return;
        }
        if let Some(fading) = viewport.fading.take() {
            fading.skip();
        }
        let shown = gtk::WidgetPaintable::new(Some(&well)).current_image();
        viewport.fade.set_paintable(Some(&shown));
        viewport.fade.set_opacity(1.0);
        viewport.fade.set_visible(true);
        let picture = viewport.fade.downgrade();
        let fading = adw::TimedAnimation::new(
            &viewport.fade,
            1.0,
            0.0,
            ROUTE_FADE_MS,
            adw::CallbackAnimationTarget::new(move |opacity| {
                if let Some(picture) = picture.upgrade() {
                    picture.set_opacity(opacity);
                }
            }),
        );
        fading.set_easing(adw::Easing::EaseOutCubic);
        let picture = viewport.fade.downgrade();
        fading.connect_done(move |_| {
            if let Some(picture) = picture.upgrade() {
                picture.set_visible(false);
                picture.set_paintable(None::<&gtk::gdk::Paintable>);
            }
        });
        // It starts once the new page has drawn its first frame, as a cover's flight to its
        // header does: a page that takes long to mount and to lay out would otherwise have
        // faded before it could be seen.
        let start = fading.clone();
        let drawn = Cell::new(false);
        well.add_tick_callback(move |_, _| {
            if !drawn.replace(true) {
                return glib::ControlFlow::Continue;
            }
            if start.state() == adw::AnimationState::Idle {
                start.play();
            }
            glib::ControlFlow::Break
        });
        viewport.fading.replace(Some(fading));
    }

    pub(crate) fn reconcile_mounted_route(&self) {
        if let Some(view) = self
            .route_viewport
            .mounted_route
            .borrow()
            .as_ref()
            .map(|entry| entry.view.clone())
        {
            view.resume();
        }
    }

    pub(crate) fn has_active_mounted_route(&self) -> bool {
        self.route_viewport.mounted_route.borrow().is_some()
    }

    fn begin_mounted_route_replacement(&self) -> Option<MountedRouteEntry> {
        let previous = self.route_viewport.mounted_route.borrow_mut().take();
        if let Some(previous) = previous.as_ref()
            && let (Some(key), Some(adjustment)) = (
                previous.position_key.as_ref(),
                previous.scroll_adjustment.as_ref(),
            )
        {
            self.route_viewport.position_memory.borrow_mut().record(
                key.clone(),
                RoutePosition::capture(adjustment, previous.view.item_scroll().as_ref()),
            );
        }
        self.clear_current_route_selections();
        previous
    }

    fn clear_current_route_selections(&self) {
        self.route_viewport.catalog.borrow_mut().take();
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}
