//! The toolbar's sort button: its popover lists what the page sorts by, with the order in a
//! row of its own under the list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::*;

use super::route_shell::LibraryToolbarView;

#[derive(Clone)]
pub(super) struct SortMenu {
    button: gtk::MenuButton,
    options: gtk::ListBox,
    order: adw::ToggleGroup,
    shown: Rc<Shown>,
}

/// The options the popover lists and the one the button names.
struct Shown {
    button: glib::WeakRef<gtk::MenuButton>,
    label: gtk::Label,
    /// Each option's title, its row, and the mark the picked one shows.
    rows: RefCell<Vec<(String, gtk::ListBoxRow, gtk::Image)>>,
    selected: Cell<u32>,
    picked: RefCell<Vec<Box<dyn Fn(u32)>>>,
}

impl Shown {
    fn select(&self, index: u32) {
        self.selected.set(index);
        for (position, (title, row, mark)) in self.rows.borrow().iter().enumerate() {
            let selected = position as u32 == index;
            mark.set_opacity(if selected { 1.0 } else { 0.0 });
            row.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
            if selected {
                self.label.set_label(title);
                // The button is named by the option it shows, not by all its popover lists.
                if let Some(button) = self.button.upgrade() {
                    button.update_property(&[gtk::accessible::Property::Label(title)]);
                }
            }
        }
    }
}

impl SortMenu {
    pub fn new(toolbar: &LibraryToolbarView) -> Self {
        let imp = toolbar.imp();
        let menu = Self {
            button: imp.sort.get(),
            options: imp.sort_options.get(),
            order: imp.sort_order.get(),
            shown: Rc::new(Shown {
                button: imp.sort.get().downgrade(),
                label: imp.sort_label.get(),
                rows: RefCell::default(),
                selected: Cell::new(0),
                picked: RefCell::default(),
            }),
        };
        // As a dropdown's, the list is never narrower than its button.
        let button = menu.button.downgrade();
        imp.sort_popover.connect_show(move |popover| {
            if let Some(button) = button.upgrade() {
                popover.set_width_request(button.width());
            }
        });
        let shown = Rc::clone(&menu.shown);
        menu.options.connect_row_activated(move |_, row| {
            if let Some(button) = shown.button.upgrade() {
                button.popdown();
            }
            let index = row.index() as u32;
            if index == shown.selected.get() {
                return;
            }
            shown.select(index);
            for picked in shown.picked.borrow().iter() {
                picked(index);
            }
        });
        menu
    }

    /// The button, which the toolbar sizes and places.
    pub fn button(&self) -> &gtk::MenuButton {
        &self.button
    }

    /// Lists `titles`, keeping the picked position.
    pub fn set_options(&self, titles: &[String]) {
        self.options.remove_all();
        let rows = titles
            .iter()
            .map(|title| {
                let label = gtk::Label::new(Some(title));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                label.set_lines(2);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                let mark = gtk::Image::from_icon_name("rufin-object-select-symbolic");
                mark.set_accessible_role(gtk::AccessibleRole::Presentation);
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                content.append(&label);
                content.append(&mark);
                let row = gtk::ListBoxRow::new();
                row.set_child(Some(&content));
                self.options.append(&row);
                (title.clone(), row, mark)
            })
            .collect();
        self.shown.rows.replace(rows);
        self.shown.select(self.shown.selected.get());
    }

    /// Shows the option at `index` as the picked one.
    pub fn set_selected(&self, index: u32) {
        self.shown.select(index);
    }

    /// Calls `picked` with the option the listener picks in place of the one shown.
    pub fn connect_selected(&self, picked: impl Fn(u32) + 'static) {
        self.shown.picked.borrow_mut().push(Box::new(picked));
    }

    pub fn set_descending(&self, descending: bool) {
        self.order.set_active_name(Some(if descending {
            "descending"
        } else {
            "ascending"
        }));
    }

    /// Calls `changed` with the order each time it turns round.
    pub fn connect_descending(&self, changed: impl Fn(bool) + 'static) {
        self.order.connect_active_name_notify(move |order| {
            changed(order.active_name().as_deref() == Some("descending"));
        });
    }
}
