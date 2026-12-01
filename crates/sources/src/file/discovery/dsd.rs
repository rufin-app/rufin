//! DSF and DSDIFF files read from their own headers. Over a stream the discoverer reads no
//! DSF tag and cannot open DSDIFF, and it never reads a DSDIFF ID3 chunk. Both formats keep
//! their tags in ID3v2: DSF at its metadata pointer, DSDIFF in an ID3 chunk beside DIIN,
//! which only holds a title and an artist.

use std::io::{self, Read, Seek, SeekFrom};

use gstreamer_pbutils::gst;
use gstreamer_tag::prelude::TagListExt;

const MAX_CHUNKS: usize = 4096;
const MAX_INFO_BYTES: u64 = 1024 * 1024;
const MAX_ID3_BYTES: u64 = 2 * super::MAX_ATTACHMENT_BYTES;

pub(super) struct Dsd {
    pub(super) format: &'static str,
    pub(super) tags: gst::TagList,
    pub(super) duration_seconds: u32,
    pub(super) audio_properties: library::AudioProperties,
}

struct Stream {
    sample_rate: u32,
    channels: u32,
    bits_per_sample: u32,
    samples_per_channel: u64,
}

/// A DSF or uncompressed DSDIFF file's properties and tags; none for any other input.
pub(super) fn read(input: &mut (impl Read + Seek)) -> io::Result<Option<Dsd>> {
    input.rewind()?;
    let mut magic = [0; 4];
    if input.read_exact(&mut magic).is_err() {
        return Ok(None);
    }
    let read = match &magic {
        b"DSD " => dsf(input)?.map(|read| ("dsf", read)),
        b"FRM8" => dsdiff(input)?.map(|read| ("dff", read)),
        _ => None,
    };
    let Some((format, (stream, tags))) = read else {
        return Ok(None);
    };
    let bitrate = u64::from(stream.sample_rate)
        * u64::from(stream.channels)
        * u64::from(stream.bits_per_sample);
    Ok(Some(Dsd {
        format,
        tags,
        duration_seconds: (stream.samples_per_channel / u64::from(stream.sample_rate))
            .min(u64::from(u32::MAX)) as u32,
        audio_properties: library::AudioProperties {
            bitrate_kbps: u32::try_from((bitrate + 500) / 1000).ok(),
            sample_rate_hz: Some(stream.sample_rate),
            bit_depth: Some(stream.bits_per_sample),
            channels: Some(stream.channels),
            size_bytes: None,
        },
    }))
}

/// DSF: a header chunk with the metadata pointer, then a `fmt ` chunk; little-endian.
fn dsf(input: &mut (impl Read + Seek)) -> io::Result<Option<(Stream, gst::TagList)>> {
    let mut header = [0; 24 + 52];
    if input.read_exact(&mut header).is_err() || &header[24..28] != b"fmt " {
        return Ok(None);
    }
    let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
    let pointer = u64_at(16);
    // Format 0 is uncompressed DSD.
    let stream = Stream {
        channels: u32_at(48),
        sample_rate: u32_at(52),
        bits_per_sample: u32_at(56),
        samples_per_channel: u64_at(60),
    };
    if u32_at(40) != 0 || stream.sample_rate == 0 || stream.channels == 0 {
        return Ok(None);
    }
    let tags = if pointer == 0 {
        gst::TagList::new()
    } else {
        input.seek(SeekFrom::Start(pointer))?;
        id3(body(input, MAX_ID3_BYTES, MAX_ID3_BYTES)?)?.unwrap_or_default()
    };
    Ok(Some((stream, tags)))
}

/// DSDIFF: a FRM8 form of big-endian chunks, each padded to an even length.
fn dsdiff(input: &mut (impl Read + Seek)) -> io::Result<Option<(Stream, gst::TagList)>> {
    let mut form = [0; 12];
    if input.read_exact(&mut form).is_err() || &form[8..] != b"DSD " {
        return Ok(None);
    }
    let end = 12 + u64::from_be_bytes(form[..8].try_into().unwrap());
    let (mut sample_rate, mut channels, mut sound_bytes) = (0, 0, None);
    let mut compressed = false;
    let (mut info, mut tags) = (gst::TagList::new(), None);
    let mut position = 16;
    for _ in 0..MAX_CHUNKS {
        if position + 12 > end {
            break;
        }
        input.seek(SeekFrom::Start(position))?;
        let mut header = [0; 12];
        input.read_exact(&mut header)?;
        let size = u64::from_be_bytes(header[4..].try_into().unwrap());
        match &header[..4] {
            b"PROP" => {
                let prop = body(input, size, MAX_INFO_BYTES)?;
                if prop.starts_with(b"SND ") {
                    for (id, data) in chunks(&prop[4..]) {
                        match id {
                            b"FS  " if data.len() >= 4 => {
                                sample_rate = u32::from_be_bytes(data[..4].try_into().unwrap());
                            }
                            b"CHNL" if data.len() >= 2 => {
                                channels = u16::from_be_bytes(data[..2].try_into().unwrap());
                            }
                            b"CMPR" => compressed = !data.starts_with(b"DSD "),
                            _ => {}
                        }
                    }
                }
            }
            b"DSD " => sound_bytes = Some(size),
            b"DST " => compressed = true,
            b"DIIN" => {
                let diin = body(input, size, MAX_INFO_BYTES)?;
                let info = info.get_mut().unwrap();
                for (id, data) in chunks(&diin) {
                    let Some(text) = info_text(data) else {
                        continue;
                    };
                    let text = text.as_str();
                    match id {
                        b"DITI" => info.add::<gst::tags::Title>(&text, gst::TagMergeMode::Replace),
                        b"DIAR" => info.add::<gst::tags::Artist>(&text, gst::TagMergeMode::Replace),
                        _ => {}
                    }
                }
            }
            id if id.eq_ignore_ascii_case(b"ID3 ") && size <= MAX_ID3_BYTES => {
                tags = id3(body(input, size, MAX_ID3_BYTES)?)?;
            }
            _ => {}
        }
        position += 12 + size + (size & 1);
    }
    let Some(sound_bytes) = sound_bytes.filter(|_| !compressed && sample_rate > 0 && channels > 0)
    else {
        return Ok(None);
    };
    if let Some(tags) = tags {
        info.get_mut()
            .unwrap()
            .insert(&tags, gst::TagMergeMode::Replace);
    }
    let stream = Stream {
        sample_rate,
        channels: u32::from(channels),
        bits_per_sample: 1,
        samples_per_channel: sound_bytes.saturating_mul(8) / u64::from(channels),
    };
    Ok(Some((stream, info)))
}

/// An ID3v2 tag's values, through GStreamer's own reader.
fn id3(bytes: Vec<u8>) -> io::Result<Option<gst::TagList>> {
    audio_processing::ensure_gstreamer_initialized().map_err(io::Error::other)?;
    Ok(gst::TagList::from_id3v2_tag(&gst::Buffer::from_slice(bytes)).ok())
}

/// A chunk's bytes, up to `limit`.
fn body(input: &mut impl Read, size: u64, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(size.min(limit)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The local chunks of a property or information chunk, each padded to an even length.
fn chunks(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let id = bytes.get(..4)?;
        let size = usize::try_from(u64::from_be_bytes(bytes.get(4..12)?.try_into().ok()?)).ok()?;
        let data = bytes.get(12..12usize.checked_add(size)?)?;
        bytes = bytes.get(12 + size + (size & 1)..).unwrap_or_default();
        Some((id, data))
    })
}

/// DIAR and DITI text: a count, then that many bytes.
fn info_text(data: &[u8]) -> Option<String> {
    let count = usize::try_from(u32::from_be_bytes(data.get(..4)?.try_into().ok()?)).ok()?;
    let text = String::from_utf8_lossy(data.get(4..4usize.checked_add(count)?)?);
    let text = text.trim_matches(char::from(0)).trim();
    (!text.is_empty()).then(|| text.to_owned())
}
