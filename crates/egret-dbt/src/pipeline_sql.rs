//! R1.5 PR 3: the `sql.query` step.
//!
//! One statement, run on a workspace connection as the environment's run-as principal (never as
//! the author of the file). A `{{ variable }}` becomes a bound value (see `pipeline_bind`): nothing is substituted into the text, so no
//! value of a run can change the statement. `outputs` holds a hash of the statement and the
//! elapsed time, never the SQL and never a row.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use egret_dbt_api::{
    issue_codes as code, DbtPipelineIssue, DbtPipelineSpec, DbtPipelineStepDto, DbtStepKind,
    DbtStepType,
};
use egret_metastore::Db;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::pipeline_bind::{self, Bind};
use crate::pipeline_spec::step_issue;
use crate::step_exec::{StepCtx, StepExecutor, StepOutput};
use crate::wap_adopt::{WapSql, WapTarget};

/// Where a plan keeps the typed values of a statement. It is the plan's own key: a file that
/// writes it is refused.
pub const BINDS_KEY: &str = "sql_binds";

const MAX_SQL: usize = 20_000;
const MAX_NAME: usize = 128;

fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_NAME
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A statement ends at its end: one trailing `;` is fine, another one inside is a second
/// statement.
fn statement(sql: &str) -> &str {
    sql.trim().trim_end_matches(';').trim_end()
}

/// The statement to send, or why it is not one: the executors check again what `check_params`
/// checked, since a run holds what was stored.
pub(crate) fn one_statement<'a>(catalog: &str, text: &'a str) -> Result<&'a str, &'static str> {
    if !plain(catalog) || text.contains("{{") || text.contains("{%") {
        return Err("the step's parameters are not valid");
    }
    let stmt = statement(text);
    if stmt.is_empty() || stmt.contains(';') || stmt.len() > MAX_SQL {
        return Err("`sql` is not one statement");
    }
    Ok(stmt)
}

/// The statement and the values to send with it: the text is checked as `one_statement` does,
/// and holds one `?` for each value of the plan (the executors check again what the plan made).
pub(crate) fn bound_statement<'a>(
    catalog: &str,
    text: &'a str,
    params: &Value,
) -> Result<(&'a str, Vec<Bind>), String> {
    let stmt = one_statement(catalog, text).map_err(str::to_string)?;
    let binds = pipeline_bind::decode(params.get(BINDS_KEY))?;
    // No value, no `?` counted: the text goes as written, as before.
    if !binds.is_empty() && pipeline_bind::placeholders(stmt) != Ok(binds.len()) {
        return Err("the step's parameters are not valid".into());
    }
    Ok((stmt, binds))
}

/// Pure checks of `params` (the connection's existence is `connection_issues`).
pub fn check_params(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    let bad = |errors: &mut Vec<DbtPipelineIssue>, key: &str, msg: &str| {
        errors.push(step_issue(
            i,
            s,
            &format!("params.{key}"),
            code::PARAM_INVALID,
            msg.into(),
        ))
    };
    match s.params.get("connection").and_then(Value::as_str) {
        Some(c) if c.contains("{{") || c.contains("{%") => bad(
            errors,
            "connection",
            "`connection` is a name as written: templating is not supported",
        ),
        Some(c) if !c.trim().is_empty() && c.len() <= MAX_NAME => {}
        _ => bad(
            errors,
            "connection",
            "`connection` is the name of a connection",
        ),
    }
    if s.params.get(BINDS_KEY).is_some() {
        bad(
            errors,
            BINDS_KEY,
            "`sql_binds` is set by the plan, not by the file",
        );
    }
    match s.params.get("catalog").and_then(Value::as_str) {
        Some(c) if plain(c) => {}
        _ => bad(
            errors,
            "catalog",
            "`catalog` is letters, digits, `_` or `-`, at most 128",
        ),
    }
    match s.params.get("sql").and_then(Value::as_str) {
        Some(q) if statement(q).is_empty() || q.len() > MAX_SQL => bad(
            errors,
            "sql",
            "`sql` is one statement of at most 20000 bytes",
        ),
        Some(q) if q.contains("{%") => bad(
            errors,
            "sql",
            "`sql` takes `{{ params.x }}` or another run variable for a value, no other template syntax",
        ),
        Some(q) => match pipeline_bind::compile_text(q) {
            Err(why) => bad(errors, "sql", &why),
            Ok(c) if statement(&c.sql).contains(';') => bad(
                errors,
                "sql",
                "`sql` is one statement: remove the inner `;`",
            ),
            Ok(_) => {}
        },
        None => bad(errors, "sql", "`sql` is required"),
    }
}

/// `connection_unknown` for a name that is no connection of the workspace and
/// `connection_not_permitted` when the one who validates may not run queries.
pub async fn connection_issues(
    db: &Db,
    workspace: Uuid,
    spec: &DbtPipelineSpec,
    may_query: bool,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    for (i, s) in spec.steps.iter().enumerate() {
        if !matches!(s.step_type, DbtStepType::SqlQuery | DbtStepType::WaitSql) {
            continue;
        }
        let Some(name) = s.params.get("connection").and_then(Value::as_str) else {
            continue;
        };
        // A templated name is already refused by `check_params`; it is no connection to look up.
        if name.contains("{{") || name.contains("{%") {
            continue;
        }
        if connection_id(db, workspace, name).await.is_none() {
            out.push(step_issue(
                i,
                s,
                "params.connection",
                code::CONNECTION_UNKNOWN,
                "no connection of this workspace has this name".into(),
            ));
        } else if !may_query {
            out.push(step_issue(
                i,
                s,
                "params.connection",
                code::CONNECTION_NOT_PERMITTED,
                "you may not run queries on this workspace's connections".into(),
            ));
        }
    }
    out
}

pub(crate) async fn connection_id(db: &Db, workspace: Uuid, name: &str) -> Option<Uuid> {
    sqlx::query_scalar("SELECT id FROM query.databases WHERE workspace_id = $1 AND name = $2")
        .bind(workspace)
        .bind(name)
        .fetch_optional(&db.pool)
        .await
        .ok()
        .flatten()
}

pub struct SqlQueryExecutor {
    pub db: Db,
    pub sql: Arc<dyn WapSql>,
}

#[async_trait]
impl StepExecutor for SqlQueryExecutor {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Sql
    }
    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::SqlQuery
    }

    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let p = |k: &str| ctx.params.get(k).and_then(Value::as_str);
        let (Some(conn), Some(catalog), Some(text)) = (p("connection"), p("catalog"), p("sql"))
        else {
            return StepOutput::Failed("the step has no connection, catalog or sql".into());
        };
        let (stmt, binds) = match bound_statement(catalog, text, &ctx.params) {
            Ok(s) => s,
            Err(w) => return StepOutput::Failed(w),
        };
        let Some(database) = connection_id(&self.db, ctx.workspace, conn).await else {
            return StepOutput::Failed("the connection no longer exists".into());
        };
        let target = WapTarget {
            workspace: ctx.workspace,
            database,
            catalog: catalog.to_string(),
            run_as: ctx.principal.clone(),
        };
        let started = Instant::now();
        let done = if binds.is_empty() {
            self.sql.execute(&target, stmt).await
        } else {
            self.sql.execute_bound(&target, stmt, &binds).await
        };
        match done {
            Ok(()) => StepOutput::Success(json!({
                "statement_sha256": hex::encode(&Sha256::digest(stmt.as_bytes())[..8]),
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })),
            Err(e) => StepOutput::Failed(reason(&e, stmt)),
        }
    }
}

/// The engine's first line, with any copy of the statement (or of one of its lines) taken out:
/// some engines echo the text they could not run, and the reason ends up in the run, the log and
/// the API. A column or table name the engine names on its own stays; that is the useful part.
fn reason(engine_error: &str, stmt: &str) -> String {
    let mut line = engine_error.lines().next().unwrap_or("failed").to_string();
    let mut pieces: Vec<&str> = std::iter::once(stmt.trim())
        .chain(stmt.lines().map(str::trim))
        .filter(|p| p.chars().count() >= 8)
        .collect();
    // Longest first, so a whole statement goes before the lines inside it.
    pieces.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for p in pieces {
        line = line.replace(p, "<sql>");
    }
    line.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issues(params: Value) -> Vec<String> {
        let spec =
            format!("name: n\nsteps:\n  - id: q\n    type: sql.query\n    params: {params}\n");
        let spec = crate::pipeline_spec::parse_yaml(&spec).ok().unwrap().spec;
        let mut out = Vec::new();
        check_params(&mut out, 0, &spec.steps[0]);
        out.into_iter().map(|i| i.path).collect()
    }

    fn ok() -> Value {
        json!({"connection": "wh", "catalog": "hive", "sql": "select 1;", "timeout_s": 60})
    }

    #[test]
    fn an_engine_reason_never_carries_a_copy_of_the_statement() {
        let stmt = "DELETE FROM sales.orders WHERE day < DATE '2020-01-01' -- topsecret";
        let r = reason(
            &format!("Query failed: cannot run [{stmt}] here\nline 2"),
            stmt,
        );
        assert_eq!(r, "Query failed: cannot run [<sql>] here");
        // A line of the statement is taken out too; a short word the engine names stays.
        let multi = "select a_column,\n       secret_col_long\n  from t";
        let r = reason("bad: secret_col_long near a_column, in t", multi);
        assert_eq!(r, "bad: <sql> near a_column, in t");
        assert_eq!(reason("", "select 1"), "failed");
        assert!(reason(&"x".repeat(900), "select 1").chars().count() <= 300);
    }

    #[test]
    fn a_complete_statement_passes_with_or_without_the_closing_semicolon() {
        assert!(issues(ok()).is_empty());
        let mut p = ok();
        p["sql"] = json!("select 1");
        assert!(issues(p).is_empty());
    }

    #[test]
    fn missing_or_unsafe_params_are_named_by_path() {
        for (k, v, path) in [
            ("connection", json!(""), "steps[0].params.connection"),
            ("catalog", json!("a.b"), "steps[0].params.catalog"),
            ("sql", json!("   ;"), "steps[0].params.sql"),
            (
                "connection",
                json!("{{ params.c }}"),
                "steps[0].params.connection",
            ),
            (
                "sql",
                json!("select 1; drop table t"),
                "steps[0].params.sql",
            ),
            ("sql", json!("x".repeat(20_001)), "steps[0].params.sql"),
        ] {
            let mut p = ok();
            p[k] = v;
            assert_eq!(issues(p), vec![path.to_string()], "{k}");
        }
    }

    fn with_sql(sql: &str) -> Vec<String> {
        let mut p = ok();
        p["sql"] = json!(sql);
        issues(p)
    }

    #[test]
    fn a_variable_where_a_value_goes_passes_the_validator() {
        assert!(with_sql("select * from t where d = {{ ds }} and n = {{ params.n }}").is_empty());
        assert!(with_sql("select {{ ds }}, {{ ds }}").is_empty());
    }

    #[test]
    fn a_template_in_a_string_a_name_or_a_comment_is_refused_by_the_validator() {
        for sql in [
            "select '{{ ds }}'",
            "select \"{{ ds }}\"",
            "select `{{ ds }}`",
            "select 1 -- {{ ds }}\n",
            "select 1 /* {{ ds }} */",
            "select a{{ ds }}",
        ] {
            assert_eq!(with_sql(sql), vec!["steps[0].params.sql"], "{sql}");
        }
    }

    #[test]
    fn a_secret_a_block_tag_and_a_stray_question_mark_are_refused() {
        for sql in [
            "select {{ secret('K') }}",
            "select {% if x %}1{% endif %}",
            "select {{ ds }} where a = ?",
            "select {{ ds }} /* __egret_bind_0__ */",
        ] {
            assert_eq!(with_sql(sql), vec!["steps[0].params.sql"], "{sql}");
        }
    }

    #[test]
    fn more_than_max_binds_is_refused_by_the_validator() {
        // The cap (32) is far below the 65535 parameters a Postgres statement could take, and
        // it holds for every engine.
        let n = crate::pipeline_bind::MAX_BINDS;
        let at = format!("select {}", vec!["{{ ds }}"; n].join(","));
        assert!(with_sql(&at).is_empty());
        let over = format!("select {}", vec!["{{ ds }}"; n + 1].join(","));
        assert_eq!(with_sql(&over), vec!["steps[0].params.sql"]);
    }

    #[test]
    fn a_file_cannot_write_the_plans_own_key() {
        let mut p = ok();
        p[BINDS_KEY] = json!([{"t": "text", "v": "x"}]);
        assert_eq!(issues(p), vec!["steps[0].params.sql_binds"]);
    }

    #[test]
    fn bound_statement_needs_one_placeholder_for_each_value() {
        let binds = json!([{"t": "int", "v": 1}, {"t": "text", "v": "a"}]);
        let p = |sql: &str, b: &Value| json!({"sql": sql, BINDS_KEY: b});
        let (s, b) = bound_statement("hive", "select ?, ?", &p("select ?, ?", &binds)).unwrap();
        assert_eq!((s, b.len()), ("select ?, ?", 2));
        for bad in ["select ?", "select ?, ?, ?", "select 1", "select '?', ?"] {
            assert!(
                bound_statement("hive", bad, &p(bad, &binds)).is_err(),
                "{bad}"
            );
        }
        // No value: the text goes as written, and a `?` in it is only text.
        assert!(bound_statement("hive", "select '?'", &json!({}))
            .unwrap()
            .1
            .is_empty());
        // A bad bind is refused.
        assert!(bound_statement(
            "hive",
            "select ?",
            &p("select ?", &json!([{"t": "int", "v": "1"}]))
        )
        .is_err());
    }
}
