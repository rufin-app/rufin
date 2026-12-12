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

/// What a stream decodes to. DSD that reaches the output as it is counts one bit at its own
/// rate.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DecodedFormat {
    pub float: bool,
    pub bits: u8,
    pub rate: u32,
    pub channels: u16,
}

/// A DSD rate and layout an output takes as DSD itself. The rate counts the bits a second of
/// one channel: 2 822 400 is DSD64.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DsdTuple {
    pub rate: u32,
    pub channels: u16,
}

/// DSD64 to DSD512 of both rate families, in bits a second.
pub const DSD_RATES: [u32; 8] = [
    2_822_400, 5_644_800, 11_289_600, 22_579_200, 3_072_000, 6_144_000, 12_288_000, 24_576_000,
];

impl DsdTuple {
    /// The tuple that carries this DSD packed into PCM samples (DoP): sixteen bits a sample, so
    /// a sixteenth of the rate, in at least 24 bits, the deepest offered.
    pub fn dop(self, offered: &[OutputTuple]) -> Option<OutputTuple> {
        offered
            .iter()
            .filter(|tuple| {
                self.rate % 16 == 0
                    && tuple.rate == self.rate / 16
                    && tuple.channels == self.channels
                    && tuple.valid_bits >= 24
            })
            .max_by_key(|tuple| (tuple.valid_bits, tuple.format))
            .copied()
    }
}

/// What an output Rufin holds plays a stream as.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum HeldFormat {
    Pcm {
        tuple: OutputTuple,
    },
    /// DSD as the file holds it.
    Dsd {
        tuple: DsdTuple,
    },
    /// DSD packed into this tuple's samples (DoP), for a converter that reads it back out.
    Dop {
        tuple: OutputTuple,
    },
}

impl HeldFormat {
    /// The rate of the DSD it carries, in bits a second.
    pub fn dsd_rate(&self) -> Option<u32> {
        match self {
            Self::Pcm { .. } => None,
            Self::Dsd { tuple } => Some(tuple.rate),
            Self::Dop { tuple } => Some(tuple.rate * 16),
        }
    }

    /// Whether hardware that reports `running` plays this as it was accepted.
    pub fn runs_as(&self, running: &Self) -> bool {
        match (self, running) {
            (Self::Pcm { tuple } | Self::Dop { tuple }, Self::Pcm { tuple: running }) => {
                (tuple.format, tuple.rate, tuple.channels)
                    == (running.format, running.rate, running.channels)
            }
            (Self::Dsd { tuple }, Self::Dsd { tuple: running }) => tuple == running,
            _ => false,
        }
    }
}

/// What a session holding an output for bit-perfect playback learns of it; the setup keeps
/// what its last check learned.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct HeldOutput {
    pub tuples: Vec<OutputTuple>,
    /// What it takes as DSD itself.
    #[serde(default)]
    pub dsd: Vec<DsdTuple>,
    /// It has a level of its own, which Rufin's volume sets.
    pub own_volume: bool,
    /// Compressed formats the receiver behind it decodes, as the output reports them.
    pub receiver_codecs: Vec<ReceiverCodec>,
    /// It can't tell what its receiver decodes (S/PDIF): its user says.
    pub asks_receiver: bool,
    /// Whether it plays in its full mode, where it has a basic one beside it.
    pub full_mode: Option<bool>,
}

impl HeldOutput {
    /// The stereo DSD it carries only packed into its PCM samples (DoP), for a converter that
    /// reads it back out: no output can tell whether one does, so its user says.
    pub fn dop_rates(&self) -> Vec<u32> {
        DSD_RATES
            .into_iter()
            .filter(|&rate| {
                let dsd = DsdTuple { rate, channels: 2 };
                !self.dsd.contains(&dsd) && dsd.dop(&self.tuples).is_some()
            })
            .collect()
    }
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
    /// Another track plays over this one: the output gets the two summed, each at the level
    /// its fade has it at.
    Mixed,
}

/// What reaches an output Rufin holds, judged by what happens to the decoded samples.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum OutputVerdict {
    /// Every decoded sample reaches the hardware unchanged.
    BitPerfect,
    /// Held, but the stream decodes to floating point, which integer hardware can't take
    /// unchanged: a lossy codec's, or DSD where the output takes it neither as DSD nor as DoP.
    Exclusive,
    /// Held, and the samples change.
    Altered { changes: Vec<Alteration> },
}

impl OutputVerdict {
    /// The verdict while another track plays over the one judged.
    pub fn mixed(self) -> Self {
        let mut changes = match self {
            Self::Altered { changes } => changes,
            Self::BitPerfect | Self::Exclusive => Vec::new(),
        };
        changes.push(Alteration::Mixed);
        Self::Altered { changes }
    }

    pub fn judge(decoded: &DecodedFormat, output: &HeldFormat) -> Self {
        // DSD reaches the output as the file holds it, or only packed.
        let HeldFormat::Pcm { tuple: output } = output else {
            return Self::BitPerfect;
        };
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

    #[test]
    fn dsd_rides_packed_in_24_bits_at_a_sixteenth_of_its_rate() {
        let dsd64 = DsdTuple {
            rate: 2_822_400,
            channels: 2,
        };
        let offered = [
            tuple(SampleFormat::S16, 176_400, 2),
            tuple(SampleFormat::S24Packed, 176_400, 2),
            tuple(SampleFormat::S32, 176_400, 2),
            tuple(SampleFormat::S32, 352_800, 2),
        ];
        assert_eq!(
            dsd64.dop(&offered),
            Some(tuple(SampleFormat::S32, 176_400, 2))
        );
        // Sixteen bits can't hold the marker, and another layout isn't this DSD's.
        assert_eq!(dsd64.dop(&offered[..1]), None);
        assert_eq!(dsd64.dop(&[tuple(SampleFormat::S32, 176_400, 6)]), None);
        let mut held = HeldOutput {
            tuples: offered.to_vec(),
            dsd: Vec::new(),
            own_volume: false,
            receiver_codecs: Vec::new(),
            asks_receiver: false,
            full_mode: None,
        };
        assert_eq!(held.dop_rates(), [2_822_400, 5_644_800]);
        // What it takes as DSD itself needs no packing.
        held.dsd.push(dsd64);
        assert_eq!(held.dop_rates(), [5_644_800]);
    }

    #[test]
    fn dsd_that_reaches_the_output_is_bit_perfect_and_decoded_dsd_is_not() {
        let dsd = DecodedFormat {
            float: false,
            bits: 1,
            rate: 2_822_400,
            channels: 2,
        };
        let carried = tuple(SampleFormat::S32, 176_400, 2);
        for output in [
            HeldFormat::Dsd {
                tuple: DsdTuple {
                    rate: 2_822_400,
                    channels: 2,
                },
            },
            HeldFormat::Dop { tuple: carried },
        ] {
            assert_eq!(
                OutputVerdict::judge(&dsd, &output),
                OutputVerdict::BitPerfect
            );
            assert_eq!(output.dsd_rate(), Some(2_822_400));
        }
        // FFmpeg decodes DSD to floating point at an eighth of its rate.
        let decoded = DecodedFormat {
            float: true,
            bits: 32,
            rate: 352_800,
            channels: 2,
        };
        assert_eq!(
            OutputVerdict::judge(
                &decoded,
                &HeldFormat::Pcm {
                    tuple: tuple(SampleFormat::S32, 352_800, 2)
                }
            ),
            OutputVerdict::Exclusive
        );
        // The hardware runs DoP as the PCM that carries it.
        assert!(HeldFormat::Dop { tuple: carried }.runs_as(&HeldFormat::Pcm { tuple: carried }));
    }
}
