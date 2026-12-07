//! The Set up / Check of an output for bit-perfect playback: the player plays a quiet tone
//! through the output in place of what played, outside the queue, so it records no listen. The
//! output stays with Rufin throughout, and what played loads again where it paused.

use playback::{
    AudioOutput, BitPerfectOptions, BitPerfectOutputView, HeldOutput, OutputSetupFacts,
    OutputSetupStep, OutputSetupView, OutputVerdict, PlaybackProjection,
};

use super::PlaybackOwner;
use crate::settings::presentation;

#[derive(Default)]
pub(super) struct OutputCheck {
    view: Option<OutputSetupView>,
    held: Option<HeldOutput>,
    /// Its tone plays, from the start until the check ends.
    running: bool,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    /// Plays a quiet tone through the output of `options`, held for bit-perfect playback and
    /// playing as they say, to show what it takes and how it plays; once the tone ends, what it
    /// learned is saved. What plays pauses.
    pub fn check_output(&self, options: BitPerfectOptions) {
        self.start_output_check(options, false);
    }

    /// Turns bit-perfect playback on or off for `output`. An output not set up yet is checked
    /// first, with its saved options or the defaults, and turned on once its check passes.
    pub fn set_bit_perfect(&self, output: String, on: bool) {
        let playback = self.settings.load().ui.playback.clone();
        if on && !playback.bit_perfect_set_up(&output) {
            self.start_output_check(playback.bit_perfect_options(&output), true);
            return;
        }
        if let Err(error) = self.settings.update(|stored| {
            stored.ui.playback.turn_bit_perfect(&output, on);
            Ok(())
        }) {
            tracing::warn!(%error, "could not change bit-perfect playback");
        }
    }

    /// Saves how an output plays held. Another mode plays other rates, so changing it checks the
    /// output again in it, which saves the options once it passes.
    pub fn save_bit_perfect_options(&self, mut options: BitPerfectOptions) {
        let saved = self
            .settings
            .load()
            .ui
            .playback
            .bit_perfect_options(&options.output);
        if options.full_mode != saved.full_mode {
            self.check_output(options);
            return;
        }
        options.checked = saved.checked;
        if let Err(error) = self.settings.update(|stored| {
            stored.ui.playback.save_bit_perfect_options(options);
            Ok(())
        }) {
            tracing::warn!(%error, "could not save how the output plays");
        }
    }

    /// Each of `outputs` Rufin can hold, as the bit-perfect settings show it. The output played to
    /// held stays, so it can be turned off: one Rufin can't hold now says why, and one that's
    /// gone shows as unavailable.
    pub fn bit_perfect_outputs(&self, outputs: Vec<AudioOutput>) -> Vec<BitPerfectOutputView> {
        let settings = self.settings.load();
        let playback = &settings.ui.playback;
        let (setup, running) = {
            let check = self.output_check.lock().unwrap_or_else(|p| p.into_inner());
            (check.view.clone(), check.running)
        };
        let held = playback
            .audio_output
            .as_ref()
            .filter(|_| playback.bit_perfect());
        let mut outputs = outputs
            .into_iter()
            .filter(|output| output.holdable || held == Some(&output.id))
            .collect::<Vec<_>>();
        if let Some(held) = held.filter(|held| outputs.iter().all(|output| output.id != **held)) {
            outputs.push(AudioOutput {
                id: held.clone(),
                name: localization::tr("Unavailable output"),
                holdable: true,
            });
        }
        outputs
            .into_iter()
            .map(|output| {
                let options = playback.bit_perfect_options(&output.id);
                let step = setup
                    .as_ref()
                    .filter(|view| view.output == output.id)
                    .map(|view| &view.step);
                let checking = running && step.is_some();
                // What this session's check found, else what the last one saved.
                let found = match step {
                    Some(OutputSetupStep::Checked { facts }) => Some(facts.clone()),
                    _ => options.checked.as_ref().map(|held| facts(held, None)),
                };
                let full_mode = found
                    .as_ref()
                    .and_then(|found| found.full_mode)
                    .filter(|_| !playback.full_mode_blocked);
                let unheld = !output.holdable && !checking;
                BitPerfectOutputView {
                    on: playback.bit_perfect_outputs.contains(&output.id),
                    status: if unheld {
                        presentation::unheld_output_text()
                    } else {
                        presentation::bit_perfect_status(&options, step, checking)
                    },
                    checking,
                    failed: unheld || matches!(step, Some(OutputSetupStep::Failed { .. })),
                    result: found.as_ref().and_then(|found| found.result.clone()),
                    rates: found
                        .as_ref()
                        .map(|found| found.rates.clone())
                        .unwrap_or_default(),
                    full_mode,
                    asks_receiver: found.as_ref().is_some_and(|found| found.asks_receiver),
                    receiver_decodes: found
                        .as_ref()
                        .map(|found| found.receiver_codecs.clone())
                        .unwrap_or_default(),
                    volume: found.map(|found| found.volume),
                    options,
                    output: output.id,
                    name: output.name,
                }
            })
            .collect()
    }
}

impl PlaybackOwner {
    fn start_output_check(&self, options: BitPerfectOptions, turn_on: bool) {
        self.stop_preview();
        tracing::info!(?options, "checking an output for bit-perfect playback");
        {
            let mut check = self.output_check.lock().unwrap_or_else(|p| p.into_inner());
            check.held = None;
            check.running = true;
            check.view = Some(OutputSetupView {
                output: options.output.clone(),
                step: OutputSetupStep::Checking,
            });
        }
        self.publish_output_setup();
        match self.active() {
            Some(active) => {
                let _ = active.command(super::state::Command::CheckOutput { options, turn_on });
            }
            None => self.output_check_failed("Rufin's player isn't running".to_owned()),
        }
    }

    /// The check passed: what it learned is kept with the output's options, which it turns on
    /// where it was asked to.
    pub(super) fn output_check_passed(&self, options: BitPerfectOptions, turn_on: bool) {
        let result = self.settings.update(|stored| {
            let output = options.output.clone();
            stored.ui.playback.save_bit_perfect_options(options);
            if turn_on {
                stored.ui.playback.turn_bit_perfect(&output, true);
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not save what the output check learned");
        }
    }

    /// The check ended, passed or not: what it found stays shown.
    pub(super) fn output_check_ended(&self) {
        self.update_output_check(|check| {
            check.running = false;
            Some(())
        });
    }

    pub(super) fn output_setup(&self) -> Option<OutputSetupView> {
        self.output_check
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .view
            .clone()
    }

    /// Stops showing the check, which the queue played over.
    pub(super) fn close_output_check(&self) {
        let shown = {
            let mut check = self.output_check.lock().unwrap_or_else(|p| p.into_inner());
            check.held = None;
            check.running = false;
            check.view.take().is_some()
        };
        if shown {
            tracing::info!("ended the output check");
            self.publish_output_setup();
        }
    }

    /// The output the tone plays to is held: what it takes and how it plays.
    pub(super) fn output_check_held(&self, mut held: HeldOutput) {
        // A device that can't change mode here is offered none.
        if self.settings.load().ui.playback.full_mode_blocked {
            held.full_mode = None;
        }
        self.update_output_check(|check| {
            check.view.as_mut()?.step = OutputSetupStep::Checked {
                facts: facts(&held, None),
            };
            check.held = Some(held);
            Some(())
        });
    }

    /// How the tone reached the output.
    pub(super) fn output_check_result(&self, verdict: OutputVerdict) {
        self.update_output_check(|check| {
            let facts = facts(
                check.held.as_ref()?,
                Some(presentation::verdict_text(&verdict)),
            );
            check.view.as_mut()?.step = OutputSetupStep::Checked { facts };
            Some(())
        });
    }

    /// Why the tone can't play.
    pub(super) fn output_check_failed(&self, reason: String) {
        self.update_output_check(|check| {
            check.view.as_mut()?.step = OutputSetupStep::Failed { reason };
            Some(())
        });
    }

    fn update_output_check(&self, update: impl FnOnce(&mut OutputCheck) -> Option<()>) {
        let changed = update(&mut self.output_check.lock().unwrap_or_else(|p| p.into_inner()));
        if changed.is_some() {
            self.publish_output_setup();
        }
    }

    /// This phone keeps USB outputs from switching to their full mode: none is offered or asked
    /// for here again.
    pub(super) fn block_full_mode(&self) {
        let result = self.settings.update(|stored| {
            stored.ui.playback.full_mode_blocked = true;
            for options in &mut stored.ui.playback.bit_perfect_options {
                options.full_mode = false;
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not remember that outputs can't change mode here");
        }
    }

    /// Shows the check on the playback view every client follows.
    fn publish_output_setup(&self) {
        if let Some(view) = self.updates.current() {
            let mut view = (*view).clone();
            view.controls.output_setup = self.output_setup();
            self.updates.publish(PlaybackProjection {
                view,
                notices: Vec::new(),
            });
        }
    }
}

fn facts(held: &HeldOutput, result: Option<String>) -> OutputSetupFacts {
    let mut rates = held
        .tuples
        .iter()
        .map(|tuple| tuple.rate)
        .collect::<Vec<_>>();
    rates.sort_unstable();
    rates.dedup();
    OutputSetupFacts {
        offers: presentation::output_offers(&held.tuples),
        result,
        holding: presentation::output_holding_text(),
        volume: presentation::held_volume_text(held.own_volume),
        rates,
        receiver_codecs: held.receiver_codecs.clone(),
        asks_receiver: held.asks_receiver,
        full_mode: held.full_mode,
    }
}

/// A quiet two-second 440 Hz tone in CD format, written to the cache once; its URI.
pub(super) fn check_tone() -> Result<String, String> {
    const RATE: u32 = 44_100;
    const FRAMES: u32 = RATE * 2;
    let path = crate::paths::project_cache_dir()
        .ok_or("Rufin has no cache folder for the check's tone")?
        .join("bit-perfect-check.wav");
    if !path.exists() {
        let data = FRAMES * 4;
        let mut wav = Vec::with_capacity(44 + data as usize);
        for part in [
            &b"RIFF"[..],
            &(36 + data).to_le_bytes(),
            b"WAVEfmt ",
            &16_u32.to_le_bytes(),
            &1_u16.to_le_bytes(),
            &2_u16.to_le_bytes(),
            &RATE.to_le_bytes(),
            &(RATE * 4).to_le_bytes(),
            &4_u16.to_le_bytes(),
            &16_u16.to_le_bytes(),
            b"data",
            &data.to_le_bytes(),
        ] {
            wav.extend_from_slice(part);
        }
        // -30 dBFS, faded in and out over 50 ms.
        let fade = RATE / 20;
        for frame in 0..FRAMES {
            let edge = frame.min(FRAMES - 1 - frame).min(fade) as f64 / fade as f64;
            let phase = std::f64::consts::TAU * 440.0 * f64::from(frame) / f64::from(RATE);
            let sample = (phase.sin() * edge * 32_767.0 * 0.031_6).round() as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::create_dir_all(path.parent().expect("cache file"))
            .and_then(|()| std::fs::write(&path, wav))
            .map_err(|error| error.to_string())?;
    }
    Ok(url::Url::from_file_path(&path)
        .map(String::from)
        .unwrap_or_else(|()| path.display().to_string()))
}
