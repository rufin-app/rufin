use super::review::LookupProgress;
use super::{EditSession, MetadataCandidate, MetadataEditor};
use audio_processing::{AudioFingerprint, FINGERPRINT_VERSION};
use library::ReadCancellation;
use sources::SourceMetadataError as Error;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct ScanCancellation(Arc<AtomicBool>);
impl Drop for ScanCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl MetadataEditor {
    pub(super) fn lookup_cache(
        &self,
        mode: metadata_lookup::CacheMode,
    ) -> Arc<metadata_lookup::LookupCache> {
        Arc::new(metadata_lookup::LookupCache::new(
            self.source.shared.catalog.as_ref().clone(),
            self.source.shared.runtime.clone(),
            mode,
        ))
    }

    pub(super) async fn scan(
        self: Arc<Self>,
        report: LookupProgress,
        cache: Arc<metadata_lookup::LookupCache>,
    ) -> Result<Option<Vec<MetadataCandidate>>, Error> {
        if !self
            .source
            .shared
            .settings
            .load()
            .ui
            .allows_external_metadata_lookup()
        {
            return Err(Error::Unavailable);
        }
        let cancel = ScanCancellation(Arc::new(AtomicBool::new(false)));
        let cancelled = cancel.0.clone();
        let runtime = self.source.shared.runtime.clone();
        runtime
            .spawn(async move {
                let fingerprint = self
                    .fingerprint_track(
                        self.session.clone().ok_or(Error::Unavailable)?,
                        cancelled,
                        &report,
                        cache.mode == metadata_lookup::CacheMode::Only,
                    )
                    .await?;
                let Some(fingerprint) = fingerprint else {
                    return Ok(None);
                };
                self.scan_matches(fingerprint, &report, cache)
                    .await
                    .map(|matches| matches.map(|matches| matches.candidates))
            })
            .await
            .map_err(scan_error)?
    }

    async fn fingerprint_track(
        &self,
        session: Arc<EditSession>,
        cancelled: Arc<AtomicBool>,
        report: &LookupProgress,
        cached_only: bool,
    ) -> Result<Option<AudioFingerprint>, Error> {
        let catalog = &self.source.shared.catalog;
        let uri = &session.media_uri;
        catalog
            .remember_media_uris(std::slice::from_ref(uri))
            .await
            .map_err(scan_error)?;
        let key = catalog
            .track_keys(std::slice::from_ref(uri), &ReadCancellation::new())
            .await
            .map_err(scan_error)?
            .pop()
            .ok_or(Error::Unavailable)?;
        let playable = crate::analysis::hashed_playable(catalog, key)
            .await
            .map_err(scan_error)?
            .ok_or(Error::Unavailable)?;
        let print = |row: Option<library::FingerprintRow>| {
            row.filter(|row| row.version == FINGERPRINT_VERSION)
                .map(|row| AudioFingerprint {
                    encoded: row.fingerprint,
                    duration_seconds: row.duration_seconds,
                })
        };
        let cached = match playable.audio_hash {
            Some(hash) => print(catalog.fingerprint(hash).await.map_err(scan_error)?),
            None => None,
        };
        if cached.is_some() || cached_only {
            return Ok(cached);
        }
        report(&localization::tr("Calculating fingerprint..."));
        // The decode that finds the fingerprint measures the rest of the track with it.
        let analysed = self
            .source
            .analyze(key, crate::analysis::Ask::Fingerprint, cancelled)
            .await
            .map_err(scan_error)?;
        print(analysed.and_then(|stored| stored.fingerprint))
            .map(Some)
            .ok_or_else(|| scan_error("audio is too short to fingerprint"))
    }

    async fn scan_matches(
        &self,
        fingerprint: AudioFingerprint,
        report: &LookupProgress,
        cache: Arc<metadata_lookup::LookupCache>,
    ) -> Result<Option<metadata_lookup::FingerprintMatches>, Error> {
        let AudioFingerprint {
            encoded: fingerprint,
            duration_seconds: duration,
        } = fingerprint;
        report(&localization::tr("Searching AcoustID..."));
        let uri = self
            .session
            .as_ref()
            .ok_or(Error::Unavailable)?
            .media_uri
            .clone();
        let matches = self
            .source
            .shared
            .runtime
            .spawn_blocking(move || {
                metadata_lookup::lookup_fingerprint(&cache, &uri, &fingerprint, duration)
            })
            .await
            .map_err(scan_error)?
            .map_err(scan_error)?;
        if let Some(matches) = &matches {
            self.state().recordings = matches.recordings.clone();
        }
        Ok(matches)
    }
}

fn scan_error(error: impl std::fmt::Display) -> Error {
    Error::Write(error.to_string())
}
