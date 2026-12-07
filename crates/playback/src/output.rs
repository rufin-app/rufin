//! What an output Rufin holds for itself takes: the exact sample formats, rates and layouts.

use serde::{Deserialize, Serialize};

/// An integer sample format, as the hardware stores it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum SampleFormat {
    S16,
    /// 24 bits in three bytes.
    S24Packed,
    /// 24 bits in the low three bytes of four.
    S24,
    S32,
}

impl SampleFormat {
    pub const ALL: [Self; 4] = [Self::S16, Self::S24Packed, Self::S24, Self::S32];

    /// GStreamer's name for it, little-endian as every supported output is.
    pub fn gst_name(self) -> &'static str {
        match self {
            Self::S16 => "S16LE",
            Self::S24Packed => "S24LE",
            Self::S24 => "S24_32LE",
            Self::S32 => "S32LE",
        }
    }

    pub fn bits(self) -> u8 {
        match self {
            Self::S16 => 16,
            Self::S24Packed | Self::S24 => 24,
            Self::S32 => 32,
        }
    }
}

/// What a stream decodes to.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DecodedFormat {
    pub float: bool,
    pub bits: u8,
    pub rate: u32,
    pub channels: u16,
}

/// What a session holding an output for bit-perfect playback learns of it; the setup keeps
/// what its last check learned.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct HeldOutput {
    pub tuples: Vec<OutputTuple>,
    /// It has a level of its own, which Rufin's volume sets.
    pub own_volume: bool,
    /// Compressed formats the receiver behind it decodes, as the output reports them.
    pub receiver_codecs: Vec<ReceiverCodec>,
    /// It can't tell what its receiver decodes (S/PDIF): its user says.
    pub asks_receiver: bool,
    /// Whether it plays in its full mode, where it has a basic one beside it.
    pub full_mode: Option<bool>,
}

/// A compressed format a receiver decodes from the IEC 61937 bursts it is sent.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum ReceiverCodec {
    Ac3,
    Eac3,
    Dts,
}

/// One combination of format, rate and layout that an output accepts, probed together:
/// USB outputs offer other rates for other formats.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct OutputTuple {
    pub format: SampleFormat,
    /// The bits the converter uses, at most the format's.
    pub valid_bits: u8,
    pub rate: u32,
    pub channels: u16,
    pub channel_mask: Option<u64>,
}

impl OutputTuple {
    /// The tuples an output plays with the rates `left_out` left out: all it offers where that
    /// leaves none.
    pub fn allowed(offered: &[Self], left_out: &[u32]) -> Vec<Self> {
        let kept = offered
            .iter()
            .copied()
            .filter(|tuple| !left_out.contains(&tuple.rate))
            .collect::<Vec<_>>();
        if kept.is_empty() {
            offered.to_vec()
        } else {
            kept
        }
    }

    /// The tuple for a stream of `rate` and `channels`: the stream's rate when offered,
    /// else the nearest higher whole multiple, else the highest; at that rate the deepest
    /// format. The format follows the rate alone, so a change of depth at one rate never
    /// changes the output.
    pub fn resolve(offered: &[Self], rate: u32, channels: u16) -> Option<Self> {
        let channels = [channels, 2]
            .into_iter()
            .find(|channels| offered.iter().any(|tuple| tuple.channels == *channels))
            .or_else(|| offered.iter().map(|tuple| tuple.channels).max())?;
        let rates = || {
            offered
                .iter()
                .filter(move |tuple| tuple.channels == channels)
                .map(|tuple| tuple.rate)
        };
        let rate = rates()
            .filter(|offered| *offered >= rate && rate > 0 && offered % rate == 0)
            .min()
            .or_else(|| rates().max())?;
        offered
            .iter()
            .filter(|tuple| tuple.channels == channels && tuple.rate == rate)
            .max_by_key(|tuple| (tuple.valid_bits, tuple.format))
            .copied()
    }
}

/// A way an output Rufin holds changed a stream's samples.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum Alteration {
    Resampled {
        from: u32,
        to: u32,
    },
    Channels {
        from: u16,
        to: u16,
    },
    /// Fewer bits than the stream decodes to.
    Truncated {
        from: u8,
        to: u8,
    },
    /// The receiver gets the compressed stream's core only (DTS-HD, AC-3 with E-AC-3 substreams).
    CoreOnly,
}

/// What reaches an output Rufin holds, judged by what happens to the decoded samples.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum OutputVerdict {
    /// Every decoded sample reaches the hardware unchanged.
    BitPerfect,
    /// Held, but the stream decodes to floating point, which integer hardware can't take
    /// unchanged; the codec already says the stream is lossy.
    Exclusive,
    /// Held, and the samples change.
    Altered { changes: Vec<Alteration> },
}

impl OutputVerdict {
    pub fn judge(decoded: &DecodedFormat, output: &OutputTuple) -> Self {
        let mut changes = Vec::new();
        if decoded.rate != output.rate {
            changes.push(Alteration::Resampled {
                from: decoded.rate,
                to: output.rate,
            });
        }
        if decoded.channels != output.channels {
            changes.push(Alteration::Channels {
                from: decoded.channels,
                to: output.channels,
            });
        }
        if !decoded.float && decoded.bits > output.valid_bits {
            changes.push(Alteration::Truncated {
                from: decoded.bits,
                to: output.valid_bits,
            });
        }
        match (changes.is_empty(), decoded.float) {
            (false, _) => Self::Altered { changes },
            (true, true) => Self::Exclusive,
            (true, false) => Self::BitPerfect,
        }
    }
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
    fn resolves_rate_then_the_deepest_format_at_that_rate() {
        // A USB output with 24-bit formats only up to 96 kHz.
        let offered = [
            tuple(SampleFormat::S16, 44_100, 2),
            tuple(SampleFormat::S16, 48_000, 2),
            tuple(SampleFormat::S16, 192_000, 2),
            tuple(SampleFormat::S24Packed, 44_100, 2),
            tuple(SampleFormat::S24Packed, 48_000, 2),
            tuple(SampleFormat::S24Packed, 96_000, 2),
        ];
        let resolve = |rate, channels| OutputTuple::resolve(&offered, rate, channels).unwrap();
        assert_eq!(
            resolve(44_100, 2),
            tuple(SampleFormat::S24Packed, 44_100, 2)
        );
        // 192 kHz is offered in 16 bits only: the format follows the rate.
        assert_eq!(resolve(192_000, 2), tuple(SampleFormat::S16, 192_000, 2));
        // 32 kHz goes to the nearest whole multiple, 40 kHz (none offered) to the highest rate.
        assert_eq!(
            resolve(32_000, 2),
            tuple(SampleFormat::S24Packed, 96_000, 2)
        );
        assert_eq!(resolve(40_000, 2), tuple(SampleFormat::S16, 192_000, 2));
        // Mono plays on the stereo layout.
        assert_eq!(
            resolve(48_000, 1),
            tuple(SampleFormat::S24Packed, 48_000, 2)
        );
        assert_eq!(OutputTuple::resolve(&[], 48_000, 2), None);
    }
}
