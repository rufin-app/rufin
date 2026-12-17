use super::*;
use library::{PlaylistListRow, ReadCancellation, Row};
use rufin_core::settings::SidebarPin;
use rufin_core::source::Pinned;

fn artwork_revision<'a>(bindings: impl IntoIterator<Item = &'a [u8]>) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for binding in bindings {
        rufin_core::artwork::ArtworkBinding::opaque(binding)
            .stable_identity()
            .hash(&mut hash);
    }
    format!("{:x}", hash.finish())
}

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/pins", get(list).post(set).patch(reorder))
        .route("/api/saved", post(save))
        .route("/api/saved/picture", get(picture).post(regenerate_picture))
}

async fn list(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let settings = products.settings.load();
    let sidebar = &settings.sidebar;
    let configured = products.source.list_sources();
    let rows = products
        .source
        .pin_rows(&sidebar.pins, &ReadCancellation::new())
        .await
        .map_err(internal)?;
    // A pin opens its page in the selection, as on GTK: a pin of another source reads whole.
    let scope = page::PageToken::selected(&products);
    let mut items = Vec::new();
    for (pin, shown) in rows {
        let row = match shown {
            Pinned::Row(row) => *row,
            // A station has no page and no row: it is listed as the Radio page lists it.
            Pinned::Station(station) => {
                let mut item = stations::station_json(&products, &station);
                item["kind"] = json!("station");
                item["menu"] = json!(rufin_core::menu::pinned_station(&settings, &pin));
                item["pin"] = json!(pin);
                items.push(item);
                continue;
            }
            // A saved list is no row either: it opens its list in the library it was saved in,
            // in the music folder chosen there while that library is selected.
            Pinned::View(view) => {
                let selected = scope.source.as_ref() == Some(&view.list.source_id);
                let page = page::PageToken {
                    route: view.list.route.clone(),
                    source: Some(view.list.source_id.clone()),
                    folder: scope.folder.clone().filter(|_| selected),
                    options: view.list.options(),
                };
                let picture = view
                    .picture
                    .map(|written| format!("/api/saved/picture?id={}&v={written}", view.id));
                items.push(json!({
                    "kind": "view",
                    "id": view.id,
                    "name": view.name,
                    "summary": view.summary,
                    "chips": view.chips,
                    "picture": picture,
                    "page": page,
                    "pin": pin,
                }));
                continue;
            }
        };
        let mut item = browser::row_data(
            &products,
            &row,
            true,
            &rufin_core::menu::menu(&products.source, &settings, &row),
            &scope,
            None,
        );
        let collection = row.collection();
        item["artwork_revision"] = json!(artwork_revision(
            collection
                .iter()
                .flat_map(|shown| shown.artwork.iter().copied())
        ));
        item["duration_text"] = json!(rufin_core::settings::presentation::format_duration_units(
            collection.map_or(0, |shown| (shown.duration_millis.max(0) / 1000) as u32)
        ));
        if let Row::Playlist(PlaylistListRow::Playlist(_) | PlaylistListRow::SmartPlaylist(_)) =
            &row
        {
            let source = configured
                .sources
                .iter()
                .find(|source| Some(source.id.as_str()) == item["source"].as_str());
            item["badge"] = match source {
                Some(source) => json!({"kind":source.kind,"name":source.name}),
                None => json!({"kind":null,"name":"Rufin"}),
            };
        }
        item["takes_tracks"] = json!(products.source.takes_tracks(&row));
        item["pin"] = json!(pin);
        items.push(item);
    }
    Ok(json_response(
        StatusCode::OK,
        json!({"visible":sidebar.pins_visible,"pins":sidebar.pins,"items":items}),
    ))
}

async fn set(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        pin: SidebarPin,
        pinned: bool,
        /// Pins it first, where the sidebar's drop area for new pins stands.
        #[serde(default)]
        first: bool,
    }
    let input: Input = body(request).await?;
    if !input.pinned {
        products.source.forget_saved(&input.pin);
    }
    let settings = products.settings.clone();
    let changed = crate::language::blocking(move || match input.first && input.pinned {
        true => settings.pin_first(input.pin),
        false => settings.set_pinned(input.pin, input.pinned),
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

async fn reorder(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        moved: SidebarPin,
        target: SidebarPin,
    }
    let input: Input = body(request).await?;
    let settings = products.settings.clone();
    let changed =
        crate::language::blocking(move || settings.reorder_pin(&input.moved, &input.target))
            .await
            .map_err(internal)?
            .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"changed":changed})))
}

/// Keeps a page's list, as it is filtered, among the pins under a name, with the picture
/// chosen for it: the saved list `id` again, or a new one first.
async fn save(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: Option<String>,
        name: String,
        page: page::PageToken,
        picture: Option<media::PictureEdit>,
    }
    let input: Input = body(request).await?;
    let name = input.name.trim();
    if name.is_empty() {
        return Err(bad_request("A saved filter needs a name"));
    }
    let (source, _) = page::library(&products, input.page.source.clone(), None);
    let list =
        rufin_core::saved::SavedList::of(source.as_ref(), &input.page.route, &input.page.options)
            .ok_or_else(|| bad_request("This list has no filter to save"))?;
    let pin = list.pin(input.id, name.to_owned());
    if let (Some(picture), SidebarPin::View { id, .. }) = (input.picture, &pin) {
        let change = picture.change(&products).await?;
        products
            .source
            .set_saved_picture(id, &change)
            .map_err(internal)?;
    }
    let settings = products.settings.clone();
    crate::language::blocking(move || settings.save_view(pin))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({})))
}

/// The picture kept for a saved list.
async fn picture(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let bytes = products
        .source
        .saved_picture(required(&parameters, "id")?)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "No picture"))?;
    let mime = rufin_core::artwork::image_mime(&bytes)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "No picture"))?;
    Ok(Response::builder()
        .header("content-type", mime)
        .header("cache-control", "private, max-age=31536000, immutable")
        .body(Body::from(bytes))
        .expect("picture response"))
}

/// A picture made from the tracks the page `page` lists now, as the image, or nothing when it
/// lists none with a cover.
async fn regenerate_picture(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let page: page::PageToken =
        serde_json::from_str(required(&parameters, "page")?).map_err(bad_request)?;
    let (source, _) = page::library(&products, page.source.clone(), None);
    let list = rufin_core::saved::SavedList::of(source.as_ref(), &page.route, &page.options)
        .ok_or_else(|| bad_request("This list has no filter to save"))?;
    playlists::made_picture(
        completion(rufin_core::playlists::regenerate_saved_artwork(
            &products.source,
            list,
        ))
        .await?,
    )
}
