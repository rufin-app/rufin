//! A video's subtitles as lyrics: SubRip, WebVTT and ASS files read into timed lines, so they
//! show on the picture and in the lyrics pane as a track's lyrics do. An ASS track inside a
//! video that places or draws its text is left to the player, which draws it as it is typeset;
//! the player cannot draw an ASS file beside a video, so its lines show as plain lines.

use crate::{LyricsCue, LyricsCueLine, LyricsDocument, LyricsLine, LyricsRole};

/// The longest a line without an end shows when it is the last one.
const LAST_LINE_MILLIS: u64 = 5_000;

/// `document` as a SubRip file: each timed line with words shows until the next timed line
/// starts, or its own end; none when no line is timed.
pub fn subtitles_srt_text(document: &LyricsDocument) -> Option<String> {
    let timed = document
        .lines
        .iter()
        .filter_map(|line| Some((line.start_millis?, line)))
        .collect::<Vec<_>>();
    let cues = timed
        .iter()
        .enumerate()
        .filter(|(_, (_, line))| crate::lyric_line_has_text(line))
        .map(|(index, (start, line))| {
            let next = timed.get(index + 1).map(|(start, _)| *start);
            let end = line
                .end_millis
                .filter(|end| end > start)
                .or(next.filter(|next| next > start))
                .unwrap_or(start + LAST_LINE_MILLIS);
            (*start, end, line.text.trim())
        })
        .collect::<Vec<_>>();
    (!cues.is_empty()).then(|| {
        cues.iter()
            .enumerate()
            .map(|(index, (start, end, text))| {
                format!(
                    "{}\n{} --> {}\n{text}\n",
                    index + 1,
                    srt_clock(*start),
                    srt_clock(*end)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn srt_clock(millis: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        millis / 3_600_000,
        millis % 3_600_000 / 60_000,
        millis % 60_000 / 1_000,
        millis % 1_000
    )
}

/// The kinds of subtitle file a video's own subtitles may be saved as beside it.
pub const SUBTITLE_SIDECAR_EXTENSIONS: [&str; 4] = ["srt", "vtt", "ass", "ssa"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubtitleFormat {
    Srt,
    WebVtt,
    /// ASS, and SSA before it.
    Ass,
}

impl SubtitleFormat {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "srt" => Some(Self::Srt),
            "vtt" => Some(Self::WebVtt),
            "ass" | "ssa" => Some(Self::Ass),
            _ => None,
        }
    }
}

/// What a subtitle file holds.
#[derive(Debug)]
pub enum Subtitles {
    /// Lines that show at the foot of the picture, read as lyrics.
    Text(LyricsDocument),
    /// An ASS file that places, turns or draws its text: the player draws it as typeset.
    Typeset,
}

/// The subtitles of a track in `format`; none for one without a timed line.
pub fn parse_subtitles(format: SubtitleFormat, content: &str) -> Option<Subtitles> {
    parse(format, content, false)
}

/// The subtitles of a file in `format`: with `lines_only`, an ASS file's typeset lines are
/// lines like any other, and only its drawings are left out.
fn parse(format: SubtitleFormat, content: &str, lines_only: bool) -> Option<Subtitles> {
    let content = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines = match format {
        SubtitleFormat::Srt | SubtitleFormat::WebVtt => cues(&content, format)?,
        SubtitleFormat::Ass => match ass(&content, lines_only)? {
            Subtitles::Text(document) => document.lines,
            typeset => return Some(typeset),
        },
    };
    lines.retain(|line| !line.text.trim().is_empty());
    lines.sort_by_key(|line| line.start_millis);
    (!lines.is_empty()).then(|| {
        Subtitles::Text(LyricsDocument {
            role: LyricsRole::Original,
            language: None,
            offset_millis: 0,
            length_millis: None,
            label: None,
            subtitle_file: None,
            lines,
            agents: Vec::new(),
        })
    })
}

/// Whether `file_name` is a subtitle file of the video named `video_stem`, and the language
/// its name gives: `clip.srt` has none, `clip.ja.srt` and `clip.en.forced.srt` have one.
pub fn subtitle_sidecar_language(video_stem: &str, file_name: &str) -> Option<Option<String>> {
    let (name, extension) = file_name.rsplit_once('.')?;
    SubtitleFormat::from_extension(extension)?;
    let rest = name.strip_prefix(video_stem)?;
    if rest.is_empty() {
        return Some(None);
    }
    let first = rest
        .strip_prefix('.')?
        .split('.')
        .next()
        .unwrap_or_default();
    // A name part is a language where it is a language code, and else a note, as "forced".
    let primary = first.split(['-', '_']).next().unwrap_or_default();
    let code = (2..=3).contains(&primary.len()) && primary.chars().all(|c| c.is_ascii_alphabetic());
    Some(code.then(|| crate::normalize_language_tag(first)).flatten())
}

/// Whether a file named `name` is a subtitle file, of whatever video.
pub fn is_subtitle_sidecar(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| SubtitleFormat::from_extension(extension).is_some())
}

/// The subtitles `content` of the file `file_name` beside the video named `video_stem`, as
/// lyrics in the language its name gives; none for a file of another video or one without
/// lines. The player draws typeset ASS only from inside a video, so a typeset file beside one
/// shows as plain lines.
pub fn subtitle_sidecar(
    video_stem: &str,
    file_name: &str,
    content: &str,
) -> Option<LyricsDocument> {
    let language = subtitle_sidecar_language(video_stem, file_name)?;
    let format = SubtitleFormat::from_extension(file_name.rsplit_once('.')?.1)?;
    let Subtitles::Text(mut document) = parse(format, content, true)? else {
        return None;
    };
    document.language = language;
    document.label = Some(file_name.to_string());
    Some(document)
}

/// The cues of a SubRip or WebVTT file.
fn cues(content: &str, format: SubtitleFormat) -> Option<Vec<LyricsLine>> {
    let mut lines = Vec::new();
    for block in content.split("\n\n") {
        let mut rows = block.lines().skip_while(|row| row.trim().is_empty());
        let Some(mut row) = rows.next() else {
            continue;
        };
        if !row.contains("-->") {
            // A cue's number or name, or a WebVTT header, note or style block.
            match rows.next() {
                Some(next) if next.contains("-->") => row = next,
                _ => continue,
            }
        }
        let (start, end) = row.split_once("-->")?;
        let Some(start_millis) = clock(start) else {
            continue;
        };
        let end_millis = end.split_whitespace().next().and_then(clock);
        let text = rows
            .map(str::trim)
            .filter(|row| !row.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        lines.push(match format {
            SubtitleFormat::WebVtt => vtt_line(&text, start_millis, end_millis),
            _ => LyricsLine {
                text: plain(&text),
                start_millis: Some(start_millis),
                end_millis,
                cue_lines: Vec::new(),
            },
        });
    }
    Some(lines)
}

/// A WebVTT cue: its words timed where it times them, as karaoke does (`<00:01.500>word`).
fn vtt_line(text: &str, start_millis: u64, end_millis: Option<u64>) -> LyricsLine {
    let mut words = String::new();
    let mut cues = Vec::new();
    let mut cue_start = Some(start_millis);
    let mut rest = text;
    while !rest.is_empty() {
        let (before, tag, after) = match rest.find('<') {
            Some(open) => {
                let close = (rest.get(open..).unwrap_or_default().find('>'))
                    .map_or(rest.len(), |close| open + close);
                (
                    rest.get(..open).unwrap_or_default(),
                    rest.get(open + 1..close).unwrap_or_default(),
                    rest.get(close + 1..).unwrap_or_default(),
                )
            }
            None => (rest, "", ""),
        };
        let byte_start = words.len();
        words.push_str(&decode(before));
        if let Some(start) = cue_start.filter(|_| words.len() > byte_start) {
            cues.push((start, byte_start, words.len()));
        }
        // A timestamp tag starts the words after it; other tags (voices, classes) say nothing
        // of the words themselves.
        if let Some(time) = clock(tag) {
            cue_start = Some(time);
        }
        rest = after;
    }
    let timed = cues.len() > 1;
    let cue_lines = if timed {
        vec![LyricsCueLine {
            text: words.clone(),
            start_millis: Some(start_millis),
            end_millis,
            agent_id: None,
            cues: cues
                .iter()
                .enumerate()
                .filter_map(|(index, &(start, byte_start, byte_end))| {
                    let text = words.get(byte_start..byte_end)?;
                    let trimmed = text.trim();
                    (!trimmed.is_empty()).then(|| {
                        let offset = text.len() - text.trim_start().len();
                        LyricsCue {
                            text: trimmed.to_string(),
                            start_millis: start,
                            end_millis: cues.get(index + 1).map(|next| next.0).or(end_millis),
                            byte_start: byte_start + offset,
                            byte_end_exclusive: byte_start + offset + trimmed.len(),
                        }
                    })
                })
                .collect(),
        }]
    } else {
        Vec::new()
    };
    LyricsLine {
        text: words,
        start_millis: Some(start_millis),
        end_millis,
        cue_lines,
    }
}

/// A cue's text without its markup: `<i>`, `<font …>` and the `{\an8}` some SubRip files carry.
fn plain(text: &str) -> String {
    let mut output = String::new();
    let mut depth = None;
    for character in text.chars() {
        match (depth, character) {
            (None, '<') => depth = Some('>'),
            (None, '{') => depth = Some('}'),
            (Some(close), character) if character == close => depth = None,
            (Some(_), _) => {}
            (None, character) => output.push(character),
        }
    }
    decode(&output)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// A subtitle time: `01:02:03,456`, `01:02:03.456` or `02:03.456`.
fn clock(value: &str) -> Option<u64> {
    let value = value.trim().replace(',', ".");
    let mut parts = value.split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let seconds = parts.pop()?;
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let mut millis = whole.parse::<u64>().ok()? * 1_000;
    for (index, digit) in fraction.chars().take(3).enumerate() {
        millis += u64::from(digit.to_digit(10)?) * [100, 10, 1].get(index).copied()?;
    }
    let mut minutes = 0;
    for part in parts {
        minutes = minutes * 60 + part.parse::<u64>().ok()?;
    }
    Some(minutes * 60_000 + millis)
}

/// An ASS or SSA script's dialogue, or `Typeset` where it places, turns or draws its text;
/// with `lines_only` its placed lines are plain lines, and its drawings are left out.
fn ass(content: &str, lines_only: bool) -> Option<Subtitles> {
    let mut section = "";
    let mut style_format = Vec::new();
    let mut event_format = Vec::new();
    // The styles that sit anywhere but the foot of the picture.
    let mut raised_styles = Vec::new();
    let mut lines = Vec::new();
    for row in content.lines() {
        let row = row.trim();
        if row.starts_with('[') {
            section = row;
            continue;
        }
        let Some((key, value)) = row.split_once(':') else {
            continue;
        };
        let value = value.trim_start();
        match (section.to_ascii_lowercase().as_str(), key) {
            ("[v4+ styles]" | "[v4 styles]", "Format") => {
                style_format = value
                    .split(',')
                    .map(|field| field.trim().to_ascii_lowercase())
                    .collect();
            }
            ("[v4+ styles]" | "[v4 styles]", "Style") => {
                let fields = value
                    .splitn(style_format.len().max(1), ',')
                    .collect::<Vec<_>>();
                let field = |name: &str| {
                    let index = style_format.iter().position(|field| field == name)?;
                    fields.get(index).map(|value| value.trim())
                };
                let alignment = field("alignment").and_then(|value| value.parse::<u8>().ok());
                // ASS numbers alignment as a keypad (1–3 at the foot); SSA adds 4 and 8 for
                // the middle and the top.
                let bottom = match (section.eq_ignore_ascii_case("[v4 styles]"), alignment) {
                    (_, None) => true,
                    (false, Some(alignment)) => (1..=3).contains(&alignment),
                    (true, Some(alignment)) => alignment < 4,
                };
                if !bottom && let Some(name) = field("name") {
                    raised_styles.push(name.to_string());
                }
            }
            ("[events]", "Format") => {
                event_format = value
                    .split(',')
                    .map(|field| field.trim().to_ascii_lowercase())
                    .collect();
            }
            ("[events]", "Dialogue") => {
                if event_format.is_empty() {
                    event_format = [
                        "layer", "start", "end", "style", "name", "marginl", "marginr", "marginv",
                        "effect", "text",
                    ]
                    .map(str::to_string)
                    .to_vec();
                }
                let fields = value.splitn(event_format.len(), ',').collect::<Vec<_>>();
                let field = |name: &str| {
                    let index = event_format.iter().position(|field| field == name)?;
                    fields.get(index).copied()
                };
                let (Some(start), Some(text)) = (field("start").and_then(clock), field("text"))
                else {
                    continue;
                };
                let raised = field("style")
                    .is_some_and(|style| raised_styles.iter().any(|raised| raised == style.trim()));
                match (typesetting(text), lines_only) {
                    (Some(Typesetting::Drawn), true) => continue,
                    (Some(_), false) => return Some(Subtitles::Typeset),
                    (None, false) if raised => return Some(Subtitles::Typeset),
                    _ => {}
                }
                lines.push(ass_line(text, start, field("end").and_then(clock)));
            }
            _ => {}
        }
    }
    Some(Subtitles::Text(LyricsDocument {
        role: LyricsRole::Original,
        language: None,
        offset_millis: 0,
        length_millis: None,
        label: None,
        subtitle_file: None,
        lines,
        agents: Vec::new(),
    }))
}

/// How a dialogue line's override tags typeset it.
#[derive(PartialEq)]
enum Typesetting {
    /// Placed, turned or clipped on the picture.
    Placed,
    /// A drawing rather than words.
    Drawn,
}

/// How a dialogue line's override tags typeset it, if they do: a drawing over any placing.
fn typesetting(text: &str) -> Option<Typesetting> {
    let mut placed = false;
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let block = rest.get(open + 1..).unwrap_or_default();
        let close = block.find('}').unwrap_or(block.len());
        let tags = block.get(..close).unwrap_or_default();
        for tag in tags.split('\\').skip(1) {
            let tag = tag.trim();
            let positioned = [
                "pos(", "move(", "clip(", "iclip(", "org(", "frx", "fry", "frz", "fr", "fax", "fay",
            ]
            .iter()
            .any(|name| tag.starts_with(name));
            let drawing = tag
                .strip_prefix('p')
                .and_then(|scale| scale.parse::<u32>().ok())
                .is_some_and(|scale| scale > 0);
            let raised = tag
                .strip_prefix("an")
                .and_then(|alignment| alignment.parse::<u8>().ok())
                .is_some_and(|alignment| alignment > 3)
                || tag
                    .strip_prefix('a')
                    .and_then(|alignment| alignment.parse::<u8>().ok())
                    .is_some_and(|alignment| alignment >= 4);
            if drawing {
                return Some(Typesetting::Drawn);
            }
            placed |= positioned || raised;
        }
        rest = block.get(close..).unwrap_or_default();
    }
    placed.then_some(Typesetting::Placed)
}

/// A dialogue line: its text without tags, with each `\k` syllable timed.
fn ass_line(text: &str, start_millis: u64, end_millis: Option<u64>) -> LyricsLine {
    let mut words = String::new();
    // Each syllable: when it starts, its length, and where its text starts.
    let mut syllables = Vec::new();
    let mut cursor = start_millis;
    let mut rest = text;
    loop {
        let (before, tags, after) = match rest.find('{') {
            Some(open) => {
                let block = rest.get(open + 1..).unwrap_or_default();
                let close = block.find('}').unwrap_or(block.len());
                (
                    rest.get(..open).unwrap_or_default(),
                    block.get(..close).unwrap_or_default(),
                    block.get(close + 1..).unwrap_or_default(),
                )
            }
            None => (rest, "", ""),
        };
        words.push_str(
            &before
                .replace("\\N", " ")
                .replace("\\n", " ")
                .replace("\\h", " "),
        );
        for tag in tags.split('\\').skip(1) {
            let length = ["kf", "ko", "K", "k"]
                .iter()
                .find_map(|name| tag.strip_prefix(name)?.trim().parse::<u64>().ok());
            if let Some(centiseconds) = length {
                syllables.push((cursor, centiseconds * 10, words.len()));
                cursor += centiseconds * 10;
            }
        }
        if after.is_empty() && tags.is_empty() {
            break;
        }
        rest = after;
    }
    let cues = syllables
        .iter()
        .enumerate()
        .filter_map(|(index, &(start, length, byte_start))| {
            let byte_end = syllables.get(index + 1).map_or(words.len(), |next| next.2);
            let text = words.get(byte_start..byte_end)?;
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| {
                let offset = text.len() - text.trim_start().len();
                LyricsCue {
                    text: trimmed.to_string(),
                    start_millis: start,
                    end_millis: Some(start + length),
                    byte_start: byte_start + offset,
                    byte_end_exclusive: byte_start + offset + trimmed.len(),
                }
            })
        })
        .collect::<Vec<_>>();
    // The text keeps its syllables' places: only its ends are trimmed, from the cues as well.
    let leading = words.len() - words.trim_start().len();
    let text = words.trim().to_string();
    let cues = cues
        .into_iter()
        .map(|cue| LyricsCue {
            byte_start: cue.byte_start - leading,
            byte_end_exclusive: cue.byte_end_exclusive - leading,
            ..cue
        })
        .collect::<Vec<_>>();
    LyricsLine {
        cue_lines: if cues.len() > 1 {
            vec![LyricsCueLine {
                text: text.clone(),
                start_millis: Some(start_millis),
                end_millis,
                agent_id: None,
                cues,
            }]
        } else {
            Vec::new()
        },
        text,
        start_millis: Some(start_millis),
        end_millis,
    }
}

#[cfg(test)]
mod tests {
    use super::{SubtitleFormat, Subtitles, parse_subtitles, subtitles_srt_text};

    #[test]
    fn written_subrip_reads_back_as_the_same_timed_lines() {
        let bundle = crate::lyrics_from_edited_text("[00:01.00]One\n[00:04.50]\n[00:05.25]Two")
            .expect("timed lyrics");
        let document = &bundle.documents()[0];
        let text = subtitles_srt_text(document).expect("timed lines");
        let Some(Subtitles::Text(read)) = parse_subtitles(SubtitleFormat::Srt, &text) else {
            panic!("unreadable SubRip: {text}");
        };
        let lines = |lines: &[crate::LyricsLine]| {
            lines
                .iter()
                .filter(|line| crate::lyric_line_has_text(line))
                .map(|line| (line.start_millis, line.text.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(&read.lines), lines(&document.lines));
        assert_eq!(read.lines[0].end_millis, Some(4_500));
    }
}
