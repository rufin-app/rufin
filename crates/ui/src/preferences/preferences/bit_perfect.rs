//! Preferences › Playback › Bit-perfect playback: each output Rufin can hold, its check, and how
//! it plays held. Changes apply at once.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use localization::{msgid, tr};
use playback::{BitPerfectOptions, BitPerfectOutputView, ReceiverCodec};
use rufin_core::settings::presentation;

use crate::shell::shell::Shell;
use crate::widgets::settings::follow_while_mapped;

/// The group's title, which Preferences search finds: its rows are made as it shows.
pub(super) const BIT_PERFECT_TITLE: &str = localization::msgid("Bit-perfect playback");

/// Fills `group` with a row per output Rufin can hold, or a note while there is none, following
/// the listed outputs, their checks and the settings while it shows, and ends it with the
/// documentation's link.
pub(super) fn bind_bit_perfect_group(shell: &Rc<Shell>, group: &adw::PreferencesGroup) {
    let docs = adw::ActionRow::builder()
        .title(tr("How bit-perfect playback works"))
        .activatable(true)
        .build();
    docs.add_suffix(&gtk::Image::from_icon_name("rufin-external-link-symbolic"));
    super::open_link(&docs, shell, presentation::BIT_PERFECT_DOCS_URL);
    group.add(&docs);
    let rows = Rc::new(RefCell::new(Vec::<Rc<OutputRow>>::new()));
    let refresh = {
        let shell = Rc::downgrade(shell);
        let group = group.downgrade();
        Rc::new(move || {
            let (Some(shell), Some(group)) = (shell.upgrade(), group.upgrade()) else {
                return;
            };
            let outputs = shell.player_ui.controls.audio_outputs.borrow().clone();
            let views = shell.products.playback.bit_perfect_outputs(outputs);
            show_outputs(&shell, &group, &rows, &docs, views);
        })
    };
    // The rows are there before the page shows.
    refresh();
    let settings_refresh = Rc::clone(&refresh);
    shell
        .settings
        .refresh_while_mapped(group, move |_| settings_refresh());
    let controls = &shell.player_ui.controls;
    let listed = controls.audio_output_refresh_running.subscribe();
    let listed_refresh = Rc::clone(&refresh);
    follow_while_mapped(group, move || listed.clone(), move |_| listed_refresh());
    let checks = controls.output_setup.subscribe();
    follow_while_mapped(group, move || checks.clone(), move |_| refresh());
}

/// Shows `views`, building the rows again only when other outputs are listed; an open row stays
/// open. With none, the note says what Rufin could hold.
fn show_outputs(
    shell: &Rc<Shell>,
    group: &adw::PreferencesGroup,
    rows: &RefCell<Vec<Rc<OutputRow>>>,
    docs: &adw::ActionRow,
    views: Vec<BitPerfectOutputView>,
) {
    group.set_description(Some(&if views.is_empty() {
        presentation::no_holdable_output_text()
    } else {
        presentation::output_holding_text()
    }));
    let listed = rows
        .borrow()
        .iter()
        .map(|row| row.view.borrow().output.clone())
        .eq(views.iter().map(|view| view.output.clone()));
    if !listed {
        let open = rows
            .borrow()
            .iter()
            .filter(|row| row.output.is_expanded())
            .map(|row| row.view.borrow().output.clone())
            .collect::<Vec<_>>();
        for row in rows.borrow_mut().drain(..) {
            group.remove(&row.output);
        }
        let built = views
            .iter()
            .map(|view| {
                let row = OutputRow::new(shell, view.clone());
                row.output.set_expanded(open.contains(&view.output));
                group.add(&row.output);
                row
            })
            .collect();
        rows.replace(built);
        // The documentation's link stays last.
        group.remove(docs);
        group.add(docs);
    }
    for (row, view) in rows.borrow().iter().zip(views) {
        row.show(view);
    }
}

/// One output's row and the rows under it.
struct OutputRow {
    shell: Weak<Shell>,
    output: adw::ExpanderRow,
    on: gtk::Switch,
    tone: adw::ActionRow,
    checking: adw::Spinner,
    check: gtk::Button,
    full_mode: adw::SwitchRow,
    rates: adw::PreferencesRow,
    rate_toggles: adw::WrapBox,
    lock_delay: adw::SpinRow,
    receiver_ac3: adw::SwitchRow,
    receiver_dts: adw::SwitchRow,
    decodes: adw::ActionRow,
    volume: adw::ActionRow,
    /// What the row shows; edits send its options back changed.
    view: RefCell<BitPerfectOutputView>,
    /// A toggle per rate the output offered.
    toggles: RefCell<Vec<(u32, gtk::ToggleButton)>>,
    /// The row is showing a view: its controls changing are not edits.
    syncing: Cell<bool>,
}

impl OutputRow {
    fn new(shell: &Rc<Shell>, view: BitPerfectOutputView) -> Rc<Self> {
        let resource = "preferences/bit_perfect_output.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            output: adw::ExpanderRow,
            on: gtk::Switch,
            tone: adw::ActionRow,
            checking: adw::Spinner,
            check: gtk::Button,
            full_mode: adw::SwitchRow,
            rates: adw::PreferencesRow,
            rate_toggles: adw::WrapBox,
            lock_delay: adw::SpinRow,
            receiver_ac3: adw::SwitchRow,
            receiver_dts: adw::SwitchRow,
            decodes: adw::ActionRow,
            volume: adw::ActionRow,
        });
        let row = Rc::new(Self {
            shell: Rc::downgrade(shell),
            output,
            on,
            tone,
            checking,
            check,
            full_mode,
            rates,
            rate_toggles,
            lock_delay,
            receiver_ac3,
            receiver_dts,
            decodes,
            volume,
            view: RefCell::new(view),
            toggles: RefCell::new(Vec::new()),
            syncing: Cell::new(false),
        });

        let weak = Rc::downgrade(&row);
        row.on.connect_active_notify(move |switch| {
            let Some(row) = weak.upgrade().filter(|row| !row.syncing.get()) else {
                return;
            };
            let Some(shell) = row.shell.upgrade() else {
                return;
            };
            let (output, checked) = {
                let view = row.view.borrow();
                (view.output.clone(), view.options.checked.is_some())
            };
            let on = switch.is_active();
            // An output never checked is checked first and turns on once that passes: the
            // switch shows the saved state until then.
            if on && !checked {
                row.syncing.set(true);
                switch.set_active(false);
                row.syncing.set(false);
            }
            shell.products.playback.set_bit_perfect(output, on);
        });
        let weak = Rc::downgrade(&row);
        row.check.connect_clicked(move |_| {
            if let Some(row) = weak.upgrade()
                && let Some(shell) = row.shell.upgrade()
            {
                let options = row.view.borrow().options.clone();
                shell.products.playback.check_output(options);
            }
        });
        let weak = Rc::downgrade(&row);
        row.full_mode.connect_active_notify(move |switch| {
            if let Some(row) = weak.upgrade() {
                let full_mode = switch.is_active();
                row.edit(|options| options.full_mode = full_mode);
            }
        });
        let weak = Rc::downgrade(&row);
        row.lock_delay.connect_value_notify(move |spin| {
            if let Some(row) = weak.upgrade() {
                let delay = spin.value().round() as u32;
                row.edit(|options| options.lock_delay_ms = delay);
            }
        });
        for (switch, codec) in [
            (&row.receiver_ac3, ReceiverCodec::Ac3),
            (&row.receiver_dts, ReceiverCodec::Dts),
        ] {
            let weak = Rc::downgrade(&row);
            switch.connect_active_notify(move |switch| {
                if let Some(row) = weak.upgrade() {
                    let decodes = switch.is_active();
                    row.edit(|options| {
                        options.receiver_codecs.retain(|saved| *saved != codec);
                        if decodes {
                            options.receiver_codecs.push(codec);
                        }
                    });
                }
            });
        }
        row
    }

    fn show(self: &Rc<Self>, view: BitPerfectOutputView) {
        self.syncing.set(true);
        self.output.set_title(&view.name);
        self.output.set_subtitle(&view.status);
        self.on
            .update_property(&[gtk::accessible::Property::Label(&view.name)]);
        self.on.set_active(view.on);
        self.tone.set_subtitle(
            &view
                .result
                .clone()
                .unwrap_or_else(|| tr("Plays a quiet tone through it, pausing what plays")),
        );
        self.checking.set_visible(view.checking);
        self.check.set_visible(!view.checking);
        self.check.set_label(&tr(
            if view.options.checked.is_some() || view.result.is_some() {
                msgid("Play again")
            } else {
                msgid("Check")
            },
        ));
        self.full_mode.set_visible(view.full_mode.is_some());
        // While the output is checked again in another mode, the switch keeps the mode asked for.
        if let Some(full_mode) = view.full_mode.filter(|_| !view.checking) {
            self.full_mode.set_active(full_mode);
        }
        self.rates.set_visible(!view.rates.is_empty());
        self.show_rates(&view);
        let delay = f64::from(view.options.lock_delay_ms);
        if self.lock_delay.value() != delay {
            self.lock_delay.set_value(delay);
        }
        for (switch, codec) in [
            (&self.receiver_ac3, ReceiverCodec::Ac3),
            (&self.receiver_dts, ReceiverCodec::Dts),
        ] {
            switch.set_visible(view.asks_receiver);
            switch.set_active(view.options.receiver_codecs.contains(&codec));
        }
        self.decodes.set_visible(!view.receiver_decodes.is_empty());
        self.decodes.set_subtitle(
            &view
                .receiver_decodes
                .iter()
                .map(|codec| receiver_codec_name(*codec))
                .collect::<Vec<_>>()
                .join(", "),
        );
        self.volume.set_visible(view.volume.is_some());
        self.volume
            .set_subtitle(view.volume.as_deref().unwrap_or_default());
        self.view.replace(view);
        self.syncing.set(false);
    }

    /// A toggle per offered rate, on while the output plays it; the last one kept stays on.
    fn show_rates(self: &Rc<Self>, view: &BitPerfectOutputView) {
        let offered = self
            .toggles
            .borrow()
            .iter()
            .map(|(rate, _)| *rate)
            .eq(view.rates.iter().copied());
        if !offered {
            self.rate_toggles.remove_all();
            let toggles = view
                .rates
                .iter()
                .map(|&rate| {
                    let toggle =
                        gtk::ToggleButton::with_label(&format!("{} kHz", f64::from(rate) / 1000.0));
                    toggle.add_css_class("rate-toggle");
                    let weak = Rc::downgrade(self);
                    toggle.connect_toggled(move |toggle| {
                        if let Some(row) = weak.upgrade() {
                            let plays = toggle.is_active();
                            row.edit(|options| {
                                options.left_out_rates.retain(|left_out| *left_out != rate);
                                if !plays {
                                    options.left_out_rates.push(rate);
                                }
                            });
                        }
                    });
                    self.rate_toggles.append(&toggle);
                    (rate, toggle)
                })
                .collect();
            self.toggles.replace(toggles);
        }
        let left_out = &view.options.left_out_rates;
        let kept = view
            .rates
            .iter()
            .filter(|rate| !left_out.contains(rate))
            .count();
        for (rate, toggle) in self.toggles.borrow().iter() {
            let plays = !left_out.contains(rate);
            toggle.set_active(plays);
            toggle.set_sensitive(!(plays && kept == 1));
        }
    }

    /// Saves the row's options with `change` made to them.
    fn edit(&self, change: impl FnOnce(&mut BitPerfectOptions)) {
        if self.syncing.get() {
            return;
        }
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let options = {
            let mut view = self.view.borrow_mut();
            change(&mut view.options);
            view.options.clone()
        };
        shell.products.playback.save_bit_perfect_options(options);
    }
}

fn receiver_codec_name(codec: ReceiverCodec) -> String {
    tr(match codec {
        ReceiverCodec::Ac3 => msgid("Dolby Digital"),
        ReceiverCodec::Eac3 => msgid("Dolby Digital Plus"),
        ReceiverCodec::Dts => msgid("DTS"),
    })
}
