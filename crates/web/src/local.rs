//! The API for this user's own `rufin` commands, on a socket or pipe only they can open: the
//! same routes without a token, and the files a command line names.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::{Extension, Router, body::Body, routing::post};
use hyper::{Request, Response, StatusCode};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;

use rufin_core::runtime::ProductHandles;

use super::{Authorization, Error, Pages, bad_request, body, json_response, media, routes};

/// Files and addresses a command line named, as addresses, with the desktop's permission to
/// raise a window when the command came with one.
pub struct OpenRequest {
    pub files: Vec<String>,
    pub activation: Option<String>,
}

/// How the host opens them: its window has a say where there is one.
pub type Open = Arc<
    dyn Fn(OpenRequest) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync,
>;

/// Serves `rufin` commands for as long as it is kept. A Rufin that cannot listen runs on
/// without them.
pub struct Local(tokio::task::JoinHandle<()>);

impl Local {
    pub fn start(products: ProductHandles, open: Open) -> Self {
        Self(products.runtime.clone().spawn(async move {
            if let Err(error) = serve(products, open).await {
                tracing::warn!(%error, "rufin commands cannot reach this Rufin");
            }
        }))
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(products: ProductHandles, open: Open) -> std::io::Result<()> {
    let endpoint = cli::endpoint()
        .ok_or_else(|| std::io::Error::other("Rufin's folders could not be found"))?;
    let router = routes()
        .merge(media::routes())
        .route("/api/open", post(open_files))
        .layer(Extension(open))
        // No browser signs in here, so the list of them never changes.
        .layer(Extension(Arc::new(Authorization::new(
            "",
            Vec::new(),
            None,
        ))))
        .layer(Extension(Pages::default()))
        .with_state(products);
    let mut connections = JoinSet::new();
    #[cfg(unix)]
    {
        let (listener, _removed) = unix::bind(&endpoint)?;
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    connections.spawn(connection(accepted?.0, router.clone()));
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        // The first instance fails when another Rufin on this profile already listens.
        let mut pipe = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&endpoint)?;
        loop {
            tokio::select! {
                connected = pipe.connect() => {
                    connected?;
                    let client = std::mem::replace(&mut pipe, ServerOptions::new().create(&endpoint)?);
                    connections.spawn(connection(client, router.clone()));
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    }
}

async fn connection(stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, router: Router) {
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}

#[derive(Deserialize)]
struct OpenInput {
    files: Vec<String>,
    #[serde(default)]
    activation: Option<String>,
}

async fn open_files(
    Extension(open): Extension<Open>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let OpenInput { files, activation } = body(request).await?;
    open(OpenRequest { files, activation })
        .await
        .map_err(bad_request)?;
    Ok(json_response(StatusCode::OK, json!({"opened": true})))
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    use tokio::net::UnixListener;

    /// Takes the socket file away when Rufin stops listening.
    pub(super) struct Removed(PathBuf);

    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    pub(super) fn bind(path: &Path) -> std::io::Result<(UnixListener, Removed)> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let listener = match UnixListener::bind(path) {
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                // A Rufin that answers there keeps it; a file nothing answers is left over.
                if std::os::unix::net::UnixStream::connect(path).is_ok() {
                    return Err(error);
                }
                std::fs::remove_file(path)?;
                UnixListener::bind(path)?
            }
            bound => bound?,
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok((listener, Removed(path.to_owned())))
    }
}
