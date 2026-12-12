//! Plays a stream at its segment's rate without correcting the pitch. The samples pass as they
//! are, said to run that much faster, and their times shrink to match; the resampler that
//! follows brings them back to the rate they came in, so fewer of them play in less time.

use gst::glib;
use gst::prelude::*;
use gst::subclass::prelude::*;
use gstreamer as gst;
use gstreamer_audio as gst_audio;
use std::sync::{LazyLock, Mutex};

const NS: u128 = 1_000_000_000;

struct State {
    /// What comes in: its caps, frames a second and bytes a frame.
    input: Option<(gst::Caps, u64, usize)>,
    /// The rate of the segment that plays, and where it starts: times shrink towards there.
    speed: f64,
    start: gst::ClockTime,
    /// Where the run of blocks that follow each other began, and the frames it has since.
    run: Option<(gst::ClockTime, u64)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            input: None,
            speed: 1.0,
            start: gst::ClockTime::ZERO,
            run: None,
        }
    }
}

impl State {
    /// The frames a second the samples are said to have.
    fn said_rate(&self) -> Option<u64> {
        let (_, rate, _) = self.input.as_ref()?;
        Some(((*rate as f64 * self.speed).round() as u64).max(1))
    }

    fn output_caps(&self) -> Option<gst::Caps> {
        let (caps, ..) = self.input.as_ref()?;
        let rate = i32::try_from(self.said_rate()?).ok()?;
        let mut caps = caps.clone();
        caps.make_mut().set("rate", rate);
        Some(caps)
    }

    fn shrink(&self, time: gst::ClockTime) -> gst::ClockTime {
        let scaled = |span: gst::ClockTime| {
            gst::ClockTime::from_nseconds((span.nseconds() as f64 / self.speed).round() as u64)
        };
        match time.checked_sub(self.start) {
            Some(after) => self.start + scaled(after),
            None => self.start.saturating_sub(scaled(self.start - time)),
        }
    }
}

glib::wrapper! {
    /// Takes and gives `audio/x-raw`; what it gives has the rate it took times the segment's.
    pub struct PlainSpeed(ObjectSubclass<imp::PlainSpeed>)
        @extends gst::Element, gst::Object;
}

impl PlainSpeed {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for PlainSpeed {
    fn default() -> Self {
        Self::new()
    }
}

mod imp {
    use super::*;

    pub struct PlainSpeed {
        sinkpad: gst::Pad,
        srcpad: gst::Pad,
        state: Mutex<State>,
    }

    impl PlainSpeed {
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|p| p.into_inner())
        }

        fn sink_event(&self, pad: &gst::Pad, event: gst::Event) -> bool {
            match event.view() {
                gst::EventView::Caps(caps) => {
                    let caps = caps.caps_owned();
                    let Ok(info) = gst_audio::AudioInfo::from_caps(&caps) else {
                        return false;
                    };
                    let output = {
                        let mut state = self.state();
                        state.input = Some((caps, u64::from(info.rate()), info.bpf() as usize));
                        state.run = None;
                        state.output_caps()
                    };
                    output.is_some_and(|caps| {
                        self.srcpad.push_event(
                            gst::event::Caps::builder(&caps)
                                .seqnum(event.seqnum())
                                .build(),
                        )
                    })
                }
                gst::EventView::Segment(segment) => {
                    let Some(time) = segment.segment().downcast_ref::<gst::ClockTime>() else {
                        return gst::Pad::event_default(pad, Some(&*self.obj()), event);
                    };
                    // Backwards is not a speed.
                    let speed = Some(time.rate()).filter(|rate| *rate > 0.0).unwrap_or(1.0);
                    let mut shrunk = time.clone();
                    let (caps, stop, position) = {
                        let mut state = self.state();
                        let changed = state.speed != speed;
                        state.speed = speed;
                        state.start = time.start().unwrap_or(gst::ClockTime::ZERO);
                        state.run = None;
                        (
                            state.output_caps().filter(|_| changed),
                            time.stop().map(|stop| state.shrink(stop)),
                            time.position().map(|position| state.shrink(position)),
                        )
                    };
                    if time.rate() > 0.0 {
                        shrunk.set_rate(1.0);
                        shrunk.set_applied_rate(time.applied_rate() * time.rate());
                        shrunk.set_stop(stop);
                        shrunk.set_position(position);
                    }
                    if let Some(caps) = caps {
                        self.srcpad.push_event(gst::event::Caps::new(&caps));
                    }
                    self.srcpad.push_event(
                        gst::event::Segment::builder(&shrunk)
                            .seqnum(event.seqnum())
                            .build(),
                    )
                }
                gst::EventView::FlushStop(_) => {
                    self.state().run = None;
                    gst::Pad::event_default(pad, Some(&*self.obj()), event)
                }
                _ => gst::Pad::event_default(pad, Some(&*self.obj()), event),
            }
        }

        /// Any rate comes in: it goes out as another.
        fn sink_query(&self, pad: &gst::Pad, query: &mut gst::QueryRef) -> bool {
            let gst::QueryViewMut::Caps(caps) = query.view_mut() else {
                return gst::Pad::query_default(pad, Some(&*self.obj()), query);
            };
            let mut takes = self
                .srcpad
                .peer_query_caps(None)
                .intersect(&pad.pad_template_caps());
            for structure in takes.make_mut().iter_mut() {
                structure.remove_field("rate");
            }
            let takes = match caps.filter() {
                Some(filter) => filter.intersect(&takes),
                None => takes,
            };
            caps.set_result(&takes);
            true
        }

        fn chain(&self, mut buffer: gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
            {
                let mut state = self.state();
                let (Some(rate), Some((.., bytes))) = (state.said_rate(), state.input.as_ref())
                else {
                    return Err(gst::FlowError::NotNegotiated);
                };
                let frames = (buffer.size() / bytes) as u64;
                let stamp = |origin: gst::ClockTime, frame: u64| {
                    origin
                        + gst::ClockTime::from_nseconds(
                            (u128::from(frame) * NS / u128::from(rate)) as u64,
                        )
                };
                // Blocks that follow each other are counted, so their times fit the rate they
                // are said to have exactly; a block that starts anew says where.
                if buffer.flags().contains(gst::BufferFlags::DISCONT) || state.run.is_none() {
                    state.run = buffer.pts().map(|pts| (state.shrink(pts), 0));
                }
                let buffer = buffer.make_mut();
                match &mut state.run {
                    Some((origin, count)) => {
                        let (from, to) = (stamp(*origin, *count), stamp(*origin, *count + frames));
                        buffer.set_pts(from);
                        buffer.set_duration(to - from);
                        *count += frames;
                    }
                    None => buffer.set_duration(stamp(gst::ClockTime::ZERO, frames)),
                }
                buffer.set_dts(gst::ClockTime::NONE);
            }
            self.srcpad.push(buffer)
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PlainSpeed {
        const NAME: &'static str = "RufinPlainSpeed";
        type Type = super::PlainSpeed;
        type ParentType = gst::Element;

        fn with_class(klass: &Self::Class) -> Self {
            let sinkpad = gst::Pad::builder_from_template(&klass.pad_template("sink").unwrap())
                .chain_function(|_, parent, buffer| {
                    Self::catch_panic_pad_function(
                        parent,
                        || Err(gst::FlowError::Error),
                        |speed| speed.chain(buffer),
                    )
                })
                .event_function(|pad, parent, event| {
                    Self::catch_panic_pad_function(
                        parent,
                        || false,
                        |speed| speed.sink_event(pad, event),
                    )
                })
                .query_function(|pad, parent, query| {
                    Self::catch_panic_pad_function(
                        parent,
                        || false,
                        |speed| speed.sink_query(pad, query),
                    )
                })
                .build();
            let srcpad =
                gst::Pad::builder_from_template(&klass.pad_template("src").unwrap()).build();
            Self {
                sinkpad,
                srcpad,
                state: Mutex::default(),
            }
        }
    }

    impl ObjectImpl for PlainSpeed {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_pad(&self.sinkpad).unwrap();
            obj.add_pad(&self.srcpad).unwrap();
        }
    }

    impl GstObjectImpl for PlainSpeed {}

    impl ElementImpl for PlainSpeed {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static METADATA: LazyLock<gst::subclass::ElementMetadata> = LazyLock::new(|| {
                gst::subclass::ElementMetadata::new(
                    "Plain speed",
                    "Filter/Audio",
                    "Plays a stream at its segment's rate, pitch and all",
                    "Rufin",
                )
            });
            Some(&METADATA)
        }

        fn pad_templates() -> &'static [gst::PadTemplate] {
            static PADS: LazyLock<Vec<gst::PadTemplate>> = LazyLock::new(|| {
                let caps = gst_audio::AudioCapsBuilder::new_interleaved().build();
                [
                    ("sink", gst::PadDirection::Sink),
                    ("src", gst::PadDirection::Src),
                ]
                .into_iter()
                .map(|(name, direction)| {
                    gst::PadTemplate::new(name, direction, gst::PadPresence::Always, &caps).unwrap()
                })
                .collect()
            });
            &PADS
        }

        fn change_state(
            &self,
            transition: gst::StateChange,
        ) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
            let result = self.parent_change_state(transition)?;
            if transition == gst::StateChange::PausedToReady {
                *self.state() = State::default();
            }
            Ok(result)
        }
    }
}
