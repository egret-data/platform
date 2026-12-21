//! The request's correlation id is a field of its tracing span.
//!
//! Its own test binary for the reason `egret-auth/tests/provenance_log_escapes.rs`
//! and `egret-dataapi/tests/serving_guard_logs.rs` give: `tracing` caches each
//! callsite's interest process-wide while `set_default` is thread-local, so a
//! parallel test in the same binary can cache the span/event callsite disabled
//! before this test's subscriber sees it.

use axum::body::Body;
use axum::http::Request;
use egret_server::{build_router, AppState};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(self.0.clone())
    }
}

#[tokio::test]
async fn the_request_id_is_a_field_of_the_request_span() {
    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(capture.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let res = build_router(AppState::without_db())
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header("x-request-id", "trace-the-span")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    drop(guard);

    let header_id = res
        .headers()
        .get("x-request-id")
        .expect("response carries x-request-id")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(header_id, "trace-the-span");

    let logs = String::from_utf8(capture.0.lock().expect("log lock").clone())
        .expect("log output is utf-8");
    assert!(
        logs.contains("request{"),
        "no request span was created:\n{logs}"
    );
    assert!(
        logs.contains("request_id=trace-the-span"),
        "the request span does not carry the id the response carries:\n{logs}"
    );
}
