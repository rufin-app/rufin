//! TTML lyrics: lines timed word by word, each sung by one of the song's singers, with
//! background vocals beside the words, and the translations and romanizations the file
//! carries.

use std::collections::HashMap;

use roxmltree::Node;

use crate::{
    LyricsAgent, LyricsAgentRole, LyricsBundle, LyricsCue, LyricsCueLine, LyricsDocument,
    LyricsLine, LyricsOrigin, LyricsRole,
};

/// The id of the singer of background vocals, which TTML marks by role rather than by singer.
const BACKGROUND: &str = "background";

/// Whether `content` is a TTML document rather than LRC text.
pub(crate) fn is_ttml(content: &str) -> bool {
    let content = content.trim_start_matches('\u{feff}').trim_start();
    content.starts_with('<') && content.contains("<tt")
}

/// The lyrics of a TTML document, or none for one Rufin cannot read.
pub(crate) fn lyrics(origin: LyricsOrigin, content: &str) -> Option<LyricsBundle> {
    let document = roxmltree::Document::parse(content.trim_start_matches('\u{feff}')).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "tt" {
        return None;
    }
    let mut agents = Vec::new();
    for agent in root
        .descendants()
        .filter(|node| node.has_tag_name_local("agent"))
    {
        let Some(id) = attribute(agent, "id") else {
            continue;
        };
        // The first person to sing leads; the others join in.
        let led = agents
            .iter()
            .any(|agent: &LyricsAgent| agent.role == LyricsAgentRole::Main);
        let role = match attribute(agent, "type") {
            Some("group") => LyricsAgentRole::Group,
            Some("person") if !led => LyricsAgentRole::Main,
            _ => LyricsAgentRole::Voice,
        };
        let name = agent
            .children()
            .find(|node| node.has_tag_name_local("name"))
            .and_then(|name| name.text())
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        agents.push(LyricsAgent {
            id: id.to_string(),
            role,
            name,
        });
    }
    let body = root
        .children()
        .find(|node| node.has_tag_name_local("body"))?;
    let mut keys = Vec::new();
    let mut lines = Vec::new();
    for paragraph in body
        .descendants()
        .filter(|node| node.has_tag_name_local("p"))
    {
        let mut sung = Part::default();
        let mut background = Part::default();
        sung.collect(paragraph, &mut background);
        sung.finish();
        background.finish();
        if sung.text.is_empty() && background.text.is_empty() {
            continue;
        }
        let start_millis = attribute(paragraph, "begin")
            .and_then(time)
            .or_else(|| sung.start())
            .or_else(|| background.start());
        let end_millis = attribute(paragraph, "end").and_then(time);
        let text = if sung.text.is_empty() {
            background.text.clone()
        } else {
            sung.text.clone()
        };
        let mut cue_lines = Vec::new();
        if !sung.cues.is_empty() || !background.cues.is_empty() {
            let agent_id = attribute(paragraph, "agent").map(str::to_owned);
            cue_lines.push(sung.cue_line(agent_id, start_millis, end_millis));
            if !background.text.is_empty() {
                cue_lines.push(background.cue_line(Some(BACKGROUND.to_string()), None, None));
            }
        }
        keys.push(attribute(paragraph, "key").map(str::to_owned));
        lines.push(LyricsLine {
            text,
            start_millis,
            end_millis,
            cue_lines,
        });
    }
    if lines.is_empty() {
        return None;
    }
    let sings_background = lines.iter().any(|line| {
        line.cue_lines
            .iter()
            .any(|cue_line| cue_line.agent_id.as_deref() == Some(BACKGROUND))
    });
    if sings_background {
        agents.push(LyricsAgent {
            id: BACKGROUND.to_string(),
            role: LyricsAgentRole::Background,
            name: None,
        });
    }
    let mut documents = vec![LyricsDocument {
        role: LyricsRole::Original,
        language: attribute(root, "lang").map(str::to_owned),
        offset_millis: 0,
        length_millis: None,
        label: None,
        subtitle_file: None,
        lines: Vec::new(),
        agents,
    }];
    // The translations and romanizations the file carries, line by line by each line's key.
    for (group, role) in [
        ("translation", LyricsRole::Translation),
        ("transliteration", LyricsRole::Pronunciation),
    ] {
        for companion in root
            .descendants()
            .filter(|node| node.has_tag_name_local(group))
        {
            let texts = companion
                .children()
                .filter(|node| node.has_tag_name_local("text"))
                .filter_map(|text| {
                    let mut part = Part::default();
                    part.collect(text, &mut Part::default());
                    part.finish();
                    Some((attribute(text, "for")?.to_string(), part.text))
                })
                .collect::<HashMap<_, _>>();
            let companion_lines = keys
                .iter()
                .zip(&lines)
                .filter_map(|(key, line)| {
                    let text = texts.get(key.as_deref()?)?;
                    (!text.is_empty()).then(|| LyricsLine {
                        text: text.clone(),
                        start_millis: line.start_millis,
                        end_millis: line.end_millis,
                        cue_lines: Vec::new(),
                    })
                })
                .collect::<Vec<_>>();
            if companion_lines.is_empty() {
                continue;
            }
            documents.push(LyricsDocument {
                role,
                // A romanization reads the lyrics' own lines, whatever its tag says.
                language: (role == LyricsRole::Translation)
                    .then(|| attribute(companion, "lang").map(str::to_owned))
                    .flatten(),
                offset_millis: 0,
                length_millis: None,
                label: None,
                subtitle_file: None,
                lines: companion_lines,
                agents: Vec::new(),
            });
        }
    }
    documents[0].lines = lines;
    for document in &mut documents {
        document.normalize_timing_and_language();
    }
    Some(LyricsBundle::from_documents(origin, documents))
}

/// The words of a line, or of its background vocals, with when each is sung.
#[derive(Default)]
struct Part {
    text: String,
    cues: Vec<LyricsCue>,
}

impl Part {
    /// Reads the words under `node`; background vocals go to `background`.
    fn collect(&mut self, node: Node, background: &mut Part) {
        for child in node.children() {
            if child.is_text() {
                self.push(child.text().unwrap_or_default());
            } else if child.has_tag_name_local("br") {
                self.push(" ");
            } else if child.has_tag_name_local("span") {
                if attribute(child, "role") == Some("x-bg") {
                    background.collect(child, &mut Part::default());
                } else if child.children().any(|node| node.is_element()) {
                    self.collect(child, background);
                } else {
                    let before = self.text.len();
                    self.push(child.text().unwrap_or_default());
                    let Some(start_millis) = attribute(child, "begin").and_then(time) else {
                        continue;
                    };
                    let pushed = self.text.get(before..).unwrap_or_default();
                    let word = pushed.trim();
                    if word.is_empty() {
                        continue;
                    }
                    let byte_start = before + (pushed.len() - pushed.trim_start().len());
                    self.cues.push(LyricsCue {
                        text: word.to_string(),
                        start_millis,
                        end_millis: attribute(child, "end").and_then(time),
                        byte_start,
                        byte_end_exclusive: byte_start + word.len(),
                    });
                }
            } else if child.is_element() {
                self.collect(child, background);
            }
        }
    }

    /// Adds text with its runs of white space as one space, and none at the start.
    fn push(&mut self, text: &str) {
        for (index, piece) in text.split_whitespace().enumerate() {
            let spaced = index > 0 || text.starts_with(char::is_whitespace);
            if spaced && !self.text.is_empty() && !self.text.ends_with(' ') {
                self.text.push(' ');
            }
            self.text.push_str(piece);
        }
        if text.ends_with(char::is_whitespace) && !self.text.is_empty() && !self.text.ends_with(' ')
        {
            self.text.push(' ');
        }
    }

    fn finish(&mut self) {
        let length = self.text.trim_end().len();
        self.text.truncate(length);
    }

    fn start(&self) -> Option<u64> {
        self.cues.first().map(|cue| cue.start_millis)
    }

    fn cue_line(
        self,
        agent_id: Option<String>,
        start_millis: Option<u64>,
        end_millis: Option<u64>,
    ) -> LyricsCueLine {
        LyricsCueLine {
            start_millis: start_millis.or_else(|| self.start()),
            end_millis: end_millis.or_else(|| self.cues.last().and_then(|cue| cue.end_millis)),
            text: self.text,
            agent_id,
            cues: self.cues,
        }
    }
}

trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl LocalName for Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

/// An attribute by its name in whatever namespace: `ttm:agent`, `itunes:key`, `xml:lang`.
fn attribute<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == name)
        .map(|attribute| attribute.value())
}

/// A TTML time: `12.5s`, `250ms`, `1:02.5` or `0:01:02.5`.
fn time(value: &str) -> Option<u64> {
    let value = value.trim();
    let seconds = if let Some(millis) = value.strip_suffix("ms") {
        millis.parse::<f64>().ok()? / 1_000.0
    } else if let Some(seconds) = value.strip_suffix('s') {
        seconds.parse::<f64>().ok()?
    } else {
        let mut seconds = 0.0;
        for part in value.split(':') {
            seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
        }
        seconds
    };
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1_000.0).round() as u64)
}
