//! The equalizer's filters: their design, their response and the element that runs them.

use super::{Filter, FilterKind, filter_q};
use gst::glib;
use gstreamer as gst;
use gstreamer_audio as gst_audio;
use gstreamer_audio::gst_base::subclass::prelude::*;
use gstreamer_audio::subclass::prelude::*;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::{LazyLock, Mutex};

/// Settings glide, and layouts crossfade, over this long.
const GLIDE_MS: u64 = 50;

/// Simper's trapezoidal state-variable filter. Its output mixes give the RBJ cookbook
/// responses, and it stays stable while its coefficients move, so settings glide every sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Svf {
    g: f64,
    k: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Svf {
    /// `None` when the filter passes audio unchanged at this rate.
    pub(super) fn new(filter: &Filter, rate: u32) -> Option<Self> {
        Some(Self::design(filter, rate)).filter(|svf| !svf.is_identity())
    }

    fn design(filter: &Filter, rate: u32) -> Self {
        let rate_hz = f64::from(rate.max(1));
        let inactive = !filter.enabled || filter.frequency_hz >= rate_hz / 2.0;
        // An inactive band keeps finite coefficients so it can glide in and out.
        let g = (PI * filter.frequency_hz.min(rate_hz * 0.49) / rate_hz).tan();
        let k = 1.0 / filter_q(filter, rate).unwrap_or(FRAC_1_SQRT_2).max(1e-6);
        let a = 10_f64.powf(filter.gain_db / 40.0);
        let (g, k, m0, m1, m2) = match filter.kind {
            FilterKind::Peak => (g, k / a, 1.0, k / a * (a * a - 1.0), 0.0),
            FilterKind::LowShelf => (g / a.sqrt(), k, 1.0, k * (a - 1.0), a * a - 1.0),
            FilterKind::HighShelf => (g * a.sqrt(), k, a * a, k * (1.0 - a) * a, 1.0 - a * a),
            FilterKind::LowPass => (g, k, 0.0, 0.0, 1.0),
            FilterKind::HighPass => (g, k, 1.0, -k, -1.0),
            FilterKind::BandPass => (g, k, 0.0, k, 0.0),
            FilterKind::Notch => (g, k, 1.0, -k, 0.0),
            FilterKind::AllPass => (g, k, 1.0, -2.0 * k, 0.0),
        };
        let (m0, m1, m2) = if inactive {
            (1.0, 0.0, 0.0)
        } else {
            (m0, m1, m2)
        };
        Self { g, k, m0, m1, m2 }
    }

    fn is_identity(&self) -> bool {
        self.m0 == 1.0 && self.m1 == 0.0 && self.m2 == 0.0
    }

    /// Gain in dB at `omega` radians per sample.
    pub(super) fn db(&self, omega: f64) -> f64 {
        // The analog frequency the bilinear transform maps `omega` to, relative to the filter's.
        let w = (omega / 2.0).tan() / self.g;
        let (dr, di) = (1.0 - w * w, self.k * w);
        let (nr, ni) = (self.m0 * dr + self.m2, self.m0 * di + self.m1 * w);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di))
            .max(1e-12)
            .log10()
    }

    fn lerp(&self, to: &Self, t: f64) -> Self {
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Self {
            g: mix(self.g, to.g),
            k: mix(self.k, to.k),
            m0: mix(self.m0, to.m0),
            m1: mix(self.m1, to.m1),
            m2: mix(self.m2, to.m2),
        }
    }
}

/// What the element runs at one rate: the filters in order, then the preamp as a linear gain.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Design {
    rate: u32,
    filters: Vec<(FilterKind, Svf)>,
    gain: f64,
}

impl Design {
    pub(super) fn new(filters: &[Filter], preamp_db: f64, rate: u32) -> Self {
        Self {
            rate,
            filters: filters
                .iter()
                .map(|f| (f.kind, Svf::design(f, rate)))
                .collect(),
            gain: 10_f64.powf(preamp_db / 20.0),
        }
    }

    fn identity(rate: u32) -> Self {
        Self {
            rate,
            filters: Vec::new(),
            gain: 1.0,
        }
    }

    fn same_layout(&self, other: &Self) -> bool {
        self.filters.len() == other.filters.len()
            && self
                .filters
                .iter()
                .zip(&other.filters)
                .all(|(a, b)| a.0 == b.0)
    }
}

#[derive(Clone, Copy)]
struct Stage {
    a1: f64,
    a2: f64,
    a3: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Stage {
    fn new(svf: &Svf) -> Self {
        let a1 = 1.0 / (1.0 + svf.g * (svf.g + svf.k));
        let a2 = svf.g * a1;
        Self {
            a1,
            a2,
            a3: svf.g * a2,
            m0: svf.m0,
            m1: svf.m1,
            m2: svf.m2,
        }
    }

    #[inline]
    fn tick(&self, state: &mut [f64; 2], v0: f64) -> f64 {
        let v3 = v0 - state[1];
        let v1 = self.a1 * state[0] + self.a2 * v3;
        let v2 = state[1] + self.a2 * state[0] + self.a3 * v3;
        state[0] = 2.0 * v1 - state[0];
        state[1] = 2.0 * v2 - state[1];
        self.m0 * v0 + self.m1 * v1 + self.m2 * v2
    }
}

/// One layout of filters with its per-channel history, gliding from one design to another.
struct Chain {
    from: Design,
    to: Design,
    frame: usize,
    filters_at: usize,
    gain_at: usize,
    stages: Vec<Stage>,
    gain: f64,
    history: Vec<[f64; 2]>,
}

impl Chain {
    fn new(design: Design, channels: usize) -> Self {
        Self {
            stages: design
                .filters
                .iter()
                .map(|(_, svf)| Stage::new(svf))
                .collect(),
            gain: design.gain,
            history: vec![[0.0; 2]; design.filters.len() * channels],
            from: design.clone(),
            to: design,
            frame: usize::MAX,
            filters_at: 0,
            gain_at: 0,
        }
    }

    fn end(&self, glide: usize) -> usize {
        self.filters_at.max(self.gain_at) + glide
    }

    fn is_identity(&self, glide: usize) -> bool {
        self.frame >= self.end(glide) && self.to.filters.is_empty() && self.to.gain == 1.0
    }

    fn progress(&self, start: usize, glide: usize) -> f64 {
        (self.frame.saturating_sub(start) as f64 / glide as f64).min(1.0)
    }

    fn retarget(&mut self, to: Design, glide: usize) {
        let filters_t = self.progress(self.filters_at, glide);
        let gain_t = self.progress(self.gain_at, glide);
        let from = Design {
            rate: to.rate,
            filters: self
                .from
                .filters
                .iter()
                .zip(&self.to.filters)
                .map(|(a, b)| (b.0, a.1.lerp(&b.1, filters_t)))
                .collect(),
            gain: self.from.gain + (self.to.gain - self.from.gain) * gain_t,
        };
        // Whatever lowers the level moves first, so a boost never outruns its preamp.
        let both = from.filters != to.filters && from.gain != to.gain;
        (self.filters_at, self.gain_at) = match (both, to.gain < from.gain) {
            (true, true) => (glide, 0),
            (true, false) => (0, glide),
            (false, _) => (0, 0),
        };
        self.from = from;
        self.to = to;
        self.frame = 0;
    }

    fn process(&mut self, frame: &mut [f64], glide: usize) {
        if self.frame < self.end(glide) {
            let t = self.progress(self.filters_at, glide);
            for (stage, (a, b)) in self
                .stages
                .iter_mut()
                .zip(self.from.filters.iter().zip(&self.to.filters))
            {
                *stage = Stage::new(&a.1.lerp(&b.1, t));
            }
            let t = self.progress(self.gain_at, glide);
            self.gain = self.from.gain + (self.to.gain - self.from.gain) * t;
            self.frame += 1;
        }
        let channels = frame.len();
        for (channel, sample) in frame.iter_mut().enumerate() {
            let mut value = *sample;
            for (band, stage) in self.stages.iter().enumerate() {
                value = stage.tick(&mut self.history[band * channels + channel], value);
            }
            *sample = value * self.gain;
        }
    }
}

struct State {
    rate: u32,
    channels: usize,
    target: Option<Design>,
    current: Chain,
    /// The outgoing layout and how many frames it has faded.
    fading: Option<(Chain, usize)>,
    running: bool,
    /// The frame being processed, then the outgoing layout's copy of it; kept between blocks.
    scratch: Vec<f64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            rate: 0,
            channels: 0,
            target: None,
            current: Chain::new(Design::identity(0), 0),
            fading: None,
            running: false,
            scratch: Vec::new(),
        }
    }
}

impl State {
    fn glide(&self) -> usize {
        (u64::from(self.rate) * GLIDE_MS / 1000).max(1) as usize
    }

    fn apply(&mut self) {
        if self.rate == 0 {
            return;
        }
        let design = self
            .target
            .clone()
            .filter(|d| d.rate == self.rate)
            .unwrap_or_else(|| Design::identity(self.rate));
        if !self.running {
            self.current = Chain::new(design, self.channels);
            self.fading = None;
        } else if design == self.current.to {
        } else if self.current.to.same_layout(&design) {
            let glide = self.glide();
            self.current.retarget(design, glide);
        } else if self.fading.is_none() {
            // Both layouts run on the same input and their outputs crossfade, so turning
            // the equalizer off ends on the input itself.
            let incoming = Chain::new(design, self.channels);
            self.fading = Some((std::mem::replace(&mut self.current, incoming), 0));
        }
        // A layout change during a crossfade waits for it to end.
    }

    fn process(&mut self, data: &mut [u8]) {
        let glide = self.glide();
        let channels = self.channels.max(1);
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.resize(channels * 2, 0.0);
        let (frame, outgoing_frame) = scratch.split_at_mut(channels);
        for bytes in data.chunks_exact_mut(channels * 8) {
            for (sample, bytes) in frame.iter_mut().zip(bytes.chunks_exact(8)) {
                *sample = f64::from_ne_bytes(bytes.try_into().unwrap());
            }
            if let Some((outgoing, faded)) = &mut self.fading {
                outgoing_frame.copy_from_slice(frame);
                outgoing.process(outgoing_frame, glide);
                self.current.process(frame, glide);
                *faded += 1;
                let t = *faded as f64 / glide as f64;
                for (sample, old) in frame.iter_mut().zip(outgoing_frame.iter()) {
                    *sample = old + (*sample - old) * t;
                }
                if *faded >= glide {
                    self.fading = None;
                    self.apply();
                }
            } else {
                self.current.process(frame, glide);
            }
            for (sample, bytes) in frame.iter().zip(bytes.chunks_exact_mut(8)) {
                bytes.copy_from_slice(&sample.to_ne_bytes());
            }
        }
        self.scratch = scratch;
    }
}

glib::wrapper! {
    pub struct SvfEqualizer(ObjectSubclass<imp::SvfEqualizer>)
        @extends gst_audio::AudioFilter, gstreamer_audio::gst_base::BaseTransform, gst::Element, gst::Object;
}

impl SvfEqualizer {
    pub(super) fn new(name: &str) -> Self {
        glib::Object::builder().property("name", name).build()
    }

    /// Glides to `design` when its layout matches what runs, and crossfades otherwise.
    /// `None` crossfades to the input, which then passes through untouched.
    pub(super) fn set_design(&self, design: Option<Design>) {
        let mut state = self.imp().state.lock().unwrap_or_else(|p| p.into_inner());
        state.target = design;
        state.apply();
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SvfEqualizer {
        pub(super) state: Mutex<State>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SvfEqualizer {
        const NAME: &'static str = "RufinSvfEqualizer";
        type Type = super::SvfEqualizer;
        type ParentType = gst_audio::AudioFilter;
    }

    impl ObjectImpl for SvfEqualizer {}
    impl GstObjectImpl for SvfEqualizer {}

    impl ElementImpl for SvfEqualizer {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static METADATA: LazyLock<gst::subclass::ElementMetadata> = LazyLock::new(|| {
                gst::subclass::ElementMetadata::new(
                    "Equalizer",
                    "Filter/Effect/Audio",
                    "State-variable filter equalizer with gliding settings",
                    "Rufin",
                )
            });
            Some(&METADATA)
        }
    }

    impl BaseTransformImpl for SvfEqualizer {
        const MODE: gstreamer_audio::gst_base::subclass::BaseTransformMode =
            gstreamer_audio::gst_base::subclass::BaseTransformMode::AlwaysInPlace;
        const PASSTHROUGH_ON_SAME_CAPS: bool = false;
        const TRANSFORM_IP_ON_PASSTHROUGH: bool = false;

        fn stop(&self) -> Result<(), gst::ErrorMessage> {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.running = false;
            state.apply();
            Ok(())
        }

        fn transform_ip(
            &self,
            buffer: &mut gst::BufferRef,
        ) -> Result<gst::FlowSuccess, gst::FlowError> {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.running = true;
            let glide = state.glide();
            if state.fading.is_none() && state.current.is_identity(glide) {
                return Ok(gst::FlowSuccess::Ok);
            }
            let mut map = buffer.map_writable().map_err(|_| gst::FlowError::Error)?;
            state.process(map.as_mut_slice());
            Ok(gst::FlowSuccess::Ok)
        }
    }

    impl AudioFilterImpl for SvfEqualizer {
        fn allowed_caps() -> &'static gst::Caps {
            static CAPS: LazyLock<gst::Caps> = LazyLock::new(|| {
                gst_audio::AudioCapsBuilder::new_interleaved()
                    .format(gst_audio::AUDIO_FORMAT_F64)
                    .build()
            });
            &CAPS
        }

        fn setup(&self, info: &gst_audio::AudioInfo) -> Result<(), gst::LoggableError> {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let channels = info.channels() as usize;
            if state.rate != info.rate() || state.channels != channels {
                state.rate = info.rate();
                state.channels = channels;
                state.running = false;
                state.apply();
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::FilterWidth;

    fn filter(kind: FilterKind, gain_db: f64, q: f64) -> Filter {
        Filter {
            kind,
            frequency_hz: 1000.0,
            gain_db,
            width: FilterWidth::Q { value: q },
            enabled: true,
        }
    }

    fn rms(chain: &mut Chain, frequency: f64, rate: f64) -> f64 {
        let mut sum = 0.0;
        for n in 0..48_000 {
            let mut frame = [(2.0 * PI * frequency * n as f64 / rate).sin()];
            chain.process(&mut frame, 2400);
            if n >= 24_000 {
                sum += frame[0] * frame[0];
            }
        }
        (sum / 24_000.0 * 2.0).sqrt()
    }

    #[test]
    fn processed_audio_matches_the_drawn_response() {
        use FilterKind::*;
        for kind in [
            Peak, LowShelf, HighShelf, LowPass, HighPass, BandPass, Notch, AllPass,
        ] {
            let filters = [filter(kind, 6.0, 0.7)];
            for frequency in [100.0, 700.0, 3000.0] {
                let mut chain = Chain::new(Design::new(&filters, 0.0, 48_000), 1);
                let measured = 20.0 * rms(&mut chain, frequency, 48_000.0).log10();
                let drawn = Svf::design(&filters[0], 48_000).db(2.0 * PI * frequency / 48_000.0);
                assert!(
                    (measured - drawn).abs() < 0.05,
                    "{kind:?} {frequency}: {measured} vs {drawn}"
                );
            }
        }
    }

    #[test]
    fn glides_and_crossfades_stay_within_their_ends() {
        let mut state = State {
            rate: 48_000,
            channels: 1,
            ..Default::default()
        };
        let boost = [filter(FilterKind::Peak, 12.0, 4.0)];
        let designs = [
            Some(Design::new(&boost, -12.0, 48_000)),
            Some(Design::new(
                &[filter(FilterKind::LowPass, 0.0, 8.0)],
                -18.0,
                48_000,
            )),
            Some(Design::new(
                &[filter(FilterKind::Peak, -24.0, 0.1)],
                0.0,
                48_000,
            )),
            None,
        ];
        state.target = designs[0].clone();
        state.apply();
        state.running = true;
        let mut peak = 0.0_f64;
        for (step, design) in designs.iter().cycle().take(12).enumerate() {
            state.target = design.clone();
            state.apply();
            let mut bytes = Vec::new();
            for n in 0..4800 {
                let x = (2.0 * PI * 1000.0 * (step * 4800 + n) as f64 / 48_000.0).sin();
                bytes.extend_from_slice(&x.to_ne_bytes());
            }
            state.process(&mut bytes);
            for sample in bytes.chunks_exact(8) {
                peak = peak.max(f64::from_ne_bytes(sample.try_into().unwrap()).abs());
            }
        }
        assert!(peak < 1.5, "peak {peak}");
    }

    /// A stream sounds the same however it is cut into blocks, through a crossfade too.
    #[test]
    fn block_sizes_do_not_change_the_output() {
        let render = |frames: usize| {
            let mut state = State {
                rate: 48_000,
                channels: 2,
                ..Default::default()
            };
            state.target = Some(Design::new(
                &[filter(FilterKind::Peak, 6.0, 2.0)],
                -6.0,
                48_000,
            ));
            state.apply();
            state.running = true;
            state.target = Some(Design::new(
                &[
                    filter(FilterKind::LowShelf, 4.0, 0.7),
                    filter(FilterKind::Peak, -3.0, 1.0),
                ],
                0.0,
                48_000,
            ));
            state.apply();
            let mut bytes: Vec<u8> = (0..9600)
                .flat_map(|n| (f64::from(n) * 0.37).sin().to_ne_bytes())
                .collect();
            for block in bytes.chunks_mut(frames * 16) {
                state.process(block);
            }
            bytes
        };
        assert!(render(4800) == render(7));
    }

    /// Saved presets keep their sound: the cookbook biquads the GStreamer bank ran.
    #[test]
    fn matches_the_cookbook_filters_presets_were_made_with() {
        for kind in [
            FilterKind::Peak,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
        ] {
            for (gain, q) in [(6.0, 0.7), (-9.0, 3.0), (12.0, 0.3)] {
                let rate = 44_100.0;
                let a = 10_f64.powf(gain / 40.0);
                let w0 = 2.0 * PI * 1000.0 / rate;
                let (c, alpha) = (w0.cos(), w0.sin() / (2.0 * q));
                let (p, m, d) = (a + 1.0, a - 1.0, 2.0 * a.sqrt() * alpha);
                let (num, den) = match kind {
                    FilterKind::Peak => (
                        [1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a],
                        [1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a],
                    ),
                    FilterKind::LowShelf => (
                        [
                            a * (p - m * c + d),
                            2.0 * a * (m - p * c),
                            a * (p - m * c - d),
                        ],
                        [p + m * c + d, -2.0 * (m + p * c), p + m * c - d],
                    ),
                    _ => (
                        [
                            a * (p + m * c + d),
                            -2.0 * a * (m + p * c),
                            a * (p + m * c - d),
                        ],
                        [p - m * c + d, 2.0 * (m - p * c), p - m * c - d],
                    ),
                };
                for hz in [30.0, 400.0, 1000.0, 5000.0, 18000.0] {
                    let omega: f64 = 2.0 * PI * hz / rate;
                    let power = |v: [f64; 3]| {
                        let re = v[0] + v[1] * omega.cos() + v[2] * (2.0 * omega).cos();
                        let im = -v[1] * omega.sin() - v[2] * (2.0 * omega).sin();
                        re * re + im * im
                    };
                    let cookbook = 10.0 * (power(num) / power(den)).log10();
                    let ours = Svf::design(&filter(kind, gain, q), 44_100).db(omega);
                    assert!((cookbook - ours).abs() < 1e-9, "{kind:?} {gain} {q} {hz}");
                }
            }
        }
    }
}
