use crate::shell::shell::Shell;
use adw::prelude::*;
use gtk::{gio, glib};
use localization::{msgid, tr, tr_with};
use rufin_core::backup::format::{BackupContents, BackupFrequency};
use std::cell::Cell;
use std::rc::Rc;

const CONTENT_FIELDS: [fn(&mut BackupContents) -> &mut bool; 7] = [
    |v| &mut v.settings,
    |v| &mut v.saved_logins,
    |v| &mut v.playlists,
    |v| &mut v.favorites,
    |v| &mut v.local_imports,
    |v| &mut v.activity,
    |v| &mut v.queue,
];
fn content_rows(builder: &gtk::Builder, mut selected: BackupContents) -> [adw::SwitchRow; 7] {
    let resource = "preferences/dialogs/backup.ui";
    let ids = [
        "settings",
        "saved_logins",
        "playlists",
        "favorites",
        "local_imports",
        "activity",
        "queue",
    ];
    std::array::from_fn(|index| {
        let row: adw::SwitchRow =
            crate::ui_resource::object(builder, resource, &format!("content_{}", ids[index]));
        row.set_active(*CONTENT_FIELDS[index](&mut selected));
        row
    })
}
fn selected_contents(rows: &[adw::SwitchRow; 7]) -> BackupContents {
    let mut contents = BackupContents::default();
    for (index, row) in rows.iter().enumerate() {
        *CONTENT_FIELDS[index](&mut contents) = row.is_active();
    }
    contents
}

pub(super) fn page(shell: &Rc<Shell>) -> adw::PreferencesPage {
    let resource = "preferences/backup.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        backup_page: adw::PreferencesPage, enabled: adw::SwitchRow, contents_slot: adw::PreferencesGroup,
        retention_count: gtk::SpinButton, schedule_error: adw::ActionRow, export_button: gtk::Button, restore_button: gtk::Button,
        folder_row: adw::ActionRow, choose_folder: gtk::Button, reset_folder: gtk::Button, open_folder: gtk::Button,
        encrypt: adw::SwitchRow, scheduled_password: adw::PasswordEntryRow,
        schedule: gtk::DropDown, weekday: gtk::DropDown, weekday_field: gtk::Box, hour: gtk::DropDown,
    });
    let settings = shell.settings.current.borrow().application.backup.clone();
    enabled.set_active(settings.enabled);
    retention_count.set_value(f64::from(settings.retention_count));
    encrypt.set_active(settings.encrypt);
    scheduled_password.set_visible(settings.encrypt);
    schedule.set_selected(u32::from(
        settings.schedule.frequency == BackupFrequency::Weekly,
    ));
    weekday_field.set_visible(settings.schedule.frequency == BackupFrequency::Weekly);
    weekday.set_selected(u32::from(settings.schedule.weekday));
    hour.set_selected(u32::from(settings.schedule.hour));
    if let Some(error) = shell.products.backup.schedule_error() {
        schedule_error.set_subtitle(&error);
        schedule_error.set_visible(true);
    }
    reset_folder.set_visible(settings.destination_uri.is_some());
    if let Some(uri) = settings.destination_uri {
        let path = gio::File::for_uri(&uri).parse_name();
        folder_row.set_subtitle(&path);
    }
    let weak = Rc::downgrade(shell);
    let encryption = encrypt.downgrade();
    enabled.connect_active_notify(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        if row.is_active() == shell.settings.current.borrow().application.backup.enabled {
            return;
        }
        if !row.is_active() {
            shell
                .settings
                .set_app_setting("automatic backups", false, |s| {
                    &mut s.application.backup.enabled
                });
            return;
        }
        row.set_sensitive(false);
        let row = row.downgrade();
        let encryption = encryption.clone();
        glib::spawn_future_local(async move {
            if let Some((password, _)) = options(&shell, false, true).await {
                match shell.products.backup.set_encryption(password).await {
                    Ok(()) => {
                        shell.settings.sync();
                        shell
                            .settings
                            .set_app_setting("automatic backups", true, |s| {
                                &mut s.application.backup.enabled
                            });
                    }
                    Err(error) => feedback(&shell, Err(error.to_string()), ""),
                }
            }
            let settings = shell.settings.current.borrow().application.backup.clone();
            if let Some(encryption) = encryption.upgrade() {
                encryption.set_active(settings.encrypt);
            }
            if let Some(row) = row.upgrade() {
                row.set_active(settings.enabled);
                row.set_sensitive(true);
            }
        });
    });
    // Encryption takes a password: turning it on asks for one, and the switch stays off
    // without it.
    let weak = Rc::downgrade(shell);
    let password = scheduled_password.downgrade();
    // Set while the switch takes the saved state, which is no choice of the user's.
    let following = Rc::new(Cell::new(false));
    encrypt.connect_active_notify(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        let on = row.is_active();
        if following.get() || on == shell.settings.current.borrow().application.backup.encrypt {
            return;
        }
        row.set_sensitive(false);
        let (row, password, following) = (row.downgrade(), password.clone(), following.clone());
        glib::spawn_future_local(async move {
            let passphrase = if on {
                options(&shell, false, false)
                    .await
                    .and_then(|(passphrase, _)| passphrase)
                    .map(Some)
            } else {
                Some(None)
            };
            if let Some(passphrase) = passphrase {
                if let Err(error) = shell.products.backup.set_encryption(passphrase).await {
                    feedback(&shell, Err(error.to_string()), "");
                }
                shell.settings.sync();
            }
            let encrypt = shell.settings.current.borrow().application.backup.encrypt;
            if let Some(row) = row.upgrade() {
                following.set(true);
                row.set_active(encrypt);
                following.set(false);
                row.set_sensitive(true);
            }
            if let Some(password) = password.upgrade() {
                password.set_visible(encrypt);
            }
        });
    });
    let weak = Rc::downgrade(shell);
    scheduled_password.connect_apply(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        let password = row.text().to_string();
        let row = row.downgrade();
        glib::spawn_future_local(async move {
            let result = shell
                .products
                .backup
                .save_schedule_password(password)
                .await
                .map_err(|error| error.to_string());
            if result.is_ok() {
                if let Some(row) = row.upgrade() {
                    row.set_text("");
                }
            }
            feedback(&shell, result, msgid("Scheduled backup password saved"));
        });
    });
    let weak = Rc::downgrade(shell);
    let weekday_weak = weekday_field.downgrade();
    schedule.connect_selected_notify(move |row| {
        let weekly = row.selected() == 1;
        if let Some(weekday) = weekday_weak.upgrade() {
            weekday.set_visible(weekly);
        }
        if let Some(shell) = weak.upgrade() {
            shell.settings.set_app_setting(
                "backup schedule",
                if weekly {
                    BackupFrequency::Weekly
                } else {
                    BackupFrequency::Daily
                },
                |s| &mut s.application.backup.schedule.frequency,
            );
        }
    });
    let weak = Rc::downgrade(shell);
    weekday.connect_selected_notify(move |row| {
        if let Some(shell) = weak.upgrade() {
            shell
                .settings
                .set_app_setting("backup weekday", row.selected() as u8, |s| {
                    &mut s.application.backup.schedule.weekday
                });
        }
    });
    let weak = Rc::downgrade(shell);
    hour.connect_selected_notify(move |row| {
        if let Some(shell) = weak.upgrade() {
            shell
                .settings
                .set_app_setting("backup hour", row.selected() as u8, |s| {
                    &mut s.application.backup.schedule.hour
                });
        }
    });
    let weak = Rc::downgrade(shell);
    open_folder.connect_clicked(move |_| {
        let Some(shell) = weak.upgrade() else { return };
        let folder = shell
            .settings
            .current
            .borrow()
            .application
            .backup
            .destination_uri
            .as_deref()
            .map(gio::File::for_uri)
            .unwrap_or_else(|| gio::File::for_path(shell.products.backup.default_directory()));
        super::open_folder(&shell, folder);
    });
    let weak = Rc::downgrade(shell);
    let folder = folder_row.downgrade();
    let reset = reset_folder.downgrade();
    choose_folder.connect_clicked(move |_| {
        let Some(shell) = weak.upgrade() else { return };
        let (folder, reset) = (folder.clone(), reset.clone());
        glib::spawn_future_local(async move {
            if let Ok(selected) = chooser("folder_chooser")
                .select_folder_future(Some(&shell.chrome.window))
                .await
            {
                if shell
                    .settings
                    .set_app_setting(
                        "backup destination",
                        Some(selected.uri().to_string()),
                        |s| &mut s.application.backup.destination_uri,
                    )
                    .is_some()
                {
                    if let Some(row) = folder.upgrade() {
                        row.set_subtitle(&selected.parse_name());
                    }
                    if let Some(reset) = reset.upgrade() {
                        reset.set_visible(true);
                    }
                }
            }
        });
    });
    let weak = Rc::downgrade(shell);
    let folder = folder_row.downgrade();
    reset_folder.connect_clicked(move |button| {
        let Some(shell) = weak.upgrade() else { return };
        if shell
            .settings
            .set_app_setting("backup destination", None, |s| {
                &mut s.application.backup.destination_uri
            })
            .is_some()
        {
            if let Some(row) = folder.upgrade() {
                row.set_subtitle(&tr("Rufin data folder"));
            }
            button.set_visible(false);
        }
    });
    let weak = Rc::downgrade(shell);
    export_button.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            export_dialog(&shell);
        }
    });
    let weak = Rc::downgrade(shell);
    restore_button.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            import_dialog(&shell);
        }
    });
    let resource = "preferences/dialogs/backup.ui";
    let builder = crate::ui_resource::builder(resource);
    let contents_group: adw::PreferencesGroup =
        crate::ui_resource::object(&builder, resource, "contents_group");
    for (index, row) in content_rows(&builder, settings.contents)
        .into_iter()
        .enumerate()
    {
        contents_group.remove(&row);
        contents_slot.add(&row);
        let weak = Rc::downgrade(shell);
        row.connect_active_notify(move |row| {
            if let Some(shell) = weak.upgrade() {
                shell
                    .settings
                    .set_app_setting("backup contents", row.is_active(), |s| {
                        CONTENT_FIELDS[index](&mut s.application.backup.contents)
                    });
            }
        });
    }
    let weak = Rc::downgrade(shell);
    retention_count.connect_value_changed(move |row| {
        if let Some(shell) = weak.upgrade() {
            shell
                .settings
                .set_app_setting("backup retention", row.value() as u32, |s| {
                    &mut s.application.backup.retention_count
                });
        }
    });
    backup_page
}

fn export_dialog(shell: &Rc<Shell>) {
    let shell = Rc::clone(shell);
    glib::spawn_future_local(async move {
        let Some((passphrase, _)) = options(&shell, false, true).await else {
            return;
        };
        let Ok(destination) = chooser("export_chooser")
            .save_future(Some(&shell.chrome.window))
            .await
        else {
            return;
        };
        let result = async {
            let path = shell
                .products
                .backup
                .export(passphrase)
                .recv()
                .await
                .map_err(|e| e.to_string())??;
            let input = gio::File::for_path(&path)
                .read_future(glib::Priority::DEFAULT)
                .await
                .map_err(|e| e.to_string())?;
            let output = destination
                .replace_future(
                    None,
                    false,
                    gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
                    glib::Priority::DEFAULT,
                )
                .await
                .map_err(|e| e.to_string())?;
            output
                .splice_future(
                    &input,
                    gio::OutputStreamSpliceFlags::CLOSE_SOURCE
                        | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
                    glib::Priority::DEFAULT,
                )
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        .await;
        feedback(&shell, result, msgid("Backup exported"));
    });
}

pub fn import_dialog(shell: &Rc<Shell>) {
    let shell = Rc::clone(shell);
    glib::spawn_future_local(async move {
        let Some((passphrase, contents)) = options(&shell, true, true).await else {
            return;
        };
        let Ok(input) = chooser("restore_chooser")
            .open_future(Some(&shell.chrome.window))
            .await
        else {
            return;
        };
        let result = async {
            let temporary = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
            input
                .copy_future(
                    &gio::File::for_path(temporary.path()),
                    gio::FileCopyFlags::OVERWRITE,
                    glib::Priority::DEFAULT,
                )
                .0
                .await
                .map_err(|e| e.to_string())?;
            shell
                .products
                .backup
                .stage(temporary.path().to_path_buf(), passphrase, contents)
                .recv()
                .await
                .map_err(|e| e.to_string())?
        }
        .await;
        let preview = match result {
            Ok(preview) => preview,
            Err(error) => {
                feedback(&shell, Err(error), "");
                return;
            }
        };
        let resource = "preferences/dialogs/backup.ui";
        let builder = crate::ui_resource::builder(resource);
        let confirm: adw::AlertDialog =
            crate::ui_resource::object(&builder, resource, "restore_confirm");
        if preview.contents.settings && !preview.removed_sources.is_empty() {
            confirm.set_body(&tr_with("Replace the selected contents and remove these configured sources?\n{sources}\nTheir retained user state and saved logins will remain unless selected.",
                &[("sources", &preview.removed_sources.join("\n"))]));
        }
        if confirm
            .choose_future(Some(&shell.chrome.window))
            .await
            .as_str()
            != "restore"
        {
            return;
        }
        let affected = preview.contents;
        match shell
            .products
            .backup
            .restore(std::sync::Arc::new(preview))
            .await
            .map_err(|error| error.to_string())
        {
            Ok(report) => {
                shell.complete_add_server_dialog();
                shell.settings.sync();
                if let Some(dialog) = shell.preferences.active_dialog() {
                    dialog.close();
                }
                if affected.settings {
                    shell.appearance.apply(&shell.settings.current.borrow());
                    shell.update_layout();
                    shell.refresh_tray();
                    shell.update_media_controls();
                    shell.player_ui.render_lyrics_panel();
                }
                if affected.settings || affected.playlists {
                    shell.rebuild_sidebar_navigation();
                }
                shell.render_current_route();
                if affected.queue {
                    shell.player_ui.render_queue_panel();
                }
                if !report.warnings.is_empty() {
                    shell.control_feedback.show_feedback_toast(tr_with(
                        "Backup restored with warnings: {warnings}",
                        &[("warnings", &report.warnings.join("\n"))],
                    ));
                } else if report.skipped_playlist_entries > 0 || report.skipped_listens > 0 {
                    shell.control_feedback.show_feedback_toast(tr_with("Backup restored with {entries} skipped playlist entries and {listens} skipped listens.",
                        &[("entries", &report.skipped_playlist_entries.to_string()), ("listens", &report.skipped_listens.to_string())]));
                } else {
                    feedback(&shell, Ok(()), msgid("Backup restored"));
                }
            }
            Err(error) => feedback(&shell, Err(error), ""),
        }
    });
}
/// Asks for a backup's password; `unencrypted` offers to go without one.
async fn options(
    shell: &Shell,
    importing: bool,
    unencrypted: bool,
) -> Option<(Option<String>, BackupContents)> {
    let resource = "preferences/dialogs/backup.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        options: adw::AlertDialog, options_box: gtk::Box, password: adw::PasswordEntryRow,
        contents_group: adw::PreferencesGroup, export_options: adw::AlertDialog,
        do_not_encrypt: adw::SwitchRow, export_password: adw::PasswordEntryRow,
    });
    let rows = content_rows(&builder, BackupContents::default());
    if importing {
        options_box.append(&contents_group);
    }
    let (options, password) = if importing {
        (options, password)
    } else {
        export_options.set_response_enabled("continue", false);
        do_not_encrypt.set_visible(unencrypted);
        let dialog = export_options.downgrade();
        let skip = do_not_encrypt.downgrade();
        export_password.connect_text_notify(move |row| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled(
                    "continue",
                    !row.text().is_empty() || skip.upgrade().is_some_and(|skip| skip.is_active()),
                );
            }
        });
        let dialog = export_options.downgrade();
        let password = export_password.downgrade();
        do_not_encrypt.connect_active_notify(move |row| {
            if let (Some(dialog), Some(password)) = (dialog.upgrade(), password.upgrade()) {
                password.set_sensitive(!row.is_active());
                dialog.set_response_enabled(
                    "continue",
                    row.is_active() || !password.text().is_empty(),
                );
            }
        });
        (export_options, export_password)
    };
    if options
        .choose_future(Some(&shell.chrome.window))
        .await
        .as_str()
        != "continue"
    {
        return None;
    }
    Some((
        Some(password.text().to_string())
            .filter(|v| !v.is_empty() && (importing || !do_not_encrypt.is_active())),
        selected_contents(&rows),
    ))
}
fn feedback(shell: &Shell, result: Result<(), String>, success: &str) {
    match result {
        Ok(()) => shell.control_feedback.show_feedback_toast(tr(success)),
        Err(error) => shell
            .control_feedback
            .show_feedback_toast(tr_with("Backup failed: {error}", &[("error", &error)])),
    }
}
fn chooser(id: &str) -> gtk::FileDialog {
    let resource = "preferences/dialogs/backup.ui";
    crate::ui_resource::object(&crate::ui_resource::builder(resource), resource, id)
}
