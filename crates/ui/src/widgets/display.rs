use adw::prelude::*;
use rufin_core::settings::layout::{DisplaySettings, DisplaySize, DisplaySpacing, LibraryLayout};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone)]
pub struct DisplayEditor {
    pub group: adw::PreferencesGroup,
    size: adw::ComboRow,
    spacing: adw::ToggleGroup,
    spacing_row: adw::ActionRow,
    switches: [adw::SwitchRow; 5],
    value: Rc<RefCell<DisplaySettings>>,
    syncing: Rc<Cell<bool>>,
}

impl DisplayEditor {
    pub fn new(value: &DisplaySettings, changed: impl Fn(&DisplaySettings) + 'static) -> Self {
        let resource = "preferences/display.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            display_group: adw::PreferencesGroup,
            size: adw::ComboRow,
            spacing: adw::ToggleGroup,
            spacing_row: adw::ActionRow,
            show_header: adw::SwitchRow,
            hover_highlight: adw::SwitchRow,
            alternate_rows: adw::SwitchRow,
            row_borders: adw::SwitchRow,
            column_borders: adw::SwitchRow,
        });
        let editor = Self {
            group: display_group,
            size,
            spacing,
            spacing_row,
            switches: [
                show_header,
                hover_highlight,
                alternate_rows,
                row_borders,
                column_borders,
            ],
            value: Rc::new(RefCell::new(value.clone())),
            syncing: Rc::new(Cell::new(false)),
        };
        editor.sync(value);
        let changed = Rc::new(changed);
        {
            let value = editor.value.clone();
            let syncing = editor.syncing.clone();
            let changed = changed.clone();
            editor.size.connect_selected_notify(move |size| {
                if syncing.get() {
                    return;
                }
                let mut settings = value.borrow().clone();
                settings.size = DisplaySize::ALL
                    .get(size.selected() as usize)
                    .copied()
                    .unwrap_or_default();
                value.replace(settings.clone());
                changed(&settings);
            });
        }
        {
            let value = editor.value.clone();
            let syncing = editor.syncing.clone();
            let changed = changed.clone();
            editor.spacing.connect_active_notify(move |spacing| {
                if syncing.get() {
                    return;
                }
                let mut settings = value.borrow().clone();
                settings.grid_spacing = DisplaySpacing::ALL
                    .get(spacing.active() as usize)
                    .copied()
                    .unwrap_or_default();
                value.replace(settings.clone());
                changed(&settings);
            });
        }
        for (index, row) in editor.switches.iter().enumerate() {
            let value = editor.value.clone();
            let syncing = editor.syncing.clone();
            let changed = changed.clone();
            row.connect_active_notify(move |row| {
                if syncing.get() {
                    return;
                }
                let mut settings = value.borrow().clone();
                let field = match index {
                    0 => &mut settings.show_header,
                    1 => &mut settings.hover_highlight,
                    2 => &mut settings.alternate_rows,
                    3 => &mut settings.row_borders,
                    _ => &mut settings.column_borders,
                };
                *field = row.is_active();
                value.replace(settings.clone());
                changed(&settings);
            });
        }
        editor
    }

    pub fn set_layout(&self, layout: Option<LibraryLayout>) {
        self.spacing_row
            .set_visible(layout == Some(LibraryLayout::Grid));
        for row in &self.switches {
            row.set_visible(matches!(
                layout,
                Some(LibraryLayout::Row | LibraryLayout::Detail)
            ));
        }
    }

    pub fn sync(&self, settings: &DisplaySettings) {
        self.syncing.set(true);
        self.size.set_selected(size_index(settings.size));
        self.spacing.set_active(
            DisplaySpacing::ALL
                .iter()
                .position(|spacing| *spacing == settings.grid_spacing)
                .unwrap_or(1) as u32,
        );
        for (row, active) in self.switches.iter().zip([
            settings.show_header,
            settings.hover_highlight,
            settings.alternate_rows,
            settings.row_borders,
            settings.column_borders,
        ]) {
            row.set_active(active);
        }
        self.value.replace(settings.clone());
        self.syncing.set(false);
    }
}

/// `size`'s place among a Size toggle group's toggles.
pub fn size_index(size: DisplaySize) -> u32 {
    DisplaySize::ALL
        .iter()
        .position(|each| *each == size)
        .unwrap_or(1) as u32
}

/// The class a page takes at `size`; none at the default size.
fn size_class(size: DisplaySize) -> Option<&'static str> {
    match size {
        DisplaySize::Compact => Some("display-compact"),
        DisplaySize::Default => None,
        DisplaySize::Comfortable => Some("display-comfortable"),
        DisplaySize::Large => Some("display-large"),
    }
}

/// How each Size draws text and rows: text by its text scale, rows by its scale.
pub fn size_css() -> String {
    // A row's line of text and the padding above and below it, in pixels at the default size.
    const LINE: f32 = 18.;
    const PADDING: f32 = 8.;
    let mut css = String::new();
    for size in DisplaySize::ALL {
        let (scale, text) = (
            rufin_core::settings::layout::display_scale(size),
            rufin_core::settings::layout::display_text_scale(size),
        );
        let fullscreen = match size_class(size) {
            Some(class) => {
                // A row grows by the scale; its padding takes what its text does not.
                let padding = ((PADDING * 2. + LINE) * scale - LINE * text) / 2.;
                css.push_str(&format!(
                    ".{class}:not(.fullscreen-player) {{ font-size: {:.1}%; }}\n\
                     columnview.{class} > listview > row > cell, .{class}.artist-album-table-row > * \
                     {{ padding-top: {padding:.1}px; padding-bottom: {padding:.1}px; }}\n",
                    text * 100.
                ));
                format!(".fullscreen-player.{class} ")
            }
            None => String::new(),
        };
        for (part, points) in [
            ("title", 16.5),
            ("artist", 12.),
            ("album", 10.5),
            ("meta-row", 9.),
        ] {
            css.push_str(&format!(
                "{fullscreen}.fullscreen-player-{part} {{ font-size: {:.2}pt; }}\n",
                points * text
            ));
        }
    }
    css
}

pub fn apply(widget: &impl IsA<gtk::Widget>, settings: &DisplaySettings) {
    for size in DisplaySize::ALL {
        if let Some(class) = size_class(size) {
            if settings.size == size {
                widget.add_css_class(class);
            } else {
                widget.remove_css_class(class);
            }
        }
    }
    for (class, active) in [
        ("display-no-hover", !settings.hover_highlight),
        ("display-striped", settings.alternate_rows),
        ("display-row-borders", settings.row_borders),
        ("display-column-borders", settings.column_borders),
    ] {
        if active {
            widget.add_css_class(class);
        } else {
            widget.remove_css_class(class);
        }
    }
    if let Some(table) = widget.as_ref().downcast_ref::<gtk::ColumnView>() {
        table.set_show_row_separators(settings.row_borders);
        table.set_show_column_separators(settings.column_borders);
        // GtkColumnView exposes its header as its first child, without a visibility property.
        if let Some(header) = table.first_child() {
            header.set_visible(settings.show_header && !table.has_css_class("external-header"));
        }
    }
}
