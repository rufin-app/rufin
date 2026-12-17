//! The visualizer a page draws: frames from core's drawer, as Android draws them, sized to the
//! page's canvas and sent at the visualizer's frame limit while the page shows it. The page that
//! is the output gets them as late as it plays.

use super::*;
use rufin_core::settings::visualizer::{VISUALIZER_STALE_MICROS, VisualizerDrawer};
use std::collections::VecDeque;

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new().route("/api/visualizer/events", get(events))
}

#[derive(Deserialize)]
struct Canvas {
    width: f64,
    height: f64,
    /// The accent the bars take without colors of their own: "red,green,blue", each 0 to 1.
    accent: String,
}

/// Levels kept to play them as late as the page hears them: the most a page plays behind.
const HELD: Duration = Duration::from_secs(4);

fn rounded(values: &[f64]) -> Vec<f64> {
    values
        .iter()
        .map(|value| (value * 1000.0).round() / 1000.0)
        .collect()
}

async fn events(
    State(products): State<ProductHandles>,
    session: Option<Extension<BrowserSession>>,
    Query(canvas): Query<Canvas>,
) -> Result<Response<Body>, Error> {
    let accent = canvas
        .accent
        .split(',')
        .map(|part| part.trim().parse::<f32>())
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .and_then(|parts| <[f32; 3]>::try_from(parts).ok())
        .ok_or_else(|| bad_request("Send accent as three numbers from 0 to 1"))?;
    let own = session.map(|Extension(session)| {
        format!("{}browser:{}", playback::STREAM_OUTPUT_PREFIX, session.id)
    });
    let (width, height) = (canvas.width, canvas.height);
    let observer = products.playback.observe_visualizer();
    let frames = products.playback.visualizer_frames();
    let started = Instant::now();
    let state = (
        products,
        observer,
        frames,
        VisualizerDrawer::default(),
        VecDeque::<(Instant, Arc<rufin_core::runtime::VisualizerPublication>)>::new(),
        None::<Instant>,
    );
    let stream = futures_util::stream::unfold(
        state,
        move |(products, observer, mut frames, mut drawer, mut held, mut next)| {
            let own = own.clone();
            async move {
                let (fps, appearance) = products.settings.visualizer_render_settings();
                let interval = Duration::from_secs_f64(1.0 / f64::from(fps.clamp(1, 120)));
                let due = next.unwrap_or_else(Instant::now);
                tokio::time::sleep_until(due.into()).await;
                next = Some((due + interval).max(Instant::now()));
                if frames.has_changed().unwrap_or(false) {
                    held.push_back((Instant::now(), Arc::clone(&frames.borrow_and_update())));
                }
                while held.len() > 1 && held.front().is_some_and(|(at, _)| at.elapsed() > HELD) {
                    held.pop_front();
                }
                // The page that plays the stream hears what the engine sent this long ago.
                let lag = own
                    .as_deref()
                    .filter(|own| products.playback.playback_output().stream_device() == Some(own))
                    .and_then(|own| playback::streams().get(own))
                    .map_or(Duration::ZERO, |stream| {
                        Duration::from_millis(stream.lag_millis())
                    });
                let heard = Instant::now().checked_sub(lag).unwrap_or(started);
                let shown = held.iter().rev().find(|(at, _)| *at <= heard);
                let stale = Duration::from_micros(VISUALIZER_STALE_MICROS as u64);
                let levels = match shown {
                    Some((at, frame)) if heard.duration_since(*at) < stale => frame.levels.clone(),
                    Some((_, frame)) => vec![0.0; frame.levels.len()],
                    None => Vec::new(),
                };
                let drawing = drawer.draw(
                    &levels,
                    width,
                    height,
                    started.elapsed().as_nanos() as u64,
                    accent,
                    (fps, appearance),
                );
                let mut value = serde_json::to_value(&drawing).unwrap_or_default();
                value["bars"] = json!(rounded(&drawing.bars));
                value["peaks"] = json!(rounded(&drawing.peaks));
                Some((
                    Ok::<_, Infallible>(Frame::data(Bytes::from(format!(
                        "event: visualizer\ndata: {value}\n\n"
                    )))),
                    (products, observer, frames, drawer, held, next),
                ))
            }
        },
    );
    Ok(event_response(Body::new(StreamBody::new(stream))))
}
