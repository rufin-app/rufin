use super::*;
use rufin_core::{AutoEqHeadphone, EqEdit, EqPresetFormat};

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/equalizer", get(view).post(edit))
        .route("/api/equalizer/presets", get(presets))
        .route("/api/equalizer/events", get(events))
        .route("/api/equalizer/response", get(response))
        .route("/api/equalizer/autoeq", get(autoeq))
        .route("/api/playback/outputs", get(outputs))
        .route("/api/playback/output-check", post(check_output))
        .route("/api/playback/bit-perfect", post(set_bit_perfect))
        .route("/api/playback/bit-perfect-options", post(save_options))
}
/// Holds the output, playing as {BitPerfectOptions} say ({output} alone for its saved or
/// default way), and plays the check's tone through it; what it learns is saved once the tone
/// ends. The playback view's `controls.output_setup` follows it.
async fn check_output(
    State(products): State<ProductHandles>,
    axum::Json(options): axum::Json<playback::BitPerfectOptions>,
) -> Result<Response<Body>, Error> {
    let playback = Arc::clone(&products.playback);
    crate::language::blocking(move || playback.check_output(options))
        .await
        .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}
#[derive(Deserialize)]
struct BitPerfectSwitch {
    output: String,
    on: bool,
}
/// Turns bit-perfect playback on or off for {output, on}; an output not set up yet is checked
/// first and turns on once its check passes.
async fn set_bit_perfect(
    State(products): State<ProductHandles>,
    axum::Json(switch): axum::Json<BitPerfectSwitch>,
) -> Result<Response<Body>, Error> {
    let playback = Arc::clone(&products.playback);
    crate::language::blocking(move || playback.set_bit_perfect(switch.output, switch.on))
        .await
        .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}
/// Saves how an output plays held, {BitPerfectOptions}; another Full mode checks it again.
async fn save_options(
    State(products): State<ProductHandles>,
    axum::Json(options): axum::Json<playback::BitPerfectOptions>,
) -> Result<Response<Body>, Error> {
    let playback = Arc::clone(&products.playback);
    crate::language::blocking(move || playback.save_bit_perfect_options(options))
        .await
        .map_err(internal)?;
    Ok(json_response(StatusCode::OK, json!({"accepted": true})))
}
/// This host's audio devices, as GTK's Audio output lists them, the receiver's name while
/// casting, the Bit-perfect row beside the choice with why processing is off, and each output
/// Rufin can hold as the bit-perfect settings show it (`bit_perfect_settings`).
async fn outputs(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    let playback = products.playback.clone();
    let settings = products.settings.load().playback.clone();
    let value = crate::language::blocking(move || {
        let outputs = playback.available_audio_outputs();
        let bit_perfect = rufin_core::settings::bit_perfect_choice(&settings, &outputs);
        let held: Vec<_> = playback
            .bit_perfect_outputs(outputs.clone())
            .into_iter()
            .map(|view| {
                json!({"output": view.output, "name": view.name, "on": view.on, "status": view.status,
                    "checking": view.checking, "failed": view.failed, "result": view.result, "options": view.options,
                    "rates": view.rates, "full_mode": view.full_mode, "asks_receiver": view.asks_receiver,
                    "asks_dop": view.asks_dop, "receiver_decodes": view.receiver_decodes, "volume": view.volume})
            })
            .collect();
        let devices: Vec<_> = outputs
            .into_iter()
            .map(|output| json!({"id": output.id, "name": output.name}))
            .collect();
        let casting = match playback.playback_output() {
            playback::PlaybackOutput::Remote(output) => Some(output.name),
            _ => None,
        };
        let processing_off = rufin_core::settings::playback_rows(settings.clone()).processing_off;
        json!({"devices": devices, "selected": settings.audio_output, "casting": casting, "bit_perfect": bit_perfect, "bit_perfect_outputs": settings.bit_perfect_outputs, "bit_perfect_options": settings.bit_perfect_options, "bit_perfect_settings": held, "processing_off": processing_off})
    })
    .await
    .map_err(internal)?;
    Ok(json_response(StatusCode::OK, value))
}
#[derive(Default, Deserialize)]
struct Target {
    #[serde(default)]
    output: String,
    #[serde(default)]
    meter: bool,
    #[serde(default)]
    spectrum: bool,
}
async fn view(
    State(products): State<ProductHandles>,
    Query(target): Query<Target>,
) -> Result<Response<Body>, Error> {
    Ok(json_response(
        StatusCode::OK,
        serde_json::to_value(products.playback.equalizer_view(target.output)).map_err(internal)?,
    ))
}
async fn presets(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    Ok(json_response(
        StatusCode::OK,
        json!(products.playback.equalizer_presets()),
    ))
}
#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Edit {
    Preview {
        output: String,
        edit: EqEdit,
    },
    Commit {
        output: String,
    },
    Select {
        output: String,
        preset: Option<String>,
    },
    Save {
        output: String,
        name: Option<String>,
    },
    Duplicate {
        output: String,
        preset: String,
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    Import {
        output: String,
        text: String,
        format: EqPresetFormat,
    },
    Export {
        output: String,
        preset: String,
        format: EqPresetFormat,
    },
    Assign {
        output: String,
        assigned: bool,
    },
    Apply {
        output: String,
    },
    AutoEq {
        output: String,
        headphone: AutoEqHeadphone,
    },
    DismissAutoEq {
        output: String,
    },
}
async fn edit(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let owner = &products.playback;
    let result = match body::<Edit>(request).await? {
        Edit::Preview { output, edit } => {
            owner.preview_equalizer(output, edit).map_err(bad_request)?;
            None
        }
        Edit::Commit { output } => {
            owner.commit_equalizer(output).await.map_err(internal)?;
            None
        }
        Edit::Select { output, preset } => {
            owner
                .select_equalizer_preset(output, preset)
                .await
                .map_err(bad_request)?;
            None
        }
        Edit::Save { output, name } => {
            Some(json!({"id":owner.save_equalizer_preset(output,name).await.map_err(bad_request)?}))
        }
        Edit::Duplicate {
            output,
            preset,
            name,
        } => Some(json!({
            "id": owner
                .duplicate_equalizer_preset(output, preset, name)
                .await
                .map_err(bad_request)?
        })),
        Edit::Rename { id, name } => {
            owner
                .rename_equalizer_preset(id, name)
                .await
                .map_err(bad_request)?;
            None
        }
        Edit::Delete { id } => {
            owner
                .delete_equalizer_preset(id)
                .await
                .map_err(bad_request)?;
            None
        }
        Edit::Import {
            output,
            text,
            format,
        } => Some(
            json!({"id":owner.import_equalizer(output,text,format).await.map_err(bad_request)?}),
        ),
        Edit::Export {
            output,
            preset,
            format,
        } => Some(json!({
            "text": owner
                .export_equalizer(output, preset, format)
                .map_err(bad_request)?
        })),
        Edit::Assign { output, assigned } => {
            owner
                .assign_equalizer(output, assigned)
                .await
                .map_err(internal)?;
            None
        }
        Edit::Apply { output } => {
            owner.apply_equalizer(output).map_err(bad_request)?;
            None
        }
        Edit::AutoEq { output, headphone } => {
            Some(json!({"id":owner.apply_autoeq(output,headphone).await.map_err(bad_request)?}))
        }
        Edit::DismissAutoEq { output } => {
            owner.dismiss_autoeq(output).await.map_err(internal)?;
            None
        }
    };
    Ok(json_response(
        StatusCode::OK,
        result.unwrap_or_else(|| json!({"accepted":true})),
    ))
}
async fn events(
    State(products): State<ProductHandles>,
    Query(target): Query<Target>,
) -> Response<Body> {
    let subscription = products.playback.clone().subscribe_equalizer(target.output);
    subscription.set_measurement(target.meter, target.spectrum);
    let stream = futures_util::stream::unfold(subscription, |subscription| async move {
        let view = subscription.next().await.ok()?;
        let value = serde_json::to_string(&view).ok()?;
        Some((
            Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                "event: equalizer\ndata: {value}\n\n"
            )))),
            subscription,
        ))
    });
    event_response(Body::new(StreamBody::new(stream)))
}
async fn response(
    State(products): State<ProductHandles>,
    Query(target): Query<Target>,
) -> Result<Response<Body>, Error> {
    let playback = products.playback.clone();
    let value = crate::language::blocking(move || {
        let rate = playback
            .equalizer_view(target.output.clone())
            .sample_rate
            .unwrap_or(48000);
        let end = (f64::from(rate) / 2.).min(20000.);
        let frequencies: Vec<_> = (0..256)
            .map(|i| 20. * (end / 20.).powf(f64::from(i) / 255.))
            .collect();
        let gains = playback.equalizer_response(target.output, frequencies.clone());
        json!({"frequencies":frequencies,"gain_db":gains,"sample_rate":rate})
    })
    .await
    .map_err(internal)?;
    Ok(json_response(StatusCode::OK, value))
}
#[derive(Deserialize)]
struct AutoEqQuery {
    query: String,
}
async fn autoeq(
    State(products): State<ProductHandles>,
    Query(query): Query<AutoEqQuery>,
) -> Result<Response<Body>, Error> {
    let found = products
        .playback
        .search_autoeq(query.query)
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!(found)))
}
