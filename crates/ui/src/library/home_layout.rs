use gtk::subclass::prelude::ObjectSubclassIsExt;

crate::composite_box!(
    pub HomeSectionHeaderView,
    home_section_header_view_imp,
    "RufinHomeSectionHeaderView",
    "/app/rufin/rufin/ui/routes/home_section_header.ui",
    {
        heading: gtk::Label,
    }
);

pub fn home_section_header(title: &str) -> HomeSectionHeaderView {
    let header = HomeSectionHeaderView::new();
    header.imp().heading.set_label(&localization::tr(title));
    header
}

impl HomeSectionHeaderView {
    pub fn set_title(&self, title: &str) {
        self.imp().heading.set_label(title);
    }
}
