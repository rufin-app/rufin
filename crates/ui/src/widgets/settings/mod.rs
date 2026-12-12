use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;

use tokio::sync::watch;
use tracing::warn;

use adw::prelude::*;
use localization::tr;
use rufin_core::settings::app::{Settings, SettingsHandle};
use rufin_core::settings::{AnalysisForm, SettingsSection};

/// Runs `refresh` with the watched value when `widget` maps and after each change while it
/// stays mapped.
pub fn follow_while_mapped<T: Clone + 'static>(
    widget: &impl IsA<gtk::Widget>,
    subscribe: impl Fn() -> watch::Receiver<T> + 'static,
    refresh: impl Fn(&T) + 'static,
) {
    let refresh = Rc::new(refresh);
    let task = Rc::new(RefCell::new(None::<glib::JoinHandle<()>>));
    let running = Rc::clone(&task);
    widget.connect_map(move |_| {
        let mut changes = subscribe();
        // The value shows before the first frame; no borrow is held while it shows.
        let value = changes.borrow_and_update().clone();
        refresh(&value);
        let refresh = Rc::clone(&refresh);
        let next = glib::spawn_future_local(async move {
            while changes.changed().await.is_ok() {
                let value = changes.borrow_and_update().clone();
                refresh(&value);
            }
        });
        if let Some(previous) = running.replace(Some(next)) {
            previous.abort();
        }
    });
    widget.connect_unmap(move |_| {
        if let Some(task) = task.borrow_mut().take() {
            task.abort();
        }
    });
}

/// Runs `reset` when `button` is clicked and the user confirms putting a section back to its
/// defaults.
pub fn connect_confirmed_reset(
    button: &gtk::Button,
    section: Option<SettingsSection>,
    reset: impl Fn() + 'static,
) {
    let reset = Rc::new(reset);
    button.connect_clicked(move |button| {
        let body = if section == Some(SettingsSection::LibraryReading) {
            tr("Albums and artists are grouped again from your files' tags, which can take a while in a large library.")
        } else {
            tr("The settings in this section go back to their defaults.")
        };
        let dialog = adw::AlertDialog::builder()
            .heading(tr("Reset to defaults?"))
            .body(body)
            .build();
        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("reset", &tr("Reset"));
        dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let reset = Rc::clone(&reset);
        crate::widgets::popup::hide_popover_while_open(&dialog, button);
        dialog.choose(
            Some(button),
            None::<&gtk::gio::Cancellable>,
            move |response| {
                if response == "reset" {
                    reset();
                }
            },
        );
    });
}

/// `current` holds the committed preferences as of the last `sync`.
pub struct SettingsState {
    pub current: RefCell<Settings>,
    pub persistence: SettingsHandle,
    changes: RefCell<watch::Receiver<Arc<rufin_core::settings::StoredSettings>>>,
}

impl SettingsState {
    pub fn new(persistence: SettingsHandle) -> Self {
        let changes = persistence.changes();
        let current = changes.borrow().ui.clone();
        Self {
            current: RefCell::new(current),
            persistence,
            changes: RefCell::new(changes),
        }
    }

    /// Keeps `current` on what every writer commits, and runs `committed` after each commit with
    /// the preferences it replaced when another writer (the controller, Connect) made it.
    pub fn follow(self: &Rc<Self>, committed: impl Fn(Option<&Settings>) + 'static) {
        let mut changes = self.changes.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while changes.changed().await.is_ok() {
                changes.borrow_and_update();
                let Some(state) = weak.upgrade() else { break };
                let previous = state.sync();
                committed(previous.as_ref());
            }
        });
    }

    /// Takes the latest committed preferences and returns the ones they replaced.
    pub fn sync(&self) -> Option<Settings> {
        let next = {
            let mut changes = self.changes.borrow_mut();
            if !changes.has_changed().unwrap_or(false) {
                return None;
            }
            Arc::clone(&changes.borrow_and_update())
        };
        Some(self.current.replace(next.ui.clone()))
    }

    pub fn set_app_setting<T: PartialEq>(
        &self,
        warning_action: &'static str,
        value: T,
        field: impl FnOnce(&mut Settings) -> &mut T,
    ) -> Option<Settings> {
        self.update_app_settings(warning_action, |settings| {
            let current = field(settings);
            if *current == value {
                return false;
            }
            *current = value;
            true
        })
    }

    /// Shows a saved switch on `row`, as every writer commits it, and saves each toggle; `saved`
    /// runs when a toggle changed it.
    pub fn bind_switch(
        self: &Rc<Self>,
        row: &adw::SwitchRow,
        warning_action: &'static str,
        field: impl Fn(&mut Settings) -> &mut bool + 'static,
        saved: impl Fn(&Settings) + 'static,
    ) {
        self.bind_switch_on(row, warning_action, field, saved, false);
    }

    /// `bind_switch` for a switch that shows what audio analysis measures: turning it on while
    /// analysis is off asks for a form first.
    pub fn bind_analysis_switch(
        self: &Rc<Self>,
        row: &adw::SwitchRow,
        warning_action: &'static str,
        field: impl Fn(&mut Settings) -> &mut bool + 'static,
        saved: impl Fn(&Settings) + 'static,
    ) {
        self.bind_switch_on(row, warning_action, field, saved, true);
    }

    fn bind_switch_on(
        self: &Rc<Self>,
        row: &adw::SwitchRow,
        warning_action: &'static str,
        field: impl Fn(&mut Settings) -> &mut bool + 'static,
        saved: impl Fn(&Settings) + 'static,
        analysed: bool,
    ) {
        let field = Rc::new(field);
        row.set_active(*field(&mut self.current.borrow_mut()));
        let shown = row.downgrade();
        let read = Rc::clone(&field);
        self.refresh_while_mapped(row, move |settings| {
            if let Some(row) = shown.upgrade() {
                row.set_active(*read(&mut settings.clone()));
            }
        });
        let state = Rc::clone(self);
        row.connect_active_notify(move |row| {
            if analysed && row.is_active() && state.analysis_off() {
                row.set_active(false);
                let on = row.clone();
                state.with_analysis(row, move || on.set_active(true));
                return;
            }
            if let Some(settings) = state.set_app_setting(warning_action, row.is_active(), &*field)
            {
                saved(&settings);
            }
        });
    }

    pub fn analysis_off(&self) -> bool {
        self.current.borrow().application.analysis_form == AnalysisForm::Off
    }

    /// Runs `then` once audio analysis is on: at once when it already is, otherwise after the user
    /// picks a form in the dialog that explains it. Cancelling leaves analysis off and `then` unrun.
    pub fn with_analysis(
        self: &Rc<Self>,
        parent: &impl IsA<gtk::Widget>,
        then: impl Fn() + 'static,
    ) {
        if !self.analysis_off() {
            then();
            return;
        }
        let texts = rufin_core::settings::analysis_texts();
        let forms = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let as_you_play = gtk::CheckButton::builder()
            .active(true)
            .valign(gtk::Align::Center)
            .build();
        let whole_library = gtk::CheckButton::builder()
            .group(&as_you_play)
            .valign(gtk::Align::Center)
            .build();
        for (button, title, subtitle) in [
            (&as_you_play, texts.as_you_play, texts.as_you_play_subtitle),
            (
                &whole_library,
                texts.whole_library,
                texts.whole_library_subtitle,
            ),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .activatable_widget(button)
                .build();
            row.add_prefix(button);
            forms.append(&row);
        }
        let confirm = adw::AlertDialog::builder()
            .heading(texts.heading)
            .body(texts.body)
            .extra_child(&forms)
            .build();
        confirm.add_response("cancel", &tr("Cancel"));
        confirm.add_response("turn-on", &texts.confirm);
        confirm.set_response_appearance("turn-on", adw::ResponseAppearance::Suggested);
        confirm.set_default_response(Some("turn-on"));
        confirm.set_close_response("cancel");
        crate::widgets::popup::hide_popover_while_open(&confirm, parent);
        let settings = Rc::clone(self);
        confirm.choose(
            Some(parent),
            None::<&gtk::gio::Cancellable>,
            move |response| {
                if response != "turn-on" {
                    return;
                }
                let form = if whole_library.is_active() {
                    AnalysisForm::WholeLibrary
                } else {
                    AnalysisForm::AsYouPlay
                };
                settings.set_app_setting("analysis form setting", form, |settings| {
                    &mut settings.application.analysis_form
                });
                then();
            },
        );
    }

    /// Shows a saved number on `scale`, `factor` times it, as every writer commits it, and saves
    /// each move.
    pub fn bind_scale(
        self: &Rc<Self>,
        scale: &gtk::Scale,
        warning_action: &'static str,
        factor: f64,
        field: impl Fn(&mut Settings) -> &mut f64 + 'static,
        saved: impl Fn(&Settings) + 'static,
    ) {
        let field = Rc::new(field);
        scale.set_value(*field(&mut self.current.borrow_mut()) * factor);
        let shown = scale.downgrade();
        let read = Rc::clone(&field);
        self.refresh_while_mapped(scale, move |settings| {
            let value = *read(&mut settings.clone());
            // A drag between two saved values stays where the pointer is.
            if let Some(scale) = shown.upgrade()
                && scale.value().round() / factor != value
            {
                scale.set_value(value * factor);
            }
        });
        let state = Rc::clone(self);
        scale.connect_value_changed(move |scale| {
            let value = scale.value().round() / factor;
            if let Some(settings) = state.set_app_setting(warning_action, value, &*field) {
                saved(&settings);
            }
        });
    }

    /// Runs `refresh` with the committed settings when `widget` maps and after each commit while
    /// it stays mapped.
    pub fn refresh_while_mapped(
        &self,
        widget: &impl IsA<gtk::Widget>,
        refresh: impl Fn(&Settings) + 'static,
    ) {
        let persistence = self.persistence.clone();
        follow_while_mapped(
            widget,
            move || persistence.changes(),
            move |committed| refresh(&committed.ui),
        );
    }

    /// Puts `section` back to its defaults; whether that changed anything.
    pub fn reset_section(&self, section: SettingsSection) -> bool {
        self.update_app_settings("settings reset", |settings| {
            let before = settings.clone();
            settings.reset_section(section);
            *settings != before
        })
        .is_some()
    }

    /// Shows `reset` while `section` is not at its defaults, following commits while `anchor`
    /// is mapped, and puts it back on a click; `done` runs after a reset that changed it.
    pub fn bind_section_reset(
        self: &Rc<Self>,
        anchor: &impl IsA<gtk::Widget>,
        reset: &gtk::Button,
        section: SettingsSection,
        done: impl Fn() + 'static,
    ) {
        let shown = reset.downgrade();
        let persistence = self.persistence.clone();
        self.refresh_while_mapped(anchor, move |_| {
            if let Some(reset) = shown.upgrade() {
                reset.set_visible(!persistence.load().section_is_default(section));
            }
        });
        let state = Rc::downgrade(self);
        connect_confirmed_reset(reset, Some(section), move || {
            if state
                .upgrade()
                .is_some_and(|state| state.reset_section(section))
            {
                done();
            }
        });
    }

    pub fn update_app_settings(
        &self,
        warning_action: &'static str,
        update: impl FnOnce(&mut Settings) -> bool,
    ) -> Option<Settings> {
        let mut changed = false;
        let result = self.persistence.update_preferences(|settings| {
            changed = update(settings);
            Ok(())
        });
        match result {
            Ok(()) => {
                self.sync();
                changed.then(|| self.current.borrow().clone())
            }
            Err(error) => {
                warn!(%error, action = warning_action, "failed to save settings");
                None
            }
        }
    }
}

impl SettingsState {
    pub fn update_library_list_settings(
        &self,
        key: rufin_core::settings::LibraryListKey,
        update: impl FnOnce(&mut rufin_core::settings::LibraryListSettings),
    ) -> bool {
        match self.persistence.update_library_list_settings(key, update) {
            Ok(changed) => {
                if changed {
                    self.sync();
                }
                changed
            }
            Err(error) => {
                warn!(%error, "failed to save library list settings");
                false
            }
        }
    }
}
