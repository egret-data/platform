//! Adopting an environment into write-audit-publish (spec §4.5, §17.1).
//!
//! Before the first rename, the chosen release schema and the exact list of base tables to move
//! are recorded on the environment (`wap.adopting`). Every later deployment that finds that
//! marker finishes the same adoption first, whatever its release number. Only the recorded names
//! are restored or published; a table already in the release schema is not renamed again, and
//! its missing view is created before anything else can fail.

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::ci_guard::is_wap_schema_name;

/// Where a statement runs: the engine database, the catalog, and the account it runs as.
#[derive(Debug, Clone)]
pub struct WapTarget {
    pub workspace: Uuid,
    pub database: Uuid,
    pub catalog: String,
    pub run_as: String,
}

/// The adoption an environment has started and not finished: the release schema chosen for it
/// and the exact list of base tables to move into it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdoptionMarker {
    pub schema: String,
    pub tables: Vec<String>,
}

/// What an engine that cannot take values apart from the text answers; nothing is pasted instead.
pub const CANNOT_BIND: &str = "this engine cannot bind query parameters";

/// The statements egret sends for WAP (adopt now, drop for the GC). Separate from
/// [`crate::EngineSql`], whose statements are the CI ones.
#[async_trait::async_trait]
pub trait WapSql: Send + Sync {
    /// The engine's SQL dialect; adoption is written for Trino only.
    async fn dialect(&self, _t: &WapTarget) -> Result<crate::data_diff::Dialect, String> {
        Ok(crate::data_diff::Dialect::Trino)
    }
    async fn execute(&self, t: &WapTarget, sql: &str) -> Result<(), String>;
    /// [`execute`](Self::execute) of a statement that may run for up to `limit` (a table copy).
    /// The engine is told to cancel it when the limit runs out or the returned future is dropped.
    async fn execute_within(
        &self,
        t: &WapTarget,
        sql: &str,
        _limit: Duration,
    ) -> Result<(), String> {
        self.execute(t, sql).await
    }
    /// One read-only statement as the run-as account: at most `max_rows` rows. For the
    /// `wait.sql` step; an engine that cannot say so refuses.
    async fn query(
        &self,
        _t: &WapTarget,
        _sql: &str,
        _max_rows: usize,
    ) -> Result<crate::engine_sql::Selected, String> {
        Err("this engine cannot answer a query".into())
    }
    /// [`execute`](Self::execute) of a statement with a `?` for each of `binds`, which go to the
    /// engine apart from the text. An engine that cannot do that refuses.
    async fn execute_bound(
        &self,
        _t: &WapTarget,
        _sql: &str,
        _binds: &[crate::pipeline_bind::Bind],
    ) -> Result<(), String> {
        Err(CANNOT_BIND.into())
    }
    /// [`query`](Self::query) of a statement with a `?` for each of `binds`.
    async fn query_bound(
        &self,
        _t: &WapTarget,
        _sql: &str,
        _binds: &[crate::pipeline_bind::Bind],
        _max_rows: usize,
    ) -> Result<crate::engine_sql::Selected, String> {
        Err(CANNOT_BIND.into())
    }
    /// Names of the tables in `schema` (lowercase).
    async fn tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String>;
    /// Names of the BASE TABLEs in `schema` (lowercase); a view is not a table to move.
    async fn base_tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        self.tables_in(t, schema).await
    }
    /// `DROP SCHEMA IF EXISTS … CASCADE`, only for a `<schema>__r<n>` name.
    async fn drop_wap_schema(&self, t: &WapTarget, schema: &str) -> Result<(), String>;
}

/// Asked before each statement an adoption (or a published view) sends: does this worker still
/// hold the deployment? A worker whose claim was taken must not rename, not replace a view, and
/// not record the adoption.
#[async_trait::async_trait]
pub trait AdoptOwner: Send + Sync {
    /// `true` while this worker holds the deployment (its claim is still on the deploying row).
    async fn held(&self) -> Result<bool, sqlx::Error>;
}

async fn still_held(owner: &dyn AdoptOwner) -> Result<(), WapError> {
    match owner.held().await {
        Ok(true) => Ok(()),
        Ok(false) => Err(WapError::Lost),
        Err(e) => Err(WapError::Database(e.to_string())),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Retry {
    pub attempts: u32,
    pub wait: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 8,
            wait: Duration::from_millis(500),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WapError {
    /// A name egret would not put in a statement.
    BadName(String),
    /// The engine refused a statement; the message is its first line.
    Engine(String),
    /// The project's engine cannot do what adoption needs.
    Unsupported(&'static str),
    /// The worker no longer holds the deployment: it stops without changing more.
    Lost,
    /// The claim could not be checked (or the database refused).
    Database(String),
    /// Published views that could not all be restored; every failure is named.
    Restore(String),
}

impl std::fmt::Display for WapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadName(n) => write!(f, "refusing the name {n:?}"),
            Self::Engine(m) => write!(f, "the engine refused the statement: {m}"),
            Self::Unsupported(m) => write!(f, "{m}"),
            Self::Lost => write!(f, "the deployment is no longer this worker's"),
            Self::Database(m) => write!(f, "the database refused: {m}"),
            Self::Restore(m) => write!(f, "{m}"),
        }
    }
}

/// A lowercase engine identifier: letters, digits and `_`, at most 63 characters.
pub(crate) fn ident(s: &str) -> Result<&str, WapError> {
    if !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(s)
    } else {
        Err(WapError::BadName(s.to_string()))
    }
}

/// What an adoption did.
#[derive(Debug, PartialEq, Eq)]
pub struct WapAdopted {
    /// `<schema>__r<n>`.
    pub schema: String,
    pub renamed: Vec<String>,
    /// Models whose table was already in the release schema (a resumed adoption).
    pub resumed: Vec<String>,
    /// Published views now pointing into `schema`.
    pub views: usize,
}

fn first_line(e: String) -> WapError {
    WapError::Engine(e.lines().next().unwrap_or("").chars().take(300).collect())
}

/// Moves the tables recorded in `marker` that are still in the published schema `base` into the
/// marker's release schema and publishes a view for each. Every name of the marker that is
/// already in the release schema gets its missing view back first, each on its own; every error
/// is collected and reported before any rename runs.
pub async fn adopt(
    sql: &dyn WapSql,
    t: &WapTarget,
    base: &str,
    marker: &AdoptionMarker,
    retry: Retry,
    owner: &dyn AdoptOwner,
) -> Result<WapAdopted, WapError> {
    if sql.dialect(t).await.map_err(WapError::Engine)? != crate::data_diff::Dialect::Trino {
        // Adoption moves tables between schemas with `ALTER TABLE … RENAME TO <schema>.<table>`;
        // StarRocks renames only inside one database (G0/G7 open: no safe equivalent yet).
        return Err(WapError::Unsupported(
            "WAP adoption is not available on StarRocks: a table cannot be moved to another database",
        ));
    }
    let catalog = ident(&t.catalog)?;
    let base = ident(base)?;
    let target = ident(&marker.schema)?;
    let suffix = target
        .strip_prefix(&format!("{base}__r"))
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0'));
    if !is_wap_schema_name(target) || suffix.is_none() {
        return Err(WapError::BadName(target.to_string()));
    }
    let mut tables: Vec<String> = Vec::with_capacity(marker.tables.len());
    for m in &marker.tables {
        ident(m)?;
        if !tables.contains(m) {
            tables.push(m.clone());
        }
    }
    still_held(owner).await?;
    sql.execute(
        t,
        &format!("CREATE SCHEMA IF NOT EXISTS \"{catalog}\".\"{target}\""),
    )
    .await
    .map_err(first_line)?;
    let have: Vec<String> = sql.base_tables_in(t, target).await.map_err(first_line)?;
    let resumed: Vec<String> = tables
        .iter()
        .filter(|m| have.iter().any(|h| h == *m))
        .cloned()
        .collect();
    let mut out = WapAdopted {
        schema: target.to_string(),
        renamed: Vec::new(),
        resumed: Vec::new(),
        views: 0,
    };
    // The views of tables already in the release schema first: a crash between a rename and its
    // view leaves the published name missing, and nothing else may fail before it is back.
    let mut errors: Vec<String> = Vec::new();
    for m in &resumed {
        still_held(owner).await?;
        match create_view(sql, t, catalog, base, target, m, retry, Some(owner)).await {
            Ok(()) => {
                out.resumed.push(m.clone());
                out.views += 1;
            }
            Err(WapError::Lost) => return Err(WapError::Lost),
            Err(e @ WapError::Database(_)) => return Err(e),
            Err(e) => errors.push(format!("{base}.{m}: {e}")),
        }
    }
    if !errors.is_empty() {
        return Err(WapError::Restore(format!(
            "could not restore every published view: {}",
            errors.join("; ")
        )));
    }
    for m in &tables {
        if resumed.contains(m) {
            continue;
        }
        still_held(owner).await?;
        sql.execute(
            t,
            &format!(
                "ALTER TABLE \"{catalog}\".\"{base}\".\"{m}\" RENAME TO \"{catalog}\".\"{target}\".\"{m}\""
            ),
        )
        .await
        .map_err(first_line)?;
        out.renamed.push(m.clone());
        create_adoption_view(sql, t, catalog, base, target, m, retry).await?;
        out.views += 1;
    }
    Ok(out)
}

/// `CREATE VIEW <schema>.<model> SECURITY DEFINER AS SELECT * FROM <target>.<model>`: a plain
/// CREATE VIEW right after the rename, without a claim check in between, so a statement from a
/// worker that lost the deployment fails instead of overwriting a newer view.
#[allow(clippy::too_many_arguments)]
async fn create_adoption_view(
    sql: &dyn WapSql,
    t: &WapTarget,
    catalog: &str,
    base: &str,
    target: &str,
    model: &str,
    retry: Retry,
) -> Result<(), WapError> {
    let view = format!(
        "CREATE VIEW \"{catalog}\".\"{base}\".\"{model}\" SECURITY DEFINER AS \
         SELECT * FROM \"{catalog}\".\"{target}\".\"{model}\""
    );
    let mut tries = 0;
    loop {
        tries += 1;
        match sql.execute(t, &view).await {
            Ok(()) => return Ok(()),
            Err(e) if tries >= retry.attempts => return Err(first_line(e)),
            Err(_) => tokio::time::sleep(retry.wait).await,
        }
    }
}

/// `CREATE OR REPLACE VIEW <schema>.<model> SECURITY DEFINER AS SELECT * FROM <target>.<model>`,
/// retried while the name is not free yet (a rename in flight). With an `owner`, the claim is
/// asked before every attempt, so a worker that lost the deployment does not keep trying.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_view(
    sql: &dyn WapSql,
    t: &WapTarget,
    catalog: &str,
    base: &str,
    target: &str,
    model: &str,
    retry: Retry,
    owner: Option<&dyn AdoptOwner>,
) -> Result<(), WapError> {
    let view = format!(
        "CREATE OR REPLACE VIEW \"{catalog}\".\"{base}\".\"{model}\" SECURITY DEFINER AS \
         SELECT * FROM \"{catalog}\".\"{target}\".\"{model}\""
    );
    let mut tries = 0;
    loop {
        tries += 1;
        if let Some(owner) = owner {
            still_held(owner).await?;
        }
        match sql.execute(t, &view).await {
            Ok(()) => return Ok(()),
            Err(e) if tries >= retry.attempts => return Err(first_line(e)),
            Err(_) => tokio::time::sleep(retry.wait).await,
        }
    }
}

/// Records the adoption an environment is about to start: the chosen release schema and the
/// exact list of base tables to move. One transaction that checks (and locks) the worker's claim,
/// written before the first rename so a later deployment of any release finishes it.
pub async fn save_adoption_marker(
    pool: &PgPool,
    deployment: Uuid,
    claim: &str,
    environment: Uuid,
    marker: &AdoptionMarker,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let held: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.deployments WHERE id = $1 AND status = 'deploying' \
         AND wap->>'claim' = $2 FOR UPDATE",
    )
    .bind(deployment)
    .bind(claim)
    .fetch_optional(&mut *tx)
    .await?;
    if held.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopting}', $2), updated_at = now() \
         WHERE id = $1",
    )
    .bind(environment)
    .bind(serde_json::to_value(marker).unwrap_or_default())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Records an adoption: the environment is adopted with its views map seeded, and the release
/// schema is referenced by the release with `views` published views pointing into it. One
/// transaction, idempotent. The claim is checked on the deployment row in SQL and the row is
/// locked until the commit, so a worker that lost the deployment writes neither the environment
/// nor the ledger, and no crash leaves the environment adopted without its views map. The
/// `adopting` marker is removed in the same transaction that sets `adopted`.
pub async fn record_adoption(
    pool: &PgPool,
    deployment: Uuid,
    claim: &str,
    environment: Uuid,
    release: Uuid,
    a: &WapAdopted,
    views: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let held: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.deployments WHERE id = $1 AND status = 'deploying' \
         AND wap->>'claim' = $2 FOR UPDATE",
    )
    .bind(deployment)
    .bind(claim)
    .fetch_optional(&mut *tx)
    .await?;
    if held.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(jsonb_set(wap - 'adopting', '{adopted}', \
         'true'::jsonb), '{views}', $2), updated_at = now() WHERE id = $1",
    )
    .bind(environment)
    .bind(views)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name, \
         published_view_count) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (release_id, environment_id, schema_name) \
         DO UPDATE SET published_view_count = EXCLUDED.published_view_count, dropped_at = NULL",
    )
    .bind(release)
    .bind(environment)
    .bind(&a.schema)
    .bind(a.views as i32)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<String>>,
        existing: Vec<String>,
        /// How many `CREATE … VIEW` statements fail before one succeeds.
        view_failures: Mutex<u32>,
        /// A `CREATE … VIEW` holding any of these fails.
        fail_views: Vec<String>,
        fail_rename: bool,
        starrocks: bool,
    }

    #[async_trait::async_trait]
    impl WapSql for Fake {
        async fn dialect(&self, _t: &WapTarget) -> Result<crate::data_diff::Dialect, String> {
            Ok(if self.starrocks {
                crate::data_diff::Dialect::StarRocks
            } else {
                crate::data_diff::Dialect::Trino
            })
        }
        async fn execute(&self, _t: &WapTarget, sql: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(sql.to_string());
            let view = sql.starts_with("CREATE OR REPLACE VIEW") || sql.starts_with("CREATE VIEW ");
            if view && self.fail_views.iter().any(|p| sql.contains(p)) {
                return Err(format!("refused {p}\nmore", p = self.fail_views[0]));
            }
            if view {
                let mut n = self.view_failures.lock().unwrap();
                if *n > 0 {
                    *n -= 1;
                    return Err("Table 'x' is being renamed\nmore".into());
                }
            }
            if self.fail_rename && sql.starts_with("ALTER TABLE") {
                return Err("rename not supported".into());
            }
            Ok(())
        }
        async fn tables_in(&self, _t: &WapTarget, _s: &str) -> Result<Vec<String>, String> {
            Ok(self.existing.clone())
        }
        async fn drop_wap_schema(&self, _t: &WapTarget, _s: &str) -> Result<(), String> {
            Ok(())
        }
    }

    /// A worker that still holds its deployment for every question.
    struct Owned;

    #[async_trait::async_trait]
    impl AdoptOwner for Owned {
        async fn held(&self) -> Result<bool, sqlx::Error> {
            Ok(true)
        }
    }

    /// A worker whose claim is gone after `holds` answers.
    struct Claimed {
        answers: std::sync::atomic::AtomicUsize,
        holds: usize,
    }

    #[async_trait::async_trait]
    impl AdoptOwner for Claimed {
        async fn held(&self) -> Result<bool, sqlx::Error> {
            let n = self
                .answers
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            Ok(n <= self.holds)
        }
    }

    fn target() -> WapTarget {
        WapTarget {
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "analytics".into(),
            run_as: "svc_dbt_ws_prod".into(),
        }
    }

    fn fast() -> Retry {
        Retry {
            attempts: 3,
            wait: Duration::from_millis(1),
        }
    }

    fn models() -> Vec<String> {
        vec!["orders".into(), "customers".into()]
    }

    fn marker(release: i32, tables: &[String]) -> AdoptionMarker {
        AdoptionMarker {
            schema: format!("mart__r{release}"),
            tables: tables.to_vec(),
        }
    }

    fn marker_of(release: i32, tables: &[&str]) -> AdoptionMarker {
        marker(
            release,
            &tables.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    #[tokio::test]
    async fn adoption_is_refused_on_starrocks_before_any_statement() {
        let f = Fake {
            starrocks: true,
            ..Fake::default()
        };
        let e = adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &Owned)
            .await
            .unwrap_err();
        assert!(matches!(e, WapError::Unsupported(_)), "{e}");
        assert!(f.log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn renames_each_model_then_publishes_a_security_definer_view() {
        let f = Fake::default();
        let a = adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &Owned)
            .await
            .unwrap();
        assert_eq!(a.schema, "mart__r7");
        assert_eq!(a.renamed, models());
        assert_eq!(a.views, 2);
        let log = f.log.lock().unwrap().clone();
        assert_eq!(
            log,
            [
                "CREATE SCHEMA IF NOT EXISTS \"analytics\".\"mart__r7\"",
                "ALTER TABLE \"analytics\".\"mart\".\"orders\" RENAME TO \"analytics\".\"mart__r7\".\"orders\"",
                "CREATE VIEW \"analytics\".\"mart\".\"orders\" SECURITY DEFINER AS SELECT * FROM \"analytics\".\"mart__r7\".\"orders\"",
                "ALTER TABLE \"analytics\".\"mart\".\"customers\" RENAME TO \"analytics\".\"mart__r7\".\"customers\"",
                "CREATE VIEW \"analytics\".\"mart\".\"customers\" SECURITY DEFINER AS SELECT * FROM \"analytics\".\"mart__r7\".\"customers\"",
            ]
        );
    }

    #[tokio::test]
    async fn the_view_is_retried_while_the_name_is_not_free_yet() {
        let f = Fake {
            view_failures: Mutex::new(2),
            ..Default::default()
        };
        let a = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(1, &["orders"]),
            fast(),
            &Owned,
        )
        .await
        .unwrap();
        assert_eq!(a.views, 1);
        let views = f
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("CREATE VIEW "))
            .count();
        assert_eq!(views, 3, "two failures and the success");
    }

    #[tokio::test]
    async fn a_view_that_never_works_fails_after_the_attempts_with_the_first_line_only() {
        let f = Fake {
            view_failures: Mutex::new(99),
            ..Default::default()
        };
        let e = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(1, &["orders"]),
            fast(),
            &Owned,
        )
        .await
        .unwrap_err();
        assert_eq!(e, WapError::Engine("Table 'x' is being renamed".into()));
    }

    #[tokio::test]
    async fn a_resumed_adoption_does_not_rename_a_table_twice() {
        let f = Fake {
            existing: vec!["orders".into()],
            ..Default::default()
        };
        let a = adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &Owned)
            .await
            .unwrap();
        assert_eq!(a.resumed, ["orders"]);
        assert_eq!(a.renamed, ["customers"]);
        assert_eq!(a.views, 2);
        let renames = f
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("ALTER TABLE"))
            .count();
        assert_eq!(renames, 1);
    }

    /// A table only in the release schema (its rename landed before a crash) is in the union,
    /// and its missing view is created before any rename of the remaining tables.
    #[tokio::test]
    async fn a_table_only_in_the_release_schema_gets_its_missing_view_before_any_rename() {
        let f = Fake {
            existing: vec!["orders".into()],
            ..Default::default()
        };
        let a = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(7, &["orders", "customers"]),
            fast(),
            &Owned,
        )
        .await
        .unwrap();
        assert_eq!(a.resumed, ["orders"]);
        assert_eq!(a.renamed, ["customers"]);
        assert_eq!(a.views, 2);
        let log = f.log.lock().unwrap().clone();
        let view = log
            .iter()
            .position(|s| s.starts_with("CREATE OR REPLACE VIEW"))
            .unwrap();
        let rename = log
            .iter()
            .position(|s| s.starts_with("ALTER TABLE"))
            .unwrap();
        assert!(log[view].contains("\"mart__r7\".\"orders\""), "{log:?}");
        assert!(view < rename, "the missing view comes first: {log:?}");
    }

    #[tokio::test]
    async fn a_lost_claim_after_a_rename_still_makes_its_view_then_stops_before_the_next_rename() {
        // Holds for the check before CREATE SCHEMA (1) and before RENAME orders (2). No claim is
        // asked between a rename and its view, so orders gets its view; the check before the next
        // rename answers no (3).
        let f = Fake::default();
        let owner = Claimed {
            answers: 0.into(),
            holds: 2,
        };
        let e = adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &owner)
            .await
            .unwrap_err();
        assert_eq!(e, WapError::Lost);
        let log = f.log.lock().unwrap().clone();
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(log[0].starts_with("CREATE SCHEMA"), "{log:?}");
        assert!(
            log[1].starts_with("ALTER TABLE \"analytics\".\"mart\".\"orders\""),
            "{log:?}"
        );
        assert!(
            log[2].starts_with("CREATE VIEW \"analytics\".\"mart\".\"orders\""),
            "{log:?}"
        );
        assert!(!log.iter().any(|s| s.contains("customers")), "{log:?}");
    }

    #[tokio::test]
    async fn a_foreign_table_in_the_release_schema_is_neither_restored_nor_published() {
        let f = Fake {
            existing: vec!["orders".into(), "private_scratch".into()],
            ..Default::default()
        };
        let a = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(7, &["orders"]),
            fast(),
            &Owned,
        )
        .await
        .unwrap();
        assert_eq!(a.views, 1);
        assert_eq!(a.resumed, ["orders"]);
        let log = f.log.lock().unwrap().clone();
        assert!(
            !log.iter().any(|s| s.contains("private_scratch")),
            "the foreign table was touched: {log:?}"
        );
    }

    #[tokio::test]
    async fn a_failing_restore_does_not_stop_the_others_and_every_error_is_reported() {
        let f = Fake {
            existing: vec!["orders".into(), "zeta".into()],
            fail_views: vec!["\"mart\".\"orders\"".into()],
            ..Default::default()
        };
        let e = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(7, &["orders", "zeta"]),
            fast(),
            &Owned,
        )
        .await
        .unwrap_err();
        let WapError::Restore(msg) = e else {
            panic!("wrong error");
        };
        assert!(msg.contains("mart.orders"), "{msg}");
        assert!(!msg.contains("mart.zeta"), "{msg}");
        let log = f.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|s| s.contains("CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"zeta\"")),
            "zeta was not restored: {log:?}"
        );
    }

    #[tokio::test]
    async fn a_lost_claim_before_anything_changes_nothing() {
        let f = Fake::default();
        let owner = Claimed {
            answers: 0.into(),
            holds: 0,
        };
        let e = adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &owner)
            .await
            .unwrap_err();
        assert_eq!(e, WapError::Lost);
        assert!(f.log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_rename_stops_before_any_view() {
        let f = Fake {
            fail_rename: true,
            ..Default::default()
        };
        assert!(
            adopt(&f, &target(), "mart", &marker(7, &models()), fast(), &Owned)
                .await
                .is_err()
        );
        assert!(!f.log.lock().unwrap().iter().any(|s| s.contains("VIEW")));
    }

    #[tokio::test]
    async fn names_that_could_carry_a_statement_are_refused_before_anything_runs() {
        for bad in ["mart\"; DROP", "Mart", "", "a-b", "mart__r1"] {
            let f = Fake::default();
            let m = AdoptionMarker {
                schema: format!("{bad}__r1"),
                tables: vec!["orders".into()],
            };
            let r = adopt(&f, &target(), bad, &m, fast(), &Owned).await;
            // `mart__r1` is a legal identifier but its WAP name would be `mart__r1__r1`.
            if bad == "mart__r1" {
                assert!(r.is_ok());
                continue;
            }
            assert!(matches!(r, Err(WapError::BadName(_))), "{bad}");
            assert!(f.log.lock().unwrap().is_empty());
        }
        let f = Fake::default();
        let r = adopt(
            &f,
            &target(),
            "mart",
            &marker_of(1, &["o\"rders"]),
            fast(),
            &Owned,
        )
        .await;
        assert!(matches!(r, Err(WapError::BadName(_))));
        assert!(f.log.lock().unwrap().is_empty());
    }
}
