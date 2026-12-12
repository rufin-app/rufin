pub const PLAYBACK_SPEED_TITLE: &str = localization::msgid("Playback speed");
pub const PRESERVE_PITCH_TITLE: &str = localization::msgid("Preserve pitch");
use crate::widgets::forms::selection_buttons_unconnected;
use crate::widgets::scale::{
    install_scale_scroll_forwarding, install_sliding_value_bubble, install_value_reset,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use localization::tr;
use playback::{
    CROSSFADE_MARKS, DEFAULT_CROSSFADE_SECONDS, DEFAULT_PLAYBACK_RATE, MAX_CROSSFADE_SECONDS,
    MAX_PLAYBACK_RATE, MIN_CROSSFADE_SECONDS, MIN_PLAYBACK_RATE, PLAYBACK_RATE_MARKS,
    PlaybackTransitionMode,
};

use crate::player::PlayerUi;

const PLAYBACK_RATE_COMMIT_DELAY: Duration = Duration::from_millis(200);
const PLAYBACK_SETTINGS_SCALE_WIDTH: i32 = 180;

pub fn configure_playback_settings_popover(
    button: &gtk::MenuButton,
    shell: &Rc<crate::shell::shell::Shell>,
) {
    let shell = Rc::downgrade(shell);
    // The popover opens on the page it was closed on, until the app exits.
    let on_equalizer = Rc::new(Cell::new(false));
    button.set_create_popup_func(move |button| {
        if let Some(shell) = shell.upgrade() {
            button.set_popover(Some(&playback_settings_popover(&shell, &on_equalizer)));
        }
    });
}

fn playback_settings_popover(
    window: &Rc<crate::shell::shell::Shell>,
    on_equalizer: &Rc<Cell<bool>>,
) -> gtk::Popover {
    let shell = &window.player_ui;
    let settings = window.settings.current.borrow().clone();
    let playback = settings.playback;
    let local_output = window.products.playback.playback_output().is_local();

    let resource = "player/playback_settings.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        popover: gtk::Popover,
        settings_group: adw::PreferencesGroup,
        queue: adw::SwitchRow,
        lyrics: adw::SwitchRow,
        visualizer: adw::SwitchRow,
        combine: adw::SwitchRow,
        video: adw::SwitchRow,
        audio_output: adw::ActionRow,
        bit_perfect: adw::ActionRow,
        bit_perfect_switch: gtk::Switch,
        bit_perfect_tip: gtk::MenuButton,
        bit_perfect_holding: gtk::Label,
        bit_perfect_settings: gtk::Label,
        pages: gtk::Stack,
        settings_page: gtk::ScrolledWindow,
        equalizer: adw::ActionRow,
        equalizer_state: gtk::Label,
        equalizer_page: gtk::Box,
        equalizer_back: gtk::Button,
        equalizer_host: gtk::Box,
        equalizer_header: gtk::CenterBox,
        equalizer_scroller: gtk::ScrolledWindow,
    });
    // The popover stays inside the window, above its button: each page scrolls in the height
    // between the button and the window's top, whatever room the compositor has outside it.
    let settings_scroller = settings_page.clone();
    let header_height = equalizer_page.spacing();
    let stack = pages.clone();
    popover.connect_show(move |popover| {
        let Some(button) = popover.parent() else {
            return;
        };
        let Some(bounds) = button.root().and_then(|root| button.compute_bounds(&root)) else {
            return;
        };
        let natural = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Vertical, -1).1;
        let frame = natural(popover.upcast_ref()) - natural(stack.upcast_ref());
        let room = (bounds.y() as i32 - frame).max(1);
        settings_scroller.set_max_content_height(room);
        equalizer_scroller.set_max_content_height(
            (room - natural(equalizer_header.upcast_ref()) - header_height).max(1),
        );
    });
    let owner = window.products.playback.clone();
    let show_state = move |label: &gtk::Label| {
        let view = owner.equalizer_view(String::new());
        label.set_label(&if view.enabled {
            crate::player::equalizer::equalizer_preset_title(&view.name)
        } else {
            tr("Off")
        });
    };
    show_state(&equalizer_state);
    let weak = Rc::downgrade(window);
    let stack = pages.downgrade();
    let page = equalizer_page.downgrade();
    let remembered = Rc::clone(on_equalizer);
    let open_equalizer = move || {
        let (Some(window), Some(stack), Some(page)) =
            (weak.upgrade(), stack.upgrade(), page.upgrade())
        else {
            return;
        };
        if equalizer_host.first_child().is_none() {
            equalizer_host.append(&crate::player::equalizer::EqualizerSurface::new(&window).root);
        }
        stack.set_visible_child(&page);
        remembered.set(true);
    };
    if on_equalizer.get() {
        open_equalizer();
    }
    equalizer.connect_activated(move |_| open_equalizer());
    let stack = pages.downgrade();
    let remembered = Rc::clone(on_equalizer);
    equalizer_back.connect_clicked(move |_| {
        if let Some(stack) = stack.upgrade() {
            show_state(&equalizer_state);
            stack.set_visible_child(&settings_page);
            remembered.set(false);
        }
    });
    let device = crate::player::outputs::audio_output_dropdown(window, 180);
    crate::widgets::interactions::keep_parent_grab_for_dropdown(&device);
    audio_output.add_suffix(&device);
    audio_output.set_activatable_widget(Some(&device));
    audio_output.set_sensitive(local_output);
    crate::player::outputs::bind_bit_perfect_row(
        window,
        &device,
        &bit_perfect,
        &bit_perfect_switch,
    );
    bit_perfect.set_sensitive(local_output);
    // Holding an output silences everything else on it: the tip says so beside the switch, and
    // leads to the output's settings.
    bit_perfect_holding.set_label(&rufin_core::settings::presentation::bit_perfect_tip());
    bit_perfect_switch
        .bind_property("visible", &bit_perfect_tip, "visible")
        .sync_create()
        .build();
    bit_perfect_settings.set_markup(&format!(
        "<a href=\"settings\">{}</a>",
        glib::markup_escape_text(&tr("Bit-perfect settings"))
    ));
    let weak = Rc::downgrade(window);
    bit_perfect_settings.connect_activate_link(move |link, _| {
        let Some(shell) = weak.upgrade() else {
            return glib::Propagation::Stop;
        };
        // The tip's popover, then the playback settings around it.
        let mut parent = link.ancestor(gtk::Popover::static_type());
        while let Some(popover) = parent {
            popover
                .downcast_ref::<gtk::Popover>()
                .map(gtk::Popover::popdown);
            parent = popover
                .parent()
                .and_then(|widget| widget.ancestor(gtk::Popover::static_type()));
        }
        crate::preferences::preferences::present_bit_perfect_settings(&shell);
        glib::Propagation::Stop
    });
    // A cast receiver plays each track itself: the crossfade rows are off while casting.
    for row in transition_rows(window, PLAYBACK_SETTINGS_SCALE_WIDTH, false) {
        row.set_sensitive(local_output);
        settings_group.add(&row);
    }
    let playback_rate =
        playback_rate_row(shell, playback.playback_rate, PLAYBACK_SETTINGS_SCALE_WIDTH);
    settings_group.add(&playback_rate);
    let preserve_pitch = preserve_pitch_row(shell, playback.preserve_pitch);
    settings_group.add(&preserve_pitch);
    // Casting or a bit-perfect output leaves speed and pitch off and says why; the equalizer
    // applies to a receiver too.
    let processing = [
        playback_rate.upcast_ref::<gtk::Widget>(),
        preserve_pitch.upcast_ref(),
    ]
    .map(|row| row.downgrade());
    let (group, equalizer) = (settings_group.downgrade(), equalizer.downgrade());
    window
        .settings
        .refresh_while_mapped(&popover, move |settings| {
            let bypassed = local_output
                .then(|| {
                    rufin_core::settings::playback_rows(settings.playback.clone()).processing_off
                })
                .flatten();
            let off = bypassed.clone().or_else(|| {
                (!local_output).then(|| tr("Audio processing is unavailable while casting"))
            });
            if let Some(group) = group.upgrade() {
                group.set_description(off.as_deref());
            }
            if let Some(equalizer) = equalizer.upgrade() {
                equalizer.set_sensitive(bypassed.is_none());
            }
            for row in processing.iter().filter_map(|row| row.upgrade()) {
                row.set_sensitive(off.is_none());
            }
        });

    queue.set_active(settings.right_panel.queue_visible);
    let queue_shell = Rc::downgrade(shell);
    queue.connect_active_notify(move |row| {
        if let Some(shell) = queue_shell.upgrade() {
            shell.set_sidebar_queue_visible(row.is_active());
        }
    });
    settings_group.add(&queue);

    lyrics.set_active(settings.lyrics_panel_visible);
    let lyrics_shell = Rc::clone(shell);
    lyrics.connect_active_notify(move |row| {
        lyrics_shell.show_media_panels(
            row.is_active(),
            lyrics_shell.right_panel.visualizer_visible.get(),
        );
    });
    settings_group.add(&lyrics);
    visualizer.set_active(settings.visualizer_panel_visible);
    visualizer.set_sensitive(local_output);
    let visualizer_shell = Rc::clone(shell);
    visualizer.connect_active_notify(move |row| {
        visualizer_shell
            .show_media_panels(visualizer_shell.lyrics.panel_visible.get(), row.is_active());
    });
    settings_group.add(&visualizer);
    combine.set_active(settings.right_panel.combined);
    let weak = Rc::downgrade(shell);
    combine.connect_active_notify(move |row| {
        if let Some(shell) = weak.upgrade() {
            shell.set_right_panel_combined(row.is_active());
        }
    });
    settings_group.add(&combine);
    // A video plays in the sidebar while videos are offered at all.
    video.set_visible(playback.show_video);
    video.set_active(playback.video_in_sidebar);
    let weak = Rc::downgrade(shell);
    video.connect_active_notify(move |row| {
        let Some(player) = weak.upgrade() else {
            return;
        };
        let Some(shell) = player.shell() else {
            return;
        };
        let on = row.is_active();
        shell
            .settings
            .update_app_settings("video in sidebar", |settings| {
                let changed = settings.playback.video_in_sidebar != on;
                settings.playback.video_in_sidebar = on;
                changed
            });
        player.sync_picture();
    });
    settings_group.add(&video);
    popover
}

const TRANSITION_MODES: [PlaybackTransitionMode; 3] = [
    PlaybackTransitionMode::Off,
    PlaybackTransitionMode::Fixed,
    PlaybackTransitionMode::Adaptive,
];

/// The crossfade behavior choice with its tip, the options it reveals and the silence switch,
/// in the order a group shows them. The choice and what shows under it follow every writer's
/// commit. The same-album switch is among the options only where `same_album` asks for it:
/// the player's settings leave it to Preferences.
pub fn transition_rows(
    shell: &Rc<crate::shell::shell::Shell>,
    scale_width: i32,
    same_album: bool,
) -> [adw::PreferencesRow; 3] {
    let resource = "player/transition_settings.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        mode: adw::ActionRow,
        tip_button: gtk::MenuButton,
        tip: gtk::Label,
        options: adw::PreferencesRow,
        revealer: gtk::Revealer,
        rows: gtk::ListBox,
        skip_same_album: adw::SwitchRow,
        silence: adw::PreferencesRow,
        silence_revealer: gtk::Revealer,
        skip_silence: adw::SwitchRow,
    });
    let settings = shell.settings.current.borrow().playback.clone();
    let index = |mode| {
        TRANSITION_MODES
            .iter()
            .position(|shown| *shown == mode)
            .unwrap_or(0)
    };
    let texts = rufin_core::settings::transition_texts(settings.transition_mode);
    mode.set_title(&texts.title);
    tip_button.set_tooltip_text(Some(&texts.tip_label));
    tip_button.update_property(&[gtk::accessible::Property::Label(&texts.tip_label)]);
    let about = (texts.tip.iter())
        .map(|behavior| {
            format!(
                "<b>{}</b>\n{}",
                glib::markup_escape_text(&behavior.name),
                glib::markup_escape_text(&behavior.text)
            )
        })
        .chain([glib::markup_escape_text(&texts.tip_note).to_string()])
        .collect::<Vec<_>>();
    tip.set_markup(&about.join("\n\n"));
    let titles = [texts.off, texts.fixed, texts.adaptive];
    let (choice, buttons) =
        selection_buttons_unconnected(&titles, &titles, index(settings.transition_mode) as u32);
    mode.add_suffix(&choice);
    let seconds = crossfade_duration_row(&shell.player_ui, settings.crossfade_seconds, scale_width);
    rows.prepend(&seconds);
    if same_album {
        skip_same_album.set_active(settings.skip_same_album_crossfade);
        let weak = Rc::downgrade(&shell.player_ui);
        skip_same_album.connect_active_notify(move |row| {
            if let Some(shell) = weak.upgrade() {
                shell.update_playback_settings(|settings| {
                    settings.skip_same_album_crossfade = row.is_active()
                });
            }
        });
    } else {
        rows.remove(&skip_same_album);
    }
    skip_silence.set_title(&texts.skip_silence_title);
    skip_silence.set_subtitle(&texts.skip_silence_subtitle);
    skip_silence.set_active(settings.skip_silence_between_tracks);
    let weak = Rc::downgrade(&shell.player_ui);
    skip_silence.connect_active_notify(move |row| {
        if let Some(shell) = weak.upgrade() {
            shell.update_playback_settings(|settings| {
                settings.skip_silence_between_tracks = row.is_active()
            });
        }
    });
    // The options and the silence switch slide in and out together, so a behavior that swaps
    // them moves the rows under them once. Each leaves the list when it has slid away.
    let visible = rufin_core::settings::playback_rows(settings.clone());
    let sliding = [
        (&options, &revealer, visible.crossfade),
        (&silence, &silence_revealer, visible.skip_silence),
    ];
    for (row, revealer, shown) in sliding {
        let weak = row.downgrade();
        revealer.connect_child_revealed_notify(move |revealer| {
            if !revealer.reveals_child()
                && !revealer.is_child_revealed()
                && let Some(row) = weak.upgrade()
            {
                row.set_visible(false);
            }
        });
        row.set_visible(shown);
    }

    // Set while the buttons take the committed behavior, which is no choice of the user's.
    let following = Rc::new(Cell::new(false));
    let shown = (buttons.iter())
        .map(gtk::prelude::ObjectExt::downgrade)
        .collect::<Vec<_>>();
    let follows = Rc::clone(&following);
    let seconds = seconds.downgrade();
    let sliding = sliding.map(|(row, revealer, _)| (row.downgrade(), revealer.downgrade()));
    let show = move |playback: &playback::PlaybackSettings| {
        let chosen = playback.transition_mode;
        let texts = rufin_core::settings::transition_texts(chosen);
        let rows = rufin_core::settings::playback_rows(playback.clone());
        follows.set(true);
        if let Some(button) = shown[index(chosen)].upgrade() {
            button.set_active(true);
        }
        follows.set(false);
        // The seconds keep their title while they slide away.
        if rows.crossfade
            && let Some(seconds) = seconds.upgrade()
        {
            seconds.set_title(&texts.seconds_title);
        }
        for ((row, revealer), shown) in sliding.iter().zip([rows.crossfade, rows.skip_silence]) {
            if let (Some(row), Some(revealer)) = (row.upgrade(), revealer.upgrade()) {
                if shown {
                    row.set_visible(true);
                }
                revealer.set_reveal_child(shown);
            }
        }
    };
    show(&settings);
    shell
        .settings
        .refresh_while_mapped(&mode, move |settings| show(&settings.playback));
    for (choice, button) in TRANSITION_MODES.into_iter().zip(&buttons) {
        let (weak, follows) = (Rc::downgrade(shell), Rc::clone(&following));
        button.connect_toggled(move |button| {
            if button.is_active()
                && !follows.get()
                && let Some(shell) = weak.upgrade()
            {
                choose_transition_mode(&shell, choice, button);
            }
        });
    }
    [mode.upcast(), options, silence]
}

/// Saves the crossfade behavior the user chose. Adaptive fits each overlap to what audio
/// analysis measured: chosen while analysis is off, it stays chosen and the dialog that turns
/// analysis on follows.
pub fn choose_transition_mode(
    shell: &Rc<crate::shell::shell::Shell>,
    mode: PlaybackTransitionMode,
    parent: &impl IsA<gtk::Widget>,
) {
    let chosen = shell.settings.current.borrow().playback.transition_mode != mode;
    shell
        .player_ui
        .update_playback_settings(|settings| settings.transition_mode = mode);
    if chosen && mode == PlaybackTransitionMode::Adaptive {
        shell.settings.with_analysis(parent, || {});
    }
}

/// A crossfade behavior under the setting's name, as its shortcut and the toast it shows
/// name it.
pub fn transition_mode_label(mode: PlaybackTransitionMode) -> String {
    let texts = rufin_core::settings::transition_texts(mode);
    let choice = match mode {
        PlaybackTransitionMode::Off => texts.off,
        PlaybackTransitionMode::Fixed => texts.fixed,
        PlaybackTransitionMode::Adaptive => texts.adaptive,
    };
    format!("{}: {choice}", texts.title)
}

fn crossfade_duration_row(
    shell: &Rc<PlayerUi>,
    initial_seconds: u8,
    scale_width: i32,
) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    let scale = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        f64::from(MIN_CROSSFADE_SECONDS),
        f64::from(MAX_CROSSFADE_SECONDS),
        1.0,
    );
    scale.add_css_class("playback-setting-scale");
    install_scale_scroll_forwarding(&scale);
    scale.set_width_request(scale_width);
    scale.set_valign(gtk::Align::Center);
    install_sliding_value_bubble(&scale, |seconds| format!("{seconds:.0}"));
    for mark in CROSSFADE_MARKS {
        scale.add_mark(mark, gtk::PositionType::Bottom, Some(&mark.to_string()));
    }
    scale.set_value(f64::from(initial_seconds));
    let crossfade_shell = Rc::clone(shell);
    scale.connect_value_changed(move |scale| {
        let seconds = scale.value().round() as u8;
        crossfade_shell.update_playback_settings(|settings| settings.crossfade_seconds = seconds);
    });
    row.add_suffix(&scale);
    install_value_reset(
        &scale,
        &scale.adjustment(),
        f64::from(DEFAULT_CROSSFADE_SECONDS),
    );
    row.set_activatable_widget(Some(&scale));
    row
}

pub fn playback_rate_row(
    shell: &Rc<PlayerUi>,
    initial_rate: f64,
    scale_width: i32,
) -> adw::ActionRow {
    let title_text = tr(PLAYBACK_SPEED_TITLE);
    let row = adw::ActionRow::builder().title(&title_text).build();
    let scale = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        MIN_PLAYBACK_RATE,
        MAX_PLAYBACK_RATE,
        0.05,
    );
    scale.add_css_class("playback-setting-scale");
    install_scale_scroll_forwarding(&scale);
    scale.set_width_request(scale_width);
    install_sliding_value_bubble(&scale, playback_rate_value);
    for mark in PLAYBACK_RATE_MARKS {
        scale.add_mark(mark, gtk::PositionType::Bottom, Some(&mark.to_string()));
    }
    scale.set_value(initial_rate);
    scale.update_property(&[gtk::accessible::Property::Label(&title_text)]);
    row.add_suffix(&scale);
    install_value_reset(&scale, &scale.adjustment(), DEFAULT_PLAYBACK_RATE);
    row.set_activatable_widget(Some(&scale));

    let pending_rate = Rc::new(RefCell::new(None::<glib::SourceId>));
    let speed_shell = Rc::clone(shell);
    let pending_rate_for_change = Rc::clone(&pending_rate);
    scale.connect_value_changed(move |scale| {
        let rate = scale.value();
        if let Some(source) = pending_rate_for_change.borrow_mut().take() {
            source.remove();
        }
        let commit_shell = Rc::clone(&speed_shell);
        let commit_source = Rc::clone(&pending_rate_for_change);
        let source = glib::timeout_add_local_once(PLAYBACK_RATE_COMMIT_DELAY, move || {
            commit_source.borrow_mut().take();
            commit_shell.update_playback_settings(|settings| settings.playback_rate = rate);
        });
        pending_rate_for_change.borrow_mut().replace(source);
    });
    row
}

pub fn preserve_pitch_row(shell: &Rc<PlayerUi>, active: bool) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(tr(PRESERVE_PITCH_TITLE))
        .active(active)
        .build();
    let pitch_shell = Rc::clone(shell);
    row.connect_active_notify(move |row| {
        pitch_shell.update_playback_settings(|settings| {
            settings.preserve_pitch = row.is_active();
        });
    });
    row
}

fn playback_rate_value(rate: f64) -> String {
    let mut value = format!("{rate:.2}");
    while value.ends_with('0') {
        value.pop();
    }
    if value.ends_with('.') {
        value.push('0');
    }
    format!("{value} x")
}

#[cfg(test)]
mod tests {
    use super::playback_rate_value;

    #[test]
    fn playback_rate_value_keeps_a_clear_multiplier() {
        assert_eq!(playback_rate_value(0.5), "0.5 x");
        assert_eq!(playback_rate_value(1.0), "1.0 x");
        assert_eq!(playback_rate_value(1.25), "1.25 x");
        assert_eq!(playback_rate_value(2.0), "2.0 x");
    }
}

use playback::VolumeScale;
pub fn volume_scale_index(scale: VolumeScale) -> u32 {
    match scale {
        VolumeScale::Perceptual => 0,
        VolumeScale::Linear => 1,
    }
}
pub fn volume_scale_from_index(index: u32) -> VolumeScale {
    match index {
        1 => VolumeScale::Linear,
        _ => VolumeScale::Perceptual,
    }
}
