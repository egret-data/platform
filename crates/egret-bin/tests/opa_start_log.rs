//! Governance SP2b Task 10: a default install logs the idle OPA surface and no error.
//!
//! This is its own test binary on purpose. It reads what the `tracing` callsite
//! `OPA surface idle` emits through a scoped subscriber, and a callsite is registered
//! once per process: when a sibling test in the same binary reaches it first on another
//! thread with no subscriber installed, the callsite is cached as disabled and this
//! test reads an empty log. Alone in its binary, nothing can get there first.

use std::sync::Arc;
use std::time::Duration;

use egret_bin::start_opa_from_config;
use egret_config::GovernanceConfig;
use tokio_util::sync::CancellationToken;

fn unreachable_pool() -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://egret:egret@127.0.0.1:1/egret")
        .expect("lazy pool")
}

/// A `MakeWriter` that keeps what the subscriber formats, to read the levels.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

#[tokio::test]
async fn the_default_config_starts_nothing_without_the_ranger_surface_and_logs_no_error() {
    // Arrange
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();

    // Act: no verifier, which is what `ranger.enabled = false` leaves
    let started = tracing::subscriber::with_default(subscriber, || {
        start_opa_from_config(
            &GovernanceConfig::default(),
            None,
            unreachable_pool(),
            &CancellationToken::new(),
        )
    });

    // Assert: a default install must not log an error for a state it is meant to be in
    assert!(started.is_none());
    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("OPA surface idle"), "{log}");
    assert!(!log.contains("ERROR"), "{log}");
}
