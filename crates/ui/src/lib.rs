//! The GTK desktop client: window composition, pages, player, menus, editors and
//! preferences.

mod downloads;
mod editors;
mod favorites;
mod library;
mod menus;
mod player;
mod playlists;
mod preferences;
mod ratings;
mod shell;
mod ui_resource;
mod video;
pub(crate) use ui_resource::{composite_box, objects};
pub use video::show_picture;
mod widgets;

pub use shell::{
    ApplicationExit, run_application, run_application_after_update, run_startup_error_application,
};

/// What the desktop client knows of the system for a shared log: the desktop it runs on and the
/// versions of its own libraries.
pub(crate) fn platform() -> rufin_core::diagnostics::Platform {
    let session =
        std::env::var("XDG_SESSION_TYPE")
            .ok()
            .and_then(|session| match session.as_str() {
                "wayland" => Some("Wayland".to_string()),
                "x11" => Some("X11".to_string()),
                _ => None,
            });
    let desktop: Vec<_> = [std::env::var("XDG_CURRENT_DESKTOP").ok(), session]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    rufin_core::diagnostics::Platform {
        desktop: (!desktop.is_empty()).then(|| desktop.join(", ")),
        libraries: vec![
            format!(
                "GTK {}.{}.{}",
                gtk::major_version(),
                gtk::minor_version(),
                gtk::micro_version()
            ),
            format!(
                "libadwaita {}.{}.{}",
                adw::major_version(),
                adw::minor_version(),
                adw::micro_version()
            ),
        ],
        ..Default::default()
    }
}

/// Registers the interface definitions, styles and icons compiled into the binary.
pub fn register_resources() -> Result<(), String> {
    use gtk::glib::types::StaticType;
    widgets::edge_fade::TextFade::static_type();
    static REGISTERED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            gtk::gio::resources_register_include!("rufin.gresource")
                .map_err(|error| error.to_string())
        })
        .clone()
}
