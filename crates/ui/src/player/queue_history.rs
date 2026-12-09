//! The queue's history, in the queue's place in its panel: the queues this device kept, what
//! the profile's other devices last played, and the queues servers keep.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use rufin_core::queue_history::{self, HistoryId, HistoryRow, QueueHistory, ServerRow};

use crate::shell::shell::Shell;
use crate::widgets::artwork::ArtworkTile;
use crate::widgets::layout::AllocationOwner;

/// How long a page change takes. It is shorter than Android's and slows evenly, so the page
/// does not creep its last pixels after it looks arrived.
const PAGE_CHANGE_MILLIS: u32 = 200;
const COVER_SIZE: i32 = 40;

/// One group of the list under its caption, shown while it has rows.
struct Section {
    root: gtk::Box,
    rows: gtk::ListBox,
}

impl Section {
    fn show(&self, rows: impl Iterator<Item = adw::ActionRow>) {
        self.rows.remove_all();
        for row in rows {
            self.rows.append(&row);
        }
        self.root.set_visible(self.rows.first_child().is_some());
    }
}

pub(crate) struct QueueHistoryPage {
    button: gtk::Button,
    back: gtk::Button,
    /// The queue's page and the history's, one over the other.
    pub(super) pages: gtk::Overlay,
    queue: AllocationOwner,
    history: AllocationOwner,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Box,
    devices: Section,
    servers: Section,
    queues: Section,
    turning: RefCell<Option<adw::TimedAnimation>>,
    open: Cell<bool>,
    /// Counts the openings: what answers an earlier one is not shown.
    opened: Cell<u64>,
    /// A queue is being brought back or saved.
    busy: Cell<bool>,
    /// The servers' rows as shown, which a server's answer fills in.
    server_rows: RefCell<Vec<ServerRow>>,
}

impl QueueHistoryPage {
    pub(super) fn new(builder: &gtk::Builder, resource: &str) -> Self {
        crate::objects!(builder, resource, {
            queue_history_button: gtk::Button,
            queue_history_back: gtk::Button,
            queue_pages: gtk::Overlay,
            queue_page: AllocationOwner,
            queue_history_page: AllocationOwner,
            queue_history_scroller: gtk::ScrolledWindow,
            queue_history_empty: gtk::Box,
            queue_history_devices_section: gtk::Box,
            queue_history_devices: gtk::ListBox,
            queue_history_servers_section: gtk::Box,
            queue_history_servers: gtk::ListBox,
            queue_history_queues_section: gtk::Box,
            queue_history_queues: gtk::ListBox,
        });
        Self {
            button: queue_history_button,
            back: queue_history_back,
            pages: queue_pages,
            queue: queue_page,
            history: queue_history_page,
            scroller: queue_history_scroller,
            empty: queue_history_empty,
            devices: Section {
                root: queue_history_devices_section,
                rows: queue_history_devices,
            },
            servers: Section {
                root: queue_history_servers_section,
                rows: queue_history_servers,
            },
            queues: Section {
                root: queue_history_queues_section,
                rows: queue_history_queues,
            },
            turning: RefCell::new(None),
            open: Cell::new(false),
            opened: Cell::new(0),
            busy: Cell::new(false),
            server_rows: RefCell::new(Vec::new()),
        }
    }

    /// Changes the page: the new one slides in a quarter of the width while it fades in and
    /// the old one fades out; back to the queue runs the other way. With animations off the
    /// page changes at once.
    fn turn(&self, history: bool) {
        if self.open.replace(history) == history {
            return;
        }
        if let Some(turning) = self.turning.take() {
            turning.skip();
        }
        let (incoming, outgoing) = if history {
            (&self.history, &self.queue)
        } else {
            (&self.queue, &self.history)
        };
        let focused = outgoing.focus_child().is_some();
        let direction = if history { 1.0 } else { -1.0 };
        let place = {
            let (pages, incoming, outgoing) = (
                self.pages.downgrade(),
                incoming.downgrade(),
                outgoing.downgrade(),
            );
            move |time: f64| {
                let (Some(pages), Some(incoming), Some(outgoing)) =
                    (pages.upgrade(), incoming.upgrade(), outgoing.upgrade())
                else {
                    return;
                };
                let reach = f64::from(pages.width()) / 4.0 * direction;
                let moved = 1.0 - (1.0 - time) * (1.0 - time);
                incoming.set_offset_x((reach * (1.0 - moved)) as f32);
                incoming.set_opacity((time / 0.75).min(1.0));
                outgoing.set_offset_x((-reach * moved) as f32);
                outgoing.set_opacity((1.0 - time / 0.25).max(0.0));
            }
        };
        place(0.0);
        incoming.set_visible(true);
        incoming.set_can_target(true);
        outgoing.set_can_target(false);
        let turning = adw::TimedAnimation::new(
            &self.pages,
            0.0,
            1.0,
            PAGE_CHANGE_MILLIS,
            adw::CallbackAnimationTarget::new(place),
        );
        turning.set_easing(adw::Easing::Linear);
        let left = outgoing.downgrade();
        turning.connect_done(move |_| {
            if let Some(left) = left.upgrade() {
                left.set_visible(false);
            }
        });
        self.turning.replace(Some(turning.clone()));
        turning.play();
        if focused {
            let next = if history { &self.back } else { &self.button };
            next.grab_focus();
        }
    }

    /// Shows the list, or that there is nothing in it.
    fn show(&self, shell: &Rc<Shell>, history: QueueHistory) {
        let rows = |rows: &[HistoryRow]| {
            (rows.iter().map(|row| queue_row(shell, row))).collect::<Vec<_>>()
        };
        self.devices.show(rows(&history.devices).into_iter());
        self.queues.show(rows(&history.queues).into_iter());
        self.show_servers(shell, history.servers);
        let any = [&self.devices, &self.servers, &self.queues]
            .iter()
            .any(|section| section.root.get_visible());
        self.scroller.set_visible(any);
        self.empty.set_visible(!any);
    }

    fn show_servers(&self, shell: &Rc<Shell>, rows: Vec<ServerRow>) {
        (self.servers).show(rows.iter().map(|row| server_row(shell, row)));
        self.server_rows.replace(rows);
    }
}

fn page(shell: &Shell) -> &QueueHistoryPage {
    &shell.player_ui.right_panel.history
}

/// What `work` answers on the runtime; one that ended without an answer says why.
fn on_runtime<T, Work>(
    shell: &Shell,
    work: Work,
) -> impl Future<Output = Result<T, String>> + use<T, Work>
where
    T: Send + 'static,
    Work: Future<Output = Result<T, String>> + Send + 'static,
{
    let task = shell.products.runtime.spawn(work);
    async move { task.await.unwrap_or_else(|error| Err(error.to_string())) }
}

/// Opens the history, read anew each time: the list at once, then what each server keeps.
fn open(shell: &Rc<Shell>) {
    let history = page(shell);
    let opened = history.opened.get() + 1;
    history.opened.set(opened);
    history.scroller.set_visible(false);
    history.empty.set_visible(false);
    history.scroller.vadjustment().set_value(0.0);
    history.turn(true);
    let products = shell.products.clone();
    let listed = on_runtime(shell, async move { queue_history::list(&products).await });
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let listed = listed.await;
        let Some(shell) = weak.upgrade() else {
            return;
        };
        let history = page(&shell);
        if history.opened.get() != opened {
            return;
        }
        match listed {
            Ok(listed) => {
                history.show(&shell, listed);
                ask_servers(&shell);
            }
            Err(error) => {
                shell.control_feedback.show_feedback_toast(error);
                history.turn(false);
            }
        }
    });
}

/// Asks the servers what they keep, and shows their rows again with the answers.
fn ask_servers(shell: &Rc<Shell>) {
    let history = page(shell);
    let rows = history.server_rows.borrow().clone();
    if rows.is_empty() {
        return;
    }
    let opened = history.opened.get();
    let products = shell.products.clone();
    let asked = on_runtime(shell, async move {
        Ok(queue_history::server_rows(&products, rows).await)
    });
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let (Ok(rows), Some(shell)) = (asked.await, weak.upgrade()) else {
            return;
        };
        let history = page(&shell);
        if history.opened.get() == opened {
            history.show_servers(&shell, rows);
        }
    });
}

/// Brings a queue back and returns to the queue, which then shows it.
fn restore(shell: &Rc<Shell>, id: HistoryId) {
    if page(shell).busy.replace(true) {
        return;
    }
    let products = shell.products.clone();
    let restored = on_runtime(
        shell,
        async move { queue_history::restore(&products, id).await },
    );
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let restored = restored.await;
        let Some(shell) = weak.upgrade() else {
            return;
        };
        let history = page(&shell);
        history.busy.set(false);
        match restored {
            Ok(()) => history.turn(false),
            Err(error) => shell.control_feedback.show_feedback_toast(error),
        }
    });
}

/// Saves this player's queue to a server, whose row then says so.
fn save(shell: &Rc<Shell>, source: String) {
    if page(shell).busy.replace(true) {
        return;
    }
    let products = shell.products.clone();
    let saved = on_runtime(shell, async move {
        queue_history::save_to_server(&products, source).await
    });
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let saved = saved.await;
        let Some(shell) = weak.upgrade() else {
            return;
        };
        page(&shell).busy.set(false);
        match saved {
            Ok(()) => ask_servers(&shell),
            Err(error) => shell.control_feedback.show_feedback_toast(error),
        }
    });
}

/// A past queue, here or on another device: activating it brings it back.
fn queue_row(shell: &Rc<Shell>, queue: &HistoryRow) -> adw::ActionRow {
    let resource = "player/queue_history_row.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        row: adw::ActionRow,
        cover: gtk::Box,
        when: gtk::Label,
    });
    row.set_title(&queue.title);
    row.set_subtitle(&queue.subtitle);
    when.set_text(&queue.when);
    let tile = ArtworkTile::new(COVER_SIZE);
    tile.area.add_css_class("queue-history-pile");
    let binding = (queue.track.as_ref()).and_then(|track| track.artwork_binding.as_deref());
    shell.artwork.bind_artwork_tile(
        &tile,
        crate::widgets::library_fields::opaque_artwork(binding),
        COVER_SIZE,
    );
    cover.append(&tile.widget());
    let weak = Rc::downgrade(shell);
    let id = queue.id.clone();
    row.connect_activated(move |_| {
        if let Some(shell) = weak.upgrade() {
            restore(&shell, id.clone());
        }
    });
    row
}

/// A server that keeps a queue: what it keeps, and the buttons that restore and save it.
fn server_row(shell: &Rc<Shell>, server: &ServerRow) -> adw::ActionRow {
    let resource = "player/queue_history_server.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        row: adw::ActionRow,
        icon: gtk::Image,
        restore: gtk::Button,
        save: gtk::Button,
    });
    row.set_title(&server.name);
    row.set_subtitle(&server.subtitle);
    icon.set_icon_name(Some(&server.icon));
    restore.set_sensitive(server.restore);
    save.set_sensitive(server.save);
    if !server.save && !server.refusal.is_empty() {
        save.set_tooltip_text(Some(&server.refusal));
    }
    let weak = Rc::downgrade(shell);
    let source = server.source.clone();
    restore.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            self::restore(
                &shell,
                HistoryId::Server {
                    source: source.clone(),
                },
            );
        }
    });
    let weak = Rc::downgrade(shell);
    let source = server.source.clone();
    save.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            self::save(&shell, source.clone());
        }
    });
    row
}

/// Binds the queue's history button and the history's Back.
pub(crate) fn connect(shell: &Rc<Shell>) {
    let history = page(shell);
    let weak = Rc::downgrade(shell);
    history.button.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            open(&shell);
        }
    });
    let weak = Rc::downgrade(shell);
    history.back.connect_clicked(move |_| {
        if let Some(shell) = weak.upgrade() {
            page(&shell).turn(false);
        }
    });
}
