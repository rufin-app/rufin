//! What a USB audio device says it plays, from its descriptors: USB Audio Class 1 and 2
//! configurations and USB Audio Class 3's basic profiles, each with its audio control
//! interface, the entities on the way to its output terminal, and the alternate settings of its
//! playback streaming interface.

use playback::SampleFormat;

const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ASSOCIATION: u8 = 11;
const ENDPOINT: u8 = 5;
const CS_INTERFACE: u8 = 0x24;
const AUDIO: u8 = 1;
const AUDIO_CONTROL: u8 = 1;
const AUDIO_STREAMING: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Version {
    Uac1,
    Uac2,
    /// A USB Audio Class 3 basic profile: no class descriptors, fixed entities, 48 kHz only.
    Badd,
}

/// The entities every basic profile has: its USB input terminal, the feature unit after it,
/// and its clock.
const BADD_TERMINAL: u8 = 1;
const BADD_FEATURE_UNIT: u8 = 2;
const BADD_CLOCK: u8 = 9;

/// How an endpoint keeps time with the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sync {
    None,
    /// The device sets the rate and reports it on a feedback endpoint.
    Async,
    /// The device follows the rate the host sends.
    Adaptive,
    /// The rate follows the bus's frames.
    Synchronous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub(super) address: u8,
    /// Bytes per service interval, high-bandwidth transactions included.
    pub(super) max_packet: u32,
    pub(super) interval: u8,
    pub(super) sync: Sync,
}

/// One alternate setting of the playback streaming interface: one format and layout.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stream {
    pub(super) interface: u8,
    pub(super) alternate: u8,
    /// The input terminal it feeds.
    pub(super) terminal: u8,
    pub(super) format: SampleFormat,
    pub(super) valid_bits: u8,
    pub(super) channels: u16,
    /// GStreamer's channel mask, for more than two channels.
    pub(super) channel_mask: Option<u64>,
    pub(super) endpoint: Endpoint,
    pub(super) feedback: Option<Endpoint>,
    /// USB Audio Class 1 lists its rates here; empty with a continuous `rate_range`.
    pub(super) rates: Vec<u32>,
    pub(super) rate_range: Option<(u32, u32)>,
    /// USB Audio Class 1: the endpoint takes its rate.
    pub(super) rate_control: bool,
    /// How long the device takes to lock to a new stream, in milliseconds.
    pub(super) lock_delay_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Entity {
    InputTerminal {
        clock: u8,
    },
    OutputTerminal {
        source: u8,
        clock: u8,
    },
    /// Controls per channel, the master's first: whether each has mute and volume.
    FeatureUnit {
        source: u8,
        controls: Vec<(bool, bool)>,
    },
    /// Whether the host sets its rate; else the device does.
    ClockSource {
        programmable: bool,
    },
    ClockSelector {
        sources: Vec<u8>,
    },
    ClockMultiplier {
        source: u8,
    },
    /// Any other unit, with its sources.
    Unit {
        sources: Vec<u8>,
    },
}

/// One configuration's audio function.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Function {
    pub(super) configuration: u8,
    pub(super) control: u8,
    pub(super) version: Version,
    pub(super) entities: Vec<(u8, Entity)>,
    pub(super) streams: Vec<Stream>,
}

impl Function {
    pub(super) fn entity(&self, id: u8) -> Option<&Entity> {
        self.entities
            .iter()
            .find(|(entity, _)| *entity == id)
            .map(|(_, entity)| entity)
    }

    /// The feature unit nearest the output terminal on the way back to `terminal`, with its
    /// controls.
    pub(super) fn feature_unit(&self, terminal: u8) -> Option<(u8, &[(bool, bool)])> {
        self.entities.iter().find_map(|(_, entity)| {
            let Entity::OutputTerminal { source, .. } = entity else {
                return None;
            };
            let mut id = *source;
            let mut found = None;
            for _ in 0..16 {
                match self.entity(id)? {
                    Entity::FeatureUnit { source, controls } => {
                        found = found.or(Some((id, controls.as_slice())));
                        id = *source;
                    }
                    Entity::Unit { sources } if sources.len() == 1 => id = sources[0],
                    Entity::InputTerminal { .. } if id == terminal => return found,
                    _ => return None,
                }
            }
            None
        })
    }
}

/// Little-endian field readers that yield 0 past a short descriptor's end.
fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([
        data.get(at).copied().unwrap_or(0),
        data.get(at + 1).copied().unwrap_or(0),
    ])
}

fn u24_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([
        data.get(at).copied().unwrap_or(0),
        data.get(at + 1).copied().unwrap_or(0),
        data.get(at + 2).copied().unwrap_or(0),
        0,
    ])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16_at(data, at)) | u32::from(u16_at(data, at + 2)) << 16
}

/// GStreamer's channel mask for a USB channel config: the same positions up to the back
/// center, then the side pair two bits up; None for a position Rufin has no layout for.
fn channel_mask(channels: u16, config: u32) -> Option<Option<u64>> {
    if channels <= 2 {
        return Some(None);
    }
    if config & !0x7ff != 0 || config.count_ones() != u32::from(channels) {
        return None;
    }
    let mask = u64::from(config & 0x1ff) | u64::from((config >> 9) & 0x3) << 10;
    Some(Some(mask))
}

fn sample_format(subslot: u8, bits: u8) -> Option<SampleFormat> {
    match (subslot, bits) {
        (2, 1..=16) => Some(SampleFormat::S16),
        (3, 17..=24) => Some(SampleFormat::S24Packed),
        // USB puts a sample in the high bits of its subslot.
        (4, 17..=32) => Some(SampleFormat::S32),
        _ => None,
    }
}

fn endpoint(data: &[u8], speed_high: bool) -> Endpoint {
    let attributes = data[3];
    let max = u16_at(data, 4);
    let transactions = if speed_high {
        1 + u32::from((max >> 11) & 3)
    } else {
        1
    };
    Endpoint {
        address: data[2],
        max_packet: u32::from(max & 0x7ff) * transactions,
        interval: data[6],
        sync: match (attributes >> 2) & 3 {
            1 => Sync::Async,
            2 => Sync::Adaptive,
            3 => Sync::Synchronous,
            _ => Sync::None,
        },
    }
}

/// Whether the device runs at high speed or faster: its USB version alone can't say, so the
/// caller passes what the kernel reports.
/// Every interface configuration `value` has, the audio ones and the rest.
pub(super) fn interfaces(descriptors: &[u8], value: u8) -> Vec<u8> {
    let mut interfaces = Vec::new();
    let mut current = None;
    let mut offset = 0;
    while offset + 2 <= descriptors.len() {
        let length = usize::from(descriptors[offset]);
        if length < 2 || offset + length > descriptors.len() {
            break;
        }
        let data = &descriptors[offset..offset + length];
        offset += length;
        match data[1] {
            CONFIGURATION if length >= 9 => current = Some(data[5]),
            INTERFACE
                if length >= 9 && current == Some(value) && !interfaces.contains(&data[2]) =>
            {
                interfaces.push(data[2]);
            }
            _ => {}
        }
    }
    interfaces
}

pub(super) fn parse(descriptors: &[u8], speed_high: bool) -> Vec<Function> {
    let mut functions = Vec::new();
    let mut function: Option<Function> = None;
    // The interface the next descriptors belong to: number, alternate, class, subclass, protocol.
    let mut interface = (0u8, 0u8, 0u8, 0u8, 0u8);
    let mut stream: Option<Pending> = None;
    // The function subclass of the interface association the next interfaces belong to.
    let mut subclass = 0u8;
    let mut offset = 0;
    // A stream plays when it's PCM in a format Rufin knows, with an output endpoint.
    let finish_stream = |function: &mut Option<Function>, stream: &mut Option<Pending>| {
        // A basic profile says its format by its endpoint's packet size alone.
        if let (Some(function), Some(pending)) = (function.as_ref(), stream.as_mut())
            && function.version == Version::Badd
        {
            let (channels, format) = match pending.stream.endpoint.max_packet {
                0x60 | 0x62 => (1, SampleFormat::S16),
                0x90 | 0x93 => (1, SampleFormat::S24Packed),
                0xc0 | 0xc4 => (2, SampleFormat::S16),
                0x120 | 0x126 => (2, SampleFormat::S24Packed),
                _ => (0, SampleFormat::S16),
            };
            pending.stream.channels = channels;
            pending.stream.format = format;
            pending.stream.valid_bits = format.bits();
            pending.stream.terminal = BADD_TERMINAL;
            pending.stream.rates = vec![48_000];
            pending.known = true;
        }
        // An asynchronous endpoint without its feedback would need the device's capture
        // clock, which Rufin leaves to Android.
        if let (
            Some(function),
            Some(Pending {
                stream,
                playable: true,
                known: true,
            }),
        ) = (function.as_mut(), stream.take())
            && stream.endpoint.address != 0
            && stream.endpoint.max_packet > 0
            && stream.channels > 0
            && (stream.endpoint.sync != Sync::Async || stream.feedback.is_some())
        {
            function.streams.push(stream);
        }
    };
    while offset + 2 <= descriptors.len() {
        let length = usize::from(descriptors[offset]);
        if length < 2 || offset + length > descriptors.len() {
            break;
        }
        let data = &descriptors[offset..offset + length];
        offset += length;
        match data[1] {
            DEVICE => {}
            CONFIGURATION if length >= 9 => {
                finish_stream(&mut function, &mut stream);
                functions.extend(function.take());
                subclass = 0;
                function = Some(Function {
                    configuration: data[5],
                    control: u8::MAX,
                    version: Version::Uac1,
                    entities: Vec::new(),
                    streams: Vec::new(),
                });
            }
            ASSOCIATION if length >= 8 => subclass = data[5],
            INTERFACE if length >= 9 => {
                finish_stream(&mut function, &mut stream);
                interface = (data[2], data[3], data[5], data[6], data[7]);
                let Some(function) = function.as_mut() else {
                    continue;
                };
                // Of USB Audio Class 3, only the basic profiles, whose entities are fixed.
                let version = match data[7] {
                    0x00 => Some(Version::Uac1),
                    0x20 => Some(Version::Uac2),
                    0x30 if subclass >= 0x20 => Some(Version::Badd),
                    _ => None,
                };
                if interface.2 == AUDIO
                    && interface.3 == AUDIO_CONTROL
                    && function.control == u8::MAX
                    && let Some(version) = version
                {
                    function.control = data[2];
                    function.version = version;
                    if version == Version::Badd {
                        function.entities = vec![
                            (BADD_TERMINAL, Entity::InputTerminal { clock: BADD_CLOCK }),
                            (
                                BADD_FEATURE_UNIT,
                                Entity::FeatureUnit {
                                    source: BADD_TERMINAL,
                                    controls: vec![(true, false), (false, true), (false, true)],
                                },
                            ),
                            (
                                3,
                                Entity::OutputTerminal {
                                    source: BADD_FEATURE_UNIT,
                                    clock: BADD_CLOCK,
                                },
                            ),
                            (
                                BADD_CLOCK,
                                Entity::ClockSource {
                                    programmable: false,
                                },
                            ),
                        ];
                    }
                }
                if function.version == Version::Badd
                    && interface.2 == AUDIO
                    && interface.3 == AUDIO_STREAMING
                    && interface.1 != 0
                {
                    streaming(function.version, interface, &[0, 0, 0], &mut stream);
                }
            }
            CS_INTERFACE if interface.2 == AUDIO && length >= 3 => {
                let Some(function) = function.as_mut() else {
                    continue;
                };
                if interface.3 == AUDIO_CONTROL && interface.0 == function.control {
                    control_entity(function, data);
                } else if interface.3 == AUDIO_STREAMING && interface.1 != 0 {
                    streaming(function.version, interface, data, &mut stream);
                }
            }
            ENDPOINT if length >= 7 => {
                let Some(Pending { stream, .. }) = stream.as_mut() else {
                    continue;
                };
                let found = endpoint(data, speed_high);
                // Isochronous OUT carries the audio; isochronous IN beside it is its feedback.
                if data[3] & 3 == 1 {
                    if found.address & 0x80 == 0 && stream.endpoint.address == 0 {
                        stream.endpoint = found;
                    } else if found.address & 0x80 != 0 && (data[3] >> 4) & 3 == 1 {
                        stream.feedback = Some(found);
                    }
                }
            }
            0x25 if length >= 7 => {
                // The class-specific endpoint descriptor: whether a USB Audio Class 1 endpoint
                // takes a rate, and how long the device takes to lock, in milliseconds or in
                // samples, which Rufin bounds as milliseconds at 44.1 kHz.
                let version = function.as_ref().map(|function| function.version);
                if let Some(Pending { stream, .. }) = stream.as_mut() {
                    let (units, delay) = match version {
                        Some(Version::Uac2) => (data.get(5).copied().unwrap_or(0), u16_at(data, 6)),
                        _ => {
                            stream.rate_control = data[3] & 1 != 0;
                            (data[4], u16_at(data, 5))
                        }
                    };
                    stream.lock_delay_ms = match units {
                        1 => u32::from(delay),
                        2 => u32::from(delay).div_ceil(44),
                        _ => 0,
                    };
                }
            }
            _ => {}
        }
    }
    finish_stream(&mut function, &mut stream);
    functions.extend(function);
    functions.retain(|function| function.control != u8::MAX && !function.streams.is_empty());
    functions
}

fn control_entity(function: &mut Function, data: &[u8]) {
    let id = data.get(3).copied().unwrap_or(0);
    let uac2 = function.version == Version::Uac2;
    let entity = match (data[2], uac2) {
        // Input terminal.
        (0x02, false) => Entity::InputTerminal { clock: 0 },
        (0x02, true) => Entity::InputTerminal {
            clock: data.get(7).copied().unwrap_or(0),
        },
        // Output terminal.
        (0x03, false) => Entity::OutputTerminal {
            source: data.get(7).copied().unwrap_or(0),
            clock: 0,
        },
        (0x03, true) => Entity::OutputTerminal {
            source: data.get(7).copied().unwrap_or(0),
            clock: data.get(8).copied().unwrap_or(0),
        },
        // Feature unit: UAC1 has a control size per channel, UAC2 four bytes, two bits a control.
        (0x06, false) => {
            let size = usize::from(data.get(5).copied().unwrap_or(0)).max(1);
            let channels = (data.len().saturating_sub(7)) / size;
            Entity::FeatureUnit {
                source: data.get(4).copied().unwrap_or(0),
                controls: (0..channels)
                    .map(|channel| {
                        let bits = data[6 + channel * size];
                        (bits & 1 != 0, bits & 2 != 0)
                    })
                    .collect(),
            }
        }
        (0x06, true) => {
            let channels = (data.len().saturating_sub(6)) / 4;
            Entity::FeatureUnit {
                source: data.get(4).copied().unwrap_or(0),
                controls: (0..channels)
                    .map(|channel| {
                        let bits = u32_at(data, 5 + channel * 4);
                        (bits & 3 == 3, (bits >> 2) & 3 == 3)
                    })
                    .collect(),
            }
        }
        (0x0a, true) => Entity::ClockSource {
            programmable: u32::from(data.get(5).copied().unwrap_or(0)) & 3 == 3,
        },
        (0x0b, true) => {
            let count = usize::from(data.get(4).copied().unwrap_or(0));
            Entity::ClockSelector {
                sources: data.iter().skip(5).take(count).copied().collect(),
            }
        }
        (0x0c, true) => Entity::ClockMultiplier {
            source: data.get(4).copied().unwrap_or(0),
        },
        // Mixer and selector units list their sources after a count.
        (0x04 | 0x05, _) => {
            let count = usize::from(data.get(4).copied().unwrap_or(0));
            Entity::Unit {
                sources: data.iter().skip(5).take(count).copied().collect(),
            }
        }
        // Processing and extension units: UAC1 and UAC2 put the count after a 2-byte type.
        (0x07 | 0x08, _) | (0x09, true) => {
            let count = usize::from(data.get(6).copied().unwrap_or(0));
            Entity::Unit {
                sources: data.iter().skip(7).take(count).copied().collect(),
            }
        }
        _ => return,
    };
    function.entities.push((id, entity));
}

/// A streaming alternate setting while its descriptors are read.
struct Pending {
    stream: Stream,
    /// PCM, in a layout Rufin plays.
    playable: bool,
    /// Its format descriptor named a format Rufin knows.
    known: bool,
}

fn streaming(
    version: Version,
    (number, alternate, ..): (u8, u8, u8, u8, u8),
    data: &[u8],
    stream: &mut Option<Pending>,
) {
    let pending = stream.get_or_insert_with(|| Pending {
        stream: Stream {
            interface: number,
            alternate,
            terminal: 0,
            format: SampleFormat::S16,
            valid_bits: 0,
            channels: 0,
            channel_mask: None,
            endpoint: Endpoint {
                address: 0,
                max_packet: 0,
                interval: 0,
                sync: Sync::None,
            },
            feedback: None,
            rates: Vec::new(),
            rate_range: None,
            rate_control: false,
            lock_delay_ms: 0,
        },
        playable: true,
        known: false,
    });
    let current = &mut pending.stream;
    let byte = |at: usize| data.get(at).copied().unwrap_or(0);
    match (data[2], version) {
        // General: the terminal; UAC1 says PCM by its format tag, UAC2 by its format bits and
        // carries the channels.
        (0x01, Version::Uac1) => {
            current.terminal = byte(3);
            pending.playable &= u16_at(data, 5) == 1;
        }
        (0x01, Version::Uac2) => {
            current.terminal = byte(3);
            current.channels = u16::from(byte(10));
            match channel_mask(current.channels, u32_at(data, 11)) {
                Some(mask) => current.channel_mask = mask,
                None => pending.playable = false,
            }
            pending.playable &= byte(5) == 1 && u32_at(data, 6) & 1 != 0;
        }
        // Type I format: the subslot and resolution; UAC1 also the channels and rates.
        (0x02, Version::Uac1) if byte(3) == 1 => {
            current.channels = u16::from(byte(4));
            pending.playable &= (1..=2).contains(&current.channels);
            if let Some(format) = sample_format(byte(5), byte(6)) {
                current.format = format;
                current.valid_bits = byte(6);
                pending.known = true;
            }
            match byte(7) {
                0 => current.rate_range = Some((u24_at(data, 8), u24_at(data, 11))),
                count => {
                    current.rates = (0..usize::from(count))
                        .map(|index| u24_at(data, 8 + index * 3))
                        .filter(|rate| *rate > 0)
                        .collect();
                }
            }
        }
        (0x02, Version::Uac2) if byte(3) == 1 => {
            if let Some(format) = sample_format(byte(4), byte(5)) {
                current.format = format;
                current.valid_bits = byte(5);
                pending.known = true;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apple's USB-C to 3.5 mm adapter (A2049): UAC2, then UAC3 BADD and UAC3 configurations.
    const A2049: &[u8] = include_bytes!("testdata/a2049.desc");

    #[test]
    fn reads_the_uac2_and_basic_configurations_of_a_uac3_device() {
        let functions = parse(A2049, false);
        assert_eq!(
            functions.len(),
            2,
            "the full UAC3 configuration isn't playable"
        );
        let basic = &functions[1];
        assert_eq!(
            (basic.configuration, basic.version, basic.control),
            (2, Version::Badd, 0)
        );
        assert_eq!(
            basic
                .streams
                .iter()
                .map(|stream| (
                    stream.alternate,
                    stream.format,
                    stream.channels,
                    stream.rates.clone()
                ))
                .collect::<Vec<_>>(),
            [
                (1, SampleFormat::S24Packed, 2, vec![48_000]),
                (2, SampleFormat::S16, 2, vec![48_000])
            ]
        );
        assert_eq!(basic.feature_unit(1).map(|(unit, _)| unit), Some(2));
        let function = &functions[0];
        assert_eq!(function.configuration, 1);
        assert_eq!(function.version, Version::Uac2);
        assert_eq!(function.control, 0);
        let streams = &function.streams;
        assert_eq!(streams.len(), 2);
        assert_eq!(
            (
                streams[0].alternate,
                streams[0].format,
                streams[0].valid_bits,
                streams[0].channels
            ),
            (1, SampleFormat::S24Packed, 24, 2)
        );
        assert_eq!(
            streams[0].endpoint,
            Endpoint {
                address: 0x02,
                max_packet: 288,
                interval: 1,
                sync: Sync::Synchronous
            }
        );
        assert_eq!(streams[0].feedback, None);
        assert_eq!(streams[0].lock_delay_ms, 100);
        assert_eq!(
            (streams[1].alternate, streams[1].format),
            (2, SampleFormat::S16)
        );
        assert_eq!(streams[0].terminal, 1);
        assert_eq!(
            function.entity(1),
            Some(&Entity::InputTerminal { clock: 9 })
        );
        assert_eq!(
            function.entity(9),
            Some(&Entity::ClockSource { programmable: true })
        );
        assert_eq!(
            function.feature_unit(1),
            Some((2, [(true, false), (false, true), (false, true)].as_slice()))
        );
    }
}
