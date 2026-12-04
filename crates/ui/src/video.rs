//! The picture of what plays, as the host hands it over to draw.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

type Watcher = Rc<dyn Fn()>;

thread_local! {
    static SHOWN: RefCell<Option<gdk::Paintable>> = const { RefCell::new(None) };
    /// The pictures whose size is followed, each once.
    static SIZED: RefCell<Vec<glib::WeakRef<gdk::Paintable>>> = const { RefCell::new(Vec::new()) };
    static WATCHERS: RefCell<Vec<Watcher>> = const { RefCell::new(Vec::new()) };
    /// The Show video setting: rows mark their videos while it is on.
    static OFFERED: Cell<bool> = const { Cell::new(true) };
    /// Finds the small picture of the playing video at a place, in milliseconds.
    static SEEK_FRAMES: RefCell<Option<Rc<dyn Fn(u64) -> Option<PathBuf>>>> = const { RefCell::new(None) };
}

fn changed() {
    let watchers = WATCHERS.with(|watchers| watchers.borrow().clone());
    for watcher in watchers {
        watcher();
    }
}

/// Another picture plays, or none does. Called on the main thread.
pub fn show_picture(picture: Option<gdk::Paintable>) {
    if let Some(picture) = &picture {
        let known = SIZED.with(|sized| {
            let mut sized = sized.borrow_mut();
            sized.retain(|known| known.upgrade().is_some());
            let known = sized
                .iter()
                .any(|known| known.upgrade().as_ref() == Some(picture));
            if !known {
                sized.push(picture.downgrade());
            }
            known
        });
        if !known {
            // The first frame, and a video of another shape, give it its size.
            picture.connect_invalidate_size(|_| changed());
        }
    }
    SHOWN.with(|shown| shown.replace(picture));
    changed();
}

/// The picture of what plays, once it has a size.
pub(crate) fn picture() -> Option<gdk::Paintable> {
    SHOWN
        .with(|shown| shown.borrow().clone())
        .filter(|picture| picture.intrinsic_aspect_ratio() > 0.0)
}

/// Calls `changed` whenever another picture plays, none does, or the picture's size changes.
pub(crate) fn watch_picture(changed: impl Fn() + 'static) {
    WATCHERS.with(|watchers| watchers.borrow_mut().push(Rc::new(changed)));
}

/// Whether videos show as videos, as the Show video setting says.
pub(crate) fn set_offered(offered: bool) {
    OFFERED.with(|shown| shown.set(offered));
}

/// Shows the video mark in `row`, a track row's line that leads to its artist, after
/// `badge`, the row's downloaded badge, or first without one; or takes the mark away.
pub(crate) fn bind_mark(row: &gtk::Box, badge: Option<&gtk::Image>, video: bool) {
    let mark = match badge {
        Some(badge) => badge.next_sibling(),
        None => row.first_child(),
    }
    .filter(|mark| mark.has_css_class("video-badge"));
    let shown = video && OFFERED.with(Cell::get);
    match mark {
        Some(mark) => mark.set_visible(shown),
        None if shown => {
            let mark = gtk::Image::from_icon_name("rufin-video-x-generic-symbolic");
            mark.add_css_class("video-badge");
            mark.set_pixel_size(14);
            mark.set_tooltip_text(Some(&localization::tr("Video")));
            row.insert_child_after(&mark, badge);
        }
        None => {}
    }
}

/// How a seek bar finds the picture of the playing video at a place.
pub(crate) fn set_seek_frames(lookup: impl Fn(u64) -> Option<PathBuf> + 'static) {
    SEEK_FRAMES.with(|frames| frames.replace(Some(Rc::new(lookup))));
}

/// Shows the playing video's picture at `millis` in `picture`, a seek bar's bubble; it hides
/// while what plays has none.
pub(crate) fn show_seek_frame(picture: &gtk::Picture, millis: u64) {
    let lookup = SEEK_FRAMES.with(|frames| frames.borrow().clone());
    let frame = lookup.and_then(|lookup| lookup(millis));
    if picture.file().and_then(|file| file.path()) != frame {
        picture.set_filename(frame.as_deref());
    }
    picture.set_visible(frame.is_some());
}
