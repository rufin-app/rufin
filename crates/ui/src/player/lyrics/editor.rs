//! Edit Lyrics' Timing view: the lines with their times, the song's waveform above them with a
//! marker for each timed line, and a dock that plays the song and times the next line or word.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use localization::tr;
use playback::CurrentMediaId;
use rufin_core::lyrics::{
    CurrentLyrics, CurrentLyricsContent, LyricsAlignment, LyricsDocument, LyricsEditing,
    PreparedLyrics, active_lyrics_line_index, lyric_line_has_text, lyrics_time_text,
    parse_lyrics_time, playback_position_for_lyrics_position,
};

use super::view::{KaraokeText, LyricsCueHighlight};
use crate::player::PlayerUi;

/// How far back and forward the dock's buttons jump.
const JUMP_MILLIS: u64 = 2_000;
/// The seconds of song the waveform shows at first, and how far zoom goes either way.
const WAVE_SECONDS: f64 = 12.0;
const WAVE_SECONDS_RANGE: std::ops::RangeInclusive<f64> = 3.0..=60.0;
/// The speeds the dock offers for timing.
const SPEEDS: [f64; 3] = [0.5, 0.75, 1.0];
/// How near a press must be to a marker, in pixels, to take it.
const MARKER_REACH: f64 = 8.0;

/// What a drag on the waveform does.
#[derive(Clone, Copy)]
enum Drag {
    /// Moves the line at this index, from the time it had.
    Marker { line: usize, from: u64 },
    /// Scrolls the song under the playhead, from where it was.
    Scrub { from: f64 },
}

/// A line's row and the widgets that follow playback.
struct Row {
    line: usize,
    widget: gtk::ListBoxRow,
    parts: Vec<KaraokeText>,
}

mod imp {
    use super::*;

    /// The waveform strip: it draws whatever its owner draws.
    #[derive(Default)]
    pub struct TimingWave {
        pub(super) draw: RefCell<Option<Box<dyn Fn(&gtk::Widget, &gtk::Snapshot)>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TimingWave {
        const NAME: &'static str = "RufinTimingWave";
        type Type = super::TimingWave;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("timing-wave");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for TimingWave {}

    impl WidgetImpl for TimingWave {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Vertical => (WAVE_HEIGHT, WAVE_HEIGHT, -1, -1),
                _ => (0, 0, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(draw) = self.draw.borrow().as_ref() {
                draw(self.obj().upcast_ref(), snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct TimingWave(ObjectSubclass<imp::TimingWave>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// How tall the waveform strip is, its markers above the song's levels.
const WAVE_HEIGHT: i32 = 84;

pub(crate) struct TimingEditor {
    pub(crate) root: gtk::Box,
    player: Weak<PlayerUi>,
    media_id: CurrentMediaId,
    wave: TimingWave,
    lines: gtk::ListBox,
    untimed: gtk::Label,
    tip: gtk::Label,
    play: gtk::Button,
    time: gtk::Button,
    time_content: adw::ButtonContent,
    undo: gtk::Button,
    redo: gtk::Button,
    speed: gtk::MenuButton,
    speed_label: gtk::Label,
    document: RefCell<Option<Arc<LyricsDocument>>>,
    prepared: RefCell<Option<Arc<PreparedLyrics>>>,
    editing: Cell<Option<LyricsEditing>>,
    /// The line picked in the list: its tools show, and word timing goes to it.
    selected: Cell<Option<usize>>,
    /// The lines timed word by word.
    words: RefCell<HashSet<usize>>,
    rows: RefCell<Vec<Row>>,
    wave_seconds: Cell<f64>,
    drag: Cell<Option<Drag>>,
    /// Where a drag on the waveform has the song or the marker now, in lyrics milliseconds.
    dragged: Cell<Option<f64>>,
    /// Where the last drawing put each marker, line and pill: its left and right edges, line
    /// index and time.
    markers: RefCell<Vec<(f64, f64, usize, u64)>>,
}

impl TimingEditor {
    pub(crate) fn new(player: &Rc<PlayerUi>, media_id: CurrentMediaId) -> Rc<Self> {
        let resource = "player/lyrics/timing.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            root: gtk::Box,
            wave_host: gtk::Box,
            zoom_in: gtk::Button,
            zoom_out: gtk::Button,
            lines: gtk::ListBox,
            untimed: gtk::Label,
            tip: gtk::Label,
            back: gtk::Button,
            play: gtk::Button,
            forward: gtk::Button,
            speed: gtk::MenuButton,
            time: gtk::Button,
            time_content: adw::ButtonContent,
            undo: gtk::Button,
            redo: gtk::Button,
        });
        let wave = glib::Object::new::<TimingWave>();
        wave.set_hexpand(true);
        wave.update_property(&[gtk::accessible::Property::Label(&tr("Waveform"))]);
        wave_host.append(&wave);
        let editor = Rc::new(Self {
            root,
            player: Rc::downgrade(player),
            media_id,
            wave,
            lines,
            untimed,
            tip,
            play,
            time,
            time_content,
            undo,
            redo,
            speed,
            speed_label: gtk::Label::new(None),
            document: RefCell::default(),
            prepared: RefCell::default(),
            editing: Cell::default(),
            selected: Cell::default(),
            words: RefCell::default(),
            rows: RefCell::default(),
            wave_seconds: Cell::new(WAVE_SECONDS),
            drag: Cell::default(),
            dragged: Cell::default(),
            markers: RefCell::default(),
        });
        editor.connect_dock(&back, &forward);
        editor.connect_wave(&zoom_in, &zoom_out);
        editor.follow_playback();
        editor
    }

    fn connect_dock(self: &Rc<Self>, back: &gtk::Button, forward: &gtk::Button) {
        let weak = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.jump(-1);
            }
        });
        let weak = Rc::downgrade(self);
        forward.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.jump(1);
            }
        });
        let weak = Rc::downgrade(self);
        self.play.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.play_pause();
            }
        });
        let weak = Rc::downgrade(self);
        self.time.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.time_now();
            }
        });
        let weak = Rc::downgrade(self);
        self.undo.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.walk(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.redo.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.walk(true);
            }
        });
        // The speeds for timing, the one that plays checked.
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::new();
        let mut group = None::<gtk::CheckButton>;
        let rate = self.playback_rate();
        for speed in SPEEDS {
            let choice = gtk::CheckButton::with_label(&speed_text(speed));
            choice.set_group(group.as_ref());
            choice.set_active((rate - speed).abs() < 0.01);
            let (weak, shown) = (Rc::downgrade(self), popover.downgrade());
            choice.connect_toggled(move |choice| {
                if choice.is_active()
                    && let Some(editor) = weak.upgrade()
                {
                    editor.set_speed(speed);
                    if let Some(shown) = shown.upgrade() {
                        shown.popdown();
                    }
                }
            });
            group.get_or_insert(choice.clone());
            list.append(&choice);
        }
        popover.set_child(Some(&list));
        self.speed.set_popover(Some(&popover));
        self.speed.set_child(Some(&self.speed_label));
        self.speed_label.set_text(&speed_text(rate));
    }

    /// Follows playback each frame: the playing line lights and the waveform scrolls.
    fn follow_playback(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.root.add_tick_callback(move |_, _| {
            let Some(editor) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            editor.refresh();
            let position = editor.position();
            let document = editor.document.borrow().clone();
            let active = document
                .as_deref()
                .and_then(|document| active_lyrics_line_index(&document.lines, position));
            for row in editor.rows.borrow().iter() {
                let playing = Some(row.line) == active;
                if playing != row.widget.has_css_class("playing") {
                    if playing {
                        row.widget.add_css_class("playing");
                    } else {
                        row.widget.remove_css_class("playing");
                    }
                }
                for part in &row.parts {
                    part.set_position(if playing { position } else { i128::MIN });
                }
            }
            let playing = editor.playing();
            editor.play.set_icon_name(if playing {
                "rufin-media-playback-pause-symbolic"
            } else {
                "rufin-media-playback-start-symbolic"
            });
            editor
                .play
                .set_tooltip_text(Some(&if playing { tr("Pause") } else { tr("Play") }));
            editor.wave.queue_draw();
            glib::ControlFlow::Continue
        });
    }

    /// Takes the edited lyrics as they show now, and builds the list again when they changed.
    fn refresh(self: &Rc<Self>) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        let Some(lyrics) = player.selected_lyrics() else {
            return;
        };
        let (document, prepared, editing) = match &*lyrics.projection.borrow() {
            CurrentLyrics::Ready {
                media_id,
                content:
                    Some(CurrentLyricsContent::Document {
                        document,
                        prepared,
                        editing,
                        ..
                    }),
                ..
            } if media_id.media_uri == self.media_id.media_uri => {
                (Arc::clone(document), Arc::clone(prepared), *editing)
            }
            _ => return,
        };
        drop(lyrics);
        let same = self
            .prepared
            .borrow()
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, &prepared));
        if same && self.editing.get() == editing {
            return;
        }
        *self.document.borrow_mut() = Some(document);
        *self.prepared.borrow_mut() = Some(prepared);
        self.editing.set(editing);
        self.rebuild();
    }

    /// The list, the dock's undo and redo, its button and the count of lines without a time.
    fn rebuild(self: &Rc<Self>) {
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        let prepared = self.prepared.borrow().clone();
        let editing = self.editing.get();
        let next = editing
            .and_then(|editing| editing.next_line)
            .map(|line| line as usize);
        self.undo
            .set_sensitive(editing.is_some_and(|editing| editing.can_undo));
        self.redo
            .set_sensitive(editing.is_some_and(|editing| editing.can_redo));
        let untimed = document
            .lines
            .iter()
            .filter(|line| lyric_line_has_text(line) && line.start_millis.is_none())
            .count();
        self.untimed.set_visible(untimed > 0);
        self.untimed
            .set_text(&tr("{n} lines have no time yet").replace("{n}", &untimed.to_string()));
        // What to do next, for what the editor shows now.
        self.tip.set_text(&if self.timing_words() {
            tr("Press Time word as each word starts; a word ends where the next one starts")
        } else if document.lines.iter().all(|line| line.start_millis.is_none()) {
            tr("Play the song and press Time line as the line marked Next starts")
        } else {
            tr("Drag a marker on the waveform to move its line, or pick a line to time it word by word")
        });
        self.time_content.set_label(&if self.timing_words() {
            tr("Time word")
        } else {
            tr("Time line")
        });
        let scroll = self.lines.parent().and_then(|viewport| viewport.parent());
        let kept = scroll
            .and_downcast_ref::<gtk::ScrolledWindow>()
            .map(|scroll| scroll.vadjustment().value());
        self.lines.remove_all();
        let mut rows = Vec::new();
        for (index, line) in document.lines.iter().enumerate() {
            if !lyric_line_has_text(line) {
                continue;
            }
            let prepared_line = prepared
                .as_deref()
                .and_then(|prepared| prepared.lines.get(index));
            rows.push(self.row(index, line, prepared_line, Some(index) == next));
            self.lines
                .append(&rows.last().expect("a row was just added").widget);
        }
        *self.rows.borrow_mut() = rows;
        if let (Some(value), Some(scroll)) = (
            kept,
            self.lines
                .parent()
                .and_then(|viewport| viewport.parent())
                .and_downcast::<gtk::ScrolledWindow>(),
        ) {
            glib::idle_add_local_once(move || scroll.vadjustment().set_value(value));
        }
    }

    fn row(
        self: &Rc<Self>,
        index: usize,
        line: &rufin_core::lyrics::LyricsLine,
        prepared: Option<&rufin_core::lyrics::PreparedLyricsLine>,
        next: bool,
    ) -> Row {
        let selected = self.selected.get() == Some(index);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.add_css_class("lyrics-timing-row");
        // The line's time: a chip that opens to type one.
        let chip = gtk::MenuButton::builder()
            .child(
                &gtk::Label::builder()
                    .label(
                        line.start_millis
                            .map_or_else(|| "--:--.--".to_string(), lyrics_time_text),
                    )
                    .width_chars(8)
                    .build(),
            )
            .valign(gtk::Align::Center)
            .always_show_arrow(false)
            .tooltip_text(tr("Type a time"))
            .build();
        chip.add_css_class("lyrics-time-chip");
        if line.start_millis.is_none() {
            chip.add_css_class("untimed");
        }
        let entry = gtk::Entry::builder()
            .placeholder_text("00:00.00")
            .text(line.start_millis.map(lyrics_time_text).unwrap_or_default())
            .width_chars(9)
            .build();
        let popover = gtk::Popover::builder().child(&entry).build();
        chip.set_popover(Some(&popover));
        let weak = Rc::downgrade(self);
        entry.connect_activate(move |entry| {
            if let (Some(editor), Some(millis)) = (weak.upgrade(), parse_lyrics_time(&entry.text()))
            {
                editor.set_line_start(index, Some(millis));
            }
        });
        content.append(&chip);
        // The line as the lyrics pane draws it, its sung words lighting as playback goes.
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        body.set_hexpand(true);
        let mut parts = Vec::new();
        match prepared.filter(|_| line.cue_lines.iter().any(|cue| !cue.cues.is_empty())) {
            Some(prepared) => {
                for (cue_line, timed) in line.cue_lines.iter().zip(&prepared.cue_lines) {
                    let part = KaraokeText::new(&cue_line.text, LyricsAlignment::Start);
                    for span in &timed.surface {
                        part.add_highlight(LyricsCueHighlight {
                            range: span.range.clone(),
                            timings: span.timings.clone(),
                            progress: Cell::new(0.0),
                        });
                    }
                    body.append(&part);
                    parts.push(part);
                }
            }
            None => {
                let label = gtk::Label::builder()
                    .label(line.text.trim())
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .build();
                label.add_css_class("lyrics-timing-line");
                body.append(&label);
            }
        }
        if selected && self.words.borrow().contains(&index) {
            body.append(&word_chips(line));
        }
        content.append(&body);
        if next {
            let badge = gtk::Label::new(Some(&tr("Next")));
            badge.set_valign(gtk::Align::Center);
            badge.add_css_class("lyrics-next-badge");
            content.append(&badge);
        }
        if selected {
            let words = gtk::ToggleButton::builder()
                .icon_name("rufin-rich-text-symbolic")
                .tooltip_text(tr("Words"))
                .active(self.words.borrow().contains(&index))
                .valign(gtk::Align::Center)
                .build();
            words.add_css_class("flat");
            let weak = Rc::downgrade(self);
            words.connect_toggled(move |words| {
                if let Some(editor) = weak.upgrade() {
                    if words.is_active() {
                        editor.words.borrow_mut().insert(index);
                    } else {
                        editor.words.borrow_mut().remove(&index);
                    }
                    let editor = Rc::clone(&editor);
                    glib::idle_add_local_once(move || editor.rebuild());
                }
            });
            let clear = gtk::Button::builder()
                .icon_name("rufin-edit-clear-symbolic")
                .tooltip_text(tr("Clear the time"))
                .valign(gtk::Align::Center)
                .sensitive(line.start_millis.is_some())
                .build();
            clear.add_css_class("flat");
            let weak = Rc::downgrade(self);
            clear.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.set_line_start(index, None);
                }
            });
            content.append(&words);
            content.append(&clear);
        }
        let widget = gtk::ListBoxRow::builder().child(&content).build();
        if selected {
            widget.add_css_class("selected");
        }
        if next {
            widget.add_css_class("next");
        }
        // A click picks the line: its tools show, and word timing goes to it.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(editor) = weak.upgrade()
                && editor.selected.replace(Some(index)) != Some(index)
            {
                let editor = Rc::clone(&editor);
                glib::idle_add_local_once(move || editor.rebuild());
            }
        });
        content.add_controller(click);
        Row {
            line: index,
            widget,
            parts,
        }
    }

    fn connect_wave(self: &Rc<Self>, zoom_in: &gtk::Button, zoom_out: &gtk::Button) {
        let weak = Rc::downgrade(self);
        *self.wave.imp().draw.borrow_mut() = Some(Box::new(move |widget, snapshot| {
            if let Some(editor) = weak.upgrade() {
                editor.draw_wave(widget, snapshot);
            }
        }));
        for (button, factor) in [(zoom_in, 0.7), (zoom_out, 1.0 / 0.7)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    let seconds = (editor.wave_seconds.get() * factor)
                        .clamp(*WAVE_SECONDS_RANGE.start(), *WAVE_SECONDS_RANGE.end());
                    editor.wave_seconds.set(seconds);
                }
            });
        }
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, _| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            // The marker drawn last is on top.
            let marker =
                editor
                    .markers
                    .borrow()
                    .iter()
                    .rev()
                    .find_map(|&(left, right, line, from)| {
                        (left..=right)
                            .contains(&x)
                            .then_some(Drag::Marker { line, from })
                    });
            editor.drag.set(Some(marker.unwrap_or(Drag::Scrub {
                from: editor.position() as f64,
            })));
            editor.dragged.set(None);
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, _| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            editor.dragged.set(editor.dragged_to(dx));
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, dx, _| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            let dragged = editor.dragged_to(dx);
            editor.dragged.set(None);
            match (editor.drag.take(), dragged.filter(|_| dx != 0.0)) {
                (Some(Drag::Marker { line, .. }), Some(millis)) => {
                    editor.set_line_start(line, Some(millis.round() as u64));
                }
                (Some(Drag::Scrub { .. }), Some(millis)) => {
                    editor.seek_lyrics(millis.round() as u64)
                }
                _ => {}
            }
        });
        self.wave.add_controller(drag);
    }

    /// Where a drag `dx` pixels long has the marker or the song.
    fn dragged_to(&self, dx: f64) -> Option<f64> {
        let per_pixel = self.wave_seconds.get() * 1_000.0 / f64::from(self.wave.width().max(1));
        match self.drag.get()? {
            Drag::Marker { from, .. } => Some((from as f64 + dx * per_pixel).max(0.0)),
            Drag::Scrub { from } => Some((from - dx * per_pixel).max(0.0)),
        }
    }

    /// Where on the waveform a lyrics time is, with `center` under the playhead.
    fn wave_x(&self, millis: f64, center: f64, width: f64) -> f64 {
        width / 2.0 + (millis - center) / (self.wave_seconds.get() * 1_000.0) * width
    }

    fn draw_wave(&self, widget: &gtk::Widget, snapshot: &gtk::Snapshot) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let foreground = widget.color();
        let shade = |alpha: f32| {
            let mut color = foreground;
            color.set_alpha(alpha);
            color
        };
        let accent = adw::StyleManager::default().accent_color_rgba();
        let fill = |color: &gdk::RGBA, x: f64, y: f64, w: f64, h: f64| {
            snapshot.append_color(
                color,
                &graphene::Rect::new(x as f32, y as f32, w as f32, h as f32),
            );
        };
        let drag = self.drag.get();
        let center = match (drag, self.dragged.get()) {
            (Some(Drag::Scrub { .. }), Some(millis)) => millis,
            _ => self.position() as f64,
        };
        let window = self.wave_seconds.get() * 1_000.0;
        // The song's levels, as the waveform seekbar draws them.
        let duration = player
            .selected_playback()
            .map_or(0, |playback| playback.transport.duration_millis) as f64;
        let amplitudes = player
            .waveform()
            .filter(|waveform| {
                waveform.media_id.as_ref().map(|id| &id.media_uri) == Some(&self.media_id.media_uri)
            })
            .map(|waveform| waveform.amplitudes())
            .unwrap_or_default();
        let wave_top = 24.0;
        let middle = wave_top + (height - wave_top) / 2.0;
        let reach = (height - wave_top) / 2.0 - 4.0;
        let bar = shade(0.3);
        let mut x = 0.0;
        while x < width {
            let millis = center + (x - width / 2.0) / width * window;
            let level = if amplitudes.is_empty()
                || duration <= 0.0
                || !(0.0..=duration).contains(&millis)
            {
                0.04
            } else {
                let index = (millis / duration * amplitudes.len() as f64) as usize;
                amplitudes
                    .get(index)
                    .copied()
                    .unwrap_or_default()
                    .clamp(0.04, 1.0)
            };
            fill(&bar, x, middle - reach * level, 2.0, reach * level * 2.0);
            x += 3.0;
        }
        // A marker for each timed line, with its words.
        let mut font = gtk::pango::FontDescription::new();
        font.set_absolute_size(11.0 * f64::from(gtk::pango::SCALE));
        font.set_weight(gtk::pango::Weight::Bold);
        let mut markers = self.markers.borrow_mut();
        markers.clear();
        if let Some(document) = self.document.borrow().as_deref() {
            let active = active_lyrics_line_index(&document.lines, center as i128);
            let mut placed = document
                .lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    let time = line.start_millis?;
                    let start = match (drag, self.dragged.get()) {
                        (Some(Drag::Marker { line, .. }), Some(millis)) if line == index => millis,
                        _ => time as f64,
                    };
                    Some((self.wave_x(start, center, width), index, time))
                })
                .collect::<Vec<_>>();
            placed.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (position, &(at, index, time)) in placed.iter().enumerate() {
                if !(-200.0..=width + 4.0).contains(&at) {
                    continue;
                }
                let current = Some(index) == active;
                let color = if current { accent } else { shade(0.12) };
                fill(&color, at, 4.0, 2.0, height - 8.0);
                // A pill with the line's words, as wide as the gap to the next marker allows.
                let room = placed
                    .get(position + 1)
                    .map_or(160.0, |next| (next.0 - at - 3.0).min(160.0));
                let mut right = at + 2.0;
                if room >= 28.0 {
                    let layout =
                        widget.create_pango_layout(Some(document.lines[index].text.trim()));
                    layout.set_font_description(Some(&font));
                    layout.set_width(((room - 12.0) as i32) * gtk::pango::SCALE);
                    layout.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    let (text_width, text_height) = layout.pixel_size();
                    let (pill_width, pill_height) =
                        (f64::from(text_width) + 12.0, f64::from(text_height) + 2.0);
                    right = at + pill_width;
                    let pill = gsk::RoundedRect::from_rect(
                        graphene::Rect::new(at as f32, 4.0, pill_width as f32, pill_height as f32),
                        (pill_height / 2.0) as f32,
                    );
                    snapshot.push_rounded_clip(&pill);
                    snapshot.append_color(&color, pill.bounds());
                    snapshot.pop();
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(at as f32 + 6.0, 5.0));
                    let text = if current {
                        gdk::RGBA::WHITE
                    } else {
                        shade(0.9)
                    };
                    snapshot.append_layout(&layout, &text);
                    snapshot.restore();
                }
                markers.push((at - MARKER_REACH, right, index, time));
            }
        }
        // The playhead, with the time it stands at.
        fill(&accent, width / 2.0 - 1.0, 0.0, 2.0, height);
        let layout = widget.create_pango_layout(Some(&lyrics_time_text(center.max(0.0) as u64)));
        layout.set_font_description(Some(&font));
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            width as f32 / 2.0 + 5.0,
            height as f32 - 16.0,
        ));
        snapshot.append_layout(&layout, &accent);
        snapshot.restore();
    }

    /// Whether the dock's button times words: the picked line is timed word by word.
    fn timing_words(&self) -> bool {
        self.selected
            .get()
            .is_some_and(|line| self.words.borrow().contains(&line))
    }

    /// Times the next line, or the picked line's next word, where playback is.
    pub(crate) fn time_now(&self) {
        let (Some(player), Some(window)) = (self.player.upgrade(), self.shell()) else {
            return;
        };
        let position = u64::try_from(player.lyrics_position_millis(player.playback_position_now()))
            .unwrap_or_default();
        let lyrics = &window.products.lyrics;
        match self.selected.get().filter(|_| self.timing_words()) {
            Some(line) => lyrics.edit_time_word(self.media_id.clone(), line as u32, position),
            None => lyrics.edit_time_line(self.media_id.clone(), None, position),
        }
    }

    fn set_line_start(&self, line: usize, millis: Option<u64>) {
        if let Some(window) = self.shell() {
            window
                .products
                .lyrics
                .edit_line_start(self.media_id.clone(), line as u32, millis);
        }
    }

    pub(crate) fn walk(&self, forward: bool) {
        if let Some(window) = self.shell() {
            if forward {
                window.products.lyrics.edit_redo(self.media_id.clone());
            } else {
                window.products.lyrics.edit_undo(self.media_id.clone());
            }
        }
    }

    pub(crate) fn play_pause(&self) {
        if let Some(window) = self.shell() {
            window.products.playback.play_pause();
        }
    }

    fn jump(&self, direction: i64) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        let now = player.playback_position_now();
        let to = if direction < 0 {
            now.saturating_sub(JUMP_MILLIS)
        } else {
            now.saturating_add(JUMP_MILLIS)
        };
        if let Some(window) = self.shell() {
            window.products.playback.seek_millis(to);
        }
    }

    /// Seeks to where a lyrics time plays.
    fn seek_lyrics(&self, millis: u64) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        let offset = player
            .selected_lyrics()
            .map_or(0, |lyrics| lyrics.offset_millis.get());
        if let Some(window) = self.shell() {
            window
                .products
                .playback
                .seek_millis(playback_position_for_lyrics_position(millis, offset));
        }
    }

    fn set_speed(&self, speed: f64) {
        self.speed_label.set_text(&speed_text(speed));
        if let Some(player) = self.player.upgrade() {
            player.update_playback_settings(|settings| settings.playback_rate = speed);
        }
    }

    fn playback_rate(&self) -> f64 {
        self.player.upgrade().map_or(1.0, |player| {
            player
                .selected_playback()
                .map_or(1.0, |playback| playback.transport.playback_rate)
        })
    }

    fn playing(&self) -> bool {
        self.player.upgrade().is_some_and(|player| {
            player.selected_playback().is_some_and(|playback| {
                playback.transport.effective_state() == playback::TransportStatus::Playing
            })
        })
    }

    /// Where the lyrics are now, in their milliseconds.
    fn position(&self) -> i128 {
        self.player.upgrade().map_or(0, |player| {
            player.lyrics_position_millis(player.playback_position_now())
        })
    }

    fn shell(&self) -> Option<Rc<crate::shell::shell::Shell>> {
        self.player.upgrade().and_then(|player| player.shell())
    }
}

/// A line's words, each with the time it starts where it has one.
fn word_chips(line: &rufin_core::lyrics::LyricsLine) -> gtk::FlowBox {
    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(30)
        .row_spacing(6)
        .column_spacing(6)
        .build();
    let cues = line
        .cue_lines
        .first()
        .map(|cue_line| cue_line.cues.as_slice())
        .unwrap_or_default();
    let text = line
        .cue_lines
        .first()
        .map_or(line.text.as_str(), |cue_line| cue_line.text.as_str());
    let next = cues.last().map_or(0, |cue| cue.byte_end_exclusive);
    let mut marked = false;
    for word in text.split_whitespace() {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        let time = cues
            .iter()
            .find(|cue| cue.byte_start == start)
            .map(|cue| cue.start_millis);
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chip.add_css_class("lyrics-word-chip");
        chip.append(&gtk::Label::new(Some(word)));
        let when = gtk::Label::new(Some(&time.map_or_else(
            || "--.--".to_string(),
            |millis| {
                lyrics_time_text(millis)
                    .split_once(':')
                    .map_or_else(String::new, |(_, seconds)| seconds.to_string())
            },
        )));
        when.add_css_class("dim-label");
        when.add_css_class("caption");
        chip.append(&when);
        if time.is_some() {
            chip.add_css_class("timed");
        } else if start >= next && !marked {
            chip.add_css_class("next");
            marked = true;
        }
        chips.append(&chip);
    }
    chips
}

fn speed_text(speed: f64) -> String {
    format!("{}×", (speed * 100.0).round() / 100.0)
}
