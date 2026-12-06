//! What Rufin reads and sets on a Windows audio endpoint through WASAPI: whether it allows
//! exclusive streams, the exact tuples it takes in exclusive mode, whether an exclusive stream
//! holds it, and its hardware volume.
#![allow(unsafe_code)] // COM calls.

use super::{OutputTuple, SampleFormat};
use ::windows::Win32::Foundation::{PROPERTYKEY, S_OK};
use ::windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use ::windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
    ENDPOINT_HARDWARE_SUPPORT_MUTE, ENDPOINT_HARDWARE_SUPPORT_VOLUME, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0,
};
use ::windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use ::windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PropVariantToBooleanWithDefault,
};
use ::windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use ::windows::core::{GUID, HSTRING, Result};

/// wasapi2's own exclusive probe (gstwasapi2util.cpp): the rates and channel counts it opens
/// without converting.
const RATES: [u32; 6] = [44100, 48000, 88200, 96000, 176400, 192000];
const CHANNELS: [u16; 4] = [1, 2, 6, 8];

/// "Allow applications to take exclusive control of this device", in the endpoint's Advanced
/// properties; unset means allowed.
const ALLOW_EXCLUSIVE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc),
    pid: 3,
};

/// Calls `f` with endpoint `id`, COM set up on the calling thread for the call.
pub fn with_endpoint<T>(id: &str, f: impl FnOnce(&IMMDevice) -> Result<T>) -> Result<T> {
    // SAFETY: balanced below once every COM object of the call is released. On a thread
    // already in another apartment it fails and leaves that apartment as it is.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = (|| {
        // SAFETY: plain COM calls on objects owned by this scope.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
        f(&unsafe { enumerator.GetDevice(&HSTRING::from(id)) }?)
    })();
    if initialized {
        // SAFETY: pairs the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

pub fn allows_exclusive(device: &IMMDevice) -> Result<bool> {
    // SAFETY: the value is read, then cleared before it goes out of scope.
    unsafe {
        let mut value = device
            .OpenPropertyStore(STGM_READ)?
            .GetValue(&ALLOW_EXCLUSIVE)?;
        let allowed = PropVariantToBooleanWithDefault(&value, true).as_bool();
        PropVariantClear(&mut value)?;
        Ok(allowed)
    }
}

/// The tuples the endpoint takes in exclusive mode.
pub fn probe(device: &IMMDevice) -> Result<Vec<OutputTuple>> {
    // SAFETY: plain COM calls; each format outlives its call.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }?;
    let mut tuples = Vec::new();
    for format in SampleFormat::ALL {
        for channels in CHANNELS {
            for rate in RATES {
                let wave = wave_format(format, rate, channels);
                let wave = std::ptr::from_ref(&wave).cast::<WAVEFORMATEX>();
                if unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, wave, None) }
                    == S_OK
                {
                    tuples.push(OutputTuple {
                        format,
                        valid_bits: format.bits(),
                        rate,
                        channels,
                        channel_mask: None,
                    });
                }
            }
        }
    }
    Ok(tuples)
}

/// The format as WASAPI describes it, with the channel layout wasapi2 asks for.
fn wave_format(format: SampleFormat, rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let container = match format {
        SampleFormat::S16 => 16,
        SampleFormat::S24Packed => 24,
        SampleFormat::S24 | SampleFormat::S32 => 32,
    };
    let block = container / 8 * channels;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * u32::from(block),
            nBlockAlign: block,
            wBitsPerSample: container,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: format.bits().into(),
        },
        // Mono, stereo, 5.1 and 7.1 (KSAUDIO_SPEAKER_*).
        dwChannelMask: match channels {
            1 => 0x4,
            2 => 0x3,
            6 => 0x3f,
            _ => 0xff,
        },
        SubFormat: KSDATAFORMAT_SUBTYPE_PCM,
    }
}

/// Whether an exclusive stream holds the endpoint: a shared client, never started, then
/// can't initialize. Leaves the stream that holds it undisturbed.
pub fn held_exclusively(device: &IMMDevice) -> Result<bool> {
    // SAFETY: plain COM calls; the mix format is freed after its last use.
    let initialized = unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.GetMixFormat().and_then(|format| {
            let result = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, format, None);
            CoTaskMemFree(Some(format.cast_const().cast()));
            result
        })
    };
    match initialized {
        Ok(()) => Ok(false),
        Err(error) if error.code() == AUDCLNT_E_DEVICE_IN_USE => Ok(true),
        Err(error) => Err(error),
    }
}

/// An endpoint's hardware volume, as it was when Rufin took the endpoint: Rufin's volume
/// scales that level, so the endpoint never plays louder than it was left.
#[derive(Clone, Copy, Debug)]
pub struct HardwareVolume {
    /// In dB.
    base: f32,
    min: f32,
    step: f32,
    mute: bool,
    base_muted: bool,
}

impl HardwareVolume {
    /// None where the endpoint's level is the audio engine's, which exclusive streams bypass.
    pub fn read(device: &IMMDevice) -> Result<Option<Self>> {
        // SAFETY: plain COM calls with locals for out parameters.
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let support = volume.QueryHardwareSupport()?;
            if support & ENDPOINT_HARDWARE_SUPPORT_VOLUME == 0 {
                return Ok(None);
            }
            let (mut min, mut max, mut step) = (0.0, 0.0, 0.0);
            volume.GetVolumeRange(&mut min, &mut max, &mut step)?;
            Ok(Some(Self {
                base: volume.GetMasterVolumeLevel()?,
                min,
                step,
                mute: support & ENDPOINT_HARDWARE_SUPPORT_MUTE != 0,
                base_muted: volume.GetMute()?.as_bool(),
            }))
        }
    }

    /// Whether the hardware mutes; without it, a muted direct output sends silence.
    pub fn can_mute(&self) -> bool {
        self.mute
    }

    /// Sets the level it had scaled by `gain`, a linear factor up to 1, and the hardware mute;
    /// an endpoint left muted stays muted.
    pub fn apply(&self, device: &IMMDevice, gain: f64, muted: bool) -> Result<()> {
        // SAFETY: plain COM calls without an event context.
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            volume.SetMasterVolumeLevel(self.level(gain), std::ptr::null())?;
            if self.mute {
                volume.SetMute(muted || self.base_muted, std::ptr::null())?;
            }
        }
        Ok(())
    }

    /// The level for `gain`, whole hardware steps below the level it had.
    fn level(&self, gain: f64) -> f32 {
        if gain >= 1.0 {
            return self.base;
        }
        if gain <= 0.0 {
            return self.min;
        }
        let down = (-20.0 * gain.log10()) as f32;
        let down = if self.step > 0.0 {
            (down / self.step).ceil() * self.step
        } else {
            down
        };
        (self.base - down).max(self.min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_scales_the_level_the_endpoint_had_and_never_exceeds_it() {
        let volume = HardwareVolume {
            base: -10.0,
            min: -60.0,
            step: 1.5,
            mute: true,
            base_muted: false,
        };
        // Half the amplitude is 6.02 dB down, taken to the next whole step below.
        assert_eq!(volume.level(0.5), -17.5);
        assert_eq!(volume.level(1.0), -10.0);
        assert_eq!(volume.level(2.0), -10.0);
        assert_eq!(volume.level(0.001), -60.0);
        assert_eq!(volume.level(0.0), -60.0);
    }
}
