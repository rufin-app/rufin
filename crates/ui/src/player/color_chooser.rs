use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Picks a colour starting from `initial`, or from the default when it is `None`. Select hands
/// `save` the colour, or `None` while the default shows untouched.
#[allow(deprecated)]
pub(crate) fn present_color_chooser(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    initial: Option<gtk::gdk::RGBA>,
    default_color: impl Fn() -> gtk::gdk::RGBA + 'static,
    save: impl Fn(Option<gtk::gdk::RGBA>) + 'static,
) {
    let resource = "player/color_chooser.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        dialog: adw::Window,
        heading: adw::WindowTitle,
        cancel: gtk::Button,
        default: gtk::Button,
        select: gtk::Button,
        body: gtk::Box,
    });
    dialog.set_title(Some(title));
    heading.set_title(title);
    // The default colour the chooser shows, while it shows it.
    let shown_default = Rc::new(Cell::new(initial.is_none().then(&default_color)));
    let chooser = Rc::new(RefCell::new(color_chooser(
        &initial.unwrap_or_else(&default_color),
    )));
    body.append(&*chooser.borrow());
    dialog.set_transient_for(Some(parent));

    let close = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(close) = close.upgrade() {
            close.close();
        }
    });
    let default_chooser = Rc::clone(&chooser);
    let defaulted = Rc::clone(&shown_default);
    default.connect_clicked(move |_| {
        let color = default_color();
        defaulted.set(Some(color));
        let replacement = color_chooser(&color);
        body.remove(&*default_chooser.borrow());
        body.append(&replacement);
        default_chooser.replace(replacement);
    });
    let close = dialog.downgrade();
    select.connect_clicked(move |_| {
        let color = chooser.borrow().rgba();
        save((shown_default.get() != Some(color)).then_some(color));
        if let Some(close) = close.upgrade() {
            close.close();
        }
    });
    dialog.present();
}

#[allow(deprecated)]
fn color_chooser(color: &gtk::gdk::RGBA) -> gtk::ColorChooserWidget {
    let chooser = gtk::ColorChooserWidget::new();
    chooser.set_show_editor(true);
    chooser.set_use_alpha(false);
    chooser.set_rgba(color);
    chooser.set_hexpand(true);
    chooser.set_vexpand(true);
    chooser
}
