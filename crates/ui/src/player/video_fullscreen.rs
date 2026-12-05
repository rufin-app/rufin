//! A video's picture over the whole window, and the button on Now Playing's picture that
//! opens it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use localization::tr;
use playback::TransportStatus;
use rufin_core::settings::presentation::format_duration;

use crate::player::state::current_playback_media_id;
use crate::widgets::artwork::ArtworkTile;

/// How long the title and controls stay once the pointer rests.
const CONTROLS_REST: Duration = Duration::from_secs(3);

pub struct VideoParts {
    /// The buttons on Now Playing's picture, which the pointer over it shows.
    pub(super) osd: gtk::Box,
    osd_fullscreen: gtk::Button,
    /// The subtitles on Now Playing's picture and on the sidebar's.
    pub(super) lines: std::cell::OnceCell<(gtk::Box, gtk::Box)>,
    /// The track whose picture showed last.
    pub(super) track: RefCell<Option<String>>,
    fullscreen: RefCell<Option<Fullscreen>>,
}

struct Fullscreen {
    root: gtk::Overlay,
    picture: gtk::Picture,
    title: gtk::Label,
    artist: gtk::Label,
    elapsed: gtk::Label,
    seek: gtk::Scale,
    duration: gtk::Label,
    play: gtk::Button,
    /// The file's chapters, which the seek bar marks.
    chapters: Rc<RefCell<Vec<playback::Chapter>>>,
    refresh: glib::SourceId,
    rest: Rc<RefCell<Option<glib::SourceId>>>,
    /// Opening it made the window fullscreen, so leaving it gives the window back its size.
    took_screen: bool,
}

/// The button on a picture that plays it over the whole window.
pub(super) fn build_osd() -> (gtk::Box, gtk::Button) {
    let resource = "player/video_osd.ui";
    let builder = crate::ui_resource::builder(resource);
    crate::objects!(builder, resource, {
        osd: gtk::Box,
        fullscreen: gtk::Button,
    });
    (osd, fullscreen)
}

pub fn build_video_parts(cover: &ArtworkTile) -> VideoParts {
    let (osd, fullscreen) = build_osd();
    cover.area.add_overlay(&osd);
    VideoParts {
        osd,
        osd_fullscreen: fullscreen,
        lines: std::cell::OnceCell::new(),
        track: RefCell::new(None),
        fullscreen: RefCell::new(None),
    }
}

pub(crate) fn connect_video_controls(shell: &Rc<super::PlayerUi>) {
    // The sidebar's picture has the button too.
    for button in [
        &shell.views.video.osd_fullscreen,
        &shell.right_panel.video_fullscreen,
    ] {
        let weak = Rc::downgrade(shell);
        button.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.open_video_fullscreen();
            }
        });
    }
    let (stage_line, side_line) = (shell.subtitle(), shell.subtitle());
    for line in [&stage_line, &side_line] {
        line.set_visible(false);
    }
    let cover = &shell.views.fullscreen_player.cover.area;
    cover.add_overlay(&stage_line);
    cover.set_measure_overlay(&stage_line, false);
    cover.set_clip_overlay(&stage_line, true);
    shell.right_panel.video.add_overlay(&side_line);
    shell.right_panel.video.set_clip_overlay(&side_line, true);
    let _ = shell.views.video.lines.set((stage_line, side_line));
    // A click on the picture opens it too.
    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_PRIMARY)
        .build();
    let weak = Rc::downgrade(shell);
    click.connect_released(move |gesture, presses, _, _| {
        let Some(shell) = weak.upgrade() else {
            return;
        };
        if presses == 1 && shell.views.fullscreen_player.cover.video_ratio().is_some() {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            shell.open_video_fullscreen();
        }
    });
    shell
        .views
        .fullscreen_player
        .cover
        .area
        .add_controller(click);
}

impl super::PlayerUi {
    pub(crate) fn video_fullscreen_open(&self) -> bool {
        self.views.video.fullscreen.borrow().is_some()
    }

    /// The picture the fullscreen view plays, or none so the view gives it up.
    pub(super) fn set_video_fullscreen_picture(&self, picture: Option<&gtk::gdk::Paintable>) {
        if let Some(view) = self.views.video.fullscreen.borrow().as_ref() {
            view.picture.set_paintable(picture);
        }
    }

    pub fn open_video_fullscreen(self: &Rc<Self>) {
        let Some(shell) = self.shell() else {
            return;
        };
        if self.video_fullscreen_open() {
            return;
        }
        let resource = "player/video_fullscreen.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            root: gtk::Overlay,
            picture: gtk::Picture,
            title: gtk::Label,
            artist: gtk::Label,
            elapsed: gtk::Label,
            seek: gtk::Scale,
            duration: gtk::Label,
            previous: gtk::Button,
            play: gtk::Button,
            next: gtk::Button,
            tracks: gtk::MenuButton,
            leave: gtk::Button,
        });
        let playback = shell.products.playback.clone();
        previous.connect_clicked({
            let playback = playback.clone();
            move |_| playback.previous()
        });
        play.connect_clicked({
            let playback = playback.clone();
            move |_| playback.play_pause()
        });
        next.connect_clicked({
            let playback = playback.clone();
            move |_| playback.next()
        });
        // The bar's seeking: a drag previews, the release seeks.
        super::bottom::connect_seek_scale(self, &seek);
        // Under the pointer, the time there and the video's picture at it.
        let (bubble, frame, time) = (
            gtk::Popover::new(),
            gtk::Picture::new(),
            gtk::Label::new(None),
        );
        bubble.set_autohide(false);
        bubble.set_focusable(false);
        bubble.set_has_arrow(false);
        bubble.set_position(gtk::PositionType::Top);
        bubble.add_css_class("slider-value-popover");
        bubble.add_css_class("player-slider-preview");
        frame.set_can_shrink(false);
        frame.set_visible(false);
        frame.add_css_class("seek-frame");
        time.add_css_class("tabular-numeric");
        let place = gtk::Box::new(gtk::Orientation::Vertical, 4);
        place.append(&frame);
        place.append(&time);
        bubble.set_child(Some(&place));
        let chapters = Rc::new(RefCell::new(Vec::<playback::Chapter>::new()));
        let named = Rc::clone(&chapters);
        crate::widgets::scale::install_pointer_value_bubble(
            &seek,
            bubble,
            time,
            move |scale, x, y| {
                let scale = scale.downcast_ref::<gtk::Scale>()?;
                let seconds = crate::widgets::scale::scale_value_at(scale, x, y);
                let millis = (seconds * 1_000.0) as u64;
                crate::video::show_seek_frame(&frame, millis);
                let range = scale.range_rect();
                let time = format_duration(seconds.round() as u32);
                // The chapter the place is in is named with its time.
                let chapter = (named.borrow().iter().rev())
                    .find(|chapter| chapter.start_millis <= millis)
                    .and_then(|chapter| chapter.title.clone());
                Some((
                    chapter.map_or(time.clone(), |chapter| format!("{time} · {chapter}")),
                    f64::from(range.y()) + f64::from(range.height()) / 2.0,
                ))
            },
        );
        let weak = Rc::downgrade(self);
        tracks.set_create_popup_func(move |button| {
            if let Some(shell) = weak.upgrade() {
                button.set_popover(Some(&shell.video_tracks_popover()));
            }
        });
        // The lyrics line sits over the controls, and lower once they rest.
        root.add_overlay(&self.subtitle());
        let weak = Rc::downgrade(self);
        leave.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.close_video_fullscreen();
            }
        });

        // The title and controls show while the pointer moves and a while after.
        let rest = Rc::new(RefCell::new(None::<glib::SourceId>));
        let wake = {
            let (root, rest) = (root.downgrade(), Rc::clone(&rest));
            move || {
                let Some(root) = root.upgrade() else {
                    return;
                };
                root.remove_css_class("resting");
                root.set_cursor(None);
                if let Some(timer) = rest.borrow_mut().take() {
                    timer.remove();
                }
                let (resting, timer) = (root.downgrade(), Rc::clone(&rest));
                let source = glib::timeout_add_local_once(CONTROLS_REST, move || {
                    timer.borrow_mut().take();
                    if let Some(root) = resting.upgrade() {
                        root.add_css_class("resting");
                        root.set_cursor_from_name(Some("none"));
                    }
                });
                rest.borrow_mut().replace(source);
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let last = Cell::new((f64::NAN, f64::NAN));
        motion.connect_motion({
            let wake = wake.clone();
            move |_, x, y| {
                // A layout change under a resting pointer reports its place again.
                if last.replace((x, y)) != (x, y) {
                    wake();
                }
            }
        });
        root.add_controller(motion);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed({
            let wake = wake.clone();
            move |_, key, _, _| {
                wake();
                match (key, weak.upgrade()) {
                    (gtk::gdk::Key::Escape, Some(shell)) => {
                        shell.close_video_fullscreen();
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            }
        });
        root.add_controller(keys);
        let leave_twice = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_PRIMARY)
            .build();
        let weak = Rc::downgrade(self);
        leave_twice.connect_pressed(move |_, presses, _, _| {
            if presses == 2
                && let Some(shell) = weak.upgrade()
            {
                shell.close_video_fullscreen();
            }
        });
        picture.add_controller(leave_twice);

        let weak = Rc::downgrade(self);
        let refresh = glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(shell) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            shell.refresh_video_fullscreen();
            glib::ControlFlow::Continue
        });

        let overlay = &shell.chrome.app_root_overlay;
        overlay.add_overlay(&root);
        overlay.set_measure_overlay(&root, false);
        // The window's header is not part of the picture.
        shell.chrome.topbar.header.set_visible(false);
        let window = &shell.chrome.window;
        let took_screen =
            cfg!(not(any(target_os = "windows", target_os = "macos"))) && !window.is_fullscreen();
        if took_screen {
            window.fullscreen();
        }
        root.grab_focus();
        wake();
        self.views.video.fullscreen.replace(Some(Fullscreen {
            root,
            picture,
            title,
            artist,
            elapsed,
            seek,
            duration,
            play,
            chapters,
            refresh,
            rest,
            took_screen,
        }));
        self.refresh_video_fullscreen();
        // The track's lyrics load for the line on the picture.
        self.request_auto_lyrics_if_needed();
        self.sync_picture();
    }

    pub fn close_video_fullscreen(self: &Rc<Self>) {
        let Some(view) = self.views.video.fullscreen.borrow_mut().take() else {
            return;
        };
        view.refresh.remove();
        if let Some(timer) = view.rest.borrow_mut().take() {
            timer.remove();
        }
        view.picture.set_paintable(gtk::gdk::Paintable::NONE);
        if let Some(shell) = self.shell() {
            shell.chrome.app_root_overlay.remove_overlay(&view.root);
            shell.chrome.topbar.header.set_visible(true);
            if view.took_screen {
                shell.chrome.window.unfullscreen();
            }
        }
        self.sync_picture();
    }

    /// Shows `subtitle` on the playing video's picture.
    fn show_video_subtitle(self: &Rc<Self>, subtitle: &rufin_core::lyrics::VideoSubtitle) {
        use rufin_core::lyrics::VideoSubtitle;
        let lines = !matches!(subtitle, VideoSubtitle::Off | VideoSubtitle::Track { .. });
        self.update_playback_settings(|settings| {
            if !matches!(subtitle, VideoSubtitle::Track { .. }) {
                settings.lyrics_on_video = lines;
            }
        });
        let Some(window) = self.shell() else {
            return;
        };
        window.products.playback.set_subtitle_track(match subtitle {
            VideoSubtitle::Track { id } => Some(id.clone()),
            _ => None,
        });
        let label = match subtitle {
            VideoSubtitle::Subtitles { label } => Some(label.clone()),
            VideoSubtitle::Lyrics => None,
            VideoSubtitle::Off | VideoSubtitle::Track { .. } => return,
        };
        if let Some(media_id) = current_playback_media_id(self.selected_playback().as_deref()) {
            window.products.lyrics.choose_subtitle(media_id, label);
        }
    }

    /// The subtitles and the audio tracks the playing file can play, each a choice.
    fn video_tracks_popover(self: &Rc<Self>) -> gtk::Popover {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        list.add_css_class("video-tracks");
        let heading = |text: String| {
            let heading = gtk::Label::new(Some(&text));
            heading.set_xalign(0.0);
            heading.add_css_class("heading");
            list.append(&heading);
        };
        let popover = gtk::Popover::new();
        let choices = |items: Vec<(String, bool, Box<dyn Fn(&Rc<Self>)>)>| {
            let mut group = None::<gtk::CheckButton>;
            for (label, active, choose) in items {
                let choice = gtk::CheckButton::with_label(&label);
                choice.set_group(group.as_ref());
                choice.set_active(active);
                let (weak, shown) = (Rc::downgrade(self), popover.downgrade());
                choice.connect_toggled(move |choice| {
                    if choice.is_active()
                        && let Some(shell) = weak.upgrade()
                    {
                        choose(&shell);
                        if let Some(shown) = shown.upgrade() {
                            shown.popdown();
                        }
                    }
                });
                group.get_or_insert(choice.clone());
                list.append(&choice);
            }
        };
        let tracks = (self.selected_playback())
            .and_then(|player| player.transport.current.as_ref()?.stream.clone())
            .map(|stream| stream.tracks)
            .unwrap_or_default();
        let lyrics = (self.shell())
            .is_some_and(|shell| shell.settings.current.borrow().playback.lyrics_on_video);
        let named = |index: usize, track: &playback::MediaTrack| {
            (track.title.clone())
                .or_else(|| track.language.clone())
                .unwrap_or_else(|| {
                    tr("Track {number}").replace("{number}", &(index + 1).to_string())
                })
        };
        // Off, the lyrics' own lines, one of the video's subtitles, or a track of the file.
        let current_lyrics = (self.selected_lyrics())
            .map(|lyrics| lyrics.projection.borrow().clone())
            .unwrap_or(rufin_core::lyrics::CurrentLyrics::Cleared);
        heading(tr("Subtitles"));
        choices(
            rufin_core::lyrics::video_subtitle_choices(&current_lyrics, tracks.clone(), lyrics)
                .into_iter()
                .map(|choice| {
                    let choose: Box<dyn Fn(&Rc<Self>)> = Box::new(move |shell: &Rc<Self>| {
                        shell.show_video_subtitle(&choice.subtitle);
                    });
                    (choice.title, choice.active, choose)
                })
                .collect(),
        );
        if tracks.audio.len() > 1 {
            heading(tr("Audio"));
            choices(
                tracks
                    .audio
                    .iter()
                    .enumerate()
                    .map(|(index, track)| {
                        let id = track.id.clone();
                        let choose: Box<dyn Fn(&Rc<Self>)> = Box::new(move |shell| {
                            if let Some(window) = shell.shell() {
                                window.products.playback.set_audio_track(id.clone());
                            }
                        });
                        (
                            named(index, track),
                            tracks.audio_playing.as_ref() == Some(&track.id),
                            choose,
                        )
                    })
                    .collect(),
            );
        }
        popover.set_child(Some(&list));
        popover
    }

    fn refresh_video_fullscreen(&self) {
        let view = self.views.video.fullscreen.borrow();
        let (Some(view), Some(player)) = (view.as_ref(), self.selected_playback()) else {
            return;
        };
        let transport = &player.transport;
        if let Some(current) = &transport.current {
            let track = &current.row.track.metadata;
            view.title.set_text(&track.title);
            view.artist.set_text(&track.artist);
        }
        let playing = matches!(
            transport.effective_state(),
            TransportStatus::Playing | TransportStatus::Buffering | TransportStatus::Resolving
        );
        let (icon, name) = if playing {
            ("rufin-media-playback-pause-symbolic", tr("Pause"))
        } else {
            ("rufin-media-playback-start-symbolic", tr("Play"))
        };
        if view.play.icon_name().as_deref() != Some(icon) {
            view.play.set_icon_name(icon);
            view.play.set_tooltip_text(Some(&name));
            view.play
                .update_property(&[gtk::accessible::Property::Label(&name)]);
        }
        let duration = (transport.duration_millis / 1_000).min(u64::from(u32::MAX)) as u32;
        let chapters = (transport.current.as_ref())
            .and_then(|current| current.stream.as_ref())
            .map(|stream| stream.tracks.chapters.clone())
            .unwrap_or_default();
        if *view.chapters.borrow() != chapters {
            view.seek.clear_marks();
            for chapter in &chapters {
                view.seek.add_mark(
                    (chapter.start_millis / 1_000) as f64,
                    gtk::PositionType::Top,
                    None,
                );
            }
            view.chapters.replace(chapters);
        }
        // A drag shows where its release would land until playback is there.
        let position = self
            .seek_preview_seconds()
            .unwrap_or((self.playback_position_now() / 1_000) as u32)
            .min(duration);
        view.seek.set_range(0.0, f64::from(duration.max(1)));
        view.seek.set_value(f64::from(position));
        view.seek.set_sensitive(transport.can_seek);
        view.elapsed.set_text(&format_duration(position));
        view.duration.set_text(&format_duration(duration));
    }
}
