//! The text subtitle tracks inside a Matroska video, as GStreamer's demuxer hands them out:
//! each one a whole subtitle file in its own format, as if it were saved beside the video.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gstreamer_pbutils::gst;
use gstreamer_pbutils::prelude::*;

/// The most text of one track that is kept.
const TRACK_MAX_BYTES: usize = 8 * 1024 * 1024;
/// How long a file may take to read through before its tracks are left as they are.
const READ_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a cue without its own length shows.
const UNTIMED_CUE_MILLIS: u64 = 5_000;
const ASS_EVENT_FORMAT: &str =
    "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text";

/// A text subtitle track of a Matroska file, as a whole subtitle file in its own format.
pub(crate) struct EmbeddedSubtitle {
    /// Its language as the file names it.
    pub language: Option<String>,
    /// Its name, if it has one.
    pub name: Option<String>,
    pub format: EmbeddedSubtitleFormat,
    /// A complete file in `format`, as if the track were saved beside the video.
    pub content: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EmbeddedSubtitleFormat {
    Srt,
    WebVtt,
    Ass,
}

/// A track as it is read: its cues, each with when it starts and ends.
struct Track {
    format: EmbeddedSubtitleFormat,
    /// An ASS track's script header, which its cues leave out.
    header: String,
    cues: Vec<(u64, Option<u64>, String)>,
    bytes: usize,
    sink: gst::Element,
}

/// The text subtitle tracks of the Matroska video at `path`; none for a file that is not one
/// or has none. A file that fails partway keeps the cues read before.
pub(crate) fn text_subtitles(path: &Path) -> Vec<EmbeddedSubtitle> {
    // Matroska and WebM files start with the EBML header.
    let mut start = [0; 4];
    let matroska = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut start))
        .is_ok_and(|()| start == [0x1A, 0x45, 0xDF, 0xA3]);
    if !matroska {
        return Vec::new();
    }
    let tracks = Arc::new(Mutex::new(Vec::<Track>::new()));
    let Some(pipeline) = demuxer(path, &tracks) else {
        return Vec::new();
    };
    if pipeline.set_state(gst::State::Playing).is_ok()
        && let Some(bus) = pipeline.bus()
    {
        bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(READ_TIMEOUT.as_millis() as u64),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
    }
    let tracks = std::mem::take(&mut *tracks.lock().unwrap_or_else(|p| p.into_inner()));
    let subtitles = tracks.into_iter().filter_map(subtitle).collect();
    let _ = pipeline.set_state(gst::State::Null);
    subtitles
}

/// A pipeline that reads `path` through the Matroska demuxer: its subtitle tracks' cues go to
/// `tracks`, and its other streams are let go.
fn demuxer(path: &Path, tracks: &Arc<Mutex<Vec<Track>>>) -> Option<gst::Pipeline> {
    gst::init().ok()?;
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("filesrc")
        .property("location", path.to_str()?)
        .build()
        .ok()?;
    let demuxer = gst::ElementFactory::make("matroskademux").build().ok()?;
    pipeline.add_many([&source, &demuxer]).ok()?;
    source.link(&demuxer).ok()?;
    let owner = pipeline.downgrade();
    let tracks = Arc::clone(tracks);
    demuxer.connect_pad_added(move |_, pad| {
        let (Some(pipeline), Ok(sink)) = (
            owner.upgrade(),
            // Not waiting for the others: the demuxer feeds every stream from one thread.
            gst::ElementFactory::make("fakesink")
                .property("sync", false)
                .property("async", false)
                .build(),
        ) else {
            return;
        };
        let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
        if let Some((format, header)) = caps.structure(0).and_then(track_format) {
            sink.set_property("signal-handoffs", true);
            let index = {
                let mut tracks = tracks.lock().unwrap_or_else(|p| p.into_inner());
                tracks.push(Track {
                    format,
                    header,
                    cues: Vec::new(),
                    bytes: 0,
                    sink: sink.clone(),
                });
                tracks.len() - 1
            };
            let tracks = Arc::clone(&tracks);
            sink.connect("handoff", false, move |values| {
                let buffer = values.get(1)?.get::<gst::Buffer>().ok()?;
                let mut tracks = tracks.lock().unwrap_or_else(|p| p.into_inner());
                tracks.get_mut(index)?.push(&buffer);
                None
            });
        }
        if pipeline.add(&sink).is_ok() {
            let _ = sink.sync_state_with_parent();
            if let Some(input) = sink.static_pad("sink") {
                let _ = pad.link(&input);
            }
        }
    });
    Some(pipeline)
}

/// The format of a stream the demuxer gives, where it is a text subtitle track, and an ASS
/// track's header; none for pictures, sound and picture subtitles.
fn track_format(caps: &gst::StructureRef) -> Option<(EmbeddedSubtitleFormat, String)> {
    match caps.name().as_str() {
        "text/x-raw" => Some((EmbeddedSubtitleFormat::Srt, String::new())),
        "application/x-subtitle-vtt" => Some((EmbeddedSubtitleFormat::WebVtt, String::new())),
        "application/x-ass" | "application/x-ssa" => {
            let header = caps
                .get::<gst::Buffer>("codec_data")
                .ok()
                .and_then(|header| Some(text(header.map_readable().ok()?.as_slice())))
                .unwrap_or_default();
            Some((EmbeddedSubtitleFormat::Ass, header))
        }
        _ => None,
    }
}

impl Track {
    fn push(&mut self, buffer: &gst::BufferRef) {
        let (Some(start), Ok(data)) = (buffer.pts(), buffer.map_readable()) else {
            return;
        };
        let cue = text(data.as_slice());
        if cue.trim().is_empty() || self.bytes + cue.len() > TRACK_MAX_BYTES {
            return;
        }
        self.bytes += cue.len();
        let end = buffer
            .duration()
            .map(|duration| (start + duration).mseconds());
        self.cues.push((start.mseconds(), end, cue));
    }
}

/// A read track as a whole file, with its language and name; none for one without cues.
fn subtitle(track: Track) -> Option<EmbeddedSubtitle> {
    if track.cues.is_empty() {
        return None;
    }
    let (mut language, mut name) = (None, None);
    if let Some(pad) = track.sink.static_pad("sink") {
        pad.sticky_events_foreach(|event| {
            // The track's own tags, not the file's.
            if let gst::EventView::Tag(tags) = event.view()
                && tags.tag().scope() == gst::TagScope::Stream
            {
                let tags = tags.tag();
                language = language.take().or_else(|| {
                    tags.get::<gst::tags::LanguageCode>()
                        .map(|code| code.get().to_owned())
                });
                name = name.take().or_else(|| {
                    tags.get::<gst::tags::Title>()
                        .map(|title| title.get().to_owned())
                });
            }
            std::ops::ControlFlow::Continue(gst::EventForeachAction::Keep)
        });
    }
    let mut cues = track.cues;
    cues.sort_by_key(|(start, ..)| *start);
    // A cue without a length shows until the next one starts.
    let ends = (0..cues.len())
        .map(|index| {
            cues[index].1.unwrap_or_else(|| {
                cues.get(index + 1)
                    .map_or(cues[index].0 + UNTIMED_CUE_MILLIS, |next| next.0)
            })
        })
        .collect::<Vec<_>>();
    let content = match track.format {
        EmbeddedSubtitleFormat::Srt => cues
            .iter()
            .zip(&ends)
            .enumerate()
            .map(|(index, ((start, _, text), end))| {
                format!(
                    "{}\n{} --> {}\n{}\n\n",
                    index + 1,
                    clock(*start, ','),
                    clock(*end, ','),
                    text.trim()
                )
            })
            .collect(),
        EmbeddedSubtitleFormat::WebVtt => std::iter::once("WEBVTT\n\n".to_string())
            .chain(cues.iter().zip(&ends).map(|((start, _, text), end)| {
                format!(
                    "{} --> {}\n{}\n\n",
                    clock(*start, '.'),
                    clock(*end, '.'),
                    text.trim()
                )
            }))
            .collect(),
        EmbeddedSubtitleFormat::Ass => ass(&track.header, &cues, &ends),
    };
    Some(EmbeddedSubtitle {
        language,
        name,
        format: track.format,
        content,
    })
}

/// An ASS script from its header and its cues, which Matroska keeps as `ReadOrder, Layer,
/// Style, Name, MarginL, MarginR, MarginV, Effect, Text`, without their times.
fn ass(header: &str, cues: &[(u64, Option<u64>, String)], ends: &[u64]) -> String {
    let mut script = header.trim_end().to_string();
    if !script.contains("[Events]") {
        script.push_str("\n\n[Events]");
    }
    if !script
        .rsplit("[Events]")
        .next()
        .is_some_and(|events| events.contains("Format:"))
    {
        script.push('\n');
        script.push_str(ASS_EVENT_FORMAT);
    }
    let mut events = cues
        .iter()
        .zip(ends)
        .filter_map(|((start, _, cue), end)| {
            let fields = cue.trim().splitn(9, ',').collect::<Vec<_>>();
            let order = fields.first()?.trim().parse::<u64>().unwrap_or_default();
            let [layer, style, name, left, right, vertical, effect, text] = fields.get(1..9)? else {
                return None;
            };
            Some((
                order,
                format!(
                    "Dialogue: {layer},{},{},{style},{name},{left},{right},{vertical},{effect},{text}",
                    ass_clock(*start),
                    ass_clock(*end)
                ),
            ))
        })
        .collect::<Vec<_>>();
    events.sort_by_key(|(order, _)| *order);
    for (_, event) in events {
        script.push('\n');
        script.push_str(&event);
    }
    script.push('\n');
    script
}

/// A cue's text, without the zero bytes some muxers end it with.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .to_string()
}

/// A time as SubRip (`,`) and WebVTT (`.`) write it: `01:02:03,456`.
fn clock(millis: u64, separator: char) -> String {
    format!(
        "{:02}:{:02}:{:02}{separator}{:03}",
        millis / 3_600_000,
        millis / 60_000 % 60,
        millis / 1_000 % 60,
        millis % 1_000
    )
}

/// A time as ASS writes it: `1:02:03.45`.
fn ass_clock(millis: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        millis / 3_600_000,
        millis / 60_000 % 60,
        millis / 1_000 % 60,
        millis % 1_000 / 10
    )
}
