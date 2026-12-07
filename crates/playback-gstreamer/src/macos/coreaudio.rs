//! What Rufin reads and sets on a CoreAudio device: hog mode, the nominal rate, the physical
//! format of each output stream, and the device's volume.
#![allow(unsafe_code)] // CoreAudio property calls.

use super::SampleFormat;
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectHasProperty,
    AudioObjectID, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectSetPropertyData, AudioStreamRangedDescription, kAudioDevicePropertyHogMode,
    kAudioDevicePropertyMute, kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyStreams,
    kAudioDevicePropertyVolumeDecibels, kAudioDevicePropertyVolumeRangeDecibels,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioStreamPropertyAvailablePhysicalFormats,
    kAudioStreamPropertyPhysicalFormat,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, AudioValueRange, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsNonMixable, kAudioFormatLinearPCM,
};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

/// Every rate music is published at; a stream's ranges are asked for each exactly.
const RATES: [u32; 17] = [
    8000, 11025, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000,
    352800, 384000, 705600, 768000,
];
/// How long a device may take to report a rate or format Rufin set.
const SETTLE: Duration = Duration::from_secs(2);

/// A CoreAudio status, shown as its four characters where it has them.
#[derive(Clone, Copy, Debug)]
pub struct Status(i32);

impl std::fmt::Display for Status {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bytes = self.0.to_be_bytes();
        if bytes
            .iter()
            .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
        {
            write!(
                formatter,
                "CoreAudio error '{}'",
                String::from_utf8_lossy(&bytes)
            )
        } else {
            write!(formatter, "CoreAudio error {}", self.0)
        }
    }
}

type Result<T> = std::result::Result<T, Status>;

fn address(selector: u32, scope: u32, element: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: element,
    }
}

fn checked(status: i32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(Status(status))
    }
}

fn get<T: Copy>(object: AudioObjectID, address: AudioObjectPropertyAddress) -> Result<T> {
    let mut value = MaybeUninit::<T>::uninit();
    let mut size = size_of::<T>() as u32;
    // SAFETY: the buffer holds `size` bytes, and CoreAudio writes at most that many.
    checked(unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(value.as_mut_ptr().cast::<c_void>()),
        )
    })?;
    if size as usize != size_of::<T>() {
        return Err(Status(-50)); // paramErr: not a value of this type.
    }
    // SAFETY: CoreAudio filled every byte of it.
    Ok(unsafe { value.assume_init() })
}

fn get_list<T: Copy>(object: AudioObjectID, address: AudioObjectPropertyAddress) -> Result<Vec<T>> {
    let mut size = 0_u32;
    // SAFETY: plain size query.
    checked(unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    })?;
    let mut values = Vec::<T>::with_capacity(size as usize / size_of::<T>());
    if values.capacity() == 0 {
        return Ok(values);
    }
    let mut size = (values.capacity() * size_of::<T>()) as u32;
    // SAFETY: the vector holds `size` bytes, and CoreAudio writes at most that many; the
    // length is set to the whole values it wrote.
    unsafe {
        checked(AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(values.as_mut_ptr().cast::<c_void>()),
        ))?;
        values.set_len(size as usize / size_of::<T>());
    }
    Ok(values)
}

fn set<T: Copy>(object: AudioObjectID, address: AudioObjectPropertyAddress, value: T) -> Result<T> {
    let mut value = value;
    // SAFETY: the value outlives the call; CoreAudio may write the property's new value back.
    checked(unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            NonNull::from(&mut value).cast::<c_void>(),
        )
    })?;
    Ok(value)
}

fn settable(object: AudioObjectID, address: AudioObjectPropertyAddress) -> bool {
    let mut settable = 0;
    // SAFETY: plain property queries.
    unsafe {
        AudioObjectHasProperty(object, NonNull::from(&address))
            && AudioObjectIsPropertySettable(
                object,
                NonNull::from(&address),
                NonNull::from(&mut settable),
            ) == 0
            && settable != 0
    }
}

fn global(selector: u32) -> AudioObjectPropertyAddress {
    address(
        selector,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    )
}

pub fn own_pid() -> i32 {
    std::process::id() as i32
}

/// The process that has the device to itself, if one has.
pub fn hog_owner(device: AudioObjectID) -> Result<Option<i32>> {
    get::<i32>(device, global(kAudioDevicePropertyHogMode)).map(|pid| (pid != -1).then_some(pid))
}

pub fn hog_settable(device: AudioObjectID) -> bool {
    settable(device, global(kAudioDevicePropertyHogMode))
}

/// Gives this process the device to itself, or lets go of it. Setting hog mode toggles it,
/// so it is set only when it has to change, and read back.
pub fn set_hog(device: AudioObjectID, take: bool) -> std::result::Result<(), String> {
    let owner = hog_owner(device).map_err(|status| status.to_string())?;
    match (owner, take) {
        (None, true) => {}
        (Some(pid), false) if pid == own_pid() => {}
        (Some(pid), true) if pid == own_pid() => return Ok(()),
        (Some(pid), true) => return Err(format!("process {pid} has it to itself")),
        (_, false) => return Ok(()),
    }
    set(device, global(kAudioDevicePropertyHogMode), own_pid())
        .map_err(|status| status.to_string())?;
    let wanted = take.then(own_pid);
    match hog_owner(device).map_err(|status| status.to_string())? {
        owner if owner == wanted => Ok(()),
        Some(pid) => Err(format!("process {pid} has it to itself")),
        None => Err("macOS didn't give it to Rufin alone".into()),
    }
}

pub fn nominal_rate(device: AudioObjectID) -> Result<f64> {
    get(device, global(kAudioDevicePropertyNominalSampleRate))
}

pub fn output_streams(device: AudioObjectID) -> Result<Vec<AudioObjectID>> {
    get_list(
        device,
        address(
            kAudioDevicePropertyStreams,
            kAudioObjectPropertyScopeOutput,
            kAudioObjectPropertyElementMain,
        ),
    )
}

pub fn physical_format(stream: AudioObjectID) -> Result<AudioStreamBasicDescription> {
    get(stream, global(kAudioStreamPropertyPhysicalFormat))
}

/// How a physical format stores a sample. Rufin sends float, which CoreAudio turns into it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Kind {
    float: bool,
    bits: u32,
    bytes: u32,
}

impl Kind {
    pub fn of(format: &AudioStreamBasicDescription) -> Option<Self> {
        if format.mFormatID != kAudioFormatLinearPCM || format.mChannelsPerFrame == 0 {
            return None;
        }
        let bytes = if format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0 {
            format.mBytesPerFrame
        } else {
            format.mBytesPerFrame / format.mChannelsPerFrame
        };
        Some(Self {
            float: format.mFormatFlags & kAudioFormatFlagIsFloat != 0,
            bits: format.mBitsPerChannel,
            bytes,
        })
    }

    /// The tuple format standing for it, and the bits a sample keeps on the way: what reaches
    /// CoreAudio is float, exact for up to 24 bits.
    pub fn sample_format(self) -> Option<(SampleFormat, u8)> {
        match (self.float, self.bits, self.bytes) {
            (false, 16, 2) => Some((SampleFormat::S16, 16)),
            (false, 24, 3) => Some((SampleFormat::S24Packed, 24)),
            (false, 24, 4) => Some((SampleFormat::S24, 24)),
            (_, 32, 4) => Some((SampleFormat::S32, 24)),
            _ => None,
        }
    }
}

/// One way to run the device: its rate, and the physical format of each output stream.
#[derive(Clone, Debug)]
pub struct Setting {
    pub rate: u32,
    pub kind: Kind,
    pub formats: Vec<AudioStreamBasicDescription>,
}

/// Every rate and format the device's output streams all take: integer formats ahead of
/// float, and mixable ones ahead of those only hog mode allows.
pub fn settings(streams: &[AudioObjectID]) -> Result<Vec<Setting>> {
    let mut available = streams
        .iter()
        .map(|stream| {
            let mut formats = get_list::<AudioStreamRangedDescription>(
                *stream,
                global(kAudioStreamPropertyAvailablePhysicalFormats),
            )?;
            formats.retain(|format| {
                Kind::of(&format.mFormat)
                    .and_then(Kind::sample_format)
                    .is_some()
            });
            formats.sort_by_key(|format| {
                (
                    format.mFormat.mFormatFlags & kAudioFormatFlagIsFloat != 0,
                    format.mFormat.mFormatFlags & kAudioFormatFlagIsNonMixable != 0,
                )
            });
            Ok(formats)
        })
        .collect::<Result<Vec<_>>>()?;
    let Some(first) = available.first_mut().map(std::mem::take) else {
        return Ok(Vec::new());
    };
    let at = |format: &AudioStreamRangedDescription, rate: u32| {
        let range = format.mSampleRateRange;
        let rate = f64::from(rate);
        if range.mMinimum > 0.0 {
            (range.mMinimum..=range.mMaximum).contains(&rate)
        } else {
            format.mFormat.mSampleRate == rate
        }
    };
    let mut settings = Vec::<Setting>::new();
    for rate in RATES {
        for format in first.iter().filter(|format| at(format, rate)) {
            let Some(kind) = Kind::of(&format.mFormat) else {
                continue;
            };
            if settings
                .iter()
                .any(|setting| setting.rate == rate && setting.kind == kind)
            {
                continue;
            }
            let others = available[1..]
                .iter()
                .map(|formats| {
                    formats
                        .iter()
                        .find(|other| Kind::of(&other.mFormat) == Some(kind) && at(other, rate))
                        .map(|other| other.mFormat)
                })
                .collect::<Option<Vec<_>>>();
            if let Some(others) = others {
                let formats = std::iter::once(format.mFormat)
                    .chain(others)
                    .map(|format| AudioStreamBasicDescription {
                        mSampleRate: f64::from(rate),
                        ..format
                    })
                    .collect();
                settings.push(Setting {
                    rate,
                    kind,
                    formats,
                });
            }
        }
    }
    Ok(settings)
}

/// The rate and physical formats the device runs at.
#[derive(Clone, Debug)]
pub struct Running {
    pub rate: f64,
    pub formats: Vec<AudioStreamBasicDescription>,
}

impl Running {
    pub fn read(device: AudioObjectID, streams: &[AudioObjectID]) -> Result<Self> {
        Ok(Self {
            rate: nominal_rate(device)?,
            formats: streams
                .iter()
                .map(|stream| physical_format(*stream))
                .collect::<Result<_>>()?,
        })
    }

    pub fn matches(&self, rate: f64, formats: &[AudioStreamBasicDescription]) -> bool {
        self.rate == rate
            && self.formats.len() == formats.len()
            && self.formats.iter().zip(formats).all(|(running, wanted)| {
                running.mSampleRate == wanted.mSampleRate
                    && Kind::of(running) == Kind::of(wanted)
                    && running.mChannelsPerFrame == wanted.mChannelsPerFrame
            })
    }
}

/// Sets the physical formats and the nominal rate, then waits until the device reports both.
pub fn run_at(
    device: AudioObjectID,
    streams: &[AudioObjectID],
    rate: f64,
    formats: &[AudioStreamBasicDescription],
) -> std::result::Result<(), String> {
    if Running::read(device, streams).is_ok_and(|running| running.matches(rate, formats)) {
        return Ok(());
    }
    for (stream, format) in streams.iter().zip(formats) {
        set(*stream, global(kAudioStreamPropertyPhysicalFormat), *format)
            .map_err(|status| format!("its bit depth can't be set: {status}"))?;
    }
    set(device, global(kAudioDevicePropertyNominalSampleRate), rate)
        .map_err(|status| format!("{rate} Hz can't be set: {status}"))?;
    let started = Instant::now();
    loop {
        let running = Running::read(device, streams).map_err(|status| status.to_string())?;
        if running.matches(rate, formats) {
            return Ok(());
        }
        if started.elapsed() > SETTLE {
            return Err(format!(
                "it stays at {} Hz instead of {rate} Hz",
                running.rate
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A device's own volume, as it was when Rufin took the device: Rufin's volume scales that
/// level, so the device never plays louder than it was left, and gets it back on release.
#[derive(Debug)]
pub struct HardwareVolume {
    device: AudioObjectID,
    /// The main element, or each channel where the device has no main volume; each with
    /// its level in dB when held.
    elements: Vec<(u32, f32)>,
    /// The lowest level, in dB.
    min: f32,
    /// The elements with a mute, and whether each was muted.
    mutes: Vec<(u32, bool)>,
}

fn output(selector: u32, element: u32) -> AudioObjectPropertyAddress {
    address(selector, kAudioObjectPropertyScopeOutput, element)
}

impl HardwareVolume {
    /// None for a device without a volume of its own.
    pub fn read(device: AudioObjectID, channels: u32) -> Result<Option<Self>> {
        let candidates = |selector| {
            let main = kAudioObjectPropertyElementMain;
            if settable(device, output(selector, main)) {
                vec![main]
            } else {
                (1..=channels)
                    .filter(|channel| settable(device, output(selector, *channel)))
                    .collect()
            }
        };
        let elements = candidates(kAudioDevicePropertyVolumeDecibels)
            .into_iter()
            .map(|element| {
                let level =
                    get::<f32>(device, output(kAudioDevicePropertyVolumeDecibels, element))?;
                let range = get::<AudioValueRange>(
                    device,
                    output(kAudioDevicePropertyVolumeRangeDecibels, element),
                )?;
                Ok((element, level, range.mMinimum as f32))
            })
            .collect::<Result<Vec<_>>>()?;
        if elements.is_empty() {
            return Ok(None);
        }
        let mutes = candidates(kAudioDevicePropertyMute)
            .into_iter()
            .map(|element| {
                get::<u32>(device, output(kAudioDevicePropertyMute, element))
                    .map(|muted| (element, muted != 0))
            })
            .collect::<Result<_>>()?;
        Ok(Some(Self {
            device,
            min: elements
                .iter()
                .map(|(_, _, min)| *min)
                .fold(f32::INFINITY, f32::min),
            elements: elements
                .into_iter()
                .map(|(element, level, _)| (element, level))
                .collect(),
            mutes,
        }))
    }

    /// Whether the device mutes; without it, a muted direct output sends silence.
    pub fn can_mute(&self) -> bool {
        !self.mutes.is_empty()
    }

    /// Sets the level it had scaled by `gain`, a linear factor up to 1, and its mute; a
    /// device left muted stays muted.
    pub fn apply(&self, gain: f64, muted: bool) -> Result<()> {
        for (element, base) in &self.elements {
            let level = if gain >= 1.0 {
                *base
            } else if gain <= 0.0 {
                self.min
            } else {
                (*base + (20.0 * gain.log10()) as f32).max(self.min)
            };
            set(
                self.device,
                output(kAudioDevicePropertyVolumeDecibels, *element),
                level,
            )?;
        }
        for (element, base_muted) in &self.mutes {
            set(
                self.device,
                output(kAudioDevicePropertyMute, *element),
                u32::from(muted || *base_muted),
            )?;
        }
        Ok(())
    }
}
