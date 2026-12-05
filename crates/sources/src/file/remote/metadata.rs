use super::FileSource;
use crate::file::remote::input::{FileInput, FileInputServer};
use crate::{SourceError, SourceMetadataError, SourceResult};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

impl FileSource {
    /// The file's lyrics: a sidecar first, then the embedded text. `siblings` are the files a
    /// listing found in the file's directory; candidates there that it did not list are not
    /// read, and the others are read where it located them.
    pub(crate) async fn read_track_lyrics(
        &self,
        siblings: Option<&std::collections::BTreeMap<String, String>>,
        relative: &str,
        track: &mut crate::file::media::ScannedTrack,
    ) -> SourceResult<()> {
        let mut candidates = self.lyrics_candidates(
            relative,
            &track.track.metadata.title,
            track.track.cue_path.is_some(),
        );
        let input = self.input().await?;
        if let Some(siblings) = siblings.filter(|_| track.track.cue_path.is_none()) {
            let directory = relative.rsplit_once('/').map_or("", |(parent, _)| parent);
            candidates = candidates
                .iter()
                .filter_map(|candidate| {
                    let (parent, name) = candidate.rsplit_once('/').unwrap_or(("", candidate));
                    if parent != directory {
                        return Some(candidate.clone());
                    }
                    let native = siblings.get(name)?;
                    Some(if parent.is_empty() {
                        native.clone()
                    } else {
                        format!("{parent}/{native}")
                    })
                })
                .collect();
        }
        let sidecar = self.sidecar_lyrics(&input, &candidates).await?;
        let mut bundle = match sidecar {
            Some(text) => lyrics::lyrics_from_edited_text(&text),
            None if track.track.cue_path.is_none() => track
                .lyrics
                .take()
                .and_then(lyrics::lyrics_with_displayable_content),
            None => None,
        };
        if track.track.metadata.video && track.track.cue_path.is_none() {
            let subtitles = self.subtitles(&input, siblings, relative).await?;
            bundle = crate::file::lyrics::with_subtitles(bundle, subtitles);
        }
        crate::file::lyrics::set_lyrics(track, bundle);
        Ok(())
    }

    /// The subtitles beside a video: those `siblings` lists, or else the ones named as the
    /// video with no language.
    async fn subtitles(
        &self,
        input: &Arc<FileInputServer>,
        siblings: Option<&std::collections::BTreeMap<String, String>>,
        relative: &str,
    ) -> SourceResult<Vec<lyrics::LyricsDocument>> {
        let relative = crate::file::documents::relative_parts(relative).0;
        let (parent, name) = relative
            .rsplit_once('/')
            .map_or(("", relative), |(parent, name)| (parent, name));
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let names = match siblings {
            Some(siblings) => siblings
                .iter()
                .filter(|(name, _)| lyrics::subtitle_sidecar_language(stem, name).is_some())
                .map(|(name, native)| (name.clone(), native.clone()))
                .collect::<Vec<_>>(),
            None => lyrics::SUBTITLE_SIDECAR_EXTENSIONS
                .iter()
                .map(|extension| format!("{stem}.{extension}"))
                .map(|name| (name.clone(), name))
                .collect(),
        };
        let mut subtitles = Vec::new();
        for (name, native) in names {
            let path = if parent.is_empty() {
                native
            } else {
                format!("{parent}/{native}")
            };
            let bytes = match self
                .small_file(input, &path, crate::file::lyrics::SUBTITLE_MAX_BYTES)
                .await
            {
                Ok(bytes) => bytes,
                Err(SourceError::NotFound) => continue,
                Err(error) => return Err(error),
            };
            if let Some(document) = String::from_utf8(bytes)
                .ok()
                .and_then(|content| lyrics::subtitle_sidecar(stem, &name, &content))
            {
                subtitles.push(document);
            }
        }
        Ok(subtitles)
    }

    async fn sidecar_lyrics(
        &self,
        input: &Arc<FileInputServer>,
        candidates: &[String],
    ) -> SourceResult<Option<String>> {
        for path in candidates {
            match self.small_file(input, path, 2 * 1024 * 1024).await {
                Ok(bytes) => {
                    if let Ok(text) = String::from_utf8(bytes)
                        && !text.trim().is_empty()
                    {
                        return Ok(Some(text));
                    }
                }
                Err(SourceError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    pub(crate) fn lyrics_candidates(&self, relative: &str, title: &str, cue: bool) -> Vec<String> {
        let relative = crate::file::documents::relative_parts(relative).0;
        let (parent, name) = relative
            .rsplit_once('/')
            .map_or((String::new(), relative), |(parent, name)| {
                (format!("{parent}/"), name)
            });
        let stem = (!cue)
            .then(|| name.rsplit_once('.').map_or(name, |(stem, _)| stem))
            .filter(|stem| !stem.is_empty());
        lyrics::lyrics_sidecar_names(stem, title)
            .into_iter()
            .map(|name| format!("{parent}{name}"))
            .collect()
    }

    pub(crate) async fn commit_file(
        &self,
        relative: &str,
        file: &std::path::Path,
        revision: Option<&str>,
        existed: bool,
    ) -> Result<(), SourceMetadataError> {
        let input = self.input().await.map_err(metadata_error)?;
        self.check_file_revision(&input, relative, revision, existed)
            .await
            .map_err(metadata_error)?;
        let mut random = [0_u8; 24];
        getrandom::fill(&mut random).map_err(|e| SourceMetadataError::Write(e.to_string()))?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let parent = relative
            .rsplit_once('/')
            .map(|(parent, _)| format!("{parent}/"))
            .unwrap_or_default();
        let temporary = format!("{parent}.rufin-write-{token}.tmp");
        match input.input() {
            FileInput::Link { .. } => {
                return Err(SourceMetadataError::Write(
                    "Peer access provides audio bytes".into(),
                ));
            }
            FileInput::Documents(access) => {
                let access = Arc::clone(access);
                let relative = relative.to_owned();
                let file = file.to_path_buf();
                let revision = revision.map(str::to_owned);
                tokio::task::spawn_blocking(move || {
                    access.save(&relative, &file, revision.as_deref(), existed)
                })
                .await
                .map_err(|error| SourceMetadataError::Write(error.to_string()))?
                .map_err(metadata_error)
            }
            FileInput::Smb(client) => {
                let result: SourceResult<()> = async {
                    let destination = client.create(&temporary).await?;
                    let mut file = tokio::fs::File::open(&file)
                        .await
                        .map_err(|e| SourceError::Other(e.to_string()))?;
                    let mut bytes = vec![0; 65536];
                    let mut offset = 0;
                    loop {
                        let count = file
                            .read(&mut bytes)
                            .await
                            .map_err(|e| SourceError::Other(e.to_string()))?;
                        if count == 0 {
                            break;
                        }
                        let mut written = 0;
                        while written < count {
                            written += crate::file::remote::smb::SmbClient::write(
                                &destination,
                                offset + written as u64,
                                &bytes[written..count],
                            )
                            .await?;
                        }
                        offset += count as u64;
                    }
                    destination.flush().await?;
                    destination.close().await?;
                    self.check_file_revision(&input, relative, revision, existed)
                        .await?;
                    client.rename(&temporary, &relative, existed).await
                }
                .await;
                let cleanup = client.remove(&temporary).await;
                if let Err(error) = cleanup
                    && !matches!(error, SourceError::NotFound)
                {
                    tracing::warn!(%error, "could not remove an SMB write temporary file");
                }
                result.map_err(metadata_error)
            }
            FileInput::WebDav(client) => {
                let destination = url::Url::parse(
                    &self
                        .input_path(input.input(), &relative)
                        .map_err(metadata_error)?,
                )
                .map_err(|e| SourceMetadataError::Write(e.to_string()))?;
                let temporary = url::Url::parse(
                    &self
                        .input_path(input.input(), &temporary)
                        .map_err(metadata_error)?,
                )
                .map_err(|e| SourceMetadataError::Write(e.to_string()))?;
                let result: SourceResult<()> = async {
                    client.upload(&temporary, &file, true).await?;
                    let lock = if existed {
                        self.check_file_revision(&input, relative, revision, existed)
                            .await?;
                        client.lock(&destination, revision.as_deref()).await?
                    } else {
                        None
                    };
                    let replaced = async {
                        let mut conditions = Vec::new();
                        if let Some(lock) = &lock {
                            // Nextcloud changes the ETag on LOCK. The conditional
                            // lock acquired above now protects this replacement.
                            conditions.push(lock.clone());
                        } else {
                            self.check_file_revision(&input, relative, revision, existed)
                                .await?;
                            if let Some(etag) =
                                revision.as_deref().filter(|value| value.starts_with('"'))
                            {
                                conditions.push(format!("[{etag}]"));
                            }
                        }
                        let condition = (!conditions.is_empty())
                            .then(|| format!("<{}> ({})", destination, conditions.join(" ")));
                        client
                            .move_file(&temporary, &destination, existed, condition.as_deref())
                            .await
                    }
                    .await;
                    if let Some(lock) = lock
                        && let Err(error) = client.unlock(&destination, &lock).await
                    {
                        tracing::warn!(%error, "could not release the WebDAV file lock");
                    }
                    replaced
                }
                .await;
                let cleanup = client.remove(&temporary).await;
                if let Err(error) = cleanup
                    && !matches!(error, SourceError::NotFound)
                {
                    tracing::warn!(%error, "could not remove a WebDAV write temporary file");
                }
                result.map_err(metadata_error)
            }
        }
    }

    pub(crate) async fn check_file_revision(
        &self,
        input: &Arc<FileInputServer>,
        relative: &str,
        revision: Option<&str>,
        existed: bool,
    ) -> SourceResult<()> {
        let same = match self.stat(&input, &relative).await {
            Ok(file) => existed && file.revision.as_deref() == revision,
            Err(SourceError::NotFound) => !existed,
            Err(error) => return Err(error),
        };
        if same {
            Ok(())
        } else {
            Err(SourceError::Server {
                status: 412,
                message: "The file changed before replacement".into(),
            })
        }
    }

    pub(crate) async fn lyrics(
        &self,
        catalog: &library::Catalog,
        playable: &library::Playable,
    ) -> SourceResult<Option<String>> {
        let media_uri = playable.media_uri.as_str();
        if library::source_entity_parts(media_uri)
            .is_none_or(|(source, kind, _)| source != self.source_id || kind != "track")
        {
            return Err(SourceError::NotFound);
        }
        let file = playable.file.as_ref().ok_or(SourceError::NotFound)?;
        let track = catalog
            .track(media_uri, &library::ReadCancellation::new())
            .await?
            .ok_or(SourceError::NotFound)?;
        let relative = self.relative(&file.path)?;
        let input = self.input().await?;
        let cue = playable.cue_path.is_some();
        let candidates = self.lyrics_candidates(&relative, &track.metadata.title, cue);
        if let Some(text) = self.sidecar_lyrics(&input, &candidates).await? {
            return Ok(Some(text));
        }
        if cue {
            return Ok(None);
        }
        let reader = crate::file::remote::reader::FileReader::open(
            &input,
            &self.input_path(input.input(), &relative)?,
            file.revision.as_deref().unwrap_or_default(),
            media_uri,
        )
        .await?;
        tokio::task::spawn_blocking(move || {
            crate::file::metadata::read_embedded_lyrics_input(reader)
        })
        .await
        .map_err(|e| SourceError::Other(e.to_string()))?
        .or_else(|error| {
            if matches!(error, SourceMetadataError::Unavailable) {
                Ok(None)
            } else {
                Err(error)
            }
        })
        .map_err(|e| SourceError::Other(e.to_string()))
    }
}

pub(crate) fn sidecar_path(audio: &str) -> String {
    let (parent, name) = audio
        .rsplit_once('/')
        .map_or((String::new(), audio), |(parent, name)| {
            (format!("{parent}/"), name)
        });
    let stem = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name, |(stem, _)| stem);
    format!("{parent}{stem}.lrc")
}

fn metadata_error(error: SourceError) -> SourceMetadataError {
    match error {
        SourceError::Server { status: 412, .. } => SourceMetadataError::Conflict,
        other => SourceMetadataError::Write(other.to_string()),
    }
}

pub(crate) fn is_write_temporary(relative: &str) -> bool {
    relative
        .rsplit('/')
        .next()
        .and_then(|name| name.strip_prefix(".rufin-write-"))
        .and_then(|name| name.strip_suffix(".tmp"))
        .is_some_and(|name| name.len() == 48 && name.bytes().all(|b| b.is_ascii_hexdigit()))
}
