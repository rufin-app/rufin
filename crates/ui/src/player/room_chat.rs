//! A room's chat beside its queue: what members say and what happens in the room, one feed.
use std::cell::Cell;

use adw::prelude::*;
use localization::{tr, tr_with};
use rufin_core::room::{RoomAction, RoomLine, RoomView};

pub(crate) struct RoomChat {
    views: adw::ToggleGroup,
    chat_toggle: adw::Toggle,
    /// What the queue view shows, which the chat takes the place of.
    queue: [gtk::Widget; 2],
    chat: gtk::Box,
    scroller: gtk::ScrolledWindow,
    lines: gtk::ListBox,
    entry: gtk::Entry,
    send: gtk::Button,
    /// The last line shown, and the last one the listener saw with the chat open.
    shown: Cell<u64>,
    seen: Cell<u64>,
}

impl RoomChat {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        views: adw::ToggleGroup,
        chat_toggle: adw::Toggle,
        queue: [gtk::Widget; 2],
        chat: gtk::Box,
        scroller: gtk::ScrolledWindow,
        lines: gtk::ListBox,
        entry: gtk::Entry,
        send: gtk::Button,
    ) -> Self {
        Self {
            views,
            chat_toggle,
            queue,
            chat,
            scroller,
            lines,
            entry,
            send,
            shown: Cell::new(0),
            seen: Cell::new(0),
        }
    }

    fn chatting(&self) -> bool {
        self.views.active_name().as_deref() == Some("chat")
    }

    /// Shows the room's chat, or none outside a room.
    pub(crate) fn show(&self, room: Option<&RoomView>) {
        self.views.set_visible(room.is_some());
        let Some(room) = room else {
            // Out of the room the queue is all there is.
            self.views.set_active_name(Some("queue"));
            while let Some(row) = self.lines.row_at_index(0) {
                self.lines.remove(&row);
            }
            self.shown.set(0);
            self.seen.set(0);
            self.toggled();
            return;
        };
        let added = (room.feed.iter())
            .filter(|line| line.serial > self.shown.get())
            .collect::<Vec<_>>();
        for line in &added {
            self.lines.append(&row(line));
        }
        if let Some(last) = added.last() {
            self.shown.set(last.serial);
            // The newest line comes into view.
            let adjustment = self.scroller.vadjustment();
            gtk::glib::idle_add_local_once(move || {
                adjustment.set_value(adjustment.upper() - adjustment.page_size());
            });
        }
        // The room keeps so many lines: older rows go with them.
        let kept = room.feed.len() as i32;
        while self.lines.observe_children().n_items() as i32 > kept {
            match self.lines.row_at_index(0) {
                Some(row) => self.lines.remove(&row),
                None => break,
            }
        }
        if self.chatting() {
            self.seen.set(self.shown.get());
        }
        let unread = (room.feed.iter())
            .filter(|line| !line.you && !line.activity && line.serial > self.seen.get())
            .count();
        self.chat_toggle.set_label(Some(&match unread {
            0 => tr("Chat"),
            unread => tr_with("Chat ({count})", &[("count", &unread.to_string())]),
        }));
    }

    /// Shows the queue or the chat, as the switch says.
    fn toggled(&self) {
        let chatting = self.chatting();
        for widget in &self.queue {
            widget.set_visible(!chatting);
        }
        self.chat.set_visible(chatting);
        if chatting {
            self.seen.set(self.shown.get());
            self.chat_toggle.set_label(Some(&tr("Chat")));
            self.entry.grab_focus();
        }
    }
}

/// One line of the chat: what happened, centred and quiet; a message under its sender's name,
/// the listener's own at the other side; a few emoji alone, large.
fn row(line: &RoomLine) -> gtk::ListBoxRow {
    let text = gtk::Label::builder()
        .label(&line.text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(!line.activity)
        .xalign(0.0)
        .build();
    // A message's web addresses open in the browser.
    if !line.activity && line.text.contains("http") {
        text.set_markup(&linked(&line.text));
    }
    let content = if line.activity {
        text.set_xalign(0.5);
        text.set_justify(gtk::Justification::Center);
        text.add_css_class("dim-label");
        text.add_css_class("caption");
        text.upcast::<gtk::Widget>()
    } else {
        text.add_css_class(match (line.large, line.you) {
            (true, _) => "room-emoji",
            (false, true) => "room-bubble-own",
            (false, false) => "room-bubble",
        });
        let message = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .halign(if line.you {
                gtk::Align::End
            } else {
                gtk::Align::Start
            })
            .build();
        if line.you {
            message.append(&text);
            message.upcast()
        } else {
            let name = gtk::Label::builder().label(&line.name).xalign(0.0).build();
            name.add_css_class("caption-heading");
            name.add_css_class("dim-label");
            message.append(&name);
            message.append(&text);
            // Others' messages stand beside who said them.
            let avatar = adw::Avatar::new(28, None, true);
            avatar.set_valign(gtk::Align::End);
            crate::preferences::preferences::rooms::show_avatar(&avatar, &line.name, &line.avatar);
            let said = gtk::Box::builder()
                .spacing(8)
                .halign(gtk::Align::Start)
                .build();
            said.append(&avatar);
            said.append(&message);
            said.upcast()
        }
    };
    gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(false)
        .css_classes(["room-line"])
        .build()
}

/// Binds the switch and the composer: what the listener types goes to the room.
pub(crate) fn connect(
    player: &std::rc::Rc<crate::player::PlayerUi>,
    window: &crate::shell::shell::Shell,
) {
    let chat = &player.right_panel.room_chat;
    let weak = std::rc::Rc::downgrade(player);
    chat.views.connect_active_name_notify(move |_| {
        if let Some(player) = weak.upgrade() {
            player.right_panel.room_chat.toggled();
        }
    });
    let (room, runtime) = (
        window.products.room.clone(),
        window.products.runtime.clone(),
    );
    let say = move |entry: &gtk::Entry| {
        let text = entry.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        entry.set_text("");
        let room = room.clone();
        runtime.spawn(async move {
            let _ = room.execute(RoomAction::Say { text }).await;
        });
    };
    let said = say.clone();
    chat.entry.connect_activate(move |entry| said(entry));
    let entry = chat.entry.downgrade();
    chat.send.connect_clicked(move |_| {
        if let Some(entry) = entry.upgrade() {
            say(&entry);
        }
    });
}

/// A message as markup whose `http` and `https` addresses are links; the rest is plain text.
fn linked(text: &str) -> String {
    let mut markup = String::new();
    let mut rest = text;
    while let Some(start) = (rest.find("https://").into_iter())
        .chain(rest.find("http://"))
        .min()
    {
        let (before, address) = rest.split_at(start);
        markup.push_str(&gtk::glib::markup_escape_text(before));
        let end = address.find(char::is_whitespace).unwrap_or(address.len());
        // Punctuation that closes a sentence is not part of the address.
        let link = (address.split_at(end).0)
            .trim_end_matches(['.', ',', '!', '?', ';', ':', ')', '\'', '"']);
        let escaped = gtk::glib::markup_escape_text(link);
        markup.push_str(&format!("<a href=\"{escaped}\">{escaped}</a>"));
        rest = address.split_at(link.len()).1;
    }
    markup.push_str(&gtk::glib::markup_escape_text(rest));
    markup
}
