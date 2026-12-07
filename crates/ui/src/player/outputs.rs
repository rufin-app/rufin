use crate::shell::shell::Shell;
use crate::widgets::settings::follow_while_mapped;
use adw::prelude::*;
use localization::tr;
use playback::{AudioOutput, PlaybackSettings};
use rufin_core::settings::{BitPerfectChoice, bit_perfect_choice, presentation};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

type AudioOutputOptions = Vec<(Option<String>, String)>;
const AUDIO_OUTPUT_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

pub fn warm_audio_output_cache(shell: &Rc<Shell>) {
    request_audio_output_refresh(shell);
}

pub fn select_previous_audio_output(shell: &Rc<Shell>) {
    cycle_audio_output(shell, -1);
}

pub fn select_next_audio_output(shell: &Rc<Shell>) {
    cycle_audio_output(shell, 1);
}

fn cycle_audio_output(shell: &Rc<Shell>, direction: isize) {
    if !shell.products.playback.playback_output().is_local() {
        return;
    }
    let selected = shell
        .settings
        .current
        .borrow()
        .playback
        .audio_output
        .clone();
    let (next_id, next_title) = {
        let outputs = playback_output_options(&shell.player_ui.controls.audio_outputs.borrow());
        let current = audio_output_index(&outputs, selected.as_deref()).unwrap_or_default();
        let Some(next) = adjacent_audio_output_index(outputs.len(), current, direction) else {
            return;
        };
        outputs[next].clone()
    };
    shell
        .player_ui
        .update_playback_settings(|settings| settings.audio_output = next_id.clone());
    if shell.settings.current.borrow().playback.audio_output == next_id {
        shell
            .control_feedback
            .show_control_feedback_toast(next_title);
    }
}

pub fn audio_output_dropdown(shell: &Rc<Shell>, width: i32) -> gtk::DropDown {
    let selected = shell
        .settings
        .current
        .borrow()
        .playback
        .audio_output
        .clone();
    let selected = Rc::new(RefCell::new(selected));
    let options = Rc::new(RefCell::new(Vec::new()));
    let syncing = Rc::new(Cell::new(false));
    let dropdown = gtk::DropDown::from_strings(&[]);
    dropdown.add_css_class("audio-output-dropdown");
    dropdown.set_valign(gtk::Align::Center);
    dropdown.set_width_request(width);
    configure_output_dropdown_factory(&dropdown);
    refresh_audio_output_dropdown(&dropdown, shell, &options, &selected, &syncing);

    let output_shell = Rc::downgrade(shell);
    let output_options = Rc::clone(&options);
    let output_selected = Rc::clone(&selected);
    let output_syncing = Rc::clone(&syncing);
    dropdown.connect_selected_notify(move |dropdown| {
        if output_syncing.get() {
            return;
        }
        let Some(output_shell) = output_shell.upgrade() else {
            return;
        };
        let Some((id, title)) = output_options
            .borrow()
            .get(dropdown.selected() as usize)
            .cloned()
        else {
            return;
        };
        *output_selected.borrow_mut() = id.clone();
        dropdown.set_tooltip_text(Some(&title));
        output_shell
            .player_ui
            .update_playback_settings(|settings| settings.audio_output = id);
    });

    request_audio_output_refresh(shell);
    watch_audio_output_dropdown_refresh(shell, &dropdown, options, selected, syncing);
    dropdown
}

pub fn casting_network_dropdown(shell: &Rc<Shell>, width: i32) -> gtk::DropDown {
    let selected = shell
        .settings
        .current
        .borrow()
        .cast_network_interface
        .clone();
    let mut options = vec![(None, tr("Automatic"))];
    options.extend(
        shell
            .products
            .playback
            .available_cast_networks()
            .into_iter()
            .map(|network| {
                (
                    Some(network.id),
                    format!("{} ({})", network.name, network.address),
                )
            }),
    );
    let selected_index = audio_output_index(&options, selected.as_deref()).unwrap_or_default();
    let titles = options
        .iter()
        .map(|(_, title)| title.as_str())
        .collect::<Vec<_>>();
    let dropdown = gtk::DropDown::from_strings(&titles);
    dropdown.set_selected(selected_index as u32);
    dropdown.set_tooltip_text(options.get(selected_index).map(|(_, title)| title.as_str()));
    dropdown.set_valign(gtk::Align::Center);
    dropdown.set_width_request(width);
    configure_output_dropdown_factory(&dropdown);

    let network_shell = Rc::downgrade(shell);
    dropdown.connect_selected_notify(move |dropdown| {
        let Some((id, title)) = options.get(dropdown.selected() as usize) else {
            return;
        };
        dropdown.set_tooltip_text(Some(title));
        let Some(network_shell) = network_shell.upgrade() else {
            return;
        };
        network_shell
            .settings
            .set_app_setting("casting network setting", id.clone(), |settings| {
                &mut settings.cast_network_interface
            });
    });
    dropdown
}

fn configure_output_dropdown_factory(dropdown: &gtk::DropDown) {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_halign(gtk::Align::Fill);
        label.set_hexpand(true);
        label.set_width_request(1);
        label.set_max_width_chars(24);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(label) = item
            .child()
            .and_then(|child| child.downcast::<gtk::Label>().ok())
        else {
            return;
        };
        let Some(value) = item
            .item()
            .and_then(|value| value.downcast::<gtk::StringObject>().ok())
        else {
            return;
        };
        label.set_text(&value.string());
    });
    dropdown.set_factory(Some(&factory));
}

fn refresh_audio_output_dropdown(
    dropdown: &gtk::DropDown,
    shell: &Rc<Shell>,
    options: &Rc<RefCell<AudioOutputOptions>>,
    selected: &Rc<RefCell<Option<String>>>,
    syncing: &Rc<Cell<bool>>,
) {
    let selected_id = selected.borrow().clone();
    let mut shown = playback_output_options(&shell.player_ui.controls.audio_outputs.borrow());
    // A selected device that is away stays the selection.
    let selected_index = audio_output_index(&shown, selected_id.as_deref()).unwrap_or_else(|| {
        shown.push((selected_id, tr("Unavailable output")));
        shown.len() - 1
    });
    let titles = shown
        .iter()
        .map(|(_, title)| title.as_str())
        .collect::<Vec<_>>();
    let model = gtk::StringList::new(&titles);

    syncing.set(true);
    dropdown.set_model(Some(&model));
    dropdown.set_selected(selected_index as u32);
    dropdown.set_tooltip_text(shown.get(selected_index).map(|(_, title)| title.as_str()));
    syncing.set(false);
    *options.borrow_mut() = shown;
}

fn request_audio_output_refresh(shell: &Rc<Shell>) {
    if *shell
        .player_ui
        .controls
        .audio_output_refresh_running
        .borrow()
    {
        return;
    }
    if shell
        .player_ui
        .controls
        .audio_output_refreshed_at
        .get()
        .is_some_and(|refreshed_at| refreshed_at.elapsed() < AUDIO_OUTPUT_REFRESH_INTERVAL)
    {
        return;
    }
    shell
        .player_ui
        .controls
        .audio_output_refresh_running
        .send_replace(true);

    let transport = shell.products.playback.clone();
    let refresh = shell
        .products
        .runtime
        .spawn_blocking(move || transport.available_audio_outputs());

    let shell = Rc::downgrade(shell);
    gtk::glib::spawn_future_local(async move {
        let result = refresh.await;
        let Some(shell) = shell.upgrade() else { return };
        if let Ok(outputs) = result {
            shell.player_ui.controls.audio_outputs.replace(outputs);
        }
        shell
            .player_ui
            .controls
            .audio_output_refreshed_at
            .set(Some(Instant::now()));
        shell
            .player_ui
            .controls
            .audio_output_refresh_running
            .send_replace(false);
    });
}

fn watch_audio_output_dropdown_refresh(
    shell: &Rc<Shell>,
    dropdown: &gtk::DropDown,
    options: Rc<RefCell<AudioOutputOptions>>,
    selected: Rc<RefCell<Option<String>>>,
    syncing: Rc<Cell<bool>>,
) {
    let mut refresh = shell
        .player_ui
        .controls
        .audio_output_refresh_running
        .subscribe();
    if !*refresh.borrow() {
        return;
    }
    let weak_dropdown = dropdown.downgrade();
    let shell = Rc::downgrade(shell);
    let task = gtk::glib::spawn_future_local(async move {
        if refresh.wait_for(|running| !running).await.is_err() {
            return;
        }
        if let (Some(dropdown), Some(shell)) = (weak_dropdown.upgrade(), shell.upgrade()) {
            refresh_audio_output_dropdown(&dropdown, &shell, &options, &selected, &syncing);
        }
    });
    let _ = dropdown.add_weak_ref_notify_local(move || task.abort());
}

/// System default, then the listed devices.
pub(crate) fn playback_output_options(discovered: &[AudioOutput]) -> AudioOutputOptions {
    let mut outputs = vec![(None, tr("System default"))];
    outputs.extend(
        discovered
            .iter()
            .map(|output| (Some(output.id.clone()), output.name.clone())),
    );
    outputs
}

/// The Bit-perfect row beside an output choice: the selected output's switch, under its title the
/// check of it while one runs or why it failed, and while it is on what the playing stream gets;
/// or that a device must be chosen first. It follows `choice`, which shows whenever the row may:
/// a hidden row is never mapped.
pub fn bind_bit_perfect_row(
    shell: &Rc<Shell>,
    choice: &impl IsA<gtk::Widget>,
    row: &adw::ActionRow,
    switch: &gtk::Switch,
) {
    let syncing = Rc::new(Cell::new(false));
    let show = {
        let shell = Rc::downgrade(shell);
        let row = row.downgrade();
        let switch = switch.downgrade();
        let syncing = Rc::clone(&syncing);
        Rc::new(move |playback: &PlaybackSettings| {
            let (Some(shell), Some(row), Some(switch)) =
                (shell.upgrade(), row.upgrade(), switch.upgrade())
            else {
                return;
            };
            let outputs = shell.player_ui.controls.audio_outputs.borrow().clone();
            let choice = bit_perfect_choice(playback, &outputs);
            row.set_visible(choice != BitPerfectChoice::Hidden);
            let switchable = matches!(
                choice,
                BitPerfectChoice::NotSetUp | BitPerfectChoice::Off | BitPerfectChoice::On
            );
            switch.set_visible(switchable);
            syncing.set(true);
            switch.set_active(choice == BitPerfectChoice::On);
            syncing.set(false);
            let selected = playback.audio_output.as_deref();
            let view = selected.filter(|_| switchable).and_then(|selected| {
                shell
                    .products
                    .playback
                    .bit_perfect_outputs(outputs)
                    .into_iter()
                    .find(|view| view.output == selected)
            });
            let line = if choice == BitPerfectChoice::ChooseDevice {
                Some(presentation::VerdictLine {
                    label: tr("Choose a device for bit-perfect playback"),
                    tone: presentation::VerdictTone::Plain,
                    detail: None,
                })
            } else {
                let current = shell.player_ui.selected_playback();
                presentation::bit_perfect_row_line(
                    view.as_ref(),
                    current
                        .as_ref()
                        .and_then(|view| view.transport.current.as_ref()),
                )
            };
            // The status takes the theme's success color while every sample arrives unchanged,
            // and its warning color while they change.
            let tone = line.as_ref().map(|line| line.tone);
            for (class, shown) in [
                (
                    "bit-perfect-unchanged",
                    presentation::VerdictTone::Unchanged,
                ),
                ("bit-perfect-altered", presentation::VerdictTone::Altered),
            ] {
                if tone == Some(shown) {
                    row.add_css_class(class);
                } else {
                    row.remove_css_class(class);
                }
            }
            row.set_subtitle(&line.map(|line| line.text()).unwrap_or_default());
        })
    };
    let settings_show = Rc::clone(&show);
    shell
        .settings
        .refresh_while_mapped(choice, move |settings| settings_show(&settings.playback));
    // The listing says which outputs can be held, the check how it goes, and the playing stream
    // what it gets.
    let refresh = {
        let shell = Rc::downgrade(shell);
        move || {
            if let Some(shell) = shell.upgrade() {
                let playback = shell.settings.current.borrow().playback.clone();
                show(&playback);
            }
        }
    };
    let controls = &shell.player_ui.controls;
    let listed = controls.audio_output_refresh_running.subscribe();
    let listed_refresh = refresh.clone();
    follow_while_mapped(choice, move || listed.clone(), move |_| listed_refresh());
    let checked = controls.output_check.subscribe();
    let checked_refresh = refresh.clone();
    follow_while_mapped(choice, move || checked.clone(), move |_| checked_refresh());
    let setting_up = controls.output_setup.subscribe();
    follow_while_mapped(choice, move || setting_up.clone(), move |_| refresh());
    let weak = Rc::downgrade(shell);
    switch.connect_active_notify(move |switch| {
        if syncing.get() {
            return;
        }
        let Some(shell) = weak.upgrade() else { return };
        let playback = shell.settings.current.borrow().playback.clone();
        let Some(output) = playback.audio_output.clone() else {
            return;
        };
        let on = switch.is_active();
        // An output never checked is checked first and turns on once that passes: the switch
        // shows the saved state until then.
        if on
            && bit_perfect_choice(&playback, &shell.player_ui.controls.audio_outputs.borrow())
                == BitPerfectChoice::NotSetUp
        {
            syncing.set(true);
            switch.set_active(false);
            syncing.set(false);
        }
        shell.products.playback.set_bit_perfect(output, on);
    });
}

fn audio_output_index(
    outputs: &[(Option<String>, String)],
    selected: Option<&str>,
) -> Option<usize> {
    outputs.iter().position(|(id, _)| id.as_deref() == selected)
}

fn adjacent_audio_output_index(
    output_count: usize,
    current: usize,
    direction: isize,
) -> Option<usize> {
    (output_count >= 2)
        .then(|| (current as isize + direction).rem_euclid(output_count as isize) as usize)
}

#[cfg(test)]
mod tests {
    use super::{adjacent_audio_output_index, audio_output_index, playback_output_options};

    #[test]
    fn unavailable_selected_output_does_not_mark_system_default_active() {
        let outputs = playback_output_options(&[]);

        assert_eq!(audio_output_index(&outputs, None), Some(0));
        assert_eq!(audio_output_index(&outputs, Some("gst-device:gone")), None);
    }

    #[test]
    fn audio_output_cycle_wraps_in_both_directions() {
        assert_eq!(adjacent_audio_output_index(3, 0, -1), Some(2));
        assert_eq!(adjacent_audio_output_index(3, 2, 1), Some(0));
        assert_eq!(adjacent_audio_output_index(1, 0, 1), None);
    }
}
