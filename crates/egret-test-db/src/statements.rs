//! The statements a piece of code runs, for tests that pin what a request costs.
//!
//! sqlx logs one `sqlx::query` event per statement, its own included: a connection that
//! meets an extension type for the first time (`users.email` is `citext`) looks the type up
//! before it goes on. Which connection a request gets depends on the load of the machine, so
//! that lookup made equal counts differ by one. It is the driver's, not the code's, and is
//! the only statement left out here.

use std::cell::RefCell;

use tracing_subscriber::layer::SubscriberExt as _;

thread_local! {
    static SEEN: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

struct Capture;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        SEEN.with(|seen| {
            if let Some(seen) = seen.borrow_mut().as_mut() {
                let mut sql = Sql(String::new());
                event.record(&mut sql);
                // The alias of sqlx-postgres' type lookup, and the check of the pool
                // (`egret_metastore::guard_pool`) before it hands a connection out.
                if !sql.0.contains("type_lookup") && !sql.0.contains("pool_check") {
                    seen.push(sql.0);
                }
            }
        });
    }
}

struct Sql(String);

impl tracing::field::Visit for Sql {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if matches!(field.name(), "summary" | "db.statement") {
            self.0.push_str(&format!("{value:?} "));
        }
    }
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if matches!(field.name(), "summary" | "db.statement") {
            self.0.push_str(value);
            self.0.push(' ');
        }
    }
}

/// What `run` answers and the SQL of the statements it ran on this thread. A `#[tokio::test]`
/// runtime has one thread, so the tasks `run` starts are seen and no other test is.
///
/// Installs the binary's global subscriber the first time: a thread's own subscriber loses
/// events whose callsite another thread met first.
pub async fn capture<T>(run: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let subscriber =
            tracing_subscriber::registry().with(tracing_subscriber::Layer::with_filter(
                Capture,
                tracing_subscriber::filter::Targets::new()
                    .with_target("sqlx::query", tracing::Level::TRACE),
            ));
        tracing::subscriber::set_global_default(subscriber)
            .expect("no other global subscriber in this test binary");
    });
    SEEN.with(|seen| *seen.borrow_mut() = Some(Vec::new()));
    let out = run.await;
    let seen = SEEN.with(|seen| seen.borrow_mut().take());
    (out, seen.unwrap_or_default())
}
