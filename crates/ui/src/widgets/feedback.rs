use crate::widgets::settings::SettingsState;
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(3);
/// A notice with something to do, or an operation's card, stays longer.
const ACTION_TIMEOUT: Duration = Duration::from_secs(5);

/// One toast: a message, an operation's card with its tracks' artwork, or work in progress.
pub struct Notice {
    title: String,
    subtitle: Option<String>,
    artwork: Option<gtk::Widget>,
    action: Option<(String, Box<dyn FnOnce()>)>,
    open: Option<Box<dyn Fn()>>,
    progress: Option<f64>,
}

impl Notice {
    pub fn message(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            artwork: None,
            action: None,
            open: None,
            progress: None,
        }
    }

    /// Work in progress, with how much of it is done when that is known.
    pub fn working(title: impl Into<String>, progress: Option<f64>) -> Self {
        Self {
            progress,
            ..Self::message(title)
        }
    }

    pub fn operation(
        feedback: &rufin_core::feedback::OperationFeedback,
        artwork: gtk::Widget,
    ) -> Self {
        Self {
            subtitle: Some(feedback.subtitle.clone()),
            artwork: Some(artwork),
            ..Self::message(feedback.title.clone())
        }
    }

    pub fn action(mut self, label: impl Into<String>, run: impl FnOnce() + 'static) -> Self {
        self.action = Some((label.into(), Box::new(run)));
        self
    }

    /// What clicking the toast opens, besides dismissing it.
    pub fn on_open(mut self, open: impl Fn() + 'static) -> Self {
        self.open = Some(Box::new(open));
        self
    }
}

/// The window's one toast. A message or card replaces the one shown and goes after its timeout;
/// work in progress and standing offers stay, each under its key, and show again once no message
/// covers them. It shows in a popover, its own surface, so it stays above dialogs presented over
/// the window; it sits where the overlay's notice box would.
pub struct ControlFeedbackState {
    generation: Cell<u64>,
    transient: RefCell<Option<Notice>>,
    sticky: RefCell<Vec<(String, Notice)>>,
    /// Keys whose toast was clicked away: it stays away until its owner clears it.
    dismissed: RefCell<std::collections::HashSet<String>>,
    popover: glib::WeakRef<gtk::Popover>,
    card: glib::WeakRef<gtk::Box>,
    artwork: glib::WeakRef<gtk::Box>,
    title: glib::WeakRef<gtk::Label>,
    subtitle: glib::WeakRef<gtk::Label>,
    button: glib::WeakRef<gtk::Button>,
    progress: glib::WeakRef<gtk::ProgressBar>,
    /// The notice box's distance from the overlay's bottom edge.
    bottom: i32,
    settings: Rc<SettingsState>,
}

pub struct NoticeWidgets<'a> {
    pub card: &'a gtk::Box,
    pub artwork: &'a gtk::Box,
    pub title: &'a gtk::Label,
    pub subtitle: &'a gtk::Label,
    pub button: &'a gtk::Button,
    pub progress: &'a gtk::ProgressBar,
}

impl ControlFeedbackState {
    pub fn new(widgets: NoticeWidgets<'_>, settings: Rc<SettingsState>) -> Rc<Self> {
        let card = widgets.card;
        let overlay = card
            .parent()
            .and_downcast::<gtk::Overlay>()
            .expect("the notice box is an overlay child");
        let bottom = card.margin_bottom();
        overlay.remove_overlay(card);
        card.set_margin_bottom(0);
        card.set_visible(true);
        let popover = gtk::Popover::builder()
            .child(card)
            .autohide(false)
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .can_focus(false)
            .css_classes(["control-feedback-toast"])
            .build();
        popover.set_parent(&overlay);
        let owned = popover.clone();
        overlay.connect_destroy(move |_| owned.unparent());
        let state = Rc::new(Self {
            generation: Cell::new(0),
            transient: RefCell::new(None),
            sticky: RefCell::new(Vec::new()),
            dismissed: RefCell::default(),
            popover: popover.downgrade(),
            card: card.downgrade(),
            artwork: widgets.artwork.downgrade(),
            title: widgets.title.downgrade(),
            subtitle: widgets.subtitle.downgrade(),
            button: widgets.button.downgrade(),
            progress: widgets.progress.downgrade(),
            bottom,
            settings,
        });
        let weak = Rc::downgrade(&state);
        widgets.button.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade()
                && let Some(notice) = state.take_shown()
                && let Some((_, run)) = notice.action
            {
                run();
            }
        });
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&state);
        click.connect_released(move |_, _, _, _| {
            if let Some(state) = weak.upgrade()
                && let Some(notice) = state.take_shown()
                && let Some(open) = notice.open
            {
                open();
            }
        });
        card.add_controller(click);
        state
    }

    /// Shows `notice` in place of the message shown, until its timeout.
    pub fn show(self: &Rc<Self>, notice: Notice) {
        let timeout = if notice.action.is_some() || notice.artwork.is_some() {
            ACTION_TIMEOUT
        } else {
            MESSAGE_TIMEOUT
        };
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.transient.replace(Some(notice));
        self.render();
        let state = Rc::downgrade(self);
        glib::timeout_add_local_once(timeout, move || {
            if let Some(state) = state.upgrade()
                && state.generation.get() == generation
            {
                state.transient.replace(None);
                state.render();
            }
        });
    }

    /// Shows `notice` under `key` until it is cleared or replaced, unless it was clicked away; a
    /// message covers it meanwhile.
    pub fn set_sticky(&self, key: &str, notice: Notice) {
        if self.dismissed.borrow().contains(key) {
            return;
        }
        {
            let mut sticky = self.sticky.borrow_mut();
            sticky.retain(|(shown, _)| shown != key);
            sticky.push((key.to_owned(), notice));
        }
        self.render();
    }

    pub fn clear_sticky(&self, key: &str) {
        self.dismissed.borrow_mut().remove(key);
        self.sticky.borrow_mut().retain(|(shown, _)| shown != key);
        self.render();
    }

    /// Takes the notice shown out of the toast, which shows the next one.
    fn take_shown(&self) -> Option<Notice> {
        let notice = match self.transient.take() {
            Some(notice) => Some(notice),
            None => self.sticky.borrow_mut().pop().map(|(key, notice)| {
                self.dismissed.borrow_mut().insert(key);
                notice
            }),
        };
        self.render();
        notice
    }

    fn render(&self) {
        let (
            Some(popover),
            Some(card),
            Some(artwork),
            Some(title),
            Some(subtitle),
            Some(button),
            Some(progress),
        ) = (
            self.popover.upgrade(),
            self.card.upgrade(),
            self.artwork.upgrade(),
            self.title.upgrade(),
            self.subtitle.upgrade(),
            self.button.upgrade(),
            self.progress.upgrade(),
        )
        else {
            return;
        };
        while let Some(child) = artwork.first_child() {
            artwork.remove(&child);
        }
        let transient = self.transient.borrow();
        let sticky = self.sticky.borrow();
        let Some(notice) = transient
            .as_ref()
            .or_else(|| sticky.last().map(|(_, notice)| notice))
        else {
            popover.popdown();
            return;
        };
        if let Some(cover) = &notice.artwork {
            artwork.append(cover);
        }
        artwork.set_visible(notice.artwork.is_some());
        popover.set_css_classes(if notice.artwork.is_some() {
            &["control-feedback-toast", "operation"]
        } else {
            &["control-feedback-toast"]
        });
        title.set_text(&notice.title);
        subtitle.set_text(notice.subtitle.as_deref().unwrap_or_default());
        subtitle.set_visible(notice.subtitle.is_some());
        if let Some((label, _)) = &notice.action {
            button.set_label(label);
        }
        button.set_visible(notice.action.is_some());
        if let Some(fraction) = notice.progress {
            progress.set_fraction(fraction);
        }
        progress.set_visible(notice.progress.is_some());
        card.set_cursor_from_name(notice.open.is_some().then_some("pointer"));
        let Some(overlay) = popover.parent() else {
            return;
        };
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
            overlay.width() / 2,
            overlay.height() - self.bottom,
            1,
            1,
        )));
        popover.popup();
    }

    /// Shows work in progress under `key` until its result replaces it.
    pub fn show_working(&self, key: &str, title: String) {
        self.set_sticky(key, Notice::working(title, None));
    }

    pub fn show_control_feedback_toast(self: &Rc<Self>, title: String) {
        if !self
            .settings
            .current
            .borrow()
            .application
            .control_notifications_enabled
        {
            return;
        }
        self.show_feedback_toast(title);
    }

    /// Shows a message. Use `show_control_feedback_toast` for optional playback-control
    /// notifications.
    pub fn show_feedback_toast(self: &Rc<Self>, title: String) {
        self.show(Notice::message(title));
    }
}

/// Briefly replace an action icon with a checkmark.
pub fn icon_action(button: &gtk::Widget, icon: &gtk::Image) -> impl Fn() + use<> {
    let reset = Rc::new(RefCell::new(None::<gtk::glib::SourceId>));
    let original = icon.icon_name();
    let restore = original.clone();
    let pending = reset.clone();
    let image = icon.downgrade();
    button.connect_unrealize(move |_| {
        if let Some(source) = pending.borrow_mut().take() {
            source.remove();
        }
        if let Some(image) = image.upgrade() {
            image.set_icon_name(restore.as_deref());
        }
    });
    let icon = icon.downgrade();
    move || {
        if let Some(source) = reset.borrow_mut().take() {
            source.remove();
        }
        if let Some(icon) = icon.upgrade() {
            icon.set_icon_name(Some("rufin-object-select-symbolic"));
        }
        let icon = icon.clone();
        let pending = reset.clone();
        let original = original.clone();
        reset.replace(Some(gtk::glib::timeout_add_local_once(
            std::time::Duration::from_millis(1500),
            move || {
                pending.borrow_mut().take();
                if let Some(icon) = icon.upgrade() {
                    icon.set_icon_name(original.as_deref());
                }
            },
        )));
    }
}
