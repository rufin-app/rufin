pub const NORMALIZATION_SCOPE_TITLE: &str = localization::msgid("Normalization scope");
pub const NORMALIZATION_TITLE: &str = localization::msgid("Loudness normalization");
pub const VOLUME_SCALE_TITLE: &str = localization::msgid("Volume scale");
pub const SAME_ARTIST_TITLE: &str = localization::msgid("Same artist");
pub const STREAM_QUALITY_TITLE: &str = localization::msgid("Stream quality");
use crate::player::equalizer::EqualizerSurface;
use crate::player::outputs::audio_output_dropdown;
use crate::player::playback_settings::{
    playback_rate_row, preserve_pitch_row, transition_rows, volume_scale_from_index,
    volume_scale_index,
};
use crate::widgets::forms::{controlled_selection_row, selection_row};
use crate::widgets::scale::{
    install_scale_scroll_forwarding, install_sliding_value_bubble, install_value_reset,
};
use rufin_core::settings::AnalysisForm;
use rufin_core::settings::app::{
    MAX_VOLUME_STEP, MIN_VOLUME_STEP, SERVER_RECOMMENDATION_SHARE_MARKS,
    SERVER_RECOMMENDATION_SHARE_STEP,
};
use std::{cell::Cell, rc::Rc};

use crate::shell::shell::Shell;
use adw::prelude::*;
use localization::tr;
use playback::{
    EBU_R128_TARGET_MARKS, LoudnessNormalization, LoudnessNormalizationScope,
    MAX_AUTO_DJ_REFILL_COUNT, MAX_AUTO_DJ_REFILL_THRESHOLD, MAX_EBU_R128_TARGET_LUFS,
    MIN_AUTO_DJ_REFILL_COUNT, MIN_AUTO_DJ_REFILL_THRESHOLD, MIN_EBU_R128_TARGET_LUFS,
};
pub fn playback_page(shell: &Rc<Shell>) -> gtk::Box {
    let resource = "preferences/playback.ui";
    let builder = crate::ui_resource::builder(resource);
    let page: gtk::Box = crate::ui_resource::object(&builder, resource, "playback_page");

    let app_settings = shell.settings.current.borrow().clone();
    let settings = app_settings.playback.clone();
    crate::objects!(builder, resource, {
        transition_group: adw::PreferencesGroup,
        audio_fade_row: adw::SwitchRow,
        skip_unplayable_row: adw::SwitchRow,
        auto_dj_group: adw::PreferencesGroup,
        auto_dj_reset: gtk::Button,
        server_recommendations_row: adw::ActionRow,
        server_share: gtk::Scale,
        similar_artists_row: adw::SwitchRow,
        refill_row: adw::ActionRow,
        refill: gtk::SpinButton,
        volume_step_row: adw::ActionRow,
        volume_step: gtk::SpinButton,
        refill_count_row: adw::ActionRow,
        refill_count: gtk::SpinButton,
        skip_low_rated_row: adw::SwitchRow,
        clear_queue_row: adw::SwitchRow,
        audio_group: adw::PreferencesGroup,
        speed_group: adw::PreferencesGroup,
        show_video_row: adw::SwitchRow,
        video_in_sidebar_row: adw::SwitchRow,
        lyrics_on_video_row: adw::SwitchRow,
        subtitle_language_row: adw::EntryRow,
        stream_quality_group: adw::PreferencesGroup,
        stream_cache_enabled: adw::SwitchRow,
        stream_cache_size: gtk::SpinButton,
        stream_cache_size_row: adw::ActionRow,
        stream_cache_skips_local: adw::SwitchRow,
        ebu_target_row: adw::ActionRow,
        ebu_target: gtk::Scale,
        output_row: adw::ActionRow,
        bit_perfect_group: adw::PreferencesGroup,
    });

    let (transition_row, crossfade_options) = transition_rows(&shell.player_ui, &settings, 220);
    transition_group.add(&transition_row);
    transition_group.add(&crossfade_options);

    let speed_row = playback_rate_row(&shell.player_ui, settings.playback_rate, 220);
    speed_group.add(&speed_row);

    let pitch_row = preserve_pitch_row(&shell.player_ui, settings.preserve_pitch);
    speed_group.add(&pitch_row);

    show_video_row.set_active(settings.show_video);
    video_in_sidebar_row.set_active(settings.video_in_sidebar);
    lyrics_on_video_row.set_active(settings.lyrics_on_video);
    for row in [
        video_in_sidebar_row.upcast_ref::<gtk::Widget>(),
        lyrics_on_video_row.upcast_ref(),
        subtitle_language_row.upcast_ref(),
    ] {
        show_video_row
            .bind_property("active", row, "sensitive")
            .sync_create()
            .build();
    }
    subtitle_language_row.set_text(&settings.subtitle_language);
    let video_shell = Rc::clone(shell);
    subtitle_language_row.connect_apply(move |row| {
        let language = row.text().trim().to_owned();
        video_shell.player_ui.update_playback_settings(|settings| {
            settings.subtitle_language = language;
        });
    });
    let video_shell = Rc::clone(shell);
    lyrics_on_video_row.connect_active_notify(move |row| {
        video_shell.player_ui.update_playback_settings(|settings| {
            settings.lyrics_on_video = row.is_active();
        });
    });
    let video_shell = Rc::clone(shell);
    show_video_row.connect_active_notify(move |row| {
        video_shell.player_ui.update_playback_settings(|settings| {
            settings.show_video = row.is_active();
        });
        video_shell.player_ui.sync_picture();
    });
    let video_shell = Rc::clone(shell);
    video_in_sidebar_row.connect_active_notify(move |row| {
        video_shell.player_ui.update_playback_settings(|settings| {
            settings.video_in_sidebar = row.is_active();
        });
        video_shell.player_ui.sync_picture();
    });

    audio_fade_row.set_active(settings.audio_fade_on_status_change);
    let audio_fade_shell = Rc::clone(shell);
    audio_fade_row.connect_active_notify(move |row| {
        audio_fade_shell
            .player_ui
            .update_playback_settings(|settings| {
                settings.audio_fade_on_status_change = row.is_active();
            });
    });

    skip_unplayable_row.set_active(settings.skip_unplayable_tracks);
    let skip_unplayable_shell = Rc::clone(shell);
    skip_unplayable_row.connect_active_notify(move |row| {
        skip_unplayable_shell
            .player_ui
            .update_playback_settings(|settings| {
                settings.skip_unplayable_tracks = row.is_active();
            });
    });
    transition_group.add(&skip_unplayable_row);

    refill.set_range(
        f64::from(MIN_AUTO_DJ_REFILL_THRESHOLD),
        f64::from(MAX_AUTO_DJ_REFILL_THRESHOLD),
    );
    refill.set_increments(1.0, 10.0);
    refill.set_value(f64::from(app_settings.application.auto_dj_refill_threshold));
    let refill_shell = Rc::clone(shell);
    refill.connect_value_changed(move |spin| {
        let threshold = spin.value().round() as u8;
        refill_shell
            .settings
            .set_app_setting("Auto DJ setting", threshold, |settings| {
                &mut settings.application.auto_dj_refill_threshold
            });
    });
    refill_row.set_activatable_widget(Some(&refill));

    // The share shows where a configured server recommends; unset reads as none.
    server_recommendations_row.set_visible(
        rufin_core::runtime::source::shows_server_recommendations(
            shell.source.configured.borrow().sources.clone(),
        ),
    );
    let share_step = f64::from(SERVER_RECOMMENDATION_SHARE_STEP);
    server_share.set_range(0.0, 100.0);
    server_share.set_increments(share_step, 25.0);
    install_scale_scroll_forwarding(&server_share);
    install_sliding_value_bubble(&server_share, |value| format!("{value:.0}%"));
    for mark in SERVER_RECOMMENDATION_SHARE_MARKS {
        server_share.add_mark(
            f64::from(mark),
            gtk::PositionType::Bottom,
            Some(&mark.to_string()),
        );
    }
    server_share.set_value(f64::from(app_settings.server_recommendation_share()));
    let server_shell = Rc::clone(shell);
    server_share.connect_value_changed(move |scale| {
        let share = ((scale.value() / share_step).round() * share_step) as u8;
        // Unset stays unset while the slider shows what it reads as.
        server_shell
            .settings
            .update_app_settings("Auto DJ setting", |settings| {
                if settings.server_recommendation_share() == share {
                    return false;
                }
                settings.application.server_recommendation_share = Some(share);
                true
            });
    });
    install_value_reset(
        &server_share,
        &server_share.adjustment(),
        f64::from(
            shell
                .settings
                .persistence
                .load()
                .default_server_recommendation_share(),
        ),
    );
    server_recommendations_row.set_activatable_widget(Some(&server_share));
    auto_dj_group.add(&server_recommendations_row);
    shell.settings.bind_switch(
        &similar_artists_row,
        "Auto DJ setting",
        |settings| &mut settings.application.auto_dj_similar_artists,
        |_| {},
    );
    auto_dj_group.add(&similar_artists_row);
    auto_dj_group.add(&refill_row);
    refill_count.set_range(
        f64::from(MIN_AUTO_DJ_REFILL_COUNT),
        f64::from(MAX_AUTO_DJ_REFILL_COUNT),
    );
    refill_count.set_increments(1.0, 5.0);
    refill_count.set_value(f64::from(app_settings.application.auto_dj_refill_count));
    let refill_count_shell = Rc::clone(shell);
    refill_count.connect_value_changed(move |spin| {
        let count = spin.value().round() as u8;
        refill_count_shell
            .settings
            .set_app_setting("Auto DJ setting", count, |settings| {
                &mut settings.application.auto_dj_refill_count
            });
    });
    refill_count_row.set_activatable_widget(Some(&refill_count));
    auto_dj_group.add(&refill_count_row);
    let same_artist = [
        library::SameArtist::Few,
        library::SameArtist::Some,
        library::SameArtist::Many,
    ];
    let same_artist_position = move |share| {
        same_artist
            .iter()
            .position(|choice| *choice == share)
            .unwrap_or(1)
    };
    let (same_artist_row, same_artist_buttons) = controlled_selection_row(
        &tr(SAME_ARTIST_TITLE),
        &[tr("Few"), tr("Some"), tr("Many")],
        same_artist_position(app_settings.application.auto_dj_same_artist) as u32,
    );
    for (button, share) in same_artist_buttons.iter().zip(same_artist) {
        let same_artist_shell = Rc::clone(shell);
        button.connect_toggled(move |button| {
            if button.is_active() {
                same_artist_shell
                    .settings
                    .set_app_setting("Auto DJ setting", share, |settings| {
                        &mut settings.application.auto_dj_same_artist
                    });
            }
        });
    }
    auto_dj_group.add(&same_artist_row);
    shell.settings.bind_switch(
        &skip_low_rated_row,
        "Auto DJ setting",
        |settings| &mut settings.application.auto_dj_skip_low_rated,
        |_| {},
    );
    auto_dj_group.add(&skip_low_rated_row);
    let rows = (
        server_share.downgrade(),
        refill.downgrade(),
        refill_count.downgrade(),
    );
    let same_artist_buttons: Vec<_> = same_artist_buttons
        .iter()
        .map(gtk::prelude::ObjectExt::downgrade)
        .collect();
    shell
        .settings
        .refresh_while_mapped(&auto_dj_group, move |settings| {
            let application = &settings.application;
            // A drag between two saved values stays where the pointer is.
            let share = f64::from(settings.server_recommendation_share());
            if let Some(scale) = rows.0.upgrade()
                && (scale.value() - share).abs() >= share_step / 2.0
            {
                scale.set_value(share);
            }
            if let Some(spin) = rows.1.upgrade() {
                spin.set_value(f64::from(application.auto_dj_refill_threshold));
            }
            if let Some(spin) = rows.2.upgrade() {
                spin.set_value(f64::from(application.auto_dj_refill_count));
            }
            if let Some(button) = same_artist_buttons
                .get(same_artist_position(application.auto_dj_same_artist))
                .and_then(gtk::glib::WeakRef::upgrade)
            {
                button.set_active(true);
            }
        });
    shell.settings.bind_section_reset(
        &auto_dj_group,
        &auto_dj_reset,
        rufin_core::settings::SettingsSection::AutoDj,
        || {},
    );

    shell.settings.bind_switch(
        &clear_queue_row,
        "clear queue setting",
        |settings| &mut settings.player_display.clear_queue_includes_current,
        |_| {},
    );
    transition_group.add(&clear_queue_row);

    let loudness_scope_shell = Rc::clone(shell);
    let loudness_scope_row = selection_row(
        &tr(NORMALIZATION_SCOPE_TITLE),
        &[tr("Track"), tr("Album")],
        loudness_scope_index(settings.loudness_normalization_scope),
        move |selected| {
            loudness_scope_shell
                .player_ui
                .update_playback_settings(|settings| {
                    settings.loudness_normalization_scope = loudness_scope_from_index(selected);
                });
        },
    );
    loudness_scope_row.set_subtitle(&tr(
        "Track evens out every song, while Album preserves the intended differences within each album",
    ));

    ebu_target.set_range(MIN_EBU_R128_TARGET_LUFS, MAX_EBU_R128_TARGET_LUFS);
    ebu_target.set_increments(1.0, 10.0);
    install_scale_scroll_forwarding(&ebu_target);
    install_sliding_value_bubble(&ebu_target, |value| format!("{value:.0} LUFS"));
    for mark in EBU_R128_TARGET_MARKS {
        ebu_target.add_mark(mark, gtk::PositionType::Bottom, Some(&mark.to_string()));
    }
    ebu_target.set_value(settings.ebu_r128_target_lufs);
    let target_shell = Rc::clone(shell);
    ebu_target.connect_value_changed(move |scale| {
        target_shell.player_ui.update_playback_settings(|settings| {
            settings.ebu_r128_target_lufs = scale.value().round();
        });
    });
    install_value_reset(
        &ebu_target,
        &ebu_target.adjustment(),
        playback::DEFAULT_EBU_R128_TARGET_LUFS,
    );
    ebu_target_row.set_activatable_widget(Some(&ebu_target));

    let show_loudness_rows = {
        let shell = Rc::clone(shell);
        let scope = loudness_scope_row.clone();
        let target = ebu_target_row.clone();
        move |mode| {
            let mut playback = shell.settings.current.borrow().playback.clone();
            playback.loudness_normalization = mode;
            let rows = rufin_core::settings::playback_rows(playback);
            scope.set_visible(rows.normalization_scope);
            target.set_visible(rows.target_loudness);
        }
    };
    show_loudness_rows(settings.loudness_normalization);
    let loudness_normalization_row = loudness_normalization_row(shell, show_loudness_rows);
    audio_group.add(&loudness_normalization_row);
    audio_group.add(&loudness_scope_row);
    audio_group.add(&ebu_target_row);
    let (analysis_row, store_waveforms_row) = analysis_rows(shell);
    audio_group.add(&analysis_row);
    audio_group.add(&store_waveforms_row);

    let volume_scale_shell = Rc::clone(shell);
    let volume_scale_row = selection_row(
        &tr(VOLUME_SCALE_TITLE),
        &[tr("Perceptual"), tr("Linear")],
        volume_scale_index(settings.volume_scale),
        move |selected| {
            volume_scale_shell
                .player_ui
                .update_playback_settings(|settings| {
                    settings.set_volume_scale_preserving_gain(volume_scale_from_index(selected));
                });
        },
    );
    volume_scale_row.set_subtitle(&tr(
        "Perceptual for a finer control at low volume; Linear for a direct scale",
    ));
    audio_group.add(&volume_scale_row);

    volume_step.set_range(f64::from(MIN_VOLUME_STEP), f64::from(MAX_VOLUME_STEP));
    volume_step.set_increments(1.0, 5.0);
    volume_step.set_value(f64::from(app_settings.volume_step));
    let volume_step_shell = Rc::clone(shell);
    volume_step.connect_value_changed(move |spin| {
        let step = spin.value().round() as u8;
        if volume_step_shell
            .settings
            .set_app_setting("volume step setting", step, |settings| {
                &mut settings.volume_step
            })
            .is_some()
        {
            volume_step_shell.player_ui.sync_volume_step();
        }
    });
    volume_step_row.set_activatable_widget(Some(&volume_step));
    audio_group.add(&volume_step_row);
    audio_group.add(&audio_fade_row);

    let quality_shell = Rc::clone(shell);
    let quality_rows =
        crate::preferences::audio_quality::rows(settings.stream_quality, move |quality| {
            quality_shell
                .player_ui
                .update_playback_settings(|settings| settings.stream_quality = quality);
        });
    for row in &quality_rows {
        stream_quality_group.add(row);
    }

    stream_cache_enabled.set_active(settings.stream_cache_enabled);
    for row in [
        stream_cache_size_row.upcast_ref::<gtk::Widget>(),
        stream_cache_skips_local.upcast_ref(),
    ] {
        stream_cache_enabled
            .bind_property("active", row, "sensitive")
            .sync_create()
            .build();
    }
    let cache_shell = Rc::clone(shell);
    stream_cache_enabled.connect_active_notify(move |row| {
        let enabled = row.is_active();
        (cache_shell.player_ui)
            .update_playback_settings(|settings| settings.stream_cache_enabled = enabled);
    });
    stream_cache_size.set_value(f64::from(settings.stream_cache_gigabytes));
    let cache_shell = Rc::clone(shell);
    stream_cache_size.connect_value_changed(move |spin| {
        let gigabytes = spin.value() as u32;
        (cache_shell.player_ui)
            .update_playback_settings(|settings| settings.stream_cache_gigabytes = gigabytes);
    });
    stream_cache_skips_local.set_active(settings.stream_cache_skips_local);
    let cache_shell = Rc::clone(shell);
    stream_cache_skips_local.connect_active_notify(move |row| {
        let skips = row.is_active();
        // No source says where its server is on this network: the switch goes back.
        if skips && let Some(refusal) = cache_shell.products.playback.stream_cache_local_refusal() {
            row.set_active(false);
            cache_shell.control_feedback.show_feedback_toast(refusal);
            return;
        }
        (cache_shell.player_ui)
            .update_playback_settings(|settings| settings.stream_cache_skips_local = skips);
    });

    let output_dropdown = audio_output_dropdown(&shell, 220);
    output_row.add_suffix(&output_dropdown);
    output_row.set_activatable_widget(Some(&output_dropdown));
    audio_group.add(&output_row);
    super::bit_perfect::bind_bit_perfect_group(shell, &bit_perfect_group);

    // A bit-perfect output leaves the rows that change the sound off and says why.
    let processing = [
        transition_row.upcast_ref::<gtk::Widget>(),
        crossfade_options.upcast_ref(),
        loudness_normalization_row.upcast_ref(),
        loudness_scope_row.upcast_ref(),
        ebu_target_row.upcast_ref(),
        audio_fade_row.upcast_ref(),
        speed_row.upcast_ref(),
        pitch_row.upcast_ref(),
    ]
    .map(|row| row.downgrade());
    let groups = [&transition_group, &audio_group, &speed_group].map(|group| group.downgrade());
    shell.settings.refresh_while_mapped(&page, move |settings| {
        let off = rufin_core::settings::playback_rows(settings.playback.clone()).processing_off;
        for group in groups.iter().filter_map(|group| group.upgrade()) {
            group.set_description(off.as_deref());
        }
        for row in processing.iter().filter_map(|row| row.upgrade()) {
            row.set_sensitive(off.is_none());
        }
    });

    page
}

/// The loudness normalization choice; EBU R128 asks first. `applied` hears each saved mode.
pub fn loudness_normalization_row(
    shell: &Rc<Shell>,
    applied: impl Fn(LoudnessNormalization) + 'static,
) -> adw::ActionRow {
    let mode_titles = [tr("Off"), tr("ReplayGain"), tr("EBU R128")];
    let (row, mode_buttons) = controlled_selection_row(
        &tr(NORMALIZATION_TITLE),
        &mode_titles,
        loudness_normalization_index(
            shell
                .settings
                .current
                .borrow()
                .playback
                .loudness_normalization,
        ),
    );
    let weak_mode_buttons: Rc<[gtk::glib::WeakRef<gtk::ToggleButton>]> = mode_buttons
        .iter()
        .map(gtk::prelude::ObjectExt::downgrade)
        .collect();
    let mode_guard = Rc::new(Cell::new(false));
    let apply: Rc<dyn Fn(LoudnessNormalization)> = {
        let shell = Rc::clone(shell);
        Rc::new(move |mode| {
            shell.player_ui.update_playback_settings(|settings| {
                settings.loudness_normalization = mode;
            });
            applied(mode);
        })
    };
    for (index, button) in mode_buttons.iter().enumerate() {
        let shell = Rc::clone(shell);
        let buttons = Rc::clone(&weak_mode_buttons);
        let guard = Rc::clone(&mode_guard);
        let apply = Rc::clone(&apply);
        button.connect_toggled(move |button| {
            if !button.is_active() || guard.get() {
                return;
            }
            let next = loudness_normalization_from_index(index as u32);
            let previous = shell
                .settings
                .current
                .borrow()
                .playback
                .loudness_normalization;
            // EBU R128 needs analysis: while it is off, the dialog that turns it on comes first.
            let analyzing =
                (shell.settings.current.borrow().application).analysis_form != AnalysisForm::Off;
            if next != LoudnessNormalization::EbuR128
                || previous == LoudnessNormalization::EbuR128
                || analyzing
            {
                apply(next);
                return;
            }
            guard.set(true);
            if let Some(button) = buttons[loudness_normalization_index(previous) as usize].upgrade()
            {
                button.set_active(true);
            }
            guard.set(false);
            let (buttons, guard, apply) =
                (Rc::clone(&buttons), Rc::clone(&guard), Rc::clone(&apply));
            shell.settings.with_analysis(&shell.chrome.window, move || {
                apply(LoudnessNormalization::EbuR128);
                guard.set(true);
                if let Some(button) = buttons
                    [loudness_normalization_index(LoudnessNormalization::EbuR128) as usize]
                    .upgrade()
                {
                    button.set_active(true);
                }
                guard.set(false);
            });
        });
    }
    row
}

/// The analysis form choice and, under the whole-library form, the switch that keeps every
/// track's waveform.
fn analysis_rows(shell: &Rc<Shell>) -> (adw::ActionRow, adw::SwitchRow) {
    const FORMS: [AnalysisForm; 3] = [
        AnalysisForm::Off,
        AnalysisForm::AsYouPlay,
        AnalysisForm::WholeLibrary,
    ];
    let index = |form: AnalysisForm| FORMS.iter().position(|shown| *shown == form).unwrap_or(0);
    let texts = rufin_core::settings::analysis_texts();
    let form = shell.settings.current.borrow().application.analysis_form;
    let (row, buttons) = controlled_selection_row(
        &texts.title,
        &[texts.off, texts.as_you_play, texts.whole_library],
        index(form) as u32,
    );
    row.set_subtitle(&texts.subtitle);
    let waveforms = adw::SwitchRow::builder()
        .title(texts.waveforms_title)
        .subtitle(texts.waveforms_subtitle)
        .visible(form == AnalysisForm::WholeLibrary)
        .build();
    shell.settings.bind_switch(
        &waveforms,
        "waveform storage setting",
        |settings| &mut settings.application.store_library_waveforms,
        |_| {},
    );
    // Set while the buttons take the committed form, which is no choice of the user's.
    let following = Rc::new(Cell::new(false));
    let shown = (buttons.iter())
        .map(gtk::prelude::ObjectExt::downgrade)
        .collect::<Vec<_>>();
    let (follows, shown_waveforms) = (Rc::clone(&following), waveforms.downgrade());
    shell.settings.refresh_while_mapped(&row, move |settings| {
        let form = settings.application.analysis_form;
        follows.set(true);
        if let Some(button) = shown[index(form)].upgrade() {
            button.set_active(true);
        }
        follows.set(false);
        if let Some(waveforms) = shown_waveforms.upgrade() {
            waveforms.set_visible(form == AnalysisForm::WholeLibrary);
        }
    });
    for (form, button) in FORMS.into_iter().zip(&buttons) {
        let (settings, follows) = (Rc::clone(&shell.settings), Rc::clone(&following));
        button.connect_toggled(move |button| {
            if button.is_active() && !follows.get() {
                settings.set_app_setting("analysis form setting", form, |settings| {
                    &mut settings.application.analysis_form
                });
            }
        });
    }
    (row, waveforms)
}

pub fn equalizer_page(shell: &Rc<Shell>) -> adw::PreferencesPage {
    let resource = "preferences/playback.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        equalizer_page: adw::PreferencesPage,
        equalizer_group: adw::PreferencesGroup,
    });
    let equalizer = EqualizerSurface::new(&shell);
    equalizer_group.add(&equalizer.root);

    equalizer_page
}
pub fn loudness_normalization_index(mode: LoudnessNormalization) -> u32 {
    match mode {
        LoudnessNormalization::Off => 0,
        LoudnessNormalization::ReplayGain => 1,
        LoudnessNormalization::EbuR128 => 2,
    }
}
pub fn loudness_normalization_from_index(index: u32) -> LoudnessNormalization {
    match index {
        1 => LoudnessNormalization::ReplayGain,
        2 => LoudnessNormalization::EbuR128,
        _ => LoudnessNormalization::Off,
    }
}
pub fn loudness_scope_index(scope: LoudnessNormalizationScope) -> u32 {
    match scope {
        LoudnessNormalizationScope::Track => 0,
        LoudnessNormalizationScope::Album => 1,
    }
}
pub fn loudness_scope_from_index(index: u32) -> LoudnessNormalizationScope {
    match index {
        0 => LoudnessNormalizationScope::Track,
        _ => LoudnessNormalizationScope::Album,
    }
}
