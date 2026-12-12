//! Radio and Auto DJ picks: the server's own for the share the user gives it, Rufin's for the
//! rest.

use std::sync::Arc;

use library::{Catalog, RadioSeed, ReadCancellation, SourceKey, TrackKey};
use sources::{Source, SourceRadioSeed};

use crate::playback::random_u64;
use crate::runtime::SelectedLibrary;
use crate::source::SourceOwner;

pub(crate) async fn radio_candidates(
    catalog: &Catalog,
    source_owner: Arc<SourceOwner>,
    selected: Option<SelectedLibrary>,
    seed: RadioSeed,
    steady_tempo: library::SteadyTempo,
    requested: usize,
    cancellation: &ReadCancellation,
) -> Result<Vec<TrackKey>, String> {
    let requested = requested.min(library::QUEUE_CONTEXT_LIMIT);
    let settings = source_owner.shared.settings.committed();
    let share = usize::from(settings.server_recommendation_share());
    let taste = library::RadioTaste {
        same_artist: settings.application.auto_dj_same_artist,
        skip_low_rated: settings.application.auto_dj_skip_low_rated,
        steady_tempo: (settings.application.auto_dj_steady_tempo).then_some(steady_tempo),
    };
    let seed_source = catalog
        .radio_source(&seed, cancellation)
        .await
        .map_err(|error| error.to_string())?;
    let seed_source_key = seed_source.as_ref().map(|(key, _, _)| *key);
    let mut server = Vec::new();
    let mut fallback_sources = Vec::new();
    if let Some((source_key, source_id, object_id)) = seed_source {
        if share > 0 {
            let seed_owner = Arc::clone(&source_owner);
            let source = tokio::task::spawn_blocking(move || seed_owner.client(&source_id).ok())
                .await
                .map_err(|error| error.to_string())?;
            let native_seed = source_seed(source.as_deref(), &seed, object_id);
            if let (Some(source), Some(native_seed)) = (source.as_deref(), native_seed)
                && let Ok(ids) = source
                    .generated_track_object_ids(&native_seed, requested.min(256))
                    .await
            {
                server = catalog
                    .recommended_track_keys(
                        source_key,
                        &seed,
                        &ids,
                        taste.skip_low_rated,
                        cancellation,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                server.truncate(requested);
            }
        }
        fallback_sources.push(source_key);
    }
    if let Some(selected) = selected
        && Some(selected.source_key) != seed_source_key
    {
        fallback_sources.push(selected.source_key);
    }
    // The server's share, its fraction kept by chance so that short refills keep the ratio.
    let exact = requested * share;
    let server_wanted =
        (exact / 100 + usize::from(random_u64() % 100 < (exact % 100) as u64)).min(server.len());
    // All of them stays the server's even when it answers short; Rufin picks only where it
    // answers nothing.
    let own_wanted = if share == 100 && !server.is_empty() {
        0
    } else {
        requested - server_wanted
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    let mut own = Vec::new();
    let mut similar = None;
    for source_key in fallback_sources {
        if own.len() == own_wanted {
            break;
        }
        // The seed's similar artists are looked up once, when Rufin first picks.
        let similar = match &similar {
            Some(similar) => similar,
            None => similar.insert(
                similar_artists(catalog, &source_owner, seed_source_key, &seed, cancellation).await,
            ),
        };
        let excluded = server.iter().chain(&own).copied().collect::<Vec<_>>();
        let fallback = catalog
            .radio_candidates(
                source_key,
                seed.clone(),
                similar,
                taste,
                &excluded,
                own_wanted - own.len(),
                now,
                random_u64() as i64,
                cancellation,
            )
            .await
            .map_err(|error| error.to_string())?;
        own.extend(fallback);
    }
    // What Rufin leaves short, the server's further picks fill.
    server.truncate(requested - own.len());
    Ok(spread(server, own))
}

/// The server's picks in their order, spread evenly among Rufin's.
fn spread(server: Vec<TrackKey>, own: Vec<TrackKey>) -> Vec<TrackKey> {
    let (count, total) = (server.len(), server.len() + own.len());
    let mut server = server.into_iter();
    let mut own = own.into_iter();
    (0..total)
        .filter_map(|place| {
            let server_turn = (place + 1) * count / total > place * count / total;
            if server_turn {
                server.next()
            } else {
                own.next()
            }
        })
        .collect()
}

/// The artists ListenBrainz's listeners play alongside the seed's first two artists, closest
/// first. An artist whose tags carry no MusicBrainz id is found there by its name. None where
/// external lookups or this one are off, the seed names no artist, or the lookups fail: the
/// library's own relations then pick alone.
async fn similar_artists(
    catalog: &Catalog,
    source_owner: &SourceOwner,
    seed_source: Option<SourceKey>,
    seed: &RadioSeed,
    cancellation: &ReadCancellation,
) -> Vec<library::SimilarArtist> {
    let Some(seed_source) = seed_source else {
        return Vec::new();
    };
    let settings = source_owner.shared.settings.committed();
    if !settings.allows_external_metadata_lookup() || !settings.application.auto_dj_similar_artists
    {
        return Vec::new();
    }
    let Ok(mut artists) = catalog
        .radio_seed_artists(seed_source, seed, cancellation)
        .await
    else {
        return Vec::new();
    };
    artists.truncate(2);
    if artists.is_empty() {
        return Vec::new();
    }
    let cache = metadata_lookup::LookupCache::new(
        catalog.clone(),
        tokio::runtime::Handle::current(),
        metadata_lookup::CacheMode::Use,
    );
    tokio::task::spawn_blocking(move || {
        let named = |name: &str| {
            metadata_lookup::artist_id_by_name(&cache, name)
                .ok()
                .flatten()
        };
        let seeds = artists
            .into_iter()
            .filter_map(|(name, mbid)| {
                // A credit of several artists goes by the first of them MusicBrainz knows.
                mbid.or_else(|| named(&name)).or_else(|| {
                    let credited = names::credit_artists(&name);
                    (credited.len() > 1)
                        .then(|| credited.iter().take(2).find_map(|artist| named(artist)))
                        .flatten()
                })
            })
            .collect::<Vec<_>>();
        let mut similar = Vec::<library::SimilarArtist>::new();
        for artist in seeds
            .iter()
            .filter_map(|seed| metadata_lookup::similar_artists(&cache, seed).ok())
            .flatten()
        {
            if seeds.contains(&artist.mbid) {
                continue;
            }
            match similar.iter_mut().find(|known| known.mbid == artist.mbid) {
                Some(known) => known.closeness = known.closeness.max(artist.closeness),
                None => similar.push(artist),
            }
        }
        similar.sort_by(|left, right| right.closeness.total_cmp(&left.closeness));
        similar
    })
    .await
    .unwrap_or_default()
}

fn source_seed(
    source: Option<&Source>,
    seed: &RadioSeed,
    object_id: Option<String>,
) -> Option<SourceRadioSeed> {
    match seed {
        RadioSeed::Track(media_uri) => {
            library::source_entity_parts(media_uri).and_then(|(source_id, kind, object_id)| {
                (kind == "track" && source.is_some_and(|source| source.source_id() == &source_id))
                    .then_some(SourceRadioSeed::Track(object_id))
            })
        }
        RadioSeed::Album(_) => object_id.map(SourceRadioSeed::Album),
        RadioSeed::Artist(_) | RadioSeed::AlbumArtist(_) => object_id.map(SourceRadioSeed::Artist),
        RadioSeed::Genre(_) => object_id.map(SourceRadioSeed::Genre),
        RadioSeed::Playlist(_) => object_id.map(SourceRadioSeed::Playlist),
    }
}
