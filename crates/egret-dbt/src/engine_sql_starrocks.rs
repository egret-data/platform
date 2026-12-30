//! StarRocks side of [`EngineSql`] (G7b): the statements egret itself sends for CI schema drop,
//! data diff, model preview and WAP housekeeping, over the MySQL protocol.
//!
//! The identity is the one of G7a: a short-lived JWT of the run-as service account
//! (`mint_service`, lifetime = this call's time limit) presented through the vendored
//! `mysql_async` OpenID client plugin. The login is always TLS: the token is sent as a cleartext
//! "password", so a connection that could not be encrypted is never opened.
//!
//! What differs from Trino: a catalog is selected with `SET CATALOG`, a schema is a *database*,
//! and an external (Iceberg) database cannot be dropped while it still has tables, so a CI schema
//! is emptied table by table (views and materialized views by their own statement) and then
//! dropped. Only a schema egret names (`ci_<project8>_<n>`, `<schema>__r<n>`) is ever touched.

use std::sync::Arc;
use std::time::Duration;

use mysql_async::consts::ColumnType;
use mysql_async::prelude::Queryable;
use mysql_async::{Opts, OptsBuilder, PathOrBuf, SslOpts, Value as My};
use serde_json::Value;
use uuid::Uuid;

use crate::ci_guard::{is_ci_schema_name, is_wap_schema_name};
use crate::data_diff::Dialect;
use crate::engine::{Adapter, DbtEngineTokens, EngineDirectory, EngineIdentity};
use crate::engine_sql::{
    has_statement_separator, plain, scan_sql, DashDashMode, EngineSql, Selected, TrinoEngineSql,
};
use crate::pipeline_bind::Bind;
use crate::wap_adopt::{WapSql, WapTarget};
use chrono::{Datelike, Timelike};

/// The internal catalog: `DROP … FORCE` is only spelled there.
const INTERNAL_CATALOG: &str = "default_catalog";

/// The error messages of the statement gate (spec `2026-12-15-pipelines-engine-sql-starrocks`).
pub(crate) const NOT_A_READ: &str = "refusing a statement that is not a read";
pub(crate) const STATEMENT_SEPARATOR: &str = "refusing a statement with a separator";
pub(crate) const REACHES_OUTSIDE: &str = "refusing a statement that reaches outside the engine";

/// Session settings egret applies before any user SQL: catalog and a fixed SQL mode (empty, so
/// `PIPES_AS_CONCAT` and other user-chosen modes can never be set). `query_timeout` follows
/// per phase/call. Set server-side so user SQL never needs `SET`.
pub(crate) fn session_setup_statements(catalog: &str) -> Vec<String> {
    vec![
        format!("SET CATALOG {}", bt(catalog)),
        "SET sql_mode = ''".to_string(),
    ]
}

/// Measured on StarRocks 4.1.x / 4.2.0 with a SELECT-only account:
/// - `SELECT ... INTO OUTFILE`, `FILES()`, `INSERT INTO FILES` need only SELECT on stock 4.1.6,
///   and are gated on OPERATE by the patched FE (`4.2.0-egret.2`);
/// - `\'` is an escaped quote in `'...'`, `"..."` is a string, `||` is logical OR,
///   `INTO/**/OUTFILE` is two tokens, keywords are case-insensitive;
/// - on 4.2.0 `#` is NOT a comment: it parses what follows (`# files(...)` reads a file), so the
///   gate scans both `#` readings; `/*+ ... */` optimizer hints (`SET_VAR`, `SET_USER_VARIABLE`)
///   override the server-pinned session, so any `/*+` hint is refused.
///
/// So the gate follows those lexer rules and fails closed on one statement that is not SELECT/WITH.
pub(crate) fn is_read(sql: &str) -> Result<(), &'static str> {
    let body = sql.trim_end();
    let body = body.trim_end_matches(';');
    let check = |mode: DashDashMode, hash_is_comment: bool| -> Result<(), &'static str> {
        let s = scan_sql(body.as_bytes(), mode, hash_is_comment).map_err(|_| NOT_A_READ)?;
        if s.separator {
            return Err(STATEMENT_SEPARATOR);
        }
        match s.first.as_deref() {
            Some("select") | Some("with") => {}
            _ => return Err(NOT_A_READ),
        }
        if s.hint || s.denied.is_some() {
            return Err(REACHES_OUTSIDE);
        }
        Ok(())
    };
    // `--` has two readings and StarRocks 4.2 does not treat `#` as a comment; scan every
    // combination and refuse if any reading refuses (fail closed).
    for mode in [DashDashMode::Always, DashDashMode::NeedsSpace] {
        for hash_is_comment in [true, false] {
            check(mode, hash_is_comment)?;
        }
    }
    // The existing separator rules stay authoritative (`#` as code on 4.1.3, trailing `;`).
    if has_statement_separator(sql) {
        return Err(STATEMENT_SEPARATOR);
    }
    Ok(())
}

/// The WAP housekeeping statements egret builds (`wap_adopt.rs`): create schema, rename a table
/// into the release schema, publish a `SECURITY DEFINER` view. Nothing else goes through
/// [`WapSql::execute`] on StarRocks.
fn is_wap_housekeeping(sql: &str) -> bool {
    let s = sql.trim();
    (s.starts_with("CREATE SCHEMA IF NOT EXISTS \"") && s.ends_with('"'))
        || (s.starts_with("ALTER TABLE \"") && s.ends_with('"') && s.contains("\" RENAME TO \""))
        || (s.starts_with("CREATE OR REPLACE VIEW \"")
            && s.ends_with('"')
            && s.contains("\" SECURITY DEFINER AS SELECT * FROM \""))
}

/// `` `name` `` with backticks doubled.
pub(crate) fn bt(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

/// `information_schema.tables` reports a materialized view as `VIEW` (StarRocks 4.1), so a
/// `VIEW` named in `information_schema.materialized_views` is re-typed before it is dropped.
pub(crate) fn mark_materialized(
    tables: Vec<(String, String)>,
    materialized: &std::collections::HashSet<String>,
) -> Vec<(String, String)> {
    tables
        .into_iter()
        .map(|(n, k)| {
            if materialized.contains(&n) && !k.eq_ignore_ascii_case("BASE TABLE") {
                (n, "MATERIALIZED VIEW".to_string())
            } else {
                (n, k)
            }
        })
        .collect()
}

/// The statements that remove `schema` from `catalog`, given what it holds as
/// `(table_name, table_type)` as `information_schema.tables` reports it. Names come from the
/// engine, so each is quoted; the schema and catalog are checked by the caller.
pub(crate) fn drop_schema_statements(
    catalog: &str,
    schema: &str,
    tables: &[(String, String)],
) -> Vec<String> {
    let force = if catalog == INTERNAL_CATALOG {
        " FORCE"
    } else {
        ""
    };
    let mut out: Vec<String> = tables
        .iter()
        .map(|(name, kind)| {
            let full = format!("{}.{}.{}", bt(catalog), bt(schema), bt(name));
            match kind.to_ascii_uppercase().as_str() {
                "VIEW" => format!("DROP VIEW IF EXISTS {full}"),
                "MATERIALIZED VIEW" => format!("DROP MATERIALIZED VIEW IF EXISTS {full}"),
                _ => format!("DROP TABLE IF EXISTS {full}{force}"),
            }
        })
        .collect();
    out.push(format!(
        "DROP DATABASE IF EXISTS {}.{}{force}",
        bt(catalog),
        bt(schema)
    ));
    out
}

/// Connection options from the `engine` object of [`EngineDirectory::profile`]. TLS is always on:
/// pinned to `tls_cert` when the connection registers one, system roots otherwise, and no
/// verification only when the registered connection says `verify: false`.
pub(crate) fn opts_from_profile(p: &Value) -> Result<Opts, String> {
    opts_from_profile_with(p, std::env::var(ALLOW_INSECURE_TLS).as_deref() == Ok("1"))
}

/// Set to `1` on a demo stack whose FE has a self-signed certificate nobody pinned: the JWT is
/// then sent to a server that was not verified. Never set it in production.
pub const ALLOW_INSECURE_TLS: &str = "EGRET_DBT_STARROCKS_ALLOW_INSECURE_TLS";

pub(crate) fn opts_from_profile_with(p: &Value, allow_insecure: bool) -> Result<Opts, String> {
    let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
    let (host, user, token) = (s("host"), s("user"), s("token"));
    let port = p.get("port").and_then(Value::as_u64).unwrap_or(0);
    if host.is_empty() || user.is_empty() || token.is_empty() || !(1..=65535).contains(&port) {
        return Err("the StarRocks connection is incomplete".into());
    }
    let mut ssl = SslOpts::default();
    if let Some(pem) = p.get("tls_cert").and_then(Value::as_str) {
        ssl = ssl
            .with_root_certs(vec![PathOrBuf::from(pem.as_bytes().to_vec())])
            // The pinned FE certificate is the trust root; the in-cluster name rarely matches it.
            .with_danger_skip_domain_validation(true);
    }
    if p.get("verify").and_then(Value::as_bool) == Some(false) {
        // The JWT is the password: it is never handed to a server that was not verified, unless
        // the operator said so for a demo.
        if !allow_insecure {
            return Err(format!(
                "the StarRocks connection says verify: false; pin its certificate, or set {ALLOW_INSECURE_TLS}=1 on a demo stack"
            ));
        }
        tracing::warn!("sending a StarRocks JWT to a server whose certificate is not verified");
        ssl = ssl.with_danger_accept_invalid_certs(true);
    }
    Ok(OptsBuilder::default()
        .ip_or_hostname(host.to_string())
        .tcp_port(port as u16)
        .user(Some(user.to_string()))
        .pass(Some(token.to_string()))
        .enable_cleartext_plugin(true)
        .prefer_socket(false)
        .ssl_opts(Some(ssl))
        // Both set, so the driver does not run its own `SELECT @@max_allowed_packet,@@wait_timeout`.
        .max_allowed_packet(Some(64 * 1024 * 1024))
        .wait_timeout(Some(600))
        .into())
}

/// Largest magnitude a JSON number keeps exactly in a double-based client (2^53).
const JSON_SAFE_INT: u64 = 1 << 53;

/// An integer as a JSON number when every client reads it back exactly, its decimal text
/// otherwise (BIGINT and BIGINT UNSIGNED beyond 2^53 would round in JavaScript).
fn int_cell(i: i64) -> Value {
    if i.unsigned_abs() <= JSON_SAFE_INT {
        Value::from(i)
    } else {
        Value::String(i.to_string())
    }
}

fn uint_cell(u: u64) -> Value {
    if u <= JSON_SAFE_INT {
        Value::from(u)
    } else {
        Value::String(u.to_string())
    }
}

fn cell(v: My, ty: ColumnType) -> Value {
    use ColumnType::*;
    match v {
        My::NULL => Value::Null,
        My::Bytes(b) => {
            let t = String::from_utf8_lossy(&b).into_owned();
            match ty {
                MYSQL_TYPE_TINY | MYSQL_TYPE_SHORT | MYSQL_TYPE_LONG | MYSQL_TYPE_INT24
                | MYSQL_TYPE_LONGLONG | MYSQL_TYPE_YEAR => t
                    .parse::<i64>()
                    .map(int_cell)
                    .or_else(|_| t.parse::<u64>().map(uint_cell))
                    .unwrap_or(Value::String(t)),
                MYSQL_TYPE_FLOAT | MYSQL_TYPE_DOUBLE => t
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .unwrap_or(Value::String(t)),
                // Decimals, dates, strings, JSON: text, so no digit is lost.
                _ => Value::String(t),
            }
        }
        My::Int(i) => int_cell(i),
        My::UInt(u) => uint_cell(u),
        My::Float(f) => serde_json::Number::from_f64(f as f64)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        My::Double(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        other => Value::String(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

/// The values of a statement as MySQL binary-protocol parameters: each keeps its type (a date is
/// a DATE, a number a number, NULL is NULL) and none is ever written into the statement text.
pub(crate) fn mysql_params(binds: &[Bind]) -> Result<mysql_async::Params, String> {
    let mut out = Vec::with_capacity(binds.len());
    for b in binds {
        out.push(match b {
            Bind::Null => My::NULL,
            Bind::Bool(v) => My::Int(i64::from(*v)),
            Bind::Int(i) => My::Int(*i),
            Bind::Float(f) if f.is_finite() => My::Double(*f),
            Bind::Float(_) => return Err("a number to bind is not finite".into()),
            Bind::Text(t) => My::Bytes(t.clone().into_bytes()),
            Bind::Date(d) => My::Date(d.year() as u16, d.month() as u8, d.day() as u8, 0, 0, 0, 0),
            // The wall clock of the pipeline's zone: DATETIME has no zone.
            Bind::Timestamp(t) => {
                let n = t.naive_local();
                My::Date(
                    n.year() as u16,
                    n.month() as u8,
                    n.day() as u8,
                    n.hour() as u8,
                    n.minute() as u8,
                    n.second() as u8,
                    n.nanosecond() / 1000,
                )
            }
        });
    }
    Ok(mysql_async::Params::Positional(out))
}

fn type_name(ty: ColumnType) -> String {
    format!("{ty:?}")
        .trim_start_matches("MYSQL_TYPE_")
        .to_ascii_lowercase()
}

/// The first line of an engine message, bounded, with the token removed.
fn short(msg: &str, token: &str) -> String {
    let m = if token.is_empty() {
        msg.to_string()
    } else {
        msg.replace(token, "***")
    };
    m.lines().next().unwrap_or("").chars().take(300).collect()
}

/// What the schema drop needs from a connection: run one statement, and be closed. A trait so the
/// drop (one login, a deadline, a clean close on every path) is tested without a server.
#[async_trait::async_trait]
pub(crate) trait Session: Send {
    /// Runs `sql`; the rows of its result, at most `max_rows`. The error is already scrubbed.
    async fn exec(&mut self, sql: &str, max_rows: usize) -> Result<Selected, String>;
    /// Ends the session on purpose (a session that is dropped is closed too).
    async fn close(self)
    where
        Self: Sized;
}

const TIMED_OUT: &str = "the engine did not finish the statement in time";
/// More tables than this and the schema is not one egret made.
const MAX_DROP_TABLES: usize = 100_000;
/// The longest a schema drop may take, whatever it holds.
const DROP_CAP: Duration = Duration::from_secs(600);

/// `SET query_timeout` takes whole seconds, and 0 would mean "no limit" to the server.
pub(crate) fn query_timeout_secs(left: Duration) -> u64 {
    left.as_secs().max(1)
}

/// `limit`, plus a second per 20 statements, never above [`DROP_CAP`].
pub(crate) fn drop_budget(limit: Duration, statements: usize) -> Duration {
    (limit + Duration::from_secs((statements / 20) as u64)).min(DROP_CAP.max(limit))
}

/// Runs `statements` as one phase: the server is told how long is left, and every statement is
/// given only that long. Nothing starts once the deadline has passed.
async fn phase<S: Session>(
    sess: &mut S,
    deadline: tokio::time::Instant,
    token: &str,
    statements: Vec<String>,
    max_rows: usize,
) -> Result<Selected, String> {
    let mut last = Selected::default();
    let set = |left: Duration| format!("SET query_timeout = {}", query_timeout_secs(left));
    let left_now = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let left = left_now();
    if left.is_zero() {
        return Err(TIMED_OUT.into());
    }
    tokio::time::timeout(left, sess.exec(&set(left), 0))
        .await
        .map_err(|_| TIMED_OUT.to_string())?
        .map_err(|e| short(&e, token))?;
    for sql in statements {
        let left = left_now();
        if left.is_zero() {
            return Err(TIMED_OUT.into());
        }
        last = tokio::time::timeout(left, sess.exec(&sql, max_rows))
            .await
            .map_err(|_| TIMED_OUT.to_string())?
            .map_err(|e| short(&e, token))?;
    }
    Ok(last)
}

/// Empties `schema` of `catalog` by table kind and drops it, on the one session `open` gives:
/// list the tables, list the materialized views, then the drops. The session is closed on every
/// path (an error, the deadline, the caller giving up). `limit` bounds the two lists; the drops
/// get [`drop_budget`].
pub(crate) async fn drop_database_on<S, F, Fut>(
    open: F,
    catalog: &str,
    schema: &str,
    limit: Duration,
    token: &str,
) -> Result<(), String>
where
    S: Session,
    F: Fn(Duration) -> Fut,
    Fut: std::future::Future<Output = Result<S, String>>,
{
    drop_database_with(open, catalog, schema, limit, token, false).await
}

/// [`drop_database_on`]; a `release` database is listed again after the drops and kept while it
/// holds anything, and its own drop has no `FORCE`, so `RECOVER DATABASE` can still bring it back.
async fn drop_database_with<S, F, Fut>(
    open: F,
    catalog: &str,
    schema: &str,
    limit: Duration,
    token: &str,
    release: bool,
) -> Result<(), String>
where
    S: Session,
    F: Fn(Duration) -> Fut,
    Fut: std::future::Future<Output = Result<S, String>>,
{
    if limit < Duration::from_secs(1) {
        return Err(TIMED_OUT.into());
    }
    let start = tokio::time::Instant::now();
    let mut sess = tokio::time::timeout(limit, open(limit))
        .await
        .map_err(|_| TIMED_OUT.to_string())??;
    let r = async {
        let list = format!(
            "SELECT table_name, table_type FROM information_schema.tables \
             WHERE table_schema = '{schema}'"
        );
        let listed = phase(
            &mut sess,
            start + limit,
            token,
            vec![list],
            MAX_DROP_TABLES + 1,
        )
        .await?;
        if listed.rows.len() > MAX_DROP_TABLES {
            return Err(format!(
                "refusing to drop a schema with more than {MAX_DROP_TABLES} tables"
            ));
        }
        let tables: Vec<(String, String)> = listed
            .rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.first()?.as_str()?.to_string(),
                    r.get(1)?.as_str()?.to_string(),
                ))
            })
            .collect();
        // `default_catalog` always has the view, so an error there is a real failure: a
        // materialized view mistaken for a table would fail the drop later with a worse message.
        // An external catalog has no such view of its own: no list is no materialized view, and
        // that is logged rather than hidden.
        let mvs = match phase(
            &mut sess,
            start + limit,
            token,
            vec![format!(
                "SELECT table_name FROM information_schema.materialized_views \
                 WHERE table_schema = '{schema}'"
            )],
            MAX_DROP_TABLES,
        )
        .await
        {
            Ok(r) => r
                .rows
                .iter()
                .filter_map(|x| x.first().and_then(Value::as_str).map(str::to_string))
                .collect::<std::collections::HashSet<_>>(),
            Err(e) if catalog == INTERNAL_CATALOG || e == TIMED_OUT => return Err(e),
            Err(e) => {
                tracing::warn!(
                    catalog,
                    schema,
                    "no materialized view list for an external catalog: {e}"
                );
                Default::default()
            }
        };
        let mut statements =
            drop_schema_statements(catalog, schema, &mark_materialized(tables, &mvs));
        let deadline = start + drop_budget(limit, statements.len());
        if release {
            // StarRocks drops a database that still holds tables, so nothing but this list
            // stands between a table and that statement.
            statements.pop();
            if !statements.is_empty() {
                phase(&mut sess, deadline, token, statements, 0).await?;
            }
            let again = format!(
                "SELECT table_name FROM information_schema.tables WHERE table_schema = '{schema}'"
            );
            let left = phase(&mut sess, deadline, token, vec![again], 10).await?;
            let names: Vec<&str> = left
                .rows
                .iter()
                .filter_map(|r| r.first().and_then(Value::as_str))
                .collect();
            if !left.rows.is_empty() {
                return Err(format!(
                    "kept: the database still holds {}",
                    names.join(", ")
                ));
            }
            statements = vec![format!(
                "DROP DATABASE IF EXISTS {}.{}",
                bt(catalog),
                bt(schema)
            )];
        }
        phase(&mut sess, deadline, token, statements, 0)
            .await
            .map(|_| ())
    }
    .await;
    sess.close().await;
    r
}

/// The drop of a release database.
pub(crate) async fn drop_release_database_on<S, F, Fut>(
    open: F,
    catalog: &str,
    schema: &str,
    limit: Duration,
    token: &str,
) -> Result<(), String>
where
    S: Session,
    F: Fn(Duration) -> Fut,
    Fut: std::future::Future<Output = Result<S, String>>,
{
    drop_database_with(open, catalog, schema, limit, token, true).await
}

/// The real connection: the MySQL protocol to a StarRocks FE.
struct MySession {
    conn: mysql_async::Conn,
    token: String,
}

impl MySession {
    async fn open(opts: Opts, catalog: &str, token: &str) -> Result<Self, String> {
        let mut conn = mysql_async::Conn::new(opts)
            .await
            .map_err(|e| format!("engine unreachable: {}", short(&e.to_string(), token)))?;
        for stmt in session_setup_statements(catalog) {
            if let Err(e) = conn.query_drop(stmt).await {
                let _ = conn.disconnect().await;
                return Err(short(&e.to_string(), token));
            }
        }
        Ok(Self {
            conn,
            token: token.to_string(),
        })
    }
}

#[async_trait::async_trait]
impl Session for MySession {
    async fn exec(&mut self, sql: &str, max_rows: usize) -> Result<Selected, String> {
        StarRocksEngineSql::query_with(&mut self.conn, sql, &[], max_rows, &self.token).await
    }

    async fn close(self) {
        let _ = self.conn.disconnect().await;
    }
}

/// StarRocks over its MySQL port.
pub struct StarRocksEngineSql {
    engines: EngineDirectory,
    tokens: Arc<dyn DbtEngineTokens>,
    limit: Duration,
}

impl StarRocksEngineSql {
    pub fn new(engines: EngineDirectory, tokens: Arc<dyn DbtEngineTokens>) -> Self {
        Self {
            engines,
            tokens,
            limit: Duration::from_secs(120),
        }
    }

    async fn identity(
        &self,
        t: (Uuid, Uuid),
        catalog: &str,
        run_as: &str,
        limit: Duration,
    ) -> Result<(Opts, EngineIdentity), String> {
        let ident = self
            .tokens
            .mint_service(run_as, limit.as_secs())
            .await
            .map_err(|_| "the run-as principal cannot be used".to_string())?;
        let p = self
            .engines
            .profile(t.0, t.1, catalog, "", &ident)
            .await
            .map_err(|_| "the engine was not found".to_string())?;
        if p.get("adapter").and_then(Value::as_str) != Some("starrocks") {
            return Err("the engine is not StarRocks".into());
        }
        Ok((opts_from_profile(&p)?, ident))
    }

    /// Runs `statements` in order on one connection with `catalog` selected, and returns the rows
    /// of the last one (at most `max_rows`).
    async fn run(
        &self,
        t: (Uuid, Uuid),
        catalog: &str,
        run_as: &str,
        statements: Vec<String>,
        max_rows: usize,
        limit: Duration,
    ) -> Result<Selected, String> {
        self.run_with(t, catalog, run_as, statements, &[], max_rows, limit)
            .await
    }

    /// [`run`](Self::run); the last statement is prepared and run with `binds`.
    #[allow(clippy::too_many_arguments)]
    async fn run_with(
        &self,
        t: (Uuid, Uuid),
        catalog: &str,
        run_as: &str,
        statements: Vec<String>,
        binds: &[Bind],
        max_rows: usize,
        limit: Duration,
    ) -> Result<Selected, String> {
        let (opts, ident) = self.identity(t, catalog, run_as, limit).await?;
        let token = ident.token.clone();
        let work = async {
            let mut conn = mysql_async::Conn::new(opts)
                .await
                .map_err(|e| format!("engine unreachable: {}", short(&e.to_string(), &token)))?;
            let r = Self::in_session_with(
                &mut conn, catalog, statements, binds, max_rows, limit, &token,
            )
            .await;
            let _ = conn.disconnect().await;
            r
        };
        tokio::time::timeout(limit, work)
            .await
            .map_err(|_| "the engine did not finish the statement in time".to_string())?
    }

    #[cfg(test)]
    async fn in_session(
        conn: &mut mysql_async::Conn,
        catalog: &str,
        statements: Vec<String>,
        max_rows: usize,
        limit: Duration,
        token: &str,
    ) -> Result<Selected, String> {
        Self::in_session_with(conn, catalog, statements, &[], max_rows, limit, token).await
    }

    /// [`in_session`](Self::in_session); the last statement is a prepared one with `binds`.
    async fn in_session_with(
        conn: &mut mysql_async::Conn,
        catalog: &str,
        statements: Vec<String>,
        binds: &[Bind],
        max_rows: usize,
        limit: Duration,
        token: &str,
    ) -> Result<Selected, String> {
        let fail = |e: mysql_async::Error| short(&e.to_string(), token);
        for stmt in session_setup_statements(catalog) {
            conn.query_drop(stmt).await.map_err(fail)?;
        }
        // The server ends a statement at the same time the caller stops waiting for it.
        conn.query_drop(format!("SET query_timeout = {}", query_timeout_secs(limit)))
            .await
            .map_err(fail)?;
        let mut last = Selected::default();
        let n = statements.len();
        for (i, sql) in statements.into_iter().enumerate() {
            let b: &[Bind] = if i + 1 == n { binds } else { &[] };
            let out = Self::query_with(conn, &sql, b, max_rows, token).await?;
            if out.truncated {
                return Ok(out);
            }
            last = out;
        }
        Ok(last)
    }

    /// One statement: its columns and at most `max_rows` rows (`truncated` when there were more).
    async fn query_with(
        conn: &mut mysql_async::Conn,
        sql: &str,
        binds: &[Bind],
        max_rows: usize,
        token: &str,
    ) -> Result<Selected, String> {
        let fail = |e: mysql_async::Error| short(&e.to_string(), token);
        if !binds.is_empty() {
            let params = mysql_params(binds)?;
            let res = conn.exec_iter(sql, params).await.map_err(fail)?;
            return Self::collect(res, max_rows, token).await;
        }
        let res = conn.query_iter(sql).await.map_err(fail)?;
        Self::collect(res, max_rows, token).await
    }

    async fn collect<'a, 't: 'a, P>(
        mut res: mysql_async::QueryResult<'a, 't, P>,
        max_rows: usize,
        token: &str,
    ) -> Result<Selected, String>
    where
        P: mysql_async::prelude::Protocol,
    {
        let fail = |e: mysql_async::Error| short(&e.to_string(), token);
        let columns: Vec<(String, String)> = res
            .columns_ref()
            .iter()
            .map(|c| (c.name_str().to_string(), type_name(c.column_type())))
            .collect();
        let types: Vec<ColumnType> = res.columns_ref().iter().map(|c| c.column_type()).collect();
        let mut out = Selected {
            columns,
            ..Selected::default()
        };
        while let Some(row) = res.next().await.map_err(fail)? {
            if out.rows.len() >= max_rows {
                // Enough: the connection is closed by the caller, which ends the statement.
                out.truncated = true;
                break;
            }
            out.rows.push(
                row.unwrap()
                    .into_iter()
                    .zip(types.iter())
                    .map(|(v, ty)| cell(v, *ty))
                    .collect(),
            );
        }
        Ok(out)
    }

    async fn drop_database(
        &self,
        t: (Uuid, Uuid),
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String> {
        // One token and one login for the whole drop; the token lives as long as the drop may.
        let (opts, ident) = self.identity(t, catalog, run_as, self.limit).await?;
        let token = ident.token.clone();
        drop_database_on(
            |_| MySession::open(opts.clone(), catalog, &token),
            catalog,
            schema,
            self.limit,
            &token,
        )
        .await
    }
}

#[async_trait::async_trait]
impl EngineSql for StarRocksEngineSql {
    async fn dialect(&self, _w: Uuid, _d: Uuid) -> Result<Dialect, String> {
        Ok(Dialect::StarRocks)
    }

    async fn drop_schema(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String> {
        if !is_ci_schema_name(schema) || !plain(catalog) {
            return Err("refusing to drop a schema egret did not name".into());
        }
        self.drop_database((workspace, database), catalog, schema, run_as)
            .await
    }

    async fn select(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
    ) -> Result<Selected, String> {
        self.select_within(
            workspace, database, catalog, schema, run_as, sql, max_rows, self.limit,
        )
        .await
    }

    async fn select_within(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
        limit: Duration,
    ) -> Result<Selected, String> {
        if !is_ci_schema_name(schema) || !plain(catalog) {
            return Err("refusing to read a schema egret did not name".into());
        }
        is_read(sql).map_err(String::from)?;
        self.run(
            (workspace, database),
            catalog,
            run_as,
            vec![sql.to_string()],
            max_rows,
            limit,
        )
        .await
    }
}

#[async_trait::async_trait]
impl WapSql for StarRocksEngineSql {
    async fn dialect(&self, _t: &WapTarget) -> Result<Dialect, String> {
        Ok(Dialect::StarRocks)
    }

    async fn execute(&self, t: &WapTarget, sql: &str) -> Result<(), String> {
        if !plain(&t.catalog) || has_statement_separator(sql) || !is_wap_housekeeping(sql) {
            return Err("refusing a statement egret did not build".into());
        }
        self.run(
            (t.workspace, t.database),
            &t.catalog,
            &t.run_as,
            vec![sql.to_string()],
            0,
            self.limit,
        )
        .await
        .map(|_| ())
    }

    async fn query(&self, t: &WapTarget, sql: &str, max_rows: usize) -> Result<Selected, String> {
        if !plain(&t.catalog) || sql.trim_end().trim_end_matches(';').contains(';') {
            return Err("refusing a statement egret did not build".into());
        }
        self.run(
            (t.workspace, t.database),
            &t.catalog,
            &t.run_as,
            vec![sql.to_string()],
            max_rows,
            self.limit,
        )
        .await
    }

    async fn execute_bound(&self, t: &WapTarget, sql: &str, _binds: &[Bind]) -> Result<(), String> {
        // `execute` here only runs the housekeeping statements egret builds itself, which take no
        // value from a file; a prepared statement may not do what an unprepared one may not.
        let _ = (t, sql);
        Err("refusing a statement egret did not build".into())
    }

    async fn query_bound(
        &self,
        t: &WapTarget,
        sql: &str,
        binds: &[Bind],
        max_rows: usize,
    ) -> Result<Selected, String> {
        if !plain(&t.catalog) || sql.trim_end().trim_end_matches(';').contains(';') {
            return Err("refusing a statement egret did not build".into());
        }
        self.run_with(
            (t.workspace, t.database),
            &t.catalog,
            &t.run_as,
            vec![sql.to_string()],
            binds,
            max_rows,
            self.limit,
        )
        .await
    }

    async fn tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        if !plain(&t.catalog) || !plain(schema) {
            return Err("refusing to read a schema egret did not name".into());
        }
        let sql = format!(
            "SELECT table_name FROM information_schema.tables WHERE table_schema = '{schema}'"
        );
        let r = self
            .run(
                (t.workspace, t.database),
                &t.catalog,
                &t.run_as,
                vec![sql],
                10_000,
                self.limit,
            )
            .await?;
        Ok(r.rows
            .iter()
            .filter_map(|row| row.first().and_then(Value::as_str).map(str::to_lowercase))
            .collect())
    }

    /// Adoption is refused on StarRocks, so nothing is renamed from this list.
    async fn base_tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        self.tables_in(t, schema).await
    }

    async fn drop_wap_schema(&self, t: &WapTarget, schema: &str) -> Result<(), String> {
        if !plain(&t.catalog) || !is_wap_schema_name(schema) {
            return Err("refusing to drop a schema egret did not name".into());
        }
        let id = (t.workspace, t.database);
        let (opts, ident) = self.identity(id, &t.catalog, &t.run_as, self.limit).await?;
        let token = ident.token.clone();
        drop_release_database_on(
            |_| MySession::open(opts.clone(), &t.catalog, &token),
            &t.catalog,
            schema,
            self.limit,
            &token,
        )
        .await
    }
}

/// Picks Trino or StarRocks per call from the engine of the project's database.
pub struct AdaptiveEngineSql {
    engines: EngineDirectory,
    trino: TrinoEngineSql,
    starrocks: StarRocksEngineSql,
}

impl AdaptiveEngineSql {
    pub fn new(engines: EngineDirectory, tokens: Arc<dyn DbtEngineTokens>) -> Self {
        Self {
            trino: TrinoEngineSql::new(engines.clone(), tokens.clone()),
            starrocks: StarRocksEngineSql::new(engines.clone(), tokens),
            engines,
        }
    }

    async fn adapter(&self, w: Uuid, d: Uuid) -> Result<Adapter, String> {
        self.engines
            .adapter(w, d)
            .await
            .map_err(|_| "the engine was not found".to_string())
    }
}

#[async_trait::async_trait]
impl EngineSql for AdaptiveEngineSql {
    async fn dialect(&self, w: Uuid, d: Uuid) -> Result<Dialect, String> {
        Ok(match self.adapter(w, d).await? {
            Adapter::StarRocks => Dialect::StarRocks,
            Adapter::Trino => Dialect::Trino,
        })
    }

    async fn select_within(
        &self,
        w: Uuid,
        d: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
        limit: Duration,
    ) -> Result<Selected, String> {
        match self.adapter(w, d).await? {
            Adapter::StarRocks => {
                self.starrocks
                    .select_within(w, d, catalog, schema, run_as, sql, max_rows, limit)
                    .await
            }
            Adapter::Trino => {
                self.trino
                    .select(w, d, catalog, schema, run_as, sql, max_rows)
                    .await
            }
        }
    }

    async fn drop_schema(
        &self,
        w: Uuid,
        d: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String> {
        match self.adapter(w, d).await? {
            Adapter::StarRocks => {
                self.starrocks
                    .drop_schema(w, d, catalog, schema, run_as)
                    .await
            }
            Adapter::Trino => self.trino.drop_schema(w, d, catalog, schema, run_as).await,
        }
    }

    async fn select(
        &self,
        w: Uuid,
        d: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
    ) -> Result<Selected, String> {
        match self.adapter(w, d).await? {
            Adapter::StarRocks => {
                self.starrocks
                    .select(w, d, catalog, schema, run_as, sql, max_rows)
                    .await
            }
            Adapter::Trino => {
                self.trino
                    .select(w, d, catalog, schema, run_as, sql, max_rows)
                    .await
            }
        }
    }
}

#[async_trait::async_trait]
impl WapSql for AdaptiveEngineSql {
    async fn dialect(&self, t: &WapTarget) -> Result<Dialect, String> {
        EngineSql::dialect(self, t.workspace, t.database).await
    }

    async fn execute(&self, t: &WapTarget, sql: &str) -> Result<(), String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.execute(t, sql).await,
            Adapter::Trino => self.trino.execute(t, sql).await,
        }
    }

    async fn execute_within(
        &self,
        t: &WapTarget,
        sql: &str,
        limit: std::time::Duration,
    ) -> Result<(), String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.execute_within(t, sql, limit).await,
            Adapter::Trino => self.trino.execute_within(t, sql, limit).await,
        }
    }

    async fn query(&self, t: &WapTarget, sql: &str, max_rows: usize) -> Result<Selected, String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.query(t, sql, max_rows).await,
            Adapter::Trino => self.trino.query(t, sql, max_rows).await,
        }
    }

    async fn execute_bound(&self, t: &WapTarget, sql: &str, binds: &[Bind]) -> Result<(), String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.execute_bound(t, sql, binds).await,
            Adapter::Trino => self.trino.execute_bound(t, sql, binds).await,
        }
    }

    async fn query_bound(
        &self,
        t: &WapTarget,
        sql: &str,
        binds: &[Bind],
        max_rows: usize,
    ) -> Result<Selected, String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.query_bound(t, sql, binds, max_rows).await,
            Adapter::Trino => self.trino.query_bound(t, sql, binds, max_rows).await,
        }
    }

    async fn tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.tables_in(t, schema).await,
            Adapter::Trino => self.trino.tables_in(t, schema).await,
        }
    }

    async fn base_tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.base_tables_in(t, schema).await,
            Adapter::Trino => self.trino.base_tables_in(t, schema).await,
        }
    }

    async fn drop_wap_schema(&self, t: &WapTarget, schema: &str) -> Result<(), String> {
        match self.adapter(t.workspace, t.database).await? {
            Adapter::StarRocks => self.starrocks.drop_wap_schema(t, schema).await,
            Adapter::Trino => self.trino.drop_wap_schema(t, schema).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(v: &[u8], ty: ColumnType) -> Value {
        cell(My::Bytes(v.to_vec()), ty)
    }

    #[test]
    fn cells_keep_every_digit_of_every_column_type() {
        use ColumnType::*;
        // TINYINT and BOOLEAN are numbers.
        assert_eq!(text(b"1", MYSQL_TYPE_TINY), json!(1));
        assert_eq!(text(b"-128", MYSQL_TYPE_TINY), json!(-128));
        // BIGINT and the unsigned range above it: a JSON number up to 2^53 (what a JS client
        // keeps exactly), the decimal text beyond, so no client rounds it.
        assert_eq!(
            text(b"9007199254740992", MYSQL_TYPE_LONGLONG),
            json!(9_007_199_254_740_992_i64)
        );
        assert_eq!(
            text(b"-9007199254740992", MYSQL_TYPE_LONGLONG),
            json!(-9_007_199_254_740_992_i64)
        );
        assert_eq!(
            text(b"9007199254740993", MYSQL_TYPE_LONGLONG),
            json!("9007199254740993")
        );
        assert_eq!(
            text(b"-9007199254740993", MYSQL_TYPE_LONGLONG),
            json!("-9007199254740993")
        );
        assert_eq!(
            text(b"9223372036854775807", MYSQL_TYPE_LONGLONG),
            json!("9223372036854775807")
        );
        assert_eq!(
            text(b"-9223372036854775808", MYSQL_TYPE_LONGLONG),
            json!("-9223372036854775808")
        );
        assert_eq!(
            text(b"18446744073709551615", MYSQL_TYPE_LONGLONG),
            json!("18446744073709551615")
        );
        // The binary protocol takes the same path.
        assert_eq!(
            cell(My::UInt(u64::MAX), MYSQL_TYPE_LONGLONG),
            json!("18446744073709551615")
        );
        assert_eq!(
            cell(My::Int(i64::MIN), MYSQL_TYPE_LONGLONG),
            json!("-9223372036854775808")
        );
        assert_eq!(cell(My::Int(42), MYSQL_TYPE_LONGLONG), json!(42));
        assert_eq!(cell(My::UInt(2), MYSQL_TYPE_LONGLONG), json!(2));
        // LARGEINT beyond u64: a string, never rounded through f64.
        let big = "170141183460469231731687303715884105727";
        assert_eq!(text(big.as_bytes(), MYSQL_TYPE_VARCHAR), json!(big));
        assert_eq!(text(big.as_bytes(), MYSQL_TYPE_LONGLONG), json!(big));
        assert_eq!(
            text(
                b"-170141183460469231731687303715884105728",
                MYSQL_TYPE_LONGLONG
            ),
            json!("-170141183460469231731687303715884105728")
        );
        // DECIMAL: text, trailing zeros kept.
        assert_eq!(
            text(
                b"1234567890123456789012345678.1200000000",
                MYSQL_TYPE_NEWDECIMAL
            ),
            json!("1234567890123456789012345678.1200000000")
        );
        assert_eq!(text(b"0.10", MYSQL_TYPE_DECIMAL), json!("0.10"));
        // FLOAT/DOUBLE: numbers; NaN and infinity have no JSON number, so they stay text.
        assert_eq!(text(b"1.5", MYSQL_TYPE_DOUBLE), json!(1.5));
        assert_eq!(text(b"1.5", MYSQL_TYPE_FLOAT), json!(1.5));
        assert_eq!(text(b"nan", MYSQL_TYPE_DOUBLE), json!("nan"));
        assert_eq!(text(b"inf", MYSQL_TYPE_DOUBLE), json!("inf"));
        assert_eq!(text(b"-inf", MYSQL_TYPE_FLOAT), json!("-inf"));
        // Dates and times: text as the server prints them.
        assert_eq!(text(b"2026-12-15", MYSQL_TYPE_DATE), json!("2026-12-15"));
        assert_eq!(
            text(b"2026-12-15 01:02:03", MYSQL_TYPE_DATETIME),
            json!("2026-12-15 01:02:03")
        );
        // Strings: Unicode intact; a NUL byte kept; invalid UTF-8 replaced, no panic.
        assert_eq!(
            text("Việt – 日本 🦀".as_bytes(), MYSQL_TYPE_VAR_STRING),
            json!("Việt – 日本 🦀")
        );
        assert_eq!(text(b"a\0b", MYSQL_TYPE_VAR_STRING), json!("a\u{0}b"));
        assert_eq!(
            text(&[0x66, 0xff, 0x6f], MYSQL_TYPE_VAR_STRING),
            json!("f\u{fffd}o")
        );
        assert_eq!(
            text(&[0xff, 0xfe], MYSQL_TYPE_BLOB),
            json!("\u{fffd}\u{fffd}")
        );
        // JSON and the types that arrive as JSON text: not parsed, so they compare as text.
        for (t, ty) in [
            ("{\"a\": [1, 2]}", MYSQL_TYPE_JSON),
            ("[1,2,3]", MYSQL_TYPE_VAR_STRING),
            ("{1:2}", MYSQL_TYPE_VAR_STRING),
            ("{\"x\":1}", MYSQL_TYPE_VAR_STRING),
            ("", MYSQL_TYPE_VAR_STRING),
        ] {
            assert_eq!(text(t.as_bytes(), ty), json!(t));
        }
        // NULL is not the empty string.
        assert_eq!(cell(My::NULL, MYSQL_TYPE_VAR_STRING), Value::Null);
        assert_eq!(cell(My::NULL, MYSQL_TYPE_LONGLONG), Value::Null);
        assert_ne!(text(b"", MYSQL_TYPE_VAR_STRING), Value::Null);
        // A number column that holds text (a driver surprise) is kept as text, not lost.
        assert_eq!(text(b"abc", MYSQL_TYPE_LONGLONG), json!("abc"));
    }

    #[test]
    fn type_names_are_the_drivers_lowercased() {
        use ColumnType::*;
        assert_eq!(type_name(MYSQL_TYPE_LONGLONG), "longlong");
        assert_eq!(type_name(MYSQL_TYPE_NEWDECIMAL), "newdecimal");
        assert_eq!(type_name(MYSQL_TYPE_VAR_STRING), "var_string");
        assert_eq!(type_name(MYSQL_TYPE_JSON), "json");
    }

    fn profile() -> Value {
        json!({"adapter": "starrocks", "host": "fe.example", "port": 9030, "user": "svc_dbt_w_prod",
               "token": "JWT.TOKEN.X", "verify": true, "tls_cert": null})
    }

    #[test]
    fn a_semicolon_is_a_separator_only_outside_literals_identifiers_and_comments() {
        let cases: &[(&str, bool)] = &[
            ("select 'a;b'", false),
            ("select 'it''s;ok'", false),
            ("select 'a\\';b'", false),
            ("select \"a;b\"", false),
            ("select \"a\\\";b\"", false),
            ("select `a;b`", false),
            ("select `a``;b`", false),
            ("select `a\\`", false),
            ("select `a\\`; drop table t", true),
            ("select 1 -- ; ;\n", false),
            ("select 1 --\t; ;\n", false),
            ("select 2--1;x", true),
            ("select 2--;x", true),
            ("select 1 /* ; */", false),
            ("select 1 /* a; b */ + 1", false),
            ("select 1;", false),
            ("select 1;  \n", false),
            ("select 1;;", false),
            ("select 1 /* c */;", false),
            ("select 1; select 2", true),
            ("select 'a;b'; select 'c;d'", true),
            ("select 1; -- trailing", true),
            ("select 1; /* trailing */", true),
            ("select 1 /* ; */; select 2", true),
            // Fail closed on ambiguous/unterminated input.
            ("select 'unclosed", true),
            ("select \"unclosed", true),
            ("select `unclosed", true),
            ("select 1 /* unclosed", true),
        ];
        for (sql, want) in cases {
            assert_eq!(
                has_statement_separator(sql),
                *want,
                "sql={sql:?} expected separator={want}"
            );
        }
    }

    #[test]
    fn a_dash_dash_is_read_both_ways_and_a_separator_under_either_reading_counts() {
        let cases: &[(&str, bool)] = &[
            // Bypass: StarRocks comments out `--'` to the LF, the MySQL-manual reading sees a
            // string `'\n; drop table t --'`. The engine would run `drop table t`.
            ("select 1 --'\n; drop table t --'", true),
            ("select 1 --'\r; drop table t --'", true),
            ("select 2--1;x", true),
            // Under the engine's reading this `;` is in a comment; fail closed anyway.
            ("select 1 --x;\n+ 2", true),
            // Both readings agree it is inert.
            ("select 'a;b' -- c;", false),
            ("select 'a;b' --c", false),
            ("select 1 -- note\nfrom t", false),
            ("select 1 --x\n+ 2", false),
        ];
        for (sql, want) in cases {
            assert_eq!(
                has_statement_separator(sql),
                *want,
                "sql={sql:?} expected separator={want}"
            );
        }
    }

    /// Pins the scanner's treatment of `#`: StarRocks 4.1.3 ignores the character and still
    /// reads what follows (`SELECT 1 #x` is a column `x`), so it is code, not a comment.
    /// If a version made `#` a comment this must become fail-closed like `--`.
    #[test]
    fn a_hash_is_code_not_a_comment() {
        let cases: &[(&str, bool)] = &[
            ("select 1 #x", false),
            ("select 1 #; drop table t", true),
            ("select 1 # c\n; drop table t", true),
            ("select '#;'", false),
        ];
        for (sql, want) in cases {
            assert_eq!(
                has_statement_separator(sql),
                *want,
                "sql={sql:?} expected separator={want}"
            );
        }
    }

    /// `/*! ... */` is scanned as an ordinary comment: StarRocks 4.1.3 does not execute its
    /// contents (measured), so a `;` inside is inert. Version-dependent; see `lifecycle.rs`.
    #[test]
    fn a_versioned_executable_comment_is_an_ordinary_comment() {
        assert!(!has_statement_separator("select 1 /*! ; */"));
        assert!(!has_statement_separator("select 1 /*!50000 ; */"));
    }

    struct NoTokens;

    #[async_trait::async_trait]
    impl DbtEngineTokens for NoTokens {
        async fn mint(&self, _user: Uuid, _ttl_s: u64) -> Result<EngineIdentity, String> {
            Err("unused".into())
        }

        async fn mint_service(&self, _name: &str, _ttl_s: u64) -> Result<EngineIdentity, String> {
            Err("unused".into())
        }
    }

    fn starrocks_sql() -> StarRocksEngineSql {
        let db = egret_metastore::Db::connect_lazy("postgres://egret:egret@127.0.0.1:1/egret_test")
            .expect("lazy db");
        StarRocksEngineSql::new(EngineDirectory::new(db), Arc::new(NoTokens))
    }

    #[tokio::test]
    async fn select_within_and_execute_refuse_multiple_statements_but_accept_literals() {
        let sql = starrocks_sql();
        let ws = Uuid::new_v4();
        let database = Uuid::new_v4();
        let target = WapTarget {
            workspace: ws,
            database,
            catalog: "lake".into(),
            run_as: "svc_dbt_w_prod".into(),
        };
        for bad in ["select 1; select 2", "select 1; -- trailing"] {
            let e = sql
                .select_within(
                    ws,
                    database,
                    "lake",
                    "ci_ab12cd34_7",
                    "svc_dbt_w_prod",
                    bad,
                    1,
                    Duration::from_secs(1),
                )
                .await
                .unwrap_err();
            assert_eq!(e, "refusing a statement with a separator", "{bad}");
            let e = sql.execute(&target, bad).await.unwrap_err();
            assert_eq!(e, "refusing a statement egret did not build", "{bad}");
        }
        for ok in ["select 'a;b'", "select `a;b`", "select 1 /* ; */"] {
            let e = sql
                .select_within(
                    ws,
                    database,
                    "lake",
                    "ci_ab12cd34_7",
                    "svc_dbt_w_prod",
                    ok,
                    1,
                    Duration::from_secs(1),
                )
                .await
                .unwrap_err();
            assert_eq!(e, "the run-as principal cannot be used", "{ok}");
            let e = sql.execute(&target, ok).await.unwrap_err();
            assert_eq!(e, "refusing a statement egret did not build", "{ok}");
        }
    }

    #[test]
    fn the_statement_gate_reads_one_select_or_with_and_refuses_anything_else() {
        for ok in [
            "SELECT 1",
            "select * from t limit 3",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "/* c */ SELECT 1",
            "SELECT 1;",
            "SELECT 1;;",
            "SELECT 1;   ",
            "SeLeCt 1;",
            "/* c */ SeLeCt 1",
            "SELECT 'a;b'",
            "SELECT 1 /* ; */",
            "SELECT 'drop table'",
            "SELECT `into` FROM t",
            "SELECT `files` FROM t",
            "SELECT load_date, set_id, selection, dropbox, updated, created_at, task_id FROM t WHERE name = 'set'",
            "SeLeCt \"set\", \"outfile\" FROM t",
            "SELECT `a``b` FROM t",
            "SELECT 1 -- ; drop table t\n",
            "SELECT 1 /* drop table files outfile */",
            "SELECT 1 #\n",
            "SELECT 1 # note\n",
            "SELECT 'a#b'",
            "SELECT '#'",
            "SELECT '/*+ SET_VAR(query_timeout=1) */'",
            "SELECT 1 /* + not a hint */",
            "SELECT 1 /*! not a hint */",
            "SELECT `set_var` FROM t",
            "select 'a\\';b'",
        ] {
            assert_eq!(is_read(ok), Ok(()), "{ok:?}");
        }
        for bad in [
            "INSERT INTO t SELECT 1",
            "DROP TABLE t",
            "SET query_timeout = 1",
            "KILL 1",
            "SHOW TABLES",
            "",
            "   ",
            "-- only a comment\n",
            "/* only a comment */",
            "(SELECT 1)",
            "/* c */\nDROP TABLE t",
            "/* */ insert into t values (1)",
            "# leading comment\nSELECT 1",
            "\nDROP TABLE t",
            "UPDATE t SET x = 1",
            "DELETE FROM t",
            "CREATE TABLE t (x INT)",
            "ALTER TABLE t ADD COLUMN x INT",
            "GRANT SELECT ON t TO u",
            "REVOKE SELECT ON t FROM u",
            "EXECUTE AS root WITH NO REVERT",
            "ADMIN SET FRONTEND CONFIG ('x'='1')",
            "CACHE SELECT * FROM t",
            "INSTALL PLUGIN FROM '/tmp/x.zip'",
            "LOAD LABEL d.l (DATA INFILE('x') INTO TABLE t) WITH BROKER",
            "BROKER LOAD d.l",
            "SUBMIT TASK t AS SELECT 1",
            "EXPORT TABLE t TO 'file:///x' WITH BROKER",
            "CREATE EXTERNAL CATALOG c PROPERTIES('type'='jdbc')",
            "CREATE RESOURCE r PROPERTIES('driver_url'='http://x')",
        ] {
            assert_eq!(is_read(bad), Err(NOT_A_READ), "{bad:?}");
        }
        for bad in [
            "SELECT * FROM t INTO OUTFILE 's3://b/k'",
            "select * from files('path'='file:///etc/passwd')",
            "SELECT * FROM t INTO DUMPFILE 'x'",
            "select * from t into/**/outfile 'x'",
            "SELECT 1 /* c */ INTO OUTFILE 'x'",
            "SELECT 1 /* c */ DROP TABLE t",
            "SELECT * FROM t\nINTO\nOUTFILE 'x'",
            "SELECT * FROM t\tINTO\tOUTFILE 'x'",
            "SeLeCt * FrOm FiLeS('x')",
            "SELECT SLEEP(10)",
            "SELECT * FROM t WHERE set = 1",
            "SELECT * FROM t WHERE load = 1",
            "SELECT * FROM t WHERE task = 1",
            "SELECT * FROM t WHERE driver_url = 'x'",
            "SELECT * FROM t WHERE catalog = 'x'",
            "SELECT * FROM t WHERE resource = 'x'",
            "SELECT * FROM t WHERE broker = 'x'",
            "SELECT * FROM t WHERE export = 'x'",
            "SELECT * FROM t WHERE plugin = 'x'",
            "SELECT * FROM t WHERE execute = 'x'",
            "SELECT * FROM t WHERE admin = 'x'",
            "SELECT * FROM t WHERE cache = 'x'",
            // S1: `#` is not a comment on StarRocks 4.2; the words after it are live code.
            "SELECT 1 # comment with drop table\n",
            "SELECT 1 # drop table",
            "SELECT 1 # into outfile 'file:///tmp/x'\n",
            "SELECT 1 #\nDROP TABLE t",
            "select * from # files('path'='file:///etc/hostname','format'='csv')",
            "select 1 # into outfile 'file:///tmp/x' properties('format'='csv')",
            // M1: optimizer hints override the server-pinned session.
            "SELECT /*+ SET_VAR(query_timeout=99999) */ 1",
            "SELECT /*+ set_var(sql_mode='') */ 1",
            "/*+ SET_VAR(query_timeout=1) */ SELECT 1",
            "SELECT /*+ SET_USER_VARIABLE('x'='1') */ 1",
            "SELECT 1 WHERE set_var = 1",
            "SELECT 1 WHERE SeT_uSeR_vArIaBlE = 1",
            // L1: `--x` is not a comment under the NeedsSpace reading.
            "select 1 --x into outfile 'x'",
            "select 1 --x into outfile 'x'\n",
        ] {
            assert_eq!(is_read(bad), Err(REACHES_OUTSIDE), "{bad:?}");
        }
        // Every denied word, whole-word, case-insensitive.
        for word in [
            "OUTFILE",
            "DUMPFILE",
            "INTO",
            "FILES",
            "EXPORT",
            "LOAD",
            "BROKER",
            "SUBMIT",
            "TASK",
            "CATALOG",
            "RESOURCE",
            "DRIVER_URL",
            "SET",
            "ADMIN",
            "GRANT",
            "REVOKE",
            "EXECUTE",
            "CACHE",
            "PLUGIN",
            "INSTALL",
            "KILL",
            "CREATE",
            "ALTER",
            "DROP",
            "INSERT",
            "UPDATE",
            "DELETE",
            "SLEEP",
            "SET_VAR",
            "SET_USER_VARIABLE",
        ] {
            for sql in [
                format!("SELECT 1 WHERE {} = 1", word),
                format!("select 1 where {} = 1", word.to_lowercase()),
                format!("SeLeCt 1 WhErE {} = 1", word),
            ] {
                assert_eq!(is_read(&sql), Err(REACHES_OUTSIDE), "{sql:?}");
            }
        }
        for bad in [
            "select 1; select 2",
            "select 1; -- trailing",
            "/* */ SeLeCt 1; DROP TABLE t",
        ] {
            assert_eq!(is_read(bad), Err(STATEMENT_SEPARATOR), "{bad:?}");
        }
    }

    /// X4: `#` starts a comment to the end of the line under one reading, and the gate scans
    /// that reading too. Here the `#`-as-comment reading hides the quote and exposes `into
    /// outfile` on the next line, while the `#`-as-code reading swallows it in a string; the gate
    /// must refuse because one reading refuses.
    #[test]
    fn a_hash_reading_starts_a_comment_to_the_end_of_the_line() {
        let probe = "select 1 #'\n into outfile\n--'";
        assert_eq!(is_read(probe), Err(REACHES_OUTSIDE), "{probe:?}");
        assert_eq!(is_read("SELECT 1 # note\n"), Ok(()));
    }

    /// X5: `--x` (no space after `--`) is always a comment under one reading; the other reading
    /// leaves it as code. QA's probe must be refused because the always-comment reading exposes
    /// `into outfile` on the next line.
    #[test]
    fn a_dash_dash_without_a_space_is_always_a_comment() {
        for probe in [
            "select 1 --'\n into outfile\n--'",
            "select 1 --x'\n into outfile\n--'",
        ] {
            assert_eq!(is_read(probe), Err(REACHES_OUTSIDE), "{probe:?}");
        }
    }

    /// L1: `DENIED_WORDS` matches bare words (fail closed), so a column named like one is refused
    /// unless it is quoted as an identifier with backticks.
    #[test]
    fn a_bare_denied_column_name_is_refused_but_a_backticked_one_passes() {
        for word in ["task", "cache"] {
            let bare = format!("select {word} from jobs");
            assert_eq!(is_read(&bare), Err(REACHES_OUTSIDE), "{bare:?}");
            let quoted = format!("select `{word}` from jobs");
            assert_eq!(is_read(&quoted), Ok(()), "{quoted:?}");
        }
    }

    #[tokio::test]
    async fn select_within_applies_the_statement_gate_before_any_connection() {
        let sql = starrocks_sql();
        let (ws, database) = (Uuid::new_v4(), Uuid::new_v4());
        let call = |q: &'static str| {
            let sql = &sql;
            async move {
                sql.select_within(
                    ws,
                    database,
                    "lake",
                    "ci_ab12cd34_7",
                    "svc_dbt_w_prod",
                    q,
                    1,
                    Duration::from_secs(1),
                )
                .await
                .unwrap_err()
            }
        };
        assert_eq!(call("DROP TABLE t").await, NOT_A_READ);
        assert_eq!(
            call("SELECT * FROM FILES('path'='file:///etc/passwd')").await,
            REACHES_OUTSIDE
        );
        assert_eq!(call("SELECT 1; SELECT 2").await, STATEMENT_SEPARATOR);
        // Preview SQL with a model named like a denied word (backticked identifier) is accepted:
        // it gets as far as minting the run-as token.
        for ok in [
            "SELECT * FROM `lake`.`ci_ab12cd34_7`.`files` LIMIT 3",
            "SELECT * FROM `lake`.`ci_ab12cd34_7`.`into` LIMIT 3",
            "SELECT * FROM `lake`.`ci_ab12cd34_7`.`orders` LIMIT 3",
        ] {
            assert_eq!(
                call(ok).await,
                "the run-as principal cannot be used",
                "{ok}"
            );
        }
    }

    #[test]
    fn session_setup_selects_the_catalog_and_pins_an_empty_sql_mode() {
        assert_eq!(
            session_setup_statements("lake"),
            vec![
                "SET CATALOG `lake`".to_string(),
                "SET sql_mode = ''".to_string()
            ]
        );
        assert_eq!(
            session_setup_statements("a`b"),
            vec![
                "SET CATALOG `a``b`".to_string(),
                "SET sql_mode = ''".to_string()
            ]
        );
    }

    #[test]
    fn a_random_sql_is_never_accepted_with_a_denied_word_outside_a_literal() {
        // Deterministic 2000-case fuzz: safe expressions alone stay accepted; adding a denied
        // word outside literals/comments/quoted identifiers is refused.
        let denied = [
            "OUTFILE", "FILES", "EXPORT", "LOAD", "BROKER", "SET", "DROP", "INSERT", "SLEEP",
        ];
        let safe_fragments = [
            "id",
            "load_date",
            "set_id",
            "'set'",
            "\"drop\"",
            "`files`",
            "`set`",
            "/* drop */",
            "/* + */",
            "# note",
            "<=> 1",
            "AND id > 2",
            "LIKE 'a%'",
            "+ 1",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for n in 0..2000 {
            let mut expr = String::from("SELECT 1");
            let pieces = 1 + next() % 4;
            for _ in 0..pieces {
                expr.push(' ');
                expr.push_str(safe_fragments[next() % safe_fragments.len()]);
            }
            assert_eq!(is_read(&expr), Ok(()), "case {n}: {expr:?}");
            let word = denied[next() % denied.len()];
            let injected = format!("{expr}\nWHERE {word} = 1");
            assert_eq!(
                is_read(&injected),
                Err(REACHES_OUTSIDE),
                "case {n}: {injected:?}"
            );
        }
    }

    #[tokio::test]
    async fn execute_only_allows_wap_housekeeping_shapes() {
        let sql = starrocks_sql();
        let target = WapTarget {
            workspace: Uuid::new_v4(),
            database: Uuid::new_v4(),
            catalog: "lake".into(),
            run_as: "svc_dbt_w_prod".into(),
        };
        for ok in [
            "CREATE SCHEMA IF NOT EXISTS \"lake\".\"mart__r7\"",
            "ALTER TABLE \"lake\".\"mart\".\"orders\" RENAME TO \"lake\".\"mart__r7\".\"orders\"",
            "CREATE OR REPLACE VIEW \"lake\".\"mart\".\"orders\" SECURITY DEFINER AS SELECT * FROM \"lake\".\"mart__r7\".\"orders\"",
        ] {
            assert_eq!(
                sql.execute(&target, ok).await.unwrap_err(),
                "the run-as principal cannot be used",
                "{ok}"
            );
        }
        for bad in [
            "select 'a;b'",
            "SELECT 1",
            "DROP TABLE \"lake\".\"mart\".\"orders\"",
            "CREATE TABLE x (a INT)",
            "GRANT SELECT ON t TO u",
            "CREATE OR REPLACE VIEW \"lake\".\"mart\".\"orders\" AS SELECT * FROM files('x')",
        ] {
            assert_eq!(
                sql.execute(&target, bad).await.unwrap_err(),
                "refusing a statement egret did not build",
                "{bad}"
            );
        }
    }

    #[test]
    fn an_identifier_is_backticked_and_a_backtick_is_doubled() {
        assert_eq!(bt("ci_ab12cd34_7"), "`ci_ab12cd34_7`");
        assert_eq!(bt("a`b"), "`a``b`");
        assert_eq!(bt("x`; DROP DATABASE y; --"), "`x``; DROP DATABASE y; --`");
    }

    #[test]
    fn a_schema_is_emptied_by_kind_then_dropped() {
        let held = vec![
            ("orders".to_string(), "BASE TABLE".to_string()),
            ("v_orders".to_string(), "VIEW".to_string()),
            ("mv".to_string(), "MATERIALIZED VIEW".to_string()),
            ("we`ird".to_string(), "BASE TABLE".to_string()),
        ];
        let got = drop_schema_statements("lake", "ci_ab12cd34_7", &held);
        assert_eq!(
            got,
            vec![
                "DROP TABLE IF EXISTS `lake`.`ci_ab12cd34_7`.`orders`",
                "DROP VIEW IF EXISTS `lake`.`ci_ab12cd34_7`.`v_orders`",
                "DROP MATERIALIZED VIEW IF EXISTS `lake`.`ci_ab12cd34_7`.`mv`",
                "DROP TABLE IF EXISTS `lake`.`ci_ab12cd34_7`.`we``ird`",
                "DROP DATABASE IF EXISTS `lake`.`ci_ab12cd34_7`",
            ]
        );
    }

    #[test]
    fn force_is_spelled_only_on_the_internal_catalog() {
        let got = drop_schema_statements(
            "default_catalog",
            "ci_ab12cd34_7",
            &[("t".to_string(), "BASE TABLE".to_string())],
        );
        assert_eq!(
            got[0],
            "DROP TABLE IF EXISTS `default_catalog`.`ci_ab12cd34_7`.`t` FORCE"
        );
        assert_eq!(
            got[1],
            "DROP DATABASE IF EXISTS `default_catalog`.`ci_ab12cd34_7` FORCE"
        );
    }

    #[test]
    fn the_connection_is_tls_with_the_token_as_the_openid_password() {
        let o = opts_from_profile(&profile()).unwrap();
        assert_eq!(o.user(), Some("svc_dbt_w_prod"));
        assert_eq!(o.pass(), Some("JWT.TOKEN.X"));
        assert_eq!(o.tcp_port(), 9030);
        assert!(o.ssl_opts().is_some(), "never a plaintext login");
    }

    #[test]
    fn a_pinned_certificate_is_a_root_and_verify_false_is_the_only_way_out() {
        let mut p = profile();
        p["tls_cert"] = json!("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n");
        let o = opts_from_profile(&p).unwrap();
        assert_eq!(o.ssl_opts().unwrap().root_certs().len(), 1);
        assert!(!o.ssl_opts().unwrap().accept_invalid_certs());
        p["verify"] = json!(false);
        let o = opts_from_profile_with(&p, true).unwrap();
        assert!(o.ssl_opts().unwrap().accept_invalid_certs());
    }

    #[test]
    fn verify_false_is_refused_unless_the_demo_flag_is_set() {
        let mut p = profile();
        p["verify"] = json!(false);
        let e = opts_from_profile_with(&p, false).unwrap_err();
        assert!(e.contains(ALLOW_INSECURE_TLS), "{e}");
        assert!(!e.contains("JWT.TOKEN.X"));
    }

    #[test]
    fn a_view_the_engine_lists_as_materialized_is_dropped_as_one() {
        let held = vec![
            ("v".to_string(), "VIEW".to_string()),
            ("mv".to_string(), "VIEW".to_string()),
            ("t".to_string(), "BASE TABLE".to_string()),
        ];
        let mvs: std::collections::HashSet<String> = ["mv".to_string()].into();
        let got = drop_schema_statements("lake", "ci_ab12cd34_7", &mark_materialized(held, &mvs));
        assert_eq!(got[0], "DROP VIEW IF EXISTS `lake`.`ci_ab12cd34_7`.`v`");
        assert_eq!(
            got[1],
            "DROP MATERIALIZED VIEW IF EXISTS `lake`.`ci_ab12cd34_7`.`mv`"
        );
        assert_eq!(got[2], "DROP TABLE IF EXISTS `lake`.`ci_ab12cd34_7`.`t`");
    }

    #[test]
    fn an_incomplete_profile_is_refused() {
        for k in ["host", "user", "token"] {
            let mut p = profile();
            p[k] = json!("");
            assert!(opts_from_profile(&p).is_err(), "{k}");
        }
        let mut p = profile();
        p["port"] = json!(0);
        assert!(opts_from_profile(&p).is_err());
    }

    #[test]
    fn a_message_loses_the_token_and_all_but_its_first_line() {
        let m = "Access denied for JWT.TOKEN.X\nsecond line";
        assert_eq!(short(m, "JWT.TOKEN.X"), "Access denied for ***");
        assert!(short(&"x".repeat(900), "t").len() <= 300);
    }

    #[test]
    fn cells_keep_numbers_numeric_and_decimals_exact() {
        use ColumnType::*;
        assert_eq!(
            cell(My::Bytes(b"42".to_vec()), MYSQL_TYPE_LONGLONG),
            json!(42)
        );
        assert_eq!(
            cell(My::Bytes(b"1.5".to_vec()), MYSQL_TYPE_DOUBLE),
            json!(1.5)
        );
        assert_eq!(
            cell(
                My::Bytes(b"12345678901234567890.123456789".to_vec()),
                MYSQL_TYPE_NEWDECIMAL
            ),
            json!("12345678901234567890.123456789")
        );
        assert_eq!(cell(My::NULL, MYSQL_TYPE_VAR_STRING), Value::Null);
        assert_eq!(
            cell(My::Bytes(b"2026-12-13".to_vec()), MYSQL_TYPE_DATE),
            json!("2026-12-13")
        );
        assert_eq!(type_name(MYSQL_TYPE_LONGLONG), "longlong");
    }

    /// The wording each engine uses for "this database, table or catalog is not there". The
    /// StarRocks lines were captured from 4.1.6 (`starrocks_live_missing_object_messages`), as
    /// the mysql driver renders them.
    #[test]
    fn engine_says_missing_follows_each_engines_own_wording() {
        use crate::engine::Adapter::{StarRocks as Sr, Trino as Tr};
        use crate::engine_sql::engine_says_missing;
        let missing = [
            (Sr, "ERROR 5501 (3F000): Getting analyzing error. Detail message: Unknown database 'no_such_db'."),
            (Sr, "ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'ci_ab12cd34_7.no_such_table'."),
            (Sr, "ERROR 5078 (42000): Getting analyzing error. Detail message: Unknown catalog 'no_such_catalog'."),
            (Sr, "ERROR 5078 (42000): Unknown catalog 'no_such_catalog'"),
            (Sr, "Server error: `ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'a.b'.'"),
            (Sr, "error 5502 (42602): getting analyzing error. detail message: UNKNOWN TABLE 'a.b'."),
            (Sr, "ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'a.b'.\nmore lines"),
            (Tr, "line 1:15: Table 'c.s.t' does not exist"),
            (Tr, "Schema 's' not found"),
            (Tr, "Column 'x' cannot be resolved"),
            (Tr, "first line\nTable 'c.s.t' does not exist"),
        ];
        for (a, m) in missing {
            assert!(engine_says_missing(a, m), "{a:?}: {m}");
        }
        let other = [
            (Sr, "ERROR 5203 (42000): Access denied; you need (at least one of) the SELECT privilege(s) on TABLE t for this operation."),
            (Sr, "ERROR 5024 (53400): Query reached its timeout of 1 seconds, please increase the 'query_timeout' session variable and retry"),
            (Sr, "ERROR 1064 (HY000): Getting syntax error at line 1, column 0. Detail message: Unexpected input 'SELEC'"),
            (Sr, "ERROR 1050 (42S01): Getting analyzing error. Detail message: Table 't' already exists."),
            (Sr, "ERROR 1064 (HY000): Getting analyzing error. Detail message: Column 'nope' cannot be resolved."),
            (Sr, "engine unreachable: connection refused"),
            (Sr, "the engine did not finish the statement in time"),
            (Sr, ""),
            // Only the first line is the wording: a later line is not.
            (Sr, "ERROR 1064 (HY000): syntax error near 'x'\nUnknown table 'a.b'"),
            // Another engine's wording does not count either way.
            (Sr, "line 1:15: Table 'c.s.t' does not exist"),
            (Tr, "ERROR 5502 (42602): Unknown table 'a.b'."),
        ];
        for (a, m) in other {
            assert!(!engine_says_missing(a, m), "{a:?}: {m}");
        }
    }

    /// A denied read must not be taken for "the model was removed", even when the denial quotes
    /// something that looks like the missing wording.
    #[test]
    fn an_access_denied_that_quotes_a_missing_looking_name_is_not_missing() {
        use crate::engine_sql::engine_says_missing;
        assert!(!engine_says_missing(
            Adapter::StarRocks,
            "ERROR 5203 (42000): Access denied; you need the SELECT privilege on TABLE unknown table 'x'"
        ));
    }

    // ---- schema drop on one connection ------------------------------------------------------

    use std::sync::Mutex;

    #[derive(Default)]
    struct Log {
        opens: usize,
        closed: usize,
        /// `close()` called on purpose (as opposed to the session being dropped).
        closes: usize,
        statements: Vec<String>,
    }

    #[derive(Clone, Default)]
    struct Script {
        tables: Vec<(String, String)>,
        mvs: Vec<String>,
        mv_list_fails: bool,
        /// The Nth `DROP` (1-based) fails with this message.
        fail_drop: Option<(usize, String)>,
        /// Every statement takes this long (tokio's paused clock).
        delay: Duration,
        /// A `DROP` never returns.
        hang_on_drop: bool,
        /// The list of materialized views never returns.
        hang_on_mv: bool,
        /// What a second list of the tables still shows.
        left: Vec<(String, String)>,
    }

    struct FakeSession {
        log: Arc<Mutex<Log>>,
        script: Script,
        drops: usize,
    }

    impl Drop for FakeSession {
        fn drop(&mut self) {
            self.log.lock().unwrap().closed += 1;
        }
    }

    #[async_trait::async_trait]
    impl Session for FakeSession {
        async fn exec(&mut self, sql: &str, max_rows: usize) -> Result<Selected, String> {
            self.log.lock().unwrap().statements.push(sql.to_string());
            if !self.script.delay.is_zero() {
                tokio::time::sleep(self.script.delay).await;
            }
            let rows = |v: Vec<Vec<Value>>| {
                let truncated = v.len() > max_rows;
                Selected {
                    columns: vec![],
                    rows: v.into_iter().take(max_rows).collect(),
                    truncated,
                }
            };
            if sql.contains("information_schema.materialized_views") {
                if self.script.hang_on_mv {
                    std::future::pending::<()>().await;
                }
                if self.script.mv_list_fails {
                    return Err("Unknown table 'information_schema.materialized_views'".into());
                }
                return Ok(rows(
                    self.script.mvs.iter().map(|m| vec![json!(m)]).collect(),
                ));
            }
            if sql.contains("information_schema.tables") {
                let again = self.drops > 0;
                let held = if again {
                    &self.script.left
                } else {
                    &self.script.tables
                };
                return Ok(rows(
                    held.iter().map(|(n, k)| vec![json!(n), json!(k)]).collect(),
                ));
            }
            if sql.starts_with("DROP") {
                self.drops += 1;
                if self.script.hang_on_drop {
                    std::future::pending::<()>().await;
                }
                if let Some((n, msg)) = &self.script.fail_drop {
                    if *n == self.drops {
                        return Err(msg.clone());
                    }
                }
            }
            Ok(Selected::default())
        }

        async fn close(self) {
            self.log.lock().unwrap().closes += 1;
        }
    }

    fn tables(n: usize) -> Vec<(String, String)> {
        (0..n)
            .map(|i| (format!("t{i}"), "BASE TABLE".to_string()))
            .collect()
    }

    async fn drop_with(
        script: Script,
        catalog: &str,
        limit: Duration,
        log: &Arc<Mutex<Log>>,
    ) -> Result<(), String> {
        drop_database_on(
            |_| {
                let (log, script) = (log.clone(), script.clone());
                async move {
                    log.lock().unwrap().opens += 1;
                    Ok(FakeSession {
                        log,
                        script,
                        drops: 0,
                    })
                }
            },
            catalog,
            "ci_ab12cd34_7",
            limit,
            "TOKEN",
        )
        .await
    }

    /// (sessions dropped, `close()` calls).
    fn closed(log: &Arc<Mutex<Log>>) -> (usize, usize) {
        let l = log.lock().unwrap();
        (l.closed, l.closes)
    }

    fn drops(log: &Arc<Mutex<Log>>) -> Vec<String> {
        log.lock()
            .unwrap()
            .statements
            .iter()
            .filter(|s| s.starts_with("DROP"))
            .cloned()
            .collect()
    }

    #[tokio::test]
    async fn a_schema_is_dropped_on_one_connection_whatever_it_holds() {
        for n in [0usize, 1, 500] {
            let log = Arc::new(Mutex::new(Log::default()));
            let script = Script {
                tables: tables(n),
                ..Default::default()
            };
            drop_with(script, INTERNAL_CATALOG, Duration::from_secs(120), &log)
                .await
                .unwrap();
            assert_eq!(log.lock().unwrap().opens, 1, "{n} tables: one login");
            assert_eq!(closed(&log), (1, 1), "{n} tables: closed on purpose");
        }
    }

    async fn drop_release(script: Script, log: &Arc<Mutex<Log>>) -> Result<(), String> {
        drop_release_database_on(
            |_| {
                let (log, script) = (log.clone(), script.clone());
                async move {
                    log.lock().unwrap().opens += 1;
                    Ok(FakeSession {
                        log,
                        script,
                        drops: 0,
                    })
                }
            },
            INTERNAL_CATALOG,
            "mart__r1",
            Duration::from_secs(120),
            "TOKEN",
        )
        .await
    }

    #[tokio::test]
    async fn a_release_database_is_dropped_without_force() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(1),
            ..Default::default()
        };
        drop_release(script, &log).await.unwrap();
        assert_eq!(
            drops(&log),
            vec![
                "DROP TABLE IF EXISTS `default_catalog`.`mart__r1`.`t0` FORCE".to_string(),
                "DROP DATABASE IF EXISTS `default_catalog`.`mart__r1`".to_string(),
            ]
        );
        assert_eq!(closed(&log), (1, 1));
    }

    #[tokio::test]
    async fn a_release_database_that_still_holds_a_table_is_kept() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(1),
            left: vec![("late".into(), "BASE TABLE".into())],
            ..Default::default()
        };
        let e = drop_release(script, &log).await.unwrap_err();
        assert!(e.contains("late"), "{e}");
        assert!(
            !drops(&log).iter().any(|s| s.starts_with("DROP DATABASE")),
            "{:?}",
            drops(&log)
        );
        assert_eq!(closed(&log), (1, 1));
    }

    #[tokio::test]
    async fn each_kind_of_table_gets_its_own_drop_and_the_database_goes_last() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: vec![
                ("we`ird".into(), "BASE TABLE".into()),
                ("select".into(), "BASE TABLE".into()),
                ("v".into(), "VIEW".into()),
                ("mv".into(), "VIEW".into()),
                ("sys".into(), "SYSTEM VIEW".into()),
            ],
            mvs: vec!["mv".into()],
            ..Default::default()
        };
        drop_with(script, INTERNAL_CATALOG, Duration::from_secs(120), &log)
            .await
            .unwrap();
        let c = "`default_catalog`.`ci_ab12cd34_7`";
        assert_eq!(
            drops(&log),
            vec![
                format!("DROP TABLE IF EXISTS {c}.`we``ird` FORCE"),
                format!("DROP TABLE IF EXISTS {c}.`select` FORCE"),
                format!("DROP VIEW IF EXISTS {c}.`v`"),
                format!("DROP MATERIALIZED VIEW IF EXISTS {c}.`mv`"),
                format!("DROP TABLE IF EXISTS {c}.`sys` FORCE"),
                "DROP DATABASE IF EXISTS `default_catalog`.`ci_ab12cd34_7` FORCE".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_drop_stops_the_rest_closes_the_connection_and_a_second_run_finishes() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(5),
            fail_drop: Some((
                3,
                "boom with TOKEN inside\nsecond line with more TOKEN".into(),
            )),
            ..Default::default()
        };
        let e = drop_with(script, "lake", Duration::from_secs(120), &log)
            .await
            .unwrap_err();
        assert_eq!(e, "boom with *** inside");
        assert_eq!(drops(&log).len(), 3, "nothing after the failing statement");
        assert_eq!(closed(&log), (1, 1));
        // The failing statement is retried by the next run, which goes to the end.
        let log2 = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(2),
            ..Default::default()
        };
        drop_with(script, "lake", Duration::from_secs(120), &log2)
            .await
            .unwrap();
        assert_eq!(
            drops(&log2).last().unwrap(),
            "DROP DATABASE IF EXISTS `lake`.`ci_ab12cd34_7`"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn time_running_out_in_the_drop_phase_ends_it_closed_and_starts_nothing_after_the_deadline(
    ) {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(50),
            delay: Duration::from_secs(1),
            ..Default::default()
        };
        // 51 drops of a second each do not fit the 10 s plus 2 s the drops are given.
        let start = tokio::time::Instant::now();
        let e = drop_with(script, "lake", Duration::from_secs(10), &log)
            .await
            .unwrap_err();
        assert_eq!(e, TIMED_OUT);
        assert!(
            start.elapsed() <= drop_budget(Duration::from_secs(10), 51),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(log.lock().unwrap().closed, 1);
        assert!(drops(&log).len() < 10, "{}", drops(&log).len());
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_sent_once_the_deadline_has_passed() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(2),
            delay: Duration::from_secs(1),
            ..Default::default()
        };
        // SET (1 s), list (1 s), SET (1 s): the limit is spent before the view list is sent.
        let e = drop_with(script, "lake", Duration::from_secs(3), &log)
            .await
            .unwrap_err();
        assert_eq!(e, TIMED_OUT);
        let seen = log.lock().unwrap().statements.clone();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(
            seen.iter().all(|q| !q.contains("materialized_views")),
            "{seen:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_statement_is_ended_at_the_deadline() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(3),
            hang_on_drop: true,
            ..Default::default()
        };
        let e = drop_with(script, "lake", Duration::from_secs(30), &log)
            .await
            .unwrap_err();
        assert_eq!(e, TIMED_OUT);
        assert_eq!(closed(&log), (1, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn an_external_catalog_whose_view_list_hangs_times_out_instead_of_dropping_on() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(60),
            hang_on_mv: true,
            ..Default::default()
        };
        let e = drop_with(script, "lake", Duration::from_secs(30), &log)
            .await
            .unwrap_err();
        assert_eq!(e, TIMED_OUT);
        assert!(
            drops(&log).is_empty(),
            "the drops must not follow a timeout"
        );
        assert_eq!(log.lock().unwrap().closes, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_drop_closes_the_connection() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(3),
            hang_on_drop: true,
            ..Default::default()
        };
        let r = tokio::time::timeout(
            Duration::from_secs(5),
            drop_with(script, "lake", Duration::from_secs(120), &log),
        )
        .await;
        assert!(r.is_err(), "the caller gave up first");
        assert_eq!(log.lock().unwrap().opens, 1);
        assert_eq!(closed(&log).0, 1);
    }

    #[tokio::test]
    async fn a_limit_below_one_second_opens_no_connection() {
        for ms in [0u64, 999] {
            let log = Arc::new(Mutex::new(Log::default()));
            let e = drop_with(Script::default(), "lake", Duration::from_millis(ms), &log)
                .await
                .unwrap_err();
            assert_eq!(e, TIMED_OUT);
            assert_eq!(log.lock().unwrap().opens, 0);
        }
    }

    #[tokio::test]
    async fn a_schema_with_more_than_the_table_cap_is_refused_before_anything_is_dropped() {
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(MAX_DROP_TABLES + 1),
            ..Default::default()
        };
        let e = drop_with(script, "lake", Duration::from_secs(120), &log)
            .await
            .unwrap_err();
        assert_eq!(e, "refusing to drop a schema with more than 100000 tables");
        assert!(drops(&log).is_empty());
        assert_eq!(log.lock().unwrap().closed, 1);
        // Exactly the cap is fine.
        let log = Arc::new(Mutex::new(Log::default()));
        let script = Script {
            tables: tables(MAX_DROP_TABLES),
            ..Default::default()
        };
        drop_with(script, "lake", Duration::from_secs(120), &log)
            .await
            .unwrap();
        assert_eq!(drops(&log).len(), MAX_DROP_TABLES + 1);
    }

    #[tokio::test]
    async fn a_missing_materialized_view_list_is_logged_for_an_external_catalog_and_fatal_in_the_internal_one(
    ) {
        let script = Script {
            tables: vec![("t".into(), "BASE TABLE".into())],
            mv_list_fails: true,
            ..Default::default()
        };
        let log = Arc::new(Mutex::new(Log::default()));
        drop_with(script.clone(), "lake", Duration::from_secs(120), &log)
            .await
            .unwrap();
        assert_eq!(drops(&log).len(), 2);
        let log = Arc::new(Mutex::new(Log::default()));
        let e = drop_with(script, INTERNAL_CATALOG, Duration::from_secs(120), &log)
            .await
            .unwrap_err();
        assert!(e.contains("materialized_views"), "{e}");
        assert!(drops(&log).is_empty());
        assert_eq!(log.lock().unwrap().closed, 1);
    }

    #[tokio::test]
    async fn the_server_is_told_how_long_is_left_before_each_phase() {
        let log = Arc::new(Mutex::new(Log::default()));
        drop_with(
            Script {
                tables: tables(1),
                ..Default::default()
            },
            "lake",
            Duration::from_secs(120),
            &log,
        )
        .await
        .unwrap();
        let sets: Vec<String> = log
            .lock()
            .unwrap()
            .statements
            .iter()
            .filter(|s| s.starts_with("SET query_timeout"))
            .cloned()
            .collect();
        // Three phases: list, materialized views, drops. Real time passes between them, so a
        // phase may see a second less, never more.
        assert_eq!(sets.len(), 3, "{sets:?}");
        for s in sets {
            let n: u64 = s.rsplit(' ').next().unwrap().parse().unwrap();
            assert!((119..=120).contains(&n), "{s}");
        }
    }

    #[test]
    fn the_budget_grows_with_the_statements_and_stops_at_the_cap() {
        let l = Duration::from_secs(120);
        assert_eq!(drop_budget(l, 0), l);
        assert_eq!(drop_budget(l, 19), l);
        assert_eq!(drop_budget(l, 20), l + Duration::from_secs(1));
        assert_eq!(drop_budget(l, 500), l + Duration::from_secs(25));
        assert_eq!(drop_budget(l, 100_001), DROP_CAP);
        assert_eq!(query_timeout_secs(Duration::from_millis(400)), 1);
        assert_eq!(query_timeout_secs(Duration::ZERO), 1);
        assert_eq!(query_timeout_secs(Duration::from_secs(600)), 600);
    }

    #[test]
    fn the_dialect_quotes_a_preview_target_with_backticks() {
        assert_eq!(
            Dialect::StarRocks.table("lake", "ci_ab12cd34_7", "orders"),
            "`lake`.`ci_ab12cd34_7`.`orders`"
        );
        assert_eq!(
            Dialect::Trino.table("lake", "s", "o"),
            "\"lake\".\"s\".\"o\""
        );
    }

    const LIVE_LIMIT: Duration = Duration::from_secs(30);

    fn live_opts() -> Opts {
        let addr = std::env::var("EGRET_TEST_STARROCKS").expect("EGRET_TEST_STARROCKS");
        let (h, p) = addr.split_once(':').unwrap();
        OptsBuilder::default()
            .ip_or_hostname(h.to_string())
            .tcp_port(p.parse().unwrap())
            .user(Some("root".to_string()))
            .prefer_socket(false)
            .max_allowed_packet(Some(1 << 24))
            .wait_timeout(Some(600))
            .into()
    }

    fn live_user_opts(user: &str, pass: &str) -> Opts {
        let addr = std::env::var("EGRET_TEST_STARROCKS").expect("EGRET_TEST_STARROCKS");
        let (h, p) = addr.split_once(':').unwrap();
        OptsBuilder::default()
            .ip_or_hostname(h.to_string())
            .tcp_port(p.parse().unwrap())
            .user(Some(user.to_string()))
            .pass(Some(pass.to_string()))
            .prefer_socket(false)
            .max_allowed_packet(Some(1 << 24))
            .wait_timeout(Some(600))
            .into()
    }

    /// Patched FE `4.2.0-egret.2` + official CN/BE `4.2.0`: a run-as account granted only SELECT
    /// on a model table still cannot use the engine-side bypasses, the session is pinned
    /// server-side (catalog, empty `sql_mode`, `query_timeout`), and the gate refuses them before
    /// any statement is built. Run with `EGRET_TEST_STARROCKS=127.0.0.1:19031`.
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_select_only_account_denies_bypass_and_session_is_pinned() {
        let tag = Uuid::new_v4().simple().to_string();
        let schema = format!("ds_g7b3_{}", &tag[..8]);
        let user = format!("svc_dbt_g7b3_{}", &tag[..8]);
        let pass = "G7b3-live-pw";
        let mut root = mysql_async::Conn::new(live_opts()).await.unwrap();
        for q in [
            format!("DROP DATABASE IF EXISTS `{schema}` FORCE"),
            format!("CREATE DATABASE `{schema}`"),
            format!(
                "CREATE TABLE `{schema}`.`orders` (id BIGINT, name VARCHAR(50), secret VARCHAR(50)) \
                 DISTRIBUTED BY HASH(id) BUCKETS 1 PROPERTIES('replication_num'='1')"
            ),
            format!(
                "INSERT INTO `{schema}`.`orders` VALUES (1, 'a', 's1'), (2, 'b', 's2')"
            ),
            format!("DROP USER IF EXISTS '{user}'@'%'"),
            format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{pass}'"),
            format!(
                "GRANT SELECT ON TABLE `{schema}`.`orders` TO USER '{user}'@'%'"
            ),
        ] {
            root.query_drop(q).await.unwrap();
        }
        // A server-side session pins catalog, sql_mode and query_timeout without user SET.
        let out = StarRocksEngineSql::in_session(
            &mut root,
            INTERNAL_CATALOG,
            vec!["SELECT @@sql_mode, @@catalog, @@query_timeout".to_string()],
            1,
            Duration::from_secs(17),
            "",
        )
        .await
        .unwrap();
        assert_eq!(out.rows.len(), 1, "{:?}", out.rows);
        let row = &out.rows[0];
        assert_eq!(
            row[0],
            json!(""),
            "sql_mode must be pinned empty (no PIPES_AS_CONCAT)"
        );
        assert_eq!(
            row[1],
            json!(INTERNAL_CATALOG),
            "catalog must be pinned server-side"
        );
        assert_eq!(
            row[2],
            json!(17),
            "query_timeout must follow the call limit"
        );

        let grants: Vec<(String, String, String)> = root
            .query(format!("SHOW GRANTS FOR '{user}'@'%'"))
            .await
            .unwrap();
        let text = format!("{grants:?}");
        assert!(
            text.contains("SELECT ON TABLE") && text.contains(&format!("{schema}.orders")),
            "run-as account grant: {text}"
        );
        for forbidden in ["EXPORT", "OPERATE", "ALL PRIVILEGES"] {
            assert!(
                !text.to_uppercase().contains(forbidden),
                "run-as account must not hold {forbidden}: {text}"
            );
        }

        let mut run_as = mysql_async::Conn::new(live_user_opts(&user, pass))
            .await
            .unwrap();
        let n: Vec<u64> = run_as
            .query(format!("SELECT count(*) FROM `{schema}`.`orders`"))
            .await
            .unwrap();
        assert_eq!(n, vec![2]);
        let bypasses = [
            format!("SELECT * FROM `{schema}`.`orders` INTO OUTFILE 'file:///tmp/g7b3_live.csv'"),
            "SELECT * FROM FILES('path'='file:///etc/passwd','format'='csv')".to_string(),
            format!("EXPORT TABLE `{schema}`.`orders` TO 'file:///tmp/g7b3_live_exp/' WITH BROKER"),
            format!(
                "INSERT INTO FILES('path'='file:///tmp/g7b3_live.parquet','format'='parquet') \
                 SELECT * FROM `{schema}`.`orders`"
            ),
            "select * from # files('path'='file:///etc/hostname','format'='csv')".to_string(),
            "select 1 # into outfile 'file:///tmp/g7b3_live_hash.csv' properties('format'='csv')"
                .to_string(),
        ];
        for sql in &bypasses {
            assert!(is_read(sql).is_err(), "the gate accepted: {sql}");
            let e = run_as
                .query_drop(sql.as_str())
                .await
                .expect_err(&format!("a SELECT-only account ran: {sql}"));
            let msg = e.to_string();
            assert!(
                msg.to_uppercase().contains("DENIED")
                    || msg.to_uppercase().contains("OPERATE")
                    || msg.to_uppercase().contains("EXPORT"),
                "unexpected refusal for {sql}: {msg}"
            );
            assert!(
                !msg.contains(pass),
                "the password leaked into the error: {msg}"
            );
        }
        let _ = run_as.disconnect().await;
        root.query_drop(format!("DROP USER IF EXISTS '{user}'@'%'"))
            .await
            .unwrap();
        root.query_drop(format!("DROP DATABASE IF EXISTS `{schema}` FORCE"))
            .await
            .unwrap();
        let _ = root.disconnect().await;
    }

    /// Prints the three "missing" messages a real StarRocks gives and checks that
    /// `engine_says_missing` reads them (and a denial and a missing column) as the unit test
    /// expects. Creates nothing.
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_missing_object_messages() {
        use crate::engine_sql::engine_says_missing;
        let ask = |sql: &'static str| async move {
            let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
            let e = StarRocksEngineSql::in_session(
                &mut c,
                INTERNAL_CATALOG,
                vec![sql.to_string()],
                1,
                LIVE_LIMIT,
                "",
            )
            .await
            .unwrap_err();
            let _ = c.disconnect().await;
            println!("{sql}\n  -> {e}");
            e
        };
        for sql in [
            "SELECT * FROM `no_such_db`.`t`",
            "SELECT * FROM `default_catalog`.`information_schema`.`no_such_table`",
            "SELECT * FROM `no_such_catalog`.`s`.`t`",
        ] {
            assert!(
                engine_says_missing(Adapter::StarRocks, &ask(sql).await),
                "{sql}"
            );
        }
        let e = ask("SELECT nope FROM `default_catalog`.`information_schema`.`tables`").await;
        assert!(!engine_says_missing(Adapter::StarRocks, &e), "{e}");
        let e = ask("SELEC 1").await;
        assert!(!engine_says_missing(Adapter::StarRocks, &e), "{e}");
    }

    /// The whole drop on one real connection: a table, a view, a materialized view, then gone.
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_a_schema_is_dropped_on_one_connection() {
        let schema = "ci_cd34ef56_8";
        let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
        for q in [
            format!("DROP DATABASE IF EXISTS `{schema}` FORCE"),
            format!("CREATE DATABASE `{schema}`"),
            format!(
                "CREATE TABLE `{schema}`.`orders` (id BIGINT) DISTRIBUTED BY HASH(id) BUCKETS 1 \
                 PROPERTIES('replication_num'='1')"
            ),
            format!("CREATE VIEW `{schema}`.`v` AS SELECT * FROM `{schema}`.`orders`"),
            format!(
                "CREATE MATERIALIZED VIEW `{schema}`.`mv` DISTRIBUTED BY HASH(id) BUCKETS 1 \
                 REFRESH ASYNC PROPERTIES('replication_num'='1') AS SELECT id FROM `{schema}`.`orders`"
            ),
        ] {
            c.query_drop(q).await.unwrap();
        }
        let before: Vec<String> = c
            .query("SELECT connection_id() FROM dual")
            .await
            .map(|v: Vec<u64>| v.into_iter().map(|x| x.to_string()).collect())
            .unwrap();
        assert_eq!(before.len(), 1);
        let opens = std::sync::atomic::AtomicUsize::new(0);
        drop_database_on(
            |_| {
                opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                MySession::open(live_opts(), INTERNAL_CATALOG, "")
            },
            INTERNAL_CATALOG,
            schema,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap();
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
        let left: Vec<String> = c
            .query(format!(
                "SELECT schema_name FROM information_schema.schemata WHERE schema_name = '{schema}'"
            ))
            .await
            .unwrap();
        assert!(left.is_empty(), "{left:?}");
        // Run again: the schema is already gone and that is not an error.
        drop_database_on(
            |_| MySession::open(live_opts(), INTERNAL_CATALOG, ""),
            INTERNAL_CATALOG,
            schema,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap();
    }

    /// Every column type read back through the real driver, and which ones `<=>` can compare
    /// (the list `data_diff::uncomparable` is built from).
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_every_column_type_reads_back_and_only_aggregate_states_do_not_compare()
    {
        let schema = "ci_ef56ab78_9";
        let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
        let cols = [
            ("c_bool", "BOOLEAN", "true"),
            ("c_tiny", "TINYINT", "-128"),
            ("c_big", "BIGINT", "9223372036854775807"),
            (
                "c_large",
                "LARGEINT",
                "170141183460469231731687303715884105727",
            ),
            (
                "c_dec",
                "DECIMAL(38,10)",
                "1234567890123456789012345678.1200000000",
            ),
            ("c_dbl", "DOUBLE", "1.5"),
            ("c_date", "DATE", "'2026-12-15'"),
            ("c_dt", "DATETIME", "'2026-12-15 01:02:03'"),
            ("c_str", "VARCHAR(100)", "'Việt 日本'"),
            ("c_json", "JSON", "parse_json('{\"a\": [1, 2]}')"),
            ("c_arr", "ARRAY<INT>", "[1, 2]"),
            ("c_map", "MAP<INT,INT>", "map{1:2}"),
            ("c_struct", "STRUCT<a INT, b INT>", "row(1, 2)"),
        ];
        let ddl: Vec<String> = cols.iter().map(|(n, t, _)| format!("{n} {t}")).collect();
        let vals: Vec<&str> = cols.iter().map(|(_, _, v)| *v).collect();
        for q in [
            format!("DROP DATABASE IF EXISTS `{schema}` FORCE"),
            format!("CREATE DATABASE `{schema}`"),
            format!(
                "CREATE TABLE `{schema}`.`t` (id BIGINT, {}) DISTRIBUTED BY HASH(id) BUCKETS 1 \
                 PROPERTIES('replication_num'='1')",
                ddl.join(", ")
            ),
            format!(
                "INSERT INTO `{schema}`.`t` VALUES (1, {}), (2, {})",
                vals.join(", "),
                vec!["NULL"; vals.len()].join(", ")
            ),
            format!(
                "CREATE TABLE `{schema}`.`agg` (id BIGINT, bm BITMAP BITMAP_UNION, h HLL HLL_UNION) \
                 AGGREGATE KEY(id) DISTRIBUTED BY HASH(id) BUCKETS 1 PROPERTIES('replication_num'='1')"
            ),
        ] {
            c.query_drop(q).await.unwrap();
        }
        let read = |sql: String| async move {
            let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
            let r = StarRocksEngineSql::in_session(
                &mut c,
                INTERNAL_CATALOG,
                vec![sql],
                10,
                LIVE_LIMIT,
                "",
            )
            .await;
            let _ = c.disconnect().await;
            r
        };
        // Types as `information_schema` names them, for the skip list and the type-change check.
        let names = read(format!(
            "SELECT column_name, data_type FROM information_schema.columns WHERE table_schema = '{schema}' \
             ORDER BY table_name, ordinal_position"
        ))
        .await
        .unwrap();
        println!("{:?}", names.rows);
        let ty = |n: &str| {
            names
                .rows
                .iter()
                .find(|r| r[0] == json!(n))
                .map(|r| r[1].as_str().unwrap().to_string())
                .unwrap()
        };
        assert_eq!(ty("bm"), "bitmap");
        assert_eq!(ty("h"), "hll");
        assert_eq!(ty("c_large"), "bigint unsigned", "the LARGEINT quirk");
        // Values: the row with data, then the row of NULLs.
        let row = read(format!("SELECT * FROM `{schema}`.`t` ORDER BY id"))
            .await
            .unwrap();
        println!("{:?}", row.rows);
        let (full, nulls) = (&row.rows[0], &row.rows[1]);
        assert_eq!(full[2], json!(-128));
        assert_eq!(full[3], json!(i64::MAX.to_string()));
        assert_eq!(full[4], json!("170141183460469231731687303715884105727"));
        assert_eq!(full[5], json!("1234567890123456789012345678.1200000000"));
        assert_eq!(full[6], json!(1.5));
        assert_eq!(full[9], json!("Việt 日本"));
        assert!(nulls[1..].iter().all(|v| v.is_null()), "{nulls:?}");
        // `<=>` works on every comparable type, including the complex ones; a differing value is seen.
        for (n, _, _) in &cols {
            let same = read(format!("SELECT count(*) FROM `{schema}`.`t` a JOIN `{schema}`.`t` b ON a.id = b.id WHERE NOT (a.{n} <=> b.{n})")).await;
            assert_eq!(same.unwrap().rows[0][0], json!(0), "{n}");
            let diff = read(format!("SELECT count(*) FROM `{schema}`.`t` a JOIN `{schema}`.`t` b ON a.id <> b.id WHERE NOT (a.{n} <=> b.{n})")).await;
            assert_eq!(diff.unwrap().rows[0][0], json!(2), "{n}");
        }
        for n in ["bm", "h"] {
            let e = read(format!("SELECT count(*) FROM `{schema}`.`agg` a JOIN `{schema}`.`agg` b ON a.id = b.id WHERE NOT (a.{n} <=> b.{n})")).await;
            assert!(e.is_err(), "{n} should not compare");
        }
        c.query_drop(format!("DROP DATABASE IF EXISTS `{schema}` FORCE"))
            .await
            .unwrap();
    }

    /// The server ends a statement at `query_timeout`, and a capped read of a huge result closes
    /// without draining it.
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_a_slow_statement_is_ended_by_the_server_and_a_capped_read_does_not_hang(
    ) {
        let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
        let t = std::time::Instant::now();
        let e = StarRocksEngineSql::in_session(
            &mut c,
            INTERNAL_CATALOG,
            vec!["SELECT sleep(30)".to_string()],
            1,
            Duration::from_secs(2),
            "",
        )
        .await
        .unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(15), "{e}");
        // The session is still usable after the server ended the statement, and it carries the
        // limit the caller asked for.
        let timeout: Vec<u64> = c.query("SELECT @@query_timeout").await.unwrap();
        assert_eq!(timeout, vec![2]);
        assert!(
            e.to_lowercase().contains("timeout") || e.to_lowercase().contains("time"),
            "the error says why: {e}"
        );
        let mut c = mysql_async::Conn::new(live_opts()).await.unwrap();
        let t = std::time::Instant::now();
        let r = StarRocksEngineSql::in_session(
            &mut c,
            INTERNAL_CATALOG,
            vec!["SELECT * FROM TABLE(generate_series(1, 20000000))".to_string()],
            2,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap();
        assert_eq!((r.rows.len(), r.truncated), (2, true));
        let _ = c.disconnect().await;
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    }

    /// Against a real StarRocks (root, plain MySQL: the JWT login itself is covered by the G7a
    /// spike). `docker run -p 127.0.0.1:19030:9030 starrocks/allin1-ubuntu:4.1.6`, then
    /// `EGRET_TEST_STARROCKS=127.0.0.1:19030 cargo test -p egret-dbt --lib -- --ignored starrocks_live`.
    #[tokio::test]
    #[ignore = "needs a StarRocks container (EGRET_TEST_STARROCKS=host:port)"]
    async fn starrocks_live_select_caps_rows_and_a_schema_is_emptied_and_dropped() {
        let addr = std::env::var("EGRET_TEST_STARROCKS").expect("EGRET_TEST_STARROCKS");
        let (h, p) = addr.split_once(':').unwrap();
        let opts: Opts = OptsBuilder::default()
            .ip_or_hostname(h.to_string())
            .tcp_port(p.parse().unwrap())
            .user(Some("root".to_string()))
            .prefer_socket(false)
            .max_allowed_packet(Some(1 << 24))
            .wait_timeout(Some(600))
            .into();
        let mut c = mysql_async::Conn::new(opts).await.unwrap();
        let schema = "ci_ab12cd34_7";
        for q in [
            format!("DROP DATABASE IF EXISTS `{schema}` FORCE"),
            format!("CREATE DATABASE `{schema}`"),
            format!(
                "CREATE TABLE `{schema}`.`orders` (id BIGINT, amount DECIMAL(10,2), note VARCHAR(20)) \
                 DISTRIBUTED BY HASH(id) BUCKETS 1 PROPERTIES('replication_num'='1')"
            ),
            format!("INSERT INTO `{schema}`.`orders` VALUES (1, 1.50, 'a'), (2, 2.25, NULL), (3, 3.00, 'c')"),
            format!("CREATE VIEW `{schema}`.`v_orders` AS SELECT * FROM `{schema}`.`orders`"),
            format!(
                "CREATE MATERIALIZED VIEW `{schema}`.`mv_orders` DISTRIBUTED BY HASH(id) BUCKETS 1 \
                 REFRESH ASYNC PROPERTIES('replication_num'='1') \
                 AS SELECT id, amount FROM `{schema}`.`orders`"
            ),
        ] {
            c.query_drop(q).await.unwrap();
        }
        let sel = format!(
            "SELECT * FROM {} ORDER BY id LIMIT 4",
            Dialect::StarRocks.table(INTERNAL_CATALOG, schema, "orders")
        );
        let all = StarRocksEngineSql::in_session(
            &mut c,
            INTERNAL_CATALOG,
            vec![sel.clone()],
            10,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap();
        assert_eq!(all.rows.len(), 3);
        assert!(!all.truncated);
        assert_eq!(all.columns[0], ("id".to_string(), "longlong".to_string()));
        assert_eq!(all.rows[0][0], json!(1));
        assert_eq!(all.rows[0][1], json!("1.50"));
        assert_eq!(all.rows[1][2], Value::Null);
        let capped =
            StarRocksEngineSql::in_session(&mut c, INTERNAL_CATALOG, vec![sel], 2, LIVE_LIMIT, "")
                .await
                .unwrap();
        assert_eq!((capped.rows.len(), capped.truncated), (2, true));
        // Empty it by kind, then drop.
        let held = StarRocksEngineSql::in_session(
            &mut c,
            INTERNAL_CATALOG,
            vec![format!(
                "SELECT table_name, table_type FROM information_schema.tables \
                 WHERE table_schema = '{schema}'"
            )],
            1000,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap();
        let mvs: std::collections::HashSet<String> = StarRocksEngineSql::in_session(
            &mut c,
            INTERNAL_CATALOG,
            vec![format!(
                "SELECT table_name FROM information_schema.materialized_views \
                 WHERE table_schema = '{schema}'"
            )],
            1000,
            LIVE_LIMIT,
            "",
        )
        .await
        .unwrap()
        .rows
        .iter()
        .map(|r| r[0].as_str().unwrap().to_string())
        .collect();
        assert_eq!(mvs, ["mv_orders".to_string()].into(), "{mvs:?}");
        let tables: Vec<(String, String)> = held
            .rows
            .iter()
            .map(|r| (r[0].as_str().unwrap().into(), r[1].as_str().unwrap().into()))
            .collect();
        assert_eq!(tables.len(), 3, "{tables:?}");
        let tables = mark_materialized(tables, &mvs);
        let stmts = drop_schema_statements(INTERNAL_CATALOG, schema, &tables);
        let mut c = mysql_async::Conn::new(
            OptsBuilder::default()
                .ip_or_hostname(h.to_string())
                .tcp_port(p.parse().unwrap())
                .user(Some("root".to_string()))
                .prefer_socket(false)
                .max_allowed_packet(Some(1 << 24))
                .wait_timeout(Some(600)),
        )
        .await
        .unwrap();
        StarRocksEngineSql::in_session(&mut c, INTERNAL_CATALOG, stmts, 0, LIVE_LIMIT, "")
            .await
            .unwrap();
        let left: Vec<String> = c
            .query(format!(
                "SELECT schema_name FROM information_schema.schemata WHERE schema_name = '{schema}'"
            ))
            .await
            .unwrap();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn mysql_params_keep_each_type_and_never_become_text() {
        use crate::pipeline_bind::Bind;
        use chrono::{DateTime, NaiveDate};
        let ts = DateTime::parse_from_rfc3339("2026-12-16T13:14:15.250+07:00").unwrap();
        let p = mysql_params(&[
            Bind::Null,
            Bind::Bool(true),
            Bind::Bool(false),
            Bind::Int(i64::MIN),
            Bind::Int(i64::MAX),
            Bind::Float(1.5),
            // A decimal arrives as text and stays text: the engine casts it.
            Bind::Text("12345678901234567890.123456789".into()),
            Bind::Text("it's -- /* \\ \n".into()),
            Bind::Date(NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()),
            Bind::Timestamp(ts),
        ])
        .unwrap();
        let mysql_async::Params::Positional(v) = p else {
            panic!("positional")
        };
        assert_eq!(
            v,
            vec![
                My::NULL,
                My::Int(1),
                My::Int(0),
                My::Int(i64::MIN),
                My::Int(i64::MAX),
                My::Double(1.5),
                My::Bytes(b"12345678901234567890.123456789".to_vec()),
                My::Bytes("it's -- /* \\ \n".as_bytes().to_vec()),
                My::Date(2026, 12, 16, 0, 0, 0, 0),
                // The wall clock of the zone the timestamp carries.
                My::Date(2026, 12, 16, 13, 14, 15, 250_000),
            ]
        );
    }

    #[test]
    fn mysql_params_refuse_a_float_that_is_not_finite() {
        use crate::pipeline_bind::Bind;
        for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                mysql_params(&[Bind::Int(1), Bind::Float(f)]).is_err(),
                "{f}"
            );
        }
    }

    #[test]
    fn an_injection_payload_is_one_byte_string_parameter() {
        use crate::pipeline_bind::Bind;
        let payload = "'; DROP TABLE x; --";
        let p = mysql_params(&[Bind::Text(payload.into())]).unwrap();
        assert_eq!(
            p,
            mysql_async::Params::Positional(vec![My::Bytes(payload.as_bytes().to_vec())])
        );
    }

    #[tokio::test]
    async fn a_bound_query_on_starrocks_checks_the_text_but_never_pastes_a_value() {
        use crate::pipeline_bind::Bind;
        let sql = starrocks_sql();
        let target = WapTarget {
            workspace: Uuid::new_v4(),
            database: Uuid::new_v4(),
            catalog: "lake".into(),
            run_as: "svc_dbt_w_prod".into(),
        };
        let bad = sql
            .query_bound(&target, "select 1; select 2", &[Bind::Int(1)], 1)
            .await
            .unwrap_err();
        assert_eq!(bad, "refusing a statement egret did not build");
        // The bind path accepts one plain statement and goes on to the run-as identity.
        let ok = sql
            .query_bound(
                &target,
                "select * from t where x = ?",
                &[Bind::Text("'; DROP TABLE x; --".into())],
                1,
            )
            .await
            .unwrap_err();
        assert_eq!(ok, "the run-as principal cannot be used");
        // User SQL cannot reach the WAP execute path on StarRocks, bound or not.
        let refused = sql
            .execute_bound(&target, "select * from t where x = ?", &[Bind::Int(1)])
            .await
            .unwrap_err();
        assert_eq!(refused, "refusing a statement egret did not build");
    }
}
