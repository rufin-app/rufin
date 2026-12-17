use std::rc::Rc;

use crate::player::outputs::casting_network_dropdown;
use adw::prelude::*;

use crate::shell::shell::Shell;

pub(super) fn page(shell: &Rc<Shell>) -> adw::PreferencesPage {
    let resource = "preferences/privacy.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        privacy_page: adw::PreferencesPage,
        private_row: adw::SwitchRow,
        cast_proxy_row: adw::SwitchRow,
        cast_network_row: adw::ActionRow,
    });
    let settings = shell.settings.current.borrow().clone();
    private_row.set_active(settings.application.private_mode);
    let private_shell = Rc::clone(shell);
    private_row.connect_active_notify(move |row| {
        private_shell.set_private_mode(row.is_active());
    });
    shell.settings.bind_switch(
        &cast_proxy_row,
        "cast proxy setting",
        |settings| &mut settings.application.cast_proxy_enabled,
        |_| {},
    );
    let cast_network_dropdown = casting_network_dropdown(&shell, 220);
    cast_network_row.add_suffix(&cast_network_dropdown);
    cast_network_row.set_activatable_widget(Some(&cast_network_dropdown));
    privacy_page.add(&super::renderers::group(shell));
    privacy_page
}
