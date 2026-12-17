//! Equalizer editing, presets and output assignments owned by playback.
use super::{PlaybackError, PlaybackOwner, PlaybackStoreWork};
use audio_processing::effects::{
    BandLayout, EqProfile, Filter, FilterKind, FilterWidth, ProcessingConfig,
};
use playback::{PlaybackOutput, ProcessingRequest};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{oneshot, watch};

mod autoeq;
pub use autoeq::AutoEqHeadphone;

const CLASSIC: &[f64] = &[
    60., 170., 310., 600., 1000., 3000., 6000., 12000., 14000., 16000.,
];
const EIGHTEEN: &[f64] = &[
    31., 63., 87., 125., 175., 250., 350., 500., 700., 1000., 1400., 2000., 2800., 4000., 5600.,
    8000., 11200., 16000.,
];
const THIRTY_ONE: &[f64] = &[
    20., 25., 31.5, 40., 50., 63., 80., 100., 125., 160., 200., 250., 315., 400., 500., 630., 800.,
    1000., 1250., 1600., 2000., 2500., 3150., 4000., 5000., 6300., 8000., 10000., 12500., 16000.,
    20000.,
];
const BUILTINS: &[(&str, &str, [f64; 10])] = &[
    ("flat", "Flat", [0.; 10]),
    (
        "classical",
        "Classical",
        [0., 0., 0., 0., 0., 0., -7.2, -7.2, -7.2, -9.6],
    ),
    (
        "club",
        "Club",
        [0., 0., 3.2, 5.6, 5.6, 5.6, 3.2, 0., 0., 0.],
    ),
    (
        "dance",
        "Dance",
        [9.6, 7.2, 2.4, 0., 0., -5.6, -7.2, -7.2, 0., 0.],
    ),
    (
        "full-bass",
        "Full Bass",
        [9.6, 9.6, 9.6, 5.6, 1.6, -4., -8., -10.4, -11.2, -11.2],
    ),
    (
        "full-treble",
        "Full Treble",
        [-9.6, -9.6, -9.6, -4., 2.4, 11.2, 12., 12., 12., 12.],
    ),
    (
        "full-bass-treble",
        "Full Bass & Treble",
        [7.2, 5.6, 0., -7.2, -4.8, 1.6, 8., 11.2, 12., 12.],
    ),
    (
        "headphones",
        "Laptop/Headphones",
        [4.8, 11.2, 5.6, -3.2, -2.4, 1.6, 4.8, 9.6, 12., 12.],
    ),
    (
        "rock",
        "Rock",
        [8., 4.8, -5.6, -8., -3.2, 4., 8.8, 11.2, 11.2, 11.2],
    ),
    (
        "pop",
        "Pop",
        [-1.6, 4.8, 7.2, 8., 5.6, 0., -2.4, -2.4, -1.6, -1.6],
    ),
    (
        "techno",
        "Techno",
        [8., 5.6, 0., -5.6, -4.8, 0., 8., 9.6, 9.6, 8.8],
    ),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum EqCastFormat {
    #[default]
    Mp3,
    Flac,
}
impl EqCastFormat {
    fn encoding(self) -> library::AudioEncoding {
        match self {
            Self::Mp3 => library::AudioEncoding::mp3(),
            Self::Flac => library::AudioEncoding {
                codec: library::AudioCodec::Flac,
                bitrate_kbps: None,
                channels: library::AudioChannels::Preserve,
            },
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum EqPresetFormat {
    Json,
    Apo,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum EqEdit {
    Enabled {
        value: bool,
    },
    BandGain {
        index: u32,
        value: f64,
    },
    /// Every band's gain back to 0 dB, in either layout.
    Flatten,
    BandFrequency {
        index: u32,
        value: f64,
    },
    BandWidth {
        index: u32,
        value: FilterWidth,
    },
    BandWidthUnit {
        index: u32,
        q: bool,
    },
    BandKind {
        index: u32,
        value: FilterKind,
    },
    BandEnabled {
        index: u32,
        value: bool,
    },
    AddBand,
    RemoveBand {
        index: u32,
    },
    Layout {
        value: BandLayout,
    },
    Preamp {
        value: f64,
    },
    AutomaticPreamp {
        value: bool,
    },
    /// A manual preamp low enough that what went over full scale since the equalizer last
    /// changed stays under it.
    LowerPreamp,
    Bass {
        value: f64,
    },
    Treble {
        value: f64,
    },
    Crossfeed {
        value: bool,
    },
    Balance {
        value: f64,
    },
    Mono {
        value: bool,
    },
    CastFormat {
        value: EqCastFormat,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct EqPresetSummary {
    pub id: String,
    pub name: String,
    pub builtin: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedPreset {
    pub id: String,
    pub name: String,
    pub profile: EqProfile,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqDraft {
    pub profile: EqProfile,
    /// Preset the draft was edited from, including read-only built-ins.
    pub save_target: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputEq {
    pub enabled: bool,
    pub selection: Option<String>,
    pub draft: EqDraft,
    pub crossfeed: bool,
    pub balance: f64,
    pub mono: bool,
    pub cast_format: EqCastFormat,
}
impl Default for OutputEq {
    fn default() -> Self {
        Self {
            enabled: false,
            selection: Some("flat".into()),
            draft: EqDraft {
                profile: template(BandLayout::Classic10),
                save_target: None,
            },
            crossfeed: false,
            balance: 0.,
            mono: false,
            cast_format: EqCastFormat::Mp3,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqualizerPreferences {
    pub default_output: OutputEq,
    pub outputs: BTreeMap<String, OutputEq>,
    pub presets: Vec<SavedPreset>,
    /// Outputs whose AutoEQ offer was turned down.
    pub autoeq_dismissed: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct EqView {
    pub output: String,
    pub enabled: bool,
    pub profile: EqProfile,
    pub preset_id: Option<String>,
    pub save_target: Option<String>,
    pub name: String,
    pub preset_builtin: bool,
    pub modified: bool,
    pub assigned: bool,
    pub crossfeed: bool,
    pub balance: f64,
    pub mono: bool,
    pub cast: bool,
    /// Why the equalizer and effects can't change the output's sound; None while they can.
    pub unavailable: Option<String>,
    pub pending: bool,
    pub cast_format: EqCastFormat,
    pub sample_rate: Option<u32>,
    pub preamp_db: f64,
    pub peak_db: Vec<f64>,
    /// How far the processed audio went over full scale since the equalizer last changed,
    /// while the equalizer plays and a lower preamp can take that back.
    pub clipped_db: Option<f64>,
    pub spectrum_db: Vec<f64>,
    pub error: Option<String>,
    /// The output device's name, while AutoEQ has headphones named like it and the output
    /// has no equalizer of its own yet.
    pub autoeq_offer: Option<String>,
}
#[derive(Default)]
struct ExecutionFacts {
    config: Option<ProcessingConfig>,
    sample_rate: Option<u32>,
    preamp_db: f64,
    peak_db: Vec<f64>,
    /// The highest peak over 0 dBFS since the applied processing last changed.
    clipped_db: f64,
    spectrum_db: Vec<f64>,
    error: Option<String>,
}
struct Observer {
    id: u64,
    output: String,
    sender: watch::Sender<EqView>,
    meter: bool,
    spectrum: bool,
}
pub(super) struct EqualizerState {
    pub preferences: EqualizerPreferences,
    current_output: String,
    local_device: Option<String>,
    observed_route: Option<String>,
    observed_name: Option<String>,
    /// The device the system plays to while no output is chosen, so each device the default
    /// output moves to keeps its own equalizer.
    default_device: Option<String>,
    /// The output last looked up in AutoEQ, with its device name when AutoEQ knows it.
    autoeq_offer: Option<(String, Option<String>)>,
    processing: BTreeMap<String, watch::Sender<ProcessingRequest>>,
    observers: Vec<Observer>,
    next_observer: u64,
    facts: BTreeMap<String, ExecutionFacts>,
    write_error: Option<String>,
}
impl EqualizerState {
    pub fn new(preferences: EqualizerPreferences, local: Option<&str>) -> Self {
        Self {
            preferences,
            current_output: local_id(local),
            local_device: local.map(str::to_string),
            observed_route: None,
            observed_name: None,
            default_device: None,
            autoeq_offer: None,
            processing: BTreeMap::new(),
            observers: Vec::new(),
            next_observer: 0,
            facts: BTreeMap::new(),
            write_error: None,
        }
    }
    /// The local device the equalizer belongs to: the chosen one, the route Android plays
    /// to, or the system's default device.
    fn device(&self) -> Option<&str> {
        self.local_device
            .as_deref()
            .or(self.observed_route.as_deref())
            .or(self.default_device.as_deref())
    }
    fn resolve(&self, output: &str) -> String {
        if output.is_empty() {
            self.current_output.clone()
        } else {
            output.into()
        }
    }
    fn request(&self, output: &str) -> ProcessingRequest {
        let settings = self.preferences.output(output);
        let (meter, spectrum) = self
            .observers
            .iter()
            .filter(|o| self.resolve(&o.output) == output)
            .fold((false, false), |(m, s), o| (m || o.meter, s || o.spectrum));
        ProcessingRequest {
            output: output.into(),
            local_device: self.local_device.clone(),
            config: self.preferences.config(output),
            meter,
            spectrum,
            cast_encoding: settings.cast_format.encoding(),
        }
    }
    fn submit(&mut self, output: &str, force: bool) {
        if output != self.current_output
            && (self.preferences.outputs.contains_key(output)
                || self.preferences.outputs.contains_key(&self.current_output))
        {
            return;
        }
        let active = self.current_output.clone();
        let output = active.as_str();
        self.processing.retain(|_, sender| !sender.is_closed());
        let request = self.request(output);
        if let Some(sender) = self.processing.get(&backend_key(output)) {
            if force {
                sender.send_replace(request);
            } else {
                sender.send_if_modified(|current| {
                    if current.config == request.config
                        && current.output == request.output
                        && current.local_device == request.local_device
                        && current.meter == request.meter
                        && current.spectrum == request.spectrum
                        && current.cast_encoding == request.cast_encoding
                    {
                        false
                    } else {
                        *current = request;
                        true
                    }
                });
            }
        }
    }
    fn refresh_measurement(&self) {
        for sender in self.processing.values() {
            let output = sender.borrow().output.clone();
            let (meter, spectrum) = self
                .observers
                .iter()
                .filter(|o| self.resolve(&o.output) == output)
                .fold((false, false), |(m, s), o| (m || o.meter, s || o.spectrum));
            sender.send_if_modified(|request| {
                if request.meter == meter && request.spectrum == spectrum {
                    false
                } else {
                    request.meter = meter;
                    request.spectrum = spectrum;
                    true
                }
            });
        }
    }
    fn view(&self, output: &str, settings: &crate::settings::SettingsFile) -> EqView {
        let output = self.resolve(output);
        let entry = self.preferences.output(&output);
        let profile = self.preferences.profile(entry);
        let facts = self.facts.get(&output);
        let preset_id = entry
            .selection
            .as_ref()
            .or(entry.draft.save_target.as_ref());
        let selected = preset_id.and_then(|id| self.preferences.preset(id));
        let preset_builtin = preset_id.is_some_and(|id| builtin(id).is_some());
        let target = preset_id
            .filter(|id| self.preferences.presets.iter().any(|p| &p.id == *id))
            .cloned();
        let saved = target.as_ref().and_then(|id| settings.equalizer_preset(id));
        let modified = if preset_builtin {
            selected.as_ref().is_some_and(|p| p.profile != profile)
        } else if entry.selection.is_some() {
            selected.as_ref() != saved.as_ref()
        } else {
            saved.as_ref().is_none_or(|p| p.profile != profile)
        };
        let cast = output.starts_with("remote:");
        let pending = cast
            && (facts.is_some_and(|f| f.error.is_some())
                || self.processing.get(&backend_key(&output)).is_none_or(|tx| {
                    tx.borrow().config != self.preferences.config(&output)
                        || tx.borrow().cast_encoding != entry.cast_format.encoding()
                }));
        EqView {
            output: output.clone(),
            enabled: entry.enabled,
            profile: profile.clone(),
            preset_id: preset_id.cloned(),
            save_target: target,
            name: selected
                .map(|p| p.name)
                .or_else(|| saved.map(|p| p.name))
                .unwrap_or_else(|| "Custom".into()),
            preset_builtin,
            modified,
            assigned: self.preferences.outputs.contains_key(&output),
            crossfeed: entry.crossfeed,
            balance: entry.balance,
            mono: entry.mono,
            cast,
            unavailable: if !output_available(&output) {
                Some(localization::tr("Equalizer is controlled by the receiver"))
            } else {
                let playback = &settings.load().ui.playback;
                (playback.bit_perfect() && output == local_id(playback.audio_output.as_deref()))
                    .then(|| localization::tr(crate::settings::BIT_PERFECT_PROCESSING_OFF))
            },
            pending,
            cast_format: entry.cast_format,
            sample_rate: facts.and_then(|f| f.sample_rate),
            preamp_db: if profile.automatic_preamp {
                facts.map_or(0., |f| f.preamp_db)
            } else {
                profile.manual_preamp_db
            },
            peak_db: facts.map(|f| f.peak_db.clone()).unwrap_or_default(),
            clipped_db: facts
                .map(|f| f.clipped_db)
                .filter(|clipped| *clipped > 0. && entry.enabled && output_available(&output)),
            spectrum_db: facts.map(|f| f.spectrum_db.clone()).unwrap_or_default(),
            error: self
                .write_error
                .clone()
                .or_else(|| facts.and_then(|f| f.error.clone())),
            autoeq_offer: self
                .autoeq_offer
                .as_ref()
                .filter(|(offered, _)| *offered == output && self.offers_autoeq(&output))
                .and_then(|(_, name)| name.clone()),
        }
    }
    /// A preset's filters and name, with the output's unsaved edits when it is that output's
    /// preset.
    fn preset_profile(&self, output: &str, id: &str) -> Option<(String, EqProfile)> {
        let entry = self.preferences.output(output);
        let preset = self.preferences.preset(id)?;
        let edited = entry
            .selection
            .as_ref()
            .or(entry.draft.save_target.as_ref())
            .is_some_and(|current| current == id);
        let profile = if edited {
            self.preferences.profile(entry)
        } else {
            preset.profile
        };
        Some((preset.name, profile))
    }
    /// An output is offered AutoEQ until it has an equalizer of its own or turned it down.
    fn offers_autoeq(&self, output: &str) -> bool {
        !self.preferences.outputs.contains_key(output)
            && !self.preferences.autoeq_dismissed.contains(output)
    }
    fn publish(&mut self, settings: &crate::settings::SettingsFile) {
        self.observers.retain(|o| o.sender.receiver_count() > 0);
        for observer in &self.observers {
            let view = self.view(&observer.output, settings);
            observer.sender.send_if_modified(|old| {
                if *old == view {
                    false
                } else {
                    *old = view;
                    true
                }
            });
        }
    }
}

fn local_id(device: Option<&str>) -> String {
    format!("local:{}", device.unwrap_or("default"))
}
fn output_id(output: &PlaybackOutput, device: Option<&str>) -> String {
    match output {
        PlaybackOutput::Local => local_id(device),
        // Each stream keeps its own equalizer, as a device of this host does.
        PlaybackOutput::Stream(stream) => local_id(Some(&stream.id)),
        PlaybackOutput::Remote(remote) => format!("remote:{:?}:{}", remote.protocol, remote.id),
    }
}
fn output_available(output: &str) -> bool {
    !output.starts_with("remote:PlexCompanion:") && !output.starts_with("remote:RufinConnect:")
}
fn backend_key(output: &str) -> String {
    if output.starts_with("local:") {
        "local".into()
    } else {
        output.into()
    }
}
fn error(message: impl Into<String>) -> PlaybackError {
    PlaybackError::Message(message.into())
}
fn checked_name(name: &str) -> Result<String, PlaybackError> {
    let name = name.trim();
    if name.is_empty() {
        Err(error("Enter a preset name"))
    } else {
        Ok(name.into())
    }
}
fn identity() -> String {
    format!("preset-{}", super::random_identity())
}

fn slider_gain(gain_db: f64) -> f64 {
    ((gain_db * 10.).round() / 10.).clamp(-24., 12.)
}
pub fn template(layout: BandLayout) -> EqProfile {
    let frequencies = match layout {
        BandLayout::Classic10 => CLASSIC,
        BandLayout::Bands18 => EIGHTEEN,
        BandLayout::Bands31 => THIRTY_ONE,
        BandLayout::Parametric => &[],
    };
    let bands = frequencies
        .iter()
        .enumerate()
        .map(|(i, &frequency)| {
            let width = if layout == BandLayout::Classic10 {
                frequency - if i == 0 { 0. } else { frequencies[i - 1] }
            } else {
                let below = if i == 0 {
                    frequency * frequency / frequencies[1]
                } else {
                    frequencies[i - 1]
                };
                let above = if i + 1 == frequencies.len() {
                    frequency * frequency / frequencies[i - 1]
                } else {
                    frequencies[i + 1]
                };
                (frequency * above).sqrt() - (frequency * below).sqrt()
            };
            Filter {
                kind: FilterKind::Peak,
                frequency_hz: frequency,
                gain_db: 0.,
                width: FilterWidth::Hertz { value: width },
                enabled: true,
            }
        })
        .collect();
    EqProfile {
        layout,
        bands,
        ..Default::default()
    }
}
fn builtin(id: &str) -> Option<SavedPreset> {
    let (id, name, gains) = BUILTINS.iter().find(|(key, _, _)| *key == id)?;
    let mut profile = template(BandLayout::Classic10);
    for (filter, gain) in profile.bands.iter_mut().zip(gains) {
        filter.gain_db = *gain;
    }
    Some(SavedPreset {
        id: (*id).into(),
        name: (*name).into(),
        profile,
    })
}
impl EqualizerPreferences {
    fn preset(&self, id: &str) -> Option<SavedPreset> {
        builtin(id).or_else(|| self.presets.iter().find(|p| p.id == id).cloned())
    }
    fn output(&self, id: &str) -> &OutputEq {
        self.outputs.get(id).unwrap_or(&self.default_output)
    }
    fn output_mut(&mut self, id: &str) -> &mut OutputEq {
        self.outputs.get_mut(id).unwrap_or(&mut self.default_output)
    }
    fn profile(&self, entry: &OutputEq) -> EqProfile {
        entry
            .selection
            .as_deref()
            .and_then(|id| self.preset(id))
            .map(|p| p.profile)
            .unwrap_or_else(|| entry.draft.profile.clone())
    }
    fn config(&self, output: &str) -> ProcessingConfig {
        let entry = self.output(output);
        ProcessingConfig {
            equalizer: entry.enabled.then(|| self.profile(entry)),
            crossfeed: entry.crossfeed,
            balance: entry.balance,
            mono: entry.mono,
        }
    }
    fn begin_edit(&mut self, output: &str) {
        let entry = self.output(output);
        if let Some(id) = entry.selection.clone() {
            let profile = self.profile(entry);
            let save_target = Some(id);
            let entry = self.output_mut(output);
            entry.selection = None;
            entry.draft = EqDraft {
                profile,
                save_target,
            };
        }
    }
    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for p in &self.presets {
            p.profile.validate()?;
            if p.name.trim().is_empty()
                || p.id.is_empty()
                || builtin(&p.id).is_some()
                || !ids.insert(&p.id)
            {
                return Err("Invalid equalizer preset identity".into());
            }
        }
        for entry in std::iter::once(&self.default_output).chain(self.outputs.values()) {
            entry.draft.profile.validate()?;
            if let Some(id) = &entry.selection
                && self.preset(id).is_none()
            {
                return Err("Equalizer preset does not exist".into());
            }
            ProcessingConfig {
                equalizer: None,
                crossfeed: entry.crossfeed,
                balance: entry.balance,
                mono: entry.mono,
            }
            .validate()?;
        }
        Ok(())
    }
    pub(crate) fn from_legacy(raw: &serde_json::Value) -> Self {
        let mut preferences = Self::default();
        let mut profile = template(BandLayout::Classic10);
        profile.automatic_preamp = false;
        let bands = raw.get("bands").and_then(|v| v.as_array());
        for (index, filter) in profile.bands.iter_mut().enumerate() {
            filter.gain_db = bands
                .and_then(|b| b.get(index))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(0.)
                .clamp(-12., 12.);
        }
        let name = raw
            .get("selected_preset")
            .and_then(|v| v.as_str())
            .unwrap_or("Custom");
        let selected = BUILTINS
            .iter()
            .find(|(id, title, _)| {
                *title == name && builtin(id).is_some_and(|p| p.profile == profile)
            })
            .map(|(id, _, _)| (*id).into());
        preferences.default_output.enabled = raw
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        preferences.default_output.selection = selected;
        if preferences.default_output.selection.is_none() {
            let id = identity();
            preferences.presets.push(SavedPreset {
                id: id.clone(),
                name: "Imported custom".into(),
                profile: profile.clone(),
            });
            preferences.default_output.draft = EqDraft {
                profile,
                save_target: Some(id),
            };
        } else {
            preferences.default_output.draft = EqDraft {
                profile,
                save_target: None,
            };
        }
        preferences
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct EqSubscription {
    owner: Weak<PlaybackOwner>,
    id: u64,
    first: AtomicBool,
    receiver: tokio::sync::Mutex<watch::Receiver<EqView>>,
}
#[cfg_attr(feature = "bindings", uniffi::export)]
impl EqSubscription {
    pub async fn next(&self) -> Result<EqView, PlaybackError> {
        let mut rx = self.receiver.lock().await;
        if !self.first.swap(false, Ordering::AcqRel) {
            rx.changed()
                .await
                .map_err(|_| error("Equalizer subscription closed"))?;
        }
        let value = rx.borrow_and_update().clone();
        Ok(value)
    }
    pub fn set_measurement(&self, meter: bool, spectrum: bool) {
        if let Some(owner) = self.owner.upgrade() {
            let mut state = owner.equalizer.lock();
            if let Some(o) = state.observers.iter_mut().find(|o| o.id == self.id) {
                o.meter = meter;
                o.spectrum = spectrum;
            }
            state.refresh_measurement();
        }
    }
}
impl Drop for EqSubscription {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            let mut state = owner.equalizer.lock();
            state.observers.retain(|o| o.id != self.id);
            state.refresh_measurement();
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl PlaybackOwner {
    /// `name` is the route's device name, which AutoEQ offers are matched on.
    pub fn observe_local_output(&self, route: Option<String>, name: Option<String>) {
        let selection = self.output.lock();
        let mut state = self.equalizer.lock();
        state.observed_name = name;
        if state.observed_route == route {
            return;
        }
        state.observed_route = route;
        if !selection.is_local() {
            return;
        }
        let output = output_id(&selection, state.device());
        state.current_output = output.clone();
        state.submit(&output, false);
        state.publish(&self.settings);
        drop(state);
        drop(selection);
        self.look_up_autoeq_offer();
    }
    pub fn equalizer_view(&self, output: String) -> EqView {
        self.equalizer.lock().view(&output, &self.settings)
    }
    pub fn subscribe_equalizer(self: Arc<Self>, output: String) -> Arc<EqSubscription> {
        let mut state = self.equalizer.lock();
        let view = state.view(&output, &self.settings);
        let (sender, receiver) = watch::channel(view);
        let id = state.next_observer;
        state.next_observer += 1;
        state.observers.push(Observer {
            id,
            output,
            sender,
            meter: false,
            spectrum: false,
        });
        drop(state);
        self.look_up_autoeq_offer();
        Arc::new(EqSubscription {
            owner: Arc::downgrade(&self),
            id,
            first: AtomicBool::new(true),
            receiver: tokio::sync::Mutex::new(receiver),
        })
    }
    pub fn equalizer_response(&self, output: String, frequencies: Vec<f64>) -> Vec<f64> {
        let view = self.equalizer_view(output);
        if !view.enabled {
            return vec![0.0; frequencies.len()];
        }
        audio_processing::effects::response_curve_db(
            &view.profile,
            view.sample_rate.unwrap_or(48_000),
            &frequencies,
        )
    }
    pub fn equalizer_presets(&self) -> Vec<EqPresetSummary> {
        let state = self.equalizer.lock();
        BUILTINS
            .iter()
            .map(|(id, name, _)| EqPresetSummary {
                id: (*id).into(),
                name: (*name).into(),
                builtin: true,
            })
            .chain(state.preferences.presets.iter().map(|p| EqPresetSummary {
                id: p.id.clone(),
                name: p.name.clone(),
                builtin: false,
            }))
            .collect()
    }
    pub fn preview_equalizer(&self, output: String, edit: EqEdit) -> Result<(), PlaybackError> {
        let mut state = self.equalizer.lock();
        let output = state.resolve(&output);
        if !output_available(&output) {
            return Err(error("Equalizer is controlled by the receiver"));
        }
        let mut entry = state.preferences.output(&output).clone();
        if let EqEdit::Layout { value } = &edit
            && state.preferences.profile(&entry).layout == *value
        {
            return Ok(());
        }
        let discrete = matches!(edit, EqEdit::Enabled { .. } | EqEdit::CastFormat { .. });
        let is_profile = !matches!(
            edit,
            EqEdit::Enabled { .. }
                | EqEdit::Crossfeed { .. }
                | EqEdit::Balance { .. }
                | EqEdit::Mono { .. }
                | EqEdit::CastFormat { .. }
        );
        if is_profile && entry.selection.is_some() {
            entry.draft = EqDraft {
                profile: state.preferences.profile(&entry),
                save_target: entry.selection.clone(),
            };
            entry.selection = None;
        }
        let facts = state.facts.get(&output);
        let rate = facts.and_then(|facts| facts.sample_rate).unwrap_or(48_000);
        let (applied_preamp_db, clipped_db) =
            facts.map_or((0., 0.), |facts| (facts.preamp_db, facts.clipped_db));
        if matches!(edit, EqEdit::LowerPreamp) && clipped_db <= 0. {
            return Ok(());
        }
        let profile = &mut entry.draft.profile;
        if matches!(
            edit,
            EqEdit::BandFrequency { .. }
                | EqEdit::BandWidth { .. }
                | EqEdit::BandWidthUnit { .. }
                | EqEdit::BandKind { .. }
                | EqEdit::AddBand
                | EqEdit::RemoveBand { .. }
        ) {
            profile.bands = profile.filters(rate);
            profile.layout = BandLayout::Parametric;
        }
        match edit {
            EqEdit::Enabled { value } => entry.enabled = value,
            EqEdit::Crossfeed { value } => entry.crossfeed = value,
            EqEdit::Balance { value } => entry.balance = value,
            EqEdit::Mono { value } => entry.mono = value,
            EqEdit::CastFormat { value } => entry.cast_format = value,
            EqEdit::BandGain { index, value } => band(profile, index)?.gain_db = value,
            EqEdit::Flatten => {
                for band in &mut profile.bands {
                    band.gain_db = 0.;
                }
            }
            EqEdit::BandFrequency { index, value } => {
                band(profile, index)?.frequency_hz = value;
            }
            EqEdit::BandWidth { index, value } => {
                band(profile, index)?.width = value;
            }
            EqEdit::BandWidthUnit { index, q } => {
                let filter = band(profile, index)?;
                filter.width = if q {
                    FilterWidth::Q {
                        value: audio_processing::effects::filter_q(filter, rate).ok_or_else(
                            || error("Cannot convert filter width at this sample rate"),
                        )?,
                    }
                } else {
                    FilterWidth::Hertz {
                        value: audio_processing::effects::native_bandwidth_hz(filter, rate),
                    }
                };
            }
            EqEdit::BandKind { index, value } => band(profile, index)?.kind = value,
            EqEdit::BandEnabled { index, value } => band(profile, index)?.enabled = value,
            EqEdit::AddBand => {
                profile.bands.push(Filter {
                    kind: FilterKind::Peak,
                    frequency_hz: 1000.,
                    gain_db: 0.,
                    width: FilterWidth::Q { value: 1. },
                    enabled: true,
                });
            }
            EqEdit::RemoveBand { index } => {
                band(profile, index)?;
                profile.bands.remove(index as usize);
            }
            EqEdit::Layout { value } => {
                let curve = EqProfile {
                    manual_preamp_db: 0.,
                    automatic_preamp: false,
                    bass_db: 0.,
                    treble_db: 0.,
                    ..profile.clone()
                };
                let mut bands = template(value).bands;
                let centres: Vec<_> = bands.iter().map(|band| band.frequency_hz).collect();
                // Rates below 48 kHz cannot describe the top bands.
                let gains = audio_processing::effects::response_curve_db(
                    &curve,
                    rate.max(48_000),
                    &centres,
                );
                for (band, gain) in bands.iter_mut().zip(gains) {
                    band.gain_db = slider_gain(gain);
                }
                profile.layout = value;
                profile.bands = bands;
            }
            EqEdit::Preamp { value } => {
                profile.manual_preamp_db = value;
                profile.automatic_preamp = false;
            }
            EqEdit::AutomaticPreamp { value } => profile.automatic_preamp = value,
            EqEdit::LowerPreamp => {
                let preamp = if profile.automatic_preamp {
                    applied_preamp_db
                } else {
                    profile.manual_preamp_db
                };
                // Half a decibel under, on the preamp's 0.1 dB steps.
                profile.manual_preamp_db =
                    ((preamp - clipped_db - 0.5) * 10.).floor().max(-360.) / 10.;
                profile.automatic_preamp = false;
            }
            EqEdit::Bass { value } => profile.bass_db = value,
            EqEdit::Treble { value } => profile.treble_db = value,
        }
        entry.draft.profile.validate().map_err(error)?;
        ProcessingConfig {
            equalizer: None,
            crossfeed: entry.crossfeed,
            balance: entry.balance,
            mono: entry.mono,
        }
        .validate()
        .map_err(error)?;
        *state.preferences.output_mut(&output) = entry;
        if !state.current_output.starts_with("remote:") || discrete {
            state.submit(&output, false);
        }
        state.publish(&self.settings);
        Ok(())
    }
    pub async fn commit_equalizer(&self, output: String) -> Result<(), PlaybackError> {
        let receiver = {
            let mut state = self.equalizer.lock();
            let _ = state.resolve(&output);
            self.queue_equalizer_write(&mut state)?
        };
        receiver
            .await
            .map_err(|_| error("Equalizer save stopped"))?
            .map_err(error)
    }
    pub async fn select_equalizer_preset(
        &self,
        output: String,
        preset: Option<String>,
    ) -> Result<(), PlaybackError> {
        let done = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            if let Some(id) = &preset
                && state.preferences.preset(id).is_none()
            {
                return Err(error("Preset does not exist"));
            }
            state.preferences.output_mut(&output).selection = preset;
            state.submit(&output, false);
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    pub async fn save_equalizer_preset(
        &self,
        output: String,
        name: Option<String>,
    ) -> Result<String, PlaybackError> {
        let name = name.map(|name| checked_name(&name)).transpose()?;
        let (id, done) = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            let active = state.current_output.clone();
            let previous_processing = state.preferences.config(&active);
            state.preferences.begin_edit(&output);
            let draft = state.preferences.output(&output).draft.clone();
            let id = match draft.save_target.filter(|id| builtin(id).is_none()) {
                Some(id) => {
                    let p = state
                        .preferences
                        .presets
                        .iter_mut()
                        .find(|p| p.id == id)
                        .ok_or_else(|| error("Preset does not exist"))?;
                    p.profile = draft.profile;
                    if let Some(name) = name {
                        p.name = checked_name(&name)?;
                    }
                    id
                }
                None => {
                    let id = identity();
                    let name = checked_name(name.as_deref().unwrap_or("Custom"))?;
                    state.preferences.presets.push(SavedPreset {
                        id: id.clone(),
                        name,
                        profile: draft.profile,
                    });
                    id
                }
            };
            state.preferences.output_mut(&output).draft.save_target = Some(id.clone());
            state.preferences.output_mut(&output).selection = Some(id.clone());
            if previous_processing != state.preferences.config(&active) {
                state.submit(&active, false);
            }
            state.publish(&self.settings);
            let done = self.queue_equalizer_write(&mut state)?;
            (id, done)
        };
        await_write(done).await?;
        Ok(id)
    }
    /// Copies the preset `id`, with `output`'s unsaved edits when it is that output's preset,
    /// and chooses the copy for `output`.
    pub async fn duplicate_equalizer_preset(
        &self,
        output: String,
        id: String,
        name: String,
    ) -> Result<String, PlaybackError> {
        let name = checked_name(&name)?;
        let (id, done) = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            let (_, profile) = state
                .preset_profile(&output, &id)
                .ok_or_else(|| error("Choose a preset"))?;
            let id = identity();
            state.preferences.presets.push(SavedPreset {
                id: id.clone(),
                name,
                profile,
            });
            state.preferences.output_mut(&output).selection = Some(id.clone());
            state.publish(&self.settings);
            let done = self.queue_equalizer_write(&mut state)?;
            (id, done)
        };
        await_write(done).await?;
        Ok(id)
    }
    pub async fn rename_equalizer_preset(
        &self,
        id: String,
        name: String,
    ) -> Result<(), PlaybackError> {
        let name = checked_name(&name)?;
        let done = {
            let mut state = self.equalizer.lock();
            state
                .preferences
                .presets
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| error("Choose a custom preset"))?
                .name = name;
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    pub async fn delete_equalizer_preset(&self, id: String) -> Result<(), PlaybackError> {
        let done = {
            let mut state = self.equalizer.lock();
            let preset = state
                .preferences
                .presets
                .iter()
                .find(|p| p.id == id)
                .cloned()
                .ok_or_else(|| error("Choose a custom preset"))?;
            let prefs = &mut state.preferences;
            for entry in
                std::iter::once(&mut prefs.default_output).chain(prefs.outputs.values_mut())
            {
                if entry.selection.as_deref() == Some(&id) {
                    entry.selection = None;
                    entry.draft.profile = preset.profile.clone();
                    entry.draft.save_target = None;
                }
                if entry.draft.save_target.as_deref() == Some(&id) {
                    entry.draft.save_target = None;
                }
            }
            prefs.presets.retain(|p| p.id != id);
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    pub async fn assign_equalizer(
        &self,
        output: String,
        assigned: bool,
    ) -> Result<(), PlaybackError> {
        let done = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            if assigned {
                let entry = state.preferences.default_output.clone();
                state
                    .preferences
                    .outputs
                    .entry(output.clone())
                    .or_insert(entry);
            } else {
                state.preferences.outputs.remove(&output);
            }
            state.submit(&output, false);
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    pub fn apply_equalizer(&self, output: String) -> Result<(), PlaybackError> {
        let mut state = self.equalizer.lock();
        let output = state.resolve(&output);
        if let Some(f) = state.facts.get_mut(&output) {
            f.error = None;
        }
        state.submit(&output, true);
        state.publish(&self.settings);
        Ok(())
    }
    pub async fn import_equalizer(
        &self,
        output: String,
        text: String,
        format: EqPresetFormat,
    ) -> Result<String, PlaybackError> {
        let (name, profile) = parse_preset(&text, format).map_err(error)?;
        self.add_imported(output, name, profile, false).await
    }
    pub async fn search_autoeq(
        &self,
        query: String,
    ) -> Result<Vec<AutoEqHeadphone>, PlaybackError> {
        autoeq::search(&query, self.settings.load().ui.private())
            .await
            .map_err(error)
    }
    /// Saves the headphone's AutoEQ profile as a preset and turns it on for `output`, which
    /// keeps it from then on.
    pub async fn apply_autoeq(
        &self,
        output: String,
        headphone: AutoEqHeadphone,
    ) -> Result<String, PlaybackError> {
        let text = autoeq::profile(&headphone, self.settings.load().ui.private())
            .await
            .map_err(error)?;
        let (_, profile) = parse_preset(&text, EqPresetFormat::Apo).map_err(error)?;
        self.add_imported(output, headphone.name, profile, true)
            .await
    }
    pub async fn dismiss_autoeq(&self, output: String) -> Result<(), PlaybackError> {
        let done = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            state.preferences.autoeq_dismissed.insert(output);
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    /// The preset `id` as a file, with `output`'s unsaved edits when it is that output's preset.
    pub fn export_equalizer(
        &self,
        output: String,
        id: String,
        format: EqPresetFormat,
    ) -> Result<String, PlaybackError> {
        let view = self.equalizer_view(output);
        let (name, profile) = {
            let state = self.equalizer.lock();
            state
                .preset_profile(&view.output, &id)
                .ok_or_else(|| error("Choose a preset"))?
        };
        match format {
            EqPresetFormat::Json => serde_json::to_string_pretty(&PresetDocument {
                version: 1,
                name,
                profile,
            })
            .map_err(|e| error(e.to_string())),
            EqPresetFormat::Apo => {
                export_apo(&profile, view.sample_rate.unwrap_or(48000)).map_err(error)
            }
        }
    }
}
impl PlaybackOwner {
    /// `own` gives the output its own equalizer, turned on, before the preset is chosen.
    async fn add_imported(
        &self,
        output: String,
        name: String,
        profile: EqProfile,
        own: bool,
    ) -> Result<String, PlaybackError> {
        profile.validate().map_err(error)?;
        let (id, done) = {
            let mut state = self.equalizer.lock();
            let output = state.resolve(&output);
            let id = identity();
            state.preferences.presets.push(SavedPreset {
                id: id.clone(),
                name,
                profile,
            });
            if own {
                let default = state.preferences.default_output.clone();
                let entry = state.preferences.outputs.entry(output.clone());
                entry.or_insert(default).enabled = true;
            }
            state.preferences.output_mut(&output).selection = Some(id.clone());
            state.submit(&output, false);
            state.publish(&self.settings);
            let done = self.queue_equalizer_write(&mut state)?;
            (id, done)
        };
        await_write(done).await?;
        Ok(id)
    }
    fn queue_equalizer_write(
        &self,
        state: &mut EqualizerState,
    ) -> Result<oneshot::Receiver<Result<(), String>>, PlaybackError> {
        let (reply, done) = oneshot::channel();
        state.write_error = None;
        self.store_sender
            .try_send(PlaybackStoreWork::Equalizer {
                snapshot: state.preferences.clone(),
                reply,
            })
            .map_err(|_| error("Equalizer save stopped"))?;
        Ok(done)
    }
    pub(crate) async fn restore_equalizer(
        &self,
        preferences: EqualizerPreferences,
    ) -> Result<(), PlaybackError> {
        preferences.validate().map_err(error)?;
        let done = {
            let mut state = self.equalizer.lock();
            state.preferences = preferences;
            let output = state.current_output.clone();
            state.submit(&output, false);
            state.publish(&self.settings);
            self.queue_equalizer_write(&mut state)?
        };
        await_write(done).await
    }
    pub(super) fn processing_receiver(
        &self,
        output: &PlaybackOutput,
    ) -> watch::Receiver<ProcessingRequest> {
        let device = self.settings.load().ui.playback.audio_output.clone();
        let mut state = self.equalizer.lock();
        state.local_device = device;
        let id = output_id(output, state.device());
        let (tx, rx) = watch::channel(state.request(&id));
        state.processing.retain(|_, tx| !tx.is_closed());
        state.processing.insert(backend_key(&id), tx);
        rx
    }
    pub(super) fn equalizer_output_changed(&self, local: Option<&str>) {
        let selection = self.output.lock();
        let mut state = self.equalizer.lock();
        let changed_device = state.local_device.as_deref() != local;
        state.local_device = local.map(str::to_string);
        let id = output_id(&selection, state.device());
        let changed = state.current_output != id || (selection.is_local() && changed_device);
        state.current_output = id.clone();
        if changed {
            state.submit(&id, false);
        }
        state.publish(&self.settings);
        drop(state);
        drop(selection);
        self.look_up_autoeq_offer();
    }
    pub(super) fn default_output_changed(&self, device: Option<String>) {
        {
            let mut state = self.equalizer.lock();
            state.default_device = device.clone();
            // The equalizer the default output had before it followed its device goes to the
            // device it plays to now.
            if let Some(device) = device
                && let Some(entry) = state.preferences.outputs.remove(&local_id(None))
            {
                let id = local_id(Some(device.as_str()));
                state.preferences.outputs.entry(id).or_insert(entry);
                let _ = self.queue_equalizer_write(&mut state);
            }
        }
        self.equalizer_output_changed(self.settings.load().ui.playback.audio_output.as_deref());
    }
    /// Looks up the current output's device in AutoEQ while an equalizer is shown, once the
    /// output names a device.
    fn look_up_autoeq_offer(&self) {
        let (output, device) = {
            let state = self.equalizer.lock();
            let output = state.current_output.clone();
            if state.observers.is_empty()
                || !state.offers_autoeq(&output)
                || state
                    .autoeq_offer
                    .as_ref()
                    .is_some_and(|(o, _)| *o == output)
            {
                return;
            }
            let Some(device) = output.strip_prefix("local:").filter(|d| *d != "default") else {
                return;
            };
            let name = if device.starts_with("android:") {
                state.observed_name.clone()
            } else {
                None
            };
            (output.clone(), name.ok_or_else(|| device.to_string()))
        };
        let name = match device {
            Ok(name) => Some(name),
            Err(device) => (self.audio_outputs)()
                .into_iter()
                .find(|o| o.id == device)
                .map(|o| o.name),
        };
        let Some(name) = name else { return };
        let private = self.settings.load().ui.private();
        let owner = self.this.clone();
        self.runtime.spawn(async move {
            let known = match autoeq::knows(&name, private).await {
                Ok(known) => known,
                Err(error) => {
                    tracing::debug!(%error, "AutoEQ list unavailable");
                    return;
                }
            };
            let Some(owner) = owner.upgrade() else { return };
            let mut state = owner.equalizer.lock();
            if state.current_output == output {
                state.autoeq_offer = Some((output, known.then_some(name)));
                state.publish(&owner.settings);
            }
        });
    }
    pub(super) fn equalizer_applied(
        &self,
        output: String,
        config: ProcessingConfig,
        sample_rate: Option<u32>,
        preamp_db: f64,
    ) {
        let mut state = self.equalizer.lock();
        let matches_request = state
            .processing
            .get(&backend_key(&output))
            .is_some_and(|sender| sender.borrow().config == config);
        let facts = state.facts.entry(output).or_default();
        if facts.config.as_ref() != Some(&config) || facts.preamp_db != preamp_db {
            facts.clipped_db = 0.;
        }
        facts.config = Some(config);
        facts.sample_rate = sample_rate;
        facts.preamp_db = preamp_db;
        if matches_request {
            facts.error = None;
        }
        state.publish(&self.settings);
    }
    pub(super) fn equalizer_failed(&self, output: String, message: String) {
        let mut state = self.equalizer.lock();
        state.facts.entry(output).or_default().error = Some(message);
        state.publish(&self.settings);
    }
    pub(super) fn equalizer_meter(&self, output: String, peak_db: Vec<f64>, spectrum_db: Vec<f64>) {
        let mut state = self.equalizer.lock();
        let facts = state.facts.entry(output).or_default();
        if !peak_db.is_empty() {
            facts.clipped_db = peak_db.iter().copied().fold(facts.clipped_db, f64::max);
            facts.peak_db = peak_db;
        }
        if !spectrum_db.is_empty() {
            facts.spectrum_db = spectrum_db;
        }
        state.publish(&self.settings);
    }
    pub(super) fn equalizer_write_finished(&self, result: &Result<(), String>) {
        let mut state = self.equalizer.lock();
        state.write_error = result.as_ref().err().cloned();
        state.publish(&self.settings);
    }
}
fn band(profile: &mut EqProfile, index: u32) -> Result<&mut Filter, PlaybackError> {
    profile
        .bands
        .get_mut(index as usize)
        .ok_or_else(|| error("Band does not exist"))
}
async fn await_write(done: oneshot::Receiver<Result<(), String>>) -> Result<(), PlaybackError> {
    done.await
        .map_err(|_| error("Equalizer save stopped"))?
        .map_err(error)
}

#[derive(Serialize, Deserialize)]
struct PresetDocument {
    version: u32,
    name: String,
    profile: EqProfile,
}
/// A preset file's text: UTF-8, or Latin-1 when its bytes are not UTF-8.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn preset_file_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| error.as_bytes().iter().copied().map(char::from).collect())
}
fn parse_preset(text: &str, format: EqPresetFormat) -> Result<(String, EqProfile), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match format {
        EqPresetFormat::Json => {
            let doc: PresetDocument = serde_json::from_str(text).map_err(|e| e.to_string())?;
            if doc.version != 1 {
                return Err("Unsupported equalizer file version".into());
            }
            if doc.name.trim().is_empty() {
                return Err("Preset name is empty".into());
            }
            Ok((doc.name, doc.profile))
        }
        EqPresetFormat::Apo => {
            let mut profile = EqProfile {
                automatic_preamp: false,
                ..Default::default()
            };
            let mut curve: Vec<(f64, f64)> = Vec::new();
            let mut preamp = false;
            for (index, line) in text.lines().enumerate() {
                let line = line.split('#').next().unwrap_or("").trim();
                // Equalizer APO ignores lines that are not `Command: parameters`.
                let Some((command, parameters)) = line.split_once(':') else {
                    continue;
                };
                let command = command.trim().to_ascii_lowercase();
                let fail = || format!("Unsupported equalizer directive on line {}", index + 1);
                let numbered_filter = command
                    .strip_prefix("filter")
                    .is_some_and(|n| n.trim().is_empty() || n.trim().parse::<u32>().is_ok());
                match command.as_str() {
                    "preamp" => {
                        let value = parameters.trim();
                        let value = value
                            .strip_suffix("dB")
                            .or_else(|| value.strip_suffix("db"))
                            .ok_or_else(fail)?;
                        let value: f64 =
                            value.trim().replace(',', ".").parse().map_err(|_| fail())?;
                        // Several preamps add up.
                        profile.manual_preamp_db += value;
                        preamp = true;
                    }
                    "graphiceq" => {
                        if !curve.is_empty() || !profile.bands.is_empty() {
                            return Err(fail());
                        }
                        // Equalizer APO takes a curve's commas for decimal marks when it
                        // has no point.
                        let mut parameters = parameters.to_string();
                        if !parameters.contains('.') {
                            parameters = parameters.replace(',', ".");
                        }
                        for point in parameters.split(';') {
                            let values: Vec<_> = point.split_whitespace().collect();
                            match values[..] {
                                [] => {}
                                [frequency, gain] => curve.push((
                                    frequency
                                        .parse()
                                        .ok()
                                        .filter(|hz: &f64| hz.is_finite() && *hz > 0.)
                                        .ok_or_else(fail)?,
                                    gain.parse()
                                        .ok()
                                        .filter(|db: &f64| db.is_finite())
                                        .ok_or_else(fail)?,
                                )),
                                _ => return Err(fail()),
                            }
                        }
                        if curve.is_empty() {
                            return Err(fail());
                        }
                    }
                    _ if numbered_filter => {
                        if !curve.is_empty() {
                            return Err(fail());
                        }
                        profile.bands.push(apo_filter(parameters).ok_or_else(fail)?);
                    }
                    "channel" => {
                        let mut channels: Vec<_> = parameters
                            .split_whitespace()
                            .map(str::to_ascii_lowercase)
                            .collect();
                        channels.sort();
                        if !matches!(
                            channels.iter().map(String::as_str).collect::<Vec<_>>()[..],
                            ["all"] | ["l", "r"] | ["1", "2"]
                        ) {
                            return Err(format!(
                                "Filters for single channels are not supported (line {})",
                                index + 1
                            ));
                        }
                    }
                    "device" | "stage" => {}
                    "include" | "copy" | "delay" | "convolution" | "if" | "elseif" | "else"
                    | "endif" | "eval" => {
                        return Err(format!(
                            "Equalizer APO's {command} command is not supported (line {})",
                            index + 1
                        ));
                    }
                    _ => {}
                }
            }
            if !preamp && profile.bands.is_empty() && curve.is_empty() {
                return Err("No equalizer filters found".into());
            }
            if !curve.is_empty() {
                // The curve becomes sliders, read between its points on a log-frequency axis.
                curve.sort_by(|a, b| a.0.total_cmp(&b.0));
                profile.layout = BandLayout::Bands31;
                profile.bands = template(BandLayout::Bands31).bands;
                for band in &mut profile.bands {
                    let after = curve.partition_point(|point| point.0 < band.frequency_hz);
                    let below = curve[after.saturating_sub(1)];
                    let above = curve[after.min(curve.len() - 1)];
                    let position = if above.0 > below.0 {
                        ((band.frequency_hz / below.0).ln() / (above.0 / below.0).ln())
                            .clamp(0., 1.)
                    } else {
                        0.
                    };
                    band.gain_db = slider_gain(below.1 + (above.1 - below.1) * position);
                }
            }
            profile.validate()?;
            Ok(("Imported preset".into(), profile))
        }
    }
}
/// One Equalizer APO `Filter:` line after its colon, with the meanings Equalizer APO gives
/// it. A comma is a decimal mark. A width left out is Q 0.7071, Q 30 for a notch and, for a
/// shelf, the cookbook's shelf slope 0.9; a slope in dB per octave is 12 times the shelf slope.
///
/// This equalizer's shelves take their centre, where the shelf has half its gain, and so do
/// `LSC`, `HSC` and an `LS` or `HS` without a width. An `LS` or `HS` with a slope or a Q
/// takes its corner, where a line through the centre at that slope reaches the full gain.
fn apo_filter(parameters: &str) -> Option<Filter> {
    let parameters = parameters.replace(',', ".");
    let words: Vec<_> = parameters.split_whitespace().collect();
    let enabled = match words.first()?.to_ascii_uppercase().as_str() {
        "ON" => true,
        "OFF" => false,
        _ => return None,
    };
    let kind_word = words.get(1)?.to_ascii_uppercase();
    let (kind, mut rest) = match kind_word.as_str() {
        "PK" | "PEQ" | "MODAL" => (FilterKind::Peak, &words[2..]),
        "LP" | "LPQ" => (FilterKind::LowPass, &words[2..]),
        "HP" | "HPQ" => (FilterKind::HighPass, &words[2..]),
        "BP" => (FilterKind::BandPass, &words[2..]),
        "NO" => (FilterKind::Notch, &words[2..]),
        "AP" => (FilterKind::AllPass, &words[2..]),
        "LS" | "LSC" => (FilterKind::LowShelf, &words[2..]),
        "HS" | "HSC" => (FilterKind::HighShelf, &words[2..]),
        _ => return None,
    };
    let shelf = matches!(kind, FilterKind::LowShelf | FilterKind::HighShelf);
    let mut slope = None;
    if shelf {
        let first = rest.first()?.to_ascii_lowercase();
        if let Some(value) = first.strip_suffix("db").filter(|v| !v.is_empty()) {
            slope = Some(value.parse::<f64>().ok()?);
            rest = &rest[1..];
        } else if let Ok(value) = first.parse::<f64>() {
            rest.get(1).filter(|unit| unit.eq_ignore_ascii_case("dB"))?;
            slope = Some(value);
            rest = &rest[2..];
        }
    }
    let (mut frequency, mut gain, mut q) = (None, None, None);
    let mut i = 0;
    while i < rest.len() {
        let value = |at: usize| rest.get(at)?.parse::<f64>().ok().filter(|v| v.is_finite());
        match rest[i].to_ascii_lowercase().as_str() {
            "fc" => {
                // The words up to `Hz` are one number: Room EQ Wizard groups thousands, in
                // some locales with a no-break space.
                let unit = rest[i..]
                    .iter()
                    .position(|word| word.eq_ignore_ascii_case("Hz"))?
                    + i;
                frequency = Some(apo_frequency(&rest[i + 1..unit].concat())?);
                i = unit + 1;
            }
            "gain" => {
                gain = Some(value(i + 1)?);
                rest.get(i + 2)
                    .filter(|unit| unit.eq_ignore_ascii_case("dB"))?;
                i += 3;
            }
            "q" => {
                q = Some(value(i + 1)?);
                i += 2;
            }
            "bw" => {
                rest.get(i + 1)
                    .filter(|unit| unit.eq_ignore_ascii_case("Oct"))?;
                let octaves = 2_f64.powf(value(i + 2)?);
                // Equalizer APO ignores a shelf's bandwidth.
                if !shelf {
                    q = Some(octaves.sqrt() / (octaves - 1.0));
                }
                i += 3;
            }
            // A modal filter's decay target does not change its response.
            "t60" if kind_word == "MODAL" => break,
            _ => return None,
        }
    }
    if kind.has_gain() != gain.is_some() || (kind == FilterKind::AllPass && q.is_none()) {
        return None;
    }
    let gain_db = gain.unwrap_or(0.);
    let mut frequency_hz = frequency?;
    if shelf {
        let a = 10_f64.powf(gain_db / 40.);
        let corner = !kind_word.ends_with('C') && (slope.is_some() || q.is_some());
        let shelf_slope = match (slope, q) {
            (Some(_), Some(_)) => return None,
            (Some(db_per_octave), None) => db_per_octave / 12.,
            (None, Some(q)) => 1. / ((1. / (q * q) - 2.) / (a + 1. / a) + 1.),
            (None, None) => 0.9,
        };
        if q.is_none() {
            let inverse = ((a + 1. / a) * (1. / shelf_slope - 1.) + 2.).sqrt();
            q = Some(1. / inverse).filter(|q| q.is_finite() && *q > 0.);
            q?;
        }
        if corner {
            // The line climbs 40 dB per decade at shelf slope 1 and covers half the gain
            // between the centre and the corner, which lies on the side of the full gain.
            let to_centre = 10_f64.powf(gain_db.abs() / 2. / (40. * shelf_slope));
            frequency_hz = match kind {
                FilterKind::LowShelf => frequency_hz * to_centre,
                _ => frequency_hz / to_centre,
            };
        }
    }
    let default_q = match kind {
        FilterKind::Notch => 30.,
        _ => std::f64::consts::FRAC_1_SQRT_2,
    };
    Some(Filter {
        kind,
        frequency_hz,
        gain_db,
        width: FilterWidth::Q {
            value: q.unwrap_or(default_q),
        },
        enabled,
    })
}
/// A frequency as Equalizer APO reads one: a mark before exactly three last digits groups
/// thousands, as Room EQ Wizard writes them.
fn apo_frequency(word: &str) -> Option<f64> {
    let value = word.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let grouped =
        word.len() >= 5 && !word.contains(['e', 'E']) && word.as_bytes()[word.len() - 4] == b'.';
    Some(if grouped {
        (value * 1000.).round()
    } else {
        value
    })
}
fn export_apo(profile: &EqProfile, rate: u32) -> Result<String, String> {
    let mut bands = profile.filters(rate);
    for (kind, freq, gain) in [
        (FilterKind::LowShelf, 100., profile.bass_db),
        (FilterKind::HighShelf, 10000., profile.treble_db),
    ] {
        if gain != 0. {
            bands.push(Filter {
                kind,
                frequency_hz: freq,
                gain_db: gain,
                width: FilterWidth::Q {
                    value: std::f64::consts::FRAC_1_SQRT_2,
                },
                enabled: true,
            });
        }
    }
    let preamp = audio_processing::effects::effective_preamp_db(profile, rate);
    let mut text = format!("# Reference sample rate: {rate} Hz\nPreamp: {preamp:.4} dB\n");
    for (i, filter) in bands.iter().enumerate() {
        let q = audio_processing::effects::filter_q(filter, rate)
            .ok_or("This filter cannot be exported at the current sample rate; use Rufin JSON")?;
        let kind = match filter.kind {
            FilterKind::Peak => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
            FilterKind::LowPass => "LPQ",
            FilterKind::HighPass => "HPQ",
            FilterKind::BandPass => "BP",
            FilterKind::Notch => "NO",
            FilterKind::AllPass => "AP",
        };
        let enabled = if filter.enabled { "ON" } else { "OFF" };
        let gain = if filter.kind.has_gain() {
            format!(" Gain {:.4} dB", filter.gain_db)
        } else {
            String::new()
        };
        text.push_str(&format!(
            "Filter {}: {enabled} {kind} Fc {:.4} Hz{gain} Q {q:.8}\n",
            i + 1,
            filter.frequency_hz,
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(text: &str) -> Result<EqProfile, String> {
        parse_preset(text, EqPresetFormat::Apo).map(|(_, profile)| profile)
    }

    #[test]
    fn reads_equalizer_apo_filter_forms() {
        let profile = import(
            "# AutoEQ\n\
             Preamp: -6.5 dB\n\
             Preamp: -0.5dB\n\
             Device: all\n\
             Channel: L R\n\
             Filter 1: ON LSC Fc 105 Hz Gain 2.6 dB Q 0.70\n\
             Filter: ON PEQ Fc 100 Hz Gain 1.0 dB BW Oct 1\n\
             Filter  3: OFF HPQ Fc 20.0 Hz Q 0.500\n\
             Filter 4: ON LP Fc 8000 Hz\n\
             Filter 5: ON NO Fc 800 Hz\n\
             Filter 6: ON AP Fc 900 Hz Q 0.707\n\
             Filter 7: ON HS 12dB Fc 500 Hz Gain 5.0 dB\n\
             Filter 8: ON LSC 6 dB Fc 300 Hz Gain 5.0 dB\n\
             Filter 9: ON Modal Fc 50 Hz Gain -3 dB Q 5 T60 target 100 ms\n\
             Filter 10: ON BP Fc 1000 Hz Q 0.100\n",
        )
        .unwrap();
        assert_eq!(profile.manual_preamp_db, -7.0);
        let kinds: Vec<_> = profile.bands.iter().map(|b| b.kind).collect();
        use FilterKind::*;
        assert_eq!(
            kinds,
            [
                LowShelf, Peak, HighPass, LowPass, Notch, AllPass, HighShelf, LowShelf, Peak,
                BandPass
            ]
        );
        let q = |i: usize| match profile.bands[i].width {
            FilterWidth::Q { value } => value,
            FilterWidth::Hertz { .. } => unreachable!(),
        };
        assert!((q(1) - std::f64::consts::SQRT_2).abs() < 1e-12);
        assert!(!profile.bands[2].enabled);
        assert!((q(3) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert_eq!(q(4), 30.0);
        assert!((q(6) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!(q(7) < q(6));
    }

    /// Equalizer APO's shelf in dB at `hz` and 48 kHz: the biquad of its `BiQuad.cpp` at shelf
    /// slope `s`, around the centre its `BiQuadFilter.cpp` moves a corner to.
    fn apo_shelf_db(low: bool, corner: bool, fc: f64, gain_db: f64, s: f64, hz: f64) -> f64 {
        use std::f64::consts::PI;
        let a = 10_f64.powf(gain_db / 40.);
        let to_centre = if corner {
            10_f64.powf(gain_db.abs() / 80. / s)
        } else {
            1.
        };
        let centre = if low { fc * to_centre } else { fc / to_centre };
        // A high shelf is the low shelf mirrored about a quarter of the sample rate.
        let mirror = |w: f64| if low { w } else { PI - w };
        let w0 = mirror(2. * PI * centre / 48_000.);
        let w = mirror(2. * PI * hz / 48_000.);
        let beta = a.sqrt() * w0.sin() * ((a + 1. / a) * (1. / s - 1.) + 2.).sqrt();
        let (p, m, c) = (a + 1., a - 1., w0.cos());
        let power = |v: [f64; 3]| {
            let re = v[0] + v[1] * w.cos() + v[2] * (2. * w).cos();
            let im = v[1] * w.sin() + v[2] * (2. * w).sin();
            re * re + im * im
        };
        let num = [
            a * (p - m * c + beta),
            2. * a * (m - p * c),
            a * (p - m * c - beta),
        ];
        let den = [p + m * c + beta, -2. * (m + p * c), p + m * c - beta];
        10. * (power(num) / power(den)).log10()
    }

    /// A slope or a Q makes `LS` and `HS` take a corner; without a width every shelf is shelf
    /// slope 0.9 around its centre.
    #[test]
    fn shelves_sound_as_equalizer_apo_plays_them() {
        for (line, corner, fc, gain, s) in [
            ("LS 12dB Fc 2000 Hz Gain -5.0 dB", true, 2000., -5., 1.),
            ("LS 6dB Fc 50.0 Hz Gain 7.2 dB", true, 50., 7.2, 0.5),
            ("HS 6dB Fc 12000 Hz Gain 10 dB", true, 12000., 10., 0.5),
            ("HS 12dB Fc 500 Hz Gain 5.0 dB", true, 500., 5., 1.),
            ("HS Fc 500 Hz Gain 5 dB Q 0.7071068", true, 500., 5., 1.),
            ("LS Fc 300 Hz Gain 5.0 dB", false, 300., 5., 0.9),
            ("HS Fc 1000 Hz Gain -3.0 dB", false, 1000., -3., 0.9),
            ("LSC Fc 300 Hz Gain 5.0 dB", false, 300., 5., 0.9),
            ("LSC 6 dB Fc 300 Hz Gain 5.0 dB", false, 300., 5., 0.5),
            ("HSC 12 dB Fc 100 Hz Gain -6.0 dB", false, 100., -6., 1.),
        ] {
            let profile = import(&format!("Filter 1: ON {line}\n")).unwrap();
            let points = [30., 200., 1000., 2500., 9000., 18000.];
            let ours = audio_processing::effects::response_curve_db(&profile, 48_000, &points);
            for (hz, ours) in points.into_iter().zip(ours) {
                let theirs = apo_shelf_db(line.starts_with('L'), corner, fc, gain, s, hz);
                assert!(
                    (ours - theirs).abs() < 1e-6,
                    "{line} at {hz} Hz: {ours} dB, Equalizer APO {theirs} dB"
                );
            }
        }
    }

    /// Room EQ Wizard writes numbers in its locale: decimal commas and grouped thousands.
    #[test]
    fn reads_decimal_commas_and_grouped_thousands() {
        let profile = import(
            "Preamp: -6,5 dB\n\
             Filter  1: ON  PK       Fc   42,20 Hz  Gain  -8,70 dB  Q  4,836\n\
             Filter  2: ON  PK       Fc   1.246 Hz  Gain   -3,0 dB  Q  3,000\n\
             Filter  3: ON  PK       Fc   2,516 Hz  Gain    1.5 dB  Q  1.000\n\
             Filter  4: ON  PK       Fc   3\u{a0}150 Hz  Gain    1,5 dB  Q  2\n",
        )
        .unwrap();
        assert_eq!(profile.manual_preamp_db, -6.5);
        let bands: Vec<_> = profile
            .bands
            .iter()
            .map(|band| (band.frequency_hz, band.gain_db, band.width))
            .collect();
        let q = |value| FilterWidth::Q { value };
        assert_eq!(
            bands,
            [
                (42.2, -8.7, q(4.836)),
                (1246., -3., q(3.)),
                (2516., 1.5, q(1.)),
                (3150., 1.5, q(2.)),
            ]
        );
        let curve = import("GraphicEQ: 25 6,5; 40 4,5; 16000 -3,5\n").unwrap();
        assert_eq!(
            (curve.bands[1].frequency_hz, curve.bands[1].gain_db),
            (25., 6.5)
        );
    }

    /// A file opens with or without a byte order mark, and as Latin-1 when it is not UTF-8.
    #[test]
    fn reads_files_as_other_tools_save_them() {
        let file = |bytes: &[u8]| import(&preset_file_text(bytes.to_vec())).unwrap();
        let marked = file(b"\xEF\xBB\xBFPreamp: -3 dB\nFilter 1: ON PK Fc 100 Hz Gain 3 dB Q 1\n");
        assert_eq!((marked.manual_preamp_db, marked.bands.len()), (-3., 1));
        let json = serde_json::to_string(&PresetDocument {
            version: 1,
            name: "Mine".into(),
            profile: marked,
        })
        .unwrap();
        let (name, _) = parse_preset(&format!("\u{feff}{json}"), EqPresetFormat::Json).unwrap();
        assert_eq!(name, "Mine");

        assert_eq!(preset_file_text(b"# Kopfh\xF6rer".to_vec()), "# Kopfhörer");
        let latin = file(
            b"# Kopfh\xF6rer\nPreamp: -6,5 dB\n\
              Filter 1: ON PK Fc 1\xA0246 Hz Gain -8,70 dB Q 4,836\n",
        );
        assert_eq!(latin.manual_preamp_db, -6.5);
        assert_eq!(latin.bands[0].frequency_hz, 1246.);
    }

    #[test]
    fn refuses_what_it_cannot_play_as_written() {
        assert!(import("Channel: L\nFilter 1: ON PK Fc 100 Hz Gain 3 dB Q 1\n").is_err());
        assert!(import("Include: other.txt\n").is_err());
        assert!(import("Filter 1: ON IIR Order 2 Coefficients 1 0 0 1 0 0\n").is_err());
        assert!(import("Filter 1: ON LP Fc 100 Hz Gain 3 dB\n").is_err());
        assert!(import("{\"version\": 1}").is_err());
    }

    #[test]
    fn exports_what_it_imports() {
        let profile = import(
            "Preamp: -3 dB\nFilter 1: ON PK Fc 100 Hz Gain 3 dB Q 1\nFilter 2: ON HPQ Fc 30 Hz Q 0.5\nFilter 3: ON NO Fc 800 Hz Q 4\n",
        )
        .unwrap();
        let again = import(&export_apo(&profile, 48_000).unwrap()).unwrap();
        assert_eq!(again.bands, profile.bands);
    }
}
