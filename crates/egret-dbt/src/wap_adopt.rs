//! Adopting an environment into write-audit-publish (spec §4.5, §17.1).
//!
//! The tables that live in the published schema `<s>` are moved, one model at a time, into the
//! first release schema `<s>__r<n>` (`ALTER TABLE … RENAME TO`), and the published name becomes a
//! `SECURITY DEFINER` view over the moved table. Between the rename and the view the published
//! name does not exist (about a second per model), so the view is created with a retry. A re-run
//! after a failure resumes: a table already in the release schema is not renamed again.

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::ci_guard::{is_wap_schema_name, wap_schema_name};

/// Where a statement runs: the engine database, the catalog, and the account it runs as.
#[derive(Debug, Clone)]
pub struct WapTarget {
    pub workspace: Uuid,
    pub database: Uuid,
    pub catalog: String,
    pub run_as: String,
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
    /// `DROP SCHEMA IF EXISTS … CASCADE`, only for a `<schema>__r<n>` name.
    async fn drop_wap_schema(&self, t: &WapTarget, schema: &str) -> Result<(), String>;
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
}

impl std::fmt::Display for WapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadName(n) => write!(f, "refusing the name {n:?}"),
            Self::Engine(m) => write!(f, "the engine refused the statement: {m}"),
            Self::Unsupported(m) => write!(f, "{m}"),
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

/// Moves `models` of `schema` into `<schema>__r<release>` and publishes a view for each.
pub async fn adopt(
    sql: &dyn WapSql,
    t: &WapTarget,
    schema: &str,
    release: i32,
    models: &[String],
    retry: Retry,
) -> Result<WapAdopted, WapError> {
    if sql.dialect(t).await.map_err(WapError::Engine)? != crate::data_diff::Dialect::Trino {
        // Adoption moves tables between schemas with `ALTER TABLE … RENAME TO <schema>.<table>`;
        // StarRocks renames only inside one database (G0/G7 open: no safe equivalent yet).
        return Err(WapError::Unsupported(
            "WAP adoption is not available on StarRocks: a table cannot be moved to another database",
        ));
    }
    let catalog = ident(&t.catalog)?;
    let base = ident(schema)?;
    let target = wap_schema_name(base, release);
    if !is_wap_schema_name(&target) {
        return Err(WapError::BadName(target));
    }
    for m in models {
        ident(m)?;
    }
    let engine =
        |e: String| WapError::Engine(e.lines().next().unwrap_or("").chars().take(300).collect());
    sql.execute(
        t,
        &format!("CREATE SCHEMA IF NOT EXISTS \"{catalog}\".\"{target}\""),
    )
    .await
    .map_err(engine)?;
    let have: Vec<String> = sql.tables_in(t, &target).await.map_err(engine)?;
    let mut out = WapAdopted {
        schema: target.clone(),
        renamed: Vec::new(),
        resumed: Vec::new(),
        views: 0,
    };
    for m in models {
        if have.iter().any(|h| h == m) {
            out.resumed.push(m.clone());
        } else {
            sql.execute(
                t,
                &format!(
                    "ALTER TABLE \"{catalog}\".\"{base}\".\"{m}\" RENAME TO \"{catalog}\".\"{target}\".\"{m}\""
                ),
            )
            .await
            .map_err(engine)?;
            out.renamed.push(m.clone());
        }
        create_view(sql, t, catalog, base, &target, m, retry).await?;
        out.views += 1;
    }
    Ok(out)
}

/// `CREATE OR REPLACE VIEW <schema>.<model> SECURITY DEFINER AS SELECT * FROM <target>.<model>`,
/// retried while the name is not free yet (a rename in flight).
pub(crate) async fn create_view(
    sql: &dyn WapSql,
    t: &WapTarget,
    catalog: &str,
    base: &str,
    target: &str,
    model: &str,
    retry: Retry,
) -> Result<(), WapError> {
    let view = format!(
        "CREATE OR REPLACE VIEW \"{catalog}\".\"{base}\".\"{model}\" SECURITY DEFINER AS \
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

fn first_line(e: String) -> WapError {
    WapError::Engine(e.lines().next().unwrap_or("").chars().take(300).collect())
}

/// Records an adoption: the environment is adopted and the release schema is referenced by the
/// release with `views` published views pointing into it. One transaction, idempotent.
pub async fn record_adoption(
    pool: &PgPool,
    environment: Uuid,
    release: Uuid,
    a: &WapAdopted,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopted}', 'true'::jsonb), \
         updated_at = now() WHERE id = $1",
    )
    .bind(environment)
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
            if sql.starts_with("CREATE OR REPLACE VIEW") {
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

    #[tokio::test]
    async fn adoption_is_refused_on_starrocks_before_any_statement() {
        let f = Fake {
            starrocks: true,
            ..Fake::default()
        };
        let e = adopt(&f, &target(), "mart", 7, &models(), fast())
            .await
            .unwrap_err();
        assert!(matches!(e, WapError::Unsupported(_)), "{e}");
        assert!(f.log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn renames_each_model_then_publishes_a_security_definer_view() {
        let f = Fake::default();
        let a = adopt(&f, &target(), "mart", 7, &models(), fast())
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
                "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"orders\" SECURITY DEFINER AS SELECT * FROM \"analytics\".\"mart__r7\".\"orders\"",
                "ALTER TABLE \"analytics\".\"mart\".\"customers\" RENAME TO \"analytics\".\"mart__r7\".\"customers\"",
                "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"customers\" SECURITY DEFINER AS SELECT * FROM \"analytics\".\"mart__r7\".\"customers\"",
            ]
        );
    }

    #[tokio::test]
    async fn the_view_is_retried_while_the_name_is_not_free_yet() {
        let f = Fake {
            view_failures: Mutex::new(2),
            ..Default::default()
        };
        let a = adopt(&f, &target(), "mart", 1, &["orders".into()], fast())
            .await
            .unwrap();
        assert_eq!(a.views, 1);
        let views = f
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("CREATE OR REPLACE VIEW"))
            .count();
        assert_eq!(views, 3, "two failures and the success");
    }

    #[tokio::test]
    async fn a_view_that_never_works_fails_after_the_attempts_with_the_first_line_only() {
        let f = Fake {
            view_failures: Mutex::new(99),
            ..Default::default()
        };
        let e = adopt(&f, &target(), "mart", 1, &["orders".into()], fast())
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
        let a = adopt(&f, &target(), "mart", 7, &models(), fast())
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

    #[tokio::test]
    async fn a_failed_rename_stops_before_any_view() {
        let f = Fake {
            fail_rename: true,
            ..Default::default()
        };
        assert!(adopt(&f, &target(), "mart", 7, &models(), fast())
            .await
            .is_err());
        assert!(!f.log.lock().unwrap().iter().any(|s| s.contains("VIEW")));
    }

    #[tokio::test]
    async fn names_that_could_carry_a_statement_are_refused_before_anything_runs() {
        for bad in ["mart\"; DROP", "Mart", "", "a-b", "mart__r1"] {
            let f = Fake::default();
            let r = adopt(&f, &target(), bad, 1, &["orders".into()], fast()).await;
            // `mart__r1` is a legal identifier but its WAP name would be `mart__r1__r1`.
            if bad == "mart__r1" {
                assert!(r.is_ok());
                continue;
            }
            assert!(matches!(r, Err(WapError::BadName(_))), "{bad}");
            assert!(f.log.lock().unwrap().is_empty());
        }
        let f = Fake::default();
        let r = adopt(&f, &target(), "mart", 1, &["o\"rders".into()], fast()).await;
        assert!(matches!(r, Err(WapError::BadName(_))));
        assert!(f.log.lock().unwrap().is_empty());
    }
}
