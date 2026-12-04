//! A track's video entry: the list that pairs a track with a video or a video with a track,
//! and Remove video.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use localization::{msgid, tr};
use rufin_core::menu::VideoEntry;
use rufin_core::settings::presentation::format_duration;

use crate::shell::shell::Shell;

/// What choosing a track's video entry does.
pub(crate) fn activate(shell: &Rc<Shell>, target: &gtk::Widget, entry: VideoEntry, uri: String) {
    match entry {
        VideoEntry::Remove => pair(shell, uri, None),
        VideoEntry::PairVideo | VideoEntry::PairTrack => present(shell, target, entry, uri),
    }
}

fn pair(shell: &Rc<Shell>, track: String, video: Option<String>) {
    let source = shell.products.source.clone();
    let task = (shell.products.runtime).spawn(async move { source.pair_video(track, video).await });
    glib::spawn_future_local(async move {
        if let Ok(Err(error)) = task.await {
            tracing::warn!(%error, "Could not change a track's video");
        }
    });
}

/// The picker: a search field over what `uri` can pair with, the likeliest first. A row
/// pairs it and closes the list.
fn present(shell: &Rc<Shell>, target: &gtk::Widget, entry: VideoEntry, uri: String) {
    let resource = "routes/video_pair_picker.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        dialog: adw::Dialog,
        header: adw::HeaderBar,
        title: adw::WindowTitle,
        search: gtk::SearchEntry,
        content: gtk::Stack,
        list: gtk::ListBox,
        empty: adw::StatusPage,
    });
    let videos = entry == VideoEntry::PairVideo;
    let heading = tr(entry.title());
    dialog.set_title(&heading);
    title.set_title(&heading);
    empty.set_title(&tr(if videos {
        msgid("No videos")
    } else {
        msgid("No tracks")
    }));
    crate::widgets::controls::configure_dialog_header(&header);
    crate::widgets::controls::configure_search_entry(&search);

    // The latest search's rows are the ones shown.
    let asked = Rc::new(Cell::new(0_u64));
    let load = {
        let (shell, dialog, list, content, uri) = (
            Rc::downgrade(shell),
            dialog.downgrade(),
            list.downgrade(),
            content.downgrade(),
            uri.clone(),
        );
        move |query: String| {
            let Some(shell) = shell.upgrade() else {
                return;
            };
            let turn = asked.get() + 1;
            asked.set(turn);
            let source = shell.products.source.clone();
            let track = uri.clone();
            let task = (shell.products.runtime)
                .spawn(async move { source.pair_candidates(track, query).await });
            let (asked, shell, dialog, list, content, uri) = (
                Rc::clone(&asked),
                Rc::downgrade(&shell),
                dialog.clone(),
                list.clone(),
                content.clone(),
                uri.clone(),
            );
            glib::spawn_future_local(async move {
                let rows = task.await.ok().and_then(Result::ok).unwrap_or_default();
                let (Some(list), Some(content)) = (list.upgrade(), content.upgrade()) else {
                    return;
                };
                if asked.get() != turn {
                    return;
                }
                list.remove_all();
                content.set_visible_child_name(if rows.is_empty() { "empty" } else { "list" });
                for row in rows {
                    let line = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&row.title))
                        .subtitle(glib::markup_escape_text(
                            &[
                                row.artist.as_str(),
                                row.album.as_str(),
                                row.source_name.as_str(),
                            ]
                            .into_iter()
                            .filter(|text| !text.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · "),
                        ))
                        .activatable(true)
                        .build();
                    let length = gtk::Label::new(Some(&format_duration(
                        (row.duration_millis.max(0) / 1_000) as u32,
                    )));
                    length.add_css_class("dim-label");
                    length.add_css_class("numeric");
                    line.add_suffix(&length);
                    let (shell, dialog) = (shell.clone(), dialog.clone());
                    // The pair is the track's: a video that picks a track becomes its video.
                    let (track, video) = if videos {
                        (uri.clone(), row.media_uri.clone())
                    } else {
                        (row.media_uri.clone(), uri.clone())
                    };
                    line.connect_activated(move |_| {
                        if let Some(shell) = shell.upgrade() {
                            pair(&shell, track.clone(), Some(video.clone()));
                        }
                        if let Some(dialog) = dialog.upgrade() {
                            dialog.close();
                        }
                    });
                    list.append(&line);
                }
            });
        }
    };
    load(String::new());
    search.connect_search_changed(move |entry| load(entry.text().trim().to_owned()));
    crate::widgets::popup::present_light_dismiss_dialog(&dialog, target);
    search.grab_focus();
}
