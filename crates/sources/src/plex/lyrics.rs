use super::*;
use crate::remote_json::{field, items};
use ::lyrics::{LyricsBundle, LyricsDocument, LyricsLine, LyricsOrigin, LyricsRole};
use futures_util::StreamExt;

impl PlexSource {
    pub(crate) async fn lyrics(&self, object: &str) -> SourceResult<Option<LyricsBundle>> {
        let mut metadata = self.metadata(object).await?;
        if lyric_key(&metadata).is_none() {
            let response = self
                .get(
                    &format!("/library/metadata/{}", crate::policy::raw_item_id(object)),
                    &[("checkFiles", "1".into()), ("includeStreams", "1".into())],
                )
                .await?;
            if let Some(item) = items(&response["MediaContainer"]["Metadata"]).first() {
                metadata = item.clone();
            }
        }
        let lyrics = match lyric_key(&metadata) {
            Some(key) => match self
                .stream_file(
                    key,
                    &[("format", "xml".into())],
                    "application/xml",
                    RESPONSE,
                )
                .await
            {
                Ok(body) => parse(&body),
                Err(SourceError::NotFound) => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        let subtitles = self.subtitles(&metadata).await;
        if subtitles.is_empty() {
            return Ok(lyrics);
        }
        let mut documents = lyrics
            .map(|lyrics| lyrics.documents().to_vec())
            .unwrap_or_default();
        documents.extend(subtitles);
        Ok(Some(LyricsBundle::from_documents(
            LyricsOrigin::Native,
            documents,
        )))
    }

    /// A video's external text subtitle files as lyrics, each named by the server's title for
    /// it: the default one first, then the others in the server's order. Plex hands over a
    /// subtitle stream inside the video only through a transcode, so those are left out, as
    /// is a file that cannot be read.
    async fn subtitles(&self, item: &Value) -> Vec<LyricsDocument> {
        let streams = items(&item["Media"])
            .iter()
            .flat_map(|media| items(&media["Part"]))
            .flat_map(|part| items(&part["Stream"]))
            .collect::<Vec<_>>();
        if !streams
            .iter()
            .any(|stream| field::<u8>(stream, "streamType") == Some(1))
        {
            return Vec::new();
        }
        let mut subtitles = streams
            .into_iter()
            .filter(|stream| field::<u8>(stream, "streamType") == Some(3))
            .filter_map(|stream| {
                let format = match stream["codec"].as_str()?.to_ascii_lowercase().as_str() {
                    "srt" | "subrip" => ::lyrics::SubtitleFormat::Srt,
                    "vtt" | "webvtt" => ::lyrics::SubtitleFormat::WebVtt,
                    "ass" | "ssa" => ::lyrics::SubtitleFormat::Ass,
                    _ => return None,
                };
                Some((stream["key"].as_str()?, format, stream))
            })
            .collect::<Vec<_>>();
        subtitles.sort_by_key(|(_, _, stream)| stream["default"].as_bool() != Some(true));
        let fetches = subtitles
            .into_iter()
            .map(|(key, format, stream)| async move {
                let limit = BodyLimit {
                    max_bytes: crate::file::lyrics::SUBTITLE_MAX_BYTES,
                    context: "Plex subtitle stream",
                };
                let body = match self
                    .stream_file(key, &[("encoding", "utf-8".into())], "*/*", limit)
                    .await
                {
                    Ok(body) => body,
                    Err(error) => {
                        tracing::debug!(%error, key, "Plex subtitle stream fetch failed");
                        return None;
                    }
                };
                let ::lyrics::Subtitles::Text(mut document) =
                    ::lyrics::parse_subtitles(format, &String::from_utf8_lossy(&body))?
                else {
                    return None;
                };
                document.language = field::<String>(stream, "languageTag")
                    .as_deref()
                    .and_then(::lyrics::normalize_language_tag);
                document.label = field(stream, "displayTitle");
                Some(document)
            });
        futures_util::stream::iter(fetches.collect::<Vec<_>>())
            .buffered(4)
            .filter_map(std::future::ready)
            .collect()
            .await
    }

    /// The file behind a stream's key on the server, read up to `limit`. Plex answers a
    /// request that accepts JSON with its own reading of the file, so `accept` names the
    /// answer wanted.
    async fn stream_file(
        &self,
        key: &str,
        params: &[(&str, String)],
        accept: &'static str,
        limit: BodyLimit,
    ) -> SourceResult<Vec<u8>> {
        let mut request = self
            .request(Method::GET, key, params)
            .await?
            .build()
            .map_err(|error| remote_http::map_reqwest_error(error, HTTP))?;
        request.headers_mut().insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static(accept),
        );
        let response = remote_http::media_response(
            RequestBuilder::from_parts(self.client(&self.connection().await).clone(), request),
            &self.media_client,
            Duration::from_secs(60),
            HTTP,
        )
        .await?;
        remote_http::bounded_response_body(response, HTTP, limit).await
    }
}
fn lyric_key(item: &Value) -> Option<&str> {
    let mut other = None;
    for media in items(&item["Media"]) {
        for part in items(&media["Part"]) {
            for stream in items(&part["Stream"]) {
                if field::<u8>(stream, "streamType") != Some(4) {
                    continue;
                }
                if let Some(key) = stream["key"].as_str() {
                    if stream["format"] == "lrc" || stream["codec"] == "lrc" {
                        return Some(key);
                    }
                    other.get_or_insert(key);
                }
            }
        }
    }
    other
}
fn parse(bytes: &[u8]) -> Option<LyricsBundle> {
    let mut lines = Vec::new();
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut current: Option<LyricsLine> = None;
    let mut timed = true;
    loop {
        use quick_xml::events::Event;
        match reader.read_event().ok()? {
            Event::Start(element) | Event::Empty(element) => {
                let attribute = |name: &str| {
                    element
                        .attributes()
                        .flatten()
                        .find(|attribute| attribute.key.as_ref() == name)
                        .and_then(|attribute| {
                            attribute
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .ok()
                                .map(|value| value.into_owned())
                        })
                };
                match element.name().as_ref() {
                    "Lyrics" => {
                        timed =
                            attribute("timed").is_none_or(|timed| timed != "0" && timed != "false")
                    }
                    "Line" => {
                        if let Some(line) = current.take().filter(|line| !line.text.is_empty()) {
                            lines.push(line);
                        }
                        current = Some(LyricsLine {
                            text: attribute("text").unwrap_or_default(),
                            start_millis: attribute("startOffset")
                                .and_then(|value| value.parse().ok())
                                .filter(|_| timed),
                            end_millis: None,
                            cue_lines: Vec::new(),
                        });
                    }
                    "Span" => {
                        if let Some(line) = &mut current {
                            line.text.push_str(&attribute("text").unwrap_or_default());
                            if timed && line.start_millis.is_none() {
                                line.start_millis =
                                    attribute("startOffset").and_then(|value| value.parse().ok());
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                if let Some(line) = &mut current {
                    line.text
                        .push_str(&text.xml_content(quick_xml::XmlVersion::Implicit1_0));
                }
            }
            Event::CData(text) => {
                if let Some(line) = &mut current {
                    line.text.push_str(&text);
                }
            }
            Event::GeneralRef(value) => {
                if let Some(line) = &mut current {
                    if let Some(character) = value.resolve_char_ref().ok()? {
                        line.text.push(character);
                    } else {
                        line.text.push_str(match &*value {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => return None,
                        });
                    }
                }
            }
            Event::End(element) if element.name().as_ref() == "Line" => {
                if let Some(line) = current.take().filter(|line| !line.text.is_empty()) {
                    lines.push(line);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if let Some(line) = current.filter(|line| !line.text.is_empty()) {
        lines.push(line);
    }
    (!lines.is_empty()).then(|| {
        LyricsBundle::from_documents(
            LyricsOrigin::Native,
            vec![LyricsDocument {
                role: LyricsRole::Original,
                language: None,
                offset_millis: 0,
                length_millis: None,
                label: None,
                subtitle_file: None,
                lines,
                agents: Vec::new(),
            }],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn missing_stream_details_are_reloaded_before_reading_server_lyrics() {
        use wiremock::matchers::{header, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let source = super::super::catalog::tests::source(&server);
        Mock::given(method("GET")).and(path("/library/metadata/track")).and(query_param("includeLyrics","1")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"MediaContainer":{"Metadata":[{"ratingKey":"track","Media":[{"Part":[{}]}]}]}}))).expect(1).mount(&server).await;
        Mock::given(method("GET")).and(path("/library/metadata/track")).and(query_param("checkFiles","1")).and(query_param("includeStreams","1")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"MediaContainer":{"Metadata":[{"ratingKey":"track","Media":[{"Part":[{"Stream":[{"streamType":4,"key":"/library/streams/7","format":"lrc"}]}]}]}]}}))).expect(1).mount(&server).await;
        Mock::given(method("GET")).and(path("/library/streams/7")).and(query_param("format","xml")).and(header("Accept","application/xml")).respond_with(ResponseTemplate::new(200).set_body_string("<MediaContainer><Lyrics timed=\"1\"><Line startOffset=\"1000\" text=\"Verse\"/></Lyrics></MediaContainer>")).expect(1).mount(&server).await;
        let bundle = source.lyrics("plex:track:track").await.unwrap().unwrap();
        assert_eq!(bundle.documents()[0].lines[0].text, "Verse");
        assert_eq!(bundle.documents()[0].lines[0].start_millis, Some(1000));
    }
    #[test]
    fn chooses_lrc_and_preserves_structured_line_timing() {
        let item = serde_json::json!({"Media":[{"Part":[{"Stream":[{"streamType":4,"key":"txt","format":"txt"},{"streamType":"4","key":"lrc","format":"lrc"}]}]}]});
        assert_eq!(lyric_key(&item), Some("lrc"));
        let lyrics = parse(br#"<MediaContainer><Lyrics timed="1"><Line><Span startOffset="250" text="Hello "/><Span text="world"/></Line><Line startOffset="700" text="Next"/></Lyrics></MediaContainer>"#).unwrap();
        assert_eq!(lyrics.documents()[0].lines[0].text, "Hello world");
        assert_eq!(lyrics.documents()[0].lines[0].start_millis, Some(250));
        assert_eq!(lyrics.documents()[0].lines[1].start_millis, Some(700));
    }
}
