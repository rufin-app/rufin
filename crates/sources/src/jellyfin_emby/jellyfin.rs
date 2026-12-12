use super::*;
use serde::Serialize;

impl JellyfinEmbySource {
    pub(crate) fn jellyfin_download(
        &self,
        track: &str,
        quality: crate::AudioQuality,
        channels: Option<u32>,
    ) -> SourceResult<crate::ResolvedDownload> {
        let original = || self.jellyfin_original(track, None);
        let Some(encoding) = quality.encoding() else {
            return Ok(crate::ResolvedDownload::ready(original()?, None));
        };
        let channels = if encoding.stereo() {
            2
        } else {
            channels.unwrap_or(2)
        };
        let limit = if channels >= 6 { 640 } else { channels * 128 };
        if encoding.codec != library::AudioCodec::Flac
            && encoding.bitrate_kbps.is_some_and(|rate| rate > limit)
        {
            return Ok(crate::ResolvedDownload::encode(original()?, quality));
        }
        Ok(crate::ResolvedDownload::ready(
            self.jellyfin_transcode(track, encoding, None)?,
            Some(encoding.codec),
        ))
    }

    /// The track's own file.
    pub(super) fn jellyfin_original(
        &self,
        track: &str,
        session: Option<&str>,
    ) -> SourceResult<ResolvedStream> {
        let mut url = endpoint(
            &self.base_url(),
            &format!("Audio/{}/stream", raw_item_id(track)),
        )?;
        url.query_pairs_mut()
            .append_pair("UserId", &self.user_id)
            .append_pair("DeviceId", &self.device_id)
            .append_pair("Static", "true")
            .append_pair("ApiKey", &self.access_token);
        if let Some(session) = session {
            url.query_pairs_mut().append_pair("PlaySessionId", session);
        }
        Ok(ResolvedStream::new(url.to_string())
            .with_trust_invalid_certificate(self.trust_invalid_cert))
    }

    /// The server's encoding of the track. It has no length to seek in, so it starts again
    /// at a source time.
    pub(super) fn jellyfin_transcode(
        &self,
        track: &str,
        encoding: library::AudioEncoding,
        session: Option<&str>,
    ) -> SourceResult<ResolvedStream> {
        let mut url = endpoint(
            &self.base_url(),
            &format!("Audio/{}/Universal", raw_item_id(track)),
        )?;
        let container = match encoding.codec {
            library::AudioCodec::Opus | library::AudioCodec::Vorbis => "ogg",
            _ => encoding.codec.name(),
        };
        url.query_pairs_mut()
            .append_pair("UserId", &self.user_id)
            .append_pair("DeviceId", &self.device_id)
            .append_pair("ApiKey", &self.access_token)
            .append_pair("transcodingContainer", container)
            .append_pair("transcodingProtocol", "http")
            .append_pair("audioCodec", encoding.codec.name());
        if encoding.codec != library::AudioCodec::Flac
            && let Some(rate) = encoding.bitrate_kbps
        {
            url.query_pairs_mut()
                .append_pair("audioBitRate", &rate.saturating_mul(1000).to_string());
        }
        if encoding.stereo() {
            url.query_pairs_mut().append_pair("maxAudioChannels", "2");
        }
        if let Some(session) = session {
            url.query_pairs_mut().append_pair("PlaySessionId", session);
        }
        Ok(ResolvedStream::new(url.to_string())
            .with_trust_invalid_certificate(self.trust_invalid_cert)
            .with_content_type(Some(encoding.codec.content_type().into()))
            .with_transcoding(true)
            .with_time_seek(audio_processing::TimeSeek::Ticks("startTimeTicks")))
    }

    pub(crate) async fn jellyfin_create_playlist(
        &self,
        name: &str,
        track_ids: &[String],
        public: Option<bool>,
    ) -> SourceResult<PlaylistId> {
        let url = endpoint(&self.base_url(), "Playlists")?;
        let body = CreatePlaylistDto {
            name: name.to_string(),
            ids: raw_track_ids(track_ids),
            user_id: Some(self.user_id.clone()),
            media_type: Some("Audio".to_string()),
            is_public: public.unwrap_or(false),
        };
        let result = self
            .send_json::<PlaylistCreationResult>(self.client.post(url).json(&body))
            .await?;
        Ok(String::from(self.kind.object_id("playlist", &result.id)))
    }

    pub(crate) async fn jellyfin_update_playlist(
        &self,
        playlist_id: &str,
        name: Option<&str>,
        public: Option<bool>,
    ) -> SourceResult<()> {
        let url = endpoint(
            &self.base_url(),
            &format!("Playlists/{}", raw_item_id(playlist_id)),
        )?;
        let body = UpdatePlaylistDto {
            name: name.map(str::to_owned),
            is_public: public,
        };
        self.send_unit(self.client.post(url).json(&body)).await
    }

    pub(crate) async fn write_lyrics(&self, track_id: &str, lyrics: &str) -> SourceResult<()> {
        let raw_track_id = raw_item_id(track_id);
        let mut url = endpoint(&self.base_url(), &format!("Audio/{raw_track_id}/Lyrics"))?;
        url.query_pairs_mut().append_pair("fileName", "lyrics.lrc");
        self.send_unit(
            self.client
                .post(url)
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(lyrics.to_string()),
        )
        .await
    }

    /// Saves SubRip `subtitles` as a subtitle of video `video_id`, in place of its subtitle
    /// file `replaces` while it has it. The path of the file written, once the server lists
    /// it; none when it does not soon.
    pub(crate) async fn write_subtitle(
        &self,
        video_id: &str,
        subtitles: &str,
        language: Option<&str>,
        replaces: Option<&str>,
    ) -> SourceResult<Option<String>> {
        let raw = raw_item_id(video_id);
        let mut before = self.external_subtitles(raw).await?;
        if let Some((path, index)) = replaces
            .and_then(|replaces| before.iter().find(|(path, _)| path == replaces))
            .cloned()
        {
            let url = endpoint(&self.base_url(), &format!("Videos/{raw}/Subtitles/{index}"))?;
            self.send_unit(self.client.delete(url)).await?;
            before.retain(|(listed, _)| *listed != path);
        }
        use base64::Engine as _;
        let body = UploadSubtitleDto {
            language: language.unwrap_or("und"),
            format: "srt",
            is_forced: false,
            is_hearing_impaired: false,
            data: base64::engine::general_purpose::STANDARD.encode(subtitles),
        };
        let url = endpoint(&self.base_url(), &format!("Videos/{raw}/Subtitles"))?;
        self.send_unit(self.client.post(url).json(&body)).await?;
        // The server lists the file once the refresh it queued for the video has run.
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let written = self
                .external_subtitles(raw)
                .await?
                .into_iter()
                .find(|(path, _)| !before.iter().any(|(listed, _)| listed == path));
            if let Some((path, _)) = written {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// The subtitle files beside video `raw` the server lists, each with its stream's index.
    async fn external_subtitles(&self, raw: &str) -> SourceResult<Vec<(String, u32)>> {
        let mut url = self.item_url(raw)?;
        url.query_pairs_mut().append_pair("Fields", "MediaSources");
        let item = self.get_json::<Value>(url).await?;
        Ok(items(&item["MediaSources"])
            .first()
            .map(|source| {
                items(&source["MediaStreams"])
                    .iter()
                    .filter(|stream| {
                        stream["Type"].as_str() == Some("Subtitle")
                            && stream["IsExternal"].as_bool() == Some(true)
                    })
                    .filter_map(|stream| Some((field(stream, "Path")?, field(stream, "Index")?)))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub(super) async fn jellyfin_lyrics(
        &self,
        track_id: &str,
    ) -> SourceResult<Option<LyricsBundle>> {
        let raw_track_id = raw_item_id(track_id);
        let local_url = endpoint(&self.base_url(), &format!("Audio/{raw_track_id}/Lyrics"))?;
        match self.send_json::<Value>(self.client.get(local_url)).await {
            Ok(item) => Ok(Some(lyrics_from_item(&item))),
            // Jellyfin keeps lyrics for audio alone; a video's are its subtitle streams.
            Err(SourceError::NotFound) => {
                let mut url = self.item_url(raw_track_id)?;
                url.query_pairs_mut().append_pair("Fields", "MediaSources");
                match self.get_json::<Value>(url).await {
                    Ok(item) if item["MediaType"].as_str() == Some("Video") => {
                        Ok(self.subtitle_lyrics(&item).await)
                    }
                    Ok(_) | Err(SourceError::NotFound) => Ok(None),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }
}

fn lyrics_from_item(item: &Value) -> LyricsBundle {
    LyricsBundle::from_documents(
        LyricsOrigin::Native,
        vec![LyricsDocument {
            role: LyricsRole::Original,
            language: None,
            offset_millis: 0,
            length_millis: None,
            label: None,
            subtitle_file: None,
            lines: items(&item["Lyrics"])
                .iter()
                .filter_map(|line| {
                    let text: String = field(line, "Text")?;
                    (!text.trim().is_empty()).then_some(LyricsLine {
                        text,
                        start_millis: ticks_to_millis(field(line, "Start")),
                        end_millis: None,
                        cue_lines: Vec::new(),
                    })
                })
                .collect(),
            agents: Vec::new(),
        }],
    )
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct CreatePlaylistDto {
    pub(super) name: String,
    pub(super) ids: Vec<String>,
    pub(super) user_id: Option<String>,
    pub(super) media_type: Option<String>,
    pub(super) is_public: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct UpdatePlaylistDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) is_public: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct UploadSubtitleDto<'a> {
    language: &'a str,
    format: &'a str,
    is_forced: bool,
    is_hearing_impaired: bool,
    data: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn jellyfin_lyrics_preserve_usable_lines_and_accept_successful_uploads() {
        let server = MockServer::start().await;
        let source = JellyfinEmbySource::open(
            JellyfinEmbySourceConfig {
                emby_connect: false,
                kind: ServerKind::Jellyfin,
                base_url: server.uri(),
                local_url: None,
                server_id: Some("server".into()),
                user_id: "listener".into(),
                username: "Listener".into(),
                trust_invalid_cert: false,
            },
            "token".into(),
            "device".into(),
        )
        .unwrap();
        Mock::given(method("GET"))
            .and(path("/Audio/track/Lyrics"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Lyrics":[
                {"Text":"First","Start":"10000"}, null, {"Text":{}},
                {"Text":"Second","Start":{}}, {"Text":"Third","Start":30000}
            ]})))
            .mount(&server)
            .await;
        let bundle = source
            .jellyfin_lyrics("jellyfin:track:track")
            .await
            .unwrap()
            .unwrap();
        let lines = &bundle.documents()[0].lines;
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second", "Third"]
        );
        assert_eq!(
            lines
                .iter()
                .map(|line| line.start_millis)
                .collect::<Vec<_>>(),
            [Some(1), None, Some(3)]
        );
        Mock::given(method("POST"))
            .and(path("/Audio/track/Lyrics"))
            .respond_with(ResponseTemplate::new(200).set_body_string("saved"))
            .mount(&server)
            .await;
        source
            .write_lyrics("jellyfin:track:track", "First")
            .await
            .unwrap();
    }
}
