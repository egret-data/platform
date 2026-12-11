//! Double-submit CSRF: mutating requests must echo the CSRF cookie in a header.

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::cookie::{
    clear_duplicate_cookie_headers, has_duplicate_egret_cookie, read_csrf, secure_cookies,
    COOKIE_CONFLICT_HEADER, CSRF_HEADER, DUPLICATE_COOKIE_HELP,
};

/// Reject mutating requests whose `X-Egret-CSRF` header is missing or ≠ the CSRF cookie.
/// Safe methods pass through. Pre-auth POSTs (login/oidc) are mounted on a router without
/// this layer, so they are not affected.
pub async fn csrf_layer(jar: CookieJar, request: Request, next: Next) -> Response {
    // Plain-http deployments cannot use `__Host-`; a duplicated name means a tossed cookie.
    // Every refusal that follows (this layer's 403, or the extractor's 401/403 further in)
    // also expires the egret cookies, so the user is not locked out for good (KI-179).
    let tossed = !secure_cookies() && has_duplicate_egret_cookie(request.headers());
    let clears = if tossed {
        clear_duplicate_cookie_headers(request.headers(), request.uri().path())
    } else {
        Vec::new()
    };
    let refuse = |status: StatusCode, mut resp: Response| -> Response {
        if tossed && (status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN) {
            let h = resp.headers_mut();
            for c in &clears {
                h.append(axum::http::header::SET_COOKIE, c.clone());
            }
            h.insert(
                COOKIE_CONFLICT_HEADER,
                axum::http::HeaderValue::from_static("1"),
            );
        }
        resp
    };

    let method = request.method();
    let is_mutating = matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if !is_mutating {
        let resp = next.run(request).await;
        let status = resp.status();
        return refuse(status, resp);
    }

    if tossed {
        let resp = (StatusCode::FORBIDDEN, DUPLICATE_COOKIE_HELP).into_response();
        return refuse(StatusCode::FORBIDDEN, resp);
    }
    let cookie_val = read_csrf(&jar, secure_cookies()).map(|c| c.value().to_string());
    let header_val = request
        .headers()
        .get(CSRF_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    match (cookie_val, header_val) {
        (Some(c), Some(h)) if c == h && !c.is_empty() => {
            let resp = next.run(request).await;
            let status = resp.status();
            refuse(status, resp)
        }
        _ => (StatusCode::FORBIDDEN, "csrf check failed").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use axum::routing::post;
    use axum::Router;
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_tossed_duplicate_csrf_cookie_is_refused_over_plain_http() {
        let status = |cookie: &'static str, hdr: &'static str| async move {
            app()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/m")
                        .header("cookie", cookie)
                        .header("x-egret-csrf", hdr)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
        };
        // Tossed value first, as a browser orders an older, broader-scope cookie.
        assert_eq!(
            status("egret_csrf=evil; egret_csrf=real", "evil").await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status("egret_csrf=evil; egret_csrf=real", "real").await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(status("egret_csrf=real", "real").await, StatusCode::OK);
    }

    fn app() -> Router {
        Router::new()
            .route("/m", post(|| async { "ok" }))
            .layer(axum::middleware::from_fn(csrf_layer))
    }

    #[tokio::test]
    async fn rejects_post_without_matching_header() {
        let resp = app()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/m")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn allows_post_with_matching_cookie_and_header() {
        let resp = app()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/m")
                    .header("cookie", "egret_csrf=abc")
                    .header("x-egret-csrf", "abc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn allows_get_without_csrf() {
        let app = Router::new()
            .route("/g", axum::routing::get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(csrf_layer));
        let resp = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/g")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
