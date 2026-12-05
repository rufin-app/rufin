//! File lyrics use the same sidecar order and parsed bundles as playback. A video's subtitles
//! beside it are its lyrics too, one document for each file.

use std::path::{Path, PathBuf};

use lyrics::{LyricsBundle, LyricsDocument, LyricsOrigin};

use super::media::ScannedTrack;

/// The most a subtitle file beside a video is read up to.
pub(crate) const SUBTITLE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Whether a file holds lyrics or subtitles of a file beside it.
pub(crate) fn is_sidecar(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    lyrics::is_lyrics_sidecar(name) || lyrics::is_subtitle_sidecar(name)
}

/// The lyrics with a video's subtitles after their own documents.
pub(crate) fn with_subtitles(
    bundle: Option<LyricsBundle>,
    mut subtitles: Vec<LyricsDocument>,
) -> Option<LyricsBundle> {
    if subtitles.is_empty() {
        return bundle;
    }
    // The file named as the video comes first, then the others by name.
    subtitles
        .sort_by(|a, b| (a.language.is_some(), &a.label).cmp(&(b.language.is_some(), &b.label)));
    let mut documents = bundle
        .filter(|bundle| !bundle.is_instrumental())
        .map(|bundle| bundle.documents().to_vec())
        .unwrap_or_default();
    documents.extend(subtitles);
    Some(LyricsBundle::from_documents(
        LyricsOrigin::Native,
        documents,
    ))
}

/// The text subtitle tracks inside the Matroska video at `path` on this device, as lyrics
/// named by their tracks. A typeset ASS track stays with the player, which draws it.
fn embedded_subtitles(path: &Path) -> Vec<LyricsDocument> {
    super::matroska::text_subtitles(path)
        .into_iter()
        .filter_map(|track| {
            let format = match track.format {
                super::matroska::EmbeddedSubtitleFormat::Srt => lyrics::SubtitleFormat::Srt,
                super::matroska::EmbeddedSubtitleFormat::WebVtt => lyrics::SubtitleFormat::WebVtt,
                super::matroska::EmbeddedSubtitleFormat::Ass => lyrics::SubtitleFormat::Ass,
            };
            let lyrics::Subtitles::Text(mut document) =
                lyrics::parse_subtitles(format, &track.content)?
            else {
                return None;
            };
            document.language = track
                .language
                .as_deref()
                .and_then(lyrics::normalize_language_tag);
            document.label = Some(track.name.unwrap_or_default());
            Some(document)
        })
        .collect()
}

/// The subtitles beside the video at `path` on this device.
fn local_subtitles(path: &Path) -> Vec<LyricsDocument> {
    let (Some(parent), Some(stem)) = (
        path.parent(),
        path.file_stem().and_then(|stem| stem.to_str()),
    ) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            lyrics::subtitle_sidecar_language(stem, &name)?;
            let file = std::fs::File::open(entry.path()).ok()?;
            let mut content = String::new();
            std::io::Read::read_to_string(
                &mut std::io::Read::take(file, SUBTITLE_MAX_BYTES as u64),
                &mut content,
            )
            .ok()?;
            lyrics::subtitle_sidecar(stem, &name, &content)
        })
        .collect()
}

pub(crate) fn set_lyrics(track: &mut ScannedTrack, bundle: Option<LyricsBundle>) {
    let mut bundle =
        bundle.unwrap_or_else(|| LyricsBundle::from_documents(LyricsOrigin::Native, Vec::new()));
    bundle.origin = LyricsOrigin::Native;
    track.lyrics = Some(bundle);
}

pub(crate) fn read_local(track: &mut ScannedTrack) {
    let Some(path) = track.track.source_path.as_deref() else {
        return;
    };
    let input = lyrics::LocalLyricsInput {
        audio_path: PathBuf::from(path),
        title: track.track.metadata.title.clone(),
        cue_track: track.track.cue_path.is_some(),
    };
    let embedded = track
        .lyrics
        .take()
        .and_then(lyrics::lyrics_with_displayable_content);
    let mut bundle = lyrics::local_file_lyrics(&input, || embedded);
    if track.track.metadata.video && track.track.cue_path.is_none() {
        let mut subtitles = local_subtitles(&input.audio_path);
        subtitles.extend(embedded_subtitles(&input.audio_path));
        bundle = with_subtitles(bundle, subtitles);
    }
    set_lyrics(track, bundle);
}
