use super::*;
use rufin_core::diagnostics::{Diagnostics, system::system_information};

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/logs", get(entries).post(change))
        .route("/api/logs/system", get(system))
        .route("/api/logs/export", get(export))
}

/// The log's records after `cursor`, and whether detailed logging is on.
async fn entries(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Response<Body> {
    let cursor = (parameters.get("cursor"))
        .and_then(|cursor| cursor.parse().ok())
        .unwrap_or(0);
    let update = products.diagnostics.updates(cursor);
    json_response(
        StatusCode::OK,
        json!({
            "start": update.start,
            "end": update.end,
            "entries": update.entries,
            "debug": products.diagnostics.debug_enabled(),
        }),
    )
}

#[derive(Deserialize)]
struct Change {
    debug: bool,
}

async fn change(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let Change { debug } = body(request).await?;
    (products.diagnostics)
        .set_debug_logging(&products.settings, debug)
        .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"debug": debug})))
}

async fn system(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    text(Diagnostics::system_text(&products), false)
}

/// The log as shared text; `system=false` leaves the system information out.
async fn export(
    State(products): State<ProductHandles>,
    Query(parameters): Query<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let system = (parameters.get("system").map(String::as_str) != Some("false"))
        .then(|| system_information(&products));
    text(products.diagnostics.export(system.as_ref(), None), true)
}

fn text(text: String, attachment: bool) -> Result<Response<Body>, Error> {
    let mut response = Response::builder()
        .header("content-type", "text/plain; charset=utf-8")
        .header("cache-control", "no-store");
    if attachment {
        response = response.header(
            "content-disposition",
            "attachment; filename=\"rufin-debug.log\"",
        );
    }
    response.body(Body::from(text)).map_err(internal)
}
