//! Multi-platform Leaderboards (`排行榜`, `Route::Charts`) and Playlist Square
//! (`歌单广场`, `Route::DiscoverPlaylists`) powered by `musid-dli` and Musid's LX custom sources.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use localization::tr;
use rufin_core::playback::{PlayRequest, QueuePlacement};
use rufin_core::settings::presentation::format_duration;
use sources::{MusidBrowseTrack, MusidChartSummary, MusidPlaylistSummary, MusidProviderInfo};

use crate::library::CatalogUi;
use crate::library::route_layout::{PRIMARY_ROUTE_HORIZONTAL_INSET, ROUTE_TOP_MARGIN};
use crate::preferences::preferences::present_lx_sources_preferences_dialog;
use crate::shell::shell::Shell;
use crate::widgets::artwork::ArtworkTile;
use crate::widgets::library_fields::opaque_artwork;
use crate::widgets::mounted_route::{MountedRoute, MountedRouteSearchTarget};

const PLAYLIST_PAGE_SIZE: u32 = 24;
const PLAYLIST_COVER_SIZE: i32 = 152;
const DETAIL_COVER_SIZE: i32 = 112;
const TRACK_COVER_SIZE: i32 = 42;
const MAX_CATEGORY_CHIPS: usize = 18;

fn format_play_count(count: u64) -> String {
    if count >= 100_000_000 {
        format!("{:.1}亿", count as f64 / 100_000_000.0)
    } else if count >= 10_000 {
        format!("{:.1}万", count as f64 / 10_000.0)
    } else {
        count.to_string()
    }
}

fn build_lx_status_button(shell: &Rc<Shell>) -> (gtk::Button, Rc<dyn Fn()>) {
    let button = gtk::Button::builder().valign(gtk::Align::Center).build();
    button.add_css_class("flat");
    button.add_css_class("musid-lx-status-pill");

    let refresh: Rc<dyn Fn()> = {
        let source = shell.products.source.clone();
        let btn_weak = button.downgrade();
        Rc::new(move || {
            let source = source.clone();
            let btn_weak = btn_weak.clone();
            // The state is read off the main thread: the first read probes `node` and each
            // rereads the VoiceFox folder.
            glib::spawn_future_local(async move {
                let state = source.musid_lx_state_async().await;
                let Some(btn) = btn_weak.upgrade() else {
                    return;
                };
                let active_count = state.scripts.iter().filter(|s| s.enabled).count();
                let text = if active_count > 0 {
                    format!("{}: {active_count}", tr("LX Music Sources"))
                } else {
                    format!("{} · {}", tr("LX Music Sources"), tr("Configure"))
                };
                btn.set_label(&text);
            });
        })
    };
    refresh();

    let weak_shell = Rc::downgrade(shell);
    let refresh_after_dialog = Rc::clone(&refresh);
    button.connect_clicked(move |_| {
        let Some(shell) = weak_shell.upgrade() else {
            return;
        };
        present_lx_sources_preferences_dialog(&shell);
        if let Some(dialog) = shell.preferences.active_dialog() {
            let refresh_after_dialog = Rc::clone(&refresh_after_dialog);
            dialog.connect_closed(move |_| refresh_after_dialog());
        }
    });

    (button, refresh)
}

fn play_browse_tracks(shell: &Shell, tracks: &[MusidBrowseTrack], placement: QueuePlacement) {
    if tracks.is_empty() {
        return;
    }
    let uris: Vec<String> = tracks.iter().map(|t| t.media_uri.clone()).collect();
    shell
        .products
        .playback
        .play_selection(PlayRequest::uris(uris, placement));
}

fn build_track_row_widget(
    shell: &Shell,
    track: &MusidBrowseTrack,
    show_rank: bool,
) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::builder().activatable(true).build();
    let hbox = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .valign(gtk::Align::Center)
        .build();

    let rank_label = gtk::Label::builder()
        .label(track.rank.to_string())
        .width_chars(3)
        .xalign(1.0)
        .valign(gtk::Align::Center)
        .build();
    if show_rank && track.rank <= 3 {
        rank_label.add_css_class("musid-rank-top");
    } else {
        rank_label.add_css_class("musid-rank-normal");
    }
    hbox.append(&rank_label);

    let cover = ArtworkTile::new(TRACK_COVER_SIZE);
    shell.artwork.bind_artwork_tile(
        &cover,
        opaque_artwork(track.artwork_binding.as_deref()),
        TRACK_COVER_SIZE,
    );
    hbox.append(&cover.widget());

    let text_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let title_label = gtk::Label::builder()
        .label(&track.title)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    title_label.add_css_class("heading");
    let subtitle_text = match (
        track.artist.trim().is_empty(),
        track.album.trim().is_empty(),
    ) {
        (false, false) => format!("{} · {}", track.artist, track.album),
        (false, true) => track.artist.clone(),
        (true, false) => track.album.clone(),
        (true, true) => String::new(),
    };
    let subtitle_label = gtk::Label::builder()
        .label(&subtitle_text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .visible(!subtitle_text.is_empty())
        .build();
    subtitle_label.add_css_class("dim-label");
    subtitle_label.add_css_class("caption");
    text_col.append(&title_label);
    text_col.append(&subtitle_label);
    hbox.append(&text_col);

    if !track.format_badge.is_empty() {
        let badge = gtk::Label::builder()
            .label(&track.format_badge)
            .valign(gtk::Align::Center)
            .build();
        badge.add_css_class("musid-format-chip");
        hbox.append(&badge);
    }

    let dur_text = if track.duration_millis > 0 {
        format_duration((track.duration_millis / 1000) as u32)
    } else {
        String::from("--:--")
    };
    let dur_label = gtk::Label::builder()
        .label(&dur_text)
        .width_chars(5)
        .xalign(1.0)
        .valign(gtk::Align::Center)
        .build();
    dur_label.add_css_class("dim-label");
    dur_label.add_css_class("tabular-numeric");
    hbox.append(&dur_label);

    row.set_child(Some(&hbox));
    row
}

impl CatalogUi {
    /// VoiceFox-style Multi-Platform Leaderboards (`排行榜`, `Route::Charts`).
    pub fn musid_charts_route(self: &Rc<Self>) -> MountedRoute {
        let shell = Rc::clone(self.shell());
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(ROUTE_TOP_MARGIN)
            .margin_bottom(16)
            .margin_start(PRIMARY_ROUTE_HORIZONTAL_INSET)
            .margin_end(PRIMARY_ROUTE_HORIZONTAL_INSET)
            .hexpand(true)
            .vexpand(true)
            .build();

        let top_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        let page_title = gtk::Label::builder()
            .label(tr("Charts"))
            .xalign(0.0)
            .hexpand(true)
            .build();
        page_title.add_css_class("title-2");
        let (lx_btn, refresh_lx) = build_lx_status_button(&shell);
        top_row.append(&page_title);
        top_row.append(&lx_btn);
        root.append(&top_row);

        let providers: Vec<MusidProviderInfo> = shell
            .products
            .source
            .musid_providers()
            .into_iter()
            .filter(|p| p.supports_charts)
            .collect();

        let provider_wrap = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();
        root.append(&provider_wrap);

        let split = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(14)
            .hexpand(true)
            .vexpand(true)
            .build();

        let left_frame = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(248)
            .vexpand(true)
            .build();
        left_frame.add_css_class("musid-discover-surface");

        let board_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let board_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .build();
        board_list.add_css_class("musid-board-list");
        board_scroller.set_child(Some(&board_list));
        left_frame.append(&board_scroller);
        split.append(&left_frame);

        let right_frame = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .vexpand(true)
            .build();
        right_frame.add_css_class("musid-discover-surface");

        let board_header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .margin_top(14)
            .margin_start(16)
            .margin_end(16)
            .build();
        let board_titles = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let board_title_lbl = gtk::Label::builder()
            .label(tr("Loading charts..."))
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        board_title_lbl.add_css_class("title-3");
        let board_sub_lbl = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        board_sub_lbl.add_css_class("dim-label");
        board_sub_lbl.add_css_class("caption");
        board_titles.append(&board_title_lbl);
        board_titles.append(&board_sub_lbl);
        board_header.append(&board_titles);

        let play_all_btn = gtk::Button::builder()
            .label(tr("Play All"))
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        play_all_btn.add_css_class("suggested-action");
        play_all_btn.add_css_class("pill");

        let queue_all_btn = gtk::Button::builder()
            .label(tr("Add to Queue"))
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        queue_all_btn.add_css_class("pill");

        let save_board_btn = gtk::Button::builder()
            .label(tr("Save to Playlists"))
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        save_board_btn.add_css_class("pill");

        board_header.append(&play_all_btn);
        board_header.append(&queue_all_btn);
        board_header.append(&save_board_btn);
        right_frame.append(&board_header);

        let track_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(10)
            .build();
        let track_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .build();
        track_list.add_css_class("musid-track-list");
        track_scroller.set_child(Some(&track_list));
        right_frame.append(&track_scroller);
        split.append(&right_frame);
        root.append(&split);

        let boards_state: Rc<RefCell<Vec<MusidChartSummary>>> = Rc::new(RefCell::new(Vec::new()));
        let active_chart: Rc<RefCell<Option<MusidChartSummary>>> = Rc::new(RefCell::new(None));
        let tracks_state: Rc<RefCell<Vec<MusidBrowseTrack>>> = Rc::new(RefCell::new(Vec::new()));
        let board_gen = Rc::new(Cell::new(0u64));
        let track_gen = Rc::new(Cell::new(0u64));

        {
            let weak_shell = Rc::downgrade(&shell);
            let tracks_state = Rc::clone(&tracks_state);
            play_all_btn.connect_clicked(move |_| {
                if let Some(shell) = weak_shell.upgrade() {
                    play_browse_tracks(
                        &shell,
                        &tracks_state.borrow(),
                        QueuePlacement::Replace { anchor_index: 0 },
                    );
                }
            });
        }
        {
            let weak_shell = Rc::downgrade(&shell);
            let tracks_state = Rc::clone(&tracks_state);
            queue_all_btn.connect_clicked(move |_| {
                if let Some(shell) = weak_shell.upgrade() {
                    play_browse_tracks(&shell, &tracks_state.borrow(), QueuePlacement::End);
                    shell
                        .control_feedback
                        .show_feedback_toast(tr("Added to queue"));
                }
            });
        }
        {
            let weak_shell = Rc::downgrade(&shell);
            let active_chart = Rc::clone(&active_chart);
            save_board_btn.connect_clicked(move |btn| {
                let Some(shell) = weak_shell.upgrade() else {
                    return;
                };
                let Some(chart) = active_chart.borrow().clone() else {
                    return;
                };
                btn.set_sensitive(false);
                let btn_ref = btn.clone();
                let source = shell.products.source.clone();
                let weak_shell = Rc::downgrade(&shell);
                glib::spawn_future_local(async move {
                    match source
                        .musid_chart_tracks(
                            chart.provider_id,
                            chart.chart_id,
                            Some(chart.title.clone()),
                        )
                        .await
                    {
                        Ok(_) => {
                            if let Some(shell) = weak_shell.upgrade() {
                                shell
                                    .control_feedback
                                    .show_feedback_toast(tr("Saved to Playlists"));
                            }
                        }
                        Err(err) => {
                            if let Some(shell) = weak_shell.upgrade() {
                                shell.control_feedback.show_feedback_toast(err.to_string());
                            }
                        }
                    }
                    btn_ref.set_sensitive(true);
                });
            });
        }
        {
            let weak_shell = Rc::downgrade(&shell);
            let tracks_state = Rc::clone(&tracks_state);
            track_list.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                if let Some(shell) = weak_shell.upgrade() {
                    play_browse_tracks(
                        &shell,
                        &tracks_state.borrow(),
                        QueuePlacement::Replace {
                            anchor_index: idx as usize,
                        },
                    );
                }
            });
        }

        let load_chart_tracks: Rc<dyn Fn(MusidChartSummary)> = {
            let weak_shell = Rc::downgrade(&shell);
            let track_list_weak = track_list.downgrade();
            let title_weak = board_title_lbl.downgrade();
            let sub_weak = board_sub_lbl.downgrade();
            let play_weak = play_all_btn.downgrade();
            let queue_weak = queue_all_btn.downgrade();
            let save_weak = save_board_btn.downgrade();
            let tracks_state = Rc::clone(&tracks_state);
            let active_chart = Rc::clone(&active_chart);
            let track_gen = Rc::clone(&track_gen);

            Rc::new(move |chart: MusidChartSummary| {
                let Some(shell) = weak_shell.upgrade() else {
                    return;
                };
                let next_gen = track_gen.get().wrapping_add(1);
                track_gen.set(next_gen);
                *active_chart.borrow_mut() = Some(chart.clone());
                tracks_state.borrow_mut().clear();

                if let Some(lbl) = title_weak.upgrade() {
                    lbl.set_label(&chart.title);
                }
                if let Some(sub) = sub_weak.upgrade() {
                    sub.set_label(&tr("Loading tracks..."));
                }
                for btn in [
                    play_weak.upgrade(),
                    queue_weak.upgrade(),
                    save_weak.upgrade(),
                ]
                .into_iter()
                .flatten()
                {
                    btn.set_sensitive(false);
                }
                if let Some(list) = track_list_weak.upgrade() {
                    while let Some(child) = list.first_child() {
                        list.remove(&child);
                    }
                }

                let source = shell.products.source.clone();
                let weak_shell = Rc::downgrade(&shell);
                let track_list_weak = track_list_weak.clone();
                let sub_weak = sub_weak.clone();
                let play_weak = play_weak.clone();
                let queue_weak = queue_weak.clone();
                let save_weak = save_weak.clone();
                let tracks_state = Rc::clone(&tracks_state);
                let track_gen = Rc::clone(&track_gen);

                glib::spawn_future_local(async move {
                    let res = source
                        .musid_chart_tracks(chart.provider_id.clone(), chart.chart_id.clone(), None)
                        .await;
                    if track_gen.get() != next_gen {
                        return;
                    }
                    let Some(shell) = weak_shell.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(rows) => {
                            if let Some(list) = track_list_weak.upgrade() {
                                while let Some(child) = list.first_child() {
                                    list.remove(&child);
                                }
                                for row in &rows {
                                    list.append(&build_track_row_widget(&shell, row, true));
                                }
                            }
                            let has_tracks = !rows.is_empty();
                            if let Some(sub) = sub_weak.upgrade() {
                                let cadence = chart
                                    .updated_description
                                    .as_deref()
                                    .or(chart.description.as_deref())
                                    .unwrap_or("");
                                let count_text = localization::track_count_text(rows.len() as u64);
                                if cadence.is_empty() {
                                    sub.set_label(&count_text);
                                } else {
                                    sub.set_label(&format!("{count_text} · {cadence}"));
                                }
                            }
                            for btn in [
                                play_weak.upgrade(),
                                queue_weak.upgrade(),
                                save_weak.upgrade(),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                btn.set_sensitive(has_tracks);
                            }
                            *tracks_state.borrow_mut() = rows;
                        }
                        Err(err) => {
                            if let Some(sub) = sub_weak.upgrade() {
                                sub.set_label(&err.to_string());
                            }
                        }
                    }
                });
            })
        };

        {
            let boards_state = Rc::clone(&boards_state);
            let load_chart_tracks = Rc::clone(&load_chart_tracks);
            board_list.connect_row_selected(move |_, row| {
                let Some(row) = row else {
                    return;
                };
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let chosen = boards_state.borrow().get(idx as usize).cloned();
                if let Some(chart) = chosen {
                    load_chart_tracks(chart);
                }
            });
        }

        let load_provider_boards: Rc<dyn Fn(String)> = {
            let weak_shell = Rc::downgrade(&shell);
            let board_list_weak = board_list.downgrade();
            let track_list_weak = track_list.downgrade();
            let title_weak = board_title_lbl.downgrade();
            let sub_weak = board_sub_lbl.downgrade();
            let play_weak = play_all_btn.downgrade();
            let queue_weak = queue_all_btn.downgrade();
            let save_weak = save_board_btn.downgrade();
            let boards_state = Rc::clone(&boards_state);
            let active_chart = Rc::clone(&active_chart);
            let tracks_state = Rc::clone(&tracks_state);
            let board_gen = Rc::clone(&board_gen);
            let track_gen = Rc::clone(&track_gen);

            Rc::new(move |provider_id: String| {
                let Some(shell) = weak_shell.upgrade() else {
                    return;
                };
                let next_gen = board_gen.get().wrapping_add(1);
                board_gen.set(next_gen);
                boards_state.borrow_mut().clear();

                // The platform's charts no longer stand: their tracks go, a load of them still
                // on its way lands on nothing, and the buttons wait for a chart's tracks.
                track_gen.set(track_gen.get().wrapping_add(1));
                active_chart.borrow_mut().take();
                tracks_state.borrow_mut().clear();
                for btn in [
                    play_weak.upgrade(),
                    queue_weak.upgrade(),
                    save_weak.upgrade(),
                ]
                .into_iter()
                .flatten()
                {
                    btn.set_sensitive(false);
                }

                if let Some(list) = board_list_weak.upgrade() {
                    while let Some(child) = list.first_child() {
                        list.remove(&child);
                    }
                }
                if let Some(list) = track_list_weak.upgrade() {
                    while let Some(child) = list.first_child() {
                        list.remove(&child);
                    }
                }
                if let Some(lbl) = title_weak.upgrade() {
                    lbl.set_label(&tr("Loading charts..."));
                }
                if let Some(sub) = sub_weak.upgrade() {
                    sub.set_label("");
                }

                let source = shell.products.source.clone();
                let board_list_weak = board_list_weak.clone();
                let title_weak = title_weak.clone();
                let sub_weak = sub_weak.clone();
                let boards_state = Rc::clone(&boards_state);
                let board_gen = Rc::clone(&board_gen);

                glib::spawn_future_local(async move {
                    let res = source.musid_list_charts(provider_id).await;
                    if board_gen.get() != next_gen {
                        return;
                    }
                    match res {
                        Ok(charts) => {
                            if let Some(list) = board_list_weak.upgrade() {
                                while let Some(child) = list.first_child() {
                                    list.remove(&child);
                                }
                                for chart in &charts {
                                    let row = gtk::ListBoxRow::new();
                                    let vbox = gtk::Box::builder()
                                        .orientation(gtk::Orientation::Vertical)
                                        .spacing(2)
                                        .build();
                                    let t = gtk::Label::builder()
                                        .label(&chart.title)
                                        .xalign(0.0)
                                        .ellipsize(gtk::pango::EllipsizeMode::End)
                                        .build();
                                    vbox.append(&t);
                                    if let Some(cadence) = chart
                                        .updated_description
                                        .as_deref()
                                        .filter(|s| !s.is_empty())
                                    {
                                        let s = gtk::Label::builder()
                                            .label(cadence)
                                            .xalign(0.0)
                                            .ellipsize(gtk::pango::EllipsizeMode::End)
                                            .build();
                                        s.add_css_class("dim-label");
                                        s.add_css_class("caption");
                                        vbox.append(&s);
                                    }
                                    row.set_child(Some(&vbox));
                                    list.append(&row);
                                }
                                *boards_state.borrow_mut() = charts;
                                if let Some(first_row) = list.row_at_index(0) {
                                    list.select_row(Some(&first_row));
                                } else if let Some(lbl) = title_weak.upgrade() {
                                    lbl.set_label(&tr("Nothing here yet"));
                                }
                            }
                        }
                        Err(err) => {
                            if let Some(lbl) = title_weak.upgrade() {
                                lbl.set_label(&tr("Could not load charts"));
                            }
                            if let Some(sub) = sub_weak.upgrade() {
                                sub.set_label(&err.to_string());
                            }
                        }
                    }
                });
            })
        };

        let mut first_group: Option<gtk::ToggleButton> = None;
        for (idx, provider) in providers.iter().enumerate() {
            let btn = gtk::ToggleButton::builder()
                .label(tr(&provider.name))
                .build();
            btn.add_css_class("flat");
            btn.add_css_class("musid-chip-button");
            if let Some(ref leader) = first_group {
                btn.set_group(Some(leader));
            } else {
                first_group = Some(btn.clone());
            }
            let pid = provider.id.clone();
            let loader = Rc::clone(&load_provider_boards);
            btn.connect_toggled(move |toggle| {
                if toggle.is_active() {
                    loader(pid.clone());
                }
            });
            provider_wrap.append(&btn);
            if idx == 0 {
                btn.set_active(true);
            }
        }

        MountedRoute::new(root.upcast(), Rc::new(|| {}))
            .with_catalog_refresh(Rc::new(move || refresh_lx()))
    }

    /// VoiceFox-style Multi-Platform Playlist Square (`歌单广场`, `Route::DiscoverPlaylists`).
    pub fn musid_discover_playlists_route(self: &Rc<Self>) -> MountedRoute {
        let shell = Rc::clone(self.shell());
        let nav = adw::NavigationView::new();
        nav.set_hexpand(true);
        nav.set_vexpand(true);

        let square_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(ROUTE_TOP_MARGIN)
            .margin_bottom(16)
            .margin_start(PRIMARY_ROUTE_HORIZONTAL_INSET)
            .margin_end(PRIMARY_ROUTE_HORIZONTAL_INSET)
            .hexpand(true)
            .vexpand(true)
            .build();

        let top_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        let page_title = gtk::Label::builder()
            .label(tr("Playlist Square"))
            .xalign(0.0)
            .hexpand(true)
            .build();
        page_title.add_css_class("title-2");

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(tr("Search playlists..."))
            .width_chars(24)
            .valign(gtk::Align::Center)
            .build();
        crate::widgets::controls::configure_search_entry(&search_entry);

        let (lx_btn, refresh_lx) = build_lx_status_button(&shell);
        top_row.append(&page_title);
        top_row.append(&search_entry);
        top_row.append(&lx_btn);
        square_box.append(&top_row);

        let providers: Vec<MusidProviderInfo> = shell
            .products
            .source
            .musid_providers()
            .into_iter()
            .filter(|p| p.supports_playlists)
            .collect();

        let provider_wrap = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();
        square_box.append(&provider_wrap);

        let category_wrap = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();
        square_box.append(&category_wrap);

        let grid_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .build();
        let grid_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .build();
        let status_label = gtk::Label::builder()
            .label(tr("Loading playlists..."))
            .xalign(0.0)
            .margin_top(6)
            .build();
        status_label.add_css_class("dim-label");

        let flowbox = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(8)
            .column_spacing(12)
            .row_spacing(14)
            .valign(gtk::Align::Start)
            .build();
        flowbox.add_css_class("musid-playlist-grid");

        let load_more_btn = gtk::Button::builder()
            .label(tr("Load More"))
            .halign(gtk::Align::Center)
            .margin_top(4)
            .margin_bottom(12)
            .visible(false)
            .build();
        load_more_btn.add_css_class("pill");

        grid_col.append(&status_label);
        grid_col.append(&flowbox);
        grid_col.append(&load_more_btn);
        grid_scroller.set_child(Some(&grid_col));
        square_box.append(&grid_scroller);

        let root_page = adw::NavigationPage::new(&square_box, &tr("Playlist Square"));
        nav.add(&root_page);

        let current_provider = Rc::new(RefCell::new(
            providers
                .first()
                .map_or_else(|| "netease".to_owned(), |p| p.id.clone()),
        ));
        let current_category = Rc::new(RefCell::new(String::new()));
        let current_keyword = Rc::new(RefCell::new(String::new()));
        let current_page = Rc::new(Cell::new(1u32));
        let cards_state: Rc<RefCell<Vec<MusidPlaylistSummary>>> = Rc::new(RefCell::new(Vec::new()));
        let list_gen = Rc::new(Cell::new(0u64));
        let cat_gen = Rc::new(Cell::new(0u64));

        let open_playlist_detail: Rc<dyn Fn(MusidPlaylistSummary)> = {
            let weak_shell = Rc::downgrade(&shell);
            let nav_weak = nav.downgrade();
            Rc::new(move |playlist: MusidPlaylistSummary| {
                let (Some(shell), Some(nav)) = (weak_shell.upgrade(), nav_weak.upgrade()) else {
                    return;
                };
                let detail_box = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(12)
                    .margin_top(ROUTE_TOP_MARGIN)
                    .margin_bottom(16)
                    .margin_start(PRIMARY_ROUTE_HORIZONTAL_INSET)
                    .margin_end(PRIMARY_ROUTE_HORIZONTAL_INSET)
                    .hexpand(true)
                    .vexpand(true)
                    .build();

                let hero = gtk::Box::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(16)
                    .margin_top(4)
                    .build();

                let back_btn = gtk::Button::builder()
                    .icon_name("rufin-go-previous-symbolic")
                    .tooltip_text(tr("Back"))
                    .valign(gtk::Align::Start)
                    .build();
                back_btn.add_css_class("circular");
                {
                    let nav_back = nav.downgrade();
                    back_btn.connect_clicked(move |_| {
                        if let Some(nav) = nav_back.upgrade() {
                            nav.pop();
                        }
                    });
                }
                hero.append(&back_btn);

                let cover = ArtworkTile::new(DETAIL_COVER_SIZE);
                shell.artwork.bind_artwork_tile(
                    &cover,
                    opaque_artwork(playlist.artwork_binding.as_deref()),
                    DETAIL_COVER_SIZE,
                );
                hero.append(&cover.widget());

                let meta_col = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(6)
                    .hexpand(true)
                    .valign(gtk::Align::Center)
                    .build();
                let title_lbl = gtk::Label::builder()
                    .label(&playlist.title)
                    .xalign(0.0)
                    .wrap(true)
                    .lines(2)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                title_lbl.add_css_class("title-2");
                meta_col.append(&title_lbl);

                let sub_lbl = gtk::Label::builder()
                    .label(tr("Loading tracks..."))
                    .xalign(0.0)
                    .wrap(true)
                    .lines(2)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                sub_lbl.add_css_class("dim-label");
                meta_col.append(&sub_lbl);

                let btn_row = gtk::Box::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(8)
                    .margin_top(4)
                    .build();
                let play_btn = gtk::Button::builder()
                    .label(tr("Play All"))
                    .sensitive(false)
                    .build();
                play_btn.add_css_class("suggested-action");
                play_btn.add_css_class("pill");

                let queue_btn = gtk::Button::builder()
                    .label(tr("Add to Queue"))
                    .sensitive(false)
                    .build();
                queue_btn.add_css_class("pill");

                let save_btn = gtk::Button::builder()
                    .label(tr("Save to Playlists"))
                    .sensitive(false)
                    .build();
                save_btn.add_css_class("pill");

                btn_row.append(&play_btn);
                btn_row.append(&queue_btn);
                btn_row.append(&save_btn);
                meta_col.append(&btn_row);
                hero.append(&meta_col);
                detail_box.append(&hero);

                let surface = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .hexpand(true)
                    .vexpand(true)
                    .build();
                surface.add_css_class("musid-discover-surface");
                let scroller = gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .hexpand(true)
                    .vexpand(true)
                    .margin_top(6)
                    .margin_bottom(6)
                    .margin_start(6)
                    .margin_end(6)
                    .build();
                let track_list = gtk::ListBox::builder()
                    .selection_mode(gtk::SelectionMode::None)
                    .activate_on_single_click(true)
                    .build();
                track_list.add_css_class("musid-track-list");
                scroller.set_child(Some(&track_list));
                surface.append(&scroller);
                detail_box.append(&surface);

                let detail_page = adw::NavigationPage::new(&detail_box, &playlist.title);
                nav.push(&detail_page);

                let detail_tracks: Rc<RefCell<Vec<MusidBrowseTrack>>> =
                    Rc::new(RefCell::new(Vec::new()));
                {
                    let weak_shell = Rc::downgrade(&shell);
                    let detail_tracks = Rc::clone(&detail_tracks);
                    play_btn.connect_clicked(move |_| {
                        if let Some(shell) = weak_shell.upgrade() {
                            play_browse_tracks(
                                &shell,
                                &detail_tracks.borrow(),
                                QueuePlacement::Replace { anchor_index: 0 },
                            );
                        }
                    });
                }
                {
                    let weak_shell = Rc::downgrade(&shell);
                    let detail_tracks = Rc::clone(&detail_tracks);
                    queue_btn.connect_clicked(move |_| {
                        if let Some(shell) = weak_shell.upgrade() {
                            play_browse_tracks(
                                &shell,
                                &detail_tracks.borrow(),
                                QueuePlacement::End,
                            );
                            shell
                                .control_feedback
                                .show_feedback_toast(tr("Added to queue"));
                        }
                    });
                }
                {
                    let weak_shell = Rc::downgrade(&shell);
                    let pl = playlist.clone();
                    save_btn.connect_clicked(move |btn| {
                        let Some(shell) = weak_shell.upgrade() else {
                            return;
                        };
                        btn.set_sensitive(false);
                        let btn_ref = btn.clone();
                        let source = shell.products.source.clone();
                        let weak_shell = Rc::downgrade(&shell);
                        let pid = pl.provider_id.clone();
                        let pl_id = pl.playlist_id.clone();
                        let title = pl.title.clone();
                        let cover_url = pl.artwork_url.clone();
                        glib::spawn_future_local(async move {
                            match source
                                .musid_playlist_tracks(pid, pl_id, Some(title), cover_url)
                                .await
                            {
                                Ok(_) => {
                                    if let Some(shell) = weak_shell.upgrade() {
                                        shell
                                            .control_feedback
                                            .show_feedback_toast(tr("Saved to Playlists"));
                                    }
                                }
                                Err(err) => {
                                    if let Some(shell) = weak_shell.upgrade() {
                                        shell.control_feedback.show_feedback_toast(err.to_string());
                                    }
                                }
                            }
                            btn_ref.set_sensitive(true);
                        });
                    });
                }
                {
                    let weak_shell = Rc::downgrade(&shell);
                    let detail_tracks = Rc::clone(&detail_tracks);
                    track_list.connect_row_activated(move |_, row| {
                        let idx = row.index();
                        if idx < 0 {
                            return;
                        }
                        if let Some(shell) = weak_shell.upgrade() {
                            play_browse_tracks(
                                &shell,
                                &detail_tracks.borrow(),
                                QueuePlacement::Replace {
                                    anchor_index: idx as usize,
                                },
                            );
                        }
                    });
                }

                let source = shell.products.source.clone();
                let weak_shell = Rc::downgrade(&shell);
                let list_weak = track_list.downgrade();
                let sub_weak = sub_lbl.downgrade();
                let play_weak = play_btn.downgrade();
                let queue_weak = queue_btn.downgrade();
                let save_weak = save_btn.downgrade();
                glib::spawn_future_local(async move {
                    match source
                        .musid_playlist_tracks(
                            playlist.provider_id.clone(),
                            playlist.playlist_id.clone(),
                            None,
                            None,
                        )
                        .await
                    {
                        Ok(rows) => {
                            let Some(shell) = weak_shell.upgrade() else {
                                return;
                            };
                            if let Some(list) = list_weak.upgrade() {
                                for row in &rows {
                                    list.append(&build_track_row_widget(&shell, row, false));
                                }
                            }
                            let has = !rows.is_empty();
                            if let Some(sub) = sub_weak.upgrade() {
                                let mut parts =
                                    vec![localization::track_count_text(rows.len() as u64)];
                                if let Some(ref creator) = playlist.creator {
                                    parts.push(creator.clone());
                                }
                                if let Some(plays) = playlist.play_count.filter(|c| *c > 0) {
                                    parts.push(format_play_count(plays));
                                }
                                if let Some(ref desc) = playlist.description {
                                    parts.push(desc.replace('\n', " "));
                                }
                                sub.set_label(&parts.join(" · "));
                            }
                            for btn in [
                                play_weak.upgrade(),
                                queue_weak.upgrade(),
                                save_weak.upgrade(),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                btn.set_sensitive(has);
                            }
                            *detail_tracks.borrow_mut() = rows;
                        }
                        Err(err) => {
                            if let Some(sub) = sub_weak.upgrade() {
                                sub.set_label(&err.to_string());
                            }
                        }
                    }
                });
            })
        };

        {
            let cards_state = Rc::clone(&cards_state);
            let open_detail = Rc::clone(&open_playlist_detail);
            flowbox.connect_child_activated(move |_, child| {
                let idx = child.index();
                if idx < 0 {
                    return;
                }
                let chosen = cards_state.borrow().get(idx as usize).cloned();
                if let Some(pl) = chosen {
                    open_detail(pl);
                }
            });
        }

        let load_playlists: Rc<dyn Fn(bool)> = {
            let weak_shell = Rc::downgrade(&shell);
            let flow_weak = flowbox.downgrade();
            let status_weak = status_label.downgrade();
            let more_weak = load_more_btn.downgrade();
            let current_provider = Rc::clone(&current_provider);
            let current_category = Rc::clone(&current_category);
            let current_keyword = Rc::clone(&current_keyword);
            let current_page = Rc::clone(&current_page);
            let cards_state = Rc::clone(&cards_state);
            let list_gen = Rc::clone(&list_gen);

            Rc::new(move |append: bool| {
                let Some(shell) = weak_shell.upgrade() else {
                    return;
                };
                let next_gen = list_gen.get().wrapping_add(1);
                list_gen.set(next_gen);

                let page = if append {
                    current_page.get().saturating_add(1)
                } else {
                    current_page.set(1);
                    cards_state.borrow_mut().clear();
                    if let Some(flow) = flow_weak.upgrade() {
                        while let Some(child) = flow.first_child() {
                            flow.remove(&child);
                        }
                    }
                    1
                };

                if let Some(status) = status_weak.upgrade() {
                    status.set_visible(true);
                    status.set_label(&tr("Loading playlists..."));
                }
                if let Some(more) = more_weak.upgrade() {
                    more.set_sensitive(false);
                }

                let provider_id = current_provider.borrow().clone();
                let category = current_category.borrow().clone();
                let keyword = current_keyword.borrow().clone();
                let source = shell.products.source.clone();
                let weak_shell = Rc::downgrade(&shell);
                let flow_weak = flow_weak.clone();
                let status_weak = status_weak.clone();
                let more_weak = more_weak.clone();
                let current_page = Rc::clone(&current_page);
                let cards_state = Rc::clone(&cards_state);
                let list_gen = Rc::clone(&list_gen);

                glib::spawn_future_local(async move {
                    let res = source
                        .musid_browse_playlists(
                            provider_id,
                            category,
                            keyword,
                            page,
                            PLAYLIST_PAGE_SIZE,
                        )
                        .await;
                    if list_gen.get() != next_gen {
                        return;
                    }
                    let Some(shell) = weak_shell.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(items) => {
                            current_page.set(page);
                            let batch_count = items.len();
                            if let Some(flow) = flow_weak.upgrade() {
                                for pl in &items {
                                    let card = gtk::Box::builder()
                                        .orientation(gtk::Orientation::Vertical)
                                        .spacing(6)
                                        .width_request(PLAYLIST_COVER_SIZE + 16)
                                        .halign(gtk::Align::Center)
                                        .tooltip_text(&pl.title)
                                        .build();
                                    card.add_css_class("musid-playlist-card");

                                    let tile = ArtworkTile::new(PLAYLIST_COVER_SIZE);
                                    let tile_widget = tile.widget();
                                    tile_widget.set_halign(gtk::Align::Center);
                                    shell.artwork.bind_artwork_tile(
                                        &tile,
                                        opaque_artwork(pl.artwork_binding.as_deref()),
                                        PLAYLIST_COVER_SIZE,
                                    );
                                    card.append(&tile_widget);

                                    let name_lbl = gtk::Label::builder()
                                        .label(&pl.title)
                                        .xalign(0.0)
                                        .wrap(true)
                                        .lines(2)
                                        .max_width_chars(18)
                                        .ellipsize(gtk::pango::EllipsizeMode::End)
                                        .build();
                                    name_lbl.add_css_class("heading");
                                    card.append(&name_lbl);

                                    let mut sub_parts = Vec::new();
                                    if let Some(plays) = pl.play_count.filter(|c| *c > 0) {
                                        sub_parts.push(format_play_count(plays));
                                    }
                                    if let Some(cnt) = pl.track_count.filter(|c| *c > 0) {
                                        sub_parts.push(localization::track_count_text(cnt as u64));
                                    } else if let Some(ref creator) = pl.creator {
                                        sub_parts.push(creator.clone());
                                    }
                                    if !sub_parts.is_empty() {
                                        let sub_lbl = gtk::Label::builder()
                                            .label(sub_parts.join(" · "))
                                            .xalign(0.0)
                                            .single_line_mode(true)
                                            .max_width_chars(18)
                                            .ellipsize(gtk::pango::EllipsizeMode::End)
                                            .build();
                                        sub_lbl.add_css_class("dim-label");
                                        sub_lbl.add_css_class("caption");
                                        card.append(&sub_lbl);
                                    }

                                    flow.append(&card);
                                }
                            }
                            cards_state.borrow_mut().extend(items);
                            let total_now = cards_state.borrow().len();
                            if let Some(status) = status_weak.upgrade() {
                                if total_now == 0 {
                                    status.set_visible(true);
                                    status.set_label(&tr("Nothing here yet"));
                                } else {
                                    status.set_visible(false);
                                }
                            }
                            if let Some(more) = more_weak.upgrade() {
                                more.set_visible(batch_count >= 10);
                                more.set_sensitive(true);
                            }
                        }
                        Err(err) => {
                            if let Some(status) = status_weak.upgrade() {
                                status.set_visible(true);
                                status.set_label(&err.to_string());
                            }
                            if let Some(more) = more_weak.upgrade() {
                                more.set_sensitive(true);
                            }
                        }
                    }
                });
            })
        };

        {
            let load_playlists = Rc::clone(&load_playlists);
            load_more_btn.connect_clicked(move |_| load_playlists(true));
        }

        {
            let current_keyword = Rc::clone(&current_keyword);
            let load_playlists = Rc::clone(&load_playlists);
            search_entry.connect_activate(move |entry| {
                *current_keyword.borrow_mut() = entry.text().trim().to_owned();
                load_playlists(false);
            });
        }
        {
            let current_keyword = Rc::clone(&current_keyword);
            let load_playlists = Rc::clone(&load_playlists);
            search_entry.connect_search_changed(move |entry| {
                if entry.text().trim().is_empty() && !current_keyword.borrow().is_empty() {
                    current_keyword.borrow_mut().clear();
                    load_playlists(false);
                }
            });
        }

        let load_categories_and_playlists: Rc<dyn Fn(String)> = {
            let weak_shell = Rc::downgrade(&shell);
            let cat_wrap_weak = category_wrap.downgrade();
            let current_provider = Rc::clone(&current_provider);
            let current_category = Rc::clone(&current_category);
            let cat_gen = Rc::clone(&cat_gen);
            let load_playlists = Rc::clone(&load_playlists);

            Rc::new(move |provider_id: String| {
                let Some(shell) = weak_shell.upgrade() else {
                    return;
                };
                *current_provider.borrow_mut() = provider_id.clone();
                current_category.borrow_mut().clear();
                load_playlists(false);

                let next_gen = cat_gen.get().wrapping_add(1);
                cat_gen.set(next_gen);

                if let Some(wrap) = cat_wrap_weak.upgrade() {
                    while let Some(child) = wrap.first_child() {
                        wrap.remove(&child);
                    }
                }

                let source = shell.products.source.clone();
                let cat_wrap_weak = cat_wrap_weak.clone();
                let current_category = Rc::clone(&current_category);
                let cat_gen = Rc::clone(&cat_gen);
                let load_playlists = Rc::clone(&load_playlists);

                glib::spawn_future_local(async move {
                    let Ok(mut cats) = source.musid_playlist_categories(provider_id).await else {
                        return;
                    };
                    if cat_gen.get() != next_gen {
                        return;
                    }
                    let Some(wrap) = cat_wrap_weak.upgrade() else {
                        return;
                    };
                    while let Some(child) = wrap.first_child() {
                        wrap.remove(&child);
                    }
                    if cats.is_empty() {
                        return;
                    }
                    cats.sort_by_key(|c| !c.hot);
                    cats.truncate(MAX_CATEGORY_CHIPS);

                    let all_btn = gtk::ToggleButton::builder()
                        .label(tr("Recommended"))
                        .active(true)
                        .build();
                    all_btn.add_css_class("flat");
                    all_btn.add_css_class("musid-chip-button");
                    {
                        let current_category = Rc::clone(&current_category);
                        let load_playlists = Rc::clone(&load_playlists);
                        all_btn.connect_toggled(move |toggle| {
                            if toggle.is_active() && !current_category.borrow().is_empty() {
                                current_category.borrow_mut().clear();
                                load_playlists(false);
                            }
                        });
                    }
                    wrap.append(&all_btn);

                    for cat in cats {
                        let btn = gtk::ToggleButton::builder()
                            .label(&cat.name)
                            .group(&all_btn)
                            .build();
                        btn.add_css_class("flat");
                        btn.add_css_class("musid-chip-button");
                        let cat_id = cat.id.clone();
                        let current_category = Rc::clone(&current_category);
                        let load_playlists = Rc::clone(&load_playlists);
                        btn.connect_toggled(move |toggle| {
                            if toggle.is_active() {
                                *current_category.borrow_mut() = cat_id.clone();
                                load_playlists(false);
                            }
                        });
                        wrap.append(&btn);
                    }
                });
            })
        };

        let mut first_provider_btn: Option<gtk::ToggleButton> = None;
        for (idx, provider) in providers.iter().enumerate() {
            let btn = gtk::ToggleButton::builder()
                .label(tr(&provider.name))
                .build();
            btn.add_css_class("flat");
            btn.add_css_class("musid-chip-button");
            if let Some(ref leader) = first_provider_btn {
                btn.set_group(Some(leader));
            } else {
                first_provider_btn = Some(btn.clone());
            }
            let pid = provider.id.clone();
            let loader = Rc::clone(&load_categories_and_playlists);
            btn.connect_toggled(move |toggle| {
                if toggle.is_active() {
                    loader(pid.clone());
                }
            });
            provider_wrap.append(&btn);
            if idx == 0 {
                btn.set_active(true);
            }
        }

        let search_for_route = search_entry.clone();
        MountedRoute::new(nav.upcast(), Rc::new(|| {}))
            .with_catalog_refresh(Rc::new(move || refresh_lx()))
            .with_search_provider(Rc::new(move || {
                let entry = search_for_route.clone();
                Some(MountedRouteSearchTarget {
                    search: entry.clone(),
                    focus: Some(Rc::new(move || {
                        entry.grab_focus();
                    })),
                })
            }))
    }
}
