use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use localization::tr;
use rufin_core::runtime::source::{ConfiguredSources, stored_tags_subtitle, tag_writes_texts};
use rufin_core::settings::{SecretStorageMode, SettingsSection};

use crate::shell::shell::Shell;

pub(super) fn page(
    shell: &Rc<Shell>,
    dialog: &adw::Dialog,
    navigation_controls: &super::PreferencesNavigationControls,
) -> gtk::Widget {
    let resource = "preferences/advanced.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        page: adw::PreferencesPage,
        library_group: adw::PreferencesGroup,
        library_reset: gtk::Button,
        use_sort_tags_row: adw::SwitchRow,
        folder_albums_row: adw::SwitchRow,
        split_featured_artists_row: adw::SwitchRow,
        half_stars_row: adw::SwitchRow,
        tag_writes_row: adw::ActionRow,
        tag_writes_tip: gtk::MenuButton,
        tag_writes_tip_text: gtk::Label,
        tag_writes_switch: gtk::Switch,
        stored_tags_row: adw::ActionRow,
        stored_tags_write: gtk::Button,
        permanent_delete_row: adw::SwitchRow,
        secret_storage_row: adw::ComboRow,
        activity_overview_row: adw::ActionRow,
    });
    shell.settings.bind_switch(
        &use_sort_tags_row,
        "sort tag setting",
        |settings| &mut settings.application.use_sort_tags,
        |_| {},
    );
    shell.settings.bind_switch(
        &folder_albums_row,
        "folder album setting",
        |settings| &mut settings.application.folder_albums,
        |_| {},
    );
    shell.settings.bind_switch(
        &split_featured_artists_row,
        "featured artist setting",
        |settings| &mut settings.application.split_featured_artists,
        |_| {},
    );
    shell.settings.bind_section_reset(
        &library_group,
        &library_reset,
        SettingsSection::LibraryReading,
        || {},
    );
    let texts = tag_writes_texts(0);
    tag_writes_row.set_title(&texts.title);
    tag_writes_switch.update_property(&[gtk::accessible::Property::Label(&texts.title)]);
    tag_writes_tip.set_tooltip_text(Some(&texts.tip_label));
    tag_writes_tip.update_property(&[gtk::accessible::Property::Label(&texts.tip_label)]);
    tag_writes_tip_text.set_label(&texts.tip);
    rating_rows(shell, &half_stars_row, &tag_writes_switch);
    // The subtitle counts the ratings still to write.
    follow_sources(shell, &tag_writes_row, |row, sources| {
        row.set_subtitle(&tag_writes_texts(sources.ratings_waiting).subtitle);
    });
    stored_tags(shell, &stored_tags_row, &stored_tags_write);
    shell.settings.bind_switch(
        &permanent_delete_row,
        "permanent delete setting",
        |settings| &mut settings.application.allow_permanent_delete,
        |_| {},
    );
    secret_storage(shell, dialog, &secret_storage_row);
    super::activity::wrap(shell, &page, &activity_overview_row, navigation_controls)
}

/// The half star and tag write switches, which the sources' owner sets: it publishes the
/// sources again, and drops the ratings still waiting when tag writes turn off.
fn rating_rows(shell: &Rc<Shell>, half_stars: &adw::SwitchRow, writes: &gtk::Switch) {
    // Set while the rows take the committed state, which is no choice of the user's.
    let following = Rc::new(Cell::new(false));
    let (shown_half, shown_writes) = (half_stars.downgrade(), writes.downgrade());
    let follows = Rc::clone(&following);
    shell
        .settings
        .refresh_while_mapped(half_stars, move |settings| {
            follows.set(true);
            if let Some(row) = shown_half.upgrade() {
                row.set_active(settings.application.half_stars);
            }
            if let Some(row) = shown_writes.upgrade() {
                row.set_active(settings.application.write_tags);
            }
            follows.set(false);
        });
    let source = shell.products.source.clone();
    let follows = Rc::clone(&following);
    half_stars.connect_active_notify(move |row| {
        if !follows.get() {
            source.set_half_stars(row.is_active());
        }
    });

    let source = shell.products.source.clone();
    let follows = Rc::clone(&following);
    writes.connect_active_notify(move |row| {
        if !follows.get() {
            source.set_tag_writes(row.is_active());
        }
    });
}

/// Shows what the sources' owner publishes on `row` while it is mapped.
fn follow_sources<W: IsA<gtk::Widget>>(
    shell: &Rc<Shell>,
    row: &W,
    show: impl Fn(&W, &ConfiguredSources) + 'static,
) {
    let show = Rc::new(show);
    let task = Rc::new(RefCell::new(None::<gtk::glib::JoinHandle<()>>));
    let running = Rc::clone(&task);
    let source = shell.products.source.clone();
    row.connect_map(move |row| {
        show(row, &source.list_sources());
        let mut changes = source.configuration_changes();
        let (weak, source, show) = (row.downgrade(), source.clone(), Rc::clone(&show));
        let next = gtk::glib::spawn_future_local(async move {
            while changes.changed().await.is_ok() {
                let Some(row) = weak.upgrade() else { return };
                show(&row, &source.list_sources());
            }
        });
        if let Some(previous) = running.replace(Some(next)) {
            previous.abort();
        }
    });
    row.connect_unmap(move |_| {
        if let Some(task) = task.borrow_mut().take() {
            task.abort();
        }
    });
}

/// The row that writes what Rufin already holds into the files, after asking.
fn stored_tags(shell: &Rc<Shell>, row: &adw::ActionRow, write: &gtk::Button) {
    let texts = tag_writes_texts(0);
    row.set_title(&texts.stored_title);
    // The subtitle says how the last run ended.
    follow_sources(shell, row, |row, sources| {
        row.set_subtitle(&stored_tags_subtitle(sources.stored_tags_run));
    });
    let source = shell.products.source.clone();
    write.connect_clicked(move |button| {
        let resource = "preferences/dialogs/stored_tags.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, { confirm: adw::AlertDialog });
        let texts = tag_writes_texts(0);
        confirm.set_heading(Some(&texts.heading));
        confirm.set_body(&texts.body);
        confirm.set_response_label("write", &texts.confirm);
        let (weak, source) = (button.downgrade(), source.clone());
        gtk::glib::spawn_future_local(async move {
            let Some(button) = weak.upgrade() else { return };
            if confirm.choose_future(Some(&button)).await == "write" {
                source.write_stored_tags();
            }
        });
    });
}

fn secret_storage(shell: &Rc<Shell>, dialog: &adw::Dialog, row: &adw::ComboRow) {
    let titles = [tr("Legacy"), tr("System keyring")];
    let refs = titles.iter().map(String::as_str).collect::<Vec<_>>();
    row.set_model(Some(&gtk::StringList::new(&refs)));
    shell.preferences.secret_storage_row.set(Some(row));
    row.set_selected(mode_index(
        shell
            .settings
            .current
            .borrow()
            .application
            .secret_storage_mode,
    ));
    let shell = Rc::clone(shell);
    let guard = Rc::new(Cell::new(false));
    let dialog = dialog.downgrade();
    row.connect_selected_notify(move |row| {
        if guard.get() {
            return;
        }
        let mode = mode_from_index(row.selected());
        let previous_mode = shell.settings.current.borrow().application.secret_storage_mode;
        if mode == previous_mode {
            return;
        }
        let confirm = adw::AlertDialog::builder()
            .heading(tr("Change Secret Storage"))
            .body(tr(
                "This will log you out and clear your secrets including API ones. Your app cache is not touched.",
            ))
            .build();
        let cancel = tr("Cancel");
        let change = tr("Change");
        confirm.add_responses(&[("cancel", cancel.as_str()), ("change", change.as_str())]);
        confirm.set_default_response(Some("cancel"));
        confirm.set_close_response("cancel");
        confirm.set_response_appearance("change", adw::ResponseAppearance::Destructive);
        let row = row.clone();
        let shell = Rc::clone(&shell);
        let guard = Rc::clone(&guard);
        let dialog = dialog.clone();
        let window = shell.chrome.window.clone();
        confirm.choose(
            Some(&window),
            None::<&gtk::gio::Cancellable>,
            move |response| {
                if response.as_str() != "change" {
                    guard.set(true);
                    row.set_selected(mode_index(previous_mode));
                    guard.set(false);
                    return;
                }
                gtk::glib::spawn_future_local(async move {
                    if shell.set_secret_storage_mode(mode).await {
                        if let Some(dialog) = dialog.upgrade() {
                            dialog.close();
                        }
                        return;
                    }
                    guard.set(true);
                    row.set_selected(mode_index(previous_mode));
                    guard.set(false);
                });
            },
        );
    });
}

fn mode_index(mode: SecretStorageMode) -> u32 {
    match mode {
        SecretStorageMode::ConfigFile => 0,
        SecretStorageMode::SystemKeyring => 1,
    }
}

fn mode_from_index(index: u32) -> SecretStorageMode {
    match index {
        1 => SecretStorageMode::SystemKeyring,
        _ => SecretStorageMode::ConfigFile,
    }
}
