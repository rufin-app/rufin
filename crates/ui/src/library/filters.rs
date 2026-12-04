//! A list page's filters: the toolbar's Filter button and its popover turn them on, and a chip
//! under the toolbar shows each one that is on, opens it and removes it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, glib};
use library::{Fidelity, ReadCancellation};
use localization::tr;
use rufin_core::filters::RatingFilter;
use rufin_core::filters::{
    ADDED_DAYS, FilterSupport, ListFilter, ListFilters, added_title, fidelity_title,
    filter_support, rating_operator_titles,
};

use super::routes::{PageReads, WeakPageReads};
use crate::library::CatalogUi;
use crate::ui_resource::object;

const RESOURCE: &str = "routes/library_filters.ui";

/// The order a list is in, which the popover turns round.
pub(crate) struct SortOrder {
    pub descending: Box<dyn Fn() -> bool>,
    pub set: Box<dyn Fn(bool)>,
}

/// Changes a popover's copy of the filters and reads the page with it.
type Change = Rc<dyn Fn(&dyn Fn(&mut ListFilters))>;

pub(crate) struct ToolbarFilters {
    shell: Weak<CatalogUi>,
    button: gtk::Button,
    /// The order's own button, shown in place of Filter where the page offers no filter.
    direction: gtk::Button,
    order: Option<SortOrder>,
    /// The chips and Reset, in a row of their own that opens under the toolbar's.
    revealer: gtk::Revealer,
    row: gtk::Box,
    chips: adw::WrapBox,
    reads: RefCell<Option<WeakPageReads>>,
    /// Add to Saved in the popover that is open.
    save: RefCell<Option<glib::WeakRef<gtk::Button>>>,
    /// The page's rows, which arrive again when a filter changes them.
    content: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    arrival: RefCell<Option<adw::TimedAnimation>>,
    /// The filters whose chips show, and whether the read being awaited is a filter's.
    kinds: RefCell<Vec<ListFilter>>,
    changing: Cell<bool>,
}

impl ToolbarFilters {
    /// `direction` is the order's own button, which stands in for `button` on a page that
    /// offers no filter: Filter's popover would hold the order alone.
    pub fn new(
        shell: &Rc<CatalogUi>,
        button: gtk::Button,
        direction: gtk::Button,
        order: Option<SortOrder>,
    ) -> Rc<Self> {
        button.set_visible(false);
        direction.set_visible(order.is_some());
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_top(10);
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(180);
        revealer.set_child(Some(&row));
        let chips = adw::WrapBox::new();
        chips.set_child_spacing(8);
        chips.set_line_spacing(6);
        chips.set_hexpand(true);
        chips.set_valign(gtk::Align::Center);
        row.append(&chips);
        let reset = gtk::Button::with_label(&tr("Reset"));
        reset.set_valign(gtk::Align::Start);
        row.append(&reset);
        let filters = Rc::new(Self {
            shell: Rc::downgrade(shell),
            button,
            direction,
            order,
            revealer,
            row,
            chips,
            reads: RefCell::new(None),
            save: RefCell::new(None),
            content: RefCell::new(None),
            arrival: RefCell::new(None),
            kinds: RefCell::new(Vec::new()),
            changing: Cell::new(false),
        });
        let weak = Rc::downgrade(&filters);
        reset.connect_clicked(move |_| {
            if let Some(filters) = weak.upgrade() {
                filters.apply(ListFilters::default());
            }
        });
        // The button keeps its own name while it holds the popover.
        crate::widgets::localization::bind_widget_accessible_label(&filters.button, "Filter");
        let weak = Rc::downgrade(&filters);
        filters.button.connect_clicked(move |button| {
            if let Some(filters) = weak.upgrade() {
                filters.present(button.upcast_ref());
            }
        });
        filters
    }

    /// The row of chips, which goes under the toolbar.
    pub fn row(&self) -> gtk::Revealer {
        self.revealer.clone()
    }

    /// Filters the page `reads` reads, whose rows `content` shows, and shows the filters each
    /// of its reads has on.
    pub fn connect(self: &Rc<Self>, reads: &PageReads, content: &gtk::Widget) {
        self.reads.replace(Some(reads.downgrade()));
        self.content.replace(Some(content.downgrade()));
        let weak = Rc::downgrade(self);
        reads.show_filters(move || {
            if let Some(filters) = weak.upgrade() {
                filters.show();
            }
        });
        self.show();
    }

    fn page(&self) -> Option<PageReads> {
        self.reads
            .borrow()
            .as_ref()
            .and_then(WeakPageReads::upgrade)
    }

    /// The filters the page offers and the ones it has on.
    fn shown(&self) -> Option<(FilterSupport, ListFilters)> {
        let view = self.page()?.rows().view()?;
        let (route, options) = (view.route(), view.options());
        Some((
            filter_support(route, options.category),
            options.filters.offered(route, options.category),
        ))
    }

    /// The list the page is saved as, where it is one a pin can keep.
    fn saved(&self) -> Option<rufin_core::saved::SavedList> {
        let view = self.page()?.rows().view()?;
        rufin_core::saved::SavedList::of(view.route(), view.options())
    }

    fn apply(&self, filters: ListFilters) {
        if let Some(reads) = self.page() {
            self.changing.set(true);
            reads.filter(filters);
        }
    }

    /// Has the rows of a read a filter changed arrive in place of the ones before.
    fn arrive(&self) {
        let content = self
            .content
            .borrow()
            .as_ref()
            .and_then(glib::WeakRef::upgrade);
        let Some(content) = content else { return };
        let arrival = adw::TimedAnimation::new(
            &content,
            0.0,
            1.0,
            220,
            adw::PropertyAnimationTarget::new(&content, "opacity"),
        );
        arrival.set_easing(adw::Easing::EaseOutCubic);
        arrival.play();
        self.arrival.replace(Some(arrival));
    }

    /// Shows the button where the page offers filters, lit while any is on, and their chips.
    fn show(self: &Rc<Self>) {
        let (support, set) = self.shown().unwrap_or_default();
        let chips = set.chips();
        self.button.set_visible(support.any());
        self.direction
            .set_visible(!support.any() && self.order.is_some());
        if chips.is_empty() {
            self.button.remove_css_class("filter-on");
        } else {
            self.button.add_css_class("filter-on");
        }
        if self.changing.replace(false) {
            self.arrive();
        }
        self.revealer.set_reveal_child(!chips.is_empty());
        if let Some(save) = self.save.borrow().as_ref().and_then(glib::WeakRef::upgrade) {
            save.set_visible(self.saved().is_some());
        }
        let before = self
            .kinds
            .replace(chips.iter().map(|chip| chip.kind).collect());
        // The last chips stay while their row closes over them.
        if chips.is_empty() {
            return;
        }
        while let Some(chip) = self.chips.first_child() {
            self.chips.remove(&chip);
        }
        for chip in &chips {
            let kind = chip.kind;
            let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            widget.add_css_class("filter-chip");
            if !before.contains(&kind) {
                widget.add_css_class("arriving");
            }
            let label = gtk::Label::new(Some(&chip.label));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            // A rating shows as how it is compared and its stars.
            let stars = set
                .rating
                .filter(|_| kind == ListFilter::Rating)
                .map(rating_label);
            // A switch has nothing to pick: its chip only turns it off.
            if matches!(
                kind,
                ListFilter::Favorites | ListFilter::Downloaded | ListFilter::Videos
            ) {
                label.add_css_class("filter-chip-label");
                widget.append(&label);
            } else {
                let open = gtk::Button::new();
                match &stars {
                    Some(stars) => {
                        open.set_child(Some(stars));
                        open.update_property(&[gtk::accessible::Property::Label(&chip.label)]);
                    }
                    None => open.set_child(Some(&label)),
                }
                widget.append(&open);
                let (weak, weak_chip) = (Rc::downgrade(self), widget.downgrade());
                open.connect_clicked(move |_| {
                    let (Some(filters), Some(chip)) = (weak.upgrade(), weak_chip.upgrade()) else {
                        return;
                    };
                    // The chip goes with the next read; the row it is in keeps the popover.
                    let at = bounds(&chip, &filters.row);
                    filters.present_one(filters.row.upcast_ref(), at, kind);
                });
            }
            let remove = gtk::Button::from_icon_name("rufin-window-close-symbolic");
            remove.add_css_class("filter-chip-remove");
            remove.set_tooltip_text(Some(&tr("Remove")));
            remove.update_property(&[gtk::accessible::Property::Label(&tr("Remove"))]);
            widget.append(&remove);
            let (weak, weak_chip) = (Rc::downgrade(self), widget.downgrade());
            remove.connect_clicked(move |_| {
                let (Some(filters), Some(chip)) = (weak.upgrade(), weak_chip.upgrade()) else {
                    return;
                };
                chip.add_css_class("leaving");
                if let Some((_, set)) = filters.shown() {
                    filters.apply(set.without(kind));
                }
            });
            self.chips.append(&widget);
        }
    }

    /// What changes the popover's own copy of the filters and reads with it: a change reads
    /// again before the page has taken the read of the one before it.
    fn changer(self: &Rc<Self>, set: &Rc<RefCell<ListFilters>>) -> Change {
        let (weak, set) = (Rc::downgrade(self), Rc::clone(set));
        Rc::new(move |change: &dyn Fn(&mut ListFilters)| {
            change(&mut set.borrow_mut());
            let changed = set.borrow().clone();
            if let Some(filters) = weak.upgrade() {
                filters.apply(changed);
            }
        })
    }

    /// The genre page of `builder`: its list filtered by its search, and filled when asked.
    fn genres(
        self: &Rc<Self>,
        builder: &gtk::Builder,
        set: &Rc<RefCell<ListFilters>>,
        change: &Change,
        value: Option<&gtk::Label>,
    ) -> (gtk::SearchEntry, Rc<dyn Fn()>) {
        let list: gtk::ListBox = object(builder, RESOURCE, "genre_list");
        let search: gtk::SearchEntry = object(builder, RESOURCE, "genre_search");
        list.set_filter_func({
            let search = search.clone();
            move |row| {
                let wanted = search.text().to_lowercase();
                wanted.is_empty()
                    || row
                        .downcast_ref::<adw::ActionRow>()
                        .is_some_and(|row| row.title().to_lowercase().contains(&wanted))
            }
        });
        search.connect_search_changed({
            let list = list.downgrade();
            move |_| {
                if let Some(list) = list.upgrade() {
                    list.invalidate_filter();
                }
            }
        });
        let (weak, list) = (Rc::downgrade(self), list.downgrade());
        let (set, change, value) = (Rc::clone(set), Rc::clone(change), value.cloned());
        let load = Rc::new(move || {
            if let (Some(filters), Some(list)) = (weak.upgrade(), list.upgrade())
                && list.first_child().is_none()
            {
                filters.load_genres(&list, &set, &change, value.as_ref());
            }
        });
        (search, load)
    }

    /// Opens one filter's own picker over `parent`, at its chip.
    fn present_one(
        self: &Rc<Self>,
        parent: &gtk::Widget,
        at: Option<gdk::Rectangle>,
        kind: ListFilter,
    ) {
        let (_, set) = self.shown().unwrap_or_default();
        let popover = gtk::Popover::new();
        let content: gtk::Widget = match kind {
            ListFilter::Favorites | ListFilter::Downloaded | ListFilter::Videos => return,
            ListFilter::Genre => {
                let set = Rc::new(RefCell::new(set));
                let change = self.changer(&set);
                let builder = crate::ui_resource::builder(RESOURCE);
                let stack: gtk::Stack = object(&builder, RESOURCE, "filters");
                let page: gtk::Box = object(&builder, RESOURCE, "genres_page");
                let back: gtk::Button = object(&builder, RESOURCE, "genres_back");
                let (search, load) = self.genres(&builder, &set, &change, None);
                stack.remove(&page);
                back.set_visible(false);
                page.set_width_request(280);
                load();
                popover.connect_show(move |_| {
                    search.grab_focus();
                });
                page.upcast()
            }
            ListFilter::Year => {
                let set = Rc::new(RefCell::new(set));
                let change = self.changer(&set);
                let field = |year: Option<i16>, label: &str| {
                    let entry = gtk::Entry::new();
                    entry.set_width_chars(6);
                    entry.set_max_length(4);
                    entry.set_input_purpose(gtk::InputPurpose::Digits);
                    gtk::prelude::EntryExt::set_alignment(&entry, 0.5);
                    entry.set_hexpand(true);
                    entry.set_placeholder_text(Some(&tr("Any")));
                    entry.update_property(&[gtk::accessible::Property::Label(&tr(label))]);
                    entry.set_text(&year.map(|year| year.to_string()).unwrap_or_default());
                    entry
                };
                let from = field(set.borrow().year_from, "Minimum year");
                let to = field(set.borrow().year_to, "Maximum year");
                connect_years(&from, &to, &change);
                let range = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                range.append(&from);
                range.append(&gtk::Label::new(Some("–")));
                range.append(&to);
                // A button for each decade fills both years.
                let decades = gtk::Grid::new();
                decades.set_row_spacing(6);
                decades.set_column_spacing(6);
                decades.set_column_homogeneous(true);
                for (index, decade) in (1950..=2020).step_by(10).enumerate() {
                    let button = gtk::Button::with_label(&localization::tr_with(
                        "{year}s",
                        &[("year", &decade.to_string())],
                    ));
                    let (from, to) = (from.clone(), to.clone());
                    button.connect_clicked(move |_| {
                        from.set_text(&decade.to_string());
                        to.set_text(&(decade + 9).to_string());
                    });
                    decades.attach(&button, (index % 4) as i32, (index / 4) as i32, 1, 1);
                }
                let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
                content.append(&range);
                content.append(&decades);
                content.upcast()
            }
            ListFilter::Rating => {
                let set = Rc::new(RefCell::new(set));
                rating_picker(&set, &self.changer(&set)).upcast()
            }
            ListFilter::Added | ListFilter::Fidelity => {
                let chosen = chosen(&set, kind);
                let set = Rc::new(RefCell::new(set));
                let change = self.changer(&set);
                let list = gtk::ListBox::new();
                list.set_selection_mode(gtk::SelectionMode::None);
                list.add_css_class("boxed-list");
                list.set_width_request(220);
                for (index, title) in choice_titles(kind).iter().enumerate() {
                    let row = adw::ActionRow::new();
                    row.set_title(title);
                    row.set_activatable(true);
                    if index == chosen {
                        let mark = gtk::Image::from_icon_name("rufin-object-select-symbolic");
                        mark.set_accessible_role(gtk::AccessibleRole::Presentation);
                        row.add_suffix(&mark);
                    }
                    let (change, popover) = (Rc::clone(&change), popover.downgrade());
                    row.connect_activated(move |_| {
                        change(&|set| choose(set, kind, index));
                        if let Some(popover) = popover.upgrade() {
                            popover.popdown();
                        }
                    });
                    list.append(&row);
                }
                list.upcast()
            }
        };
        popover.set_child(Some(&content));
        popup(&popover, parent, at);
    }

    /// Opens the order and every filter the page offers over `parent`, the toolbar's button.
    fn present(self: &Rc<Self>, parent: &gtk::Widget) {
        let (support, set) = self.shown().unwrap_or_default();
        let builder = crate::ui_resource::builder(RESOURCE);
        let stack: gtk::Stack = object(&builder, RESOURCE, "filters");
        let order: gtk::ListBox = object(&builder, RESOURCE, "order");
        let ascending: gtk::ToggleButton = object(&builder, RESOURCE, "ascending");
        let descending: gtk::ToggleButton = object(&builder, RESOURCE, "descending");
        order.set_visible(self.order.is_some());
        if let Some(order) = &self.order {
            if (order.descending)() {
                descending.set_active(true);
            } else {
                ascending.set_active(true);
            }
            let weak = Rc::downgrade(self);
            descending.connect_toggled(move |descending| {
                if let Some(order) = weak
                    .upgrade()
                    .as_ref()
                    .and_then(|filters| filters.order.as_ref())
                {
                    (order.set)(descending.is_active());
                }
            });
        }
        let favorites: adw::SwitchRow = object(&builder, RESOURCE, "favorites");
        let downloaded: adw::SwitchRow = object(&builder, RESOURCE, "downloaded");
        let videos: adw::SwitchRow = object(&builder, RESOURCE, "videos");
        let genre: adw::ActionRow = object(&builder, RESOURCE, "genre");
        let genre_value: gtk::Label = object(&builder, RESOURCE, "genre_value");
        let years: adw::ActionRow = object(&builder, RESOURCE, "years");
        let year_from: gtk::Entry = object(&builder, RESOURCE, "year_from");
        let year_to: gtk::Entry = object(&builder, RESOURCE, "year_to");
        let rating: adw::ActionRow = object(&builder, RESOURCE, "rating");
        let rating_value: gtk::Box = object(&builder, RESOURCE, "rating_value");
        let save: gtk::Button = object(&builder, RESOURCE, "save");
        let added: adw::ComboRow = object(&builder, RESOURCE, "added");
        let fidelity: adw::ComboRow = object(&builder, RESOURCE, "fidelity");
        let switches: gtk::ListBox = object(&builder, RESOURCE, "switches");
        let values: gtk::ListBox = object(&builder, RESOURCE, "values");
        favorites.set_visible(support.favorites);
        downloaded.set_visible(support.downloaded);
        videos.set_visible(support.videos);
        switches.set_visible(support.favorites || support.downloaded || support.videos);
        genre.set_visible(support.genres);
        years.set_visible(support.years);
        rating.set_visible(support.rating);
        added.set_visible(support.added);
        fidelity.set_visible(support.fidelity);
        values.set_visible(
            support.genres || support.years || support.rating || support.added || support.fidelity,
        );

        favorites.set_active(set.favorites);
        downloaded.set_active(set.downloaded);
        videos.set_active(set.videos);
        genre_value.set_label(&set.value(ListFilter::Genre));
        for (entry, year) in [(&year_from, set.year_from), (&year_to, set.year_to)] {
            entry.set_text(&year.map(|year| year.to_string()).unwrap_or_default());
        }
        show_rating(&rating, &rating_value, &set);
        for (row, kind) in [
            (&added, ListFilter::Added),
            (&fidelity, ListFilter::Fidelity),
        ] {
            let titles = choice_titles(kind);
            let titles = titles.iter().map(String::as_str).collect::<Vec<_>>();
            row.set_model(Some(&gtk::StringList::new(&titles)));
            row.set_selected(chosen(&set, kind) as u32);
        }

        let set = Rc::new(RefCell::new(set));
        let change = self.changer(&set);
        favorites.connect_active_notify({
            let change = Rc::clone(&change);
            move |row| change(&|set| set.favorites = row.is_active())
        });
        downloaded.connect_active_notify({
            let change = Rc::clone(&change);
            move |row| change(&|set| set.downloaded = row.is_active())
        });
        videos.connect_active_notify({
            let change = Rc::clone(&change);
            move |row| change(&|set| set.videos = row.is_active())
        });
        connect_years(&year_from, &year_to, &change);
        // The Rating row shows the ratings kept as their chip does, and opens the chip's
        // picker under them; the row follows what is picked there.
        rating.connect_activated({
            let (set, change, value) = (
                Rc::clone(&set),
                Rc::clone(&change),
                rating_value.downgrade(),
            );
            move |row| {
                let Some(value) = value.upgrade() else {
                    return;
                };
                let change: Change = Rc::new({
                    let (set, change) = (Rc::clone(&set), Rc::clone(&change));
                    let (row, value) = (row.downgrade(), value.downgrade());
                    move |edit: &dyn Fn(&mut ListFilters)| {
                        change(edit);
                        if let (Some(row), Some(value)) = (row.upgrade(), value.upgrade()) {
                            show_rating(&row, &value, &set.borrow());
                        }
                    }
                });
                let popover = gtk::Popover::new();
                popover.set_child(Some(&rating_picker(&set, &change)));
                popup(&popover, row.upcast_ref(), bounds(&value, row));
            }
        });
        for (row, kind) in [
            (&added, ListFilter::Added),
            (&fidelity, ListFilter::Fidelity),
        ] {
            let change = Rc::clone(&change);
            row.connect_selected_notify(move |row| {
                change(&|set| choose(set, kind, row.selected() as usize));
            });
        }

        // The genres are a page of their own, read when it first opens.
        let genres_back: gtk::Button = object(&builder, RESOURCE, "genres_back");
        genres_back.update_property(&[gtk::accessible::Property::Label(&tr("Back"))]);
        let (genre_search, load_genres) = self.genres(&builder, &set, &change, Some(&genre_value));
        genre.connect_activated({
            let stack = stack.downgrade();
            move |_| {
                if let Some(stack) = stack.upgrade() {
                    stack.set_visible_child_name("genres");
                    genre_search.grab_focus();
                    load_genres();
                }
            }
        });
        genres_back.connect_clicked({
            let stack = stack.downgrade();
            move |_| {
                if let Some(stack) = stack.upgrade() {
                    stack.set_visible_child_name("main");
                }
            }
        });

        let popover = gtk::Popover::new();
        popover.set_autohide(true);
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_child(Some(&stack));
        popover.set_parent(parent);
        popover.connect_closed(|popover| popover.unparent());
        // A list with a filter on can be kept among the pins: the button comes and goes with
        // the filters while the popover is open.
        save.set_visible(self.saved().is_some());
        self.save.replace(Some(save.downgrade()));
        let (weak, closing) = (Rc::downgrade(self), popover.downgrade());
        save.connect_clicked(move |_| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
            let Some(filters) = weak.upgrade() else {
                return;
            };
            if let (Some(shell), Some(list)) = (filters.shell.upgrade(), filters.saved()) {
                Rc::clone(&**shell).present_saved_filter(None, "", list);
            }
        });
        popover.popup();
    }

    /// Fills the genre page with the selected library's genres, each with a check.
    fn load_genres(
        &self,
        list: &gtk::ListBox,
        set: &Rc<RefCell<ListFilters>>,
        change: &Change,
        value: Option<&gtk::Label>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let Some(selected) = shell.selected_library().as_deref().cloned() else {
            return;
        };
        let catalog = Arc::clone(&shell.products.library);
        let task = shell.products.runtime.spawn(async move {
            rufin_core::mix::mix_genres(
                &catalog,
                &selected,
                "",
                0..usize::MAX,
                &ReadCancellation::new(),
            )
            .await
            .map(|(_, genres)| genres)
        });
        let (list, set, change, value) = (
            list.downgrade(),
            Rc::clone(set),
            Rc::clone(change),
            value.map(gtk::Label::downgrade),
        );
        glib::spawn_future_local(async move {
            let (Some(list), Some(genres)) = (list.upgrade(), task.await.ok().and_then(Result::ok))
            else {
                return;
            };
            for genre in genres {
                let name = genre.name;
                let on = |set: &ListFilters| {
                    set.genres
                        .iter()
                        .any(|chosen| chosen.to_lowercase() == name.to_lowercase())
                };
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(&name);
                let check = gtk::CheckButton::new();
                check.set_valign(gtk::Align::Center);
                check.set_active(on(&set.borrow()));
                row.add_prefix(&check);
                row.set_activatable_widget(Some(&check));
                check.connect_toggled({
                    let (change, set, value, name) = (
                        Rc::clone(&change),
                        Rc::clone(&set),
                        value.clone(),
                        name.clone(),
                    );
                    move |check| {
                        let active = check.is_active();
                        change(&|set| {
                            set.genres
                                .retain(|chosen| chosen.to_lowercase() != name.to_lowercase());
                            if active {
                                set.genres.push(name.clone());
                            }
                        });
                        if let Some(value) = value.as_ref().and_then(glib::WeakRef::upgrade) {
                            value.set_label(&set.borrow().value(ListFilter::Genre));
                        }
                    }
                });
                list.append(&row);
            }
        });
    }
}

/// Where `widget` is in `parent`, for a popover of `parent` to point at.
fn bounds(
    widget: &impl IsA<gtk::Widget>,
    parent: &impl IsA<gtk::Widget>,
) -> Option<gdk::Rectangle> {
    widget.compute_bounds(parent).map(|bounds| {
        gdk::Rectangle::new(
            bounds.x() as i32,
            bounds.y() as i32,
            bounds.width() as i32,
            bounds.height() as i32,
        )
    })
}

const FIDELITIES: [Option<Fidelity>; 3] = [None, Some(Fidelity::Lossless), Some(Fidelity::HiRes)];

/// The values a filter with a list of them offers, the first being any.
fn choice_titles(kind: ListFilter) -> Vec<String> {
    match kind {
        ListFilter::Added => std::iter::once(None)
            .chain(ADDED_DAYS.into_iter().map(Some))
            .map(added_title)
            .collect(),
        ListFilter::Fidelity => FIDELITIES.into_iter().map(fidelity_title).collect(),
        _ => Vec::new(),
    }
}

/// Which of [`choice_titles`] the filters have.
fn chosen(set: &ListFilters, kind: ListFilter) -> usize {
    match kind {
        ListFilter::Added => set
            .added_days
            .and_then(|days| ADDED_DAYS.iter().position(|offered| *offered == days))
            .map_or(0, |index| index + 1),
        ListFilter::Fidelity => FIDELITIES
            .iter()
            .position(|offered| *offered == set.fidelity)
            .unwrap_or(0),
        _ => 0,
    }
}

/// Gives the filters the value at `index` of [`choice_titles`].
fn choose(set: &mut ListFilters, kind: ListFilter, index: usize) {
    match kind {
        ListFilter::Added => {
            set.added_days = index
                .checked_sub(1)
                .and_then(|index| ADDED_DAYS.get(index).copied());
        }
        ListFilter::Fidelity => set.fidelity = FIDELITIES.get(index).copied().flatten(),
        _ => {}
    }
}

/// Reads with the years typed: a year reads once it is whole, or once its field is cleared.
fn connect_years(from: &gtk::Entry, to: &gtk::Entry, change: &Change) {
    let year = |entry: &gtk::Entry| -> Option<Option<i16>> {
        let text = entry.text();
        match text.trim() {
            "" => Some(None),
            text if text.len() == 4 => text.parse().ok().map(Some),
            _ => None,
        }
    };
    from.connect_changed({
        let change = Rc::clone(change);
        move |entry| {
            if let Some(year) = year(entry) {
                change(&|set| set.year_from = year);
            }
        }
    });
    to.connect_changed({
        let change = Rc::clone(change);
        move |entry| {
            if let Some(year) = year(entry) {
                change(&|set| set.year_to = year);
            }
        }
    });
}

/// A rating as stars: none shows as one empty star.
fn stars(halves: u8) -> gtk::Box {
    let stars = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    stars.add_css_class("filter-stars");
    let star = |icon: &str| {
        let star = gtk::Image::from_icon_name(icon);
        star.set_accessible_role(gtk::AccessibleRole::Presentation);
        stars.append(&star);
    };
    for left in (1..=halves.min(10)).rev().step_by(2) {
        star(if left == 1 {
            "rufin-star-half-symbolic"
        } else {
            "rufin-starred-symbolic"
        });
    }
    if halves == 0 {
        star("rufin-star-outline-symbolic");
    }
    stars
}

/// How a chip shows the ratings a list keeps: how they are compared, then the stars.
fn rating_label(rating: RatingFilter) -> gtk::Box {
    let label = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    let titles = rating_operator_titles();
    match rating {
        RatingFilter::Above { halves } | RatingFilter::Below { halves } => {
            label.append(&gtk::Label::new(Some(&titles[rating.operator()])));
            label.append(&stars(halves));
        }
        RatingFilter::Between { low, high } => {
            label.append(&stars(low));
            label.append(&gtk::Label::new(Some(&tr("to"))));
            label.append(&stars(high));
        }
    }
    label
}

/// Opens `popover` under `at` in `parent`, until a press outside it.
fn popup(popover: &gtk::Popover, parent: &gtk::Widget, at: Option<gdk::Rectangle>) {
    popover.set_autohide(true);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_parent(parent);
    popover.set_pointing_to(at.as_ref());
    popover.connect_closed(|popover| popover.unparent());
    popover.popup();
}

/// Shows the ratings `set` keeps in the Rating row's `value`: any, or what their chip shows,
/// read out as core words them.
fn show_rating(row: &adw::ActionRow, value: &gtk::Box, set: &ListFilters) {
    while let Some(child) = value.first_child() {
        value.remove(&child);
    }
    match set.rating {
        Some(rating) => {
            let label = rating_label(rating);
            label.add_css_class("accent");
            value.append(&label);
        }
        None => {
            let any = gtk::Label::new(Some(&tr("Any")));
            any.add_css_class("dim-label");
            value.append(&any);
        }
    }
    row.update_property(&[gtk::accessible::Property::Description(
        &set.value(ListFilter::Rating),
    )]);
}

/// A rating's picker: how it is compared, as a smart playlist's rule compares it, then its
/// stars. The Rating row and the Rating chip open it.
fn rating_picker(set: &Rc<RefCell<ListFilters>>, change: &Change) -> gtk::Box {
    let titles = rating_operator_titles();
    let titles = titles.iter().map(String::as_str).collect::<Vec<_>>();
    let compared = gtk::DropDown::from_strings(&titles);
    compared.set_selected(set.borrow().rating.map_or(0, RatingFilter::operator) as u32);
    compared.update_property(&[gtk::accessible::Property::Label(&tr("Rating"))]);
    let values = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    rating_values(&values, set, change);
    compared.connect_selected_notify({
        let (set, change, values) = (Rc::clone(set), Rc::clone(change), values.clone());
        move |compared| {
            let operator = compared.selected() as usize;
            change(&|set| set.rating = RatingFilter::compared(set.rating, operator));
            rating_values(&values, &set, &change);
        }
    });
    let picker = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    picker.append(&compared);
    picker.append(&values);
    picker
}

/// Fills `host` with the stars of the picker's rating: one rating to compare with, or the two
/// of a range, each picked as stars are everywhere.
fn rating_values(host: &gtk::Box, set: &Rc<RefCell<ListFilters>>, change: &Change) {
    while let Some(child) = host.first_child() {
        host.remove(&child);
    }
    let Some(rating) = set.borrow().rating else {
        return;
    };
    let (first, second) = rating.halves();
    let field = |halves: u8, second: bool| {
        let stars = crate::ratings::RatingControl::new(Some(halves.min(10)), true);
        stars.widget().set_valign(gtk::Align::Center);
        stars.widget().set_hexpand(false);
        let change = Rc::clone(change);
        stars.connect_commit(move |halves| {
            let halves = halves.unwrap_or(0);
            change(&|set| set.rating = set.rating.map(|rating| rating.rated(halves, second)));
        });
        host.append(stars.widget());
    };
    field(first, false);
    if let Some(second) = second {
        host.append(&gtk::Label::new(Some(&tr("to"))));
        field(second, true);
    }
}
