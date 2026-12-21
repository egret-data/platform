//! Per-request correlation id: the `x-request-id` response header and the
//! request's tracing span field.
//!
//! Every response the platform server emits — health, `/api/*`, extractor
//! rejections, the CSRF 403, the same-site 403, and the 404 fallback — carries
//! `x-request-id`. A caller quoting that id and an operator grepping the logs
//! for it reach the same request: the id is a field of the request's span, so
//! every event emitted while handling the request carries it.
//!
//! An inbound `x-request-id` is adopted only when it is a single value of at
//! most 64 characters drawn from `[A-Za-z0-9._-]`; anything else is dropped
//! before `SetRequestIdLayer` can adopt it, and a fresh UUID replaces it. This
//! keeps an untrusted header from injecting control characters or forging a
//! log line. Duplicate values are rejected for the same reason: two ids for one
//! request would make the response header and the log line disagree.

use axum::extract::Request;
use axum::http::HeaderName;
use axum::middleware::Next;
use axum::response::Response;
use axum::Router;
use tower_http::request_id::{
    MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::trace::TraceLayer;
use tracing::Span;

/// Header carrying the correlation id on requests and responses.
pub(crate) const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// Longest inbound id accepted; anything longer is replaced with a fresh UUID.
const MAX_REQUEST_ID_LEN: usize = 64;

/// Whether `value` may be adopted as a request id: non-empty, at most 64
/// characters, and every byte in `[A-Za-z0-9._-]`.
pub(crate) fn is_valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REQUEST_ID_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Outermost layer: remove an inbound `x-request-id` that [`is_valid_request_id`]
/// rejects (or that arrives more than once), so `SetRequestIdLayer` mints a UUID.
async fn sanitize_incoming_id(mut req: Request, next: Next) -> Response {
    let valid = {
        let mut values = req.headers().get_all(&REQUEST_ID_HEADER).iter();
        let first = values.next().and_then(|v| v.to_str().ok());
        let exactly_one = values.next().is_none();
        exactly_one && first.is_some_and(is_valid_request_id)
    };
    if !valid {
        req.headers_mut().remove(&REQUEST_ID_HEADER);
    }
    next.run(req).await
}

/// The request's tracing span, with the correlation id as the `request_id`
/// field. `SetRequestIdLayer` has already inserted the `RequestId` extension
/// (adopted inbound value or fresh UUID) by the time this runs.
fn request_span<B>(req: &axum::http::Request<B>) -> Span {
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok())
        .unwrap_or("");
    tracing::info_span!(
        "request",
        request_id = %request_id,
        method = %req.method(),
        uri = %req.uri().path(),
    )
}

/// Wrap `router` so every response carries `x-request-id` and every request
/// runs inside a span carrying that id.
///
/// Layer order, outermost first:
/// 1. [`sanitize_incoming_id`] drops invalid inbound headers.
/// 2. `SetRequestIdLayer` adopts a valid inbound header or mints a UUID.
/// 3. `TraceLayer` creates the `request` span with `request_id`.
/// 4. `PropagateRequestIdLayer` copies the request's id onto the response.
pub(crate) fn with_request_id(router: Router) -> Router {
    router
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|req: &axum::http::Request<axum::body::Body>| request_span(req)),
        )
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(axum::middleware::from_fn(sanitize_incoming_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowed_alphabet_and_length_bound_are_pinned() {
        assert!(is_valid_request_id("a"));
        assert!(is_valid_request_id("Az09._-"));
        assert!(is_valid_request_id(&"a".repeat(64)));

        assert!(!is_valid_request_id(""));
        assert!(!is_valid_request_id(&"a".repeat(65)));
        assert!(!is_valid_request_id("has space"));
        assert!(!is_valid_request_id("id/with:slash"));
        // CR/LF cannot be represented in an HTTP `HeaderValue`, so this is the
        // layer that pins their rejection; the HTTP-level test covers the
        // invalid values a client can actually put on the wire.
        assert!(!is_valid_request_id("abc\r\nX-Injected: 1"));
        assert!(!is_valid_request_id("abc\ndef"));
        assert!(!is_valid_request_id("abc\u{7f}"));
    }
}
