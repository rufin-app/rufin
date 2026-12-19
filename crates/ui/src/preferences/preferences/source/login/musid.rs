use super::*;
use std::collections::HashSet;
use std::time::Duration;

use gtk::{gdk, gio, glib};
use sources::{
    MusidLoginState, MusidLxScriptInfo, MusidLxState, MusidProviderInfo, MusidProviderStatus,
    MusidQrPoll, MusidQrPollState, MusidSettingsInput,
};

struct MusidSetupFlow {
    presentation: &'static SourcePresentation,
    disabled: Rc<RefCell<HashSet<String>>>,
}

pub(super) fn setup_flow(
    _shell: &Rc<Shell>,
    presentation: &'static SourcePresentation,
) -> Rc<dyn SourceSetupFlow> {
    Rc::new(MusidSetupFlow {
        presentation,
        disabled: Rc::new(RefCell::new(HashSet::new())),
    })
}

impl SourceSetupFlow for MusidSetupFlow {
    fn view(&self, shell: &Rc<Shell>, context: &SetupViewContext) -> gtk::Widget {
        let (scroller, content, _actions, status) =
            setup_scaffold(shell, context, self.presentation);

        let general = adw::PreferencesGroup::builder()
            .title(tr("musid"))
            .description(tr(
                "Aggregated streaming search, daily charts, lyrics, and share-link import",
            ))
            .build();
        let name_row = adw::EntryRow::builder()
            .title(tr("Name"))
            .text(tr("musid"))
            .build();
        general.add(&name_row);
        content.append(&general);

        let services_group = build_services_group(&shell.products.source, &self.disabled);
        content.append(&services_group);

        let lx_group = build_lx_sources_group(shell, None);
        content.append(&lx_group);

        let accounts_group = build_accounts_group(shell);
        content.append(&accounts_group);

        let connect = gtk::Button::builder()
            .label(tr("Connect"))
            .halign(gtk::Align::Center)
            .margin_top(6)
            .build();
        connect.add_css_class("suggested-action");
        connect.add_css_class("pill");
        connect_entry_row_activation(&name_row, &connect);

        let source = shell.products.source.clone();
        let disabled = Rc::clone(&self.disabled);
        let weak_shell = Rc::downgrade(shell);
        let connect_ref = connect.clone();
        connect.connect_clicked(move |button| {
            let mut disabled_providers: Vec<String> = disabled.borrow().iter().cloned().collect();
            disabled_providers.sort();
            let all_count = source.musid_providers().len();
            if all_count > 0 && disabled_providers.len() >= all_count {
                if let Some(shell) = weak_shell.upgrade() {
                    shell
                        .control_feedback
                        .show_feedback_toast(tr("Enable at least one music service"));
                }
                return;
            }
            button.set_sensitive(false);
            let source = source.clone();
            let button = connect_ref.clone();
            let weak_shell = weak_shell.clone();
            let name = name_row.text().trim().to_string();
            let settings = MusidSettingsInput { disabled_providers };
            glib::spawn_future_local(async move {
                if let Err(error) = source
                    .add_musid(Some(name).filter(|s| !s.is_empty()), settings)
                    .await
                    && let Some(shell) = weak_shell.upgrade()
                {
                    shell.control_feedback.show_feedback_toast(error);
                }
                button.set_sensitive(true);
            });
        });

        content.append(&connect);
        content.append(&status);
        scroller.upcast()
    }
}

pub(super) fn settings_group(
    shell: &Rc<Shell>,
    saved: &EditableSource,
    _presentation: &'static SourcePresentation,
) -> Result<gtk::Widget, String> {
    let section = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();

    let initial_disabled: HashSet<String> = saved
        .musid_settings
        .as_ref()
        .map(|s| s.disabled_providers.iter().cloned().collect())
        .unwrap_or_default();
    let disabled = Rc::new(RefCell::new(initial_disabled));

    let general = adw::PreferencesGroup::builder()
        .title(tr("Source Settings"))
        .build();
    let name_row = adw::EntryRow::builder()
        .title(tr("Name"))
        .text(&saved.source.name)
        .build();
    general.add(&name_row);
    section.append(&general);

    let services_group = build_services_group(&shell.products.source, &disabled);
    section.append(&services_group);

    let lx_group = build_lx_sources_group(shell, None);
    section.append(&lx_group);

    let accounts_group = build_accounts_group(shell);
    section.append(&accounts_group);

    let save = gtk::Button::builder()
        .label(tr("Save"))
        .halign(gtk::Align::End)
        .build();
    save.add_css_class("suggested-action");
    connect_entry_row_activation(&name_row, &save);

    let source = shell.products.source.clone();
    let source_id = saved.source.id.clone();
    let weak_shell = Rc::downgrade(shell);
    save.connect_clicked(move |button| {
        let mut disabled_providers: Vec<String> = disabled.borrow().iter().cloned().collect();
        disabled_providers.sort();
        let all_count = source.musid_providers().len();
        if all_count > 0 && disabled_providers.len() >= all_count {
            if let Some(shell) = weak_shell.upgrade() {
                shell
                    .control_feedback
                    .show_feedback_toast(tr("Enable at least one music service"));
            }
            return;
        }
        let source = source.clone();
        let source_id = source_id.clone();
        let name = name_row.text().trim().to_string();
        let settings = MusidSettingsInput { disabled_providers };
        if let Some(shell) = weak_shell.upgrade() {
            complete_source_save(&shell, button, async move {
                source
                    .save_musid(Some(source_id), name, settings)
                    .await
                    .map_err(|error| error.to_string())
            });
        }
    });

    section.append(&save);
    Ok(section.upcast())
}

fn build_services_group(
    source: &SourceHandle,
    disabled: &Rc<RefCell<HashSet<String>>>,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(tr("Music Services"))
        .description(tr(
            "Choose which platforms participate in aggregated search, charts, and link resolution",
        ))
        .build();
    for info in source.musid_providers() {
        let subtitle = if info.supports_charts {
            tr("Search, playback, and daily charts")
        } else {
            tr("Search and playback")
        };
        let is_enabled = !disabled.borrow().contains(&info.id);
        let row = adw::SwitchRow::builder()
            .title(tr(&info.name))
            .subtitle(subtitle)
            .active(is_enabled)
            .build();
        let disabled = Rc::clone(disabled);
        let provider_id = info.id.clone();
        row.connect_active_notify(move |switch| {
            let mut set = disabled.borrow_mut();
            if switch.is_active() {
                set.remove(&provider_id);
            } else {
                set.insert(provider_id.clone());
            }
        });
        group.add(&row);
    }
    group
}

/// One provider's account row with its Sign Out. The row's buttons run the group's refresh,
/// which holds these rows, so the widgets are held weakly or the two would keep each other.
struct AccountRowWidgets {
    info: MusidProviderInfo,
    row: glib::WeakRef<adw::ActionRow>,
    logout_btn: glib::WeakRef<gtk::Button>,
}

fn build_accounts_group(shell: &Rc<Shell>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(tr("Service Accounts"))
        .description(tr(
            "Sign in via QR code or browser cookies to unlock full-track and high-bitrate streams",
        ))
        .build();

    let rows: Rc<RefCell<Vec<AccountRowWidgets>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh: Rc<dyn Fn()> = {
        let source = shell.products.source.clone();
        let rows_ref = Rc::clone(&rows);
        Rc::new(move || {
            let source = source.clone();
            let rows_ref = Rc::clone(&rows_ref);
            glib::spawn_future_local(async move {
                let statuses = source.musid_provider_statuses().await;
                let items = rows_ref.borrow();
                for widget in items.iter() {
                    if let Some(status) = statuses
                        .iter()
                        .find(|status| status.info.id == widget.info.id)
                    {
                        apply_account_status(widget, status);
                    }
                }
            });
        })
    };

    for info in shell
        .products
        .source
        .musid_providers()
        .into_iter()
        .filter(|p| p.supports_qr_login || p.supports_cookie_login)
    {
        let row = adw::ActionRow::builder()
            .title(tr(&info.name))
            .subtitle(tr("Checking session..."))
            .build();
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();

        if info.supports_qr_login {
            let qr_btn = gtk::Button::builder()
                .label(tr("QR Login"))
                .valign(gtk::Align::Center)
                .build();
            let weak_shell = Rc::downgrade(shell);
            let provider = info.clone();
            let on_done = Rc::clone(&refresh);
            qr_btn.connect_clicked(move |_| {
                if let Some(shell) = weak_shell.upgrade() {
                    present_qr_login_dialog(&shell, &provider, false, Rc::clone(&on_done));
                }
            });
            actions.append(&qr_btn);
        }

        if info.supports_wechat_qr_login {
            let wx_btn = gtk::Button::builder()
                .label(tr("WeChat QR"))
                .valign(gtk::Align::Center)
                .build();
            let weak_shell = Rc::downgrade(shell);
            let provider = info.clone();
            let on_done = Rc::clone(&refresh);
            wx_btn.connect_clicked(move |_| {
                if let Some(shell) = weak_shell.upgrade() {
                    present_qr_login_dialog(&shell, &provider, true, Rc::clone(&on_done));
                }
            });
            actions.append(&wx_btn);
        }

        if info.supports_cookie_login {
            let cookie_btn = gtk::Button::builder()
                .label(tr("Cookies"))
                .valign(gtk::Align::Center)
                .build();
            let weak_shell = Rc::downgrade(shell);
            let provider = info.clone();
            let on_done = Rc::clone(&refresh);
            cookie_btn.connect_clicked(move |_| {
                if let Some(shell) = weak_shell.upgrade() {
                    present_cookie_dialog(&shell, &provider, Rc::clone(&on_done));
                }
            });
            actions.append(&cookie_btn);
        }

        let logout_btn = gtk::Button::builder()
            .label(tr("Sign Out"))
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        logout_btn.add_css_class("destructive-action");
        {
            let source = shell.products.source.clone();
            let weak_shell = Rc::downgrade(shell);
            let provider_id = info.id.clone();
            let on_done = Rc::clone(&refresh);
            logout_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let source = source.clone();
                let weak_shell = weak_shell.clone();
                let provider_id = provider_id.clone();
                let on_done = Rc::clone(&on_done);
                let btn_ref = btn.clone();
                glib::spawn_future_local(async move {
                    if let Err(error) = source.musid_logout(provider_id).await
                        && let Some(shell) = weak_shell.upgrade()
                    {
                        shell
                            .control_feedback
                            .show_feedback_toast(error.to_string());
                    }
                    btn_ref.set_sensitive(true);
                    on_done();
                });
            });
        }
        actions.append(&logout_btn);
        row.add_suffix(&actions);
        group.add(&row);
        rows.borrow_mut().push(AccountRowWidgets {
            info,
            row: row.downgrade(),
            logout_btn: logout_btn.downgrade(),
        });
    }

    refresh();
    group
}

fn apply_account_status(widget: &AccountRowWidgets, status: &MusidProviderStatus) {
    let (Some(row), Some(logout_btn)) = (widget.row.upgrade(), widget.logout_btn.upgrade()) else {
        return;
    };
    match &status.login {
        MusidLoginState::LoggedOut => {
            row.set_subtitle(&tr("Signed out"));
            logout_btn.set_visible(false);
        }
        MusidLoginState::LoggedIn {
            user_id,
            display_name,
        } => {
            let label = display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| user_id.as_deref().filter(|s| !s.is_empty()))
                .map_or_else(
                    || tr("Signed in"),
                    |who| format!("{}: {who}", tr("Signed in")),
                );
            row.set_subtitle(&label);
            logout_btn.set_visible(true);
        }
        MusidLoginState::Expired => {
            row.set_subtitle(&tr("Session expired"));
            logout_btn.set_visible(true);
        }
    }
}

/// What the QR dialog says while a login waits: the provider's own word (risk control, the
/// network, a busy server) when it sent one, else `fallback`.
fn qr_status_text(poll: &MusidQrPoll, fallback: String) -> String {
    if poll.message.trim().is_empty() {
        fallback
    } else {
        poll.message.clone()
    }
}

fn present_qr_login_dialog(
    shell: &Rc<Shell>,
    provider: &MusidProviderInfo,
    wechat: bool,
    on_done: Rc<dyn Fn()>,
) {
    let heading = if wechat {
        format!("{} · {}", tr(&provider.name), tr("WeChat QR"))
    } else {
        tr(&provider.name)
    };
    let dialog = adw::Dialog::builder()
        .title(&heading)
        .content_width(360)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .halign(gtk::Align::Center)
        .build();

    let picture = gtk::Picture::builder()
        .width_request(220)
        .height_request(220)
        .halign(gtk::Align::Center)
        .can_shrink(true)
        .build();
    let status_label = gtk::Label::builder()
        .label(tr("Generating QR code..."))
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let refresh_btn = gtk::Button::builder()
        .label(tr("Refresh QR Code"))
        .halign(gtk::Align::Center)
        .sensitive(false)
        .build();

    body.append(&picture);
    body.append(&status_label);
    body.append(&refresh_btn);
    toolbar.set_content(Some(&body));
    dialog.set_child(Some(&toolbar));

    let active_task: Rc<RefCell<Option<glib::JoinHandle<()>>>> = Rc::new(RefCell::new(None));
    let cancel_on_close = Rc::clone(&active_task);
    dialog.connect_closed(move |_| {
        if let Some(task) = cancel_on_close.borrow_mut().take() {
            task.abort();
        }
    });

    let start_round: Rc<dyn Fn()> = {
        let source = shell.products.source.clone();
        let provider_id = provider.id.clone();
        let picture = picture.downgrade();
        let status_label = status_label.downgrade();
        let refresh_btn_weak = refresh_btn.downgrade();
        let dialog_weak = dialog.downgrade();
        let weak_shell = Rc::downgrade(shell);
        let active_task = Rc::clone(&active_task);
        let on_done = Rc::clone(&on_done);
        Rc::new(move || {
            if let Some(prev) = active_task.borrow_mut().take() {
                prev.abort();
            }
            if let Some(label) = status_label.upgrade() {
                label.set_label(&tr("Generating QR code..."));
            }
            if let Some(btn) = refresh_btn_weak.upgrade() {
                btn.set_sensitive(false);
            }
            let source = source.clone();
            let provider_id = provider_id.clone();
            let picture = picture.clone();
            let status_label = status_label.clone();
            let refresh_btn_weak = refresh_btn_weak.clone();
            let dialog_weak = dialog_weak.clone();
            let weak_shell = weak_shell.clone();
            let on_done = Rc::clone(&on_done);
            let handle = glib::spawn_future_local(async move {
                // A code that expires is replaced this many times in a row before the dialog
                // stops and leaves Refresh to start again.
                const QR_RENEWALS: u8 = 5;
                let mut renewals = 0u8;
                loop {
                    let started = if wechat {
                        source
                            .musid_start_wechat_qr_login(provider_id.clone())
                            .await
                    } else {
                        source.musid_start_qr_login(provider_id.clone()).await
                    };
                    let session = match started {
                        Ok(session) => session,
                        Err(error) => {
                            if let Some(label) = status_label.upgrade() {
                                label.set_label(&error.to_string());
                            }
                            if let Some(btn) = refresh_btn_weak.upgrade() {
                                btn.set_sensitive(true);
                            }
                            return;
                        }
                    };
                    if let Some(pic) = picture.upgrade() {
                        let bytes = glib::Bytes::from_owned(session.png_bytes);
                        if let Ok(texture) = gdk::Texture::from_bytes(&bytes) {
                            pic.set_paintable(Some(&texture));
                        }
                    }
                    if let Some(label) = status_label.upgrade() {
                        label.set_label(&tr("Scan with the mobile app to sign in"));
                    }
                    if let Some(btn) = refresh_btn_weak.upgrade() {
                        btn.set_sensitive(true);
                    }

                    // Falls through once the code expired; every other outcome leaves the future.
                    loop {
                        glib::timeout_future(Duration::from_secs(2)).await;
                        if dialog_weak.upgrade().is_none() {
                            return;
                        }
                        match source
                            .musid_poll_qr_login(provider_id.clone(), session.key.clone())
                            .await
                        {
                            Ok(poll) => match poll.state {
                                MusidQrPollState::Waiting => {
                                    if let Some(label) = status_label.upgrade() {
                                        label.set_label(&qr_status_text(
                                            &poll,
                                            tr("Scan with the mobile app to sign in"),
                                        ));
                                    }
                                }
                                MusidQrPollState::Scanned => {
                                    if let Some(label) = status_label.upgrade() {
                                        label.set_label(&qr_status_text(
                                            &poll,
                                            tr("Scanned — confirm on your phone"),
                                        ));
                                    }
                                }
                                MusidQrPollState::Success => {
                                    on_done();
                                    if let Some(shell) = weak_shell.upgrade() {
                                        shell.control_feedback.show_feedback_toast(tr("Signed in"));
                                    }
                                    if let Some(dialog) = dialog_weak.upgrade() {
                                        dialog.close();
                                    }
                                    return;
                                }
                                MusidQrPollState::Expired => break,
                                MusidQrPollState::Failed => {
                                    if let Some(label) = status_label.upgrade() {
                                        label.set_label(&qr_status_text(
                                            &poll,
                                            tr("QR login failed"),
                                        ));
                                    }
                                    return;
                                }
                            },
                            Err(error) => {
                                if let Some(label) = status_label.upgrade() {
                                    label.set_label(&error.to_string());
                                }
                                return;
                            }
                        }
                    }
                    if renewals >= QR_RENEWALS {
                        if let Some(label) = status_label.upgrade() {
                            label.set_label(&tr_with(
                                "QR code expired {count} times in a row — click Refresh QR Code to try again",
                                &[("count", &renewals.to_string())],
                            ));
                        }
                        return;
                    }
                    renewals += 1;
                    if let Some(label) = status_label.upgrade() {
                        label.set_label(&tr("QR code expired — generating a new one..."));
                    }
                    if let Some(btn) = refresh_btn_weak.upgrade() {
                        btn.set_sensitive(false);
                    }
                }
            });
            *active_task.borrow_mut() = Some(handle);
        })
    };

    let restart = Rc::clone(&start_round);
    refresh_btn.connect_clicked(move |_| {
        restart();
    });

    present_light_dismiss_dialog(&dialog, &shell.chrome.window);
    start_round();
}

fn present_cookie_dialog(shell: &Rc<Shell>, provider: &MusidProviderInfo, on_done: Rc<dyn Fn()>) {
    let dialog = adw::Dialog::builder()
        .title(&format!("{} · {}", tr(&provider.name), tr("Cookies")))
        .content_width(440)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();

    let hint = gtk::Label::builder()
        .label(tr("Paste a browser Cookie header (key=value; ...)"))
        .xalign(0.0)
        .wrap(true)
        .build();
    let entry = gtk::Entry::builder()
        .placeholder_text("MUSIC_U=...; / uin=...; qm_keyst=...; / SESSDATA=...;")
        .build();
    let save_btn = gtk::Button::builder()
        .label(tr("Save"))
        .halign(gtk::Align::End)
        .build();
    save_btn.add_css_class("suggested-action");

    let source = shell.products.source.clone();
    let provider_id = provider.id.clone();
    let weak_shell = Rc::downgrade(shell);
    let dialog_weak = dialog.downgrade();
    let entry_ref = entry.clone();
    // Saving fsyncs the session file off the main thread; the button waits for it.
    save_btn.connect_clicked(move |btn| {
        let text = entry_ref.text().trim().to_string();
        btn.set_sensitive(false);
        let btn_weak = btn.downgrade();
        let source = source.clone();
        let provider_id = provider_id.clone();
        let weak_shell = weak_shell.clone();
        let dialog_weak = dialog_weak.clone();
        let on_done = Rc::clone(&on_done);
        glib::spawn_future_local(async move {
            match source.musid_set_cookies_async(provider_id, text).await {
                Ok(()) => {
                    on_done();
                    if let Some(shell) = weak_shell.upgrade() {
                        shell
                            .control_feedback
                            .show_feedback_toast(tr("Cookies saved"));
                    }
                    if let Some(dialog) = dialog_weak.upgrade() {
                        dialog.close();
                    }
                }
                Err(error) => {
                    if let Some(shell) = weak_shell.upgrade() {
                        shell
                            .control_feedback
                            .show_feedback_toast(error.to_string());
                    }
                }
            }
            if let Some(btn) = btn_weak.upgrade() {
                btn.set_sensitive(true);
            }
        });
    });
    let save_for_activate = save_btn.downgrade();
    entry.connect_activate(move |_| {
        if let Some(save) = save_for_activate.upgrade()
            && save.is_sensitive()
        {
            save.emit_clicked();
        }
    });

    body.append(&hint);
    body.append(&entry);
    body.append(&save_btn);
    toolbar.set_content(Some(&body));
    dialog.set_child(Some(&toolbar));
    present_light_dismiss_dialog(&dialog, &shell.chrome.window);
}

pub(in crate::preferences::preferences) fn lx_status_summary(state: &MusidLxState) -> String {
    let active: Vec<&str> = state
        .scripts
        .iter()
        .filter(|s| s.enabled)
        .map(|s| s.name.as_str())
        .collect();
    if active.is_empty() {
        if state.scripts.is_empty() {
            tr("None")
        } else {
            tr("Off")
        }
    } else {
        active.join(", ")
    }
}

fn lx_platform_display_name(code: &str) -> String {
    match code {
        "wy" => tr("NetEase Cloud Music"),
        "tx" => tr("QQ Music"),
        "kg" => tr("KuGou Music"),
        "kw" => tr("KuWo Music"),
        "mg" => tr("Migu Music"),
        other => other.to_owned(),
    }
}

fn format_lx_script_subtitle(script: &MusidLxScriptInfo) -> String {
    if let Some(ref error) = script.last_error {
        return format!("{}: {error}", tr("Initialization failed"));
    }
    let platforms = if script.platforms.is_empty() {
        tr("Ready")
    } else {
        script
            .platforms
            .iter()
            .map(|code| lx_platform_display_name(code))
            .collect::<Vec<_>>()
            .join(" / ")
    };
    let qualities = if script.qualities.is_empty() {
        String::new()
    } else {
        format!(" · {}", script.qualities.join(" / "))
    };
    let mut parts = vec![format!("{platforms}{qualities}")];
    if !script.author.is_empty() {
        parts.push(script.author.clone());
    } else if !script.description.is_empty() {
        parts.push(script.description.clone());
    }
    parts.join(" · ")
}

/// The group's description by whether `node` was found; it arrives with the state.
fn lx_description(node_available: bool) -> String {
    if node_available {
        tr(
            "Import LX Music (.js) custom audio source scripts to unlock high-bitrate and VIP streams across NetEase, QQ Music, KuGou, KuWo, and Migu",
        )
    } else {
        tr(
            "Node.js (>= 20) was not detected in PATH — install Node.js to execute LX Music custom source scripts",
        )
    }
}

pub(in crate::preferences::preferences) fn build_lx_sources_group(
    shell: &Rc<Shell>,
    on_changed: Option<Rc<dyn Fn()>>,
) -> adw::PreferencesGroup {
    // Whether `node` was found is part of the state, so the description waits for it.
    let group = adw::PreferencesGroup::builder()
        .title(tr("LX Music Custom Sources"))
        .build();

    let prefer_row = adw::SwitchRow::builder()
        .title(tr("Prefer LX custom sources"))
        .subtitle(tr(
            "Query enabled LX scripts before built-in providers when resolving playback streams",
        ))
        .build();
    prefer_row.set_use_markup(false);
    group.add(&prefer_row);

    let url_row = adw::EntryRow::builder().title(tr("Script URL")).build();
    url_row.set_use_markup(false);
    let import_url_btn = gtk::Button::builder()
        .label(tr("Import"))
        .valign(gtk::Align::Center)
        .build();
    import_url_btn.add_css_class("suggested-action");
    url_row.add_suffix(&import_url_btn);
    connect_entry_row_activation(&url_row, &import_url_btn);
    group.add(&url_row);

    // One action a row. Two buttons beside the text took the whole row on a narrow page and
    // left its title and subtitle a letter a line.
    let file_row = adw::ActionRow::builder()
        .title(tr("Import Local Script"))
        .title_lines(1)
        .subtitle(tr("Choose a local .js custom source file from disk"))
        .subtitle_lines(2)
        .build();
    file_row.set_use_markup(false);
    let pick_file_btn = gtk::Button::builder()
        .label(tr("Choose File..."))
        .valign(gtk::Align::Center)
        .build();
    file_row.add_suffix(&pick_file_btn);
    group.add(&file_row);

    // Shown once the state says a VoiceFox installation lists scripts.
    let voicefox_row = adw::ActionRow::builder()
        .title(tr("Import from VoiceFox"))
        .title_lines(1)
        .subtitle(tr(
            "Add every custom source script a VoiceFox installation lists",
        ))
        .subtitle_lines(2)
        .activatable(true)
        .visible(false)
        .build();
    voicefox_row.set_use_markup(false);
    group.add(&voicefox_row);

    let dynamic_rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::new(RefCell::new(Vec::new()));
    let syncing_prefer = Rc::new(Cell::new(false));

    let notify_change: Rc<dyn Fn()> = {
        let on_changed = on_changed.clone();
        Rc::new(move || {
            if let Some(ref cb) = on_changed {
                cb();
            }
        })
    };

    // `rebuild` once it exists, weakly: the rows reach it through `redraw`, and a strong hold
    // would keep the function that holds the rows alive as long as a row is.
    let rebuild_holder: Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    // What a script row's button runs once it changed a script, to draw the rows again.
    let redraw: Rc<dyn Fn()> = {
        let rebuild_holder = Rc::clone(&rebuild_holder);
        Rc::new(move || {
            let refresh = match &*rebuild_holder.borrow() {
                Some(rebuild) => rebuild.upgrade(),
                None => None,
            };
            if let Some(refresh) = refresh {
                refresh();
            }
        })
    };
    // Reads the state off the main thread (the first read probes `node`, each rereads the
    // VoiceFox folder) and draws the rows from it.
    let rebuild: Rc<dyn Fn()> = {
        let redraw = Rc::clone(&redraw);
        let group_weak = group.downgrade();
        let prefer_weak = prefer_row.downgrade();
        let vf_btn_weak = voicefox_row.downgrade();
        let dynamic_rows = Rc::clone(&dynamic_rows);
        let syncing_prefer = Rc::clone(&syncing_prefer);
        let source = shell.products.source.clone();
        let weak_shell = Rc::downgrade(shell);
        let notify_change = Rc::clone(&notify_change);

        Rc::new(move || {
            let redraw = Rc::clone(&redraw);
            let group_weak = group_weak.clone();
            let prefer_weak = prefer_weak.clone();
            let vf_btn_weak = vf_btn_weak.clone();
            let dynamic_rows = Rc::clone(&dynamic_rows);
            let syncing_prefer = Rc::clone(&syncing_prefer);
            let source = source.clone();
            let weak_shell = weak_shell.clone();
            let notify_change = Rc::clone(&notify_change);

            glib::spawn_future_local(async move {
                let state = source.musid_lx_state_async().await;
                let Some(group) = group_weak.upgrade() else {
                    return;
                };
                group.set_description(Some(&lx_description(state.node_available)));
                if let Some(prefer) = prefer_weak.upgrade()
                    && prefer.is_active() != state.prefer_lx
                {
                    syncing_prefer.set(true);
                    prefer.set_active(state.prefer_lx);
                    syncing_prefer.set(false);
                }
                if let Some(vf_btn) = vf_btn_weak.upgrade() {
                    vf_btn.set_visible(state.voicefox_importable > 0);
                }

                // A row drawn before leaves the group here; unparenting makes sure nothing
                // holds it once it is dropped.
                for old in dynamic_rows.borrow_mut().drain(..) {
                    group.remove(&old);
                    old.unparent();
                }

                let count = state.scripts.len();
                for (index, script) in state.scripts.into_iter().enumerate() {
                    let heading = if script.version.is_empty() {
                        script.name.clone()
                    } else {
                        format!("{} · {}", script.name, script.version)
                    };
                    let row = adw::ActionRow::builder()
                        .title(&heading)
                        .subtitle(format_lx_script_subtitle(&script))
                        .subtitle_lines(3)
                        .build();
                    row.set_use_markup(false);
                    row.set_tooltip_text(Some(&script.origin));

                    let controls = gtk::Box::builder()
                        .orientation(gtk::Orientation::Horizontal)
                        .spacing(4)
                        .valign(gtk::Align::Center)
                        .build();

                    let toggle = gtk::Switch::builder()
                        .active(script.enabled)
                        .valign(gtk::Align::Center)
                        .build();
                    {
                        let source = source.clone();
                        let script_id = script.id.clone();
                        let weak_shell = weak_shell.clone();
                        let notify_change = Rc::clone(&notify_change);
                        let redraw = Rc::clone(&redraw);
                        toggle.connect_state_set(move |switch, active| {
                            switch.set_sensitive(false);
                            let source = source.clone();
                            let script_id = script_id.clone();
                            let weak_shell = weak_shell.clone();
                            let notify_change = Rc::clone(&notify_change);
                            let redraw = Rc::clone(&redraw);
                            glib::spawn_future_local(async move {
                                if let Err(err) =
                                    source.musid_lx_set_enabled_async(script_id, active).await
                                    && let Some(shell) = weak_shell.upgrade()
                                {
                                    shell.control_feedback.show_feedback_toast(err.to_string());
                                }
                                notify_change();
                                redraw();
                            });
                            glib::Propagation::Proceed
                        });
                    }
                    controls.append(&toggle);

                    if index > 0 {
                        let up_btn = gtk::Button::builder()
                            .label("↑")
                            .tooltip_text(tr("Move Up"))
                            .valign(gtk::Align::Center)
                            .build();
                        up_btn.add_css_class("flat");
                        let source = source.clone();
                        let script_id = script.id.clone();
                        let notify_change = Rc::clone(&notify_change);
                        let redraw = Rc::clone(&redraw);
                        up_btn.connect_clicked(move |btn| {
                            btn.set_sensitive(false);
                            let source = source.clone();
                            let script_id = script_id.clone();
                            let notify_change = Rc::clone(&notify_change);
                            let redraw = Rc::clone(&redraw);
                            glib::spawn_future_local(async move {
                                let _ = source.musid_lx_move_async(script_id, -1).await;
                                notify_change();
                                redraw();
                            });
                        });
                        controls.append(&up_btn);
                    }

                    if index + 1 < count {
                        let down_btn = gtk::Button::builder()
                            .label("↓")
                            .tooltip_text(tr("Move Down"))
                            .valign(gtk::Align::Center)
                            .build();
                        down_btn.add_css_class("flat");
                        let source = source.clone();
                        let script_id = script.id.clone();
                        let notify_change = Rc::clone(&notify_change);
                        let redraw = Rc::clone(&redraw);
                        down_btn.connect_clicked(move |btn| {
                            btn.set_sensitive(false);
                            let source = source.clone();
                            let script_id = script_id.clone();
                            let notify_change = Rc::clone(&notify_change);
                            let redraw = Rc::clone(&redraw);
                            glib::spawn_future_local(async move {
                                let _ = source.musid_lx_move_async(script_id, 1).await;
                                notify_change();
                                redraw();
                            });
                        });
                        controls.append(&down_btn);
                    }

                    let reload_btn = gtk::Button::builder()
                        .icon_name("rufin-view-refresh-symbolic")
                        .tooltip_text(tr("Reload Script"))
                        .valign(gtk::Align::Center)
                        .build();
                    reload_btn.add_css_class("flat");
                    {
                        let source = source.clone();
                        let script_id = script.id.clone();
                        let weak_shell = weak_shell.clone();
                        let notify_change = Rc::clone(&notify_change);
                        let redraw = Rc::clone(&redraw);
                        reload_btn.connect_clicked(move |btn| {
                            btn.set_sensitive(false);
                            let btn_weak = btn.downgrade();
                            let source = source.clone();
                            let script_id = script_id.clone();
                            let weak_shell = weak_shell.clone();
                            let notify_change = Rc::clone(&notify_change);
                            let redraw = Rc::clone(&redraw);
                            glib::spawn_future_local(async move {
                                match source.musid_lx_reload(script_id).await {
                                    Ok(info) => {
                                        if let Some(shell) = weak_shell.upgrade() {
                                            let msg = match info.last_error {
                                                Some(err) => {
                                                    format!(
                                                        "{}: {err}",
                                                        tr("Initialization failed")
                                                    )
                                                }
                                                None => {
                                                    format!("{}: {}", tr("Reloaded"), info.name)
                                                }
                                            };
                                            shell.control_feedback.show_feedback_toast(msg);
                                        }
                                    }
                                    Err(err) => {
                                        if let Some(shell) = weak_shell.upgrade() {
                                            shell
                                                .control_feedback
                                                .show_feedback_toast(err.to_string());
                                        }
                                    }
                                }
                                if let Some(btn) = btn_weak.upgrade() {
                                    btn.set_sensitive(true);
                                }
                                notify_change();
                                redraw();
                            });
                        });
                    }
                    controls.append(&reload_btn);

                    let remove_btn = gtk::Button::builder()
                        .icon_name("rufin-window-close-symbolic")
                        .tooltip_text(tr("Remove"))
                        .valign(gtk::Align::Center)
                        .build();
                    remove_btn.add_css_class("flat");
                    {
                        let source = source.clone();
                        let script_id = script.id.clone();
                        let weak_shell = weak_shell.clone();
                        let notify_change = Rc::clone(&notify_change);
                        let redraw = Rc::clone(&redraw);
                        remove_btn.connect_clicked(move |btn| {
                            btn.set_sensitive(false);
                            let source = source.clone();
                            let script_id = script_id.clone();
                            let weak_shell = weak_shell.clone();
                            let notify_change = Rc::clone(&notify_change);
                            let redraw = Rc::clone(&redraw);
                            glib::spawn_future_local(async move {
                                if let Err(err) = source.musid_lx_remove_async(script_id).await
                                    && let Some(shell) = weak_shell.upgrade()
                                {
                                    shell.control_feedback.show_feedback_toast(err.to_string());
                                }
                                notify_change();
                                redraw();
                            });
                        });
                    }
                    controls.append(&remove_btn);

                    row.add_suffix(&controls);
                    group.add(&row);
                    dynamic_rows.borrow_mut().push(row);
                }
            });
        })
    };
    *rebuild_holder.borrow_mut() = Some(Rc::downgrade(&rebuild));

    {
        let source = shell.products.source.clone();
        let syncing_prefer = Rc::clone(&syncing_prefer);
        let notify_change = Rc::clone(&notify_change);
        prefer_row.connect_active_notify(move |row| {
            if syncing_prefer.get() {
                return;
            }
            let prefer_lx = row.is_active();
            let source = source.clone();
            let notify_change = Rc::clone(&notify_change);
            glib::spawn_future_local(async move {
                source.musid_lx_set_prefer_async(prefer_lx).await;
                notify_change();
            });
        });
    }

    {
        let source = shell.products.source.clone();
        let weak_shell = Rc::downgrade(shell);
        let url_row_ref = url_row.clone();
        let rebuild = Rc::clone(&rebuild);
        let notify_change = Rc::clone(&notify_change);
        import_url_btn.connect_clicked(move |btn| {
            let input = url_row_ref.text().trim().to_string();
            if input.is_empty() {
                if let Some(shell) = weak_shell.upgrade() {
                    shell
                        .control_feedback
                        .show_feedback_toast(tr("Enter a script URL"));
                }
                return;
            }
            btn.set_sensitive(false);
            let btn_ref = btn.clone();
            let source = source.clone();
            let weak_shell = weak_shell.clone();
            let url_row_clear = url_row_ref.clone();
            let rebuild = Rc::clone(&rebuild);
            let notify_change = Rc::clone(&notify_change);
            glib::spawn_future_local(async move {
                match source.musid_lx_import_url(input).await {
                    Ok(info) => {
                        url_row_clear.set_text("");
                        if let Some(shell) = weak_shell.upgrade() {
                            let msg = match info.last_error {
                                Some(err) => format!("{}: {err}", tr("Initialization failed")),
                                None => format!("{}: {}", tr("Imported LX source"), info.name),
                            };
                            shell.control_feedback.show_feedback_toast(msg);
                        }
                        notify_change();
                        rebuild();
                    }
                    Err(err) => {
                        if let Some(shell) = weak_shell.upgrade() {
                            shell.control_feedback.show_feedback_toast(err.to_string());
                        }
                    }
                }
                btn_ref.set_sensitive(true);
            });
        });
    }

    {
        let source = shell.products.source.clone();
        let weak_shell = Rc::downgrade(shell);
        let rebuild = Rc::clone(&rebuild);
        let notify_change = Rc::clone(&notify_change);
        pick_file_btn.connect_clicked(move |btn| {
            let Some(shell) = weak_shell.upgrade() else {
                return;
            };
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("JavaScript (*.js)"));
            filter.add_pattern("*.js");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder()
                .title(tr("Choose LX Music Script"))
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent = shell.chrome.window.clone();
            let source = source.clone();
            let weak_shell = Rc::downgrade(&shell);
            let rebuild = Rc::clone(&rebuild);
            let notify_change = Rc::clone(&notify_change);
            let btn_ref = btn.clone();
            dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
                let Ok(file) = result else {
                    return;
                };
                let Some(path) = file.path() else {
                    return;
                };
                btn_ref.set_sensitive(false);
                let btn_done = btn_ref.clone();
                let source = source.clone();
                let weak_shell = weak_shell.clone();
                let rebuild = Rc::clone(&rebuild);
                let notify_change = Rc::clone(&notify_change);
                glib::spawn_future_local(async move {
                    match source.musid_lx_import_file(path).await {
                        Ok(info) => {
                            if let Some(shell) = weak_shell.upgrade() {
                                let msg = match info.last_error {
                                    Some(err) => {
                                        format!("{}: {err}", tr("Initialization failed"))
                                    }
                                    None => {
                                        format!("{}: {}", tr("Imported LX source"), info.name)
                                    }
                                };
                                shell.control_feedback.show_feedback_toast(msg);
                            }
                            notify_change();
                            rebuild();
                        }
                        Err(err) => {
                            if let Some(shell) = weak_shell.upgrade() {
                                shell.control_feedback.show_feedback_toast(err.to_string());
                            }
                        }
                    }
                    btn_done.set_sensitive(true);
                });
            });
        });
    }

    {
        let source = shell.products.source.clone();
        let weak_shell = Rc::downgrade(shell);
        let rebuild = Rc::clone(&rebuild);
        let notify_change = Rc::clone(&notify_change);
        voicefox_row.connect_activated(move |row| {
            row.set_sensitive(false);
            let row_ref = row.clone();
            let source = source.clone();
            let weak_shell = weak_shell.clone();
            let rebuild = Rc::clone(&rebuild);
            let notify_change = Rc::clone(&notify_change);
            glib::spawn_future_local(async move {
                match source.musid_lx_import_voicefox().await {
                    Ok(imported) => {
                        if let Some(shell) = weak_shell.upgrade() {
                            let names = imported
                                .iter()
                                .map(|s| s.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            shell.control_feedback.show_feedback_toast(format!(
                                "{}: {names}",
                                tr("Imported LX source")
                            ));
                        }
                        notify_change();
                        rebuild();
                    }
                    Err(err) => {
                        if let Some(shell) = weak_shell.upgrade() {
                            shell.control_feedback.show_feedback_toast(err.to_string());
                        }
                    }
                }
                row_ref.set_sensitive(true);
            });
        });
    }

    rebuild();
    group
}
