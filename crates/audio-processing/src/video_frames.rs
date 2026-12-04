//! Small pictures of a video: the ones a seek bar shows of its places, and its cover.

use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::AppSink;

use crate::{ResolvedStream, configure_sources, ensure_gstreamer_initialized};

const FRAME_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(10);

/// A video paused where its pictures are taken, each a JPEG at the keyframe before a place.
struct Frames {
    pipeline: gst::Element,
    sink: AppSink,
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Frames {
    /// Only the picture is decoded, scaled to `width` pixels.
    fn new(stream: &ResolvedStream, width: u32) -> Result<Self, String> {
        ensure_gstreamer_initialized()?;
        let pipeline = gst::parse::launch(&format!(
            "uridecodebin3 name=decoder ! videoconvertscale \
             ! video/x-raw,width={width},pixel-aspect-ratio=1/1 ! jpegenc quality=75 \
             ! appsink name=sink sync=false max-buffers=1"
        ))
        .map_err(|error| error.to_string())?;
        let bin = pipeline.downcast_ref::<gst::Bin>().expect("frame pipeline");
        let decoder = bin.by_name("decoder").expect("frame decoder");
        let trust = stream.trust_invalid_certificate();
        configure_sources(&decoder, move || trust);
        decoder.set_property("uri", stream.uri());
        // Only the first video stream plays; an answer for every stream leaves the others out.
        decoder.connect("select-stream", false, |values| {
            let streams = values[1].get::<gst::StreamCollection>().ok()?;
            let stream = values[2].get::<gst::Stream>().ok()?;
            let picture = streams
                .iter()
                .find(|stream| stream.stream_type().contains(gst::StreamType::VIDEO));
            Some(i32::from(picture.as_ref() == Some(&stream)).to_value())
        });
        let sink = bin
            .by_name("sink")
            .and_downcast::<AppSink>()
            .expect("frame sink");
        let frames = Self { pipeline, sink };
        frames
            .pipeline
            .set_state(gst::State::Paused)
            .map_err(|error| error.to_string())?;
        Ok(frames)
    }

    /// The picture at `place`, or the one the video starts on.
    fn at(&self, place: Option<Duration>) -> Option<Vec<u8>> {
        if let Some(place) = place {
            let place = gst::ClockTime::from_nseconds(place.as_nanos() as u64);
            self.pipeline
                .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, place)
                .ok()?;
        }
        self.pipeline.state(FRAME_TIMEOUT).0.ok()?;
        let sample = self.sink.try_pull_preroll(FRAME_TIMEOUT)?;
        let picture = sample.buffer()?.map_readable().ok()?;
        Some(picture.as_slice().to_vec())
    }
}

/// Gives `frame` a JPEG `width` pixels wide of the video at every `interval` from its start
/// to `duration`, each with its index. Returns how many it gave; a place that yields none
/// ends it there.
pub fn video_frames(
    stream: &ResolvedStream,
    duration: Duration,
    interval: Duration,
    width: u32,
    cancelled: impl Fn() -> bool,
    mut frame: impl FnMut(usize, &[u8]) -> Result<(), String>,
) -> Result<usize, String> {
    let frames = Frames::new(stream, width)?;
    let mut given = 0;
    for index in 0.. {
        let place = interval * index as u32;
        if place >= duration || cancelled() {
            break;
        }
        let Some(picture) = frames.at((index > 0).then_some(place)) else {
            break;
        };
        frame(index, &picture)?;
        given = index + 1;
    }
    Ok(given)
}

/// A video's cover: a JPEG `width` pixels wide of it a tenth of the way in, past the dark
/// frames many videos open on.
pub fn video_cover(stream: &ResolvedStream, width: u32) -> Result<Vec<u8>, String> {
    let frames = Frames::new(stream, width)?;
    let first = frames.at(None).ok_or("The video has no picture")?;
    let place = (frames.pipeline.query_duration::<gst::ClockTime>())
        .map(|duration| Duration::from_nanos(duration.nseconds() / 10))
        .filter(|place| !place.is_zero());
    Ok(place
        .and_then(|place| frames.at(Some(place)))
        .unwrap_or(first))
}
