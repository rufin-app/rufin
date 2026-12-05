//! The Rooms button of the top bar and its popover: creating or joining a room, and who is in
//! the room this device listens in.
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use localization::{tr, tr_with};
use rufin_core::room::{RoomAction as Action, RoomRequest, RoomStatus as Status, RoomView};

use crate::shell::shell::Shell;

const ICON: &str = "rufin-people-symbolic";

/// The popover's parts, once it was opened.
struct Shown {
    pages: gtk::Stack,
    name: adw::EntryRow,
    avatar: adw::Avatar,
    create: gtk::Button,
    reach: adw::ActionRow,
    invite: adw::EntryRow,
    join: gtk::Button,
    failure: gtk::Label,
    room_group: adw::PreferencesGroup,
    room: adw::ActionRow,
    member_rows: RefCell<Vec<adw::ActionRow>>,
    new_invite: gtk::Button,
    control: adw::SwitchRow,
    keep: adw::SwitchRow,
    starts: adw::SwitchRow,
    rules: adw::ActionRow,
    room_reach: adw::ActionRow,
    leave: gtk::Button,
}

/// Asks before the host ends the room for everyone, offering to leave it to the member that
/// has been in it longest instead. The question opens over the window, so it outlasts the
/// popover `from` is in.
fn confirm_end(shell: &Rc<Shell>, room: &RoomView, from: &gtk::Button) {
    let dialog = adw::AlertDialog::builder()
        .heading(tr("End the room?"))
        .body(tr("Everyone stops listening together"))
        .build();
    dialog.add_response("cancel", &tr("Cancel"));
    let next = room.members.iter().find(|member| !member.you);
    if let Some(next) = next {
        let label = tr_with("Make {name} host and leave", &[("name", &next.name)]);
        dialog.add_response("hand", &label);
    }
    dialog.add_response("end", &tr("End room"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("end", adw::ResponseAppearance::Destructive);
    let weak = Rc::downgrade(shell);
    let next = next.map(|member| member.id.clone());
    dialog.choose(
        from.root().as_ref(),
        None::<&gtk::gio::Cancellable>,
        move |response| {
            let Some(shell) = weak.upgrade() else { return };
            match (response.as_str(), next) {
                ("end", _) => run(&shell, Action::Leave, None),
                ("hand", Some(member)) => run(
                    &shell,
                    Action::Handover {
                        member,
                        leave: true,
                    },
                    None,
                ),
                _ => {}
            }
        },
    );
}

/// Asks the host about a member's request, over the window.
fn request_prompt(shell: &Rc<Shell>, request: &RoomRequest) -> adw::AlertDialog {
    let count = request.songs.to_string();
    let values = [("name", request.name.as_str()), ("count", count.as_str())];
    let (heading, body) = match request.now {
        true => (
            tr_with("{name} wants to play {count} songs now", &values),
            tr("This replaces the room's queue."),
        ),
        false => (
            tr_with("{name} wants to add {count} songs", &values),
            tr("They go at the end of the queue."),
        ),
    };
    let body = match request.more {
        0 => body,
        more => format!(
            "{body}\n{}",
            tr_with("{count} more waiting", &[("count", &more.to_string())])
        ),
    };
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("decline", &tr("Decline"));
    dialog.add_response("allow", &tr("Allow"));
    dialog.set_default_response(Some("allow"));
    // Closing the prompt declines: a request left waiting would hide the ones behind it.
    dialog.set_close_response("decline");
    dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
    let (weak, id) = (Rc::downgrade(shell), request.id);
    dialog.connect_response(None, move |_, response| {
        let Some(shell) = weak.upgrade() else { return };
        // The prompt also closes once its request was answered.
        let pending = (shell.products.room.status().room)
            .and_then(|room| room.request)
            .is_some_and(|request| request.id == id);
        if pending {
            let allow = response == "allow";
            run(&shell, Action::Answer { request: id, allow }, None);
        }
    });
    dialog.present(Some(&shell.chrome.window));
    dialog
}

/// An invite link was opened: asks whether to join its room, and under which name.
fn ask_join(shell: &Rc<Shell>, over: &gtk::MenuButton, invite: &str) {
    let owner = &shell.products.room;
    let room = owner.invite_room(invite.into());
    if room.is_empty() {
        (shell.control_feedback).show_feedback_toast(tr("This is not a room invite"));
        return;
    }
    let name = adw::EntryRow::builder()
        .title(tr("Your name"))
        .text(owner.status().your_name)
        .activates_default(true)
        .build();
    let named = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    named.append(&name);
    let dialog = adw::AlertDialog::builder()
        .heading(tr_with("Join {room}?", &[("room", &room)]))
        .extra_child(&named)
        .build();
    dialog.add_response("cancel", &tr("Cancel"));
    dialog.add_response("join", &tr("Join"));
    dialog.set_default_response(Some("join"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("join", adw::ResponseAppearance::Suggested);
    let (weak, invite) = (Rc::downgrade(shell), invite.to_owned());
    dialog.choose(
        over.root().as_ref(),
        None::<&gtk::gio::Cancellable>,
        move |response| {
            if response.as_str() == "join"
                && let Some(shell) = weak.upgrade()
            {
                let name = name.text().into();
                run(&shell, Action::Join { invite, name }, None);
            }
        },
    );
}

fn run(shell: &Rc<Shell>, action: Action, failure: Option<gtk::Label>) {
    let owner = shell.products.room.clone();
    let result = shell
        .products
        .runtime
        .spawn(async move { owner.execute(action).await });
    let weak = Rc::downgrade(shell);
    gtk::glib::spawn_future_local(async move {
        let failed = match result.await {
            Ok(Ok(_)) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };
        match (failed, failure) {
            (failed, Some(label)) => {
                label.set_visible(failed.is_some());
                label.set_text(failed.as_deref().unwrap_or_default());
            }
            (Some(failed), None) => {
                if let Some(shell) = weak.upgrade() {
                    shell.control_feedback.show_feedback_toast(failed);
                }
            }
            (None, None) => {}
        }
    });
}

/// One of Rufin's avatars as a texture, drawn once; none for one this Rufin lacks.
pub(crate) fn avatar_texture(avatar: &str) -> Option<gtk::gdk::Texture> {
    thread_local! {
        static DRAWN: RefCell<HashMap<String, gtk::gdk::Texture>> = RefCell::default();
    }
    if avatar.is_empty() {
        return None;
    }
    // Only avatars Rufin has are kept: a peer's made-up names stay out.
    if let Some(texture) = DRAWN.with_borrow(|drawn| drawn.get(avatar).cloned()) {
        return Some(texture);
    }
    let png = rufin_core::room::avatar_image(avatar, 128)?;
    let texture = gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from_owned(png)).ok()?;
    DRAWN.with_borrow_mut(|drawn| drawn.insert(avatar.to_owned(), texture.clone()));
    Some(texture)
}

/// An avatar widget showing a listener: its picked avatar, or its initials.
pub(crate) fn show_avatar(widget: &adw::Avatar, name: &str, avatar: &str) {
    widget.set_text(Some(name));
    widget.set_custom_image(avatar_texture(avatar).as_ref());
}

/// The avatars to pick from: the listener's initials, then each of Rufin's sets.
fn avatar_picker(shell: &Rc<Shell>, name: &str) -> gtk::Popover {
    let current = shell.products.room.status().your_avatar;
    let popover = gtk::Popover::new();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(6)
        .margin_end(6)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let grid = || {
        gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(6)
            .max_children_per_line(6)
            .column_spacing(4)
            .row_spacing(4)
            .build()
    };
    let choice = |avatar: &str, label: &str| {
        let tile = adw::Avatar::new(48, Some(name), true);
        tile.set_custom_image(avatar_texture(avatar).as_ref());
        let button = gtk::Button::builder()
            .child(&tile)
            .tooltip_text(label)
            .css_classes(["flat", "avatar-choice"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        if avatar == current {
            button.add_css_class("selected");
        }
        let (weak, popup, avatar) = (Rc::downgrade(shell), popover.downgrade(), avatar.to_owned());
        button.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                run(
                    &shell,
                    Action::Avatar {
                        avatar: avatar.clone(),
                    },
                    None,
                );
            }
            if let Some(popover) = popup.upgrade() {
                popover.popdown();
            }
        });
        button
    };
    let initials = grid();
    initials.append(&choice("", &tr("Initials")));
    content.append(&initials);
    for set in rufin_core::room::avatar_sets() {
        let heading = gtk::Label::builder()
            .label(&set.title)
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        content.append(&heading);
        let avatars = grid();
        for avatar in &set.avatars {
            let label = avatar.rsplit('/').next().unwrap_or(avatar);
            avatars.append(&choice(avatar, label));
        }
        content.append(&avatars);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(420)
        .build();
    popover.set_child(Some(&scroller));
    popover
}

/// A listener as a row: its name, a line under it and its avatar, which picks the listener's
/// own avatar on `shell`'s row of it.
fn named_row(name: &str, line: &str, avatar: &str, picks: Option<&Rc<Shell>>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(name)
        .subtitle(line)
        .title_lines(1)
        .build();
    let tile = adw::Avatar::new(28, Some(name), true);
    show_avatar(&tile, name, avatar);
    match picks {
        None => row.add_prefix(&tile),
        Some(shell) => {
            let button = avatar_button(shell, name);
            button.set_child(Some(&tile));
            row.add_prefix(&button);
        }
    }
    row
}

/// A button over the listener's avatar that opens the avatars to pick from.
fn avatar_button(shell: &Rc<Shell>, name: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .valign(gtk::Align::Center)
        .has_frame(false)
        .tooltip_text(tr("Choose avatar"))
        .css_classes(["avatar-button"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&tr("Choose avatar"))]);
    bind_avatar_button(shell, &button, name);
    button
}

/// Builds the picker anew each time `button` opens it, so it marks the current avatar.
fn bind_avatar_button(shell: &Rc<Shell>, button: &gtk::MenuButton, name: &str) {
    let (weak, name) = (Rc::downgrade(shell), name.to_owned());
    button.set_create_popup_func(move |button| {
        if let Some(shell) = weak.upgrade() {
            button.set_popover(Some(&avatar_picker(&shell, &name)));
        }
    });
}

/// Puts `rows` in `group` in place of the ones it held.
fn replace_rows(
    group: &adw::PreferencesGroup,
    held: &RefCell<Vec<adw::ActionRow>>,
    rows: Vec<adw::ActionRow>,
) {
    for row in held.take() {
        group.remove(&row);
    }
    for row in &rows {
        group.add(row);
    }
    held.replace(rows);
}

fn show(shell: &Rc<Shell>, shown: &Shown, status: &Status) {
    let listening = |count: usize| tr_with("{count} listening", &[("count", &count.to_string())]);
    let Some(room) = &status.room else {
        shown.pages.set_visible_child_name("start");
        if shown.name.text().is_empty() {
            shown.name.set_text(&status.your_name);
        }
        show_avatar(&shown.avatar, &shown.name.text(), &status.your_avatar);
        shown.reach.set_title(&status.reach);
        // A join under way is given up from where it was started.
        let joining = status.joining;
        (shown.join).set_label(&if joining { tr("Cancel") } else { tr("Join") });
        (shown.join).set_sensitive(joining || !shown.invite.text().trim().is_empty());
        // The button is the row's own: only the link is held still.
        shown.invite.set_editable(!joining);
        shown.create.set_sensitive(!joining);
        return;
    };
    shown.pages.set_visible_child_name("room");
    shown.failure.set_visible(false);
    shown.invite.set_text("");
    shown.room.set_title(&room.name);
    shown.room.set_subtitle(&listening(room.members.len()));
    let leave = if room.hosting {
        tr("End room")
    } else {
        tr("Leave room")
    };
    shown.leave.set_tooltip_text(Some(&leave));
    (shown.leave).update_property(&[gtk::accessible::Property::Label(&leave)]);
    shown.room_reach.set_title(&room.reach);
    shown.new_invite.set_visible(room.hosting);
    shown.control.set_visible(room.hosting);
    shown.rules.set_visible(!room.hosting && !room.control);
    shown.control.set_active(room.control);
    shown.keep.set_visible(room.hosting);
    shown.keep.set_sensitive(!room.local_only);
    shown.keep.set_subtitle(&match room.local_only {
        true => tr("Not for rooms on this network only"),
        false => tr("Creating a room opens it at this link again"),
    });
    shown.keep.set_active(room.kept);
    shown.starts.set_visible(room.hosting && room.kept);
    shown.starts.set_active(room.starts);
    let rows = (room.members.iter())
        .map(|member| {
            let line = if member.sitting_out {
                tr("Sitting this one out")
            } else {
                tr("Listening")
            };
            // The listener changes its avatar from its own row.
            let picks = member.you.then_some(shell);
            let row = named_row(&member.name, &line, &member.avatar, picks);
            let tag = match (member.host, member.you) {
                (true, _) => Some(tr("Host")),
                (false, true) => Some(tr("You")),
                _ => None,
            };
            if let Some(tag) = tag {
                let tag = gtk::Label::new(Some(&tag));
                tag.add_css_class("dim-label");
                row.add_suffix(&tag);
            }
            if room.hosting && !member.host {
                let menu = gtk::gio::Menu::new();
                let target = member.id.to_variant();
                for (label, action) in [
                    (tr("Make host"), "room.make-host"),
                    (tr("Remove from room"), "room.remove"),
                ] {
                    let item = gtk::gio::MenuItem::new(Some(&label), None);
                    item.set_action_and_target_value(Some(action), Some(&target));
                    menu.append_item(&item);
                }
                let more = tr_with("{name}'s menu", &[("name", &member.name)]);
                let button = gtk::MenuButton::builder()
                    .icon_name("rufin-view-more-symbolic")
                    .tooltip_text(&more)
                    .menu_model(&menu)
                    .valign(gtk::Align::Center)
                    .has_frame(false)
                    .build();
                button.update_property(&[gtk::accessible::Property::Label(&more)]);
                row.add_suffix(&button);
            }
            row
        })
        .collect();
    replace_rows(&shown.room_group, &shown.member_rows, rows);
}

fn popover(shell: &Rc<Shell>, shared: &Rc<RefCell<String>>) -> (gtk::Popover, Shown) {
    let resource = "shell/rooms.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        popover: gtk::Popover,
        pages: gtk::Stack,
        name: adw::EntryRow,
        avatar_button: gtk::MenuButton,
        avatar: adw::Avatar,
        create: gtk::Button,
        reach: adw::ActionRow,
        reach_change: gtk::Button,
        invite: adw::EntryRow,
        join: gtk::Button,
        failure: gtk::Label,
        room_group: adw::PreferencesGroup,
        room: adw::ActionRow,
        copy_invite: gtk::Button,
        copy_invite_icon: gtk::Image,
        new_invite: gtk::Button,
        control: adw::SwitchRow,
        keep: adw::SwitchRow,
        starts: adw::SwitchRow,
        rules: adw::ActionRow,
        room_reach: adw::ActionRow,
        leave: gtk::Button,
    });
    let weak = Rc::downgrade(shell);
    new_invite.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            run(&shell, Action::NewInvite, None);
        }
    });
    // What the host does to its members, from their menus in the popover.
    let actions = gtk::gio::SimpleActionGroup::new();
    for (name, act) in [
        (
            "make-host",
            (|member| Action::Handover {
                member,
                leave: false,
            }) as fn(String) -> Action,
        ),
        ("remove", |member| Action::Remove { member }),
    ] {
        let action = gtk::gio::SimpleAction::new(name, Some(gtk::glib::VariantTy::STRING));
        let weak = Rc::downgrade(shell);
        action.connect_activate(move |_, member| {
            let (Some(shell), Some(member)) = (weak.upgrade(), member.and_then(|m| m.str())) else {
                return;
            };
            run(&shell, act(member.to_owned()), None);
        });
        actions.add_action(&action);
    }
    popover.insert_action_group("room", Some(&actions));
    let weak = Rc::downgrade(shell);
    control.connect_active_notify(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        // Showing the room sets the switch too: only the listener's turn of it is asked.
        let on = row.is_active();
        if (shell.products.room.status().room)
            .is_some_and(|room| room.hosting && room.control != on)
        {
            run(&shell, Action::Control { on }, None);
        }
    });
    let weak = Rc::downgrade(shell);
    keep.connect_active_notify(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        let on = row.is_active();
        if (shell.products.room.status().room).is_some_and(|room| room.hosting && room.kept != on) {
            run(&shell, Action::Keep { on }, None);
        }
    });
    let weak = Rc::downgrade(shell);
    starts.connect_active_notify(move |row| {
        let Some(shell) = weak.upgrade() else { return };
        let on = row.is_active();
        if (shell.products.room.status().room).is_some_and(|room| room.hosting && room.starts != on)
        {
            run(&shell, Action::Start { on }, None);
        }
    });
    popover.connect_show(crate::widgets::interactions::align_topbar_popup);
    // The picker beside the name shows the name as it is typed.
    let (weak, typed) = (Rc::downgrade(shell), name.downgrade());
    avatar_button.set_create_popup_func(move |button| {
        if let (Some(shell), Some(name)) = (weak.upgrade(), typed.upgrade()) {
            button.set_popover(Some(&avatar_picker(&shell, &name.text())));
        }
    });
    let tile = avatar.downgrade();
    name.connect_changed(move |name| {
        if let Some(tile) = tile.upgrade() {
            tile.set_text(Some(&name.text()));
        }
    });
    // It opens on Create, not on the name with its text selected.
    let (first, typed) = (create.downgrade(), name.downgrade());
    popover.connect_show(move |_| {
        if let (Some(create), Some(name)) = (first.upgrade(), typed.upgrade()) {
            create.grab_focus();
            name.select_region(-1, -1);
        }
    });
    let (weak, called, failed) = (Rc::downgrade(shell), name.downgrade(), failure.downgrade());
    create.connect_clicked(move |_| {
        if let (Some(shell), Some(name)) = (weak.upgrade(), called.upgrade()) {
            let name = name.text().into();
            run(&shell, Action::Create { name }, failed.upgrade());
        }
    });
    let (weak, button) = (Rc::downgrade(shell), join.downgrade());
    invite.connect_changed(move |invite| {
        if let (Some(shell), Some(button)) = (weak.upgrade(), button.upgrade()) {
            let joining = shell.products.room.status().joining;
            button.set_sensitive(joining || !invite.text().trim().is_empty());
        }
    });
    let (weak, called, failed, link) = (
        Rc::downgrade(shell),
        name.downgrade(),
        failure.downgrade(),
        invite.downgrade(),
    );
    let joining = move || {
        if let (Some(shell), Some(name), Some(link)) =
            (weak.upgrade(), called.upgrade(), link.upgrade())
        {
            let action = match shell.products.room.status().joining {
                true => Action::Leave,
                false => Action::Join {
                    invite: link.text().trim().into(),
                    name: name.text().into(),
                },
            };
            run(&shell, action, failed.upgrade());
        }
    };
    let entered = joining.clone();
    invite.connect_entry_activated(move |_| entered());
    join.connect_clicked(move |_| joining());
    let (weak, popup) = (Rc::downgrade(shell), popover.downgrade());
    reach_change.connect_clicked(move |_| {
        if let Some(popover) = popup.upgrade() {
            popover.popdown();
        }
        if let Some(shell) = weak.upgrade() {
            (shell.preferences.integration).replace(Some("iroh_relay".into()));
            super::present_preferences_dialog_with_page(
                &shell,
                super::PreferencesPageKind::Integrations,
                false,
                false,
            );
        }
    });
    let copy = crate::widgets::clipboard::copy_action(copy_invite.upcast_ref(), &copy_invite_icon);
    let shared = shared.clone();
    copy_invite.connect_clicked(move |_| copy(&shared.borrow()));
    let (weak, popup) = (Rc::downgrade(shell), popover.downgrade());
    leave.connect_clicked(move |button| {
        let Some(shell) = weak.upgrade() else { return };
        match shell.products.room.status().room {
            Some(room) if room.hosting => confirm_end(&shell, &room, button),
            _ => run(&shell, Action::Leave, None),
        }
        if let Some(popover) = popup.upgrade() {
            popover.popdown();
        }
    });
    let shown = Shown {
        pages,
        name,
        avatar,
        create,
        reach,
        invite,
        join,
        failure,
        room_group,
        room,
        member_rows: RefCell::default(),
        new_invite,
        control,
        keep,
        starts,
        rules,
        room_reach,
        leave,
    };
    (popover, shown)
}

/// Binds the Rooms button. Answers what an opened invite link does: it asks whether to join
/// the link's room.
pub fn bind_popover(shell: &Rc<Shell>, button: &gtk::MenuButton) -> impl Fn(&str) + 'static {
    let shown = Rc::new(RefCell::new(None::<Shown>));
    let offered = button.downgrade();
    let invite = Rc::new(RefCell::new(String::new()));
    let (weak, opened, link) = (Rc::downgrade(shell), shown.clone(), invite.clone());
    button.set_create_popup_func(move |button| {
        let Some(shell) = weak.upgrade() else {
            return;
        };
        if opened.borrow().is_none() {
            let (popover, parts) = popover(&shell, &link);
            button.set_popover(Some(&popover));
            opened.replace(Some(parts));
        }
        if let Some(parts) = opened.borrow().as_ref() {
            show(&shell, parts, &shell.products.room.status());
        }
    });
    let mut updates = shell.products.room.subscribe();
    let (weak, button) = (Rc::downgrade(shell), button.downgrade());
    gtk::glib::spawn_future_local(async move {
        let mut told = updates.borrow().notice.as_ref().map(|notice| notice.serial);
        let mut counted = None::<Option<usize>>;
        // The host's prompt for the request it answers next, one at a time.
        let mut prompt: Option<(u64, gtk::glib::WeakRef<adw::AlertDialog>)> = None;
        loop {
            let status = updates.borrow_and_update().clone();
            let (Some(shell), Some(button)) = (weak.upgrade(), button.upgrade()) else {
                break;
            };
            // Outside a room the button is its icon, as its neighbours; in one it also counts
            // who listens.
            let members = status.room.as_ref().map(|room| room.members.len());
            if counted.replace(members) != Some(members) {
                match members {
                    Some(members) => {
                        let content = adw::ButtonContent::builder()
                            .icon_name(ICON)
                            .label(members.to_string())
                            .build();
                        button.set_child(Some(&content));
                        button.add_css_class("counted");
                    }
                    None => {
                        button.set_icon_name(ICON);
                        button.remove_css_class("counted");
                    }
                }
            }
            let tooltip = match &status.room {
                Some(room) => {
                    button.add_css_class("accent");
                    room.name.clone()
                }
                None => {
                    button.remove_css_class("accent");
                    tr("Rooms")
                }
            };
            button.set_tooltip_text(Some(&tooltip));
            invite.replace(
                (status.room.as_ref())
                    .map(|room| room.invite.clone())
                    .unwrap_or_default(),
            );
            if let Some(parts) = shown.borrow().as_ref() {
                show(&shell, parts, &status);
            }
            let request = (status.room.as_ref()).and_then(|room| room.request.as_ref());
            if prompt.as_ref().map(|(id, _)| *id) != request.map(|request| request.id) {
                if let Some(dialog) = prompt.take().and_then(|(_, dialog)| dialog.upgrade()) {
                    dialog.force_close();
                }
                prompt = request
                    .map(|request| (request.id, request_prompt(&shell, request).downgrade()));
            }
            if let Some(notice) = (status.notice.as_ref())
                .filter(|notice| told.replace(notice.serial) != Some(notice.serial))
            {
                (shell.control_feedback).show_feedback_toast(notice.text.clone());
            }
            drop(shell);
            if updates.changed().await.is_err() {
                break;
            }
        }
    });
    let (weak, button) = (Rc::downgrade(shell), offered);
    move |invite| {
        let (Some(shell), Some(button)) = (weak.upgrade(), button.upgrade()) else {
            return;
        };
        if shell.products.room.status().room.is_some() {
            (shell.control_feedback).show_feedback_toast(tr("Leave this room first"));
            return;
        }
        ask_join(&shell, &button, invite);
    }
}
