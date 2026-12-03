//! Save filter: keeps a list as it is filtered among the sidebar's pins, under a name and
//! with a picture, which the artwork editor's buttons over the cover pick.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use library::SidebarPin;
use localization::tr;
use rufin_core::saved::SavedList;

use crate::shell::shell::Shell;

impl Shell {
    /// Opens Save filter for `list`: the saved filter `id` with its `name` and picture again,
    /// or a new one.
    pub(crate) fn present_saved_filter(
        self: &Rc<Self>,
        id: Option<String>,
        name: &str,
        list: SavedList,
    ) {
        let resource = "preferences/dialogs/saved_filter.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            dialog: adw::Dialog, title: adw::WindowTitle, cancel: gtk::Button,
            submit: gtk::Button, content: gtk::Box, artwork_host: gtk::Box,
            name_entry: gtk::Entry, opens: gtk::Label, chips: adw::WrapBox,
        });
        title.set_title(&tr(if id.is_some() {
            "Edit saved filter"
        } else {
            "Save filter"
        }));
        name_entry.set_text(name);
        opens.set_label(&tr(list.title()));
        for chip in list.filters.chips() {
            let label = gtk::Label::new(Some(&chip.label));
            label.add_css_class("saved-filter-chip");
            chips.append(&label);
        }
        let artwork = crate::editors::playlist_artwork::ArtworkEditor::new(
            &self.products.source,
            &self.artwork,
            rufin_core::playlists::PlaylistArtworkEditing {
                binding: None,
                automatic_binding: None,
                writable: true,
            },
            &content,
            &submit,
            Some(Box::new({
                let list = list.clone();
                move |owner| rufin_core::playlists::regenerate_saved_artwork(owner, list.clone())
            })),
        );
        artwork.frame.set_size_request(200, 200);
        artwork_host.append(&artwork.frame);
        artwork_host.append(&artwork.status);
        // The picture it has shows again; a new one starts with one made from its list.
        let kept = id
            .as_deref()
            .and_then(|id| self.products.source.saved_picture(id));
        match kept {
            Some(bytes) => artwork.show_image(Arc::new(sources::ImageBytes {
                bytes,
                content_type: None,
            })),
            None if id.is_none() => artwork.regenerate(),
            None => {}
        }

        let close = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = close.upgrade() {
                dialog.close();
            }
        });
        dialog.set_default_widget(Some(&submit));
        let (shell, close, editor, entry) = (
            Rc::downgrade(self),
            dialog.downgrade(),
            Rc::downgrade(&artwork),
            name_entry.downgrade(),
        );
        submit.connect_clicked(move |_| {
            let (Some(shell), Some(editor), Some(entry)) =
                (shell.upgrade(), editor.upgrade(), entry.upgrade())
            else {
                return;
            };
            let name = entry.text().trim().to_owned();
            if name.is_empty() {
                entry.grab_focus();
                return;
            }
            let pin = list.pin(id.clone(), name);
            if let (Some(change), SidebarPin::View { id, .. }) = (editor.change(), &pin)
                && let Err(error) = shell.products.source.set_saved_picture(id, &change)
            {
                editor.message(&error, true);
                return;
            }
            shell.save_sidebar_view(pin);
            if let Some(dialog) = close.upgrade() {
                dialog.close();
            }
        });
        // The dialog keeps the artwork editor while it is open.
        let lifetime = RefCell::new(Some(artwork));
        dialog.connect_closed(move |_| {
            lifetime.borrow_mut().take();
        });
        crate::widgets::popup::present_light_dismiss_dialog(&dialog, &self.chrome.window);
        name_entry.grab_focus();
    }
}
