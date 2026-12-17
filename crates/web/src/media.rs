use super::*;
use playback::CurrentMediaId;
use rufin_core::lyrics::{CurrentLyrics, CurrentLyricsContent};

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/lyrics", get(lyrics).post(load_lyrics))
        .route("/api/lyrics/events", get(lyrics_events))
        .route("/api/lyrics/dictionary", post(retry_dictionary))
        .route("/api/lyrics/line-offset", get(lyrics_line_offset))
        .route("/api/lyrics/save", post(save_lyrics))
        .route("/api/lyrics/edit", post(edit_lyrics))
        .route("/api/lyrics/edit/text", post(edit_lyrics_text))
        .route("/api/lyrics/untimed", post(untimed_lines))
        .route("/api/lyrics/shift", post(shift_lyrics_text))
        .route("/api/lyrics/edit/time-line", post(edit_time_line))
        .route("/api/lyrics/edit/time-word", post(edit_time_word))
        .route("/api/lyrics/edit/line-start", post(edit_line_start))
        .route("/api/lyrics/edit/undo", post(edit_undo))
        .route("/api/lyrics/edit/redo", post(edit_redo))
        .route("/api/lyrics/edit/end", post(edit_end))
        .route("/api/waveform", get(waveform))
        .route("/api/artwork", get(artwork))
        .route("/api/queue/reorder", post(reorder))
        .route("/api/queue/next", post(play_next))
        .route("/api/mix", get(mix_settings))
        .route("/api/genre-names", get(genre_names))
        .route("/api/queue/mix", post(mix))
        .route("/api/favorite", post(favorite))
        .route("/api/video-pair", get(pair_candidates).post(pair_video))
        .route("/api/rating", post(rating))
        .route("/api/queue/radio", post(radio))
        .route("/api/share", post(share))
        .route("/api/delete", post(delete))
}

/// What Edit does with the picture chosen for a station or a playlist.
#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub(super) enum PictureEdit {
    /// An uploaded image, base64 encoded.
    Upload {
        data: String,
    },
    Remove,
}

impl PictureEdit {
    /// The artwork change it asks for, an upload prepared as artwork.
    pub(super) async fn change(
        self,
        products: &ProductHandles,
    ) -> Result<sources::ArtworkChange, Error> {
        Ok(match self {
            Self::Upload { data } => {
                let bytes =
                    <_ as base64::Engine>::decode(&base64::engine::general_purpose::STANDARD, data)
                        .map_err(bad_request)?;
                let image = completion(rufin_core::metadata::prepare_artwork(
                    &products.source,
                    bytes,
                ))
                .await?;
                sources::ArtworkChange::Replace(image)
            }
            Self::Remove => sources::ArtworkChange::Remove,
        })
    }
}

/// Names a picture no library URI names, a radio station's logo or the cover of the song it
/// plays, for `/api/artwork?picture=`: its binding, signed so that the endpoint loads only
/// pictures this server named.
pub(super) fn picture(binding: &[u8]) -> String {
    use base64::Engine;
    format!(
        "{}.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(binding),
        blake3::keyed_hash(picture_key(), binding).to_hex()
    )
}

fn picture_key() -> &'static [u8; 32] {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let mut key = [0; 32];
        getrandom::fill(&mut key).expect("system randomness");
        key
    })
}

/// The binding a [`picture`] names.
fn picture_binding(picture: &str) -> Result<Vec<u8>, Error> {
    use base64::Engine;
    let unknown = || bad_request("Unknown picture");
    let (binding, signature) = picture.split_once('.').ok_or_else(unknown)?;
    let binding = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(binding)
        .map_err(|_| unknown())?;
    let signature = blake3::Hash::from_hex(signature).map_err(|_| unknown())?;
    if signature != blake3::keyed_hash(picture_key(), &binding) {
        return Err(unknown());
    }
    Ok(binding)
}

/// Delete permanently: the files of `uris`, or of the selected rows of a page or all it lists.
async fn delete(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        #[serde(default)]
        uris: Vec<String>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
    }
    let input: Input = body(request).await?;
    let selection =
        playlists::media_selection(&products, input.uris, input.page, input.ranges).await?;
    products
        .source
        .delete_selection(selection)
        .recv()
        .await
        .map_err(internal)?
        .map_err(bad_request)?;
    Ok(accepted())
}

pub(super) async fn favorite(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        kind: String,
        uri: String,
        favorite: bool,
    }
    let input: Input = body(request).await?;
    let uri = input.uri;
    let target = match input.kind.as_str() {
        "track" => library::FavoriteTarget::Track(uri),
        "album" => library::FavoriteTarget::Album(uri),
        "artist" => library::FavoriteTarget::Artist(uri),
        _ => return Err(bad_request("Unknown favorite type")),
    };
    let favorite = products
        .source
        .set_favorite_with_result(target, input.favorite)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"favorite":favorite})))
}

/// What a track can pair with: videos for a track, tracks for a video.
async fn pair_candidates(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let text = |name| parameters.get(name).cloned().unwrap_or_default();
    let rows = (products.source)
        .pair_candidates(text("uri"), text("q"))
        .await
        .map_err(bad_request)?;
    let tracks = rows
        .into_iter()
        .map(|row| {
            json!({"uri":row.media_uri,"title":row.title,"artist":row.artist,"album":row.album,
                "source":row.source_name,
                "duration":rufin_core::settings::presentation::format_duration((row.duration_millis.max(0) / 1_000) as u32)})
        })
        .collect::<Vec<_>>();
    Ok(json_response(StatusCode::OK, json!({"tracks": tracks})))
}

/// Pairs a track with a video, or takes its video away.
async fn pair_video(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        track: String,
        video: Option<String>,
    }
    let input: Input = body(request).await?;
    (products.source)
        .pair_video(input.track, input.video)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

/// Rates a track, album or artist: 1 to 10 in half stars, or none.
pub(super) async fn rating(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        kind: String,
        uri: String,
        rating: Option<u8>,
    }
    let input: Input = body(request).await?;
    let target = match input.kind.as_str() {
        "track" => library::FavoriteTarget::Track(input.uri),
        "album" => library::FavoriteTarget::Album(input.uri),
        "artist" => library::FavoriteTarget::Artist(input.uri),
        _ => return Err(bad_request("Unknown rating type")),
    };
    let rating = input
        .rating
        .filter(|rating| *rating > 0)
        .map(|rating| rating.min(10));
    products.source.set_rating(target, rating);
    Ok(json_response(StatusCode::OK, json!({"rating":rating})))
}

/// The link that shares the target a row's menu offers, made with the share dialog's choices.
async fn share(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        target: rufin_core::sharing::ShareTarget,
        #[serde(default)]
        options: rufin_core::sharing::ShareOptions,
    }
    let input: Input = body(request).await?;
    let url = rufin_core::sharing::share(&products.source, input.target, input.options)
        .recv()
        .await
        .map_err(internal)?
        .map_err(|error| bad_request(localization::tr(&error)))?;
    Ok(json_response(StatusCode::OK, json!({"url": url})))
}

async fn radio(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct RadioInput {
        #[serde(flatten)]
        seed: library::RadioSeed,
        mode: Option<String>,
    }
    let input: RadioInput = body(request).await?;
    let seed = input.seed;
    let request = match input.mode.as_deref().unwrap_or("replace") {
        "replace" => rufin_core::playback::RadioPlayRequest::now(seed),
        "next" => rufin_core::playback::RadioPlayRequest::next(seed),
        "append" => rufin_core::playback::RadioPlayRequest::last(seed),
        _ => return Err(bad_request("Queue mode must be replace, append or next")),
    };
    products.playback.play_radio(request);
    Ok(accepted())
}

/// The source and music folder a Mix request names, as a selection of its own.
async fn mix_library(
    products: &ProductHandles,
    source: Option<sources::SourceId>,
    folder: Option<String>,
) -> Result<rufin_core::runtime::SelectedLibrary, Error> {
    let (source, folder) = page::library(products, source, folder);
    page::scope(products, source.as_ref(), folder.as_deref())
        .await?
        .ok_or_else(|| bad_request("No source selected"))
}

/// The names of the selected library's genres that hold `q`, for a list's Genre filter.
async fn genre_names(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let (source, folder) = page::requested(&products, &parameters)?;
    let selected = mix_library(&products, Some(source), folder).await?;
    let (_, rows) = rufin_core::mix::mix_genres(
        &products.library,
        &selected,
        parameters.get("q").map(String::as_str).unwrap_or(""),
        0..500,
        &library::ReadCancellation::new(),
    )
    .await
    .map_err(internal)?;
    Ok(json_response(
        StatusCode::OK,
        json!({"genres": rows.into_iter().map(|row| row.name).collect::<Vec<_>>()}),
    ))
}

async fn mix_settings(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let (source, folder) = page::requested(&products, &parameters)?;
    let selected = mix_library(&products, Some(source), folder).await?;
    let offset = number(&parameters, "offset", 0)?;
    let (total, rows) = rufin_core::mix::mix_genres(
        &products.library,
        &selected,
        parameters.get("q").map(String::as_str).unwrap_or(""),
        offset..offset.saturating_add(64),
        &library::ReadCancellation::new(),
    )
    .await
    .map_err(internal)?;
    let settings = products.settings.load().mix.clone();
    let selected_genre = rufin_core::mix::saved_mix_genre(&products.library, &settings, &selected)
        .await
        .map_err(internal)?
        .map(|row| json!({"id":row.key,"name":row.name}));
    let total = boolean(&parameters, "total")?.then_some(total as i64);
    let kinds = rufin_core::mix::mix_kinds()
        .into_iter()
        .map(|choice| json!({"kind":choice.kind,"title":localization::tr(&choice.title),"icon":choice.icon,"favorites":choice.favorites}))
        .collect::<Vec<_>>();
    Ok(json_response(
        StatusCode::OK,
        json!({"total":total,"settings":settings,"kinds":kinds,"selected_genre":selected_genre,"genres":rows.iter().map(|row|json!({"id":row.genre_key,"object_id":row.object_id,"name":row.name})).collect::<Vec<_>>()}),
    ))
}

async fn mix(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: Option<sources::SourceId>,
        folder: Option<String>,
        count: Option<usize>,
        min_year: Option<u16>,
        max_year: Option<u16>,
        genre: Option<library::GenreKey>,
        #[serde(default)]
        played: library::MixKind,
        #[serde(default)]
        favorites: bool,
        #[serde(default)]
        albums: bool,
        mode: String,
    }
    let input: Input = body(request).await?;
    let selected = mix_library(&products, input.source, input.folder.clone()).await?;
    let placement = mix_placement(&input.mode)?;
    // The selection is saved as the dialogs of the other clients save theirs; the count of the
    // unit it does not play stays as saved.
    let genre = match input.genre {
        Some(key) => Some(rufin_core::settings::MixGenreSelection {
            source_id: selected.source_id.clone(),
            music_folder_id: selected.music_folder_object_id.clone(),
            genre_id: products
                .library
                .uri(library::Item::Genre(key))
                .and_then(|uri| library::source_entity_parts(&uri))
                .ok_or_else(|| bad_request("Genre is no longer available"))?
                .2,
        }),
        None => None,
    };
    let settings = products.settings.clone();
    let mix = crate::language::blocking(move || {
        let saved = settings.mix_preferences();
        // Without a count the request names no selection: the Mix as it was last set plays.
        let Some(count) = input.count else {
            return Ok(saved);
        };
        let mix = rufin_core::settings::MixSettings {
            albums: input.albums,
            limit: if input.albums { saved.limit } else { count },
            album_limit: if input.albums {
                count
            } else {
                saved.album_limit
            },
            min_year: input.min_year,
            max_year: input.max_year,
            genre,
            kind: input.played,
            favorites: input.favorites,
        };
        settings.set_mix_preferences(mix)
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    let request = rufin_core::mix::mix_request(&products.library, &mix, &selected, placement)
        .await
        .map_err(bad_request)?;
    let empty =
        rufin_core::mix::queue_mix(&products.library, &selected, request, &products.playback)
            .await
            .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"empty":empty})))
}

pub(super) async fn play_next(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        position: usize,
    }
    let input: Input = body(request).await?;
    let queue = products.playback.clone();
    crate::language::blocking(move || {
        queue.move_selection_after_current(rufin_core::playback::QueueSelection::Positions(vec![
            input.position,
        ]))
    })
    .await
    .map_err(internal)?;
    Ok(accepted())
}

async fn lyrics(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let current = products.lyrics.current().borrow().clone();
    Ok(json_response(
        StatusCode::OK,
        lyrics_json(&products.lyrics, &current, &products.settings.load().lyrics),
    ))
}

/// The media of the lyrics on show, which the lyrics editor edits.
fn edited_media(products: &ProductHandles) -> Result<CurrentMediaId, Error> {
    match &*products.lyrics.current().borrow() {
        CurrentLyrics::Ready { media_id, .. } => Ok(media_id.clone()),
        CurrentLyrics::Loading { .. } | CurrentLyrics::Cleared => {
            Err(bad_request(localization::tr("No lyrics")))
        }
    }
}

/// Opens the lyrics editor on the lyrics on show, and gives their text as LRC with
/// `offset_millis` applied, for its Text view.
async fn edit_lyrics(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        offset_millis: i64,
    }
    let input: Input = body(request).await?;
    let (media_id, text) = match &*products.lyrics.current().borrow() {
        CurrentLyrics::Ready {
            media_id,
            content: Some(CurrentLyricsContent::Document { document, .. }),
            ..
        } => (
            media_id.clone(),
            rufin_core::lyrics::lyrics_to_lrc_text(document, input.offset_millis),
        ),
        _ => return Err(bad_request(localization::tr("No lyrics"))),
    };
    products.lyrics.edit_begin(media_id);
    Ok(json_response(StatusCode::OK, json!({"text": text})))
}

/// Replaces the lyrics being edited with the Text view's text.
async fn edit_lyrics_text(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        text: String,
    }
    let input: Input = body(request).await?;
    products
        .lyrics
        .edit_text(edited_media(&products)?, input.text);
    Ok(accepted())
}

/// How many lines of lyrics text have no time yet, as the editor's Text view counts them.
async fn untimed_lines(request: Request<Body>) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        text: String,
    }
    let input: Input = body(request).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"untimed": rufin_core::lyrics::untimed_lyrics_lines(&input.text)}),
    ))
}

/// Lyrics text with every time moved by `delta_millis`, as the editor's offset moves them.
async fn shift_lyrics_text(request: Request<Body>) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        text: String,
        delta_millis: i64,
    }
    let input: Input = body(request).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"text": rufin_core::lyrics::shift_lrc_text_timestamps(&input.text, input.delta_millis)}),
    ))
}

/// Times a line where playback is at `position_millis`: the line at `line`, or the next one
/// to time when it is null.
async fn edit_time_line(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        line: Option<u32>,
        position_millis: u64,
    }
    let input: Input = body(request).await?;
    products
        .lyrics
        .edit_time_line(edited_media(&products)?, input.line, input.position_millis);
    Ok(accepted())
}

/// Times the next word of the line at `line` where playback is at `position_millis`.
async fn edit_time_word(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        line: u32,
        position_millis: u64,
    }
    let input: Input = body(request).await?;
    products
        .lyrics
        .edit_time_word(edited_media(&products)?, input.line, input.position_millis);
    Ok(accepted())
}

/// Starts the line at `line` at `millis` (a dragged marker) or at the typed `time`; with
/// neither its time goes.
async fn edit_line_start(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        line: u32,
        millis: Option<u64>,
        time: Option<String>,
    }
    let input: Input = body(request).await?;
    let millis = match input.time.as_deref().map(str::trim) {
        Some(time) if !time.is_empty() => Some(
            rufin_core::lyrics::parse_lyrics_time(time).ok_or_else(|| bad_request("Not a time"))?,
        ),
        _ => input.millis,
    };
    products
        .lyrics
        .edit_line_start(edited_media(&products)?, input.line, millis);
    Ok(accepted())
}

async fn edit_undo(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    products.lyrics.edit_undo(edited_media(&products)?);
    Ok(accepted())
}

async fn edit_redo(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    products.lyrics.edit_redo(edited_media(&products)?);
    Ok(accepted())
}

/// Closes the lyrics editor: `save` keeps the edited lyrics where Save Lyrics would, else
/// they show as before it opened.
async fn edit_end(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        save: bool,
    }
    let input: Input = body(request).await?;
    products
        .lyrics
        .edit_end(edited_media(&products)?, input.save);
    Ok(accepted())
}

async fn waveform(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let waveform = Arc::clone(&products.waveform.borrow());
    Ok(json_response(StatusCode::OK, waveform_json(&waveform)))
}

/// The waveform of the media `media_uri` and `run` name, its loudness at evenly spaced
/// points of the song from 0 to 1; none while there is none.
pub(super) fn waveform_json(waveform: &rufin_core::runtime::WaveformProjection) -> Value {
    match &waveform.media_id {
        Some(media_id) if waveform.peaks.is_some() => json!({
            "media_uri": media_id.media_uri,
            "run": media_id.run.map(playback::RunId::get),
            "amplitudes": waveform
                .amplitudes()
                .into_iter()
                .map(|amplitude| (amplitude * 100.0).round() / 100.0)
                .collect::<Vec<_>>(),
        }),
        _ => Value::Null,
    }
}

async fn load_lyrics(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    products.lyrics.load_current();
    Ok(accepted())
}

/// The offset at which the line starting at `line_start_millis` is the one playing at
/// `position_millis`: what picking a line in the offset editor sets.
async fn lyrics_line_offset(
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let millis = |name: &str| {
        parameters
            .get(name)
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| bad_request(format!("{name} is not a time")))
    };
    Ok(json_response(
        StatusCode::OK,
        json!({"offset_millis": rufin_core::lyrics::lyrics_offset_for_line_at(
            millis("line_start_millis")?,
            millis("position_millis")?,
        )}),
    ))
}

/// Saves the lyrics on show with `offset_millis` applied: to the track's source where it takes
/// them, else as the LRC text the browser saves as a file.
async fn save_lyrics(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        offset_millis: i64,
    }
    let input: Input = body(request).await?;
    let (media_id, document) = match &*products.lyrics.current().borrow() {
        CurrentLyrics::Ready {
            media_id,
            content: Some(CurrentLyricsContent::Document { document, .. }),
            ..
        } => (media_id.clone(), document.clone()),
        _ => return Err(bad_request(localization::tr("No lyrics"))),
    };
    let saved = products
        .lyrics
        .save_current_to_source(media_id, input.offset_millis)
        .await;
    Ok(json_response(
        StatusCode::OK,
        if saved {
            json!({"saved": true})
        } else {
            json!({"saved": false, "text": rufin_core::lyrics::lyrics_to_lrc_text(&document, input.offset_millis)})
        },
    ))
}

async fn lyrics_events(State(products): State<ProductHandles>) -> Response<Body> {
    let stream = futures_util::stream::unfold(
        (products.lyrics.current(), products, true),
        |(mut current, products, first)| async move {
            if !first && current.changed().await.is_err() {
                return None;
            }
            let lyrics = current.borrow_and_update().clone();
            let value = lyrics_json(&products.lyrics, &lyrics, &products.settings.load().lyrics);
            Some((
                Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                    "event: lyrics\ndata: {value}\n\n"
                )))),
                (current, products, false),
            ))
        },
    );
    event_response(Body::new(StreamBody::new(stream)))
}

/// The Japanese dictionary's status as the browser's notices read it.
pub(super) fn dictionary_json(status: &rufin_core::lyrics::JapaneseDictionaryStatus) -> Value {
    use rufin_core::lyrics::JapaneseDictionaryStatus;
    json!(match status {
        JapaneseDictionaryStatus::Idle => "idle",
        JapaneseDictionaryStatus::Loading => "loading",
        JapaneseDictionaryStatus::Downloading => "downloading",
        JapaneseDictionaryStatus::Ready(_) => "ready",
        JapaneseDictionaryStatus::Failed => "failed",
        JapaneseDictionaryStatus::Private => "private",
    })
}

async fn retry_dictionary(State(products): State<ProductHandles>) -> StatusCode {
    products.lyrics.japanese_dictionary();
    StatusCode::NO_CONTENT
}

/// The lyrics on show for the browser. `current` is a copy: telling whether they can be saved
/// takes the lyrics owner's lock, which publishing holds while it waits for the watch.
pub(super) fn lyrics_json(
    handle: &rufin_core::lyrics::LyricsHandle,
    current: &CurrentLyrics,
    settings: &rufin_core::lyrics::Settings,
) -> Value {
    let mut value = match current {
        CurrentLyrics::Cleared => json!({"state":"empty"}),
        CurrentLyrics::Loading { .. } => json!({"state":"loading"}),
        CurrentLyrics::Ready { content, .. } => match content {
            Some(CurrentLyricsContent::Instrumental) => json!({"state":"instrumental"}),
            Some(CurrentLyricsContent::Document {
                document,
                prepared,
                subtitles,
                editing,
                ..
            }) => json!({
                "state": "ready",
                "editing": editing.map(|editing| json!({
                    "can_undo": editing.can_undo,
                    "can_redo": editing.can_redo,
                    "next_line": editing.next_line,
                    "text": rufin_core::lyrics::lyrics_to_lrc_text(document, 0),
                })),
                "subtitle": document.label,
                "subtitles": subtitles
                    .iter()
                    .map(|subtitle| json!({"label": subtitle.label, "language": subtitle.language}))
                    .collect::<Vec<_>>(),
                "document": {
                    "role": document.role,
                    "offset_millis": document.offset_millis,
                    "agents": document.agents,
                    "lines": document
                        .lines
                        .iter()
                        .zip(&prepared.lines)
                        .map(|(line, prepared)| lyrics_line_json(line, prepared, editing.is_some()))
                        .collect::<Vec<_>>(),
                },
            }),
            None => json!({"state":"empty"}),
        },
    };
    value["display"] = lyrics_display_json(&settings.preferences);
    if let CurrentLyrics::Loading { media_id } | CurrentLyrics::Ready { media_id, .. } = current {
        value["media_uri"] = json!(media_id.media_uri);
        value["run"] = json!(media_id.run.map(playback::RunId::get));
        value["writable"] = json!(handle.current_writable(media_id));
    }
    value
}

/// How the lyrics show, as the lyrics settings say.
pub(super) fn lyrics_display_json(preferences: &rufin_core::lyrics::UserPreferences) -> Value {
    let size = |size: Option<u16>| size.unwrap_or(rufin_core::lyrics::DEFAULT_LYRICS_FONT_SIZE);
    json!({
        "alignment": preferences.lyrics_alignment,
        "show_furigana": preferences.show_furigana,
        "show_romanization": preferences.show_romanization,
        "karaoke": preferences.karaoke_mode,
        "highlight_color": preferences.lyrics_highlight_color,
        "inactive_opacity": preferences.inactive_lyrics_opacity,
        "inactive_scale": preferences.inactive_lyrics_scale,
        "line_spacing": preferences.lyrics_line_spacing,
        "sidebar": {"font_family": preferences.lyrics_font_family, "font_size": size(preferences.lyrics_font_size)},
        "fullscreen": {"font_family": preferences.fullscreen_lyrics_font_family, "font_size": size(preferences.fullscreen_lyrics_font_size)},
    })
}

/// A line as the browser draws it: text positions are UTF-16 offsets into the text they
/// belong to, and each timing is a `KaraokeTiming` whose progress the browser follows. While
/// the lyrics are edited it has its `words` too.
fn lyrics_line_json(
    line: &rufin_core::lyrics::LyricsLine,
    prepared: &rufin_core::lyrics::PreparedLyricsLine,
    editing: bool,
) -> Value {
    json!({
        "text": line.text,
        "start_millis": line.start_millis,
        "time_text": line.start_millis.map(rufin_core::lyrics::lyrics_time_text),
        "words": editing.then(|| edited_words_json(line)),
        "reading": prepared.reading.as_deref().map(|reading| reading_json(&line.text, reading, None)),
        "pronunciation": prepared.pronunciation,
        "translation": prepared.translation,
        "cue_lines": line.cue_lines.iter().zip(&prepared.cue_lines).map(|(cue_line, prepared)| {
            let utf16 = |byte: usize| cue_line.text.get(..byte).map_or(0, |text| text.encode_utf16().count());
            json!({
                "text": cue_line.text,
                "agent_id": cue_line.agent_id,
                "cues": cue_line.cues.iter().map(|cue| json!({
                    "start": utf16(cue.byte_start),
                    "start_millis": cue.start_millis,
                })).collect::<Vec<_>>(),
                // The text in pieces that each highlight as one: split where cues and reading
                // segments start.
                "surface": prepared.surface.iter().map(|span| json!({
                    "start": utf16(span.range.start),
                    "end": utf16(span.range.end),
                    "timings": span.timings,
                })).collect::<Vec<_>>(),
                "reading": prepared.reading.as_deref().map(|reading| reading_json(&cue_line.text, reading, Some(prepared))),
            })
        }).collect::<Vec<_>>(),
    })
}

/// The words of a line as word timing goes through them, in the text of its first cue line
/// (else its own): those timed already, each with its time, then the words after them.
fn edited_words_json(line: &rufin_core::lyrics::LyricsLine) -> Vec<Value> {
    let cue_line = line.cue_lines.first();
    let text = cue_line.map_or(line.text.as_str(), |cue_line| cue_line.text.as_str());
    let utf16 = |byte: usize| {
        text.get(..byte)
            .map_or(0, |text| text.encode_utf16().count())
    };
    let word = |start: usize, end: usize, millis: Option<u64>| {
        json!({
            "start": utf16(start),
            "end": utf16(end),
            "text": text.get(start..end).unwrap_or_default(),
            "start_millis": millis,
            "time_text": millis.map(rufin_core::lyrics::lyrics_time_text),
        })
    };
    let cues = cue_line.map_or(&[][..], |cue_line| cue_line.cues.as_slice());
    let after = cues.last().map_or(0, |cue| cue.byte_end_exclusive);
    cues.iter()
        .map(|cue| {
            word(
                cue.byte_start,
                cue.byte_end_exclusive,
                Some(cue.start_millis),
            )
        })
        .chain(
            text.split_whitespace()
                .map(|piece| piece.as_ptr() as usize - text.as_ptr() as usize)
                .zip(text.split_whitespace())
                .filter(|(start, _)| *start >= after)
                .map(|(start, piece)| word(start, start + piece.len(), None)),
        )
        .collect()
}

fn reading_json(
    text: &str,
    reading: &rufin_core::lyrics::LyricsReading,
    timed: Option<&rufin_core::lyrics::PreparedCueLine>,
) -> Value {
    let utf16 = |byte: usize| {
        text.get(..byte)
            .map_or(0, |text| text.encode_utf16().count())
    };
    json!({
        "segments": reading.segments.iter().enumerate().map(|(index, segment)| json!({
            "surface": segment.surface,
            "furigana": segment.furigana,
            "timings": timed.and_then(|timed| timed.furigana.get(index)),
        })).collect::<Vec<_>>(),
        "romanization": reading.romanization,
        "words": reading.romanization_spans.iter().enumerate().map(|(index, word)| json!({
            "start": utf16(word.range.start),
            "end": utf16(word.range.end),
            "text": word.text,
            "spaced": word.spaced,
            "timings": timed.and_then(|timed| timed.romanization.get(index)),
        })).collect::<Vec<_>>(),
    })
}

pub(super) async fn reorder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        positions: Vec<usize>,
        before: Option<usize>,
        after: Option<usize>,
    }
    let input: Input = body(request).await?;
    let queue = products.playback.clone();
    crate::language::blocking(move || {
        queue.reorder(
            rufin_core::playback::QueueSelection::Positions(input.positions),
            queue_drop_target(input.before, input.after),
        )
    })
    .await
    .map_err(internal)?;
    Ok(accepted())
}

/// A cover is kept five minutes, then checked: its tag changes with its binding, size, the
/// online lookups allowed and every invalidation, so an unchanged one isn't sized or sent again.
const ARTWORK_CACHE: &str = "private, max-age=300";

async fn artwork(
    State(products): State<ProductHandles>,
    headers: hyper::HeaderMap,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let cancel = library::ReadCancellation::new();
    let binding = if let Some(picture) = parameters.get("picture") {
        Some(picture_binding(picture)?)
    } else if parameters.contains_key("genre") {
        let (source, _) = page::requested(&products, &parameters)?;
        let (source, _) = catalog::scope(&products, source.as_str(), None).await?;
        products
            .library
            .rows_of(
                &[library::Item::Genre(key(&parameters, "genre")?)],
                true,
                &cancel,
            )
            .await
            .map_err(internal)?
            .into_iter()
            .find_map(|row| match row {
                library::Row::Tag(row) if row.source_key == source => Some(row),
                _ => None,
            })
            .and_then(|row| {
                row.artwork_binding
                    .as_ref()
                    .map(std::slice::from_ref)
                    .unwrap_or(&row.representative_artwork)
                    .get(
                        parameters
                            .get("part")
                            .and_then(|part| part.parse::<usize>().ok())
                            .unwrap_or(0),
                    )
                    .cloned()
            })
    } else if parameters.contains_key("playlist") {
        products
            .library
            .playlists(
                &[key::<library::PlaylistKey>(&parameters, "playlist")?],
                &cancel,
            )
            .await
            .map_err(internal)?
            .into_iter()
            .next()
            .and_then(|row| row.artwork_binding)
    } else if parameters.contains_key("smart_playlist") {
        products
            .library
            .rows_of(
                &[library::Item::Smart(key(&parameters, "smart_playlist")?)],
                true,
                &cancel,
            )
            .await
            .map_err(internal)?
            .into_iter()
            .find_map(|row| match row {
                library::Row::Playlist(library::PlaylistListRow::SmartPlaylist(row)) => {
                    row.artwork_binding
                }
                _ => None,
            })
    } else {
        let uri = required(&parameters, "uri")?;
        products
            .library
            .artwork_bindings(&[uri.to_owned()], &cancel)
            .await
            .map_err(internal)?
            .into_iter()
            .next()
            .flatten()
    }
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "No cover image"))?;
    let external = products.settings.load().artwork_policy();
    let binding = rufin_core::artwork::ArtworkBinding::opaque(&binding);
    let size = parameters
        .get("size")
        .map(|value| value.parse::<u32>())
        .transpose()
        .map_err(bad_request)?
        .unwrap_or(256)
        .max(1);
    let flag = |name| parameters.get(name).is_some_and(|value| value == "true");
    let original = flag("original");
    // A cover that may play is read whole, and sent whole only when it is animated.
    let animated = flag("animated");
    let request = if original || animated {
        rufin_core::artwork::ArtworkRequest::original(binding, size)
    } else {
        rufin_core::artwork::ArtworkRequest::new(binding, size)
    }
    .with_external(external);
    let key = format!("{:?}", products.artwork.key(&request));
    let tag = crate::entity_tag(&[key.as_bytes(), &[u8::from(original), u8::from(animated)]]);
    if let Some(unchanged) = crate::not_modified(&headers, &tag, ARTWORK_CACHE) {
        return Ok(unchanged);
    }
    let (bytes, mime) = if original {
        let bytes = products
            .artwork
            .image_bytes(request)
            .await
            .map_err(internal)?
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "No cover image"))?;
        let mime = rufin_core::artwork::image_mime(&bytes)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "No cover image"))?;
        (bytes, mime)
    } else {
        let image = match products.artwork.load(request).finish().await {
            rufin_core::artwork::ArtworkOutcome::Ready(image) => image,
            rufin_core::artwork::ArtworkOutcome::Missing => {
                return Err(error(StatusCode::NOT_FOUND, "No cover image"));
            }
            rufin_core::artwork::ArtworkOutcome::Failed(message) => return Err(internal(message)),
        };
        let playing = image
            .animation_bytes()
            .filter(|_| animated)
            .and_then(|bytes| Some((bytes.to_vec(), rufin_core::artwork::image_mime(bytes)?)));
        match playing {
            Some(playing) => playing,
            None => {
                let bytes = crate::language::blocking(move || {
                    image.pixels().resized_to_cover(size)?.encode()
                })
                .await
                .map_err(internal)?
                .map_err(internal)?;
                let mime = rufin_core::artwork::image_mime(&bytes)
                    .ok_or_else(|| internal("cover encoding has no image type"))?;
                (bytes, mime)
            }
        }
    };
    Ok(Response::builder()
        .header("content-type", mime)
        .header("cache-control", ARTWORK_CACHE)
        .header("etag", tag)
        .body(Body::from(bytes))
        .expect("image headers"))
}

/// Where a mix's `mode` (replace, next or append) queues it.
pub(super) fn mix_placement(mode: &str) -> Result<rufin_core::playback::QueuePlacement, Error> {
    Ok(match mode {
        "replace" => rufin_core::playback::QueuePlacement::Now,
        "next" => rufin_core::playback::QueuePlacement::Next,
        "append" => rufin_core::playback::QueuePlacement::Last,
        _ => return Err(bad_request("Queue mode must be replace, append or next")),
    })
}
