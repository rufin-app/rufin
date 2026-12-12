use library::{
    ListenDeliveryTarget, ListenWrite, QueueProvenance, QueueRepeatMode, ReadCancellation,
};

use super::support::{PlaybackLoudness, connection, fixture, persist_queue};

/// Observes one fixture track again with this album, audio revision and source gain.
async fn observe_track(
    catalog: &library::Catalog,
    index: i64,
    album: &str,
    revision: [u8; 32],
    gain: Option<f64>,
) {
    let mut observation = catalog.observe("source").await.unwrap();
    let batch = library::CatalogBatch {
        tracks: vec![library::TrackObservation {
            metadata: library::TrackMetadata {
                title: format!("Track {index}"),
                sort_text: format!("track {index}"),
                duration_millis: 180_000,
                disc_number: 1,
                track_number: index + 1,
                source_loudness: gain.map(|lufs| library::NativeGain {
                    integrated_lufs: Some(lufs),
                    ..Default::default()
                }),
                ..Default::default()
            },
            object_id: format!("track-{index}"),
            album_object_id: Some(album.into()),
            audio_revision: Some(revision),
            ..Default::default()
        }],
        ..Default::default()
    };
    observation.apply_catalog(&batch, true).await.unwrap();
}

#[tokio::test]
async fn analysis_is_keyed_by_audio_hash_and_source_facts_win() {
    let fixture = fixture().await;
    let catalog = &fixture.catalog;
    let source = fixture.source;
    let tracks = &fixture.tracks;
    let uris = &fixture.track_uris;
    let cancel = ReadCancellation::new();
    const PASS: u32 = 3;
    let measured = |hash: u8, lufs: Option<f64>, peak: f64| library::AnalysisCopy {
        hash: [hash; 32],
        loudness: Some(library::MeasuredLoudness {
            integrated_lufs: lufs,
            true_peak: Some(peak),
            range: lufs.map(|_| 6.5),
            blocks: Some(vec![1, hash]),
        }),
        waveform: Some(vec![0, 128, 255]),
        decoded: Some(library::Decoded {
            pass: PASS,
            outcome: library::DecodeOutcome::Complete,
            length_micros: Some(180_000_000),
            audible_micros: Some((20_000, 179_000_000)),
            bpm: None,
            cues: None,
        }),
        ..Default::default()
    };
    let lufs = async |uri: &str| {
        let (track, album) = catalog.playback_loudness(uri, &cancel).await.unwrap();
        (
            track.and_then(|value| value.integrated_lufs),
            album.and_then(|value| value.integrated_lufs),
        )
    };
    let work = async || catalog.analysis_work(source, PASS, None, 64).await.unwrap();

    // No hash is known yet, so every track is work.
    assert_eq!(work().await, *tracks);
    // A hash is recorded only against the revision that was hashed.
    assert!(
        !catalog
            .put_audio_hash(tracks[0], [9; 32], [50; 32])
            .await
            .unwrap()
    );
    assert!(
        catalog
            .put_audio_hash(tracks[0], [1; 32], [50; 32])
            .await
            .unwrap()
    );
    assert!(
        !catalog
            .put_audio_hash(tracks[0], [1; 32], [50; 32])
            .await
            .unwrap()
    );

    // A measurement below the gate is stored; it is no tag to write.
    let put = async |copy: library::AnalysisCopy| catalog.put_analysis_copies(&[copy]).await;
    // Audio decoded without its outline is still work.
    let mut bare = measured(50, None, 1.04);
    bare.waveform = None;
    assert!(put(bare).await.unwrap());
    assert_eq!(work().await, *tracks);
    assert!(put(measured(50, None, 1.04)).await.unwrap());
    let (track, _) = catalog.playback_loudness(&uris[0], &cancel).await.unwrap();
    assert_eq!(track.and_then(|value| value.true_peak), Some(1.04));
    assert_eq!(work().await, tracks[1..]);
    assert!(
        catalog
            .measured_tags_page(source, None, 64, &cancel)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(put(measured(50, Some(-14.0), 0.8)).await.unwrap());
    assert!(!put(measured(50, Some(-14.0), 0.8)).await.unwrap());
    let page = catalog
        .measured_tags_page(source, None, 64, &cancel)
        .await
        .unwrap();
    assert_eq!(
        page.iter()
            .map(|row| (row.track_key, row.track_lufs))
            .collect::<Vec<_>>(),
        [(tracks[0], Some(-14.0))]
    );
    // What an older pass decoded is decoded again, and a newer result is never replaced by
    // an older one, nor a loudness with its gating blocks by one without.
    assert!(
        catalog
            .analysis_work(source, PASS + 1, None, 64)
            .await
            .unwrap()
            .contains(&tracks[0])
    );
    let mut older = measured(50, Some(-20.0), 0.5);
    older.decoded.as_mut().unwrap().pass = PASS - 1;
    older.decoded.as_mut().unwrap().outcome = library::DecodeOutcome::Damaged;
    older.loudness.as_mut().unwrap().blocks = None;
    assert!(!put(older).await.unwrap());
    let stored = catalog.analysis(&[[50; 32]]).await.unwrap().remove(0);
    assert_eq!(stored, measured(50, Some(-14.0), 0.8));
    // Clearing the loudness makes the track work again; audio that could not be decoded is
    // left alone until it changes.
    catalog.clear_loudness_cache().await.unwrap();
    assert!(work().await.contains(&tracks[0]));
    // So does a loudness stored without gating blocks, while its album has no loudness.
    let mut unblocked = measured(50, Some(-14.0), 0.8);
    unblocked.loudness.as_mut().unwrap().blocks = None;
    assert!(put(unblocked).await.unwrap());
    assert!(work().await.contains(&tracks[0]));
    let mut damaged = measured(50, None, 0.0);
    damaged.loudness = None;
    damaged.decoded.as_mut().unwrap().outcome = library::DecodeOutcome::Damaged;
    assert!(put(damaged).await.unwrap());
    assert!(!work().await.contains(&tracks[0]));
    assert!(put(measured(50, Some(-14.0), 0.8)).await.unwrap());

    // The outline, and the tempo and the cues a decode found, are stored and read back as they
    // were given.
    let mut kinds = measured(50, Some(-14.0), 0.8);
    kinds.waveform = Some(vec![1, 2, 3]);
    kinds.decoded.as_mut().unwrap().bpm = Some(120.5);
    kinds.decoded.as_mut().unwrap().cues = Some(library::Cues {
        cue_in_micros: 300_000,
        cue_out_micros: 179_000_000,
        cross_micros: 175_500_000,
    });
    assert!(put(kinds.clone()).await.unwrap());
    let stored = catalog.analysis(&[[50; 32]]).await.unwrap().remove(0);
    assert_eq!(stored, kinds);
    assert_eq!(
        catalog.waveform([50; 32]).await.unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(catalog.analysis_hashes().await.unwrap(), [[50; 32]]);
    // A file takes its measured gain as a tag, and keeps the tempo it states.
    let tags = async || {
        let tags = catalog.measured_tags(&tracks[..1]).await.unwrap();
        (tags.iter())
            .map(|row| (row.track_key, row.track_lufs, row.bpm))
            .collect::<Vec<_>>()
    };
    assert_eq!(tags().await, [(tracks[0], Some(-14.0), None)]);

    // Another track of the same audio shares the result.
    assert!(
        catalog
            .put_audio_hash(tracks[2], [3; 32], [50; 32])
            .await
            .unwrap()
    );
    assert_eq!(lufs(&uris[2]).await.0, Some(-14.0));

    // A source gain wins over analysis, and an unchanged revision keeps the hash.
    observe_track(catalog, 0, "album-a", [1; 32], Some(-11.0)).await;
    assert_eq!(lufs(&uris[0]).await.0, Some(-11.0));
    let page = catalog
        .measured_tags_page(source, None, 64, &cancel)
        .await
        .unwrap();
    let gains = |row: &library::MeasuredTags| (row.track_lufs, row.album_lufs);
    assert!((page.iter()).all(|row| row.track_key != tracks[0] || gains(row) == (None, None)));
    observe_track(catalog, 0, "album-a", [1; 32], None).await;
    assert_eq!(lufs(&uris[0]).await.0, Some(-14.0));
    // The file states no tempo now, so it takes the measured one too.
    assert_eq!(tags().await, [(tracks[0], Some(-14.0), Some(120.5))]);
    // A new revision forgets the hash, so the audio is hashed again.
    observe_track(catalog, 0, "album-a", [99; 32], None).await;
    assert_eq!(lufs(&uris[0]).await.0, None);
    assert!(work().await.contains(&tracks[0]));

    // An album's loudness can be combined once every indexed member's gating blocks are
    // stored.
    let albums = async || catalog.album_loudness_work(source, None, 16).await.unwrap();
    assert!(albums().await.is_empty());
    assert!(
        catalog
            .put_audio_hash(tracks[0], [99; 32], [60; 32])
            .await
            .unwrap()
    );
    assert!(
        catalog
            .put_audio_hash(tracks[1], [2; 32], [61; 32])
            .await
            .unwrap()
    );
    assert!(put(measured(60, Some(-12.0), 0.7)).await.unwrap());
    let of_track = library::AlbumOf::Track(tracks[1]);
    assert_eq!(
        catalog.album_loudness_members(of_track).await.unwrap(),
        None
    );
    assert!(put(measured(61, Some(-15.0), 0.85)).await.unwrap());
    let album = albums().await[0];
    let members = catalog
        .album_loudness_members(of_track)
        .await
        .unwrap()
        .expect("every member is measured");
    assert_eq!(
        members
            .iter()
            .map(|member| (member.track, member.hash[0], member.track_lufs))
            .collect::<Vec<_>>(),
        [(tracks[0], 60, Some(-12.0)), (tracks[1], 61, Some(-15.0))]
    );
    assert_eq!(members[1].blocks, [1, 61]);
    assert_eq!(
        catalog
            .album_loudness_members(library::AlbumOf::Album(album))
            .await
            .unwrap(),
        Some(members)
    );
    assert!(
        catalog
            .put_album_loudness(&[[60; 32], [61; 32]], Some(-13.0), Some(0.85))
            .await
            .unwrap()
    );
    assert_eq!(lufs(&uris[1]).await.1, Some(-13.0));
    assert!(!albums().await.contains(&album));
    assert_eq!(
        catalog.album_loudness_members(of_track).await.unwrap(),
        None
    );

    // A membership change misses the stored album result.
    observe_track(catalog, 2, "album-a", [3; 32], None).await;
    assert_eq!(lufs(&uris[1]).await.1, None);
    assert_eq!(lufs(&uris[2]).await.0, Some(-14.0));
    assert!(albums().await.contains(&album));
}

#[tokio::test]
async fn rows_show_sort_and_match_what_analysis_measured() {
    use library::LibraryField as Field;
    let fixture = fixture().await;
    let catalog = &fixture.catalog;
    let tracks = &fixture.tracks;
    let copy = |hash: u8, outcome, length, range, bpm: f64| library::AnalysisCopy {
        hash: [hash; 32],
        loudness: Some(library::MeasuredLoudness {
            integrated_lufs: Some(-14.0),
            true_peak: Some(0.9),
            range: Some(range),
            blocks: None,
        }),
        decoded: Some(library::Decoded {
            pass: 1,
            outcome,
            length_micros: Some(length),
            audible_micros: None,
            bpm: Some(bpm),
            cues: None,
        }),
        ..Default::default()
    };
    let row = async |catalog: &library::Catalog, track: library::TrackKey| {
        let read = library::MemberRead::new(library::Collection::Source(fixture.source));
        let rows = super::support::tracks(catalog, read).await;
        rows.into_iter().find(|row| row.track_key == track).unwrap()
    };
    let sorted = async |sort: Field, descending: bool| {
        let read = library::MemberRead {
            sort: Some(sort),
            descending,
            ..library::MemberRead::new(library::Collection::Source(fixture.source))
        };
        let rows = super::support::tracks(catalog, read).await;
        rows.iter().map(|row| row.track_key).collect::<Vec<_>>()
    };

    // The fourth track's source gives no tempo.
    observe_track(catalog, 3, "album-b", [4; 32], None).await;
    for (track, hash) in [(0, 50), (3, 53)] {
        let revision = [track as u8 + 1; 32];
        assert!(
            catalog
                .put_audio_hash(tracks[track], revision, [hash; 32])
                .await
                .unwrap()
        );
    }
    assert_eq!(row(catalog, tracks[0]).await.measured, Default::default());

    // A result that lands tells clients the rows of its tracks changed.
    let mut changes = catalog.changes();
    let cut = library::DecodeOutcome::CutShort;
    let complete = library::DecodeOutcome::Complete;
    let copies = [
        copy(50, cut, 170_000_000, 9.5, 127.6),
        copy(53, complete, 183_000_000, 3.0, 89.5),
    ];
    assert!(catalog.put_analysis_copies(&copies).await.unwrap());
    let change = changes.try_recv().unwrap();
    assert!(change.scopes.iter().any(|scope| matches!(scope,
        library::Scope::Tracks { keys, added, .. }
            if keys.contains(&tracks[0]) && keys.contains(&tracks[3]) && added.is_empty())));
    assert!(!catalog.put_analysis_copies(&copies).await.unwrap());
    assert!(changes.try_recv().is_err());

    let first = row(catalog, tracks[0]).await;
    assert_eq!(
        first.measured,
        library::Measured {
            integrity: Some(cut),
            decoded_micros: Some(170_000_000),
            loudness_range: Some(9.5),
            bpm: Some(127.6),
        }
    );
    // The source's tempo shows where it gives one, else the measured one to the nearest beat.
    assert_eq!(first.bpm, Some(100));
    assert_eq!(row(catalog, tracks[3]).await.bpm, Some(90));
    assert_eq!(row(catalog, tracks[1]).await.measured, Default::default());

    // Lists sort by each measured value, tracks without one last in either direction.
    let rest = [tracks[1], tracks[2]];
    let ordered = |first: usize, second: usize| [tracks[first], tracks[second], rest[0], rest[1]];
    assert_eq!(sorted(Field::LoudnessRange, false).await, ordered(3, 0));
    assert_eq!(sorted(Field::LoudnessRange, true).await, ordered(0, 3));
    assert_eq!(sorted(Field::Integrity, true).await, ordered(0, 3));
    assert_eq!(sorted(Field::DecodedLength, false).await, ordered(0, 3));
    assert_eq!(
        sorted(Field::Bpm, false).await,
        [tracks[3], tracks[0], tracks[1], tracks[2]]
    );

    // Smart playlists match and sort by the same tempo.
    let slow = library::SmartPlaylistDefinition {
        conditions: vec![library::SmartPlaylistCondition::Rule(
            library::SmartPlaylistRule {
                field: library::SmartPlaylistRuleField::Bpm,
                operator: library::SmartPlaylistRuleOperator::Below,
                value: Some(library::SmartPlaylistRuleValue::Number(101)),
            },
        )],
        sort_field: library::SmartPlaylistSort::Bpm,
        ..Default::default()
    };
    let key = (catalog.create_smart_playlist("Slow", &slow, None))
        .await
        .unwrap();
    let read = library::MemberRead::new(library::Collection::Smart { key, now: 0 });
    let slow = super::support::tracks(catalog, read).await;
    assert_eq!(
        slow.iter().map(|row| row.track_key).collect::<Vec<_>>(),
        [tracks[3], tracks[0]]
    );

    // A track whose audio changed shows nothing until it is hashed again, then what analysis
    // holds for that audio.
    observe_track(catalog, 0, "album-a", [99; 32], None).await;
    let changed = row(catalog, tracks[0]).await;
    assert_eq!((changed.measured, changed.bpm), (Default::default(), None));
    assert!(
        catalog
            .put_audio_hash(tracks[0], [99; 32], [53; 32])
            .await
            .unwrap()
    );
    let shared = row(catalog, tracks[0]).await;
    assert_eq!((shared.measured.bpm, shared.bpm), (Some(89.5), Some(90)));

    // Clearing the loudness clears the range rows show, and a load reads what memory holds.
    catalog.clear_loudness_cache().await.unwrap();
    let cleared = row(catalog, tracks[3]).await;
    assert_eq!(
        (cleared.measured.loudness_range, cleared.measured.bpm),
        (None, Some(89.5))
    );
    let held = row(catalog, tracks[0]).await;
    let loaded = super::support::reopen(fixture.catalog.clone(), &fixture.path).await;
    assert_eq!(row(&loaded, tracks[3]).await, cleared);
    assert_eq!(row(&loaded, tracks[0]).await, held);
}

#[tokio::test]
async fn source_artwork_pages_distinct_bindings() {
    let mut fixture = fixture().await;
    let binding = |id: &str| {
        serde_json::to_vec(&[library::ArtworkCandidate::new(
            library::ArtworkImage::Native {
                source_id: library::SourceId::new("source"),
                item_id: id.into(),
                tag: None,
            },
            None,
        )])
        .unwrap()
    };
    let mut raw = connection(&fixture.path).await;
    sqlx::query("UPDATE artists SET native_artwork=NULL ")
        .execute(&mut raw)
        .await
        .unwrap();
    sqlx::query("INSERT INTO track_details(track_key,native_artwork) VALUES(?1,?2) ON CONFLICT(track_key) DO UPDATE SET native_artwork=excluded.native_artwork")
        .bind(fixture.tracks[0])
        .bind(binding("binding-a").as_slice())
        .execute(&mut raw)
        .await
        .expect("hydrate Track artwork");
    sqlx::query("UPDATE albums SET native_artwork=?2 WHERE album_key=?1")
        .bind(fixture.albums[0])
        .bind(binding("binding-a").as_slice())
        .execute(&mut raw)
        .await
        .expect("hydrate duplicate Album artwork");
    sqlx::query("UPDATE artists SET native_artwork=?2 WHERE artist_key=?1")
        .bind(fixture.artists[0])
        .bind(binding("binding-b").as_slice())
        .execute(&mut raw)
        .await
        .expect("hydrate Artist artwork");
    let cancel = ReadCancellation::new();
    let first = fixture
        .catalog
        .source_artwork_page(fixture.source, None, 1, &cancel)
        .await
        .expect("first artwork page");
    assert_eq!(first.len(), 1);
    let second = fixture
        .catalog
        .source_artwork_page(fixture.source, Some(&first[0]), 128, &cancel)
        .await
        .expect("resume artwork page");
    let mut expected_first = [binding("binding-a"), binding("binding-b")];
    expected_first.sort();
    assert_eq!(first, expected_first[..1]);
    assert_eq!(second, expected_first[1..]);
    sqlx::query("WITH RECURSIVE numbers(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM numbers WHERE n<259)\n        INSERT INTO tracks(source_key,object_id,media_uri,title,display_album,display_artist,sort_text,duration_millis,indexed) SELECT ?1,'artwork-'||n,'test:artwork-'||n,COALESCE('',''),COALESCE('',''),COALESCE('',''),COALESCE('',''),COALESCE(0,0),1 FROM numbers")
        .bind(fixture.source).execute(&mut raw).await.unwrap();
    fixture.catalog = super::support::reopen(fixture.catalog, &fixture.path).await;
    fixture
        .catalog
        .observe("source")
        .await
        .unwrap()
        .set_source_artwork(
            &[],
            &[(
                "track",
                &(0..260)
                    .map(|n| {
                        (
                            format!("artwork-{n}"),
                            Some(binding(&format!("binding-{n:04}"))),
                        )
                    })
                    .collect::<Vec<_>>(),
            )],
        )
        .await
        .unwrap();
    sqlx::query("UPDATE tags SET native_artwork=NULL WHERE tag_key=?1")
        .bind(fixture.genre)
        .execute(&mut raw)
        .await
        .unwrap();
    sqlx::query("UPDATE folders SET native_artwork=?2 WHERE folder_key=?1")
        .bind(fixture.folder)
        .bind(binding("binding-folder").as_slice())
        .execute(&mut raw)
        .await
        .unwrap();
    sqlx::query("INSERT INTO playlists(source_key,owner,object_id,name,artwork_binding) VALUES (?1,'source','artwork','Artwork',?2)")
        .bind(fixture.source).bind(binding("binding-playlist").as_slice())
        .execute(&mut raw).await.unwrap();
    let mut expected = Vec::new();
    expected.extend((0..260).map(|n| binding(&format!("binding-{n:04}"))));
    expected.extend([
        binding("binding-a"),
        binding("binding-b"),
        binding("binding-folder"),
        binding("binding-playlist"),
    ]);
    expected.sort();
    let mut actual = Vec::<Vec<u8>>::new();
    loop {
        let page = fixture
            .catalog
            .source_artwork_page(
                fixture.source,
                actual.last().map(Vec::as_slice),
                128,
                &cancel,
            )
            .await
            .unwrap();
        assert!(page.len() <= 128);
        if page.is_empty() {
            break;
        }
        actual.extend(page);
        assert!(actual.len() <= expected.len());
    }
    assert_eq!(actual, expected);
    sqlx::query("INSERT INTO downloads(media_uri,quality,path,managed) SELECT media_uri,'original',media_uri,1 FROM tracks WHERE object_id LIKE 'artwork-%' AND CAST(substr(object_id,9) AS INTEGER)%2=0")
        .execute(&mut raw).await.unwrap();
    fixture.catalog = super::support::reopen(fixture.catalog, &fixture.path).await;
    let mut retention = fixture
        .catalog
        .artwork_cache_retention(&["test:artwork-1".into()])
        .await
        .unwrap();
    let mut retained = Vec::new();
    while let Some(page) = retention.next_bindings().await.unwrap() {
        assert!(page.len() <= 128);
        retained.extend(page);
    }
    assert_eq!(retained.len(), 131);
    assert!(retained.contains(&binding("binding-0001")));
    assert!(!retained.contains(&binding("binding-a")));
    retention
        .retain(&["native/source/cover".into(), "external/cover".into()])
        .await
        .unwrap();
    assert_eq!(
        retention
            .unretained(&[
                "native/source/cover".into(),
                "external/other".into(),
                "external/cover".into()
            ])
            .await
            .unwrap(),
        [false, true, false]
    );
    retention.finish().await.unwrap();
}

#[tokio::test]
async fn local_mapping_selects_one_exact_or_representative_track_without_a_library_walk() {
    let fixture = fixture().await;
    let cancel = ReadCancellation::new();
    let mut raw = connection(&fixture.path).await;
    sqlx::query("INSERT INTO track_details(track_key,source_path) VALUES(?1,'/server/music/track.flac') ON CONFLICT(track_key) DO UPDATE SET source_path=excluded.source_path")
        .bind(fixture.tracks[0])
        .execute(&mut raw)
        .await
        .expect("install provider source path");
    let representative = fixture
        .catalog
        .mapping_track_page(fixture.source, None, None, 1, &cancel)
        .await
        .expect("representative mapping Track")
        .pop()
        .expect("mapping Track");
    assert_eq!(representative.source_path, "/server/music/track.flac");
}

#[tokio::test]
async fn local_mapping_counts_formula_coverage_without_probing_local_files() {
    let fixture = fixture().await;
    let cancel = ReadCancellation::new();
    let mut raw = connection(&fixture.path).await;
    sqlx::query(
        "INSERT INTO track_details(track_key,source_path) SELECT track_key,CASE track_key WHEN ?1 THEN '/music/Artist/Album/Track.flac' ELSE 'Other/Album/Track.flac' END FROM tracks WHERE source_key=?2 ON CONFLICT(track_key) DO UPDATE SET source_path=excluded.source_path",
    )
    .bind(fixture.tracks[0])
    .bind(fixture.source)
    .execute(&mut raw)
    .await
    .expect("install provider source paths");

    assert_eq!(
        fixture
            .catalog
            .mapping_formula_match_count(fixture.source, "/local/music", Some("/music"), &cancel)
            .await
            .expect("count prefixed paths"),
        1
    );
    assert_eq!(
        fixture
            .catalog
            .mapping_formula_match_count(fixture.source, "/local/music", None, &cancel)
            .await
            .expect("count relative paths"),
        fixture.tracks.len().saturating_sub(1)
    );
}

#[tokio::test]
async fn lyrics_cache_identity_and_evicts_bounded_rows() {
    let fixture = fixture().await;
    let cancel = ReadCancellation::new();
    let capacity_payload = "x".repeat(8 * 1024 * 1024);
    fixture
        .catalog
        .write_lyrics_cache(
            &fixture.track_uris[0],
            "source",
            "lyrics",
            "en",
            "Latn",
            "First",
            10,
            false,
        )
        .await
        .expect("write lyrics");
    fixture
        .catalog
        .write_lyrics_cache(
            &fixture.track_uris[0],
            "external",
            "lyrics",
            "en",
            "Latn",
            "External",
            20,
            false,
        )
        .await
        .expect("write external lyrics");
    let row = fixture
        .catalog
        .lyrics_cache_for_role(
            &fixture.track_uris[0],
            "original",
            "",
            "",
            "source",
            &cancel,
        )
        .await
        .expect("read lyrics")
        .unwrap();
    assert_eq!(row.lyrics, "First");
    let external = fixture
        .catalog
        .lyrics_cache_for_role(
            &fixture.track_uris[0],
            "lyrics",
            "en",
            "Latn",
            "external",
            &cancel,
        )
        .await
        .expect("read preferred external lyrics")
        .unwrap();
    assert_eq!(external.lyrics, "External");
    assert!(
        fixture
            .catalog
            .lyrics_cache_for_role(
                &fixture.track_uris[0],
                "original",
                "",
                "",
                "external",
                &cancel,
            )
            .await
            .expect("external cache keeps its display key")
            .is_none()
    );
    fixture
        .catalog
        .write_lyrics_cache(
            &fixture.track_uris[1],
            "source",
            "lyrics",
            "",
            "",
            &capacity_payload,
            20,
            false,
        )
        .await
        .expect("write second lyrics");
    assert_eq!(
        fixture
            .catalog
            .lyrics_cache_for_role(&fixture.track_uris[1], "lyrics", "", "", "source", &cancel)
            .await
            .expect("read capacity lyrics")
            .unwrap()
            .lyrics
            .len(),
        8 * 1024 * 1024
    );
    let mut oversized = capacity_payload.clone();
    oversized.push('x');
    assert!(
        fixture
            .catalog
            .write_lyrics_cache(
                &fixture.track_uris[2],
                "source",
                "lyrics",
                "",
                "",
                &oversized,
                30,
                false
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .catalog
            .remove_lyrics_cache(&fixture.track_uris[1], "source", "lyrics", "", "")
            .await
            .expect("remove lyrics")
    );
    let mut raw = connection(&fixture.path).await;
    sqlx::query("INSERT INTO downloads(media_uri,quality,path,managed) VALUES(?1,'original',?1,1)")
        .bind(&fixture.track_uris[0])
        .execute(&mut raw)
        .await
        .unwrap();
    sqlx::query("INSERT INTO local_locators(media_uri,origin,path,root,relative_path,access_uri) VALUES(?1,'import',?1,'','',?1)")
        .bind(&fixture.track_uris[2])
        .execute(&mut raw).await.unwrap();
    for index in [1, 2] {
        for authority in ["source", "external"] {
            fixture
                .catalog
                .write_lyrics_cache(
                    &fixture.track_uris[index],
                    authority,
                    "lyrics",
                    "en",
                    "Latn",
                    "Cached",
                    30,
                    false,
                )
                .await
                .unwrap();
        }
    }
    fixture
        .catalog
        .clear_lyrics_cache(&[fixture.track_uris[1].clone()])
        .await
        .unwrap();
    for (index, retained) in [(0, true), (1, true), (2, false)] {
        for authority in ["source", "external"] {
            assert_eq!(
                fixture
                    .catalog
                    .lyrics_cache_for_role(
                        &fixture.track_uris[index],
                        "lyrics",
                        "en",
                        "Latn",
                        authority,
                        &cancel
                    )
                    .await
                    .unwrap()
                    .is_some(),
                retained
            );
        }
    }
}

#[tokio::test]
async fn source_removal_preserves_listens_and_pending_delivery_only() {
    let fixture = fixture().await;
    fixture
        .catalog
        .record_listen(
            &ListenWrite {
                external_id: Some("remove-play".to_string()),
                media_uri: fixture.track_uris[0].clone(),
                title: "Track".to_string(),
                artist: "Artist".to_string(),
                album: "Album".to_string(),
                duration_millis: 180_000,
                disc_number: None,
                track_number: None,
                year: None,
                release_date: None,
                source_format: None,
                musicbrainz_recording_id: None,
                musicbrainz_release_track_id: None,
                started_at: 100,
                local_period: "1970-01".to_string(),
                listened_millis: 1000,
                skipped: false,
            },
            None,
            &[ListenDeliveryTarget {
                service: "lastfm".to_string(),
                account_id: "account".to_string(),
                next_attempt_at: Some(200),
            }],
        )
        .await
        .expect("record retained listen");
    fixture
        .catalog
        .write_lyrics_cache(
            &fixture.track_uris[0],
            "source",
            "lyrics",
            "",
            "",
            "Lyrics",
            1,
            false,
        )
        .await
        .expect("write source lyrics");

    let mut scan_observation = fixture.catalog.observe("source").await.unwrap();
    {
        let write = library::CatalogBatch {
            tracks: vec![library::TrackObservation {
                metadata: library::TrackMetadata {
                    title: "Alpha".into(),
                    sort_text: "alpha".into(),
                    source_loudness: Some(library::NativeGain {
                        integrated_lufs: Some(-12.0),
                        true_peak: Some(0.8),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                object_id: "track-0".into(),
                audio_revision: Some([1; 32]),
                ..Default::default()
            }],
            ..Default::default()
        };

        scan_observation.apply_catalog(&write, true).await.unwrap();
    };
    let queue_media = fixture
        .catalog
        .track_references_for_uris(&fixture.track_uris[..1], &ReadCancellation::new())
        .await
        .expect("materialize Queue media")
        .remove(0);
    persist_queue(
        &fixture.catalog,
        &[(queue_media, QueueProvenance::Manual)],
        Some(0),
        0,
        QueueRepeatMode::Off,
        false,
    )
    .await;
    assert!(
        fixture
            .catalog
            .remove_source(&library::SourceId::new("source"))
            .await
            .expect("remove source")
    );
    let mut raw = connection(&fixture.path).await;
    assert_eq!(
        sqlx::query_as::<_, (Option<String>, String)>(
            "SELECT source_id,media_uri FROM listens WHERE external_id='remove-play'"
        )
        .fetch_one(&mut raw)
        .await
        .expect("retained listen identity"),
        (Some("source".to_string()), fixture.track_uris[0].clone())
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM listen_outbox")
            .fetch_one(&mut raw)
            .await
            .unwrap(),
        1
    );
    assert_eq!(sqlx::query_as::<_,(i64,i64,i64,i64,i64)>("SELECT (SELECT count(*) FROM sources),(SELECT count(*) FROM tracks WHERE indexed),(SELECT count(*) FROM queue_entries),(SELECT count(*) FROM lyrics_cache),(SELECT count(*) FROM lyrics_fts)").fetch_one(&mut raw).await.unwrap(),(0,0,0,0,0));
}
