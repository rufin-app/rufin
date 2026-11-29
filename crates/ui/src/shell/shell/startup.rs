use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use rufin_core::runtime::source::source_operation_text;

use super::Shell;

/// How long the window waits for what the launch restores before it shows without it.
const RESTORE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// What a launch restores before its window shows: the last session's track and queue, and
/// the saved pins.
#[derive(Clone, Copy)]
pub(crate) enum Restored {
    Session = 1,
    Pins = 2,
}

pub(super) struct StartupState {
    pub(super) route_revealed: Cell<bool>,
    pub(super) initial_launch: Cell<bool>,
    /// The window waits to show whole; the flag is whether it shows even when it starts
    /// minimized.
    pub(super) window_waits: Cell<Option<bool>>,
    pub(super) restored: Cell<u8>,
}

impl Shell {
    /// Shows the window once it has what the launch restores, so it comes up with its player
    /// bar, queue and pins in place, or after `RESTORE_WAIT` with what it has.
    pub(crate) fn present_restored(self: &Rc<Self>, force_visible: bool) {
        self.startup.window_waits.set(Some(force_visible));
        let weak = Rc::downgrade(self);
        gtk::glib::timeout_add_local_once(RESTORE_WAIT, move || {
            if let Some(shell) = weak.upgrade() {
                shell.present_waiting_window();
            }
        });
        self.launch_restored(None);
    }

    /// Notes that the launch restored `part`.
    pub(crate) fn launch_restored(self: &Rc<Self>, part: Option<Restored>) {
        let restored = self.startup.restored.get() | part.map_or(0, |part| part as u8);
        self.startup.restored.set(restored);
        if restored == Restored::Session as u8 | Restored::Pins as u8 {
            self.present_waiting_window();
        }
    }

    fn present_waiting_window(self: &Rc<Self>) {
        if let Some(force_visible) = self.startup.window_waits.take() {
            crate::shell::player::present_initial_window(self, force_visible);
        }
    }

    pub(crate) fn render_startup_loading_view(&self) {
        self.chrome
            .root_stack
            .set_visible_child(&self.chrome.app_root_overlay);
        // What needs no data is there from the first frame, under a cover that only keeps the pointer off
        // it; the page's own place says what the wait is for.
        self.chrome.startup_loading_host.set_visible(true);
        self.route_viewport
            .show_loading_now(self.navigation.routes.borrow().current());
        let operation = self.source.operation.borrow();
        let status = library_loading_status(&operation, self.startup.initial_launch.get());
        let label = &self.chrome.startup_loading_status;
        label.set_visible(status.is_some());
        label.set_text(status.as_deref().unwrap_or_default());
    }

    pub(super) fn finish_startup_route(self: &Rc<Self>) {
        if self.startup.route_revealed.replace(true) {
            return;
        }
        self.startup.initial_launch.set(false);
        self.chrome.startup_loading_host.set_visible(false);
        self.chrome.startup_loading_status.set_visible(false);
        self.update_layout();
    }

    pub(crate) fn prepare_startup_route_content(self: &Rc<Self>) {
        if self.has_active_mounted_route()
            || self.route_viewport.order_cancellation.borrow().is_some()
            || self.startup.route_revealed.get()
        {
            return;
        }
        self.render_current_route();
        self.player_ui.render_lyrics_panel();
        self.player_ui.update_bottom_player();
    }

    /// The selected library's first route, once its selection is installed and no source
    /// operation blocks it. The selection comes with the change feed and the operation with
    /// its watch, in either order, so each of them asks.
    pub(super) fn prepare_selected_startup_route(self: &Rc<Self>) {
        if self.selected_library().is_some() && !self.source.operation.borrow().blocks_library() {
            self.prepare_startup_route_content();
        }
    }
}

/// What the page's shapes are waiting for: a source's operation. A launch says nothing, its
/// shapes are the wait.
fn library_loading_status(
    operation: &rufin_core::runtime::source::SourceOperation,
    initial_launch: bool,
) -> Option<String> {
    if initial_launch {
        return None;
    }
    source_operation_text(operation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rufin_core::runtime::source::SourceOperation;
    use sources::{SourceProgress, SourceProgressStage};

    #[test]
    fn launch_says_nothing_while_an_explicit_change_is_switching() {
        let saved = sources::SourceId::new("saved");
        let operation = SourceOperation::Switching {
            target: saved.clone(),
            progress: SourceProgress {
                stage: SourceProgressStage::Connecting,
                completed: 0,
                total: None,
            },
        };
        assert_eq!(library_loading_status(&operation, true), None);
        assert_eq!(
            library_loading_status(&operation, false).as_deref(),
            Some("Switching library...")
        );
    }
}
