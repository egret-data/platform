//! Live Trino check for `Connector::query_progress` (B8). Self-skips unless
//! `EGRET_TEST_TRINO_URL` is set (the demo stack's Trino, which has
//! `tpch.sf10`). While a heavy `tpch.sf10.orders` statement runs, the progress
//! read through the query id the statement reported must rise above 0 before the
//! statement returns.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egret_query::execution::connector::{build_connector, ConnSpec};
use egret_query::{ConnOptions, Engine};
use egret_query_api::Limits;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn progress_rises_while_a_tpch_sf10_orders_statement_runs() {
    let Some(base) = std::env::var("EGRET_TEST_TRINO_URL").ok() else {
        eprintln!("skip");
        return;
    };
    let url = url::Url::parse(&base).unwrap();
    let spec = ConnSpec {
        engine: Engine::Trino,
        host: url.host_str().unwrap().to_string(),
        port: i32::from(url.port().unwrap_or(8080)),
        options: ConnOptions {
            user: Some("admin".into()),
            http_scheme: Some(url.scheme().to_string()),
            ..Default::default()
        },
        secret: None,
        session_user: None,
        bearer_token: None,
    };
    let connector: Arc<dyn egret_query::execution::connector::Connector> =
        Arc::from(build_connector(&spec));
    let id: Arc<Mutex<Option<String>>> = Arc::default();
    let runner = {
        let (c, id) = (Arc::clone(&connector), Arc::clone(&id));
        tokio::spawn(async move {
            let started = move |q: String| *id.lock().unwrap() = Some(q);
            c.execute_tracked(
                "SELECT orderkey, rn FROM (SELECT orderkey, row_number() OVER (ORDER BY orderkey DESC) AS rn FROM tpch.sf10.orders) WHERE rn % 10000 = 1",
                &[],
                &Limits {
                    max_rows: 10_000,
                    timeout: Duration::from_secs(300),
                },
                CancellationToken::new(),
                &started,
            )
            .await
        })
    };
    let began = Instant::now();
    let mut seen: Vec<f32> = Vec::new();
    while !runner.is_finished() && began.elapsed() < Duration::from_secs(300) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let q = id.lock().unwrap().clone();
        if let Some(q) = q {
            // A read racing the statement's end may fail; the poller ignores that too.
            match connector.query_progress(&q).await {
                Ok(Some(p)) => {
                    eprintln!("progress {p:.3} at {:?}", began.elapsed());
                    seen.push(p);
                }
                Ok(None) => {}
                Err(e) => eprintln!("progress read failed: {e}"),
            }
        }
    }
    runner.await.unwrap().expect("the statement ran");
    assert!(
        seen.iter().any(|p| *p > 0.0),
        "no progress seen before the statement returned: {seen:?}"
    );
}
