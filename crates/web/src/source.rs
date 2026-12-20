use super::*;
use rufin_core::source::authorization::SourceAuthorizationMethod;
use sources::SourceSetup;

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route(
            "/api/sources",
            get(list).post(add).patch(update).delete(forget),
        )
        .route("/api/downloads", post(download).delete(download))
        .route("/api/downloads/quality", post(download_quality))
        .route("/api/downloads/folder", post(download_folder))
        .route("/api/stream/quality", post(stream_quality))
        .route("/api/sources/progress", get(progress))
        .route("/api/sources/events", get(events))
        .route("/api/sources/local", post(add))
        .route(
            "/api/sources/local/folders",
            axum::routing::delete(remove_folder),
        )
        .route("/api/sources/found", get(found))
        .route("/api/sources/drives", get(drives))
        .route("/api/sources/plugins", get(plugin_sources))
        .route("/api/sources/local/browse", get(browse))
        .route("/api/sources/select", post(select))
        .route("/api/sources/library", post(select_library))
        .route("/api/sources/tag-writes", post(tag_writes))
        .route("/api/sources/write-stored-tags", post(write_stored_tags))
        .route("/api/sources/half-stars", post(half_stars))
        .route("/api/sources/offline", post(offline))
        .route("/api/sources/edit", get(editable))
        .route(
            "/api/sources/local-access",
            get(local_access).put(save_local_access),
        )
        .route(
            "/api/sources/local-access/status",
            post(local_access_status),
        )
        .route("/api/sources/local-access/guess", post(guess_server_folder))
        .route("/api/sources/refresh", post(select))
        .route("/api/sources/finish-setup", post(finish_setup))
        .route(
            "/api/downloads/cache-settings",
            get(cache_settings).post(cache_settings),
        )
        .route(
            "/api/downloads/clear-artwork-cache",
            post(clear_artwork_cache),
        )
        .route(
            "/api/downloads/clear-lyrics-cache",
            post(clear_lyrics_cache),
        )
        .route("/api/sources/login/plex", post(plex_login))
        .route("/api/sources/login/emby", post(emby_login))
        .route("/api/sources/login/jellyfin", post(jellyfin_login))
        .route("/api/sources/login/nextcloud", post(nextcloud_login))
        .route("/api/sources/smb/shares", post(smb_shares))
        .route("/api/sources/plex/profiles", post(plex_profiles))
        .route("/api/sources/plex/logins", get(plex_logins))
        .route("/api/sources/plex/servers", post(plex_servers))
        .route(
            "/api/integrations/files",
            get(file_integrations)
                .post(add_file_integration)
                .patch(update_file_integration)
                .delete(remove_file_integration),
        )
        .route(
            "/api/integrations/files/status",
            get(file_integrations_status),
        )
        .route("/api/integrations/files/edit", get(edit_file_integration))
}

/// Downloads the tracks of the media posted, or deletes their downloads.
async fn download(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let remove = request.method() == hyper::Method::DELETE;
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
    let reply = if remove {
        products.source.remove_download_selection(selection)
    } else {
        products.source.download_selection(selection)
    };
    reply.recv().await.map_err(internal)?.map_err(internal)?;
    Ok(accepted())
}

/// A download or stream quality as its control shows it: the quality and which of its parts it
/// offers.
pub(super) fn quality_view(quality: sources::AudioQuality) -> Value {
    use rufin_core::downloads::{audio_quality_shows_bitrate, audio_quality_shows_channels};
    json!({"value":quality,"bitrate":audio_quality_shows_bitrate(quality),"channels":audio_quality_shows_channels(quality)})
}

/// A whole quality, or one change to the saved one, so edits sent one after another hold.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum QualityEdit {
    Quality(sources::AudioQuality),
    Codec(Option<library::AudioCodec>),
    BitrateKbps(u32),
    Channels(library::AudioChannels),
}

impl QualityEdit {
    fn apply(self, saved: sources::AudioQuality) -> sources::AudioQuality {
        use rufin_core::downloads::{
            audio_quality_with_bitrate, audio_quality_with_channels, audio_quality_with_codec,
        };
        match self {
            Self::Quality(quality) => quality,
            Self::Codec(codec) => audio_quality_with_codec(saved, codec),
            Self::BitrateKbps(kbps) => audio_quality_with_bitrate(saved, kbps),
            Self::Channels(channels) => audio_quality_with_channels(saved, channels),
        }
    }
}

async fn download_quality(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: sources::SourceId,
        edit: QualityEdit,
    }
    let input: Input = body(request).await?;
    let mut quality = sources::AudioQuality::Original;
    let edit = |ui: &mut rufin_core::settings::Settings| {
        let saved = ui.download_settings(&input.source).quality;
        quality = input.edit.apply(saved);
        ui.set_download_quality(input.source.clone(), quality);
        Ok(())
    };
    let settings = &products.settings;
    settings.update_preferences(edit).map_err(bad_request)?;
    Ok(json_response(
        StatusCode::ACCEPTED,
        json!({"accepted":true,"quality":quality,"download_quality":quality_view(quality)}),
    ))
}

/// Where a source's downloads go, as Preferences' Download Folder sets it.
async fn download_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: sources::SourceId,
        directory: Option<rufin_core::downloads::DownloadDirectory>,
    }
    let input: Input = body(request).await?;
    if input
        .directory
        .as_ref()
        .and_then(rufin_core::downloads::DownloadDirectory::native)
        .is_some_and(|path| !path.is_absolute())
    {
        return Err(bad_request("The download folder must be an absolute path"));
    }
    let directory = input.directory.clone();
    products
        .settings
        .update_preferences(|ui| {
            ui.set_download_location(input.source.clone(), input.directory);
            Ok(())
        })
        .map_err(bad_request)?;
    Ok(json_response(
        StatusCode::OK,
        json!({"directory": directory}),
    ))
}

/// The quality streams are asked for.
async fn stream_quality(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        edit: QualityEdit,
    }
    let input: Input = body(request).await?;
    let mut quality = sources::AudioQuality::Original;
    let edit = |ui: &mut rufin_core::settings::Settings| {
        quality = input.edit.apply(ui.playback.stream_quality);
        ui.playback.stream_quality = quality;
        Ok(())
    };
    let settings = &products.settings;
    settings.update_preferences(edit).map_err(bad_request)?;
    Ok(json_response(
        StatusCode::ACCEPTED,
        json!({"accepted":true,"stream_quality":quality_view(quality)}),
    ))
}

async fn file_integrations(
    State(products): State<ProductHandles>,
) -> axum::Json<Vec<rufin_core::source::FileIntegration>> {
    axum::Json(products.source.file_integrations())
}

/// The Remote folders status lines, worded by the host's catalog.
async fn file_integrations_status(
    State(products): State<ProductHandles>,
) -> axum::Json<serde_json::Value> {
    let connections = products.source.file_integrations();
    let count = |kind: &str, plugin: Option<&str>| {
        localization::folder_count_text(
            connections
                .iter()
                .filter(|connection| {
                    connection.kind == kind && connection.plugin.as_deref() == plugin
                })
                .count() as u64,
        )
    };
    let installed = products.plugins.drive_rows().into_iter().map(|row| row.id);
    let drives: serde_json::Map<_, _> = (connections.iter())
        .filter_map(|connection| connection.plugin.clone())
        .chain(installed)
        .map(|plugin| {
            let count = count("plugin", Some(&plugin));
            (plugin, json!(count))
        })
        .collect();
    axum::Json(
        json!({"webdav": count("webdav", None), "smb": count("smb", None), "drives": drives}),
    )
}

async fn add_file_integration(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let id = completion(
        products
            .source
            .configure_file_integration(body(request).await?),
    )
    .await?;
    Ok(json_response(StatusCode::OK, json!({"id": id})))
}

async fn update_file_integration(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    completion(
        products
            .source
            .update_file_integration(body(request).await?),
    )
    .await?;
    Ok(accepted())
}

async fn remove_file_integration(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: sources::SourceId,
    }
    let input: Input = body(request).await?;
    products
        .source
        .remove_file_integration(input.id)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"removed":true})))
}

async fn edit_file_integration(
    State(products): State<ProductHandles>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let id = query
        .get("id")
        .ok_or_else(|| bad_request("id is required"))?;
    let preset = products
        .source
        .editable(sources::SourceId::new(id))
        .map_err(bad_request)?
        .ok_or_else(|| bad_request("Connection not found"))?;
    Ok(json_response(StatusCode::OK, json!(preset)))
}

async fn list(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    let configured = source.list_sources();
    let selected = source.selected_library();
    let application = products.settings.application_preferences();
    Ok(json_response(
        StatusCode::OK,
        json!({
            "selected": configured.selected_source_id,
            "library": selected.as_ref().and_then(|source|source.music_folder_object_id.clone()),
            "libraries": selected.as_ref().map(|source|source.music_folders.iter().map(|folder|json!({"id":folder.object_id,"name":folder.name})).collect::<Vec<_>>()).unwrap_or_default(),
            "unavailable_folders": configured.local_folders.iter().filter(|folder|folder.unavailable).map(|folder|&folder.location).collect::<Vec<_>>(),
            "sources": configured.sources.iter().map(|s| json!({"id":s.id,"name":s.name,"kind":s.kind,"unreachable":s.unreachable,"owns_playlists":s.owns_playlists,"supports_playlist_public":s.supports_playlist_public,"smart_playlists":s.smart_playlists,"quality":products.settings.download_settings(s.id.clone()).quality,"download_quality":quality_view(products.settings.download_settings(s.id.clone()).quality)})).collect::<Vec<_>>(),
            "offline": configured.offline,
            "ratings": json!({"half_stars":application.half_stars,"tag_writes":{"enabled":application.write_tags,"texts":rufin_core::runtime::source::tag_writes_texts(configured.ratings_waiting),"stored_subtitle":rufin_core::runtime::source::stored_tags_subtitle(configured.stored_tags_run)}}),
        }),
    ))
}

/// Selects the source unless it is the selected one already.
pub(super) async fn ensure_selected(
    products: &ProductHandles,
    source: sources::SourceId,
) -> Result<sources::SourceId, Error> {
    match products
        .source
        .selected_library()
        .filter(|selected| selected.source_id == source)
    {
        Some(selected) => Ok(selected.source_id),
        None => products
            .source
            .select_source(source)
            .await
            .map_err(bad_request),
    }
}

pub(super) async fn select_library(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: sources::SourceId,
        library: Option<String>,
    }
    let input: Input = body(request).await?;
    let selected = ensure_selected(&products, input.source).await?;
    completion(products.source.set_music_folder(selected, input.library)).await?;
    Ok(accepted())
}

#[derive(Deserialize)]
struct Switch {
    enabled: bool,
}

/// Sets whether ratings and measured loudness are written into their files as they change.
/// The sources are published again once they are.
async fn tag_writes(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: Switch = body(request).await?;
    products.source.set_tag_writes(input.enabled);
    Ok(accepted())
}

/// Writes the ratings and measured loudness Rufin holds into their files.
async fn write_stored_tags(State(products): State<ProductHandles>) -> Response<Body> {
    products.source.write_stored_tags();
    accepted()
}

/// Sets whether sources that keep whole stars rate in half stars too. The sources are
/// published again once they do.
async fn half_stars(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: Switch = body(request).await?;
    products.source.set_half_stars(input.enabled);
    Ok(accepted())
}

async fn offline(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: Switch = body(request).await?;
    products
        .source
        .set_offline_shown(input.enabled)
        .map_err(bad_request)?;
    Ok(accepted())
}

async fn editable(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let id = sources::SourceId::new(required(&parameters, "id")?);
    let configuration = products
        .source
        .configuration(&id)
        .ok_or_else(|| bad_request("Source not found"))?;
    if let sources::EditableSource::Local {
        roots,
        excluded_folders,
        ..
    } = configuration.editable().map_err(bad_request)?
    {
        // The folders chosen on the device itself list beside the paths; an excluded folder
        // in one of them is named by where that folder is.
        let folders = products.source.list_sources().local_folders;
        let titles = excluded_folders
            .iter()
            .map(|folder| {
                rufin_core::runtime::source::excluded_folder_title(
                    folders.clone(),
                    folder.to_string_lossy().into_owned(),
                )
            })
            .collect::<Vec<_>>();
        let device = folders
            .iter()
            .filter(|folder| folder.root.contains("://"))
            .map(|folder| json!({"path":folder.path,"name":folder.name,"location":folder.location,"unavailable":folder.unavailable}))
            .collect::<Vec<_>>();
        return Ok(json_response(
            StatusCode::OK,
            json!({"id":id,"kind":"local","roots":roots,"excluded_folders":excluded_folders,"excluded_titles":titles,"device_folders":device}),
        ));
    }
    let preset = products
        .source
        .editable(id.clone())
        .map_err(bad_request)?
        .ok_or_else(|| bad_request("Source not found"))?;
    Ok(json_response(
        StatusCode::OK,
        json!({"id":id,"kind":preset.source.kind,"preset":preset}),
    ))
}

/// What a source's folder pairs hold, with the counts worded as the app words them: each
/// pair's and each offered server folder's tracks, and the line a saved mapping shows.
fn local_access_view(status: rufin_core::runtime::source::LocalAccessStatus) -> Value {
    let tracks = |count: usize| localization::track_count_text(count as u64);
    let saved = rufin_core::settings::presentation::local_access_saved_text(status.clone());
    json!({
        "total_track_count": status.total_track_count,
        "matched_track_count": status.matched_track_count,
        "saved_text": saved,
        "pairs": status.pairs.iter().map(|pair| {
            let mut value = json!(pair);
            value["track_text"] = json!(tracks(pair.track_count));
            value
        }).collect::<Vec<_>>(),
        "server_folders": status.server_folders.iter().map(|folder| {
            json!({"path": folder.path, "track_count": folder.track_count, "track_text": tracks(folder.track_count)})
        }).collect::<Vec<_>>(),
    })
}

/// A Local File Access failure as the app shows it: the core words it for the person.
fn local_access_error(error: sources::SourceError) -> Error {
    match error {
        sources::SourceError::Other(message) => bad_request(message),
        error => bad_request(error),
    }
}

/// A server source's saved folder pairs and what they hold.
async fn local_access(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let id = sources::SourceId::new(required(&parameters, "id")?);
    let pairs = (products.source.list_sources().local_access.into_iter())
        .find(|summary| summary.source_id == id)
        .map(|summary| summary.pairs)
        .unwrap_or_default();
    let status = products
        .source
        .local_access_status(id, None)
        .await
        .map_err(local_access_error)?;
    Ok(json_response(
        StatusCode::OK,
        json!({"pairs": pairs, "status": local_access_view(status)}),
    ))
}

#[derive(Deserialize)]
struct LocalAccessDraft {
    id: sources::SourceId,
    #[serde(default)]
    pairs: Vec<rufin_core::runtime::source::LocalFolderPair>,
    /// The track that asked for local access, which the pairs must find.
    sample_source_path: Option<String>,
}

/// What a draft of folder pairs would hold.
async fn local_access_status(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: LocalAccessDraft = body(request).await?;
    let status = products
        .source
        .local_access_status(input.id, Some(input.pairs))
        .await
        .map_err(local_access_error)?;
    Ok(json_response(StatusCode::OK, local_access_view(status)))
}

/// The server folder a folder picked on this machine holds, guessed from a few tracks.
async fn guess_server_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        #[serde(flatten)]
        draft: LocalAccessDraft,
        local_folder: String,
    }
    let input: Input = body(request).await?;
    let folder = products
        .source
        .guess_server_folder(
            input.draft.id,
            input.local_folder,
            input.draft.pairs,
            input.draft.sample_source_path,
        )
        .await
        .map_err(local_access_error)?;
    Ok(json_response(
        StatusCode::OK,
        json!({"server_folder": folder}),
    ))
}

/// Saves a source's folder pairs; none clears its mapping.
async fn save_local_access(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: LocalAccessDraft = body(request).await?;
    products
        .source
        .save_local_access(input.id, input.pairs, input.sample_source_path)
        .await
        .map_err(bad_request)?;
    Ok(accepted())
}

async fn progress(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    Ok(json_response(
        StatusCode::OK,
        serde_json::to_value(&*source.operation().borrow()).map_err(internal)?,
    ))
}

async fn events(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    let stream = futures_util::stream::unfold(
        (source.operation(), true),
        |(mut operation, first)| async move {
            if !first && operation.changed().await.is_err() {
                return None;
            }
            let value = serde_json::to_value(&*operation.borrow_and_update())
                .expect("source operation serialization");
            Some((
                Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                    "event: source\ndata: {value}\n\n"
                )))),
                (operation, false),
            ))
        },
    );
    Ok(event_response(Body::new(StreamBody::new(stream))))
}

async fn add(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let path = request.uri().path().to_owned();
    let source = &products.source;
    let setup = if path.ends_with("/local") {
        #[derive(Deserialize)]
        struct Input {
            paths: Vec<PathBuf>,
        }
        SourceSetup::Local {
            roots: body::<Input>(request).await?.paths,
        }
    } else {
        body::<SourceSetup>(request).await?
    };
    let selected = completion(source.configure_source(setup)).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"id":selected.source_id}),
    ))
}

/// Takes one folder out of the Local source.
async fn remove_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        path: String,
    }
    let input: Input = body(request).await?;
    completion(products.source.remove_local_folder(input.path)).await?;
    Ok(accepted())
}

async fn update(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    completion(source.update_source(body(request).await?)).await?;
    Ok(json_response(StatusCode::OK, json!({"updated":true})))
}

pub(super) async fn select(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let path = request.uri().path().to_owned();
    let source = &products.source;
    let input: Identifier = body(request).await?;
    if input.id.is_empty() {
        return Err(bad_request("id is required"));
    }
    let id = sources::SourceId::new(input.id);
    if path.ends_with("/refresh") {
        source
            .refresh_source(id, false)
            .await
            .map_err(bad_request)?;
        Ok(json_response(StatusCode::OK, json!({"refreshed":true})))
    } else {
        let selected = source.select_source(id).await.map_err(bad_request)?;
        Ok(json_response(StatusCode::OK, json!({"id":selected})))
    }
}

/// The first run's dialog closed: what it kept from going online starts.
async fn finish_setup(State(products): State<ProductHandles>) -> Response<Body> {
    products.source.finish_setup();
    accepted()
}

async fn cache_settings(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        artwork: bool,
        lyrics: bool,
        sort_tags: bool,
    }
    if request.method() == hyper::Method::POST {
        let input: Input = body(request).await?;
        products
            .settings
            .update_preferences(|settings| {
                settings.application.download_artwork_automatically = input.artwork;
                settings.application.download_lyrics_automatically = input.lyrics;
                settings.application.use_sort_tags = input.sort_tags;
                Ok(())
            })
            .map_err(bad_request)?;
    }
    let settings = products.settings.load();
    Ok(json_response(
        StatusCode::OK,
        json!({
            "artwork": settings.application.download_artwork_automatically,
            "lyrics": settings.application.download_lyrics_automatically,
            "sort_tags": settings.application.use_sort_tags,
        }),
    ))
}

async fn clear_artwork_cache(
    State(products): State<ProductHandles>,
) -> Result<Response<Body>, Error> {
    products
        .clear_cached_data(rufin_core::runtime::CacheKind::Artwork)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"cleared": true})))
}

async fn clear_lyrics_cache(
    State(products): State<ProductHandles>,
) -> Result<Response<Body>, Error> {
    products
        .clear_cached_data(rufin_core::runtime::CacheKind::Lyrics)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"cleared": true})))
}

async fn forget(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: sources::SourceId,
    }
    let input: Input = body(request).await?;
    products
        .source
        .forget_source(input.id)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"removed":true})))
}

async fn plex_login(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    Ok(login_response(source.login(
        SourceAuthorizationMethod::Plex {
            method: body(request).await?,
        },
    )))
}

async fn emby_login(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    Ok(login_response(source.login(
        SourceAuthorizationMethod::Emby {
            method: body(request).await?,
        },
    )))
}

async fn jellyfin_login(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    #[derive(Deserialize)]
    struct Input {
        server_url: String,
        #[serde(default)]
        trust_invalid_cert: bool,
    }
    let input: Input = body(request).await?;
    Ok(login_response(source.login(
        SourceAuthorizationMethod::Jellyfin {
            url: input.server_url,
            trust_invalid_cert: input.trust_invalid_cert,
        },
    )))
}

async fn nextcloud_login(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    let input: Files = body(request).await?;
    Ok(login_response(source.login(
        SourceAuthorizationMethod::Nextcloud {
            settings: input.settings,
            credentials: input.credentials,
        },
    )))
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: Option<String>,
    /// Lists the folder's files as well, for picking one.
    #[serde(default)]
    files: bool,
}

/// The folders in a folder of this machine, for a page to pick a local source's folders from, as
/// the system's folder dialog does for the app: without a path, where the music folder is. Each
/// says whether Rufin can read it, so a folder a container can't read shows as such.
async fn browse(Query(query): Query<BrowseQuery>) -> Result<Response<Body>, Error> {
    let folder = match query.path.filter(|path| !path.is_empty()) {
        Some(path) if std::path::Path::new(&path).is_absolute() => std::path::PathBuf::from(path),
        Some(_) => return Err(bad_request("The folder needs an absolute path")),
        // The music folder, else the home it would be in, else the root.
        None => rufin_core::runtime::source::music_folder()
            .and_then(|(folder, readable)| {
                if readable {
                    Some(folder)
                } else {
                    folder.parent().map(std::path::Path::to_path_buf)
                }
            })
            .unwrap_or_else(|| std::path::PathBuf::from("/")),
    };
    let (listed, with_files) = (folder.clone(), query.files);
    let listing = crate::language::blocking(move || {
        let entries = std::fs::read_dir(&listed).ok()?;
        let shown = entries
            .filter_map(Result::ok)
            .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        let mut files = shown
            .iter()
            .filter(|path| with_files && path.is_file())
            .filter_map(|path| {
                Some((
                    path.file_name()?.to_string_lossy().into_owned(),
                    path.clone(),
                ))
            })
            .collect::<Vec<_>>();
        files.sort_by_key(|(name, _)| name.to_lowercase());
        let mut folders = shown
            .into_iter()
            .filter(|path| path.is_dir())
            .map(|path| {
                let readable = std::fs::read_dir(&path).is_ok();
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (name, path, readable)
            })
            .collect::<Vec<_>>();
        folders.sort_by_key(|(name, _, _)| name.to_lowercase());
        Some((folders, files))
    })
    .await
    .map_err(internal)?;
    let (folders, files) = listing.clone().unwrap_or_default();
    Ok(json_response(
        StatusCode::OK,
        json!({
            "path": folder,
            "parent": folder.parent(),
            "readable": listing.is_some(),
            "folders": folders.into_iter().map(|(name, path, readable)| {
                json!({"name": name, "path": path, "readable": readable})
            }).collect::<Vec<_>>(),
            "files": files.into_iter().map(|(name, path)| json!({"name": name, "path": path})).collect::<Vec<_>>(),
        }),
    ))
}

/// What the source list offers before any typing: this machine's music folder, when Rufin can
/// read it, and the servers on its network.
async fn found(State(products): State<ProductHandles>) -> Response<Body> {
    let servers = products.source.find_servers().await;
    let folder = rufin_core::runtime::source::music_folder()
        .filter(|(_, readable)| *readable)
        .map(|(folder, _)| folder);
    json_response(
        StatusCode::OK,
        json!({"music_folder": folder, "servers": servers}),
    )
}

/// The drives plugins add, which hold file connections.
async fn drives(State(products): State<ProductHandles>) -> Response<Body> {
    plugin_rows(products.plugins.drive_rows())
}

/// The drives and music services plugins add, which Add Source offers beside its own kinds.
async fn plugin_sources(State(products): State<ProductHandles>) -> Response<Body> {
    plugin_rows(products.plugins.source_rows())
}

fn plugin_rows(rows: Vec<rufin_core::plugins::ProviderRow>) -> Response<Body> {
    let rows = (rows.into_iter())
        .map(|row| json!({"plugin": row.id, "title": row.title, "subtitle": row.subtitle}))
        .collect::<Vec<_>>();
    json_response(StatusCode::OK, json!(rows))
}

async fn smb_shares(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    let input: Files = body(request).await?;
    let shares = source
        .smb_shares(input.settings, input.credentials)
        .await
        .map_err(bad_request)?;
    let shares = shares
        .into_iter()
        .map(|share| (share.title, share.address.unwrap_or_default()))
        .collect::<Vec<_>>();
    Ok(json_response(StatusCode::OK, json!({"shares":shares})))
}

async fn plex_profiles(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    #[derive(Deserialize)]
    struct Input {
        login: sources::PlexLogin,
    }
    let (login, profiles) =
        completion(source.plex_profiles(body::<Input>(request).await?.login)).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"login":login,"profiles":profiles}),
    ))
}

async fn plex_logins(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    let logins = completion(source.plex_saved_logins()).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"logins":logins.into_iter().map(|(name, login)| json!({"name":name,"login":login})).collect::<Vec<_>>()}),
    ))
}

async fn plex_servers(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    let source = &products.source;
    #[derive(Deserialize)]
    struct Input {
        login: sources::PlexLogin,
        profile: sources::PlexProfile,
        pin: Option<String>,
        #[serde(default)]
        lan: Vec<sources::DiscoveredServer>,
    }
    let input: Input = body(request).await?;
    let (login, servers) =
        completion(source.plex_servers(input.login, input.profile, input.pin, input.lan)).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"login":login,"servers":servers}),
    ))
}

#[derive(Deserialize)]
struct Files {
    settings: sources::FileSourceSettings,
    credentials: sources::FileCredentials,
}

fn login_response<T: serde::Serialize + Send + 'static>(
    receiver: async_channel::Receiver<Result<T, String>>,
) -> Response<Body> {
    let stream = futures_util::stream::unfold(receiver, |receiver| async move {
        let event = receiver.recv().await.ok()?;
        let value = match event {
            Ok(event) => serde_json::to_value(event)
                .unwrap_or_else(|error| json!({"error":error.to_string()})),
            Err(error) => json!({"error":error}),
        };
        Some((
            Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                "event: login\ndata: {value}\n\n"
            )))),
            receiver,
        ))
    });
    event_response(Body::new(StreamBody::new(stream)))
}
