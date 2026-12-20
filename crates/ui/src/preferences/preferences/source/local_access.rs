use rufin_core::runtime::source::source_kind_title;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rufin_core::runtime::source::SourceSummary;

use localization::{tr, tr_with};
use sources::SourceId;

use super::login::source_settings_group;
use crate::shell::shell::Shell;
use crate::widgets::layout::large_popup_content_width;
use crate::widgets::local_access::LocalAccessEditor;

const MANAGE_SERVER_CLAMP_WIDTH: i32 = 560;

#[derive(Clone)]
struct ManageServerExitSlot {
    navigation: glib::WeakRef<adw::NavigationView>,
    on_close: Rc<dyn Fn()>,
}

pub fn manage_server_navigation_page(
    shell: &Rc<Shell>,
    server: SourceSummary,
    navigation: &adw::NavigationView,
    preferences_dialog: &adw::Dialog,
    on_close: Rc<dyn Fn()>,
) -> adw::NavigationPage {
    let title = server_display_name(&server);
    let content = manage_server_content(
        shell,
        server,
        ManageServerExitSlot {
            navigation: navigation.downgrade(),
            on_close,
        },
        preferences_dialog,
    );
    adw::NavigationPage::new(&content, &title)
}

fn manage_server_content(
    shell: &Rc<Shell>,
    server: SourceSummary,
    exit: ManageServerExitSlot,
    preferences_dialog: &adw::Dialog,
) -> gtk::Widget {
    let (pairs, selected) = {
        let configured = shell.source.configured.borrow();
        let pairs = configured
            .local_access
            .iter()
            .find(|summary| summary.source_id == server.id)
            .map(|summary| summary.pairs.clone())
            .unwrap_or_default();
        let selected = configured.selected_source_id.as_ref() == Some(&server.id);
        (pairs, selected)
    };
    let resource = "preferences/source/manage_server.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        scroller: gtk::ScrolledWindow,
        clamp: adw::Clamp,
        content: gtk::Box,
    });
    clamp.set_maximum_size(large_popup_content_width(MANAGE_SERVER_CLAMP_WIDTH));
    match shell.products.source.editable(server.id.clone()) {
        Ok(Some(saved)) => {
            if let Some(settings_group) = source_settings_group(shell, &saved) {
                let settings = match settings_group {
                    Ok(settings) => settings,
                    Err(error) => source_settings_error(&error),
                };
                content.append(&settings);
            }
        }
        Ok(None) => {}
        Err(error) => content.append(&source_settings_error(&error.to_string())),
    }

    if let Some(row) = super::playlist_auto_save_row(shell, &server) {
        content.append(&row);
    }

    let exit_for_save = exit.clone();
    LocalAccessEditor::mount(
        &shell.products.source,
        &shell.chrome.window,
        server.id.clone(),
        pairs,
        None,
        &content,
        Rc::new(move || close_manage_server(&exit_for_save)),
    );

    content.append(&server_actions_group(
        shell,
        &server,
        selected,
        &exit,
        preferences_dialog,
    ));
    scroller.upcast()
}

fn source_settings_error(error: &str) -> gtk::Widget {
    let label = gtk::Label::new(Some(error));
    label.set_wrap(true);
    label.upcast()
}

fn close_manage_server(exit: &ManageServerExitSlot) {
    if let Some(navigation) = exit.navigation.upgrade() {
        navigation.pop();
    }
    (exit.on_close)();
}

fn server_actions_group(
    shell: &Rc<Shell>,
    server: &SourceSummary,
    selected: bool,
    exit: &ManageServerExitSlot,
    preferences_dialog: &adw::Dialog,
) -> adw::PreferencesGroup {
    let resource = "preferences/source/server_actions.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        group: adw::PreferencesGroup,
        select: gtk::Button,
        resync: gtk::Button,
        forget: gtk::Button,
    });

    if !selected {
        let source = shell.products.source.clone();
        let source_id = server.id.clone();
        let exit = exit.clone();
        let preferences_dialog = preferences_dialog.downgrade();
        select.connect_clicked(move |_| {
            let source = source.clone();
            let source_id = source_id.clone();
            gtk::glib::spawn_future_local(async move {
                let _ = source.select_source(source_id).await;
            });
            close_manage_server(&exit);
            if let Some(dialog) = preferences_dialog.upgrade() {
                dialog.close();
            }
        });
    } else {
        select.set_visible(false);
    }

    let source = shell.products.source.clone();
    let source_id = server.id.clone();
    let preferences_dialog_for_resync = preferences_dialog.downgrade();
    resync.connect_clicked(move |_| {
        let source = source.clone();
        let source_id = source_id.clone();
        gtk::glib::spawn_future_local(async move {
            let _ = source.refresh_source(source_id, false).await;
        });
        if let Some(dialog) = preferences_dialog_for_resync.upgrade() {
            dialog.close();
        }
    });
    let forget_shell = Rc::clone(shell);
    let source_id = server.id.clone();
    let server_name = server_display_name(server);
    let exit = exit.clone();
    let preferences_dialog = preferences_dialog.downgrade();
    forget.connect_clicked(move |_| {
        confirm_forget_source(
            &forget_shell,
            source_id.clone(),
            &server_name,
            Rc::new({
                let exit = exit.clone();
                let preferences_dialog = preferences_dialog.clone();
                move || {
                    close_manage_server(&exit);
                    if let Some(dialog) = preferences_dialog.upgrade() {
                        dialog.close();
                    }
                }
            }),
        );
    });
    group
}

pub fn confirm_forget_source(
    shell: &Rc<Shell>,
    source_id: SourceId,
    server_name: &str,
    after_forget: Rc<dyn Fn()>,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(tr("Forget Source"))
        .body(tr_with(
            "Remove everything Rufin keeps about {name}, including its favorites, ratings and lyrics?",
            &[("name", server_name)],
        ))
        .build();
    let cancel = tr("Cancel");
    let forget = tr("Forget Source");
    dialog.add_responses(&[("cancel", cancel.as_str()), ("forget", forget.as_str())]);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
    let source = shell.products.source.clone();
    dialog.choose(
        Some(&shell.chrome.window),
        None::<&gio::Cancellable>,
        move |response| {
            if response.as_str() == "forget" {
                gtk::glib::spawn_future_local(async move {
                    let _ = source.forget_source(source_id).await;
                });
                after_forget();
            }
        },
    );
}

fn server_display_name(server: &SourceSummary) -> String {
    if server.name.trim().is_empty() {
        source_kind_title(&server.kind)
            .map(tr)
            .unwrap_or_else(|| server.kind.clone())
    } else {
        server.name.clone()
    }
}
