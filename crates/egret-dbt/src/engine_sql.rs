//! Runs the one statement egret itself sends to the engine for CI: dropping a CI schema.
//!
//! The statement runs as the CI environment's run-as service account (the account the build used,
//! so the account that owns what is dropped), never as a person. Only a schema egret names
//! (`ci_<project8>_<n>`) and a plain catalog identifier can be dropped.

use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

use crate::ci_guard::is_ci_schema_name;
use crate::engine::{Adapter, DbtEngineTokens, EngineDirectory};
use crate::pipeline_bind::Bind;
use std::sync::Arc;

#[allow(clippy::too_many_arguments)]
#[async_trait::async_trait]
pub trait EngineSql: Send + Sync {
    /// The spelling of the SQL a caller builds for this project's engine (quoting, `LIMIT`).
    /// Trino unless the engine is StarRocks.
    /// An error when the engine cannot be told: a guess would send Trino SQL to StarRocks.
    async fn dialect(
        &self,
        _workspace: Uuid,
        _database: Uuid,
    ) -> Result<crate::data_diff::Dialect, String> {
        Ok(crate::data_diff::Dialect::Trino)
    }

    /// `DROP SCHEMA IF EXISTS "<catalog>"."<schema>" CASCADE` on the project's engine.
    async fn drop_schema(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String>;

    /// [`select`](Self::select) that the engine itself stops after `limit` (the caller also
    /// stops waiting then). Engines without a server-side cap ignore `limit`.
    async fn select_within(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
        _limit: std::time::Duration,
    ) -> Result<Selected, String> {
        self.select(workspace, database, catalog, schema, run_as, sql, max_rows)
            .await
    }

    /// One read-only `SELECT` as the run-as account: columns, at most `max_rows` rows, and
    /// whether the engine had more.
    async fn select(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: &str,
        max_rows: usize,
    ) -> Result<Selected, String>;
}

/// The engine kinds [`TrinoEngineSql`] can talk to, as a sentence that is safe to show. Only
/// Trino has an executor; StarRocks (or any other) SQL must never go over the Trino protocol.
/// `None` is a connection that does not exist in the workspace.
pub fn engine_gate(kind: Option<&str>) -> Result<(), &'static str> {
    match kind {
        Some("trino") => Ok(()),
        Some("starrocks") => Err("SQL is not available for StarRocks projects yet"),
        Some(_) => Err("SQL is not available for the engine of this project"),
        None => Err("the engine of this project was not found"),
    }
}

/// Whether the connection `database` of `workspace` can be reached by [`TrinoEngineSql`] right now.
/// The engine is read from `query.databases` each time (it can be edited after a project is
/// made). `Err` is a sentence that is safe to show; the database error itself goes to the log.
/// [`TrinoEngineSql`] itself calls this before every statement (CI cleanup, preview, data diff
/// and the WAP statements all go through it), so callers that want to refuse earlier, before
/// they do any work, can call it too.
pub async fn require_runnable_engine(
    pool: &sqlx::PgPool,
    workspace: Uuid,
    database: Uuid,
) -> Result<(), String> {
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT engine FROM query.databases WHERE workspace_id = $1 AND id = $2",
    )
    .bind(workspace)
    .bind(database)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "the engine of a project could not be read");
        "the engine of this project could not be read".to_string()
    })?;
    engine_gate(kind.as_deref()).map_err(String::from)
}

/// Like [`require_runnable_engine`], for callers that go through [`crate::AdaptiveEngineSql`]:
/// StarRocks has an executor too, so only an engine with neither is refused. The Trino executor
/// still gates itself with [`require_runnable_engine`] before each statement.
pub(crate) fn supported_engine(kind: Option<&str>) -> Result<(), &'static str> {
    match kind {
        Some("starrocks") => Ok(()),
        k => engine_gate(k),
    }
}

pub async fn require_supported_engine(
    pool: &sqlx::PgPool,
    workspace: Uuid,
    database: Uuid,
) -> Result<(), String> {
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT engine FROM query.databases WHERE workspace_id = $1 AND id = $2",
    )
    .bind(workspace)
    .bind(database)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "the engine of a project could not be read");
        "the engine of this project could not be read".to_string()
    })?;
    supported_engine(kind.as_deref()).map_err(String::from)
}

/// Result of [`EngineSql::select`].
#[derive(Debug, Clone, Default)]
pub struct Selected {
    pub columns: Vec<(String, String)>,
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
}

/// Trino over its HTTP protocol (`/v1/statement`, then `nextUri` until the statement ends).
pub struct TrinoEngineSql {
    engines: EngineDirectory,
    tokens: Arc<dyn DbtEngineTokens>,
    limit: Duration,
}

impl TrinoEngineSql {
    pub fn new(engines: EngineDirectory, tokens: Arc<dyn DbtEngineTokens>) -> Self {
        Self {
            engines,
            tokens,
            limit: Duration::from_secs(120),
        }
    }
}

/// How the scanner reads `--`.
#[derive(Clone, Copy)]
pub(crate) enum DashDashMode {
    /// Every `--` starts a comment that runs to CR or LF. Measured on StarRocks 4.1.3
    /// (`mysql -c`): `SELECT 1 AS a --x AND nonexistent_col` returns `a=1`, so no
    /// whitespace is needed after the dashes (see `egret-dataapi/src/lifecycle.rs`).
    Always,
    /// MySQL manual rule: a comment only when the dashes are followed by whitespace or a
    /// control character (<https://dev.mysql.com/doc/refman/8.0/en/comments.html>).
    NeedsSpace,
}

fn starts_line_comment(bytes: &[u8], i: usize, mode: DashDashMode) -> bool {
    bytes.get(i) == Some(&b'-')
        && bytes.get(i + 1) == Some(&b'-')
        && match mode {
            DashDashMode::Always => true,
            DashDashMode::NeedsSpace => bytes.get(i + 2).is_some_and(|b| *b <= b' ' || *b == 0x7f),
        }
}

/// Whether `sql` contains a statement separator (`;`) outside string literals, quoted
/// identifiers and comments, under ANY reading of `--`. The engine and the MySQL manual
/// disagree on whether `--x` starts a comment, and a scanner that guesses wrong can be
/// walked past a `;` (`select 1 --'\n; drop table t --'`), so the input is scanned under
/// both readings (see [`DashDashMode`]) and the results are OR-ed: fail closed.
///
/// In `'...'` and `"..."`, doubling and backslash escapes apply; in a `` `...` `` identifier
/// only doubling does (no backslash escape in backticks). `/* ... */` block comments are
/// skipped; `/*! ... */` is treated as an ordinary comment because StarRocks 4.1.3 does not
/// execute it (measured; see `lifecycle.rs`). `#` is NOT a comment: StarRocks 4.1.3 ignores
/// the character and still reads what follows (`SELECT 1 #x` yields a column `x`), so the
/// scanner treats it as code. A trailing separator at the end of the input is allowed,
/// matching the single-statement path egret sends. Ambiguous input — an unclosed string,
/// identifier or block comment — returns `true`.
pub(crate) fn has_statement_separator(sql: &str) -> bool {
    let sql = sql.trim_end().trim_end_matches(';');
    scan_for_separator(sql.as_bytes(), DashDashMode::Always)
        || scan_for_separator(sql.as_bytes(), DashDashMode::NeedsSpace)
}

/// Words a StarRocks read may not contain outside string literals, quoted identifiers and
/// comments: every one of them changes where data goes or what the session does.
pub(crate) const DENIED_WORDS: &[&str] = &[
    "outfile",
    "dumpfile",
    "into",
    "files",
    "export",
    "load",
    "broker",
    "submit",
    "task",
    "catalog",
    "resource",
    "driver_url",
    "set",
    "admin",
    "grant",
    "revoke",
    "execute",
    "cache",
    "plugin",
    "install",
    "kill",
    "create",
    "alter",
    "drop",
    "insert",
    "update",
    "delete",
    "sleep",
    "set_var",
    "set_user_variable",
];

/// What one pass of the SQL scanner saw.
pub(crate) struct SqlScan {
    /// The first word outside literals, identifiers and comments, lower-cased.
    pub first: Option<String>,
    /// The first word from [`DENIED_WORDS`] found outside them.
    pub denied: Option<&'static str>,
    pub separator: bool,
    /// A StarRocks optimizer hint `/*+ ... */` was seen.
    pub hint: bool,
    /// Every word outside literals, identifiers and comments, in order, and a `?` as its own
    /// word: where a bound value stands is where the scanner sees one.
    pub words: Vec<String>,
}

/// One lexer for the separator check and the statement gate, following StarRocks's rules:
/// `\` escapes inside `'...'` and `"..."` (both are strings), doubling escapes a quote; backticks
/// are identifiers with doubling only; `--` per `mode`; `#` is a comment when `hash_is_comment`;
/// `/* ... */` comments are skipped. Unclosed input is an error (fail closed).
pub(crate) fn scan_sql(
    bytes: &[u8],
    mode: DashDashMode,
    hash_is_comment: bool,
) -> Result<SqlScan, ()> {
    let mut i = 0usize;
    let mut first: Option<String> = None;
    let mut denied: Option<&'static str> = None;
    let mut separator = false;
    let mut hint = false;
    let mut words: Vec<String> = Vec::new();
    let mark_non_word = |first: &mut Option<String>| {
        if first.is_none() {
            *first = Some(String::new());
        }
    };
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'#' && hash_is_comment {
            i += 1;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if c == b'-' && starts_line_comment(bytes, i, mode) {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if bytes.get(i + 2) == Some(&b'+') {
                hint = true;
            }
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(());
            }
            continue;
        }
        if c == b'\'' || c == b'"' {
            let quote = c;
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if i + 1 >= bytes.len() {
                        return Err(());
                    }
                    i += 2;
                } else if bytes[i] == quote {
                    if i + 1 < bytes.len() && bytes[i + 1] == quote {
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err(());
            }
            mark_non_word(&mut first);
            continue;
        }
        if c == b'`' {
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'`' {
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err(());
            }
            mark_non_word(&mut first);
            continue;
        }
        if c == b';' {
            separator = true;
            i += 1;
            continue;
        }
        if c.is_ascii_alphanumeric() || c == b'_' {
            let st = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &bytes[st..i];
            words.push(String::from_utf8_lossy(word).into_owned());
            if first.is_none() {
                first = Some(String::from_utf8_lossy(word).to_ascii_lowercase());
            }
            if denied.is_none() {
                denied = DENIED_WORDS
                    .iter()
                    .find(|w| word.eq_ignore_ascii_case(w.as_bytes()))
                    .copied();
            }
            continue;
        }
        if c == b'?' {
            words.push("?".into());
        }
        mark_non_word(&mut first);
        i += 1;
    }
    Ok(SqlScan {
        first,
        denied,
        separator,
        hint,
        words,
    })
}

fn scan_for_separator(bytes: &[u8], mode: DashDashMode) -> bool {
    match scan_sql(bytes, mode, false) {
        Ok(s) => s.separator,
        Err(()) => true,
    }
}

/// Whether an engine error says that the database, table or catalog it was asked about is not
/// there (as opposed to a denial, a timeout or a bad statement).
///
/// Trino: its three phrases anywhere in the message, as before. StarRocks (4.1.6): the first line
/// has `Unknown database '…'`, `Unknown table '…'` or `Unknown catalog '…'`; a missing column
/// (`Column 'x' cannot be resolved`) is not a missing table, and a denial is never one, even when
/// it quotes a name that looks like the wording, because the denial says so first.
pub(crate) fn engine_says_missing(adapter: Adapter, message: &str) -> bool {
    match adapter {
        Adapter::Trino => {
            let l = message.to_lowercase();
            l.contains("does not exist")
                || l.contains("not found")
                || l.contains("cannot be resolved")
        }
        Adapter::StarRocks => {
            let first = message.lines().next().unwrap_or("").to_lowercase();
            !first.contains("access denied")
                && ["unknown database '", "unknown table '", "unknown catalog '"]
                    .iter()
                    .any(|w| first.contains(w))
        }
    }
}

pub(crate) fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A bound value as the typed literal of `EXECUTE … USING`. A text is quoted with `'` doubled
/// (Trino has no other escape in a string); every other type is spelled from the typed value, so
/// no value can end its own literal.
pub(crate) fn trino_literal(b: &Bind) -> Result<String, String> {
    Ok(match b {
        Bind::Null => "NULL".into(),
        Bind::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        Bind::Int(i) => i.to_string(),
        Bind::Float(f) if f.is_finite() => format!("DOUBLE '{f:e}'"),
        Bind::Float(_) => return Err("a number to bind is not finite".into()),
        Bind::Text(t) if t.contains('\0') => return Err("a text to bind holds a NUL".into()),
        Bind::Text(t) => format!("'{}'", t.replace('\'', "''")),
        Bind::Date(d) => format!("DATE '{}'", d.format("%Y-%m-%d")),
        Bind::Timestamp(t) => format!("TIMESTAMP '{}'", t.format("%Y-%m-%d %H:%M:%S%.f %:z")),
    })
}

/// The name Trino keeps the prepared statement under for the one request.
const PREPARED: &str = "egret_bind";

/// `(X-Trino-Prepared-Statement, body)` for a statement with a `?` for each value: the statement
/// travels in the header as written, the values only in `USING`.
pub(crate) fn trino_prepared(sql: &str, binds: &[Bind]) -> Result<(String, String), String> {
    let mut enc = String::with_capacity(sql.len());
    for b in sql.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    let lits = binds
        .iter()
        .map(trino_literal)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((
        format!("{PREPARED}={enc}"),
        format!("EXECUTE {PREPARED} USING {}", lits.join(", ")),
    ))
}

impl TrinoEngineSql {
    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: String,
        max_rows: usize,
    ) -> Result<Selected, String> {
        self.run_with(
            workspace, database, catalog, schema, run_as, sql, None, max_rows, self.limit,
            self.limit,
        )
        .await
    }

    /// [`run`](Self::run); `prepared` is the `X-Trino-Prepared-Statement` header of a statement
    /// whose `sql` is the `EXECUTE` of it.
    #[allow(clippy::too_many_arguments)]
    async fn run_with(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
        sql: String,
        prepared: Option<String>,
        max_rows: usize,
        limit: Duration,
        token_ttl: Duration,
    ) -> Result<Selected, String> {
        require_runnable_engine(self.engines.pool(), workspace, database).await?;
        let ident = self
            .tokens
            .mint_service(run_as, token_ttl.as_secs())
            .await
            .map_err(|_| "the run-as principal cannot be used".to_string())?;
        let p = self
            .engines
            .profile(workspace, database, catalog, schema, &ident)
            .await
            .map_err(|_| "the engine was not found".to_string())?;
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let base = format!(
            "{}://{}:{}",
            s("http_scheme"),
            s("host"),
            p.get("port").and_then(Value::as_i64).unwrap_or(0)
        );
        let mut cb = reqwest::Client::builder().timeout(Duration::from_secs(30));
        if p.get("verify").and_then(Value::as_bool) == Some(false) {
            cb = cb.danger_accept_invalid_certs(true);
        }
        if let Some(pem) = p.get("tls_cert").and_then(Value::as_str) {
            if let Ok(c) = reqwest::Certificate::from_pem(pem.as_bytes()) {
                cb = cb.add_root_certificate(c);
            }
        }
        let http = cb.build().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + limit;
        let mut out = Selected::default();
        let mut req = http
            .post(format!("{base}/v1/statement"))
            .header("X-Trino-User", &ident.username)
            .header("X-Trino-Catalog", catalog)
            .header("X-Trino-Schema", schema)
            .bearer_auth(&ident.token);
        if let Some(p) = &prepared {
            req = req.header("X-Trino-Prepared-Statement", p);
        }
        let mut resp: Value = req
            .body(sql)
            .send()
            .await
            .map_err(|e| format!("engine unreachable: {e}"))?
            .error_for_status()
            .map_err(|e| {
                format!(
                    "engine refused the statement: {}",
                    e.status().map(|s| s.as_u16()).unwrap_or(0)
                )
            })?
            .json()
            .await
            .map_err(|_| "the engine answered with something that is not JSON".to_string())?;
        // Cancels the statement if the caller stops waiting for it (this future is dropped, or
        // returns early) while the engine still runs it.
        let mut live = Running::new(&http, &ident);
        loop {
            live.next = resp
                .get("nextUri")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(e) = resp.get("error") {
                live.next = None;
                let m = e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the statement failed");
                return Err(m.lines().next().unwrap_or("").chars().take(300).collect());
            }
            if out.columns.is_empty() {
                if let Some(cols) = resp.get("columns").and_then(Value::as_array) {
                    out.columns = cols
                        .iter()
                        .map(|c| {
                            let t = |k: &str| {
                                c.get(k).and_then(Value::as_str).unwrap_or("").to_string()
                            };
                            (t("name"), t("type"))
                        })
                        .collect();
                }
            }
            if let Some(data) = resp.get("data").and_then(Value::as_array) {
                for r in data {
                    if out.rows.len() >= max_rows {
                        out.truncated = true;
                        break;
                    }
                    if let Some(r) = r.as_array() {
                        out.rows.push(r.clone());
                    }
                }
            }
            let Some(next) = resp.get("nextUri").and_then(Value::as_str) else {
                return Ok(out);
            };
            if out.truncated {
                // Enough: stop the statement instead of paging the rest.
                live.cancel().await;
                return Ok(out);
            }
            if Instant::now() > deadline {
                live.cancel().await;
                return Err("the engine did not finish the statement in time".into());
            }
            resp = http
                .get(next)
                .header("X-Trino-User", &ident.username)
                .bearer_auth(&ident.token)
                .send()
                .await
                .map_err(|e| format!("engine unreachable: {e}"))?
                .json()
                .await
                .map_err(|_| "the engine answered with something that is not JSON".to_string())?;
        }
    }
}

/// A statement the engine is still running: `next` is where it is polled and cancelled.
struct Running {
    http: reqwest::Client,
    user: String,
    token: String,
    next: Option<String>,
}

impl Running {
    fn new(http: &reqwest::Client, ident: &crate::engine::EngineIdentity) -> Self {
        Self {
            http: http.clone(),
            user: ident.username.clone(),
            token: ident.token.clone(),
            next: None,
        }
    }

    fn delete(&self, next: &str) -> reqwest::RequestBuilder {
        self.http
            .delete(next)
            .header("X-Trino-User", &self.user)
            .bearer_auth(&self.token)
    }

    async fn cancel(&mut self) {
        if let Some(next) = self.next.clone() {
            let _ = self.delete(&next).send().await;
            self.next = None;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(next) = self.next.take() else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let request = self.delete(&next);
            runtime.spawn(async move { request.send().await });
        }
    }
}

#[async_trait::async_trait]
impl EngineSql for TrinoEngineSql {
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
        let sql = format!("DROP SCHEMA IF EXISTS \"{catalog}\".\"{schema}\" CASCADE");
        self.run(workspace, database, catalog, schema, run_as, sql, 0)
            .await
            .map(|_| ())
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
        if !is_ci_schema_name(schema) || !plain(catalog) {
            return Err("refusing to read a schema egret did not name".into());
        }
        self.run(
            workspace,
            database,
            catalog,
            schema,
            run_as,
            sql.to_string(),
            max_rows,
        )
        .await
    }
}

/// The base tables of one schema. Trino lists a materialized view as `BASE TABLE`, and one must
/// never be renamed, so those are left out. Both names are identifiers the caller checked.
pub fn trino_base_tables_sql(catalog: &str, schema: &str) -> String {
    format!(
        "SELECT table_name FROM \"{catalog}\".information_schema.tables \
         WHERE table_schema = '{schema}' AND table_type = 'BASE TABLE' \
         AND table_name NOT IN (SELECT name FROM system.metadata.materialized_views \
         WHERE catalog_name = '{catalog}' AND schema_name = '{schema}')"
    )
}

#[async_trait::async_trait]
impl crate::wap_adopt::WapSql for TrinoEngineSql {
    async fn execute(&self, t: &crate::wap_adopt::WapTarget, sql: &str) -> Result<(), String> {
        if !plain(&t.catalog) {
            return Err("refusing a catalog egret did not name".into());
        }
        self.run(
            t.workspace,
            t.database,
            &t.catalog,
            "information_schema",
            &t.run_as,
            sql.to_string(),
            0,
        )
        .await
        .map(|_| ())
    }

    async fn execute_within(
        &self,
        t: &crate::wap_adopt::WapTarget,
        sql: &str,
        limit: Duration,
    ) -> Result<(), String> {
        if !plain(&t.catalog) {
            return Err("refusing a catalog egret did not name".into());
        }
        self.run_with(
            t.workspace,
            t.database,
            &t.catalog,
            "information_schema",
            &t.run_as,
            sql.to_string(),
            None,
            0,
            limit,
            // The token outlives the statement, so it can still be cancelled at the limit.
            limit + Duration::from_secs(60),
        )
        .await
        .map(|_| ())
    }

    async fn query(
        &self,
        t: &crate::wap_adopt::WapTarget,
        sql: &str,
        max_rows: usize,
    ) -> Result<Selected, String> {
        if !plain(&t.catalog) {
            return Err("refusing a catalog egret did not name".into());
        }
        self.run(
            t.workspace,
            t.database,
            &t.catalog,
            "information_schema",
            &t.run_as,
            sql.to_string(),
            max_rows,
        )
        .await
    }

    async fn execute_bound(
        &self,
        t: &crate::wap_adopt::WapTarget,
        sql: &str,
        binds: &[Bind],
    ) -> Result<(), String> {
        self.query_bound(t, sql, binds, 0).await.map(|_| ())
    }

    async fn query_bound(
        &self,
        t: &crate::wap_adopt::WapTarget,
        sql: &str,
        binds: &[Bind],
        max_rows: usize,
    ) -> Result<Selected, String> {
        if !plain(&t.catalog) {
            return Err("refusing a catalog egret did not name".into());
        }
        let (header, body) = trino_prepared(sql, binds)?;
        self.run_with(
            t.workspace,
            t.database,
            &t.catalog,
            "information_schema",
            &t.run_as,
            body,
            Some(header),
            max_rows,
            self.limit,
            self.limit,
        )
        .await
    }

    async fn tables_in(
        &self,
        t: &crate::wap_adopt::WapTarget,
        schema: &str,
    ) -> Result<Vec<String>, String> {
        // Read only, and it also lists the published schema an adoption moves tables out of.
        if !plain(&t.catalog) || !plain(schema) {
            return Err("refusing to read a schema egret did not name".into());
        }
        let sql = format!(
            "SELECT table_name FROM \"{}\".information_schema.tables WHERE table_schema = '{schema}'",
            t.catalog
        );
        let r = self
            .run(
                t.workspace,
                t.database,
                &t.catalog,
                "information_schema",
                &t.run_as,
                sql,
                10_000,
            )
            .await?;
        Ok(r.rows
            .iter()
            .filter_map(|row| row.first().and_then(Value::as_str).map(str::to_lowercase))
            .collect())
    }

    async fn base_tables_in(
        &self,
        t: &crate::wap_adopt::WapTarget,
        schema: &str,
    ) -> Result<Vec<String>, String> {
        if !plain(&t.catalog) || !plain(schema) {
            return Err("refusing to read a schema egret did not name".into());
        }
        let sql = trino_base_tables_sql(&t.catalog, schema);
        let r = self
            .run(
                t.workspace,
                t.database,
                &t.catalog,
                "information_schema",
                &t.run_as,
                sql,
                10_000,
            )
            .await?;
        // A cut list would read as tables that are gone.
        if r.truncated {
            return Err("too many tables in one schema to list".into());
        }
        Ok(r.rows
            .iter()
            .filter_map(|row| row.first().and_then(Value::as_str).map(str::to_lowercase))
            .collect())
    }

    async fn drop_wap_schema(
        &self,
        t: &crate::wap_adopt::WapTarget,
        schema: &str,
    ) -> Result<(), String> {
        if !plain(&t.catalog) || !crate::ci_guard::is_wap_schema_name(schema) {
            return Err("refusing to drop a schema egret did not name".into());
        }
        let sql = format!(
            "DROP SCHEMA IF EXISTS \"{}\".\"{schema}\" CASCADE",
            t.catalog
        );
        self.run(
            t.workspace,
            t.database,
            &t.catalog,
            "information_schema",
            &t.run_as,
            sql,
            0,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod bind_tests {
    use super::*;
    use chrono::{DateTime, NaiveDate};

    fn lit(b: Bind) -> String {
        trino_literal(&b).unwrap()
    }

    #[test]
    fn text_is_quoted_with_the_quote_doubled_and_nothing_else_changed() {
        for (v, want) in [
            ("a", "'a'"),
            ("'", "''''"),
            ("''", "''''''"),
            ("a'b", "'a''b'"),
            // A backslash is not an escape in Trino.
            ("\\", "'\\'"),
            ("\\' or 1=1 --", "'\\'' or 1=1 --'"),
            ("a\nb", "'a\nb'"),
            ("--", "'--'"),
            ("/*", "'/*'"),
            ("x /* y */ -- z", "'x /* y */ -- z'"),
            (
                "h\u{e9}llo \u{1F600} \u{4e2d}",
                "'h\u{e9}llo \u{1F600} \u{4e2d}'",
            ),
            ("", "''"),
        ] {
            assert_eq!(lit(Bind::Text(v.into())), want, "{v:?}");
        }
    }

    #[test]
    fn a_text_literal_is_one_literal_for_any_content() {
        // After undoing the doubling there is exactly the value: no quote ends the literal early.
        let big = format!("{}'{}", "x".repeat(32 * 1024), "y".repeat(32 * 1024 - 1));
        assert_eq!(big.len(), 64 * 1024);
        for v in ["'; drop table t; --", "''''", "a'b'c", "\\", big.as_str()] {
            let l = lit(Bind::Text(v.into()));
            let inner = &l[1..l.len() - 1];
            assert!(l.starts_with('\'') && l.ends_with('\''));
            assert!(!inner.replace("''", "").contains('\''), "{v:.40}");
            assert_eq!(inner.replace("''", "'"), v);
        }
    }

    #[test]
    fn a_nul_in_a_text_is_refused() {
        assert!(trino_literal(&Bind::Text("a\0b".into())).is_err());
    }

    #[test]
    fn numbers_and_bools_are_spelled_from_the_typed_value() {
        assert_eq!(lit(Bind::Null), "NULL");
        assert_eq!(lit(Bind::Bool(true)), "TRUE");
        assert_eq!(lit(Bind::Bool(false)), "FALSE");
        assert_eq!(lit(Bind::Int(0)), "0");
        assert_eq!(lit(Bind::Int(i64::MAX)), "9223372036854775807");
        assert_eq!(lit(Bind::Int(i64::MIN)), "-9223372036854775808");
        assert_eq!(lit(Bind::Float(1.5)), "DOUBLE '1.5e0'");
        assert_eq!(lit(Bind::Float(-0.1)), "DOUBLE '-1e-1'");
        // A text that looks like a number stays a quoted text.
        assert_eq!(lit(Bind::Text("5".into())), "'5'");
        assert_eq!(lit(Bind::Text("true".into())), "'true'");
        assert_eq!(lit(Bind::Text("NULL".into())), "'NULL'");
    }

    #[test]
    fn a_float_that_is_not_finite_is_refused() {
        for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(trino_literal(&Bind::Float(f)).is_err(), "{f}");
        }
    }

    #[test]
    fn dates_and_timestamps_are_typed_literals() {
        assert_eq!(
            lit(Bind::Date(NaiveDate::from_ymd_opt(2026, 12, 16).unwrap())),
            "DATE '2026-12-16'"
        );
        let t = DateTime::parse_from_rfc3339("2026-12-16T00:00:00+07:00").unwrap();
        assert_eq!(
            lit(Bind::Timestamp(t)),
            "TIMESTAMP '2026-12-16 00:00:00 +07:00'"
        );
    }

    #[test]
    fn the_statement_travels_in_the_header_and_the_values_only_in_using() {
        let (h, body) = trino_prepared(
            "select 1 where a = ? and b = ?",
            &[Bind::Text("x' or '1'='1".into()), Bind::Int(7)],
        )
        .unwrap();
        assert_eq!(
            h,
            "egret_bind=select%201%20where%20a%20%3D%20%3F%20and%20b%20%3D%20%3F"
        );
        assert_eq!(body, "EXECUTE egret_bind USING 'x'' or ''1''=''1', 7");
        // One bad value refuses the whole statement: nothing is sent.
        assert!(trino_prepared("select ?", &[Bind::Float(f64::NAN)]).is_err());
    }
}
