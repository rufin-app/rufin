use std::time::{Duration, Instant};

use reqwest::{blocking::Client, header::AUTHORIZATION};
use serde_json::{Value, json};
use tracing::debug;

use crate::scrobbling::retry::{DeliveryError, Submission, SubmissionTrack, USER_AGENT};

const LISTENBRAINZ_API_URL: &str = "https://api.listenbrainz.org";

/// A server that takes ListenBrainz submissions: its name and API root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Service {
    name: String,
    root: String,
}

impl Service {
    pub(crate) fn listenbrainz() -> Self {
        Self::server("ListenBrainz", LISTENBRAINZ_API_URL)
    }

    /// The API root is where `1/submit-listens` is, such as `…/apis/listenbrainz` on Maloja.
    pub(crate) fn server(name: &str, url: &str) -> Self {
        let root = url.trim().trim_end_matches('/');
        Self {
            name: name.into(),
            root: root.strip_suffix("/1").unwrap_or(root).into(),
        }
    }
}

/// Checks a user token and answers the account's name.
pub(crate) fn connect(service: &Service, user_token: &str) -> Result<String, String> {
    let response = Client::builder()
        .timeout(Duration::from_secs(6))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|error| error.to_string())?
        .get(format!("{}/1/validate-token", service.root))
        .header(AUTHORIZATION, authorization_header(user_token.trim()))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|error| error.to_string())?
        .json::<Value>()
        .map_err(|error| error.to_string())?;
    if response.get("valid").and_then(Value::as_bool) != Some(true) {
        return Err("The API token was not accepted. Please connect again.".into());
    }
    Ok(response
        .get("user_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

pub(crate) fn submit(
    client: &Client,
    service: &Service,
    user_token: &str,
    submission: &Submission,
) -> Result<Vec<usize>, DeliveryError> {
    let operation = listen_type(submission);
    let url = format!("{}/1/submit-listens", service.root);
    debug!(
        service = service.name,
        method = "POST",
        public_url = url,
        operation,
        "sending remote request"
    );
    let started = Instant::now();
    let response = client
        .post(&url)
        .header(AUTHORIZATION, authorization_header(user_token))
        .json(&payload(submission))
        .send()
        .map_err(|error| DeliveryError::retry(error.to_string()))?;
    let status = response.status();
    debug!(
        service = service.name,
        method = "POST",
        operation,
        status = status.as_u16(),
        elapsed_ms = started.elapsed().as_millis(),
        "received remote response"
    );
    if let Some(error) = delivery_error(&service.name, status) {
        return Err(error);
    }
    debug!(service = service.name, "submitted ListenBrainz event");
    Ok(Vec::new())
}

fn delivery_error(name: &str, status: reqwest::StatusCode) -> Option<DeliveryError> {
    let error = format!("{name} returned HTTP {status}");
    if status.as_u16() == 429 || status.is_server_error() {
        Some(DeliveryError::retry(error))
    } else if status.as_u16() == 401 {
        Some(DeliveryError::credential_blocked(error))
    } else if !status.is_success() {
        Some(DeliveryError::stop(error))
    } else {
        None
    }
}

/// Several listens are an import; one listen is single.
fn listen_type(submission: &Submission) -> &'static str {
    match submission {
        Submission::NowPlaying(_) => "playing_now",
        Submission::Scrobbles(scrobbles) if scrobbles.len() > 1 => "import",
        Submission::Scrobbles(_) => "single",
    }
}

fn payload(submission: &Submission) -> Value {
    let payload = match submission {
        Submission::NowPlaying(track) => vec![listen(track)],
        Submission::Scrobbles(scrobbles) => scrobbles
            .iter()
            .map(|scrobble| {
                let mut listen = listen(&scrobble.track);
                listen["listened_at"] = json!(scrobble.started_at_unix_seconds);
                listen
            })
            .collect(),
    };
    json!({
        "listen_type": listen_type(submission),
        "payload": payload,
    })
}

fn listen(track: &SubmissionTrack) -> Value {
    let mut listen = json!({
        "track_metadata": {
            "artist_name": track.artist.as_str(),
            "track_name": track.title.as_str(),
            "additional_info": {
                "duration_ms": track.duration_millis,
                "submission_client": "Rufin",
            },
        },
    });
    if !track.album.is_empty() {
        listen["track_metadata"]["release_name"] = json!(track.album.as_str());
    }
    let info = &mut listen["track_metadata"]["additional_info"];
    if let Some(id) = &track.musicbrainz_recording_id {
        info["recording_mbid"] = json!(id);
    }
    if let Some(id) = &track.musicbrainz_release_track_id {
        info["track_mbid"] = json!(id);
    }
    listen
}

fn authorization_header(user_token: &str) -> String {
    format!("Token {}", user_token.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrobbling::retry::Scrobble;

    #[test]
    fn playing_now_and_single_payloads_have_distinct_protocol_shapes() {
        let track = SubmissionTrack {
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            duration_millis: 180_000,
            musicbrainz_recording_id: Some("recording".to_string()),
            musicbrainz_release_track_id: Some("release-track".to_string()),
        };
        let now = payload(&Submission::NowPlaying(track.clone()));
        assert_eq!(now["listen_type"], "playing_now");
        assert!(now["payload"][0].get("listened_at").is_none());

        let single = payload(&Submission::Scrobbles(vec![Scrobble {
            track,
            started_at_unix_seconds: 1_700_000_000,
        }]));
        assert_eq!(single["listen_type"], "single");
        assert_eq!(single["payload"][0]["listened_at"], 1_700_000_000_i64);
        let info = &single["payload"][0]["track_metadata"]["additional_info"];
        assert_eq!(info["duration_ms"], 180_000_u64);
        assert_eq!(info["recording_mbid"], "recording");
        assert_eq!(info["track_mbid"], "release-track");
    }

    #[test]
    fn authorization_uses_token_scheme() {
        assert_eq!(authorization_header(" user-token "), "Token user-token");
    }

    #[test]
    fn response_status_separates_credentials_retry_and_rejection() {
        assert!(matches!(
            delivery_error("ListenBrainz", reqwest::StatusCode::UNAUTHORIZED),
            Some(DeliveryError::CredentialBlocked(_))
        ));
        assert!(matches!(
            delivery_error("ListenBrainz", reqwest::StatusCode::TOO_MANY_REQUESTS),
            Some(DeliveryError::Retry(_))
        ));
        assert!(matches!(
            delivery_error("ListenBrainz", reqwest::StatusCode::BAD_REQUEST),
            Some(DeliveryError::Stop(_))
        ));
    }
}
