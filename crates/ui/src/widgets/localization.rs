use gtk::prelude::*;
use localization::tr;

pub fn localized_label(message: &str) -> gtk::Label {
    gtk::Label::new(Some(&tr(message)))
}

pub fn bind_label_text_with(label: &gtk::Label, text: impl Fn() -> String + 'static) {
    label.set_text(&text());
}

pub fn bind_widget_tooltip(widget: &impl IsA<gtk::Widget>, message: &str) {
    widget.set_tooltip_text(Some(&tr(message)));
}

pub fn bind_widget_accessible_label(
    widget: &(impl IsA<gtk::Widget> + IsA<gtk::Accessible>),
    message: &str,
) {
    let label = tr(message);
    widget.update_property(&[gtk::accessible::Property::Label(&label)]);
}

pub fn bind_widget_tooltip_with(
    widget: &impl IsA<gtk::Widget>,
    text: impl Fn() -> String + 'static,
) {
    let text = text();
    widget.set_tooltip_text((!text.is_empty()).then_some(text.as_str()));
}

pub fn bind_search_placeholder(entry: &gtk::SearchEntry, message: &str) {
    entry.set_placeholder_text(Some(&tr(message)));
}

pub fn bind_column_title(column: &gtk::ColumnViewColumn, message: &str) {
    column.set_title(Some(&tr(message)));
}

pub fn localized_column(
    message: &str,
    factory: &impl IsA<gtk::ListItemFactory>,
) -> gtk::ColumnViewColumn {
    let column = gtk::ColumnViewColumn::new(None, Some(factory.as_ref().clone()));
    bind_column_title(&column, message);
    column
}
