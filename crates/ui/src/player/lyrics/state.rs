use super::{search::LyricsSearchDialog, view::LyricsPane};
use crate::widgets::lyrics_editor::parse_lyrics_offset_millis;
use adw::prelude::*;
use gtk::glib;
use rufin_core::lyrics::playback_position_for_lyrics_position;
use std::cell::{Cell, RefCell};
pub struct LyricsState {
    pub panel_visible: Cell<bool>,
    pub dictionary_toast: RefCell<Option<adw::Toast>>,
}

pub struct SelectedLyricsState {
    pub projection: RefCell<CurrentLyrics>,
    pub offset_millis: Cell<i64>,
    /// The playback position the highlight last started from, and when it was observed.
    pub position_anchor: Cell<Option<(u64, std::time::Instant)>>,
    pub timing_source: RefCell<Option<glib::SourceId>>,
    pub right_pane_dirty: Cell<bool>,
    pub fullscreen_pane_dirty: Cell<bool>,
    pub search_dialog: RefCell<Option<LyricsSearchDialog>>,
    pub settings_dialogs: [gtk::glib::WeakRef<adw::Dialog>; 2],
    /// The lines an open Settings dialog keeps above its Lyrics page, one per dialog.
    pub stages: [RefCell<Option<LyricsStage>>; 2],
    pub right_pane: LyricsPane,
    pub fullscreen_pane: LyricsPane,
}

pub struct LyricsStage {
    pub pane: LyricsPane,
    /// The strip holding the pane, shown while something plays.
    pub host: adw::Clamp,
    pub dirty: Cell<bool>,
}

impl SelectedLyricsState {
    fn stage_panes(&self) -> Vec<LyricsPane> {
        self.stages
            .iter()
            .filter_map(|stage| stage.borrow().as_ref().map(|stage| stage.pane.clone()))
            .collect()
    }

    pub fn new() -> Self {
        let right_pane = LyricsPane::new();
        right_pane.use_right_panel_scrollbar();
        right_pane.widget().add_css_class("lyrics-sidebar");
        let fullscreen_pane = LyricsPane::new();
        fullscreen_pane.use_right_panel_scrollbar();
        fullscreen_pane.widget().add_css_class("lyrics-fullscreen");
        fullscreen_pane
            .widget()
            .add_css_class("fullscreen-player-pane");
        Self {
            projection: RefCell::new(CurrentLyrics::Cleared),
            offset_millis: Cell::new(0),
            position_anchor: Cell::new(None),
            timing_source: RefCell::new(None),
            right_pane_dirty: Cell::new(true),
            fullscreen_pane_dirty: Cell::new(true),
            search_dialog: RefCell::new(None),
            settings_dialogs: std::array::from_fn(|_| gtk::glib::WeakRef::new()),
            stages: std::array::from_fn(|_| RefCell::new(None)),
            right_pane,
            fullscreen_pane,
        }
    }
}

use std::rc::Rc;
use std::sync::Arc;

use localization::tr;
use rufin_core::lyrics::LyricsDocument;
use rufin_core::lyrics::{CurrentLyrics, CurrentLyricsContent};

use crate::player::PlayerUi;
use crate::player::state::{current_playback_media_id, current_playback_track_id};

impl PlayerUi {
    pub fn right_lyrics_surface_visible(&self) -> bool {
        !self.fullscreen_player_visible()
            && self.right_sidebar_visible()
            && self.lyrics.panel_visible.get()
    }

    pub fn fullscreen_lyrics_surface_visible(&self) -> bool {
        self.fullscreen_player_visible()
            && self.views.fullscreen_player.experience_visible()
            && self.views.fullscreen_player.lyrics_enabled.get()
    }

    pub fn lyrics_surface_visible(&self) -> bool {
        self.right_lyrics_surface_visible()
            || self.fullscreen_lyrics_surface_visible()
            || self.video_fullscreen_open()
            || (self.views.video.lines.get())
                .is_some_and(|(stage, side)| stage.is_visible() || side.is_visible())
            || self
                .selected_lyrics()
                .is_some_and(|lyrics| lyrics.stages.iter().any(|stage| stage.borrow().is_some()))
    }

    pub fn visible_lyrics(&self) -> Option<Arc<LyricsDocument>> {
        let current_media = current_playback_media_id(self.selected_playback().as_deref());
        let lyrics = self.selected_lyrics()?;
        match &*lyrics.projection.borrow() {
            CurrentLyrics::Ready {
                media_id,
                content: Some(CurrentLyricsContent::Document { document, .. }),
                ..
            } if current_media.as_ref() == Some(media_id) => Some(document.clone()),
            CurrentLyrics::Cleared
            | CurrentLyrics::Loading { .. }
            | CurrentLyrics::Ready { .. } => None,
        }
    }

    fn current_lyrics_resolved(&self) -> bool {
        let current_media = current_playback_media_id(self.selected_playback().as_deref());
        let Some(lyrics) = self.selected_lyrics() else {
            return false;
        };
        matches!(
            &*lyrics.projection.borrow(),
            CurrentLyrics::Ready {
                media_id,
                content: Some(_),
                ..
            } if current_media.as_ref() == Some(media_id)
        )
    }

    pub fn current_lyrics_loading(&self) -> bool {
        let current_media = current_playback_media_id(self.selected_playback().as_deref());
        let Some(lyrics) = self.selected_lyrics() else {
            return false;
        };
        matches!(
            &*lyrics.projection.borrow(),
            CurrentLyrics::Loading { media_id }
                if current_media.as_ref() == Some(media_id)
        )
    }

    pub fn apply_current_lyrics(self: &Rc<Self>, projection: CurrentLyrics) {
        let Some(lyrics) = self.selected_lyrics() else {
            return;
        };
        let (media_id, has_lyrics) = match &projection {
            CurrentLyrics::Ready {
                media_id, content, ..
            } => (Some(media_id.clone()), content.is_some()),
            CurrentLyrics::Loading { media_id } => (Some(media_id.clone()), false),
            CurrentLyrics::Cleared => (None, false),
        };
        let changed = lyrics.apply_projection(projection);
        self.render_lyrics_panel();
        if let Some(media_id) = media_id
            && let Some(dialog) = lyrics.search_dialog.borrow().as_ref()
            && dialog.media_id == media_id
            && dialog.status.text().as_str() == tr("Searching...")
            && !self.current_lyrics_loading()
        {
            dialog.status.set_text(&if has_lyrics {
                tr("Lyrics loaded")
            } else {
                tr("No lyrics")
            });
        }
        if changed {
            self.refocus_current_lyrics_highlight();
        }
    }

    pub fn refocus_current_lyrics_highlight(&self) {
        let lyrics = self.visible_lyrics();
        let position_millis = self.lyrics_position_millis(self.current_position_millis());
        let Some(selected_lyrics) = self.selected_lyrics() else {
            return;
        };
        if self.right_lyrics_surface_visible() {
            selected_lyrics
                .right_pane
                .refocus_highlight(lyrics.as_deref(), position_millis);
        }
        if self.fullscreen_lyrics_surface_visible() {
            selected_lyrics
                .fullscreen_pane
                .refocus_highlight(lyrics.as_deref(), position_millis);
        }
        for pane in selected_lyrics.stage_panes() {
            pane.refocus_highlight(lyrics.as_deref(), position_millis);
        }
    }

    pub fn request_initial_lyrics_if_needed(&self) {
        self.request_auto_lyrics_if_needed();
    }

    pub fn request_auto_lyrics_if_needed(&self) {
        let Some(media_id) = current_playback_media_id(self.selected_playback().as_deref()) else {
            return;
        };
        if self.current_lyrics_resolved() || self.current_lyrics_loading() {
            return;
        }
        if !self.lyrics_surface_visible() {
            return;
        }
        if let Some(shell) = self.shell() {
            shell.products.lyrics.load(media_id);
        }
    }

    pub fn suppress_auto_lyrics_for_current(self: &Rc<Self>) {
        let Some(media_id) = current_playback_media_id(self.selected_playback().as_deref()) else {
            return;
        };
        let Some(track_id) = current_playback_track_id(self.selected_playback().as_deref()) else {
            return;
        };
        let Some(shell) = self.shell() else {
            return;
        };
        shell.products.lyrics.clear_fetched(media_id);
        shell
            .settings
            .update_app_settings("lyrics auto-search setting", |settings| {
                settings.lyrics.suppress_auto_lyrics(&track_id)
            });
        self.render_lyrics_panel();
    }

    pub fn update_lyrics_highlight(self: &Rc<Self>) {
        self.cancel_scheduled_lyrics_highlight();
        self.update_lyrics_highlight_at(self.current_position_millis(), std::time::Instant::now());
    }

    pub fn update_lyrics_highlight_at(
        self: &Rc<Self>,
        position_millis: u64,
        observed_at: std::time::Instant,
    ) {
        if !self.lyrics_surface_visible() {
            return;
        }
        let lyrics = self.visible_lyrics();
        // Playback moves on at its rate since it was observed.
        let rate = self
            .selected_playback()
            .as_deref()
            .map_or(1.0, |player| player.transport.playback_rate);
        let current_position = position_millis
            .saturating_add((observed_at.elapsed().as_millis() as f64 * rate) as u64);
        let lyrics_position_millis = self.lyrics_position_millis(current_position);
        let Some(selected_lyrics) = self.selected_lyrics() else {
            return;
        };
        selected_lyrics
            .position_anchor
            .set(Some((position_millis, observed_at)));
        if self.right_lyrics_surface_visible() {
            selected_lyrics
                .right_pane
                .update_highlight(lyrics.as_deref(), lyrics_position_millis);
        }
        if self.fullscreen_lyrics_surface_visible() {
            selected_lyrics
                .fullscreen_pane
                .update_highlight(lyrics.as_deref(), lyrics_position_millis);
        }
        for pane in selected_lyrics.stage_panes() {
            pane.update_highlight(lyrics.as_deref(), lyrics_position_millis);
        }
        self.schedule_next_lyrics_highlight(position_millis, observed_at, lyrics_position_millis);
    }

    pub fn lyrics_position_millis(&self, position_millis: u64) -> i128 {
        let offset_millis = self
            .selected_lyrics()
            .map_or(0, |lyrics| lyrics.offset_millis.get());
        i128::from(position_millis) + i128::from(offset_millis)
    }

    pub fn set_lyrics_offset_from_text(self: &Rc<Self>, value: &str) {
        let Some(offset_millis) = parse_lyrics_offset_millis(value) else {
            self.update_lyrics_offset_controls();
            return;
        };
        self.set_lyrics_offset(offset_millis);
    }

    pub fn apply_lyrics_offset_from_text(self: &Rc<Self>, value: &str) {
        let Some(offset_millis) = parse_lyrics_offset_millis(value) else {
            return;
        };
        let Some(lyrics) = self.selected_lyrics() else {
            return;
        };
        let changed = lyrics.offset_millis.replace(offset_millis) != offset_millis;
        drop(lyrics);
        if changed {
            self.refresh_lyrics_highlight();
        }
    }

    pub(super) fn set_lyrics_offset(self: &Rc<Self>, offset_millis: i64) {
        let Some(lyrics) = self.selected_lyrics() else {
            return;
        };
        let changed = lyrics.offset_millis.replace(offset_millis) != offset_millis;
        drop(lyrics);
        self.update_lyrics_offset_controls();
        if changed {
            self.refresh_lyrics_highlight();
        }
    }

    fn update_lyrics_offset_controls(&self) {
        let Some(lyrics) = self.selected_lyrics() else {
            return;
        };
        let offset_millis = lyrics.offset_millis.get();
        for pane in [&lyrics.right_pane, &lyrics.fullscreen_pane] {
            pane.set_offset_action(offset_millis, true);
        }
    }

    /// Highlights again from the position playback was last observed at, which an offset
    /// change leaves where it is.
    fn refresh_lyrics_highlight(self: &Rc<Self>) {
        let anchor = self
            .selected_lyrics()
            .and_then(|lyrics| lyrics.position_anchor.get());
        match anchor {
            Some((position_millis, observed_at)) if self.playback_advancing() => {
                self.cancel_scheduled_lyrics_highlight();
                self.update_lyrics_highlight_at(position_millis, observed_at);
            }
            _ => self.update_lyrics_highlight(),
        }
    }

    fn playback_advancing(&self) -> bool {
        self.selected_playback()
            .as_deref()
            .is_some_and(|player| player.transport.state == playback::TransportStatus::Playing)
    }

    /// Where playback is now: its last observed position, moved on at the playback rate.
    pub(crate) fn playback_position_now(&self) -> u64 {
        let anchor = self
            .selected_lyrics()
            .and_then(|lyrics| lyrics.position_anchor.get());
        let (Some((position_millis, observed_at)), true) = (anchor, self.playback_advancing())
        else {
            return self.current_position_millis();
        };
        let rate = self
            .selected_playback()
            .as_deref()
            .map_or(1.0, |player| player.transport.playback_rate);
        position_millis.saturating_add((observed_at.elapsed().as_millis() as f64 * rate) as u64)
    }

    pub fn current_position_millis(&self) -> u64 {
        self.selected_playback()
            .as_deref()
            .map_or(0, |player| player.transport.position_millis)
    }

    /// Times a line of the shown lyrics where playback is now: the line at `line`, or the next.
    pub(super) fn stamp_lyrics_line(&self, line: Option<usize>) {
        let Some(media_id) = current_playback_media_id(self.selected_playback().as_deref()) else {
            return;
        };
        if let Some(shell) = self.shell() {
            shell.products.lyrics.stamp_line(
                media_id,
                line.and_then(|line| u32::try_from(line).ok()),
                self.playback_position_now(),
            );
        }
    }

    /// Shows the lyrics as they were before lines were timed.
    pub(super) fn cancel_lyrics_stamps(&self) {
        let Some(media_id) = current_playback_media_id(self.selected_playback().as_deref()) else {
            return;
        };
        if let Some(shell) = self.shell() {
            shell.products.lyrics.cancel_stamps(media_id);
        }
    }

    pub fn seek_to_lyrics_position(self: &Rc<Self>, position_millis: u64) {
        let Some(lyrics) = self.selected_lyrics() else {
            return;
        };
        lyrics.right_pane.clear_follow_scroll_pause();
        lyrics.fullscreen_pane.clear_follow_scroll_pause();
        let offset_millis = lyrics.offset_millis.get();
        drop(lyrics);
        let position_millis = playback_position_for_lyrics_position(position_millis, offset_millis);
        if let Some(shell) = self.shell() {
            shell.products.playback.seek_millis(position_millis);
        }
        self.update_lyrics_highlight_at(position_millis, std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::parse_lyrics_offset_millis;

    #[test]
    fn lyrics_offset_input_accepts_milliseconds() {
        assert_eq!(parse_lyrics_offset_millis("100ms"), Some(100));
        assert_eq!(parse_lyrics_offset_millis(" -250 ms "), Some(-250));
        assert_eq!(parse_lyrics_offset_millis("50"), Some(50));
        assert_eq!(parse_lyrics_offset_millis("later"), None);
    }
}

impl Drop for SelectedLyricsState {
    fn drop(&mut self) {
        if let Some(source) = self.timing_source.get_mut().take() {
            source.remove();
        }
        if let Some(dialog) = self.search_dialog.get_mut().take() {
            if let Some(source) = dialog.search_debounce_source.borrow_mut().take() {
                source.remove();
            }
            dialog.dialog.close();
        }
        for dialog in &self.settings_dialogs {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    }
}

impl SelectedLyricsState {
    pub(super) fn apply_projection(&self, projection: CurrentLyrics) -> bool {
        let document_changed = match (&*self.projection.borrow(), &projection) {
            (
                CurrentLyrics::Ready {
                    content:
                        Some(CurrentLyricsContent::Document {
                            document: previous, ..
                        }),
                    ..
                },
                CurrentLyrics::Ready {
                    content: Some(CurrentLyricsContent::Document { document: next, .. }),
                    ..
                },
            ) => !Arc::ptr_eq(previous, next),
            (
                _,
                CurrentLyrics::Ready {
                    content: Some(CurrentLyricsContent::Document { .. }),
                    ..
                },
            ) => true,
            _ => false,
        };
        let media_id = match &projection {
            CurrentLyrics::Ready { media_id, .. } | CurrentLyrics::Loading { media_id } => {
                Some(media_id)
            }
            CurrentLyrics::Cleared => None,
        };
        let media_changed = match &*self.projection.borrow() {
            CurrentLyrics::Loading { media_id: previous }
            | CurrentLyrics::Ready {
                media_id: previous, ..
            } => media_id.map(|media| &media.media_uri) != Some(&previous.media_uri),
            CurrentLyrics::Cleared => media_id.is_some(),
        };
        if document_changed || media_changed {
            self.right_pane.restart_follow_tracking();
            self.fullscreen_pane.restart_follow_tracking();
            self.offset_millis.set(0);
        }
        *self.projection.borrow_mut() = projection;
        document_changed || media_changed
    }
}
