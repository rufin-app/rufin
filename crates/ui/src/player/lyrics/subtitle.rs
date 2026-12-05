//! The lyrics line sung now, as the subtitle on a video's picture.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;
use rufin_core::lyrics::{
    CurrentLyrics, CurrentLyricsContent, LyricsAlignment, PreparedLyrics, sung_lyrics_line_index,
};

use super::view::{KaraokeText, LyricsCueHighlight};
use crate::player::state::current_playback_media_id;

impl crate::player::PlayerUi {
    /// A subtitle: the playing track's lyrics line that is sung now, lit word by word where
    /// the lyrics time their words and the lyrics light them. It follows playback while it
    /// shows, and is empty while the lyrics have no line there or pictures show none.
    pub(crate) fn subtitle(self: &Rc<Self>) -> gtk::Box {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::End);
        root.set_can_target(false);
        root.add_css_class("video-line");
        // Empty, its box stays away until a line shows.
        root.set_opacity(0.0);
        let player = Rc::downgrade(self);
        // The lyrics, the line and whether its words light, of what the subtitle shows.
        let shown = RefCell::new(None::<(Arc<PreparedLyrics>, usize, bool)>);
        root.add_tick_callback(move |root, _| {
            let Some(player) = player.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let position = player.lyrics_position_millis(player.playback_position_now());
            let sung = player.sung_line(position);
            let same = match (&*shown.borrow(), &sung) {
                (Some((lyrics, line, lit)), Some((_, other, at, lights))) => {
                    Arc::ptr_eq(lyrics, other) && line == at && lit == lights
                }
                (None, None) => true,
                _ => false,
            };
            if !same {
                while let Some(part) = root.first_child() {
                    root.remove(&part);
                }
                root.remove_css_class("lit");
                if let Some((lyrics, prepared, index, lit)) = &sung {
                    let line = &lyrics.lines[*index];
                    if *lit && !line.cue_lines.is_empty() {
                        root.add_css_class("lit");
                        let timed = &prepared.lines[*index].cue_lines;
                        for (cue, timed) in line.cue_lines.iter().zip(timed) {
                            let part = KaraokeText::new(&cue.text, LyricsAlignment::Center);
                            for span in &timed.surface {
                                part.add_highlight(LyricsCueHighlight {
                                    range: span.range.clone(),
                                    timings: span.timings.clone(),
                                    progress: Cell::new(0.0),
                                });
                            }
                            root.append(&part);
                        }
                    } else if !line.text.trim().is_empty() {
                        root.append(&KaraokeText::new(line.text.trim(), LyricsAlignment::Center));
                    }
                    // The line's romanization and translation sit under it, as in the lyrics.
                    if root.first_child().is_some() {
                        let shown = &prepared.lines[*index];
                        let romanization = player
                            .lyrics_romanization_shown()
                            .then(|| {
                                (shown.reading.as_deref())
                                    .map(|reading| reading.romanization.clone())
                                    .filter(|romanization| !romanization.is_empty())
                                    .or_else(|| {
                                        let words = (shown.cue_lines.iter())
                                            .filter_map(|cue| cue.reading.as_deref())
                                            .map(|reading| reading.romanization.as_str())
                                            .filter(|romanization| !romanization.is_empty())
                                            .collect::<Vec<_>>();
                                        (!words.is_empty()).then(|| words.join(" "))
                                    })
                                    .or_else(|| shown.pronunciation.clone())
                            })
                            .flatten();
                        for companion in [romanization, shown.translation.clone()]
                            .into_iter()
                            .flatten()
                        {
                            let label = gtk::Label::new(Some(&companion));
                            label.set_wrap(true);
                            label.set_justify(gtk::Justification::Center);
                            label.add_css_class("video-line-companion");
                            root.append(&label);
                        }
                    }
                }
                root.set_opacity(if root.first_child().is_some() {
                    1.0
                } else {
                    0.0
                });
                shown.replace(sung.map(|(_, prepared, line, lit)| (prepared, line, lit)));
            }
            let mut part = root.first_child();
            while let Some(text) = part {
                if let Some(text) = text.downcast_ref::<KaraokeText>() {
                    text.set_position(position);
                }
                part = text.next_sibling();
            }
            glib::ControlFlow::Continue
        });
        root
    }

    /// Whether the lyrics show their romanization.
    fn lyrics_romanization_shown(&self) -> bool {
        self.shell().is_some_and(|shell| {
            shell
                .settings
                .current
                .borrow()
                .lyrics
                .preferences
                .show_romanization
        })
    }

    /// The playing track's lyrics with the line sung at `position` and whether its words
    /// light, while pictures show the lyrics line.
    #[allow(clippy::type_complexity)]
    fn sung_line(
        &self,
        position: i128,
    ) -> Option<(
        Arc<rufin_core::lyrics::LyricsDocument>,
        Arc<PreparedLyrics>,
        usize,
        bool,
    )> {
        let shell = self.shell()?;
        let lit = {
            let settings = shell.settings.current.borrow();
            if !settings.playback.lyrics_on_video {
                return None;
            }
            settings.lyrics.preferences.karaoke_mode
        };
        let player = self.selected_playback();
        // A subtitle track of the file plays in the line's place.
        let subtitled = (player.as_deref())
            .and_then(|player| player.transport.current.as_ref()?.stream.as_ref())
            .is_some_and(|stream| stream.tracks.subtitle_playing.is_some());
        if subtitled {
            return None;
        }
        let playing = current_playback_media_id(player.as_deref());
        let lyrics = self.selected_lyrics()?;
        let CurrentLyrics::Ready {
            media_id,
            content:
                Some(CurrentLyricsContent::Document {
                    document, prepared, ..
                }),
            ..
        } = &*lyrics.projection.borrow()
        else {
            return None;
        };
        if playing.as_ref() != Some(media_id) {
            return None;
        }
        let line = sung_lyrics_line_index(&document.lines, position)?;
        Some((Arc::clone(document), Arc::clone(prepared), line, lit))
    }
}
