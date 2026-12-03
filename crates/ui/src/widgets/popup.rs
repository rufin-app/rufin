use adw::prelude::*;

const LIGHT_DISMISS_CLASS: &str = "light-dismiss-dialog";

pub fn present_light_dismiss_dialog<D>(dialog: &D, parent: &impl IsA<gtk::Widget>)
where
    D: IsA<adw::Dialog> + Clone + 'static,
{
    install_light_dismiss(dialog);
    hide_popover_while_open(dialog, parent);
    dialog.present(Some(parent));
}

/// Dialogs draw inside the window, under any open popover: the popover holding `parent` hides
/// while `dialog` is open and comes back when it closes.
pub fn hide_popover_while_open(dialog: &impl IsA<adw::Dialog>, parent: &impl IsA<gtk::Widget>) {
    let Some(popover) = parent
        .ancestor(gtk::Popover::static_type())
        .and_downcast::<gtk::Popover>()
        .filter(|popover| popover.is_visible())
    else {
        return;
    };
    popover.popdown();
    let popover = popover.downgrade();
    dialog.connect_closed(move |_| {
        if let Some(popover) = popover.upgrade() {
            popover.popup();
        }
    });
}

/// Presents a page's Customize display dialog as tall as its rows, up to the large popup height.
pub fn present_settings_dialog(dialog: &adw::PreferencesDialog, window: &impl IsA<gtk::Widget>) {
    let width = crate::widgets::layout::large_popup_content_width(560);
    let natural_height = dialog
        .child()
        .expect("Preferences dialog content")
        .measure(gtk::Orientation::Vertical, width)
        .1;
    let max_height = crate::widgets::layout::large_popup_content_height(window.height(), 640);
    dialog.set_content_width(width);
    dialog.set_content_height(natural_height.min(max_height));
    present_light_dismiss_dialog(dialog, window);
}

pub fn install_light_dismiss<D>(dialog: &D)
where
    D: IsA<adw::Dialog> + Clone + 'static,
{
    let dialog = dialog.clone().upcast::<adw::Dialog>();
    if dialog.has_css_class(LIGHT_DISMISS_CLASS) {
        return;
    }
    dialog.add_css_class(LIGHT_DISMISS_CLASS);

    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let dialog_weak = dialog.downgrade();
    click.connect_pressed(move |gesture, _, x, y| {
        let Some(dialog) = dialog_weak.upgrade() else {
            return;
        };
        if dialog_child_contains(&dialog, x, y) {
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        dialog.close();
    });
    dialog.add_controller(click);
}

fn dialog_child_contains(dialog: &adw::Dialog, x: f64, y: f64) -> bool {
    let Some(child) = dialog.child().or_else(|| dialog.first_child()) else {
        return true;
    };
    child
        .compute_bounds(dialog)
        .is_none_or(|bounds| bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)))
}

use std::cell::RefCell;
#[derive(Default)]
pub struct SelectedDialogState {
    dialogs: RefCell<Vec<gtk::glib::WeakRef<adw::Dialog>>>,
}

impl SelectedDialogState {
    pub fn register(&self, dialog: &adw::Dialog) {
        let mut dialogs = self.dialogs.borrow_mut();
        dialogs.retain(|current| current.upgrade().is_some());
        if !dialogs
            .iter()
            .filter_map(gtk::glib::WeakRef::upgrade)
            .any(|current| current == *dialog)
        {
            dialogs.push(dialog.downgrade());
        }
    }
}

impl Drop for SelectedDialogState {
    fn drop(&mut self) {
        for dialog in self.dialogs.get_mut().drain(..) {
            if let Some(dialog) = dialog.upgrade() {
                dialog.force_close();
            }
        }
    }
}
