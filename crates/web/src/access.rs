//! Who may use the controller: the API token, the browser sessions it and Quick Connect sign
//! in, and the requests Quick Connect keeps until a signed-in device approves them.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Router,
    body::Body,
    extract::{Extension, Path},
    response::IntoResponse,
    routing::get,
};
use hyper::{Response, StatusCode};
use rufin_core::runtime::ProductHandles;
use rufin_core::settings::{ControllerSessionRecord, ControllerSignIn};
use serde_json::json;
use std::collections::HashMap;
use tokio::sync::watch;

use super::{Error, error, internal, json_response};

const BROWSER_SESSION_AGE: u64 = 365 * 24 * 60 * 60;
/// How long a Quick Connect code waits for its approval.
const QUICK_CONNECT_AGE: Duration = Duration::from_secs(10 * 60);
/// Codes waiting at once, and from one address, so visitors that never sign in stay bounded.
const PENDING_LIMIT: usize = 64;
const PENDING_PER_ADDRESS: usize = 4;

pub(crate) struct Authorization {
    /// The Authorization header's hash; `blake3::Hash` compares in constant time.
    bearer: blake3::Hash,
    failures: Mutex<VecDeque<(IpAddr, Instant, u8)>>,
    browser_key: [u8; 32],
    /// The signed-in browsers: what requests are checked against, what is stored and what the
    /// apps list.
    sessions: watch::Sender<Vec<ControllerSessionRecord>>,
    /// How many times the sessions changed, and how many of those changes are stored.
    edits: AtomicU64,
    stored: watch::Sender<u64>,
    pending: Mutex<Vec<Pending>>,
    /// Where the sessions are kept, and the token tag they are kept under.
    store: Option<(rufin_core::SettingsHandle, String)>,
    /// Whether a browser ever signed in; until then a headless Rufin given no token lets the
    /// first browser in (`first_visit`).
    claimed: AtomicBool,
    first_visit: AtomicBool,
}

/// A browser waiting for a signed-in device to approve its code.
struct Pending {
    code: String,
    /// The hash of the secret the waiting browser's cookie holds.
    secret: String,
    name: String,
    address: IpAddr,
    created: Instant,
    approved: bool,
}

/// The browser session a request carries.
#[derive(Clone)]
pub(crate) struct BrowserSession {
    pub id: String,
    pub csrf: String,
}

/// What a browser that is not signed in sees of Quick Connect.
pub(crate) enum QuickConnect {
    Waiting { code: String, remaining: Duration },
    SignedIn { csrf: String },
}

/// A request a signed-in device is asked to approve.
pub struct QuickConnectRequest {
    pub name: String,
    pub address: IpAddr,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

fn random_hex(bytes: usize) -> Result<String, Error> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(internal)?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn hash(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}

/// A code's digits, so one typed with spaces or dashes still matches.
fn digits(code: &str) -> String {
    code.chars().filter(char::is_ascii_digit).collect()
}

/// What a browser calls itself, as "Firefox on Android".
pub(crate) fn device_name(agent: &str) -> String {
    const BROWSERS: [(&str, &str); 10] = [
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chromium/", "Chromium"),
        ("Chrome/", "Chrome"),
        ("Version/", "Safari"),
        ("Safari/", "Safari"),
    ];
    const SYSTEMS: [(&str, &str); 10] = [
        ("Android", "Android"),
        ("iPhone", "iOS"),
        ("iPad", "iPadOS"),
        ("CrOS", "ChromeOS"),
        ("Windows", "Windows"),
        ("Mac OS X", "macOS"),
        ("Tizen", "Tizen"),
        ("Web0S", "webOS"),
        ("FreeBSD", "FreeBSD"),
        ("Linux", "Linux"),
    ];
    let find = |names: &[(&str, &'static str)]| {
        names
            .iter()
            .find(|(marker, _)| agent.contains(marker))
            .map(|(_, name)| *name)
    };
    match (find(&BROWSERS), find(&SYSTEMS)) {
        (Some(browser), Some(system)) => localization::tr_with(
            "{browser} on {system}",
            &[("browser", browser), ("system", system)],
        ),
        (Some(name), None) | (None, Some(name)) => name.to_owned(),
        (None, None) => agent
            .split(['/', ' '])
            .next()
            .filter(|product| !product.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| localization::tr("Unknown browser")),
    }
}

/// How a session signed in, from where, and when it was last used.
pub fn session_summary(session: &ControllerSessionRecord) -> String {
    let method = match session.method {
        ControllerSignIn::AccessToken => localization::tr("Access token"),
        ControllerSignIn::QuickConnect => localization::tr("Quick Connect"),
        ControllerSignIn::FirstVisit => localization::tr("First visit"),
    };
    let days = now().saturating_sub(session.last_seen) / (24 * 60 * 60);
    let active = localization::tr_with(
        "Active {when}",
        &[("when", &localization::days_ago_text(days))],
    );
    format!("{method} · {} · {active}", session.address)
}

impl Authorization {
    pub(crate) fn new(
        token: &str,
        sessions: Vec<ControllerSessionRecord>,
        store: Option<(rufin_core::SettingsHandle, String)>,
    ) -> Self {
        let claimed = AtomicBool::new(!sessions.is_empty());
        Self {
            bearer: blake3::hash(format!("Bearer {token}").as_bytes()),
            failures: Mutex::new(VecDeque::new()),
            browser_key: browser_key(token),
            sessions: watch::Sender::new(sessions),
            edits: AtomicU64::new(0),
            stored: watch::Sender::new(0),
            pending: Mutex::new(Vec::new()),
            store,
            claimed,
            first_visit: AtomicBool::new(false),
        }
    }

    /// Lets the first browser in without the token, until one has signed in.
    pub(crate) fn allow_first_visit(&self) {
        self.first_visit.store(true, Ordering::SeqCst);
    }

    /// Whether a browser may sign in now without the token.
    pub(crate) fn first_visit_open(&self) -> bool {
        self.first_visit.load(Ordering::SeqCst)
            && !self.claimed.load(Ordering::SeqCst)
            && self.sessions.borrow().is_empty()
    }

    /// The token's authorization with the sessions kept for it.
    pub(crate) async fn load(
        token: &str,
        settings: rufin_core::SettingsHandle,
    ) -> Result<Arc<Self>, String> {
        let tag = blake3::keyed_hash(&browser_key(token), b"sessions")
            .to_hex()
            .to_string();
        let kept = settings.clone();
        let key = tag.clone();
        let (sessions, claimed) =
            crate::language::blocking(move || kept.web_controller_sessions(&key))
                .await
                .map_err(|error| error.to_string())??;
        let authorization = Self::new(token, sessions, Some((settings, tag)));
        authorization.claimed.fetch_or(claimed, Ordering::SeqCst);
        Ok(Arc::new(authorization))
    }

    /// Keeps the sessions as they change; it runs as long as the server does.
    pub(crate) async fn persist(self: Arc<Self>) {
        let Some((settings, tag)) = self.store.clone() else {
            return std::future::pending().await;
        };
        let mut changes = self.sessions.subscribe();
        loop {
            // The first pass drops what another token's sessions left behind.
            let (snapshot, edits) = {
                let current = changes.borrow_and_update();
                (current.clone(), self.edits.load(Ordering::SeqCst))
            };
            let (settings, tag) = (settings.clone(), tag.clone());
            let claimed = self.claimed.load(Ordering::SeqCst);
            match crate::language::blocking(move || {
                settings.save_web_controller_sessions(&tag, &snapshot, claimed)
            })
            .await
            {
                Ok(Err(error)) => tracing::warn!(%error, "could not keep controller sessions"),
                Err(error) => tracing::warn!(%error, "could not keep controller sessions"),
                Ok(Ok(())) => {}
            }
            self.stored.send_replace(edits);
            if changes.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// Waits until the sessions as they are now are stored, so a sign-in or sign-out outlasts
    /// a restart that follows it.
    pub(crate) async fn saved(&self) {
        if self.store.is_none() {
            return;
        }
        let edits = self.edits.load(Ordering::SeqCst);
        let _ = self
            .stored
            .subscribe()
            .wait_for(|stored| *stored >= edits)
            .await;
    }

    /// Changes the sessions; `edit` says whether it changed them.
    fn edit(&self, edit: impl FnOnce(&mut Vec<ControllerSessionRecord>) -> bool) -> bool {
        self.sessions.send_if_modified(|sessions| {
            let changed = edit(sessions);
            if changed {
                self.edits.fetch_add(1, Ordering::SeqCst);
            }
            changed
        })
    }

    pub(crate) fn sessions(&self) -> watch::Receiver<Vec<ControllerSessionRecord>> {
        self.sessions.subscribe()
    }

    fn csrf(&self, secret: &str) -> String {
        blake3::keyed_hash(&self.browser_key, secret.as_bytes())
            .to_hex()
            .to_string()
    }

    /// The signed-in session the request's cookie names.
    pub(crate) fn session(&self, headers: &hyper::HeaderMap) -> Option<BrowserSession> {
        let secret = cookie(headers, SESSION)?;
        let key = hash(secret);
        let id = self
            .sessions
            .borrow()
            .iter()
            .find(|session| session.secret == key)?
            .id
            .clone();
        Some(BrowserSession {
            id,
            csrf: self.csrf(secret),
        })
    }

    /// Notes a session's use: once a day, or when it comes from another address.
    pub(crate) fn seen(&self, id: &str, address: IpAddr) {
        let today = now();
        let day = |time: u64| time / (24 * 60 * 60);
        self.edit(|sessions| {
            let Some(session) = sessions.iter_mut().find(|session| session.id == id) else {
                return false;
            };
            if day(session.last_seen) == day(today) && session.address == address {
                return false;
            }
            session.last_seen = today;
            session.address = address;
            true
        });
    }

    /// Ends when the session is removed, so what it streams stops with it.
    pub(crate) fn ended(&self, id: String) -> impl Future<Output = ()> + Send + 'static {
        let mut changes = self.sessions.subscribe();
        async move {
            loop {
                if !changes
                    .borrow_and_update()
                    .iter()
                    .any(|session| session.id == id)
                {
                    return;
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    /// Starts a session for a browser and returns its cookie secret and form token.
    fn start(
        &self,
        name: String,
        method: ControllerSignIn,
        address: IpAddr,
    ) -> Result<(String, String), Error> {
        let secret = random_hex(32)?;
        let id = random_hex(16)?;
        let signed_in = now();
        self.claimed.store(true, Ordering::SeqCst);
        self.edit(|sessions| {
            sessions.push(ControllerSessionRecord {
                id,
                secret: hash(&secret),
                name,
                method,
                address,
                signed_in,
                last_seen: signed_in,
            });
            true
        });
        let csrf = self.csrf(&secret);
        Ok((secret, csrf))
    }

    pub(crate) fn remove(&self, id: &str) -> bool {
        self.edit(|sessions| {
            let before = sessions.len();
            sessions.retain(|session| session.id != id);
            sessions.len() != before
        })
    }

    /// The code a browser that is not signed in shows, or its new session once the code was
    /// approved. The cookies to set are added to `cookies`.
    pub(crate) fn quick_connect(
        &self,
        headers: &hyper::HeaderMap,
        address: IpAddr,
        cookies: &mut Vec<(&'static str, String, u64)>,
    ) -> Result<QuickConnect, Error> {
        let now = Instant::now();
        let mut pending = self.pending.lock();
        pending.retain(|request| now.duration_since(request.created) < QUICK_CONNECT_AGE);
        let waiting = cookie(headers, QUICK_CONNECT)
            .map(hash)
            .and_then(|key| pending.iter().position(|request| request.secret == key));
        if let Some(index) = waiting {
            if pending[index].approved {
                let request = pending.remove(index);
                drop(pending);
                let (secret, csrf) =
                    self.start(request.name, ControllerSignIn::QuickConnect, address)?;
                cookies.push((SESSION, secret, BROWSER_SESSION_AGE));
                cookies.push((QUICK_CONNECT, String::new(), 0));
                return Ok(QuickConnect::SignedIn { csrf });
            }
            let request = &pending[index];
            return Ok(QuickConnect::Waiting {
                code: request.code.clone(),
                remaining: QUICK_CONNECT_AGE.saturating_sub(now.duration_since(request.created)),
            });
        }
        if pending
            .iter()
            .filter(|request| request.address == address)
            .count()
            >= PENDING_PER_ADDRESS
            && let Some(oldest) = pending
                .iter()
                .position(|request| request.address == address)
        {
            pending.remove(oldest);
        }
        if pending.len() >= PENDING_LIMIT {
            pending.remove(0);
        }
        let code = loop {
            let mut bytes = [0u8; 4];
            getrandom::fill(&mut bytes).map_err(internal)?;
            let value = u32::from_le_bytes(bytes);
            // Below the largest multiple of a million, so every code is as likely.
            if value >= u32::MAX - u32::MAX % 1_000_000 {
                continue;
            }
            let code = format!("{:06}", value % 1_000_000);
            if !pending.iter().any(|request| request.code == code) {
                break code;
            }
        };
        let secret = random_hex(32)?;
        let agent = headers
            .get(hyper::header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        pending.push(Pending {
            code: code.clone(),
            secret: hash(&secret),
            name: device_name(agent),
            address,
            created: now,
            approved: false,
        });
        cookies.push((QUICK_CONNECT, secret, QUICK_CONNECT_AGE.as_secs()));
        Ok(QuickConnect::Waiting {
            code,
            remaining: QUICK_CONNECT_AGE,
        })
    }

    /// The browser waiting with `code`.
    pub fn quick_connect_request(&self, code: &str) -> Option<QuickConnectRequest> {
        let code = digits(code);
        let pending = self.pending.lock();
        pending
            .iter()
            .find(|request| request.code == code && request.created.elapsed() < QUICK_CONNECT_AGE)
            .map(|request| QuickConnectRequest {
                name: request.name.clone(),
                address: request.address,
            })
    }

    /// Lets the browser waiting with `code` sign in.
    pub fn approve(&self, code: &str) -> bool {
        let code = digits(code);
        let mut pending = self.pending.lock();
        pending
            .iter_mut()
            .find(|request| request.code == code && request.created.elapsed() < QUICK_CONNECT_AGE)
            .map(|request| request.approved = true)
            .is_some()
    }

    pub(crate) fn check(
        &self,
        address: IpAddr,
        token: Option<&str>,
        now: Instant,
    ) -> Result<(), Box<Response<Body>>> {
        let window = Duration::from_secs(60);
        let mut failures = self.failures.lock();
        failures.retain(|(_, start, _)| now.duration_since(*start) < window);
        let previous = failures.iter().position(|(ip, _, _)| *ip == address);
        if let Some(index) = previous {
            let (_, start, count) = failures[index];
            if count >= 10 {
                let seconds = (window - now.duration_since(start)).as_secs().max(1);
                let mut response = error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many failed authentication attempts. Try again shortly.",
                )
                .into_response();
                response
                    .headers_mut()
                    .insert(hyper::header::RETRY_AFTER, seconds.into());
                return Err(Box::new(response));
            }
        }
        if token.is_some_and(|token| blake3::hash(token.as_bytes()) == self.bearer) {
            if let Some(index) = previous {
                failures.remove(index);
            }
            return Ok(());
        }
        if let Some(index) = previous {
            let (_, start, count) = &mut failures[index];
            *count += 1;
            if *count == 10 {
                *start = now;
            }
        } else {
            // Keep failed requests from growing the address history without bound.
            if failures.len() == 1024 {
                failures.pop_front();
            }
            failures.push_back((address, now, 1));
        }
        Err(Box::new(
            error(StatusCode::UNAUTHORIZED, "A valid Bearer token is required").into_response(),
        ))
    }
}

fn browser_key(token: &str) -> [u8; 32] {
    blake3::derive_key("Rufin browser authentication v1", token.as_bytes())
}

const SESSION: &str = "session";
const QUICK_CONNECT: &str = "quick-connect";

/// A cookie of this controller: the port tells apart controllers on one host.
fn cookie_name(headers: &hyper::HeaderMap, kind: &str) -> String {
    let port = headers
        .get(hyper::header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<axum::http::uri::Authority>().ok())
        .and_then(|v| v.port_u16())
        .unwrap_or(0);
    format!("rufin-{kind}-{port}")
}

fn cookie<'a>(headers: &'a hyper::HeaderMap, kind: &str) -> Option<&'a str> {
    let cookie_name = cookie_name(headers, kind);
    headers
        .get_all(hyper::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find_map(|(name, value)| (name == cookie_name && !value.is_empty()).then_some(value))
}

pub(crate) fn form_session(
    auth: &Authorization,
    headers: &hyper::HeaderMap,
    form: &HashMap<String, String>,
) -> Result<BrowserSession, Error> {
    let session = auth
        .session(headers)
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "Please connect again"))?;
    if form.get("csrf") != Some(&session.csrf) {
        return Err(error(StatusCode::FORBIDDEN, "Invalid form token"));
    }
    Ok(session)
}

/// Sets the cookies a sign-in left: (kind, value, lifetime in seconds).
pub(crate) fn set_cookies(
    response: &mut Response<Body>,
    headers: &hyper::HeaderMap,
    cookies: &[(&'static str, String, u64)],
) {
    let secure = headers
        .get(hyper::header::ORIGIN)
        .is_some_and(|v| v.as_bytes().starts_with(b"https://"));
    for (kind, value, age) in cookies {
        response.headers_mut().append(
            hyper::header::SET_COOKIE,
            format!(
                "{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{}",
                cookie_name(headers, kind),
                if secure { "; Secure" } else { "" }
            )
            .parse()
            .expect("session cookie"),
        );
    }
    if !cookies.is_empty() {
        response
            .headers_mut()
            .insert(hyper::header::CACHE_CONTROL, "no-store".parse().unwrap());
    }
}

fn wants_json(headers: &hyper::HeaderMap) -> bool {
    headers
        .get(hyper::header::ACCEPT)
        .is_some_and(|v| v == "application/json")
}

pub(crate) async fn login(
    Extension(auth): Extension<Arc<Authorization>>,
    Extension(peer): Extension<SocketAddr>,
    headers: hyper::HeaderMap,
    axum::Form(form): axum::Form<HashMap<String, String>>,
) -> Response<Body> {
    // The submitted API token authenticates login; an existing cookie does not.
    let token = format!(
        "Bearer {}",
        form.get("token").map(String::as_str).unwrap_or_default()
    );
    if let Err(response) = auth.check(peer.ip(), Some(&token), Instant::now()) {
        if wants_json(&headers) {
            return *response;
        }
        if response.status() == StatusCode::UNAUTHORIZED {
            return axum::response::Redirect::to("/?login=failed").into_response();
        }
        return *response;
    }
    // Reconnecting renews the browser's own session, so its open tabs stay valid.
    let mut cookies = Vec::new();
    let csrf = match (auth.session(&headers), cookie(&headers, SESSION)) {
        (Some(session), Some(secret)) => {
            cookies.push((SESSION, secret.to_owned(), BROWSER_SESSION_AGE));
            session.csrf
        }
        _ => {
            let agent = headers
                .get(hyper::header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            match auth.start(device_name(agent), ControllerSignIn::AccessToken, peer.ip()) {
                Ok((secret, csrf)) => {
                    cookies.push((SESSION, secret, BROWSER_SESSION_AGE));
                    csrf
                }
                Err(error) => return error.into_response(),
            }
        }
    };
    auth.saved().await;
    let mut response = if wants_json(&headers) {
        json_response(StatusCode::OK, json!({"csrf":csrf}))
    } else {
        axum::response::Redirect::to("/").into_response()
    };
    set_cookies(&mut response, &headers, &cookies);
    response
}

/// The first browser of a headless Rufin given no token signs in with one click.
pub(crate) async fn first_visit(
    Extension(auth): Extension<Arc<Authorization>>,
    Extension(peer): Extension<SocketAddr>,
    headers: hyper::HeaderMap,
) -> Response<Body> {
    if !auth.first_visit_open() {
        return axum::response::Redirect::to("/").into_response();
    }
    let agent = headers
        .get(hyper::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let secret = match auth.start(device_name(agent), ControllerSignIn::FirstVisit, peer.ip()) {
        Ok((secret, _)) => secret,
        Err(error) => return error.into_response(),
    };
    auth.saved().await;
    let mut response = axum::response::Redirect::to("/").into_response();
    set_cookies(
        &mut response,
        &headers,
        &[(SESSION, secret, BROWSER_SESSION_AGE)],
    );
    response
}

pub(crate) async fn logout(
    Extension(auth): Extension<Arc<Authorization>>,
    headers: hyper::HeaderMap,
    axum::Form(form): axum::Form<HashMap<String, String>>,
) -> Result<Response<Body>, Error> {
    let session = form_session(&auth, &headers, &form)?;
    auth.remove(&session.id);
    auth.saved().await;
    let mut response = axum::response::Redirect::to("/").into_response();
    set_cookies(&mut response, &headers, &[(SESSION, String::new(), 0)]);
    Ok(response)
}

/// What a browser that is not signed in polls: its code, or its session once approved.
pub(crate) async fn quick_connect_status(
    Extension(auth): Extension<Arc<Authorization>>,
    Extension(peer): Extension<SocketAddr>,
    headers: hyper::HeaderMap,
) -> Result<Response<Body>, Error> {
    let mut cookies = Vec::new();
    let value = if let Some(session) = auth.session(&headers) {
        json!({"csrf": session.csrf})
    } else {
        match auth.quick_connect(&headers, peer.ip(), &mut cookies)? {
            QuickConnect::SignedIn { csrf } => {
                auth.saved().await;
                json!({"csrf": csrf})
            }
            QuickConnect::Waiting { code, remaining } => {
                json!({"code": code, "seconds": remaining.as_secs()})
            }
        }
    };
    let mut response = json_response(StatusCode::OK, value);
    set_cookies(&mut response, &headers, &cookies);
    response
        .headers_mut()
        .insert(hyper::header::CACHE_CONTROL, "no-store".parse().unwrap());
    Ok(response)
}

/// The signed-in devices and Quick Connect approvals, for API clients and signed-in browsers.
pub(crate) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/controller/sessions", get(list_sessions))
        .route(
            "/api/controller/sessions/{id}",
            axum::routing::delete(remove_session).post(remove_session),
        )
        .route(
            "/api/controller/quick-connect/{code}",
            get(quick_connect_request).post(approve),
        )
}

async fn list_sessions(
    Extension(auth): Extension<Arc<Authorization>>,
    current: Option<Extension<BrowserSession>>,
) -> Response<Body> {
    let mut sessions = auth.sessions.borrow().clone();
    sessions.sort_by(|a, b| {
        b.last_seen
            .cmp(&a.last_seen)
            .then(b.signed_in.cmp(&a.signed_in))
    });
    let current = current.map(|Extension(session)| session.id);
    json_response(
        StatusCode::OK,
        json!({"sessions": sessions.iter().map(|session| json!({
            "id": session.id,
            "name": session.name,
            "summary": session_summary(session),
            "current": current.as_deref() == Some(session.id.as_str()),
        })).collect::<Vec<_>>()}),
    )
}

async fn remove_session(
    Extension(auth): Extension<Arc<Authorization>>,
    Path(id): Path<String>,
) -> Result<Response<Body>, Error> {
    if !auth.remove(&id) {
        return Err(error(
            StatusCode::NOT_FOUND,
            localization::tr("This device is not signed in"),
        ));
    }
    auth.saved().await;
    Ok(super::accepted())
}

fn unknown_code() -> Error {
    error(
        StatusCode::NOT_FOUND,
        localization::tr("This code is not valid or has expired"),
    )
}

async fn quick_connect_request(
    Extension(auth): Extension<Arc<Authorization>>,
    Path(code): Path<String>,
) -> Result<Response<Body>, Error> {
    let request = auth.quick_connect_request(&code).ok_or_else(unknown_code)?;
    Ok(json_response(
        StatusCode::OK,
        json!({"name": request.name, "address": request.address.to_string()}),
    ))
}

async fn approve(
    Extension(auth): Extension<Arc<Authorization>>,
    Path(code): Path<String>,
) -> Result<Response<Body>, Error> {
    if !auth.approve(&code) {
        return Err(unknown_code());
    }
    Ok(super::accepted())
}

#[cfg(test)]
mod authentication_tests {
    use super::*;

    #[test]
    fn the_first_visit_ends_with_the_first_sign_in_for_good() {
        let authorization = Authorization::new("valid", Vec::new(), None);
        assert!(
            !authorization.first_visit_open(),
            "only a headless Rufin given no token"
        );
        authorization.allow_first_visit();
        assert!(authorization.first_visit_open());
        let (secret, _) = authorization
            .start(
                "Browser".into(),
                ControllerSignIn::FirstVisit,
                "192.0.2.1".parse().unwrap(),
            )
            .unwrap();
        assert!(!authorization.first_visit_open());
        let id = authorization.sessions.borrow()[0].id.clone();
        authorization.remove(&id);
        assert!(!secret.is_empty());
        assert!(
            !authorization.first_visit_open(),
            "signing everyone out does not open it again"
        );
    }

    #[test]
    fn failed_attempts_expire_and_are_separate_for_each_address() {
        let authorization = Authorization::new("valid", Vec::new(), None);
        let address = "127.0.0.1".parse().unwrap();
        let now = Instant::now();
        for _ in 0..10 {
            assert_eq!(
                authorization
                    .check(address, None, now)
                    .unwrap_err()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        let rejected = authorization
            .check(address, Some("Bearer valid"), now)
            .unwrap_err();
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(rejected.headers()["retry-after"], "60");
        assert!(
            authorization
                .check("::1".parse().unwrap(), Some("Bearer valid"), now)
                .is_ok()
        );
        let rejected = authorization
            .check(address, None, now + Duration::from_secs(59))
            .unwrap_err();
        assert_eq!(rejected.headers()["retry-after"], "1");
        assert!(
            authorization
                .check(address, Some("Bearer valid"), now + Duration::from_secs(60))
                .is_ok()
        );
    }

    #[test]
    fn successful_authentication_clears_previous_failures() {
        let authorization = Authorization::new("valid", Vec::new(), None);
        let address = "127.0.0.1".parse().unwrap();
        let now = Instant::now();
        for _ in 0..2 {
            for _ in 0..9 {
                assert_eq!(
                    authorization
                        .check(address, None, now)
                        .unwrap_err()
                        .status(),
                    StatusCode::UNAUTHORIZED
                );
            }
            assert!(
                authorization
                    .check(address, Some("Bearer valid"), now)
                    .is_ok()
            );
        }
    }

    #[test]
    fn an_approved_code_signs_the_browser_in_until_its_session_is_removed() {
        let authorization = Authorization::new("valid", Vec::new(), None);
        let address: IpAddr = "192.168.1.5".parse().unwrap();
        let mut headers = hyper::HeaderMap::new();
        headers.insert(hyper::header::HOST, "rufin.test:1717".parse().unwrap());
        headers.insert(
            hyper::header::USER_AGENT,
            "Mozilla/5.0 (Android 15; Mobile; rv:140.0) Gecko/140.0 Firefox/140.0"
                .parse()
                .unwrap(),
        );
        let mut cookies = Vec::new();
        let Ok(QuickConnect::Waiting { code, .. }) =
            authorization.quick_connect(&headers, address, &mut cookies)
        else {
            panic!("a new browser gets a code");
        };
        let (_, waiting, _) = cookies.pop().unwrap();
        headers.insert(
            hyper::header::COOKIE,
            format!("rufin-quick-connect-1717={waiting}")
                .parse()
                .unwrap(),
        );
        let request = authorization.quick_connect_request(&code).unwrap();
        assert_eq!(request.name, "Firefox on Android");
        assert!(matches!(
            authorization.quick_connect(&headers, address, &mut Vec::new()),
            Ok(QuickConnect::Waiting { code: same, .. }) if same == code
        ));
        let (first, last) = code.split_at(3);
        assert!(authorization.approve(&format!("{first} {last}")));
        let mut cookies = Vec::new();
        let Ok(QuickConnect::SignedIn { csrf }) =
            authorization.quick_connect(&headers, address, &mut cookies)
        else {
            panic!("an approved code signs in");
        };
        let (_, secret, _) = cookies.iter().find(|cookie| cookie.0 == SESSION).unwrap();
        headers.insert(
            hyper::header::COOKIE,
            format!("rufin-session-1717={secret}").parse().unwrap(),
        );
        let session = authorization.session(&headers).unwrap();
        assert_eq!(session.csrf, csrf);
        assert!(authorization.quick_connect_request(&code).is_none());
        assert!(authorization.remove(&session.id));
        assert!(authorization.session(&headers).is_none());
    }
}
