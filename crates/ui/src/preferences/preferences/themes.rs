use crate::preferences::appearance::ApplicationAppearance;
use crate::shell::shell::Shell;
use adw::prelude::*;
use gtk::glib;
use rufin_core::settings::{AccentPreference, ThemePreference};
use rufin_core::themes::{Accent, PreviewColor, Theme};
use std::rc::Rc;

/// The theme picker. `titled` names its group where no header does, as on the first run.
pub(super) fn page(shell: &Rc<Shell>, titled: bool) -> adw::PreferencesPage {
    let resource = "preferences/theme.ui";
    let builder = crate::ui_resource::builder(resource);
    bind(shell, &builder, resource);
    crate::objects!(builder, resource, {
        theme_page: adw::PreferencesPage, theme_group: adw::PreferencesGroup,
    });
    if titled {
        theme_group.set_title(&theme_page.title());
    }
    theme_page
}

pub(super) fn bind(shell: &Rc<Shell>, builder: &gtk::Builder, resource: &str) {
    crate::objects!(builder, resource, {
        theme_grid: gtk::FlowBox, theme_errors: gtk::Label,
        themes_folder: gtk::Button, themes_reload: gtk::Button,
        standard_accent: gtk::SingleSelection, standard_themes: gtk::StringList,
    });
    standard_accent.set_selected(
        AccentPreference::ALL
            .iter()
            .position(|accent| {
                *accent == shell.settings.current.borrow().appearance.accent_preference
            })
            .unwrap_or_default() as u32,
    );
    let weak = Rc::downgrade(shell);
    standard_accent.connect_selected_notify(move |dropdown| {
        let Some(shell) = weak.upgrade() else { return };
        let Some(accent) = AccentPreference::ALL.get(dropdown.selected() as usize) else {
            return;
        };
        if let Some(settings) =
            shell
                .settings
                .set_app_setting("accent setting", *accent, |settings| {
                    &mut settings.appearance.accent_preference
                })
        {
            shell.appearance.apply(&settings);
            shell.publish_controller_appearance();
        }
    });
    let weak = Rc::downgrade(shell);
    let reload_button = themes_reload.downgrade();
    themes_folder.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            let folder = ApplicationAppearance::folder();
            let created = match rufin_core::themes::create_folder(&folder) {
                Ok(created) => created,
                Err(error) => {
                    shell
                        .control_feedback
                        .show_feedback_toast(localization::tr_with(
                            "Could not open folder: {error}",
                            &[("error", &error.to_string())],
                        ));
                    return;
                }
            };
            if created && let Some(button) = reload_button.upgrade() {
                button.emit_clicked();
            }
            super::open_folder(&shell, gtk::gio::File::for_path(folder));
        }
    });
    theme_errors.set_text(&shell.appearance.errors.borrow().join("\n"));
    theme_errors.set_visible(!shell.appearance.errors.borrow().is_empty());
    populate(shell, &theme_grid, &standard_accent, &standard_themes);
    let weak = Rc::downgrade(shell);
    let grid = theme_grid.downgrade();
    let errors = theme_errors.downgrade();
    let dropdown = standard_accent.downgrade();
    let reload = move || {
        let (Some(shell), Some(grid), Some(errors), Some(dropdown)) = (
            weak.upgrade(),
            grid.upgrade(),
            errors.upgrade(),
            dropdown.upgrade(),
        ) else {
            return;
        };
        let messages = shell.appearance.reload();
        errors.set_text(&messages.join("\n"));
        errors.set_visible(!messages.is_empty());
        let settings = shell.settings.current.borrow().clone();
        shell.appearance.apply(&settings);
        shell.publish_controller_appearance();
        populate(&shell, &grid, &dropdown, &standard_themes);
    };
    themes_reload.connect_clicked(move |_| reload());
}

fn populate(
    shell: &Rc<Shell>,
    grid: &gtk::FlowBox,
    standard_accent: &gtk::SingleSelection,
    names: &gtk::StringList,
) {
    grid.remove_all();
    let standard_colors: Vec<_> = AccentPreference::ALL
        .iter()
        .enumerate()
        .map(|(index, preference)| Accent {
            name: standard_accent
                .item(index as u32)
                .and_downcast::<gtk::StringObject>()
                .unwrap()
                .string()
                .into(),
            color: preference.color().map(String::from).unwrap_or_else(|| {
                shell
                    .appearance
                    .system_style
                    .accent_color_rgba()
                    .to_string()
            }),
            foreground: "#ffffff".into(),
        })
        .collect();
    let themes = shell.appearance.themes.borrow().clone();
    let shapes = Rc::new(rufin_core::themes::preview());
    let choices = std::iter::once(None).chain(themes.iter().map(Some));
    let mut group = None;
    for (index, theme) in choices.enumerate() {
        let resource = "preferences/theme_tile.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            tile: gtk::Box, select: gtk::ToggleButton, preview: gtk::DrawingArea,
            name: gtk::Label, accent: gtk::DropDown, edit: gtk::Button, panes: gtk::MenuButton,
        });
        // System follows Light or Dark, so its tile sets both of theirs.
        match theme {
            Some(theme) => bind_panes(shell, &panes, &[(theme, None)]),
            None => bind_panes(
                shell,
                &panes,
                &[
                    (&themes[0], Some(localization::tr("Raised panes in Light"))),
                    (&themes[1], Some(localization::tr("Raised panes in Dark"))),
                ],
            ),
        }
        if let Some(path) = theme.and_then(|theme| theme.path.as_ref()) {
            edit.set_visible(true);
            let file = gtk::gio::File::for_path(path);
            let weak = Rc::downgrade(shell);
            edit.connect_clicked(move |_| {
                let Some(shell) = weak.upgrade() else { return };
                let file = file.clone();
                gtk::glib::spawn_future_local(async move {
                    if let Err(error) = gtk::FileLauncher::new(Some(&file))
                        .launch_future(Some(&shell.chrome.window))
                        .await
                    {
                        if !error.matches(gtk::DialogError::Dismissed)
                            && !error.matches(gtk::DialogError::Cancelled)
                        {
                            shell
                                .control_feedback
                                .show_feedback_toast(localization::tr_with(
                                    "Could not open file: {error}",
                                    &[("error", &error.to_string())],
                                ));
                        }
                    }
                });
            });
        }
        let preference = match index {
            0 => ThemePreference::System,
            1 => ThemePreference::Light,
            2 => ThemePreference::Dark,
            _ => ThemePreference::Named(theme.unwrap().id.clone()),
        };
        let title = if index < 3 {
            names.string(index as u32).unwrap().to_string()
        } else {
            theme.unwrap().name.clone()
        };
        name.set_text(&title);
        select.set_tooltip_text(Some(&title));
        select.update_property(&[gtk::accessible::Property::Label(&title)]);
        select.set_group(group.as_ref());
        if group.is_none() {
            group = Some(select.clone());
        }
        // The ring goes around the whole tile, which the button is only the picture of.
        select.connect_active_notify(glib::clone!(
            #[weak]
            tile,
            move |select| {
                if select.is_active() {
                    tile.add_css_class("selected");
                } else {
                    tile.remove_css_class("selected");
                }
            }
        ));
        select
            .set_active(shell.settings.current.borrow().appearance.theme_preference == preference);
        let weak = Rc::downgrade(shell);
        let selection = preference.clone();
        select.connect_toggled(move |button| {
            if !button.is_active() {
                return;
            }
            let Some(shell) = weak.upgrade() else { return };
            if let Some(settings) =
                shell
                    .settings
                    .set_app_setting("theme setting", selection.clone(), |settings| {
                        &mut settings.appearance.theme_preference
                    })
            {
                shell.appearance.apply(&settings);
                shell.publish_controller_appearance();
            }
        });

        grid.insert(&tile, -1);
        let weak = Rc::downgrade(shell);
        let shapes = shapes.clone();
        preview.set_draw_func(move |area, context, width, height| {
            let Some(shell) = weak.upgrade() else { return };
            let themes = shell.appearance.themes.borrow();
            let settings = shell.settings.current.borrow();
            let (width, height) = (f64::from(width), f64::from(height));
            let rounded = |x: f64, y: f64, width: f64, height: f64, radius: f64| {
                use std::f64::consts::{FRAC_PI_2, PI};
                context.new_sub_path();
                context.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
                context.arc(
                    x + width - radius,
                    y + height - radius,
                    radius,
                    0.0,
                    FRAC_PI_2,
                );
                context.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
                context.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
                context.close_path();
            };
            let icons = gtk::IconTheme::for_display(&area.display());
            let draw = |theme: &rufin_core::themes::Theme| {
                let base = &themes[usize::from(theme.mode == rufin_core::themes::Mode::Dark)];
                let chosen = theme.accent(
                    settings
                        .appearance
                        .theme_accents
                        .get(&theme.id)
                        .map(String::as_str),
                );
                let accent = chosen
                    .and_then(|accent| gtk::gdk::RGBA::parse(&accent.color).ok())
                    .or_else(|| {
                        settings
                            .appearance
                            .accent_preference
                            .color()
                            .and_then(|value| gtk::gdk::RGBA::parse(value).ok())
                    })
                    .unwrap_or_else(|| shell.appearance.system_style.accent_color_rgba());
                let accent_text = chosen
                    .and_then(|accent| gtk::gdk::RGBA::parse(&accent.foreground).ok())
                    .unwrap_or(gtk::gdk::RGBA::WHITE);
                for shape in shapes.iter() {
                    let color = match shape.color {
                        PreviewColor::Accent => accent,
                        PreviewColor::AccentText => accent_text,
                        named => theme
                            .colors
                            .get(named.name())
                            .or_else(|| base.colors.get(named.name()))
                            .and_then(|value| gtk::gdk::RGBA::parse(value).ok())
                            .unwrap_or(gtk::gdk::RGBA::new(0.0, 0.0, 6.0 / 255.0, 0.8)),
                    };
                    let color = color.with_alpha(color.alpha() * shape.alpha);
                    let (x, y) = (f64::from(shape.x), f64::from(shape.y));
                    let (width, height) = (f64::from(shape.width), f64::from(shape.height));
                    let Some(name) = shape.icon else {
                        context.set_source_rgba(
                            f64::from(color.red()),
                            f64::from(color.green()),
                            f64::from(color.blue()),
                            f64::from(color.alpha()),
                        );
                        rounded(x, y, width, height, f64::from(shape.radius));
                        let _ = context.fill();
                        continue;
                    };
                    let snapshot = gtk::Snapshot::new();
                    icons
                        .lookup_icon(
                            name,
                            &[],
                            shape.width.ceil() as i32,
                            area.scale_factor(),
                            gtk::TextDirection::None,
                            gtk::IconLookupFlags::empty(),
                        )
                        .snapshot_symbolic(&snapshot, width, height, &[color]);
                    if let Some(node) = snapshot.to_node() {
                        let _ = context.save();
                        context.translate(x, y);
                        node.draw(context);
                        let _ = context.restore();
                    }
                }
            };
            if index > 0 {
                draw(&themes[index - 1]);
                return;
            }
            // System shows both: light above the diagonal, dark below it.
            for (theme, corner) in [(&themes[0], (0.0, 0.0)), (&themes[1], (width, height))] {
                let _ = context.save();
                context.move_to(width, 0.0);
                context.line_to(0.0, height);
                context.line_to(corner.0, corner.1);
                context.close_path();
                context.clip();
                draw(theme);
                let _ = context.restore();
            }
        });
        if theme.is_none_or(|theme| theme.accents.is_empty()) {
            let redraw = gtk::glib::closure_local!(
                #[watch]
                preview,
                move |_object: gtk::glib::Object, _property: gtk::glib::ParamSpec| {
                    preview.queue_draw();
                }
            );
            standard_accent.connect_closure("notify::selected", false, redraw.clone());
            shell
                .appearance
                .system_style
                .connect_closure("notify::accent-color", false, redraw);
        }
        accent.set_visible(index < 3 || theme.is_some_and(|theme| theme.accents.len() > 1));
        if index < 3 {
            accent.set_model(Some(standard_accent));
            standard_accent
                .bind_property("selected", &accent, "selected")
                .bidirectional()
                .sync_create()
                .build();
        }
        if let Some(theme) = theme.filter(|theme| theme.accents.len() > 1) {
            accent.set_model(Some(&gtk::StringList::new(
                &theme
                    .accents
                    .iter()
                    .map(|accent| accent.name.as_str())
                    .collect::<Vec<_>>(),
            )));
            let selected = theme
                .accent(
                    shell
                        .settings
                        .current
                        .borrow()
                        .appearance
                        .theme_accents
                        .get(&theme.id)
                        .map(String::as_str),
                )
                .unwrap();
            accent.set_selected(
                theme
                    .accents
                    .iter()
                    .position(|accent| accent.name == selected.name)
                    .unwrap() as u32,
            );
            let weak = Rc::downgrade(shell);
            let theme = theme.clone();
            let button = select.downgrade();
            let preview = preview.downgrade();
            accent.connect_selected_notify(move |dropdown| {
                let Some(shell) = weak.upgrade() else { return };
                let Some(accent) = theme.accents.get(dropdown.selected() as usize) else {
                    return;
                };
                if let Some(settings) =
                    shell
                        .settings
                        .update_app_settings("theme accent setting", |settings| {
                            let changed = settings.appearance.theme_preference != preference
                                || settings.appearance.theme_accents.get(&theme.id)
                                    != Some(&accent.name);
                            settings.appearance.theme_preference = preference.clone();
                            settings
                                .appearance
                                .theme_accents
                                .insert(theme.id.clone(), accent.name.clone());
                            changed
                        })
                {
                    shell.appearance.apply(&settings);
                    shell.publish_controller_appearance();
                    if let Some(preview) = preview.upgrade() {
                        preview.queue_draw();
                    }
                    if let Some(button) = button.upgrade() {
                        button.set_active(true);
                    }
                }
            });
        }
        if accent.is_visible() {
            let colors = if index < 3 {
                &standard_colors
            } else {
                &theme.unwrap().accents
            };
            accent.set_factory(Some(&accent_factory(colors, false)));
            accent.set_list_factory(Some(&accent_factory(colors, true)));
            let tooltip = |dropdown: &gtk::DropDown| {
                if let Some(value) = dropdown.selected_item().and_downcast::<gtk::StringObject>() {
                    dropdown.set_tooltip_text(Some(&value.string()));
                }
            };
            tooltip(&accent);
            accent.connect_selected_notify(tooltip);
        }
    }
}

/// A tile's pane menu: one choice of pane style for each of `themes`, under its title when given.
fn bind_panes(shell: &Rc<Shell>, button: &gtk::MenuButton, themes: &[(&Theme, Option<String>)]) {
    use rufin_core::settings::PaneStyle;
    let key = |style: PaneStyle| match style {
        PaneStyle::All => "all",
        PaneStyle::ContentOnly => "content-only",
        PaneStyle::Flat => "flat",
    };
    let actions = gtk::gio::SimpleActionGroup::new();
    let menu = gtk::gio::Menu::new();
    let mut choices = Vec::new();
    for (index, (theme, title)) in themes.iter().enumerate() {
        let name = format!("panes-{index}");
        let action = gtk::gio::SimpleAction::new_stateful(
            &name,
            Some(glib::VariantTy::STRING),
            &key(PaneStyle::All).to_variant(),
        );
        choices.push((action.clone(), theme.id.clone()));
        let weak = Rc::downgrade(shell);
        let id = theme.id.clone();
        action.connect_change_state(move |action, value| {
            let Some(shell) = weak.upgrade() else { return };
            let Some(chosen) = value.and_then(|value| value.str()).and_then(|value| {
                PaneStyle::ALL
                    .into_iter()
                    .find(|style| key(*style) == value)
            }) else {
                return;
            };
            action.set_state(&key(chosen).to_variant());
            if let Some(settings) =
                shell
                    .settings
                    .update_app_settings("theme panes setting", |settings| {
                        let panes = &mut settings.appearance.theme_panes;
                        let before = panes.get(&id).copied().unwrap_or_default();
                        if chosen == PaneStyle::All {
                            panes.remove(&id);
                        } else {
                            panes.insert(id.clone(), chosen);
                        }
                        before != chosen
                    })
            {
                shell.appearance.apply(&settings);
                shell.publish_controller_appearance();
            }
        });
        actions.add_action(&action);
        let section = gtk::gio::Menu::new();
        for style in PaneStyle::ALL {
            section.append(
                Some(&localization::tr(style.title())),
                Some(&format!("tile.{name}::{}", key(style))),
            );
        }
        menu.append_section(
            title.as_deref().or(Some(&localization::tr("Raised panes"))),
            &section,
        );
    }
    button.insert_action_group("tile", Some(&actions));
    button.set_menu_model(Some(&menu));
    // Another tile's menu may have changed a style since, as System's does Light's and Dark's.
    let weak = Rc::downgrade(shell);
    button.set_create_popup_func(move |_| {
        let Some(shell) = weak.upgrade() else { return };
        let settings = shell.settings.current.borrow();
        for (action, id) in &choices {
            let style = settings
                .appearance
                .theme_panes
                .get(id)
                .copied()
                .unwrap_or_default();
            action.set_state(&key(style).to_variant());
        }
    });
}

fn accent_factory(accents: &[Accent], show_name: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let accents = accents.to_vec();
    factory.connect_setup(move |_, object| {
        let list_item = object.downcast_ref::<gtk::ListItem>().unwrap();
        let resource = "preferences/theme_accent.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, { item: gtk::Box, label: gtk::Label, swatch: gtk::Box });
        label.set_visible(show_name);
        let provider = gtk::CssProvider::new();
        #[allow(deprecated)]
        swatch
            .style_context()
            .add_provider(&provider, crate::preferences::appearance::PRIORITY_APP_BASE);
        let accents = accents.clone();
        list_item.connect_item_notify(move |list_item| {
            let Some(value) = list_item.item().and_downcast::<gtk::StringObject>() else {
                return;
            };
            label.set_text(&value.string());
            if let Some(accent) = accents.iter().find(|accent| accent.name == value.string()) {
                provider.load_from_string(&format!("* {{ background: {}; }}", accent.color));
            }
        });
        list_item.set_child(Some(&item));
    });
    factory
}
