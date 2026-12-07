//! What Rufin reads and sets on an ALSA card: its playback devices, the exact tuples a device
//! takes, what the hardware runs at, its hardware volume and its removal.

use super::{OutputTuple, SampleFormat};
use alsa::ctl::{ElemId, ElemIface, ElemType, ElemValue};
use alsa::mixer::{MilliBel, Selem, SelemChannelId, SelemId};
use alsa::pcm::{Access, Format, HwParams};
use alsa::{Ctl, Direction, Mixer, PCM, PollDescriptors, Round};
use gstreamer as gst;
use gstreamer::glib::{ControlFlow, IOCondition};
use gstreamer::prelude::*;
use std::ops::RangeInclusive;

/// Every rate music is published at; a device is asked for each exactly.
const RATES: [u32; 17] = [
    8000, 11025, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000,
    352800, 384000, 705600, 768000,
];
const MAX_CHANNELS: u32 = 32;
/// Linux's errno for a device another process has open.
const EBUSY: i32 = 16;

/// ALSA's S24_LE is 24 bits in four bytes; S24_3LE is packed.
fn alsa_format(format: SampleFormat) -> Format {
    match format {
        SampleFormat::S16 => Format::S16LE,
        SampleFormat::S24 => Format::S24LE,
        SampleFormat::S24Packed => Format::S243LE,
        SampleFormat::S32 => Format::S32LE,
    }
}

/// One playback device of a card. The card id and device number name it across reboots and
/// replugs; the index is where the card is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlsaDevice {
    pub index: u32,
    pub card_id: String,
    pub device: u32,
    /// The card's and the device's names, for people.
    pub name: String,
}

impl AlsaDevice {
    /// The `hw:` name alsasink opens, which is also the device's stable id.
    pub fn pcm_name(&self) -> String {
        format!("hw:CARD={},DEV={}", self.card_id, self.device)
    }

    /// The ALSA device behind a PulseAudio or PipeWire output, read when the output is taken;
    /// None for an output that is no ALSA card's (Bluetooth, network, virtual).
    pub fn for_output(output: &gst::Device) -> Option<Result<Self, alsa::Error>> {
        // The audio servers name the card and device; GStreamer's own ALSA devices only in
        // their sink's `hw:CARD,DEV`.
        let (index, device) = output
            .properties()
            .and_then(|properties| alsa_location(properties.as_ref()))
            .or_else(|| {
                let sink = output.create_element(None).ok()?;
                (sink.factory()?.name() == "alsasink")
                    .then(|| hw_location(&sink.property::<String>("device")))
                    .flatten()
            })?;
        Some(
            Ctl::new(&format!("hw:{index}"), false).and_then(|ctl| Self::read(&ctl, index, device)),
        )
    }

    fn read(ctl: &Ctl, index: u32, device: u32) -> Result<Self, alsa::Error> {
        let card = ctl.card_info()?;
        let pcm = ctl.pcm_info(device, 0, Direction::Playback)?;
        Ok(Self {
            index,
            card_id: card.get_id()?.to_owned(),
            device,
            name: format!("{}: {}", card.get_name()?, pcm.get_name()?),
        })
    }
}

/// The alsa-lib device that sends what plays on a device to a receiver as IEC 61937 bursts,
/// marked as data in the channel status, and whether it's HDMI. alsa-lib's own `hdmi:` and
/// `iec958:` names set the status bits on the card when they open.
#[derive(Clone, Debug)]
pub struct BurstDevice {
    pub pcm: String,
    pub hdmi: bool,
}

impl BurstDevice {
    /// The name alsasink opens to send bursts at `rate`.
    pub fn pcm_name(&self, rate: u32) -> String {
        // IEC 60958-3 consumer status: data, no copyright, original, the rate's code.
        let code = match rate {
            32_000 => 0x03,
            44_100 => 0x00,
            88_200 => 0x08,
            96_000 => 0x0a,
            176_400 => 0x0c,
            192_000 => 0x0e,
            _ => 0x02,
        };
        format!(
            "{},AES0=0x06,AES1=0x82,AES2=0x00,AES3={code:#04x}",
            self.pcm
        )
    }
}

/// `device`'s burst device: the `hdmi:` or `iec958:` name that opens it. Never a USB card's,
/// whose `iec958:` is the plain PCM. Opens the device, so only while the card is held.
pub fn burst_device(device: &AlsaDevice) -> Option<BurstDevice> {
    let card = alsa::Card::new(i32::try_from(device.index).ok()?);
    let ctl = Ctl::from_card(&card, false).ok()?;
    if ctl.card_info().ok()?.get_driver().ok()? == "USB-Audio" {
        return None;
    }
    alsa::device_name::HintIter::new_str(Some(&card), "pcm")
        .ok()?
        .filter_map(|hint| hint.name)
        .filter(|name| name.starts_with("hdmi:") || name.starts_with("iec958:"))
        .find(|name| {
            PCM::new(name, Direction::Playback, true)
                .and_then(|pcm| pcm.info())
                .is_ok_and(|info| info.get_device() == device.device)
        })
        .map(|pcm| BurstDevice {
            hdmi: pcm.starts_with("hdmi:"),
            pcm,
        })
}

/// Whether the display on HDMI `device` decodes CEA-861 audio format `code` at `rate`, as its
/// ELD lists it; None where the card has no ELD for the device.
pub fn display_decodes(device: &AlsaDevice, code: u8, rate: u32) -> Option<bool> {
    let ctl = Ctl::new(&format!("hw:{}", device.index), false).ok()?;
    let mut id = ElemId::new(ElemIface::PCM);
    id.set_device(device.device);
    id.set_name(c"ELD");
    let mut value = ElemValue::new(ElemType::Bytes).ok()?;
    value.set_id(&id);
    ctl.elem_read(&mut value).ok()?;
    let bit = [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000]
        .iter()
        .position(|listed| *listed == rate)?;
    Some(
        short_audio_descriptors(value.get_bytes()?)
            .any(|(format, rates)| format == code && rates & 1 << bit != 0),
    )
}

/// The audio formats an ELD lists, each with its rate bits (CEA-861 short audio descriptors).
fn short_audio_descriptors(eld: &[u8]) -> impl Iterator<Item = (u8, u8)> + '_ {
    let (name, count) = match eld {
        [_, _, _, _, name, counts, ..] => (usize::from(name & 0x1f), usize::from(counts >> 4)),
        _ => (0, 0),
    };
    eld.get(20 + name..)
        .unwrap_or_default()
        .chunks_exact(3)
        .take(count)
        .map(|sad| (sad[0] >> 3 & 0x0f, sad[1]))
}

/// The card index and device number the audio server reports for one of its outputs.
fn alsa_location(properties: &gst::StructureRef) -> Option<(u32, u32)> {
    let number = |keys: [&str; 2]| {
        keys.into_iter()
            .find_map(|key| properties.get::<String>(key).ok()?.parse().ok())
    };
    Some((
        number(["alsa.card", "api.alsa.pcm.card"])?,
        number(["alsa.device", "api.alsa.pcm.device"])?,
    ))
}

/// The card and device of a `hw:CARD,DEV` name with numbers.
fn hw_location(name: &str) -> Option<(u32, u32)> {
    let (card, device) = name.strip_prefix("hw:")?.split_once(',')?;
    Some((card.parse().ok()?, device.parse().ok()?))
}

/// Every card's playback devices.
pub fn playback_devices() -> Vec<AlsaDevice> {
    alsa::card::Iter::new()
        .filter_map(Result::ok)
        .filter_map(|card| {
            let index = u32::try_from(card.get_index()).ok()?;
            let ctl = Ctl::from_card(&card, false).ok()?;
            let devices = alsa::ctl::DeviceIter::new(&ctl)
                .filter_map(|device| AlsaDevice::read(&ctl, index, device.try_into().ok()?).ok())
                .collect::<Vec<_>>();
            Some(devices)
        })
        .flatten()
        .collect()
}

/// The exact tuples `device` takes. Formats, channel counts and rates are asked together: a USB
/// DAC's alt settings offer other rates per format. Opens the `hw:` device, so only while the
/// card is held.
pub fn probe(device: &AlsaDevice) -> Result<Vec<OutputTuple>, alsa::Error> {
    fn space(
        pcm: &PCM,
        format: SampleFormat,
        channels: Option<u16>,
    ) -> Result<HwParams<'_>, alsa::Error> {
        let params = HwParams::any(pcm)?;
        params.set_access(Access::RWInterleaved)?;
        params.set_format(alsa_format(format))?;
        if let Some(channels) = channels {
            params.set_channels(channels.into())?;
        }
        Ok(params)
    }
    let tuples = {
        // The audio server gives the name back first and closes the device a moment later.
        let started = std::time::Instant::now();
        let pcm = loop {
            match PCM::new(&device.pcm_name(), Direction::Playback, true) {
                Err(error)
                    if error.errno() == EBUSY
                        && started.elapsed() < std::time::Duration::from_secs(2) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                result => break result?,
            }
        };
        join(
            |format| {
                let params = space(&pcm, format, None).ok()?;
                let min = params.get_channels_min().ok()?;
                let max = params.get_channels_max().ok()?.min(MAX_CHANNELS);
                Some(u16::try_from(min).ok()?..=u16::try_from(max).ok()?)
            },
            |format, channels, rate| {
                space(&pcm, format, Some(channels))
                    .is_ok_and(|params| params.test_rate(rate).is_ok())
            },
        )
    };
    // What the converter keeps of each format: a 24-bit converter in 32-bit slots takes
    // 32-bit samples and drops their low byte. The device opens once at a time.
    let bits = SampleFormat::ALL
        .into_iter()
        .filter(|format| tuples.iter().any(|tuple| tuple.format == *format))
        .filter_map(|format| Some((format, significant_bits(&device.pcm_name(), format)?)))
        .collect::<Vec<_>>();
    Ok(tuples
        .into_iter()
        .map(|tuple| OutputTuple {
            valid_bits: bits
                .iter()
                .find(|(format, _)| *format == tuple.format)
                .map_or(tuple.valid_bits, |(_, valid)| {
                    (*valid).min(tuple.valid_bits)
                }),
            ..tuple
        })
        .collect())
}

/// The bits of `format` the device's converter takes, as its driver declares them; None
/// where it doesn't.
#[allow(unsafe_code)] // alsa-lib's hw_params, which the alsa crate doesn't read this from.
fn significant_bits(pcm_name: &str, format: SampleFormat) -> Option<u8> {
    use alsa_sys as sys;
    let name = std::ffi::CString::new(pcm_name).ok()?;
    let mut pcm = std::ptr::null_mut();
    if unsafe {
        sys::snd_pcm_open(
            &raw mut pcm,
            name.as_ptr(),
            sys::SND_PCM_STREAM_PLAYBACK,
            sys::SND_PCM_NONBLOCK as i32,
        )
    } < 0
    {
        return None;
    }
    let mut params = std::ptr::null_mut();
    let bits = unsafe {
        let bits = (sys::snd_pcm_hw_params_malloc(&raw mut params) >= 0
            && sys::snd_pcm_hw_params_any(pcm, params) >= 0
            && sys::snd_pcm_hw_params_set_access(pcm, params, sys::SND_PCM_ACCESS_RW_INTERLEAVED)
                >= 0
            && sys::snd_pcm_hw_params_set_format(pcm, params, alsa_format(format) as _) >= 0)
            .then(|| sys::snd_pcm_hw_params_get_sbits(params));
        if !params.is_null() {
            sys::snd_pcm_hw_params_free(params);
        }
        sys::snd_pcm_close(pcm);
        bits
    };
    bits.and_then(|bits| u8::try_from(bits).ok())
        .filter(|bits| *bits > 0)
}

/// The tuples from a device's answers: the channel counts it takes in a format, and whether it
/// takes a rate in that format with that many channels.
fn join(
    channels: impl Fn(SampleFormat) -> Option<RangeInclusive<u16>>,
    takes: impl Fn(SampleFormat, u16, u32) -> bool,
) -> Vec<OutputTuple> {
    let mut tuples = Vec::new();
    for format in SampleFormat::ALL {
        for channels in channels(format).into_iter().flatten() {
            tuples.extend(
                RATES
                    .into_iter()
                    .filter(|&rate| takes(format, channels, rate))
                    .map(|rate| OutputTuple {
                        format,
                        valid_bits: format.bits(),
                        rate,
                        channels,
                        channel_mask: None,
                    }),
            );
        }
    }
    tuples
}

/// What the hardware runs at while alsasink has `device` open, as the kernel reports it; None
/// while the device is closed or not set up. alsasink asks for the nearest rate and never
/// compares, so this is how a wrong rate shows.
pub fn readback(device: &AlsaDevice) -> Result<Option<OutputTuple>, String> {
    let path = format!(
        "/proc/asound/card{}/pcm{}p/sub0/hw_params",
        device.index, device.device
    );
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
    parse_hw_params(&text)
}

fn parse_hw_params(text: &str) -> Result<Option<OutputTuple>, String> {
    let text = text.trim();
    if text == "closed" || text == "no setup" {
        return Ok(None);
    }
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
            .ok_or_else(|| format!("The hardware state has no {name}"))
    };
    let format = field("format")?;
    let Ok(alsa_format) = format.parse::<Format>();
    let format = SampleFormat::ALL
        .into_iter()
        .find(|candidate| self::alsa_format(*candidate) == alsa_format)
        .ok_or_else(|| format!("The hardware runs in {format}"))?;
    let channels = field("channels")?;
    let channels = channels
        .parse()
        .map_err(|_| format!("The hardware runs {channels} channels"))?;
    // "44100 (44100/1)": the exact rate is the fraction.
    let rate = field("rate")?;
    let (num, den) = rate
        .split_once('(')
        .and_then(|(_, fraction)| fraction.strip_suffix(')')?.split_once('/'))
        .and_then(|(num, den)| Some((num.parse::<u32>().ok()?, den.parse::<u32>().ok()?)))
        .ok_or_else(|| format!("The hardware runs at {rate}"))?;
    if den == 0 || num % den != 0 {
        return Err(format!("The hardware runs at {num}/{den} Hz"));
    }
    Ok(Some(OutputTuple {
        format,
        valid_bits: format.bits(),
        rate: num / den,
        channels,
        channel_mask: None,
    }))
}

/// A card's hardware volume: the simple mixer element that sets its level. Rufin's volume
/// scales the level the card had when Rufin took it, so a held card never plays louder than
/// the audio server left it; the card gets that level back when Rufin lets go.
pub struct HardwareVolume {
    mixer: Mixer,
    element: SelemId,
    scale: Scale,
    mute: bool,
    /// The level and mute the card had when opened.
    base: i64,
    base_muted: bool,
}

impl HardwareVolume {
    /// None for a card with no playback volume of its own.
    pub fn open(device: &AlsaDevice) -> Result<Option<Self>, alsa::Error> {
        let mixer = Mixer::new(&format!("hw:{}", device.index), false)?;
        let found = {
            let element = ["Master", "PCM"]
                .into_iter()
                .find_map(|name| {
                    mixer
                        .find_selem(&SelemId::new(name, 0))
                        .filter(Selem::has_playback_volume)
                })
                .or_else(|| {
                    mixer
                        .iter()
                        .filter_map(Selem::new)
                        .find(Selem::has_playback_volume)
                });
            element.and_then(|element| {
                Some((
                    element.get_id(),
                    Scale::of(&element)?,
                    element.has_playback_switch(),
                ))
            })
        };
        let Some((element, scale, mute)) = found else {
            return Ok(None);
        };
        let mut volume = Self {
            mixer,
            element,
            scale,
            mute,
            base: 0,
            base_muted: false,
        };
        let element = volume.element()?;
        let base = match scale {
            Scale::Db { .. } => element.get_playback_vol_db(SelemChannelId::FrontLeft)?.0,
            Scale::Raw { .. } => element.get_playback_volume(SelemChannelId::FrontLeft)?,
        };
        let base_muted = mute && element.get_playback_switch(SelemChannelId::FrontLeft)? == 0;
        (volume.base, volume.base_muted) = (base, base_muted);
        Ok(Some(volume))
    }

    /// The level the card had when opened, scaled by `gain`, a linear factor up to 1.
    pub fn set_gain(&self, gain: f64) -> Result<(), alsa::Error> {
        let element = self.element()?;
        let value = self.scale.scaled(self.base, gain);
        match self.scale {
            Scale::Db { .. } => element.set_playback_db_all(MilliBel(value), Round::Floor),
            Scale::Raw { .. } => element.set_playback_volume_all(value),
        }
    }

    /// Whether the element has a switch; without one, a muted direct output sends silence.
    pub fn can_mute(&self) -> bool {
        self.mute
    }

    /// A card the audio server left muted stays muted.
    pub fn set_muted(&self, muted: bool) -> Result<(), alsa::Error> {
        self.element()?
            .set_playback_switch_all(i32::from(!(muted || self.base_muted)))
    }

    fn element(&self) -> Result<Selem<'_>, alsa::Error> {
        self.mixer
            .find_selem(&self.element)
            .ok_or_else(|| alsa::Error::unsupported("snd_mixer_find_selem"))
    }
}

impl Drop for HardwareVolume {
    fn drop(&mut self) {
        let _ = self.set_gain(1.0);
        if self.mute {
            let _ = self.set_muted(false);
        }
    }
}

/// A mixer element's range.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scale {
    /// In hundredths of a dB.
    Db { min: i64, max: i64 },
    /// No dB information: the register is taken as linear.
    Raw { min: i64, max: i64 },
}

impl Scale {
    /// None for an element without a range.
    fn of(element: &Selem) -> Option<Self> {
        let (MilliBel(min), MilliBel(max)) = element.get_playback_db_range();
        if min < max {
            return Some(Self::Db { min, max });
        }
        let (min, max) = element.get_playback_volume_range();
        (min < max).then_some(Self::Raw { min, max })
    }

    /// `base` scaled by `gain`, rounded down and never above `base`.
    fn scaled(self, base: i64, gain: f64) -> i64 {
        let (Self::Db { min, max } | Self::Raw { min, max }) = self;
        if gain <= 0.0 {
            return min;
        }
        let gain = gain.min(1.0);
        let value = match self {
            Self::Db { .. } => base + (2000.0 * gain.log10()).floor() as i64,
            Self::Raw { .. } => min + ((base - min) as f64 * gain).floor() as i64,
        };
        value.clamp(min, max.min(base))
    }
}

/// Calls `removed` once when card `index` goes away, watching its control device from the
/// thread-default main context. Volume and other control events are read and dropped.
/// The watch is a source on the calling thread's own context, which that thread destroys.
pub(super) fn watch_removal(
    index: u32,
    removed: impl FnOnce() + 'static,
) -> Result<gstreamer::glib::Source, String> {
    let ctl = Ctl::new(&format!("hw:{index}"), true).map_err(|error| error.to_string())?;
    ctl.subscribe_events(true)
        .map_err(|error| error.to_string())?;
    let fds = ctl.get().map_err(|error| error.to_string())?;
    let [fd] = fds[..] else {
        return Err(format!(
            "Card {index}'s control device has {} descriptors",
            fds.len()
        ));
    };
    // On the hold thread's own context: the default one belongs to the app's main loop.
    let context = gstreamer::glib::MainContext::thread_default()
        .ok_or("The card hold runs without its own main context")?;
    let mut watched = gstreamer::glib::thread_guard::ThreadGuard::new((ctl, Some(removed)));
    let source = glib_unix::fd_source_new(
        fd.fd,
        IOCondition::IN | IOCondition::ERR | IOCondition::HUP | IOCondition::NVAL,
        Some("rufin-card-removal"),
        gstreamer::glib::Priority::DEFAULT,
        move |_, condition| {
            let (ctl, removed) = watched.get_mut();
            let gone = condition
                .intersects(IOCondition::ERR | IOCondition::HUP | IOCondition::NVAL)
                || loop {
                    match ctl.read() {
                        Ok(Some(_)) => continue,
                        Ok(None) => break false,
                        Err(error) => {
                            break std::io::Error::from_raw_os_error(error.errno()).kind()
                                != std::io::ErrorKind::WouldBlock;
                        }
                    }
                };
            if !gone {
                return ControlFlow::Continue;
            }
            if let Some(removed) = removed.take() {
                removed();
            }
            ControlFlow::Break
        },
    );
    source.attach(Some(&context));
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuple(format: SampleFormat, rate: u32, channels: u16) -> OutputTuple {
        OutputTuple {
            format,
            valid_bits: format.bits(),
            rate,
            channels,
            channel_mask: None,
        }
    }

    #[test]
    fn hw_params_read_back_what_the_hardware_runs() {
        let running = "access: RW_INTERLEAVED\nformat: S32_LE\nsubformat: STD\nchannels: 2\n\
                       rate: 96000 (96000/1)\nperiod_size: 960\nbuffer_size: 19200\n";
        assert_eq!(
            parse_hw_params(running),
            Ok(Some(tuple(SampleFormat::S32, 96000, 2)))
        );
        let packed = running.replace("S32_LE", "S24_3LE");
        assert_eq!(
            parse_hw_params(&packed),
            Ok(Some(tuple(SampleFormat::S24Packed, 96000, 2)))
        );
        assert_eq!(parse_hw_params("closed\n"), Ok(None));
        assert_eq!(parse_hw_params("no setup\n"), Ok(None));
        assert!(parse_hw_params(&running.replace("S32_LE", "FLOAT_LE")).is_err());
        assert_eq!(
            parse_hw_params(&running.replace("96000 (96000/1)", "44100 (88200/2)")),
            Ok(Some(tuple(SampleFormat::S32, 44100, 2)))
        );
        assert!(parse_hw_params(&running.replace("96000 (96000/1)", "6857 (48000/7)")).is_err());
    }

    #[test]
    fn tuples_join_what_a_device_takes_per_format() {
        // A USB DAC whose 16-bit alt setting stops at 48 kHz and whose 24-bit one reaches 96.
        let tuples = join(
            |format| match format {
                SampleFormat::S16 => Some(1..=2),
                SampleFormat::S24Packed => Some(2..=2),
                _ => None,
            },
            |format, channels, rate| match format {
                SampleFormat::S16 => channels == 2 && matches!(rate, 44100 | 48000),
                _ => matches!(rate, 44100 | 48000 | 96000),
            },
        );
        assert_eq!(
            tuples,
            [
                tuple(SampleFormat::S16, 44100, 2),
                tuple(SampleFormat::S16, 48000, 2),
                tuple(SampleFormat::S24Packed, 44100, 2),
                tuple(SampleFormat::S24Packed, 48000, 2),
                tuple(SampleFormat::S24Packed, 96000, 2),
            ]
        );
    }

    #[test]
    fn an_eld_lists_the_formats_a_display_decodes() {
        // Version 2, 8-byte name, three descriptors: LPCM 2 ch, AC-3 6 ch, E-AC-3 8 ch.
        let mut eld = vec![0x10, 0, 0x08, 0, 0x68, 0x30, 0, 0];
        eld.resize(20, 0);
        eld.extend(b"Receiver");
        eld.extend([0x09, 0x07, 0x07, 0x15, 0x07, 0x50, 0x57, 0x06, 0x00]);
        assert_eq!(
            short_audio_descriptors(&eld).collect::<Vec<_>>(),
            [(1, 0x07), (2, 0x07), (10, 0x06)]
        );
        assert_eq!(short_audio_descriptors(&[0; 36]).count(), 0);
    }

    #[test]
    fn output_properties_name_the_card() {
        gst::init().unwrap();
        let pipewire = gst::Structure::builder("pipewire-proplist")
            .field("api.alsa.path", "front:2")
            .field("api.alsa.pcm.card", "2")
            .field("alsa.card", "2")
            .field("alsa.device", "0")
            .build();
        assert_eq!(alsa_location(&pipewire), Some((2, 0)));
        let native = gst::Structure::builder("pipewire-proplist")
            .field("api.alsa.pcm.card", "1")
            .field("api.alsa.pcm.device", "3")
            .build();
        assert_eq!(alsa_location(&native), Some((1, 3)));
        let bluetooth = gst::Structure::builder("pulse-proplist")
            .field("device.api", "bluez5")
            .build();
        assert_eq!(alsa_location(&bluetooth), None);
    }

    #[test]
    fn volume_scales_the_level_the_card_had_and_never_exceeds_it() {
        let db = Scale::Db { min: -6000, max: 0 };
        // Half the amplitude is 6.02 dB down, rounded down to the next hundredth.
        assert_eq!(db.scaled(-1000, 0.5), -1603);
        assert_eq!(db.scaled(-1000, 1.0), -1000);
        assert_eq!(db.scaled(-1000, 2.0), -1000);
        assert_eq!(db.scaled(-5500, 0.1), -6000);
        assert_eq!(db.scaled(-1000, 0.0), -6000);
        let raw = Scale::Raw { min: 0, max: 100 };
        assert_eq!(raw.scaled(80, 0.5), 40);
        assert_eq!(raw.scaled(80, 1.0), 80);
    }
}
