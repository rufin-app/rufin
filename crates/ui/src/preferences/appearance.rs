use rufin_core::settings::{AccentPreference, Settings, ThemePreference};

use rufin_core::themes::{Mode, Theme};
use std::{cell::RefCell, path::PathBuf};

/// Provider priorities sit above `GTK_STYLE_PROVIDER_PRIORITY_USER` (`~/.config/gtk-4.0/gtk.css`)
/// so legacy GTK3-ported desktop themes (`* { padding: 0; }`, SVG switch/titlebutton assets, and
/// opaque button/list borders) are neutralized before libadwaita and Musid's own theme layers run.
pub const PRIORITY_RESET: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;
pub const PRIORITY_ADWAITA: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 2;
pub const PRIORITY_APP_BASE: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 3;
pub const PRIORITY_APP_SIZE: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 4;
pub const PRIORITY_APP_OVERRIDE: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 5;
pub const PRIORITY_APP_MOTION: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 6;

const LEGACY_USER_THEME_RESET_CSS: &str = r#"
window, dialog, headerbar, actionbar, searchbar,
list, listview, columnview, row,
button, menubutton, togglebutton, splitbutton,
switch, switch > slider, switch > image,
checkbutton, radiobutton, check, radio,
entry, text, spinbutton, dropdown,
scale, scale > trough, scale > trough > highlight, scale > trough > fill, scale > trough > slider,
progressbar, progressbar > trough, progressbar > trough > progress,
popover > contents, popover > arrow,
notebook, tabbar, tab,
windowcontrols, windowcontrols > button, windowcontrols > button > image {
  background-image: none;
  background-color: transparent;
  border-style: none;
  border-width: 0;
  border-color: transparent;
  box-shadow: none;
  text-shadow: none;
  -gtk-icon-shadow: none;
}
check, radio, arrow, expander {
  -gtk-icon-source: none;
}
switch, switch > slider {
  font-size: 1rem;
  min-width: 0;
  min-height: 0;
  color: inherit;
}
windowcontrols > button,
windowcontrols > button.close,
windowcontrols > button.maximize,
windowcontrols > button.minimize,
windowcontrols > button:hover,
windowcontrols > button:active,
windowcontrols > button:focus,
windowcontrols > button:backdrop {
  color: inherit;
  min-width: 0;
  min-height: 0;
  opacity: 1;
}
windowcontrols > button > image {
  color: inherit;
  opacity: 1;
  -gtk-icon-size: 16px;
}
"#;

pub struct ApplicationAppearance {
    override_provider: gtk::CssProvider,
    pub themes: RefCell<Vec<Theme>>,
    pub errors: RefCell<Vec<String>>,
    pub system_style: adw::StyleManager,
}

impl ApplicationAppearance {
    pub fn install() -> Self {
        let appearance = Self {
            override_provider: gtk::CssProvider::new(),
            themes: RefCell::new(Vec::new()),
            errors: RefCell::new(Vec::new()),
            // A manager without a display observes the OS without forcing its scheme on the app.
            system_style: gtk::glib::Object::new(),
        };
        for error in appearance.reload() {
            tracing::warn!(%error, "could not load theme");
        }
        let override_provider = &appearance.override_provider;
        let Some(display) = gtk::gdk::Display::default() else {
            return appearance;
        };

        // libadwaita leaves its stylesheet out under a forced GTK_THEME, and with it the colors
        // style.css reads. The built-in Light and Dark palettes stand in below every provider.
        let fallback_provider = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &display,
            &fallback_provider,
            gtk::STYLE_PROVIDER_PRIORITY_FALLBACK,
        );
        let palettes = {
            let themes = appearance.themes.borrow();
            [Mode::Light, Mode::Dark].map(|mode| {
                format!(
                    ":root {{\n{}}}\n",
                    palette_css(
                        &themes,
                        &themes[usize::from(mode == Mode::Dark)],
                        None,
                        AccentPreference::Blue,
                    )
                )
            })
        };
        let apply_fallback = move |style: &adw::StyleManager| {
            fallback_provider.load_from_string(&palettes[usize::from(style.is_dark())]);
        };
        let style = adw::StyleManager::default();
        apply_fallback(&style);
        style.connect_dark_notify(apply_fallback);

        let reset_provider = gtk::CssProvider::new();
        reset_provider.load_from_string(LEGACY_USER_THEME_RESET_CSS);
        gtk::style_context_add_provider_for_display(&display, &reset_provider, PRIORITY_RESET);

        let adw_provider = gtk::CssProvider::new();
        adw_provider.load_from_resource("/org/gnome/Adwaita/styles/gtk.css");
        let base_provider = gtk::CssProvider::new();
        // A provider answers its color scheme and contrast queries from its own properties, not
        // from libadwaita's, so Adwaita's base, style.css's and the theme's follow the style manager.
        let follow_style = {
            let providers = [
                adw_provider.clone(),
                base_provider.clone(),
                override_provider.clone(),
            ];
            move |style: &adw::StyleManager| {
                for provider in &providers {
                    provider.set_prefers_color_scheme(if style.is_dark() {
                        gtk::InterfaceColorScheme::Dark
                    } else {
                        gtk::InterfaceColorScheme::Light
                    });
                    provider.set_prefers_contrast(if style.is_high_contrast() {
                        gtk::InterfaceContrast::More
                    } else {
                        gtk::InterfaceContrast::NoPreference
                    });
                }
            }
        };
        follow_style(&style);
        style.connect_dark_notify(follow_style.clone());
        style.connect_high_contrast_notify(follow_style);
        gtk::style_context_add_provider_for_display(&display, &adw_provider, PRIORITY_ADWAITA);
        base_provider.load_from_resource("/app/rufin/rufin/ui/style.css");
        gtk::style_context_add_provider_for_display(&display, &base_provider, PRIORITY_APP_BASE);
        let size_provider = gtk::CssProvider::new();
        size_provider.load_from_string(&crate::widgets::display::size_css());
        gtk::style_context_add_provider_for_display(&display, &size_provider, PRIORITY_APP_SIZE);
        gtk::style_context_add_provider_for_display(
            &display,
            override_provider,
            PRIORITY_APP_OVERRIDE,
        );
        let motion_provider = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &display,
            &motion_provider,
            PRIORITY_APP_MOTION,
        );
        let gtk_settings = gtk::Settings::for_display(&display);
        let apply_motion = move |settings: &gtk::Settings| {
            motion_provider.load_from_string(if settings.is_gtk_enable_animations() {
                ""
            } else {
                "* { transition: none; animation: none; }"
            });
        };
        apply_motion(&gtk_settings);
        gtk_settings.connect_gtk_enable_animations_notify(apply_motion);

        appearance
    }

    pub fn folder() -> PathBuf {
        rufin_core::paths::roots().config_dir().join("themes")
    }

    pub fn reload(&self) -> Vec<String> {
        let (custom, mut errors) = rufin_core::themes::custom(&Self::folder());
        let mut themes = rufin_core::themes::builtins();
        for theme in custom {
            let provider = gtk::CssProvider::new();
            let failures = std::rc::Rc::new(RefCell::new(Vec::new()));
            let output = failures.clone();
            provider.connect_parsing_error(move |_, _, error| {
                if error.is::<gtk::CssParserError>() {
                    output.borrow_mut().push(error.to_string());
                }
            });
            // Parse values as colors too: custom property declarations alone accept invalid colors.
            let colors = theme
                .colors
                .iter()
                .filter(|(key, _)| key.ends_with("-color"))
                .map(|(_, value)| value)
                .chain(
                    theme
                        .accents
                        .iter()
                        .flat_map(|accent| [&accent.color, &accent.foreground]),
                );
            let mut css = format!(
                ":root {{ {} }}",
                palette_css(&themes, &theme, None, AccentPreference::System)
            );
            for color in colors {
                css.push_str(&format!("* {{ color: {color}; }}"));
            }
            provider.load_from_string(&css);
            if failures.borrow().is_empty() {
                themes.push(theme);
            } else {
                errors.push(format!("{}: {}", theme.name, failures.borrow().join("\n")));
            }
        }
        *self.themes.borrow_mut() = themes;
        *self.errors.borrow_mut() = errors.clone();
        errors
    }

    pub fn apply(&self, settings: &Settings) {
        if let Some(gtk_settings) = gtk::Settings::default() {
            if settings.application.reduce_motion {
                gtk_settings.set_gtk_enable_animations(false);
            } else {
                gtk_settings.reset_property("gtk-enable-animations");
            }
        }
        crate::widgets::artwork::set_fit_covers(settings.application.fit_covers);
        // Grids read these from their window, so a change shows on every cover at once.
        for window in gtk::Window::list_toplevels() {
            for (class, on) in [
                (
                    crate::widgets::cover_controls::GRID_FAVORITE_BADGES_CLASS,
                    settings.application.grid_favorite_badges,
                ),
                (
                    crate::widgets::cover_controls::GRID_STAR_RATINGS_CLASS,
                    settings.application.grid_star_ratings,
                ),
                (
                    crate::widgets::cover_controls::FIT_COVERS_CLASS,
                    settings.application.fit_covers,
                ),
            ] {
                if on {
                    gtk::prelude::WidgetExt::add_css_class(&window, class);
                } else {
                    gtk::prelude::WidgetExt::remove_css_class(&window, class);
                }
            }
        }
        let themes = self.themes.borrow();
        adw::StyleManager::default()
            .set_color_scheme(color_scheme(&settings.appearance.theme_preference, &themes));
        self.override_provider
            .load_from_string(&appearance_override_css(settings, &themes));
    }
}

fn color_scheme(preference: &ThemePreference, themes: &[Theme]) -> adw::ColorScheme {
    match preference.selected(themes).map(|theme| theme.mode) {
        None => adw::ColorScheme::PreferLight,
        Some(Mode::Light) => adw::ColorScheme::ForceLight,
        Some(Mode::Dark) => adw::ColorScheme::ForceDark,
    }
}

fn palette_css(
    themes: &[Theme],
    theme: &Theme,
    accent: Option<&str>,
    standard_accent: AccentPreference,
) -> String {
    let colors = theme.colors(themes, accent);
    let mut css = String::new();
    for (key, value) in colors {
        css.push_str(&format!("  --{key}: {value};\n"));
    }
    if theme.accents.is_empty()
        && let Some(color) = standard_accent.color()
    {
        append_accent(&mut css, color, "#ffffff");
    }
    css
}

fn append_accent(css: &mut String, color: &str, foreground: &str) {
    css.push_str(&format!("  --accent-bg-color: {color};\n  --accent-fg-color: {foreground};\n  --accent-color: oklab(from var(--accent-bg-color) var(--standalone-color-oklab));\n"));
}

fn appearance_override_css(settings: &Settings, themes: &[Theme]) -> String {
    let mut css = String::from(":root {\n");
    let theme = settings.appearance.theme_preference.selected(themes);
    if let Some(theme) = theme {
        // Light and Dark keep inheriting the system accent when no override is selected.
        if matches!(
            settings.appearance.theme_preference,
            ThemePreference::Light | ThemePreference::Dark
        ) {
            for (key, value) in &theme.colors {
                css.push_str(&format!("  --{key}: {value};\n"));
            }
        } else {
            css.push_str(&palette_css(
                themes,
                theme,
                settings
                    .appearance
                    .theme_accents
                    .get(&theme.id)
                    .map(String::as_str),
                settings.appearance.accent_preference,
            ));
        }
    }
    if (theme.is_none()
        || !matches!(
            settings.appearance.theme_preference,
            ThemePreference::Named(_)
        ))
        && let Some(color) = settings.appearance.accent_preference.color()
    {
        append_accent(&mut css, color, "#ffffff");
    }
    let panes = |theme: &Theme| {
        let style = settings
            .appearance
            .theme_panes
            .get(&theme.id)
            .copied()
            .unwrap_or_default();
        rufin_core::themes::pane_colors(style)
            .iter()
            .map(|(key, value)| format!("  {key}: {value};\n"))
            .collect::<String>()
    };
    if let Some(theme) = theme {
        css.push_str(&panes(theme));
    }
    let lyrics = &settings.lyrics;
    if let Some(color) = lyrics.preferences.lyrics_highlight_color.as_deref() {
        css.push_str("  --lyrics-highlight-color: ");
        css.push_str(color);
        css.push_str(";\n");
    }
    css.push_str("}\n");
    // System shows Light's panes or Dark's, as it shows their colors.
    if theme.is_none() {
        for (scheme, theme) in [("light", &themes[0]), ("dark", &themes[1])] {
            css.push_str(&format!(
                "@media (prefers-color-scheme: {scheme}) {{\n:root {{\n{}}}\n}}\n",
                panes(theme)
            ));
        }
    }
    let preferences = &lyrics.preferences;
    // The current line is drawn at the chosen size, the others smaller and fainter, each from
    // the side the lines are aligned to.
    css.push_str(&format!(
        ".lyrics-line {{ opacity: {}; transform: scale({}); transform-origin: {} center; }}\n\
         .lyrics-row-active .lyrics-line {{ opacity: 1; transform: none; }}\n\
         .lyrics-row {{ padding-top: {spacing}px; padding-bottom: {spacing}px; }}\n",
        preferences.inactive_lyrics_opacity,
        preferences.inactive_lyrics_scale,
        match preferences.lyrics_alignment {
            rufin_core::lyrics::LyricsAlignment::Start => "left",
            rufin_core::lyrics::LyricsAlignment::Center => "center",
            rufin_core::lyrics::LyricsAlignment::End => "right",
        },
        spacing = f64::from(preferences.lyrics_line_spacing) / 2.0,
    ));
    for (scope, family, size) in [
        (
            ".lyrics-sidebar",
            &lyrics.preferences.lyrics_font_family,
            lyrics.preferences.lyrics_font_size,
        ),
        (
            ".lyrics-fullscreen",
            &lyrics.preferences.fullscreen_lyrics_font_family,
            lyrics.preferences.fullscreen_lyrics_font_size,
        ),
    ] {
        let selectors = [
            ".lyrics-line",
            ".lyrics-instrumental",
            ".lyrics-furigana",
            ".lyrics-romanization",
            ".lyrics-reading-surface",
            ".lyrics-cue",
            ".lyrics-translation",
        ]
        .map(|class| format!("{scope} {class}"))
        .join(", ");
        if let Some(family) = family.as_deref() {
            css.push_str(&selectors);
            css.push_str(" { font-family: '");
            css.push_str(&family.replace('\\', "\\\\").replace('\'', "\\'"));
            css.push_str("', sans-serif; }\n");
        }
        if let Some(size) = size {
            // The setting is in pixels at the default text scale; points follow the text scale.
            let points = f64::from(size) * 0.75;
            // Romaji and translations keep their share of the lyrics' size.
            let companion = points * LYRICS_COMPANION_SCALE;
            css.push_str(&format!(
                "{scope} .lyrics-line, {scope} .lyrics-instrumental {{ font-size: {points}pt; }}\n\
                 {scope} .lyrics-romanization, {scope} .lyrics-translation {{ font-size: {companion}pt; }}\n"
            ));
        }
    }
    css
}

/// The size of a line's romaji and translation, as a share of the line's: the stylesheet's
/// 11.25pt under 14.25pt.
const LYRICS_COMPANION_SCALE: f64 = 11.25 / 14.25;

#[cfg(test)]
mod tests {
    use super::*;

    fn css(theme: ThemePreference, accent: AccentPreference) -> String {
        let settings = Settings {
            appearance: rufin_core::settings::AppearancePreferences {
                theme_preference: theme,
                accent_preference: accent,
                ..Default::default()
            },
            ..Settings::default()
        };
        appearance_override_css(&settings, &rufin_core::themes::builtins())
    }

    #[test]
    fn theme_preferences_map_to_explicit_application_color_schemes() {
        assert_eq!(
            color_scheme(&ThemePreference::System, &rufin_core::themes::builtins()),
            adw::ColorScheme::PreferLight
        );
        assert_eq!(
            color_scheme(&ThemePreference::Light, &rufin_core::themes::builtins()),
            adw::ColorScheme::ForceLight
        );
        assert_eq!(
            color_scheme(&ThemePreference::Dark, &rufin_core::themes::builtins()),
            adw::ColorScheme::ForceDark
        );
    }

    #[test]
    fn system_appearance_only_overrides_lyrics_tokens() {
        let css = css(ThemePreference::System, AccentPreference::System);
        assert!(!css.contains("--lyrics-highlight-color"));
        assert!(!css.contains("--window-bg-color"));
        assert!(!css.contains("--accent-bg-color"));
    }

    #[test]
    fn explicit_color_schemes_override_surface_tokens_only() {
        let light = css(ThemePreference::Light, AccentPreference::System);
        assert!(light.contains("--window-bg-color: #f4f6fb"));
        assert!(light.contains("--view-bg-color: #ffffff"));
        assert!(!light.contains("--accent-bg-color"));

        let dark = css(ThemePreference::Dark, AccentPreference::System);
        assert!(dark.contains("--window-bg-color: #161923"));
        assert!(dark.contains("--view-bg-color: #11141d"));
        assert!(!dark.contains("--accent-bg-color"));
    }

    #[test]
    fn every_explicit_accent_overrides_the_accent_tokens() {
        let expected = [
            (AccentPreference::Blue, "#3584e4"),
            (AccentPreference::Teal, "#2190a4"),
            (AccentPreference::Green, "#3a944a"),
            (AccentPreference::Yellow, "#c88800"),
            (AccentPreference::Orange, "#ed5b00"),
            (AccentPreference::Red, "#e62d42"),
            (AccentPreference::Pink, "#d56199"),
            (AccentPreference::Purple, "#9141ac"),
            (AccentPreference::Slate, "#6f8396"),
        ];
        for (preference, color) in expected {
            let css = css(ThemePreference::System, preference);
            assert!(css.contains(&format!("--accent-bg-color: {color}")));
            assert!(css.contains("--accent-fg-color: #ffffff"));
            assert!(css.contains("--accent-color: oklab("));
            assert!(!css.contains("--window-bg-color"));
        }
    }
}
