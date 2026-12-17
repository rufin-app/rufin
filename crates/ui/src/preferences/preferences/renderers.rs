//! Renderers by address, under the casting rows of Privacy & Security: UPnP renderers Rufin
//! reaches directly, each as this device last reached it, with Add renderer at the end.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use rufin_core::settings::presentation::{
    added_renderer_texts, is_local_name, looking_for_renderer,
};

use crate::shell::shell::Shell;

struct Renderers {
    shell: Rc<Shell>,
    group: adw::PreferencesGroup,
    add: adw::ButtonRow,
    rows: RefCell<Vec<adw::ActionRow>>,
}

pub(super) fn group(shell: &Rc<Shell>) -> adw::PreferencesGroup {
    let texts = added_renderer_texts();
    let renderers = Rc::new(Renderers {
        shell: Rc::clone(shell),
        group: adw::PreferencesGroup::builder()
            .title(&texts.group_title)
            .description(&texts.group_description)
            .build(),
        add: adw::ButtonRow::builder()
            .title(&texts.add)
            .start_icon_name("rufin-list-add-symbolic")
            .build(),
        rows: RefCell::new(Vec::new()),
    });
    renderers.group.add(&renderers.add);
    let weak = Rc::downgrade(&renderers);
    renderers.add.connect_activated(move |_| {
        if let Some(renderers) = weak.upgrade() {
            renderers.edit(None);
        }
    });
    renderers.refresh();
    // Each renderer is asked from this device as the page opens.
    let weak = Rc::downgrade(&renderers);
    let entries = shell.settings.current.borrow().cast_renderers.clone();
    let playback = shell.products.playback.clone();
    glib::spawn_future_local(async move {
        for entry in entries {
            let _ = playback.clone().check_renderer(entry).await;
            match weak.upgrade() {
                Some(renderers) => renderers.refresh(),
                None => return,
            }
        }
    });
    // The rows' buttons reach this weakly: the group keeps it while the page shows the group.
    let kept = RefCell::new(Some(Rc::clone(&renderers)));
    renderers.group.connect_destroy(move |_| {
        kept.take();
    });
    renderers.group.clone()
}

/// Add renderer, from the output pickers: the same dialog, outside Preferences.
pub(crate) fn add_renderer(shell: &Rc<Shell>) {
    let renderers = Rc::new(Renderers {
        shell: Rc::clone(shell),
        group: adw::PreferencesGroup::new(),
        add: adw::ButtonRow::new(),
        rows: RefCell::new(Vec::new()),
    });
    renderers.edit(None);
}

impl Renderers {
    fn refresh(self: &Rc<Self>) {
        for row in self.rows.borrow_mut().drain(..) {
            self.group.remove(&row);
        }
        self.group.remove(&self.add);
        let entries = self.shell.settings.current.borrow().cast_renderers.clone();
        let known = self.shell.products.playback.added_renderers();
        for entry in entries {
            let row = self.row(&entry, known.iter().find(|known| known.entry == entry));
            self.group.add(&row);
            self.rows.borrow_mut().push(row);
        }
        self.group.add(&self.add);
    }

    fn row(
        self: &Rc<Self>,
        entry: &str,
        status: Option<&playback::AddedRenderer>,
    ) -> adw::ActionRow {
        let texts = added_renderer_texts();
        let name = status
            .and_then(|status| status.output.as_ref())
            .map_or(entry.to_string(), |output| output.name.clone());
        let subtitle = match status {
            Some(playback::AddedRenderer {
                output: Some(output),
                ..
            }) => format!(
                "{entry} · {}",
                rufin_core::settings::presentation::playback_output_kind(
                    &playback::PlaybackOutput::Remote(output.clone())
                )
                .unwrap_or_default()
            ),
            Some(playback::AddedRenderer { error: Some(_), .. }) => texts.unreachable.clone(),
            _ => texts.checking.clone(),
        };
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&name))
            .subtitle(glib::markup_escape_text(&subtitle))
            .build();
        let button = |icon: &str, tooltip: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build()
        };
        let edit = button("rufin-document-edit-symbolic", &texts.edit_title);
        let remove = button("rufin-user-trash-symbolic", &localization::tr("Remove"));
        row.add_suffix(&edit);
        row.add_suffix(&remove);
        let (weak, edited) = (Rc::downgrade(self), entry.to_string());
        edit.connect_clicked(move |_| {
            if let Some(renderers) = weak.upgrade() {
                renderers.edit(Some(edited.clone()));
            }
        });
        let (weak, removed) = (Rc::downgrade(self), entry.to_string());
        remove.connect_clicked(move |_| {
            if let Some(renderers) = weak.upgrade() {
                let mut entries = renderers
                    .shell
                    .settings
                    .current
                    .borrow()
                    .cast_renderers
                    .clone();
                entries.retain(|entry| *entry != removed);
                renderers.save(entries);
                renderers.refresh();
            }
        });
        row
    }

    fn save(&self, entries: Vec<String>) {
        if let Err(error) = self
            .shell
            .products
            .settings
            .set_cast_renderers(entries.clone())
        {
            tracing::warn!(%error, "the renderers by address were not saved");
            return;
        }
        self.shell.settings.current.borrow_mut().cast_renderers = entries;
    }

    /// Add renderer, or Edit renderer for `editing`: the address, asked before the dialog
    /// closes, with what the renderer answered under it.
    fn edit(self: &Rc<Self>, editing: Option<String>) {
        let texts = added_renderer_texts();
        let address = adw::EntryRow::builder().title(&texts.address).build();
        let focus_address = address.clone();
        address.set_text(editing.as_deref().unwrap_or_default());
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&address);
        let prompt = gtk::Label::builder()
            .label(&texts.prompt)
            .wrap(true)
            .xalign(0.0)
            .build();
        let note = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .css_classes(["caption"])
            .visible(false)
            .build();
        let cancel = gtk::Button::with_label(&localization::tr("Cancel"));
        let confirm = gtk::Button::builder()
            .label(if editing.is_some() {
                &texts.save
            } else {
                &texts.add
            })
            .css_classes(["suggested-action"])
            .sensitive(editing.is_some())
            .build();
        let buttons = gtk::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .margin_top(6)
            .build();
        buttons.append(&cancel);
        buttons.append(&confirm);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(24)
            .margin_end(24)
            .margin_bottom(24)
            .build();
        for child in [
            prompt.upcast_ref::<gtk::Widget>(),
            list.upcast_ref(),
            note.upcast_ref(),
            buttons.upcast_ref(),
        ] {
            content.append(child);
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(
            &adw::HeaderBar::builder()
                .show_end_title_buttons(false)
                .title_widget(&adw::WindowTitle::new(
                    if editing.is_some() {
                        &texts.edit_title
                    } else {
                        &texts.add_title
                    },
                    "",
                ))
                .build(),
        );
        view.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .child(&view)
            .content_width(420)
            .build();
        let shown_note = |note: &gtk::Label, text: &str, error: bool| {
            note.set_label(text);
            note.set_visible(!text.is_empty());
            if error {
                note.add_css_class("error");
            } else {
                note.remove_css_class("error");
            }
        };
        // A .local name reaches only the renderer's own network: the dialog says so as it is typed.
        let (local_note, local_confirm, warning) = (
            note.clone(),
            confirm.clone(),
            texts.local_name_warning.clone(),
        );
        address.connect_changed(move |address| {
            let text = address.text();
            local_confirm.set_sensitive(!text.trim().is_empty());
            shown_note(
                &local_note,
                if is_local_name(text.trim()) {
                    &warning
                } else {
                    ""
                },
                false,
            );
        });
        let closing = dialog.clone();
        cancel.connect_clicked(move |_| {
            closing.close();
        });
        // The dialog keeps what it edits: opened from an output picker, nothing else does.
        let (renderers, asking) = (Rc::clone(self), dialog.clone());
        address.connect_entry_activated({
            let confirm = confirm.clone();
            move |_| {
                if confirm.is_sensitive() {
                    confirm.emit_clicked();
                }
            }
        });
        confirm.connect_clicked(move |confirm| {
            let renderers = Rc::clone(&renderers);
            let entry = address.text().trim().to_string();
            confirm.set_sensitive(false);
            shown_note(&note, &looking_for_renderer(&entry), false);
            let mut entries = renderers
                .shell
                .settings
                .current
                .borrow()
                .cast_renderers
                .clone();
            match &editing {
                Some(previous) => {
                    if let Some(slot) = entries.iter_mut().find(|known| *known == previous) {
                        *slot = entry.clone();
                    }
                }
                None if !entries.contains(&entry) => entries.push(entry.clone()),
                None => {}
            }
            renderers.save(entries);
            renderers.refresh();
            let (weak, dialog, note, confirm): (Weak<Self>, _, _, _) = (
                Rc::downgrade(&renderers),
                asking.clone(),
                note.clone(),
                confirm.clone(),
            );
            let playback = renderers.shell.products.playback.clone();
            glib::spawn_future_local(async move {
                let checked = playback.check_renderer(entry).await;
                if let Some(renderers) = weak.upgrade() {
                    renderers.refresh();
                }
                match checked.error {
                    // Kept as typed: the dialog says why, and the address can be changed.
                    Some(error) => {
                        shown_note(&note, &error, true);
                        confirm.set_sensitive(true);
                    }
                    None => {
                        dialog.close();
                    }
                }
            });
        });
        dialog.present(Some(&self.shell.chrome.window));
        // The address is what the dialog asks for: typing goes there.
        focus_address.grab_focus();
    }
}
