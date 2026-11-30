use crate::player::PlayerUi;
use crate::shell::shell::Shell;
use std::rc::Rc;
impl PlayerUi {
    pub fn set_external_lyrics_enabled(self: &Rc<Self>, value: bool) -> bool {
        self.set_lyrics_setting("lyrics setting", false, |settings| {
            settings.external_lyrics_enabled = value
        })
    }

    pub fn set_save_lyrics_automatically(self: &Rc<Self>, value: bool) -> bool {
        self.set_lyrics_setting("automatic lyrics save setting", false, |settings| {
            settings.save_lyrics_automatically = value
        })
    }

    pub fn update_lyrics_settings(
        self: &Rc<Self>,
        warning_action: &'static str,
        rerender_lyrics: bool,
        update: impl FnOnce(&mut rufin_core::lyrics::UserPreferences) -> bool,
    ) -> bool {
        let updated = self.shell().is_some_and(|shell| {
            shell
                .settings
                .update_app_settings(warning_action, |settings| {
                    update(&mut settings.lyrics.preferences)
                })
                .is_some()
        });
        if !updated {
            return false;
        }
        if rerender_lyrics {
            self.render_lyrics_presentation();
        }
        true
    }

    pub fn set_lyrics_setting(
        self: &Rc<Self>,
        warning_action: &'static str,
        rerender_lyrics: bool,
        edit: impl FnOnce(&mut rufin_core::lyrics::UserPreferences),
    ) -> bool {
        self.update_lyrics_settings(warning_action, rerender_lyrics, move |settings| {
            let previous = settings.clone();
            edit(settings);
            previous != *settings
        })
    }
}

#[derive(Clone, Copy)]
pub enum MediaSettingsPages {
    Lyrics,
    Visualizer,
    Combined,
}

fn present_lyrics_settings_dialog(owner: &Rc<Shell>, pages: MediaSettingsPages, fullscreen: bool) {
    let weak = Rc::downgrade(owner);
    let uses_local_storage: Rc<dyn Fn() -> bool> = Rc::new(move || {
        weak.upgrade()
            .is_some_and(|shell| selected_source_uses_local_lyrics_storage(&shell))
    });
    let weak = Rc::downgrade(owner);
    let appearance_changed: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(shell) = weak.upgrade() {
            shell.appearance.apply(&shell.settings.current.borrow());
        }
    });
    let shell = &owner.player_ui;
    let window = &owner.chrome.window;
    let Some(lyrics) = shell.selected_lyrics() else {
        return;
    };
    // A dialog that was closed has given up its stages: only one still open is shown again.
    if let Some(settings_dialog) = lyrics.settings_dialogs[usize::from(fullscreen)]
        .upgrade()
        .filter(|dialog| dialog.parent().is_some())
    {
        settings_dialog.present(Some(window));
        return;
    }
    drop(lyrics);

    let resource = "player/lyrics/settings.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        dialog: adw::Dialog,
        header: adw::HeaderBar,
        stack: adw::ViewStack,
        switcher: adw::ViewSwitcher,
    });
    let add_page = |content: &gtk::Box, page: &adw::PreferencesPage| {
        stack.add_titled_with_icon(
            content,
            None,
            &page.title(),
            page.icon_name().as_deref().unwrap_or_default(),
        );
    };
    dialog.set_content_width(crate::widgets::layout::large_popup_content_width(760));
    dialog.set_content_height(crate::widgets::layout::large_popup_content_height(
        window.height(),
        720,
    ));
    if matches!(
        pages,
        MediaSettingsPages::Lyrics | MediaSettingsPages::Combined
    ) {
        let (content, page) = build_lyrics_settings(
            shell,
            window,
            &builder,
            uses_local_storage,
            appearance_changed,
            fullscreen,
        );
        add_page(&content, &page);
    }
    if matches!(
        pages,
        MediaSettingsPages::Visualizer | MediaSettingsPages::Combined
    ) {
        let (content, page) = crate::player::visualizer_settings::build_visualizer_settings(shell);
        add_page(&content, &page);
    }
    if matches!(pages, MediaSettingsPages::Combined) {
        header.set_title_widget(Some(&switcher));
    }
    if let Some(lyrics) = shell.selected_lyrics() {
        lyrics.settings_dialogs[usize::from(fullscreen)].set(Some(&dialog));
    }
    // The stages leave with their dialog.
    let weak = Rc::downgrade(shell);
    dialog.connect_closed(move |_| {
        let Some(shell) = weak.upgrade() else {
            return;
        };
        if let Some(lyrics) = shell.selected_lyrics() {
            lyrics.stages[usize::from(fullscreen)].take();
        }
        shell.views.visualizer.stage.take();
        shell.sync_visualizer_state();
    });
    present_light_dismiss_dialog(&dialog, window);
    shell.sync_visible_lyrics_surfaces();
    shell.sync_visualizer_state();
}

use adw::prelude::*;
use localization::{
    default_language_preference, language_option_index, language_options, msgid, tr,
};

use crate::widgets::popup::present_light_dismiss_dialog;
use rufin_core::lyrics::LyricsTextAlignment;
use rufin_core::settings::SettingsSection;

const LYRICS_TEXT_ALIGNMENTS: [LyricsTextAlignment; 3] = [
    LyricsTextAlignment::Left,
    LyricsTextAlignment::Center,
    LyricsTextAlignment::Right,
];

fn build_lyrics_settings(
    shell: &Rc<crate::player::PlayerUi>,
    window: &gtk::ApplicationWindow,
    builder: &gtk::Builder,
    uses_local_storage: Rc<dyn Fn() -> bool>,
    appearance_changed: Rc<dyn Fn()>,
    fullscreen: bool,
) -> (gtk::Box, adw::PreferencesPage) {
    let resource = "player/lyrics/settings.ui";
    crate::objects!(builder, resource, {
        lyrics_page: gtk::Box,
        stage: adw::Clamp,
        stage_host: gtk::Box,
        page: adw::PreferencesPage,
    });
    let Some(window_shell) = shell.shell() else {
        return (lyrics_page, page);
    };
    // The lines as the pane this dialog was opened from shows them.
    let pane = crate::player::lyrics::view::LyricsPane::new();
    pane.hide_controls();
    pane.widget().add_css_class(if fullscreen {
        "lyrics-fullscreen"
    } else {
        "lyrics-sidebar"
    });
    pane.widget().set_hexpand(true);
    // The strip keeps its height; the settings under it take the rest.
    pane.widget().set_vexpand(false);
    stage_host.append(pane.widget());
    if let Some(lyrics) = shell.selected_lyrics() {
        lyrics.stages[usize::from(fullscreen)].replace(Some(
            crate::player::lyrics::state::LyricsStage {
                pane,
                host: stage,
                dirty: std::cell::Cell::new(true),
            },
        ));
    }
    let settings = window_shell
        .settings
        .current
        .borrow()
        .lyrics
        .preferences
        .clone();
    crate::objects!(builder, resource, {
        save_automatically: adw::ActionRow,
        automatic_toggle: gtk::Switch,
        storage: adw::ActionRow,
        embed: gtk::ToggleButton,
        sidecar: gtk::ToggleButton,
        translations: adw::SwitchRow,
        language_row: adw::ComboRow,
        furigana: adw::SwitchRow,
        romanization: adw::SwitchRow,
        karaoke: adw::SwitchRow,
        theme_accent: gtk::Box,
        color_button: gtk::Button,
        highlight_color: adw::ActionRow,
        font: adw::ComboRow,
        text_alignment: adw::ComboRow,
        size: gtk::SpinButton,
        size_adjustment: gtk::Adjustment,
        lyrics_reset_group: adw::PreferencesGroup,
        lyrics_reset: gtk::Button,
    });

    automatic_toggle.set_active(settings.save_lyrics_automatically);
    save_automatically.set_sensitive(settings.external_lyrics_enabled);
    let automatic_shell = Rc::clone(shell);
    let automatic_switch = automatic_toggle.clone();
    save_automatically.connect_activated(move |_| {
        let Some(window_shell) = automatic_shell.shell() else {
            return;
        };
        if window_shell
            .settings
            .current
            .borrow()
            .lyrics
            .preferences
            .save_lyrics_automatically
        {
            automatic_shell.set_save_lyrics_automatically(false);
            automatic_switch.set_active(false);
            automatic_switch.set_state(false);
            return;
        }
        let confirm = adw::AlertDialog::builder()
            .heading(tr("Save lyrics automatically"))
            .body(tr(msgid("This will overwrite your lyrics file with what Rufin fetched, it may be a better experience to use a dedicated program or plugin to fetch lyrics instead.")))
            .build();
        confirm.add_response("cancel", &tr("Cancel"));
        confirm.add_response("confirm", &tr("Confirm"));
        confirm.set_default_response(Some("cancel"));
        confirm.set_close_response("cancel");
        let shell = Rc::clone(&automatic_shell);
        let toggle = automatic_switch.clone();
        confirm.choose(
            Some(&window_shell.chrome.window),
            None::<&gtk::gio::Cancellable>,
            move |response| {
                if response.as_str() != "confirm" {
                    return;
                }
                shell.set_save_lyrics_automatically(true);
                toggle.set_active(true);
                toggle.set_state(true);
            },
        );
    });
    embed.set_active(!settings.save_lyrics_as_sidecar);
    sidecar.set_active(settings.save_lyrics_as_sidecar);
    storage.set_visible(uses_local_storage());
    let storage_shell = Rc::clone(shell);
    sidecar.connect_toggled(move |button| {
        storage_shell.set_lyrics_setting("lyrics storage setting", false, |settings| {
            settings.save_lyrics_as_sidecar = button.is_active()
        });
    });

    let translation_languages = Rc::new(
        language_options()
            .into_iter()
            .filter(|option| option.id != default_language_preference())
            .collect::<Vec<_>>(),
    );
    let language_titles = translation_languages
        .iter()
        .map(|option| option.title.as_str())
        .collect::<Vec<_>>();
    let language_model = gtk::StringList::new(&language_titles);
    language_row.set_model(Some(&language_model));
    let alignment_titles = [tr("Left"), tr("Center"), tr("Right")];
    let alignment_title_refs = alignment_titles
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    text_alignment.set_model(Some(&gtk::StringList::new(&alignment_title_refs)));
    text_alignment.set_selected(lyrics_text_alignment_index(settings.lyrics_text_alignment));
    // Set while the rows show the committed settings: a language, alignment, font or size they
    // cannot show stays saved.
    let syncing = Rc::new(std::cell::Cell::new(false));
    let language_shell = Rc::clone(shell);
    let translation_languages_for_row = Rc::clone(&translation_languages);
    let language_syncing = Rc::clone(&syncing);
    language_row.connect_selected_notify(move |row| {
        if language_syncing.get() {
            return;
        }
        let Some(language) = translation_languages_for_row.get(row.selected() as usize) else {
            return;
        };
        language_shell.set_lyrics_setting("lyrics translation language", false, |settings| {
            settings.preferred_translation_language = language.id.clone()
        });
    });
    let alignment_shell = Rc::clone(shell);
    let alignment_syncing = Rc::clone(&syncing);
    text_alignment.connect_selected_notify(move |row| {
        if alignment_syncing.get() {
            return;
        }
        let Some(alignment) = lyrics_text_alignment_at(row.selected()) else {
            return;
        };
        alignment_shell.set_lyrics_setting("lyrics text alignment", true, |settings| {
            settings.lyrics_text_alignment = alignment
        });
    });
    let translations_shell = Rc::clone(shell);
    let translations_language_row = language_row.clone();
    translations.connect_active_notify(move |row| {
        if translations_shell.set_lyrics_setting("lyrics translation setting", false, |settings| {
            settings.prefer_translations = row.is_active()
        }) {
            translations_language_row.set_sensitive(row.is_active());
        }
    });

    let furigana_shell = Rc::clone(shell);
    furigana.connect_active_notify(move |row| {
        furigana_shell.set_lyrics_setting("lyrics furigana setting", true, |settings| {
            settings.show_furigana = row.is_active()
        });
    });

    let romanization_shell = Rc::clone(shell);
    romanization.connect_active_notify(move |row| {
        romanization_shell.set_lyrics_setting("lyrics Romaji setting", true, |settings| {
            settings.show_romanization = row.is_active()
        });
    });
    let karaoke_shell = Rc::clone(shell);
    karaoke.connect_active_notify(move |row| {
        karaoke_shell.set_lyrics_setting("lyrics karaoke setting", true, |settings| {
            settings.karaoke_mode = row.is_active()
        });
    });
    let color_shell = Rc::clone(shell);
    let color_window = window.downgrade();
    let color_appearance = Rc::clone(&appearance_changed);
    let default_accent = theme_accent.clone();
    let color_title = highlight_color.title();
    color_button.connect_clicked(move |_| {
        let Some(window_shell) = color_shell.shell() else {
            return;
        };
        let initial = window_shell
            .settings
            .current
            .borrow()
            .lyrics
            .preferences
            .lyrics_highlight_color
            .as_deref()
            .and_then(|color| gtk::gdk::RGBA::parse(color).ok());
        let Some(window) = color_window.upgrade() else {
            return;
        };
        let shell = Rc::downgrade(&color_shell);
        let appearance_changed = Rc::clone(&color_appearance);
        let default_probe = default_accent.clone();
        crate::player::color_chooser::present_color_chooser(
            &window,
            &color_title,
            initial,
            move || default_probe.color(),
            // The default follows the accent.
            move |color| {
                if let Some(shell) = shell.upgrade()
                    && shell.set_lyrics_setting("lyrics highlight color", true, |settings| {
                        settings.lyrics_highlight_color = color.as_ref().map(rgba_hex)
                    })
                {
                    appearance_changed();
                }
            },
        );
    });
    let font_families = Rc::new(system_font_families(window));
    let mut font_titles = vec![tr("Default")];
    font_titles.extend(font_families.iter().cloned());
    let font_title_refs = font_titles.iter().map(String::as_str).collect::<Vec<_>>();
    font.set_model(Some(&gtk::StringList::new(&font_title_refs)));
    let font_shell = Rc::clone(shell);
    let font_appearance = Rc::clone(&appearance_changed);
    let selected_families = Rc::clone(&font_families);
    let font_syncing = Rc::clone(&syncing);
    font.connect_selected_notify(move |row| {
        if font_syncing.get() {
            return;
        }
        let family = row
            .selected()
            .checked_sub(1)
            .and_then(|index| selected_families.get(index as usize))
            .cloned();
        let edit = |settings: &mut rufin_core::lyrics::UserPreferences| {
            if fullscreen {
                settings.fullscreen_lyrics_font_family = family;
            } else {
                settings.lyrics_font_family = family;
            }
        };
        if font_shell.set_lyrics_setting("lyrics font family", false, edit) {
            font_appearance();
        }
    });
    let default_size = window_shell
        .settings
        .persistence
        .player_preference_options()
        .default_lyrics_font_size;
    crate::widgets::scale::install_value_reset(&size, &size_adjustment, f64::from(default_size));
    let size_shell = Rc::clone(shell);
    let size_appearance = Rc::clone(&appearance_changed);
    let size_syncing = Rc::clone(&syncing);
    size.connect_value_changed(move |spin| {
        if size_syncing.get() {
            return;
        }
        let size = spin.value().round() as u16;
        let value = (size != default_size).then_some(size);
        let edit = |settings: &mut rufin_core::lyrics::UserPreferences| {
            if fullscreen {
                settings.fullscreen_lyrics_font_size = value;
            } else {
                settings.lyrics_font_size = value;
            }
        };
        if size_shell.set_lyrics_setting("lyrics font size", false, edit) {
            size_appearance();
        }
    });

    // The rows show what every writer commits, a Reset among them.
    let rows = (
        translations.downgrade(),
        language_row.downgrade(),
        furigana.downgrade(),
        romanization.downgrade(),
        karaoke.downgrade(),
        font.downgrade(),
        text_alignment.downgrade(),
        lyrics_reset_group.downgrade(),
    );
    let persistence = window_shell.settings.persistence.clone();
    window_shell
        .settings
        .refresh_while_mapped(&page, move |settings| {
            let (
                Some(translations),
                Some(language_row),
                Some(furigana),
                Some(romanization),
                Some(karaoke),
                Some(font),
                Some(text_alignment),
                Some(reset_group),
            ) = (
                rows.0.upgrade(),
                rows.1.upgrade(),
                rows.2.upgrade(),
                rows.3.upgrade(),
                rows.4.upgrade(),
                rows.5.upgrade(),
                rows.6.upgrade(),
                rows.7.upgrade(),
            )
            else {
                return;
            };
            let preferences = &settings.lyrics.preferences;
            syncing.set(true);
            translations.set_active(preferences.prefer_translations);
            language_row.set_selected(language_option_index(
                translation_languages.as_ref(),
                &preferences.preferred_translation_language,
            ));
            language_row.set_sensitive(preferences.prefer_translations);
            furigana.set_active(preferences.show_furigana);
            romanization.set_active(preferences.show_romanization);
            karaoke.set_active(preferences.karaoke_mode);
            text_alignment.set_selected(lyrics_text_alignment_index(
                preferences.lyrics_text_alignment,
            ));
            let (family, size) = if fullscreen {
                (
                    &preferences.fullscreen_lyrics_font_family,
                    preferences.fullscreen_lyrics_font_size,
                )
            } else {
                (
                    &preferences.lyrics_font_family,
                    preferences.lyrics_font_size,
                )
            };
            font.set_selected(
                family
                    .as_ref()
                    .and_then(|selected| font_families.iter().position(|family| family == selected))
                    .map_or(0, |index| index as u32 + 1),
            );
            size_adjustment.set_value(f64::from(size.unwrap_or(default_size)));
            syncing.set(false);
            reset_group.set_visible(
                !persistence
                    .load()
                    .section_is_default(SettingsSection::LyricsDisplay),
            );
        });
    let reset_shell = Rc::downgrade(shell);
    crate::widgets::settings::connect_confirmed_reset(
        &lyrics_reset,
        Some(SettingsSection::LyricsDisplay),
        move || {
            if let Some(shell) = reset_shell.upgrade()
                && shell.shell().is_some_and(|window_shell| {
                    window_shell
                        .settings
                        .reset_section(SettingsSection::LyricsDisplay)
                })
            {
                shell.render_lyrics_presentation();
                appearance_changed();
            }
        },
    );
    (lyrics_page, page)
}

fn lyrics_text_alignment_index(alignment: LyricsTextAlignment) -> u32 {
    match alignment {
        LyricsTextAlignment::Left => 0,
        LyricsTextAlignment::Center => 1,
        LyricsTextAlignment::Right => 2,
    }
}

fn lyrics_text_alignment_at(index: u32) -> Option<LyricsTextAlignment> {
    LYRICS_TEXT_ALIGNMENTS.get(index as usize).copied()
}

fn system_font_families(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
    let Some(font_map) = widget.pango_context().font_map() else {
        return Vec::new();
    };
    let mut families = font_map
        .list_families()
        .into_iter()
        .map(|family| family.name().to_string())
        .collect::<Vec<_>>();
    families.sort_unstable();
    families.dedup();
    families
}

fn rgba_hex(color: &gtk::gdk::RGBA) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (color.red() * 255.0).round() as u8,
        (color.green() * 255.0).round() as u8,
        (color.blue() * 255.0).round() as u8,
    )
}

pub(crate) fn connect_lyrics_settings_controls(shell: &Rc<Shell>) {
    let settings_shell = Rc::downgrade(shell);
    shell
        .player_ui
        .right_panel
        .visualizer_settings
        .connect_clicked(move |_| {
            if let Some(shell) = settings_shell.upgrade() {
                present_lyrics_settings_dialog(&shell, MediaSettingsPages::Visualizer, false);
            }
        });
    let Some(lyrics) = shell.player_ui.selected_lyrics() else {
        return;
    };
    for (pane, fullscreen) in [
        (lyrics.right_pane.clone(), false),
        (lyrics.fullscreen_pane.clone(), true),
    ] {
        let settings_shell = Rc::downgrade(shell);
        pane.connect_settings_clicked(move || {
            if let Some(shell) = settings_shell.upgrade() {
                let player = &shell.player_ui;
                let (lyrics, visualizer) = if fullscreen {
                    let parts = &player.views.fullscreen_player;
                    (parts.lyrics_enabled.get(), parts.visualizer_enabled.get())
                } else {
                    (
                        player.lyrics.panel_visible.get(),
                        player.right_panel.visualizer_visible.get()
                            && shell.settings.current.borrow().right_panel.combined,
                    )
                };
                let pages = match (lyrics, visualizer) {
                    (true, true) => MediaSettingsPages::Combined,
                    (false, true) => MediaSettingsPages::Visualizer,
                    _ => MediaSettingsPages::Lyrics,
                };
                present_lyrics_settings_dialog(&shell, pages, fullscreen);
            }
        });
    }
}
fn selected_source_uses_local_lyrics_storage(shell: &Shell) -> bool {
    let Some(source_id) = shell
        .selected_library()
        .as_deref()
        .map(|selected| selected.source_id.clone())
    else {
        return false;
    };
    shell
        .source
        .configured
        .borrow()
        .sources
        .iter()
        .find(|source| source.id == source_id)
        .is_some_and(|source| source.stores_lyrics_locally)
}
