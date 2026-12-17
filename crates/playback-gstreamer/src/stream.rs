//! The output element of a stream output (`playback::streams`): what the output session sends
//! it leaves in real time, as a device would play it, encoded in the stream's format and handed
//! to the stream's consumer.

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_audio as gst_audio;
use library::AudioCodec;
use playback::{BackendFailure, OutputStream, StreamChunk, StreamFormat};
use std::sync::{Arc, Once};

use super::audio::selected_output_unavailable;

/// One fragment a fifth of a second long: what a page waits for after a seek, at most.
const FRAGMENT: gst::ClockTime = gst::ClockTime::from_mseconds(200);
/// Lossy streams at a rate no listener hears through.
const LOSSY_BITRATE: i32 = 256_000;

/// The muxer for streams a browser plays, linked into the engine so every package has it.
pub(super) fn register_muxer() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        if let Err(error) = gstisobmff::plugin_register_static() {
            tracing::warn!(%error, "the fragmented MP4 muxer is unavailable");
        }
    });
}

pub(super) fn stream_output(id: &str, name: &str) -> Result<gst::Element, BackendFailure> {
    let stream = playback::streams()
        .get(id)
        .ok_or_else(|| selected_output_unavailable(id))?;
    register_muxer();
    build(stream, name).map_err(|error| BackendFailure::from(format!("{id}: {error}")))
}

fn make(factory: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| format!("GStreamer element {factory} is unavailable"))
}

fn encoder(format: StreamFormat) -> Result<Vec<gst::Element>, String> {
    Ok(match format.codec {
        AudioCodec::Flac => vec![make("flacenc")?],
        AudioCodec::Opus => {
            let encoder = make("opusenc")?;
            encoder.set_property("bitrate", LOSSY_BITRATE);
            vec![encoder]
        }
        AudioCodec::Aac => {
            let encoder = make("avenc_aac")?;
            encoder.set_property("bitrate", i64::from(LOSSY_BITRATE));
            vec![encoder, make("aacparse")?]
        }
        AudioCodec::Mp3 => {
            let encoder = make("lamemp3enc")?;
            encoder.set_property_from_str("target", "bitrate");
            encoder.set_property("bitrate", LOSSY_BITRATE / 1000);
            vec![encoder]
        }
        AudioCodec::Vorbis => {
            let encoder = make("vorbisenc")?;
            encoder.set_property("bitrate", LOSSY_BITRATE);
            vec![encoder, make("oggmux")?]
        }
    })
}

/// The output element: what the output session renders leaves here, in real time, as at a
/// device. The encoder runs in a pipeline of its own: the session's flushes, at a pause or a
/// seek, stay out of it (`flacenc` has no flush and aborts on the samples it still holds), and
/// the stream it sends runs on in one timeline whatever the session does.
fn build(stream: Arc<OutputStream>, name: &str) -> Result<gst::Element, String> {
    let encoding = Encoding::start(stream);
    let bin = gst::Bin::with_name(name);
    let clock = make("clocksync")?;
    let sink = gst_app::AppSink::builder()
        .sync(false)
        .callbacks(encoding.feeder())
        .build();
    bin.add_many([&clock, sink.upcast_ref()])
        .map_err(|error| error.to_string())?;
    clock.link(&sink).map_err(|error| error.to_string())?;
    let ghost = gst::GhostPad::with_target(&clock.static_pad("sink").expect("clocksync input"))
        .map_err(|error| error.to_string())?;
    bin.add_pad(&ghost).map_err(|error| error.to_string())?;
    Ok(bin.upcast())
}

/// The encoding of one output element: one pipeline per format the session renders in, the
/// last one stopped with the element.
struct Encoding {
    stream: Arc<OutputStream>,
    id: String,
    current: parking_lot::Mutex<Option<EncoderPipeline>>,
}

/// An encoder and muxer for one rate and channel layout: `flacenc` can't change format once
/// started (upstream FIXME), so a new format gets a new pipeline and header.
struct EncoderPipeline {
    pipeline: gst::Pipeline,
    input: gst_app::AppSrc,
    format: gst_audio::AudioInfo,
}

impl Drop for EncoderPipeline {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl EncoderPipeline {
    fn start(stream: &OutputStream, format: gst_audio::AudioInfo) -> Result<Self, String> {
        let codec = stream.format();
        let pipeline = gst::Pipeline::with_name("rufin-stream-encoder");
        let input = gst_app::AppSrc::builder()
            .caps(&format.to_caps().map_err(|error| error.to_string())?)
            .format(gst::Format::Time)
            .is_live(true)
            .build();
        let mut chain = vec![
            input.clone().upcast::<gst::Element>(),
            make("audioconvert")?,
        ];
        chain.extend(encoder(codec)?);
        if codec.fragmented {
            let mux = make("isofmp4mux")?;
            mux.set_property("fragment-duration", FRAGMENT);
            mux.set_property("chunk-duration", FRAGMENT);
            chain.push(mux);
        }
        let output = gst_app::AppSink::builder()
            .sync(false)
            .buffer_list(true)
            .callbacks(publisher(stream.output().id.clone(), false))
            .build();
        chain.push(output.upcast());
        pipeline
            .add_many(&chain)
            .map_err(|error| error.to_string())?;
        gst::Element::link_many(&chain).map_err(|error| error.to_string())?;
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            pipeline,
            input,
            format,
        })
    }

    /// Sends what the encoder still holds, before the next pipeline's header goes out.
    fn finish(self) {
        if self.input.end_of_stream().is_ok()
            && let Some(bus) = self.pipeline.bus()
        {
            bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(2),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
        }
    }
}

impl Encoding {
    fn start(stream: Arc<OutputStream>) -> Arc<Self> {
        Arc::new(Self {
            id: stream.output().id.clone(),
            stream,
            current: parking_lot::Mutex::new(None),
        })
    }

    /// Hands what the session renders to the encoder, stamped one block after the other.
    fn feeder(self: Arc<Self>) -> gst_app::AppSinkCallbacks {
        let ending = Arc::clone(&self);
        // Where the blocks at this rate began, the rate, and the frames sent at it.
        let sent = parking_lot::Mutex::new((gst::ClockTime::ZERO, 0_u32, 0_u64));
        let at = |(base, rate, frames): (gst::ClockTime, u32, u64)| {
            base + gst::ClockTime::SECOND
                .mul_div_floor(frames, u64::from(rate.max(1)))
                .unwrap_or_default()
        };
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let (Some(caps), Some(buffer)) = (sample.caps(), sample.buffer()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let info = gst_audio::AudioInfo::from_caps(caps)
                    .map_err(|_| gst::FlowError::NotNegotiated)?;
                let mut current = self.current.lock();
                if current
                    .as_ref()
                    .is_none_or(|encoder| encoder.format != info)
                {
                    if let Some(finished) = current.take() {
                        finished.finish();
                    }
                    *current = Some(EncoderPipeline::start(&self.stream, info.clone()).map_err(
                        |error| {
                            tracing::warn!(%error, "the stream's encoder did not start");
                            gst::FlowError::Error
                        },
                    )?);
                }
                let encoder = current.as_ref().expect("an encoder for this format");
                let mut sent = sent.lock();
                if sent.1 != info.rate() {
                    *sent = (at(*sent), info.rate(), 0);
                }
                let start = at(*sent);
                // The sound goes out now: the picture is stamped by it.
                if let Some(stream) = playback::streams().get(&self.id) {
                    stream.sent_sound(std::time::Instant::now(), start.into());
                }
                sent.2 += (buffer.size() / info.bpf() as usize) as u64;
                let mut buffer = buffer.copy();
                {
                    let buffer = buffer.make_mut();
                    buffer.set_pts(start);
                    buffer.set_dts(gst::ClockTime::NONE);
                    buffer.set_duration(at(*sent) - start);
                    buffer.unset_flags(gst::BufferFlags::DISCONT | gst::BufferFlags::RESYNC);
                }
                encoder
                    .input
                    .push_buffer(buffer)
                    .map(|_| gst::FlowSuccess::Ok)
            })
            // The session ends its output before restarting it at a non-gapless join: flush
            // and drop the encoder; the next block starts a fresh one.
            .eos(move |_| {
                if let Some(finished) = ending.current.lock().take() {
                    finished.finish();
                }
            })
            .build()
    }
}

/// The stream headers the caps name, each by itself: an MP4 init segment, or a FLAC stream's
/// marker and metadata blocks. A fragment's own header is flagged as a header as well, so the
/// caps are what tells them apart.
fn stream_headers(caps: Option<&gst::CapsRef>) -> Vec<Vec<u8>> {
    caps.and_then(|caps| caps.structure(0))
        .and_then(|structure| structure.get::<gst::ArrayRef>("streamheader").ok())
        .map(|headers| {
            headers
                .iter()
                .filter_map(|value| value.get::<gst::Buffer>().ok())
                .filter_map(|buffer| buffer.map_readable().ok().map(|map| map.to_vec()))
                .collect()
        })
        .unwrap_or_default()
}

/// Hands each buffer to whoever takes the stream `id` now, the stream's header first: when it
/// changes, and to a consumer that came back after this output began.
fn publisher(id: String, picture: bool) -> gst_app::AppSinkCallbacks {
    let state = parking_lot::Mutex::new((Vec::<Vec<u8>>::new(), None::<Arc<OutputStream>>));
    gst_app::AppSinkCallbacks::builder()
        .new_sample(move |sink| {
            let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
            // A fragment comes as one list, its header and its media: one chunk, so a reader
            // that joins starts on a fragment.
            let buffers = match (sample.buffer_list(), sample.buffer()) {
                (Some(list), _) => list.iter_owned().collect::<Vec<_>>(),
                (None, Some(buffer)) => vec![buffer.to_owned()],
                (None, None) => return Ok(gst::FlowSuccess::Ok),
            };
            let mut state = state.lock();
            let (headers, taken_by) = &mut *state;
            let Some(stream) = playback::streams().get(&id) else {
                *taken_by = None;
                return Ok(gst::FlowSuccess::Ok);
            };
            let named = stream_headers(sample.caps());
            let new_consumer = !taken_by
                .as_ref()
                .is_some_and(|taken| Arc::ptr_eq(taken, &stream));
            let publish = |chunk| {
                if picture {
                    stream.publish_picture(chunk);
                } else {
                    stream.publish(chunk);
                }
            };
            if !named.is_empty() && (*headers != named || new_consumer) {
                publish(StreamChunk::Header(Arc::from(named.concat())));
                *headers = named;
            }
            *taken_by = Some(Arc::clone(&stream));
            let mut media = Vec::new();
            for buffer in &buffers {
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                if buffer.flags().contains(gst::BufferFlags::HEADER)
                    && headers
                        .iter()
                        .any(|header| header.as_slice() == map.as_slice())
                {
                    continue;
                }
                media.extend_from_slice(&map);
            }
            if !media.is_empty() {
                publish(StreamChunk::Media(Arc::from(media)));
            }
            Ok(gst::FlowSuccess::Ok)
        })
        .build()
}

/// The video encoders a browser's Media Source plays, the device's own first.
const PICTURE_ENCODERS: [&str; 3] = ["vah264enc", "openh264enc", "x264enc"];
/// A keyframe each fragment, so a page that joins sees the picture within a second.
const PICTURE_FRAGMENT: gst::ClockTime = gst::ClockTime::from_seconds(1);

/// Where a player shows its picture while a browser page is the output: into the stream's
/// picture, stamped on the sound's timeline, so the page shows it with what it hears.
pub(super) struct StreamPictures {
    id: String,
    shown: parking_lot::Mutex<Option<gst::Element>>,
    encoding: parking_lot::Mutex<Option<(gst::Caps, PictureEncoding)>>,
}

impl StreamPictures {
    pub(super) fn new(id: String) -> Arc<Self> {
        register_muxer();
        Arc::new(Self {
            id,
            shown: parking_lot::Mutex::new(None),
            encoding: parking_lot::Mutex::new(None),
        })
    }

    fn take(&self, sink: &gst_app::AppSink, sample: &gst::Sample) -> Result<(), String> {
        if self.shown.lock().as_ref() != Some(sink.upcast_ref()) {
            return Ok(());
        }
        let (Some(caps), Some(buffer)) = (sample.caps(), sample.buffer()) else {
            return Ok(());
        };
        let Some(place) = playback::streams()
            .get(&self.id)
            .and_then(|stream| stream.place_at(std::time::Instant::now()))
        else {
            return Ok(());
        };
        let mut encoding = self.encoding.lock();
        if encoding
            .as_ref()
            .is_none_or(|(current, _)| current.as_ref() != caps)
        {
            // Another size starts the picture's stream again, header first.
            *encoding = Some((caps.to_owned(), PictureEncoding::start(&self.id, caps)?));
        }
        let mut frame = buffer.copy();
        {
            let frame = frame.make_mut();
            frame.set_pts(gst::ClockTime::from_nseconds(place.as_nanos() as u64));
            frame.set_dts(gst::ClockTime::NONE);
        }
        let (_, encoding) = encoding.as_ref().expect("a picture encoding");
        encoding
            .input
            .push_buffer(frame)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

impl super::PictureHost for StreamPictures {
    fn sink(&self) -> Result<gst::Element, String> {
        let host = Arc::downgrade(&stream_pictures(&self.id));
        let sink = gst_app::AppSink::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "I420")
                    .build(),
            )
            .sync(true)
            .max_buffers(2)
            .drop(true)
            .callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        if let Some(host) = host.upgrade()
                            && let Err(error) = host.take(sink, &sample)
                        {
                            tracing::warn!(%error, "the picture could not go to the browser");
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            )
            .build();
        let bin = gst::Bin::new();
        let convert = make("videoconvert")?;
        bin.add_many([&convert, sink.upcast_ref()])
            .map_err(|error| error.to_string())?;
        convert.link(&sink).map_err(|error| error.to_string())?;
        let ghost =
            gst::GhostPad::with_target(&convert.static_pad("sink").expect("converter input"))
                .map_err(|error| error.to_string())?;
        bin.add_pad(&ghost).map_err(|error| error.to_string())?;
        Ok(bin.upcast())
    }

    fn show(&self, sink: Option<&gst::Element>) {
        // The bin's own sink takes the frames: the bin is what the engine names.
        let appsink = sink.and_then(|bin| {
            bin.downcast_ref::<gst::Bin>()?
                .iterate_sinks()
                .into_iter()
                .flatten()
                .next()
        });
        *self.shown.lock() = appsink;
    }
}

/// Each stream's picture host, so its sinks can reach it.
static STREAM_PICTURES: parking_lot::Mutex<
    std::collections::BTreeMap<String, Arc<StreamPictures>>,
> = parking_lot::Mutex::new(std::collections::BTreeMap::new());

/// The picture host of the browser stream `id`, which the engine for that output shows on.
pub(super) fn stream_pictures(id: &str) -> Arc<StreamPictures> {
    STREAM_PICTURES
        .lock()
        .entry(id.to_string())
        .or_insert_with(|| StreamPictures::new(id.to_string()))
        .clone()
}

/// One picture size's encoder: H.264 in fragmented MP4, each fragment a keyframe's.
struct PictureEncoding {
    pipeline: gst::Pipeline,
    input: gst_app::AppSrc,
}

impl Drop for PictureEncoding {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl PictureEncoding {
    fn start(id: &str, caps: &gst::CapsRef) -> Result<Self, String> {
        let encoder = PICTURE_ENCODERS
            .into_iter()
            .find_map(|name| gst::ElementFactory::make(name).build().ok())
            .ok_or("No H.264 encoder is available")?;
        let rate = caps
            .structure(0)
            .and_then(|structure| structure.get::<gst::Fraction>("framerate").ok())
            .filter(|rate| rate.numer() > 0)
            .map_or(30, |rate| (rate.numer() / rate.denom().max(1)).max(1));
        for (property, value) in [("key-int-max", rate as u32), ("gop-size", rate as u32)] {
            if encoder.find_property(property).is_some() {
                encoder.set_property_from_str(property, &value.to_string());
            }
        }
        if encoder.find_property("tune").is_some() {
            encoder.set_property_from_str("tune", "zerolatency");
        }
        let pipeline = gst::Pipeline::with_name("rufin-picture-encoder");
        let input = gst_app::AppSrc::builder()
            .caps(&caps.to_owned())
            .format(gst::Format::Time)
            .is_live(true)
            .build();
        // Square pixels at the picture's display shape, as a browser shows a frame as stored:
        // an anamorphic 720x480 goes out as 854x480. H.264 takes even sizes.
        let frame = caps.structure(0).ok_or("The picture has no caps")?;
        let size = |field| frame.get::<i32>(field).map_err(|error| error.to_string());
        let par = frame
            .get::<gst::Fraction>("pixel-aspect-ratio")
            .unwrap_or_else(|_| gst::Fraction::new(1, 1));
        let width = (i64::from(size("width")?) * i64::from(par.numer().max(1))
            / i64::from(par.denom().max(1)))
        .clamp(2, 16_384) as i32
            & !1;
        let square = make("capsfilter")?;
        square.set_property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("width", width)
                .field("height", size("height")?.max(2) & !1)
                .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                .build(),
        );
        let parse = make("h264parse")?;
        let mux = make("isofmp4mux")?;
        mux.set_property("fragment-duration", PICTURE_FRAGMENT);
        // The encoder refines its caps after the first frames: a new header, not a stop.
        mux.set_property_from_str("header-update-mode", "caps");
        let output = gst_app::AppSink::builder()
            .sync(false)
            .buffer_list(true)
            .callbacks(publisher(id.to_string(), true))
            .build();
        let chain = [
            input.upcast_ref::<gst::Element>(),
            &make("videoconvert")?,
            &make("videoscale")?,
            &square,
            &encoder,
            &parse,
            &mux,
            output.upcast_ref(),
        ];
        pipeline
            .add_many(chain)
            .map_err(|error| error.to_string())?;
        gst::Element::link_many(chain).map_err(|error| error.to_string())?;
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| error.to_string())?;
        Ok(Self { pipeline, input })
    }
}
