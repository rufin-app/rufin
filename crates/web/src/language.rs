//! The language a page is answered in: Rufin's chosen one, or, while Rufin follows the system,
//! the browser's own. The request's handler, its blocking jobs (`blocking`) and its response
//! body, event streams included, all run in it, so every text the page gets is in it.

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, HttpBody};
use axum::extract::State;
use axum::middleware::Next;
use bytes::Bytes;
use hyper::body::Frame;
use hyper::{Request, Response};
use localization::Language;
use rufin_core::runtime::ProductHandles;

pub(crate) async fn request_language(
    State(products): State<ProductHandles>,
    request: Request<Body>,
    next: Next,
) -> Response<Body> {
    let chosen = localization::process_language(&products.settings.load().appearance.language);
    let language = match chosen {
        Some(id) => localization::language(&id),
        None => request
            .headers()
            .get(hyper::header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok())
            .and_then(localization::accepted_language),
    };
    let response = localization::in_language(language.clone(), next.run(request)).await;
    response.map(|inner| Body::new(InLanguageBody { language, inner }))
}

/// A response body read in its request's language.
struct InLanguageBody {
    language: Option<Language>,
    inner: Body,
}

impl HttpBody for InLanguageBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let language = self.language.clone();
        localization::with_language(language, || Pin::new(&mut self.inner).poll_frame(context))
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// A blocking job of the request at hand, in its language.
pub(crate) fn blocking<R: Send + 'static>(
    work: impl FnOnce() -> R + Send + 'static,
) -> tokio::task::JoinHandle<R> {
    tokio::task::spawn_blocking(localization::carried(work))
}
