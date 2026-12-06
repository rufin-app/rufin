use super::*;
use library::{PlaylistEntryKey, PlaylistKey};

/// The tracks a playlist add or a delete takes: `uris`, or the selected rows of a page or all
/// it lists, as a queue of that page takes them.
pub(super) async fn media_selection(
    products: &ProductHandles,
    uris: Vec<String>,
    page: Option<page::PageToken>,
    ranges: Option<Vec<std::ops::Range<usize>>>,
) -> Result<library::MemberSelection, Error> {
    let Some(page) = page else {
        return Ok(library::MemberSelection::Uris(uris.into()));
    };
    let selection = page::selection(products, page, ranges).await?;
    selection.ok_or_else(|| bad_request("Nothing to add here"))
}

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route(
            "/api/playlists/source-settings",
            get(source_file_settings).patch(source_file_update),
        )
        .route("/api/playlists/import", post(import_file))
        .route("/api/playlists/export", post(export_file))
        .route(
            "/api/playlists/remove-unavailable",
            post(remove_unavailable),
        )
        .route("/api/playlists/public", get(public))
        .route("/api/playlists/entries/restore", post(restore_entries))
        .route(
            "/api/playlists/draft",
            get(draft_changed)
                .post(open_draft)
                .patch(change_draft)
                .put(save_draft)
                .delete(discard_draft),
        )
        .route(
            "/api/playlists/picture",
            get(picture).post(regenerate_picture),
        )
        .route("/api/playlists/destinations", get(destinations))
        .route(
            "/api/playlist-folders",
            post(create_folder)
                .patch(rename_folder)
                .delete(delete_folder),
        )
        .route(
            "/api/playlist-folders/members",
            post(add_to_folder).delete(remove_from_folder),
        )
        .route("/api/playlist-folders/choices", post(folder_choices))
        .route(
            "/api/playlists/file",
            get(file_settings).post(file_action).patch(file_update),
        )
}

/// Creates a playlist folder named `name` that holds `members`, as a drop of playlists on
/// another playlist does.
async fn create_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        name: String,
        members: Vec<library::PlaylistFolderMember>,
    }
    let input: Input = body(request).await?;
    let folder = rufin_core::playlists::create_playlist_folder(&products.source, input.name)
        .await
        .map_err(bad_request)?;
    rufin_core::playlists::add_to_playlist_folder(&products.source, input.members, folder)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"key":folder})))
}

/// Puts `members` in the playlist folder `folder`, as a drop of playlists on a folder does.
async fn add_to_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        folder: library::PlaylistFolderKey,
        members: Vec<library::PlaylistFolderMember>,
    }
    let input: Input = body(request).await?;
    rufin_core::playlists::add_to_playlist_folder(&products.source, input.members, input.folder)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

/// Takes `members` out of the playlist folder `folder`, or out of every folder that holds them.
async fn remove_from_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        folder: Option<library::PlaylistFolderKey>,
        members: Vec<library::PlaylistFolderMember>,
    }
    let input: Input = body(request).await?;
    rufin_core::playlists::remove_from_playlist_folder(
        &products.source,
        input.members,
        input.folder,
    )
    .await
    .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

async fn rename_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        key: library::PlaylistFolderKey,
        name: String,
    }
    let input: Input = body(request).await?;
    rufin_core::playlists::rename_playlist_folder(&products.source, input.key, input.name)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

async fn delete_folder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        key: library::PlaylistFolderKey,
    }
    let input: Input = body(request).await?;
    rufin_core::playlists::delete_playlist_folder(&products.source, input.key)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

/// The folders `members` can go into whose names hold `q`, as Add to folder lists them.
async fn folder_choices(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        q: String,
        members: Vec<library::PlaylistFolderMember>,
    }
    let input: Input = body(request).await?;
    let folders = products
        .library
        .playlist_folder_choices(&input.q, &input.members)
        .into_iter()
        .map(|(key, name)| json!({"key":key,"name":name}))
        .collect::<Vec<_>>();
    Ok(json_response(StatusCode::OK, json!({"folders":folders})))
}

/// The playlists tracks can be added to whose names hold `q`, as the playlist list orders
/// them: `source`'s and Rufin's own. `limit` of them from `offset`, and how many there are.
async fn destinations(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let source = match parameters.get("source").filter(|source| !source.is_empty()) {
        Some(source) => Some(catalog::scope(&products, source, None).await?.0),
        None => None,
    };
    let offset = number(&parameters, "offset", 0)?;
    let limit = number(&parameters, "limit", 100)?;
    let filter = parameters.get("q").map_or("", String::as_str);
    let (count, rows) = products
        .library
        .playlist_destinations(
            source,
            filter,
            offset..offset.saturating_add(limit),
            &library::ReadCancellation::new(),
        )
        .await
        .map_err(internal)?;
    let playlists = rows
        .iter()
        .map(|row| json!({"id":row.playlist_key,"name":row.name}))
        .collect::<Vec<_>>();
    Ok(json_response(
        StatusCode::OK,
        json!({"count":count,"playlists":playlists}),
    ))
}

async fn remove_unavailable(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let removed = completion(rufin_core::playlists::remove_unavailable_tracks(
        &products.source,
        key(&parameters, "id")?,
    ))
    .await?;
    Ok(json_response(StatusCode::OK, json!({"removed": removed})))
}

async fn source_file_settings(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let source = parameters
        .get("source")
        .ok_or_else(|| bad_request("Missing source"))?;
    let enabled = completion(rufin_core::playlist_files::source_auto_save(
        &products.source,
        sources::SourceId::new(source.clone()),
    ))
    .await?;
    Ok(json_response(StatusCode::OK, json!({"auto_save":enabled})))
}

async fn source_file_update(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        source: sources::SourceId,
        auto_save: bool,
    }
    let input: Input = body(request).await?;
    completion(rufin_core::playlist_files::set_source_auto_save(
        &products.source,
        input.source,
        input.auto_save,
    ))
    .await?;
    Ok(json_response(StatusCode::OK, json!({"changed":true})))
}

async fn public(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let public = completion(rufin_core::playlists::playlist_public(
        &products.source,
        key(&parameters, "id")?,
    ))
    .await?;
    Ok(json_response(StatusCode::OK, json!({"public": public})))
}

/// The pictures Edit shows for a playlist: `chosen`, the one a person chose for it, and
/// `automatic`, the one it has without, each as a station lists its picture, or null; and
/// whether its picture can change.
async fn picture(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let editing = completion(rufin_core::playlists::playlist_artwork_editing(
        &products.source,
        key(&parameters, "id")?,
    ))
    .await?;
    Ok(pictures(&products, &editing))
}

/// The pictures Edit shows: the one chosen for a playlist, the one it has without, and whether
/// its picture can change.
pub(super) fn pictures(
    products: &ProductHandles,
    editing: &rufin_core::playlists::PlaylistArtworkEditing,
) -> Response<Body> {
    let shown = |binding: Option<&Vec<u8>>| {
        binding.map(|binding| {
            json!({
                "picture":media::picture(binding),
                "artwork_previews":artwork_previews(products, [binding]),
            })
        })
    };
    json_response(
        StatusCode::OK,
        json!({"chosen":shown(editing.binding.as_ref()),"automatic":shown(editing.automatic_binding.as_ref()),"writable":editing.writable}),
    )
}

/// A picture made anew from the playlist's tracks, as the image; nothing when it has none to
/// make it from.
async fn regenerate_picture(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    made_picture(
        completion(rufin_core::playlists::regenerate_playlist_artwork(
            &products.source,
            key(&parameters, "id")?,
        ))
        .await?,
    )
}

/// A picture Regenerate made, as the image, or 204 when there was nothing to make it from.
pub(super) fn made_picture(
    image: Option<Arc<sources::ImageBytes>>,
) -> Result<Response<Body>, Error> {
    let Some(image) = image else {
        return Ok(Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .expect("empty response"));
    };
    Ok(Response::builder()
        .header(
            "content-type",
            image
                .content_type
                .as_deref()
                .unwrap_or("application/octet-stream"),
        )
        .body(Body::from(image.bytes.clone()))
        .expect("image headers"))
}

async fn file_settings(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let settings = completion(rufin_core::playlist_files::settings(
        &products.source,
        key(&parameters, "id")?,
    ))
    .await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"link":settings.link,"display_path":settings.display_path,"source_auto_save":settings.source_auto_save,"can_link":settings.can_link}),
    ))
}

async fn file_update(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        name: String,
        auto_refresh: bool,
        auto_save: Option<bool>,
        path_mode: library::PlaylistPathMode,
    }
    let input: Input = body(request).await?;
    completion(rufin_core::playlist_files::update(
        &products.source,
        input.id,
        input.auto_refresh,
        input.auto_save,
        input.path_mode,
    ))
    .await?;
    rufin_core::playlists::update_playlist(
        &products.source,
        input.id,
        Some(input.name),
        None,
        None,
    )
    .await
    .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"changed":true})))
}

async fn file_action(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        action: String,
        path: Option<String>,
        source: Option<sources::SourceId>,
        #[serde(default)]
        force: bool,
    }
    let input: Input = body(request).await?;
    let owner = &products.source;
    let result = match input.action.as_str() {
        "save" => rufin_core::playlist_files::save(owner, input.id, input.force),
        "reload" => rufin_core::playlist_files::reload(owner, input.id, input.force),
        "unlink" => rufin_core::playlist_files::unlink(owner, input.id),
        "delete" => rufin_core::playlist_files::delete_file(owner, input.id),
        "rename" => rufin_core::playlist_files::rename_file(
            owner,
            input.id,
            input.path.ok_or_else(|| bad_request("Missing filename"))?,
        ),
        "link" => {
            let path = input
                .path
                .ok_or_else(|| bad_request("Missing playlist file path"))?;
            if let Some(source) = input.source {
                rufin_core::playlist_files::link_source(owner, input.id, source, path, input.force)
            } else {
                rufin_core::playlist_files::link_local(owner, input.id, path.into(), input.force)
            }
        }
        _ => return Err(bad_request("Unknown playlist file action")),
    };
    match result.recv().await.map_err(internal)? {
        Ok(()) => {}
        Err(error) if rufin_core::playlist_files::is_conflict(&error) => {
            return Ok(json_response(
                StatusCode::CONFLICT,
                json!({"error":error,"conflict":true}),
            ));
        }
        Err(error) => return Err(bad_request(error)),
    }
    Ok(json_response(StatusCode::OK, json!({"changed":true})))
}

async fn import_file(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        paths: Vec<String>,
        source: Option<sources::SourceId>,
        #[serde(default)]
        copy: bool,
    }
    let input: Input = body(request).await?;
    let mut reports = Vec::new();
    for path in input.paths {
        let report = if let Some(source) = &input.source {
            completion(rufin_core::playlists::import_source_playlist(
                &products.source,
                source.clone(),
                path,
                !input.copy,
            ))
            .await?
        } else {
            completion(rufin_core::playlists::import_playlist(
                &products.source,
                path.into(),
                None,
                !input.copy,
            ))
            .await?
        };
        reports.push(json!({"id":report.playlist,"skipped":report.skipped}));
    }
    Ok(json_response(StatusCode::OK, json!({"playlists":reports})))
}

async fn export_file(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        /// The playlist, or with `smart` the smart playlist.
        id: Option<PlaylistKey>,
        smart: Option<library::SmartPlaylistKey>,
        path: String,
        source: Option<sources::SourceId>,
        #[serde(default)]
        path_mode: library::PlaylistPathMode,
        #[serde(default)]
        linked: bool,
    }
    let input: Input = body(request).await?;
    use rufin_core::runtime::source::PlaylistExport;
    let target = match (input.id, input.smart) {
        (Some(id), _) => PlaylistExport::Playlist(id),
        (None, Some(key)) => PlaylistExport::Smart(key),
        (None, None) => return Err(bad_request("id or smart is required")),
    };
    let receiver = rufin_core::playlists::export_playlist(
        &products.source,
        input.source,
        input.path.into(),
        target,
        input.path_mode,
        input.linked,
    );
    completion(receiver).await?;
    Ok(json_response(StatusCode::OK, json!({"saved":true})))
}

pub(super) async fn create(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;
    #[derive(Deserialize)]
    struct Input {
        source: Option<sources::SourceId>,
        public: Option<bool>,
        name: String,
        #[serde(default)]
        uris: Vec<String>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
    }
    let input: Input = body(request).await?;
    let selection = media_selection(products, input.uris, input.page, input.ranges).await?;
    let created = rufin_core::playlists::create_playlist(
        &products.source,
        input.source,
        input.name,
        selection.into(),
        input.public,
    )
    .await
    .map_err(bad_request)?;
    let settings_error = created
        .as_ref()
        .and_then(|created| created.settings_error.as_ref());
    let object_id = created.as_ref().map(|created| created.object_id.as_str());
    let id = created.as_ref().and_then(|created| created.playlist_key);
    Ok(json_response(
        StatusCode::OK,
        json!({"id":id,"object_id":object_id,"settings_error":settings_error}),
    ))
}

pub(super) async fn rename(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;

    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        name: Option<String>,
        public: Option<bool>,
        picture: Option<media::PictureEdit>,
    }
    let input: Input = body(request).await?;
    let picture = match input.picture {
        Some(picture) => Some(picture.change(products).await?),
        None => None,
    };
    let changed = rufin_core::playlists::update_playlist(
        &products.source,
        input.id,
        input.name,
        input.public,
        picture,
    )
    .await
    .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

pub(super) async fn delete(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: DraftInput = body(request).await?;
    let changed = rufin_core::playlists::delete_playlist(&products.source, input.id)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

pub(super) async fn add_entries(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;

    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        #[serde(default)]
        uris: Vec<String>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
        #[serde(default)]
        skip_duplicates: bool,
    }
    let input: Input = body(request).await?;
    let selection = media_selection(products, input.uris, input.page, input.ranges).await?;
    let preview = rufin_core::feedback::operation_preview(&products.library, &selection)
        .await
        .map_err(internal)?;
    let added = rufin_core::playlists::add_playlist_tracks(
        &products.source,
        input.id,
        selection.into(),
        input.skip_duplicates,
    )
    .await
    .map_err(bad_request)?;
    let feedback = playlist_feedback(products, preview, added as u64, input.id, false).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"added":added,"feedback":feedback}),
    ))
}

/// The operation toast for `count` tracks of `preview` added to or removed from `playlist`.
async fn playlist_feedback(
    products: &ProductHandles,
    preview: rufin_core::feedback::OperationPreview,
    count: u64,
    playlist: PlaylistKey,
    removed: bool,
) -> Result<rufin_core::feedback::OperationFeedback, Error> {
    let name = products
        .library
        .playlists(&[playlist], &library::ReadCancellation::new())
        .await
        .map_err(internal)?
        .into_iter()
        .next()
        .map(|row| row.name)
        .unwrap_or_default();
    Ok(rufin_core::feedback::playlist_feedback(
        preview, count, name, removed,
    ))
}

pub(super) async fn remove_entries(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;

    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        #[serde(default)]
        entries: Vec<PlaylistEntryKey>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
    }
    let input: Input = body(request).await?;
    let selection = match input.page {
        Some(page) => page::selection(products, page, input.ranges).await?,
        None => Some(library::MemberSelection::Entries(input.entries.into())),
    };
    let selection = selection.ok_or_else(|| bad_request("Nothing to remove here"))?;
    // Read first: the entries are gone afterwards.
    let preview = rufin_core::feedback::operation_preview(&products.library, &selection)
        .await
        .map_err(internal)?;
    let removed = completion(rufin_core::playlists::remove_playlist_entries(
        &products.source,
        input.id,
        selection,
    ))
    .await?;
    let count = removed.iter().map(|run| run.tracks.len() as u64).sum();
    let removed = removed
        .into_iter()
        .map(|run| json!({"after":run.after,"tracks":run.tracks}))
        .collect::<Vec<_>>();
    let feedback = playlist_feedback(products, preview, count, input.id, true).await?;
    Ok(json_response(
        StatusCode::OK,
        json!({"changed":count > 0,"removed":removed,"feedback":feedback}),
    ))
}

/// Undo of a removal: puts the runs DELETE answered back where they were.
pub(super) async fn restore_entries(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Run {
        after: Option<PlaylistEntryKey>,
        tracks: Vec<library::TrackKey>,
    }
    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        removed: Vec<Run>,
    }
    let input: Input = body(request).await?;
    let runs = input
        .removed
        .into_iter()
        .map(|run| rufin_core::playlists::RemovedRun {
            after: run.after,
            tracks: run.tracks,
        })
        .collect();
    rufin_core::playlists::restore_playlist_entries(&products.source, input.id, runs)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"restored":true})))
}

/// A playlist editor's draft: POST opens it, PATCH moves or removes entries in it, PUT saves
/// it on the playlist's owner and DELETE lets it go; GET answers whether it changed anything.
#[derive(Deserialize)]
struct DraftInput {
    id: PlaylistKey,
}

async fn open_draft(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: DraftInput = body(request).await?;
    rufin_core::playlists::open_playlist_draft(&products.source, input.id);
    Ok(json_response(StatusCode::OK, json!({})))
}

async fn discard_draft(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: DraftInput = body(request).await?;
    rufin_core::playlists::close_playlist_draft(&products.source, input.id);
    Ok(json_response(StatusCode::OK, json!({})))
}

async fn draft_changed(
    State(products): State<ProductHandles>,
    Query(input): Query<DraftInput>,
) -> Result<Response<Body>, Error> {
    let changed = rufin_core::playlists::playlist_draft_changed(&products.source, input.id);
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

async fn change_draft(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;

    /// Moves the entries `to` a place, or with `remove` takes them out.
    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        #[serde(default)]
        entries: Vec<PlaylistEntryKey>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
        to: Option<library::PlaylistMove>,
        #[serde(default)]
        remove: bool,
    }
    let input: Input = body(request).await?;
    let selection = match input.page {
        Some(page) => page::selection(products, page, input.ranges).await?,
        None => Some(library::MemberSelection::Entries(input.entries.into())),
    };
    let selection = selection.ok_or_else(|| bad_request("Nothing to change here"))?;
    let changed = match (input.remove, input.to) {
        (true, _) => {
            rufin_core::playlists::remove_from_playlist_draft(&products.source, input.id, selection)
                .await
                .map_err(bad_request)?
                > 0
        }
        (false, Some(to)) => {
            rufin_core::playlists::move_in_playlist_draft(&products.source, input.id, selection, to)
                .await
                .map_err(bad_request)?
        }
        (false, None) => return Err(bad_request("Say where the entries go")),
    };
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

async fn save_draft(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let input: DraftInput = body(request).await?;
    rufin_core::playlists::save_playlist_draft(&products.source, input.id)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

pub(super) async fn move_entry(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let products = &products;

    #[derive(Deserialize)]
    struct Input {
        id: PlaylistKey,
        #[serde(default)]
        entries: Vec<PlaylistEntryKey>,
        page: Option<page::PageToken>,
        ranges: Option<Vec<std::ops::Range<usize>>>,
        to: library::PlaylistMove,
    }
    let input: Input = body(request).await?;
    let selection = match input.page {
        Some(page) => page::selection(products, page, input.ranges).await?,
        None => Some(library::MemberSelection::Entries(input.entries.into())),
    };
    let selection = selection.ok_or_else(|| bad_request("Nothing to move here"))?;
    let changed = completion(rufin_core::playlists::move_playlist_entries(
        &products.source,
        input.id,
        selection,
        input.to,
    ))
    .await?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}
