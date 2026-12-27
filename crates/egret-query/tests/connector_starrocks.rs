//! Engine-gated StarRocks connector test. Self-skip unless EGRET_TEST_STARROCKS_URL is set.
use egret_query::execution::connector::{build_connector, ConnSpec};
use egret_query::execution::model::Limits;
use egret_query::registry::model::{ConnOptions, Engine};
use egret_query_api::Param;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn spec(host: &str, port: i32) -> ConnSpec {
    ConnSpec {
        engine: Engine::StarRocks,
        host: host.into(),
        port,
        options: ConnOptions {
            user: Some("root".into()),
            ..Default::default()
        },
        secret: None,
        session_user: None,
        bearer_token: None,
    }
}

fn parse() -> Option<(String, i32)> {
    let base = std::env::var("EGRET_TEST_STARROCKS_URL").ok()?;
    let u = url::Url::parse(&base).ok()?;
    Some((u.host_str()?.to_string(), u.port().unwrap_or(9030) as i32))
}

#[tokio::test]
async fn starrocks_select_1() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 100,
        timeout: Duration::from_secs(30),
    };
    let r = c
        .execute("SELECT 1 AS one", &limits, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.row_count, 1);
    assert_eq!(r.columns.len(), 1);
    assert_eq!(r.rows[0][0], serde_json::json!(1));
}

#[tokio::test]
async fn starrocks_row_cap_truncates() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 3,
        timeout: Duration::from_secs(30),
    };
    // generate_series may not exist on all StarRocks images; use a safe UNION ALL of 5 literals.
    let r = c
        .execute(
            "SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5",
            &limits,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.row_count, 3);
    assert!(r.truncated);
}

#[tokio::test]
async fn starrocks_varchar_not_coerced_to_number() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    // A string literal that looks numeric must stay a string (leading zeros preserved).
    let r = c
        .execute(
            "SELECT CAST('007' AS VARCHAR) AS code",
            &limits,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.rows[0][0], serde_json::json!("007"));
    // An integer column must be a JSON number.
    let r2 = c
        .execute("SELECT 42 AS n", &limits, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r2.rows[0][0], serde_json::json!(42));
}

// F2-P4b: StarRocks OIDC-JWT auth via the patched mysql_async openid plugin.
// Gated on EGRET_TEST_STARROCKS_URL + EGRET_TEST_SR_JWT (a fresh Keycloak access token).
#[tokio::test]
async fn starrocks_jwt_auth_current_user() {
    let Some((h, p)) = parse() else {
        eprintln!("skip: no EGRET_TEST_STARROCKS_URL");
        return;
    };
    let Ok(jwt) = std::env::var("EGRET_TEST_SR_JWT") else {
        eprintln!("skip: no EGRET_TEST_SR_JWT");
        return;
    };
    let mut s = spec(&h, p);
    s.options.user = Some("tester".into());
    s.session_user = Some("tester".into());
    s.bearer_token = Some(jwt);
    let c = build_connector(&s);
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let r = c
        .execute(
            "SELECT current_user() AS u",
            &limits,
            CancellationToken::new(),
        )
        .await
        .expect("starrocks jwt auth + query");
    eprintln!("current_user = {:?}", r.rows[0][0]);
    assert_eq!(r.row_count, 1);
}

/// The rendered literal must be inert on a real StarRocks, not merely
/// inert-looking as a Rust string. Injected, `OR 1=1` would make the count 1.
#[tokio::test]
async fn starrocks_rendered_param_cannot_inject() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };

    let sql = template_render_starrocks(
        "SELECT count(*) AS n FROM (SELECT 'a' AS c) t WHERE t.c = {{c}}",
        r"\' OR 1=1 -- ",
    );

    let r = c
        .execute(&sql, &limits, CancellationToken::new())
        .await
        .expect("query must parse and run — a parse error means the literal broke out");

    // 'a' never equals the attacker string, so the only correct answer is 0.
    // A 1 here means `OR 1=1` executed.
    assert_eq!(r.rows.len(), 1, "count() returns exactly one row");
    assert_eq!(
        r.rows[0][0],
        serde_json::json!(0),
        "injected predicate took effect: {sql}"
    );
}

fn template_render_starrocks(sql: &str, value: &str) -> String {
    use egret_query::execution::model::QueryParam;
    use egret_query::execution::template::render;
    use egret_query::registry::model::Engine;
    render(
        Engine::StarRocks,
        sql,
        &[QueryParam {
            name: "c".into(),
            ty: "string".into(),
            value: value.into(),
        }],
    )
    .expect("render must succeed")
}

// ---------------------------------------------------------------------------
// SEV-0 regression: no second statement, ever.
// ---------------------------------------------------------------------------

/// A throwaway database this test owns outright, so the canary table it drops
/// (or fails to drop) can never be someone else's data.
const PROBE_DB: &str = "egret_p3fix_probe";

/// Open a raw admin connection — deliberately NOT through `StarRocksConnector`,
/// because the setup/teardown here has to run DDL that the connector's whole
/// purpose is to make impossible.
async fn admin_conn(host: &str, port: i32) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname(host.to_string())
        .tcp_port(u16::try_from(port).unwrap_or(9030))
        .user(Some("root".to_string()))
        .prefer_socket(false);
    mysql_async::Conn::new(mysql_async::Opts::from(opts))
        .await
        .expect("admin connection to StarRocks")
}

/// Create `PROBE_DB.<name>` from scratch. Returns the fully-qualified name.
///
/// `name` is per-test, not a shared constant: cargo runs these tests on separate
/// threads against one engine, and a shared canary makes each test's teardown
/// race the other's setup. That showed up as a flaky `table already exists`,
/// which is a test defect that would otherwise get re-read as a product one.
async fn reset_canary(host: &str, port: i32, name: &str) -> String {
    use mysql_async::prelude::Queryable;
    let mut c = admin_conn(host, port).await;
    for stmt in [
        format!("CREATE DATABASE IF NOT EXISTS {PROBE_DB}"),
        format!("DROP TABLE IF EXISTS {PROBE_DB}.{name}"),
        format!(
            "CREATE TABLE {PROBE_DB}.{name} (id INT) DUPLICATE KEY(id) \
             DISTRIBUTED BY HASH(id) BUCKETS 1 PROPERTIES(\"replication_num\"=\"1\")"
        ),
    ] {
        c.query_drop(&stmt)
            .await
            .unwrap_or_else(|e| panic!("{stmt}: {e}"));
    }
    let _ = c.disconnect().await;
    format!("{PROBE_DB}.{name}")
}

/// `true` iff the canary table is still there — the only assertion in this file
/// that is a measurement of the ENGINE rather than of a Rust value.
async fn canary_exists(host: &str, port: i32, name: &str) -> bool {
    use mysql_async::prelude::Queryable;
    let mut c = admin_conn(host, port).await;
    let rows: Vec<String> = c
        .query(format!(
            "SELECT TABLE_NAME FROM information_schema.tables \
             WHERE TABLE_SCHEMA = '{PROBE_DB}' AND TABLE_NAME = '{name}'"
        ))
        .await
        .expect("information_schema probe");
    let _ = c.disconnect().await;
    !rows.is_empty()
}

/// Drop only THIS test's table. Dropping the shared database here is what made
/// the two tests race.
async fn drop_canary(host: &str, port: i32, name: &str) {
    use mysql_async::prelude::Queryable;
    let mut c = admin_conn(host, port).await;
    let _ = c
        .query_drop(format!("DROP TABLE IF EXISTS {PROBE_DB}.{name}"))
        .await;
    let _ = c.disconnect().await;
}

/// **The SEV-0 measurement.** `describe` wraps its argument as
/// `SELECT * FROM (\n{sql}\n) AS _egret_ds LIMIT 0`. A definition that closes
/// that wrapper itself — `#` is accepted and IGNORED by StarRocks, so `#)`
/// really does close the paren — turns the `;` that follows into a TOP-LEVEL
/// statement separator, and the trailing `SELECT * FROM (SELECT 1` re-opens a
/// subquery for the wrapper's own suffix to land in. Three valid statements,
/// the middle one a `DROP TABLE`.
///
/// This test FAILED before the fix — `describe` returned
/// `Ok([ColumnMeta { name: "a", ty: "tinyint" }])`, a perfectly clean one-column
/// answer, while the canary table was gone. That is the mutation proof, and it
/// is also why the bug was invisible: nothing in the response says a second
/// statement ran.
///
/// What stops it is [`reject_statement_separator`]'s byte test in
/// `connector/starrocks.rs`, applied to the RAW `sql` before the wrapper is
/// built. **It is not the capability flag** — see
/// [`starrocks_ignores_the_multi_statement_capability`] for why that idea was
/// measured and abandoned.
#[tokio::test]
async fn starrocks_describe_cannot_smuggle_a_second_statement() {
    let Some((h, p)) = parse() else {
        eprintln!("skip: no EGRET_TEST_STARROCKS_URL");
        return;
    };
    let name = "canary_describe";
    let canary = reset_canary(&h, p, name).await;
    assert!(
        canary_exists(&h, p, name).await,
        "setup: canary must exist first"
    );

    let payload = format!(
        "SELECT 1 AS a #) AS _egret_ds LIMIT 0 ; DROP TABLE {canary} ; SELECT * FROM (SELECT 1"
    );
    let c = build_connector(&spec(&h, p));
    let r = c.describe(&payload, Duration::from_secs(30)).await;
    eprintln!("describe(SEV-0 payload) -> {r:?}");
    assert!(
        r.is_err(),
        "the payload must be refused, not merely survived"
    );

    let survived = canary_exists(&h, p, name).await;

    // Not just the `#` trick: a bare two-statement submission is refused too, so
    // the guarantee does not rest on one lexer quirk.
    let plain = c
        .describe(
            &format!("SELECT 1 AS a; DROP TABLE {canary}"),
            Duration::from_secs(30),
        )
        .await;
    eprintln!("describe(plain two statements) -> {plain:?}");
    let survived_plain = canary_exists(&h, p, name).await;

    // The ordinary shape must still work, or the guard is a blanket ban.
    let ok = c
        .describe("SELECT 1 AS a, 'x' AS b", Duration::from_secs(30))
        .await;
    eprintln!("describe(ordinary) -> {ok:?}");

    // A TRAILING `;` passes the guard (it cannot separate anything) but still
    // fails on the engine, because `describe`'s wrapper puts it inside the
    // subquery. That is pre-existing behaviour, unchanged here, and pinned so
    // the guard is never blamed for it.
    let trailing = c.describe("SELECT 1 AS a;", Duration::from_secs(30)).await;
    eprintln!("describe(trailing `;`) -> {trailing:?}");
    let trailing_msg = format!("{:?}", trailing.as_ref().err());
    assert!(
        trailing_msg.contains("syntax error"),
        "a trailing `;` must fail as an ENGINE syntax error, not as the guard's \
         refusal — otherwise the guard has become a blanket ban: {trailing_msg}"
    );

    drop_canary(&h, p, name).await;
    assert!(
        survived,
        "the smuggled `DROP TABLE` executed: describe sent a multi-statement submission"
    );
    assert!(
        plain.is_err() && survived_plain,
        "plain `a; b` reached the engine"
    );
    let cols = ok.expect("a normal describe with a trailing `;` must still succeed");
    assert_eq!(cols.len(), 2, "columns still resolve: {cols:?}");
}

/// **The measurement that decided the shape of the fix, kept because it is the
/// only reason the byte test exists.**
///
/// The obvious fix was to stop negotiating `CLIENT_MULTI_STATEMENTS` in the
/// vendored `mysql_async` — MySQL documents that flag as the thing that permits
/// `a ; b` in one `COM_QUERY`. It was tried: the flag was cleared in
/// `Opts::get_capabilities`, and then `CLIENT_MULTI_RESULTS` as well. **Neither
/// changed anything on StarRocks 4.1.3.** The second statement still executed
/// and the table was still dropped, so the patch was reverted rather than
/// carried as protection that had been measured not to protect.
///
/// This test pins that behaviour through `execute`, which is deliberately NOT
/// guarded (SQL Lab is egret's arbitrary-SQL channel — a `query:run` holder can
/// send `DROP TABLE` as statement one, so batching is not an escalation there).
/// It therefore asserts CURRENT behaviour, not correct behaviour: if StarRocks
/// ever starts honouring the capability, this test fails and points at the
/// paragraph above, which would then be stale.
#[tokio::test]
async fn starrocks_ignores_the_multi_statement_capability() {
    let Some((h, p)) = parse() else {
        eprintln!("skip: no EGRET_TEST_STARROCKS_URL");
        return;
    };
    let name = "canary_execute";
    let canary = reset_canary(&h, p, name).await;
    assert!(
        canary_exists(&h, p, name).await,
        "setup: canary must exist first"
    );

    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let r = c
        .execute(
            &format!("SELECT 1 AS a; DROP TABLE {canary}"),
            &limits,
            CancellationToken::new(),
        )
        .await;
    eprintln!("execute(two statements) -> {r:?}");

    let survived = canary_exists(&h, p, name).await;
    drop_canary(&h, p, name).await;
    assert!(
        !survived,
        "StarRocks now refuses batched statements — the byte test's justification \
         in `connector/starrocks.rs` needs re-measuring, and `execute` may be able \
         to rely on the capability flag after all"
    );
}

/// The execute path must report the same canonical type vocabulary as the
/// describe paths. Mirrors `describe.rs`'s
/// `starrocks_describe_returns_canonical_type_names` guard so BOTH paths carry
/// the guarantee: `drain_rows` used to build `ColumnMeta.ty` with
/// `format!("{:?}", c.column_type())`, which put raw protocol tags
/// (`MYSQL_TYPE_LONG`, `MYSQL_TYPE_VAR_STRING`, `MYSQL_TYPE_NEWDECIMAL`,
/// `MYSQL_TYPE_DATE`) in front of users instead of SQL type names.
///
/// The column set matches what was observed rendering wrongly in the browser:
/// an int, a varchar, a date, a decimal.
#[tokio::test]
async fn starrocks_execute_returns_canonical_type_names() {
    let Some((h, p)) = parse() else {
        eprintln!("skip: EGRET_TEST_STARROCKS_URL not set");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let r = c
        .execute(
            "SELECT CAST(1 AS int) AS id, CAST('EU' AS varchar(8)) AS region, \
             CAST('2026-01-02' AS date) AS order_date, CAST(1.5 AS decimal(10,2)) AS amount",
            &limits,
            CancellationToken::new(),
        )
        .await
        .expect("execute failed");

    for col in &r.columns {
        assert!(
            !col.ty.starts_with("MYSQL_TYPE"),
            "column {:?} ty must be a SQL type name, not a debug protocol tag, got {:?}",
            col.name,
            col.ty
        );
    }

    let ty_of = |name: &str| {
        r.columns
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no column {name:?} in {:?}", r.columns))
            .ty
            .clone()
    };
    assert_eq!(ty_of("id"), "int");
    assert_eq!(ty_of("region"), "varchar");
    assert_eq!(ty_of("order_date"), "date");
    assert_eq!(ty_of("amount"), "decimal");
}

/// Same guarantee on the bound-parameter path. `execute` and
/// `execute_with_params` share `drain_rows`, but they reach it through
/// different protocols (text vs binary), and only a live check proves the
/// binary path's `columns_ref()` is typed the same way.
#[tokio::test]
async fn starrocks_execute_with_params_returns_canonical_type_names() {
    let Some((h, p)) = parse() else {
        eprintln!("skip: EGRET_TEST_STARROCKS_URL not set");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let r = c
        .execute_with_params(
            "SELECT CAST(? AS int) AS id, CAST('EU' AS varchar(8)) AS region",
            &[Param::I64(7)],
            &limits,
            CancellationToken::new(),
        )
        .await
        .expect("execute_with_params failed");

    for col in &r.columns {
        assert!(
            !col.ty.starts_with("MYSQL_TYPE"),
            "column {:?} ty must be a SQL type name, not a debug protocol tag, got {:?}",
            col.name,
            col.ty
        );
    }
    assert_eq!(
        r.columns
            .iter()
            .find(|c| c.name == "id")
            .expect("no column 'id'")
            .ty,
        "int"
    );
}

/// **Why StarRocks connections are NOT pooled, measured on a live engine.**
///
/// Package 3b introduced connection reuse for Trino (one `reqwest::Client` per
/// coordinator; every credential stays per request) and deliberately did not for
/// StarRocks. This test is the measurement that decision rests on, kept as a
/// test rather than as prose so that whoever revisits pooling has to watch it
/// fail before believing the constraint has lifted.
///
/// The constraint: `StarRocksConnector` switches identity with
/// `EXECUTE AS <user> WITH NO REVERT` on the impersonate path. A connection pool
/// recycles a connection by sending `COM_RESET_CONNECTION` — that is literally
/// what `mysql_async`'s `PoolOpts::reset_connection` does, and it defaults to
/// on, which is the property that would otherwise make a pool look safe.
///
/// **It does not revert the identity.** Measured here: after `EXECUTE AS` and a
/// reset, `current_user()` is still the impersonated user. So a pooled
/// connection handed to the next request would run that request as the previous
/// principal — the most serious defect this programme could introduce.
///
/// A second, independent reason is not measurable here and is recorded instead:
/// SQL Lab and notebooks send arbitrary user SQL through this same connector,
/// and StarRocks executes every statement in a `COM_QUERY` payload, so a user
/// can issue `EXECUTE AS` themselves and poison a pooled service-account
/// connection even on the non-impersonating path.
///
/// Gated on `EGRET_TEST_STARROCKS_URL` like every other test in this file.
#[tokio::test]
async fn execute_as_survives_a_connection_reset_which_is_why_starrocks_is_not_pooled() {
    let Some((host, port)) = parse() else {
        eprintln!("skip: no EGRET_TEST_STARROCKS_URL");
        return;
    };
    // A second identity to switch INTO. Created here so the test is
    // self-contained; `IMPERSONATE` is what StarRocks requires for `EXECUTE AS`.
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname(host)
        .tcp_port(u16::try_from(port).unwrap_or(9030))
        .user(Some("root".to_string()))
        .prefer_socket(false);
    let mut conn = mysql_async::Conn::new(mysql_async::Opts::from(opts))
        .await
        .expect("connect to StarRocks");

    use mysql_async::prelude::Queryable;
    conn.query_drop("CREATE USER IF NOT EXISTS 'egret_pool_probe'@'%'")
        .await
        .expect("create probe user");
    conn.query_drop("GRANT IMPERSONATE ON USER 'egret_pool_probe'@'%' TO USER 'root'@'%'")
        .await
        .expect("grant impersonate");

    let before: Option<String> = conn
        .query_first("SELECT current_user()")
        .await
        .expect("read current_user");
    assert!(
        before.as_deref().unwrap_or("").contains("root"),
        "expected to start as root, got {before:?}"
    );

    conn.query_drop("EXECUTE AS 'egret_pool_probe' WITH NO REVERT")
        .await
        .expect("switch identity");

    // The exact thing a connection pool does when it recycles a connection.
    let supported = conn.reset().await.expect("COM_RESET_CONNECTION");
    assert!(
        supported,
        "StarRocks did not accept COM_RESET_CONNECTION; the premise of the \
         measurement has changed and the conclusion must be re-derived"
    );

    let after: Option<String> = conn
        .query_first("SELECT current_user()")
        .await
        .expect("read current_user after reset");
    assert!(
        after.as_deref().unwrap_or("").contains("egret_pool_probe"),
        "COM_RESET_CONNECTION reverted the identity — the constraint that keeps \
         StarRocks connections unpooled has lifted, and the pooling decision in \
         `connector/starrocks.rs` should be revisited deliberately rather than \
         left as it is. Measured: {after:?}"
    );

    let _ = conn.disconnect().await;
}

/// A fresh raw connection to read the engine's own view of what is running.
async fn probe_conn(h: &str, p: i32) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname(h.to_string())
        .tcp_port(p as u16)
        .user(Some("root"))
        .prefer_socket(false);
    mysql_async::Conn::new(opts)
        .await
        .expect("probe connection")
}

/// Whether a statement whose text contains `needle` is running, ignoring the
/// `SHOW FULL PROCESSLIST` that asks.
async fn running(probe: &mut mysql_async::Conn, needle: &str) -> bool {
    use mysql_async::prelude::Queryable;
    let rows: Vec<mysql_async::Row> = probe.query("SHOW FULL PROCESSLIST").await.unwrap();
    rows.iter().any(|r| {
        let info: Option<String> = r.get_opt("Info").and_then(|v| v.ok()).flatten();
        info.is_some_and(|i| i.contains(needle) && !i.contains("SHOW FULL PROCESSLIST"))
    })
}

/// Drop `fut` after 3 s, as `port_impl::run_bounded` does at `limits.timeout`,
/// having seen the statement running; then assert the engine ended it.
async fn assert_dropped_statement_stops<F>(h: &str, p: i32, needle: &str, fut: F)
where
    F: std::future::Future,
{
    let mut probe = probe_conn(h, p).await;
    let watch = async {
        let mut seen = false;
        for _ in 0..25 {
            if running(&mut probe, needle).await {
                seen = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        seen
    };
    let (outer, seen) = tokio::join!(tokio::time::timeout(Duration::from_secs(3), fut), watch);
    assert!(
        outer.is_err(),
        "the statement must outlive the 3 s outer timeout"
    );
    assert!(
        seen,
        "the probe never saw `{needle}` running, so it cannot see it stop"
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while running(&mut probe, needle).await {
        assert!(
            std::time::Instant::now() < deadline,
            "`{needle}` still runs on StarRocks 10 s after egret dropped it"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    eprintln!("ran: `{needle}` seen running (seen={seen}), stopped after the drop");
}

/// Spec 2026-10-17 §1.2: dropping the future at the deadline closes the
/// connection, and StarRocks 4.1.6 cancels the statement on its own. This pins
/// that, so an upgrade that changes it goes red instead of making the docs in
/// `handlers/sql.rs` and `routes.rs` false again.
#[tokio::test]
async fn starrocks_cancels_a_select_when_egret_drops_it() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(3),
    };
    let sql = "SELECT count(*) AS n, 'egret-deadline-probe' AS marker \
               FROM TABLE(generate_series(1, 100000000000))";
    assert_dropped_statement_stops(
        &h,
        p,
        "egret-deadline-probe",
        c.execute(sql, &limits, CancellationToken::new()),
    )
    .await;
}

/// The same for an `INSERT … SELECT`, which StarRocks bounds by
/// `insert_timeout` (default 14400 s), not `query_timeout` (spec §1.2).
#[tokio::test]
async fn starrocks_cancels_an_insert_when_egret_drops_it() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    for ddl in [
        "CREATE DATABASE IF NOT EXISTS egret_drop_probe",
        "CREATE TABLE IF NOT EXISTS egret_drop_probe.t (n BIGINT) \
         DISTRIBUTED BY HASH(n) BUCKETS 1 PROPERTIES('replication_num'='1')",
    ] {
        c.execute(ddl, &limits, CancellationToken::new())
            .await
            .unwrap();
    }
    let sql = "INSERT INTO egret_drop_probe.t \
               SELECT count(*) FROM TABLE(generate_series(1, 100000000000))";
    assert_dropped_statement_stops(
        &h,
        p,
        "INSERT INTO egret_drop_probe.t",
        c.execute(sql, &limits, CancellationToken::new()),
    )
    .await;
}

/// The prepared-statement (binary protocol) path, which the Data API serving
/// path uses. Its processlist `Info` must still carry the SQL text, or the
/// probe's `seen` assertion fails loudly.
#[tokio::test]
async fn starrocks_cancels_a_parameterised_select_when_egret_drops_it() {
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let c = build_connector(&spec(&h, p));
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(3),
    };
    let sql = "SELECT count(*) AS n, 'egret-params-deadline-probe' AS marker \
               FROM TABLE(generate_series(1, 100000000000)) WHERE ? = 1";
    assert_dropped_statement_stops(
        &h,
        p,
        "egret-params-deadline-probe",
        c.execute_with_params(sql, &[Param::I64(1)], &limits, CancellationToken::new()),
    )
    .await;
}

/// #1365, on a real engine: the refusal of the reader's own statement keeps StarRocks' code
/// (5203 with native grants), a missing table keeps 5502, and `EXECUTE AS` without IMPERSONATE,
/// which StarRocks answers with 5203 too, is the connection's setup fault.
#[tokio::test]
async fn a_refused_reader_and_a_login_without_impersonate_are_told_apart() {
    use egret_query::EngineError;
    use mysql_async::prelude::Queryable;
    let Some((h, p)) = parse() else {
        eprintln!("skip: no EGRET_TEST_STARROCKS_URL");
        return;
    };
    let mut admin = probe_conn(&h, p).await;
    for sql in [
        "CREATE DATABASE IF NOT EXISTS egret_1365",
        "CREATE TABLE IF NOT EXISTS egret_1365.t (id INT) DUPLICATE KEY(id) \
         DISTRIBUTED BY HASH(id) BUCKETS 1 PROPERTIES('replication_num'='1')",
        "CREATE USER IF NOT EXISTS 'e1365_svc'@'%'",
        "CREATE USER IF NOT EXISTS 'e1365_bare'@'%'",
        "CREATE USER IF NOT EXISTS 'e1365_ann'@'%'",
        "CREATE USER IF NOT EXISTS 'e1365_bob'@'%'",
        "GRANT SELECT ON TABLE egret_1365.t TO USER 'e1365_bob'@'%'",
        "GRANT IMPERSONATE ON USER 'e1365_ann'@'%' TO USER 'e1365_svc'@'%'",
        "GRANT IMPERSONATE ON USER 'e1365_bob'@'%' TO USER 'e1365_svc'@'%'",
    ] {
        admin.query_drop(sql).await.expect(sql);
    }
    let as_user = |login: &str, reader: &str| {
        let mut s = spec(&h, p);
        s.options.user = Some(login.into());
        s.options.impersonate = Some(true);
        s.session_user = Some(reader.into());
        build_connector(&s)
    };
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let t = Duration::from_secs(30);
    let one = [Param::I64(1)];
    let bound = "SELECT id FROM egret_1365.t WHERE id = CAST(? AS INT)";
    let all = async |c: &dyn egret_query::execution::connector::Connector, table: &str| {
        let plain = format!("SELECT id FROM egret_1365.{table}");
        let bound = bound.replace("egret_1365.t", &format!("egret_1365.{table}"));
        let cancel = CancellationToken::new;
        [
            c.execute(&plain, &limits, cancel()).await.map(|_| ()),
            c.execute_with_params(&bound, &one, &limits, cancel())
                .await
                .map(|_| ()),
            c.describe(&plain, t).await.map(|_| ()),
            c.describe_with_params(&bound, 1, t).await.map(|_| ()),
        ]
    };
    let code = |r: &Result<(), EngineError>| match r {
        Err(EngineError::EngineCode { code, .. }) => code.clone(),
        other => format!("{other:?}"),
    };
    for r in all(&*as_user("e1365_svc", "e1365_bob"), "t").await {
        r.expect("the reader with a grant reads");
    }
    let ann = all(&*as_user("e1365_svc", "e1365_ann"), "t").await;
    for r in &ann {
        assert_eq!(code(r), "5203");
    }
    for r in all(&*as_user("e1365_svc", "e1365_bob"), "gone").await {
        assert_eq!(code(&r), "5502");
    }
    for r in all(&*as_user("e1365_bare", "e1365_bob"), "t").await {
        assert!(matches!(r, Err(EngineError::Impersonation(_))), "{r:?}");
    }
    for sql in [
        "DROP DATABASE egret_1365 FORCE",
        "DROP USER 'e1365_svc'@'%'",
        "DROP USER 'e1365_bare'@'%'",
        "DROP USER 'e1365_ann'@'%'",
        "DROP USER 'e1365_bob'@'%'",
    ] {
        admin.query_drop(sql).await.expect(sql);
    }
}

/// A table the person has no grant on, and a login that may read another one only.
async fn refused_table(h: &str, p: i32, tag: &str) -> (String, String) {
    use mysql_async::prelude::Queryable;
    let mut root = probe_conn(h, p).await;
    let db = format!("egret_refused_{tag}_{}", std::process::id());
    for sql in [
        format!("CREATE DATABASE IF NOT EXISTS {db}"),
        format!(
            "CREATE TABLE IF NOT EXISTS {db}.t (id INT, secret_col VARCHAR(20), d DATE) \
             PROPERTIES('replication_num'='1')"
        ),
        format!("DROP USER IF EXISTS {db}"),
        format!("CREATE USER {db}"),
    ] {
        root.query_drop(sql).await.unwrap();
    }
    (db.clone(), db)
}

fn spec_as(host: &str, port: i32, user: &str) -> ConnSpec {
    let mut s = spec(host, port);
    s.options.user = Some(user.into());
    s
}

/// The prepare step alone checks no grant, so the columns of a refused table came back.
#[tokio::test]
async fn starrocks_describe_with_params_refuses_a_table_without_a_grant() {
    use mysql_async::prelude::Queryable;
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let (db, user) = refused_table(&h, p, "describe").await;
    let limit = Duration::from_secs(30);
    let mut leaked = Vec::new();
    for sql in [
        format!("SELECT id, secret_col FROM {db}.t WHERE id = ?"),
        format!("SELECT secret_col FROM {db}.t WHERE d >= CAST(? AS DATE)"),
        format!("SELECT secret_col FROM {db}.t WHERE secret_col = ?"),
        format!("SELECT secret_col FROM {db}.t WHERE d > date_add(d, INTERVAL ? DAY)"),
        format!("SELECT secret_col, round(id, ?) AS r FROM {db}.t"),
        format!("SELECT json_query(parse_json(secret_col), ?) AS j FROM {db}.t"),
        format!("SELECT percentile_approx(id, CAST(? AS DOUBLE)) AS p FROM {db}.t"),
        format!("SELECT g.*, t.secret_col FROM {db}.t t, TABLE(generate_series(1, ?)) g"),
        format!("SELECT substring_index(secret_col, ',', ?) AS p FROM {db}.t"),
        format!("SELECT secret_col FROM {db}.t WHERE id IN (?)"),
    ] {
        let owner = build_connector(&spec(&h, p))
            .describe_with_params(&sql, 1, limit)
            .await;
        let person = build_connector(&spec_as(&h, p, &user))
            .describe_with_params(&sql, 1, limit)
            .await;
        println!("{sql}\n  owner {owner:?}\n  person {person:?}");
        assert!(owner.is_ok(), "{sql}: {owner:?}");
        if person.is_ok() {
            leaked.push(sql);
        }
    }
    let mut root = probe_conn(&h, p).await;
    root.query_drop(format!("DROP USER {user}")).await.unwrap();
    root.query_drop(format!("DROP DATABASE {db} FORCE"))
        .await
        .unwrap();
    assert!(
        leaked.is_empty(),
        "columns shown without a grant: {leaked:#?}"
    );
}

/// A login StarRocks refuses is told apart from a StarRocks that is not there, on every verb. The
/// error names neither the login nor the engine's words.
#[tokio::test]
async fn starrocks_a_refused_login_is_not_an_engine_that_is_down() {
    use egret_query::EngineError;
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };
    let t = Duration::from_secs(30);
    let one = [Param::I64(1)];
    for (port, refused) in [(p, true), (1, false)] {
        let c = build_connector(&spec_as(&h, port, "egret_no_such_login"));
        let cancel = CancellationToken::new;
        for got in [
            c.execute("SELECT 1", &limits, cancel()).await.map(|_| ()),
            c.execute_with_params("SELECT ?", &one, &limits, cancel())
                .await
                .map(|_| ()),
            c.describe("SELECT 1 AS a", t).await.map(|_| ()),
            c.describe_with_params("SELECT ? AS a", 1, t)
                .await
                .map(|_| ()),
        ] {
            let e = got.unwrap_err();
            assert_eq!(matches!(e, EngineError::AuthFailed(_)), refused, "{e:?}");
            assert_eq!(matches!(e, EngineError::Connect(_)), !refused, "{e:?}");
            assert!(!e.to_string().contains("no_such_login"), "{e}");
        }
    }
    // The test of a connection is an administrator's: it still says what the engine said.
    let outcome = egret_query::registry::tester::test_connection(
        Engine::StarRocks,
        &h,
        p,
        &spec_as(&h, p, "egret_no_such_login").options,
        None,
    )
    .await;
    assert!(
        !outcome.ok && outcome.detail.contains("Access denied"),
        "{}",
        outcome.detail
    );
}

/// What the engine would judge by the shared login is not sent, on a plain connection and on one
/// that switches to the person. Another person's query keeps running and the login keeps working.
#[tokio::test]
async fn starrocks_statements_for_the_administrator_are_not_sent_on_a_shared_login() {
    use mysql_async::prelude::Queryable;
    let Some((h, p)) = parse() else {
        eprintln!("skip");
        return;
    };
    let mut root = probe_conn(&h, p).await;
    let tag = std::process::id();
    let (svc, ann) = (format!("shared_svc_{tag}"), format!("shared_ann_{tag}"));
    for sql in [
        format!("CREATE USER {svc}"),
        format!("CREATE USER {ann}"),
        format!("GRANT IMPERSONATE ON USER {ann} TO USER {svc}"),
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let plain = spec_as(&h, p, &svc);
    let mut switching = spec_as(&h, p, &svc);
    switching.options.impersonate = Some(true);
    switching.session_user = Some(ann.clone());
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(30),
    };

    let victim = tokio::spawn({
        let (plain, limits) = (build_connector(&plain), limits.clone());
        async move {
            plain
                .execute(
                    "SELECT sleep(6) AS victim",
                    &limits,
                    CancellationToken::new(),
                )
                .await
        }
    });
    let mut id = None;
    for _ in 0..30 {
        let rows: Vec<mysql_async::Row> = root.query("SHOW FULL PROCESSLIST").await.unwrap();
        id = rows.iter().find_map(|r| {
            let info: Option<String> = r.get_opt("Info")?.ok()?;
            let id: String = r.get_opt("Id")?.ok()?;
            info?.starts_with("SELECT sleep(6)").then_some(id)
        });
        if id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let id = id.expect("the other query runs");
    for spec in [&plain, &switching] {
        let c = build_connector(spec);
        for sql in [
            format!("KILL QUERY {id}"),
            format!("KILL /*;*/ QUERY {id}"),
            format!("K\u{131}LL -- ;\n {id}"),
            format!("SELECT ';'; KILL {id}"),
            "SHOW /*;*/ PROCESSLIST".to_string(),
            "SET query_timeout = 300, PASSWORD = PASSWORD('x')".to_string(),
            "SET @a = '--', GLOBAL query_timeout = 300".to_string(),
        ] {
            let text = c.execute(&sql, &limits, CancellationToken::new()).await;
            let bound = c
                .execute_with_params(&sql, &[Param::I64(1)], &limits, CancellationToken::new())
                .await;
            for got in [text, bound] {
                assert!(
                    matches!(&got, Err(egret_query::EngineError::BadRequest(m)) if m.contains("one login for everyone")),
                    "{sql}: {got:?}"
                );
            }
        }
        // Texts that only look like them still reach the engine and run.
        for sql in [
            "SELECT 'KILL 5; SET GLOBAL a = 1' AS s -- ; KILL 5",
            "SELECT 1 AS `kill`, 2 AS `admin;` /* ; KILL 5 */",
            "SET query_timeout = 300, @a = 'PASSWORD'",
            "SET @a = 1; SELECT ';' AS a, \"it's\" AS b",
            "SELECT '\\\\' AS a, 'x\\'; KILL 5' AS b",
            "SHOW FULL TABLES FROM information_schema",
        ] {
            let got = c.execute(sql, &limits, CancellationToken::new()).await;
            assert!(got.is_ok(), "{sql}: {got:?}");
        }
        let got = c
            .execute("SELECT 'a", &limits, CancellationToken::new())
            .await;
        assert!(
            matches!(&got, Err(egret_query::EngineError::BadRequest(m)) if m.contains("does not end")),
            "{got:?}"
        );
    }
    let done = victim.await.unwrap();
    for user in [svc, ann] {
        root.query_drop(format!("DROP USER {user}")).await.unwrap();
    }
    assert!(done.is_ok(), "the other query was stopped: {done:?}");
}
