//! `dbt.invocations` and `dbt.invocation_logs`. Every read is scoped to (workspace, project,
//! user): the session an invocation belongs to is the caller's, so another user's invocation, or
//! another workspace's, is a 404 and never a read.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::{
    DbtInvocationDetailDto, DbtInvocationDto, DbtInvocationKind, DbtInvocationStatus,
    DbtInvocationSummaryDto, DbtLogLineDto, DbtNodeResultDto,
};
use egret_metastore::Db;
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone)]
pub struct InvocationRepo {
    db: Db,
    /// The egret process this repo acts for (`dbt.replicas`); stamped on every row it creates.
    owner: Uuid,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    session_id: Uuid,
    argv: Vec<String>,
    git_sha: Option<String>,
    status: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    summary: Option<Value>,
    results: Option<Value>,
    error: Option<String>,
    deferred_to: Option<Uuid>,
}

macro_rules! cols {
    () => {
        "i.id, i.session_id, i.argv, i.git_sha, i.status, i.started_at, i.finished_at, \
         i.summary, i.results, i.error, i.deferred_to"
    };
}

/// An invocation row with the internal fields the API never shows.
#[derive(Debug, Clone)]
pub struct InvocationRecord {
    pub dto: DbtInvocationDto,
    pub session_id: Uuid,
    pub results: Vec<DbtNodeResultDto>,
    pub error: Option<String>,
}

impl InvocationRecord {
    pub fn detail(self) -> DbtInvocationDetailDto {
        DbtInvocationDetailDto {
            invocation: self.dto,
            results: self.results,
        }
    }
}

pub fn status_str(s: DbtInvocationStatus) -> &'static str {
    match s {
        DbtInvocationStatus::Queued => "queued",
        DbtInvocationStatus::Running => "running",
        DbtInvocationStatus::Success => "success",
        DbtInvocationStatus::Error => "error",
        DbtInvocationStatus::Cancelled => "cancelled",
    }
}

fn parse_status(s: &str) -> DbtInvocationStatus {
    match s {
        "queued" => DbtInvocationStatus::Queued,
        "running" => DbtInvocationStatus::Running,
        "success" => DbtInvocationStatus::Success,
        "cancelled" => DbtInvocationStatus::Cancelled,
        // CHECK-constrained; anything else is a corrupt row: report a failure, not a success.
        _ => DbtInvocationStatus::Error,
    }
}

pub fn is_terminal(s: DbtInvocationStatus) -> bool {
    !matches!(
        s,
        DbtInvocationStatus::Queued | DbtInvocationStatus::Running
    )
}

impl From<Row> for InvocationRecord {
    fn from(r: Row) -> Self {
        InvocationRecord {
            session_id: r.session_id,
            error: r.error.clone(),
            results: r
                .results
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            dto: DbtInvocationDto {
                id: r.id,
                kind: DbtInvocationKind::Command,
                argv: r.argv,
                git_sha: r.git_sha,
                status: parse_status(&r.status),
                started_at: r.started_at,
                finished_at: r.finished_at,
                summary: r.summary.and_then(|v| serde_json::from_value(v).ok()),
                error: r
                    .error
                    .map(|e| e.lines().next().unwrap_or("").chars().take(300).collect()),
                deferred_to: r.deferred_to,
            },
        }
    }
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// How a pod-side run ended, as the watcher writes it.
pub struct Finish {
    pub status: DbtInvocationStatus,
    pub error: Option<String>,
    pub results: Option<Vec<DbtNodeResultDto>>,
    pub summary: Option<DbtInvocationSummaryDto>,
}

impl InvocationRepo {
    /// Acts for a fresh random replica id; wiring that registered one uses [`Self::owned_by`].
    pub fn new(db: Db) -> Self {
        Self {
            db,
            owner: Uuid::new_v4(),
        }
    }

    pub fn owned_by(mut self, owner: Uuid) -> Self {
        self.owner = owner;
        self
    }

    pub async fn insert(
        &self,
        id: Uuid,
        session: Uuid,
        command: &str,
        argv: &[String],
        deferred_to: Option<Uuid>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO dbt.invocations (id, session_id, kind, command, argv, owner, deferred_to) \
             VALUES ($1, $2, 'command', $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(session)
        .bind(command)
        .bind(argv)
        .bind(self.owner)
        .bind(deferred_to)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn mark_running(&self, id: Uuid, git_sha: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.invocations SET status = 'running', git_sha = $2 \
              WHERE id = $1 AND status = 'queued'",
        )
        .bind(id)
        .bind(git_sha)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Finish once: a row that already ended keeps its first outcome (the cancel route and the
    /// watcher can both see the end). Returns whether this call wrote it.
    pub async fn finish(&self, id: Uuid, f: &Finish) -> Result<bool> {
        let results = f
            .results
            .as_ref()
            .map(|r| serde_json::to_value(r).unwrap_or(Value::Null));
        let summary = f
            .summary
            .as_ref()
            .map(|s| serde_json::to_value(s).unwrap_or(Value::Null));
        let r = sqlx::query(
            "UPDATE dbt.invocations \
                SET status = $2, error = $3, results = $4, summary = $5, finished_at = now() \
              WHERE id = $1 AND status IN ('queued','running')",
        )
        .bind(id)
        .bind(status_str(f.status))
        .bind(&f.error)
        .bind(results)
        .bind(summary)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.rows_affected() == 1)
    }

    /// Forget a command the pod never accepted (its log cascades). A refusal such as a busy
    /// session is not a run, so it must not stay in the history as an error.
    pub async fn delete(&self, id: Uuid) -> Result<()> {
        sqlx::query("DELETE FROM dbt.invocations WHERE id = $1")
            .bind(id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// Take over the `queued`/`running` commands whose owner is not a live replica: no watcher
    /// follows them any more. One UPDATE, so two replicas cannot claim the same row. Returns
    /// (invocation, session). `include_own` is the startup pass (see `SessionRepo::claim_dead`).
    pub async fn claim_orphans(&self, include_own: bool) -> Result<Vec<(Uuid, Uuid)>> {
        sqlx::query_as(concat!(
            "UPDATE dbt.invocations SET owner = $1 \
             WHERE status IN ('queued','running') AND ",
            crate::replica::dead_owner!(),
            " RETURNING id, session_id"
        ))
        .bind(self.owner)
        .bind(include_own)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn append_logs(&self, id: Uuid, lines: &[DbtLogLineDto]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let seqs: Vec<i64> = lines.iter().map(|l| l.seq as i64).collect();
        let tss: Vec<DateTime<Utc>> = lines.iter().map(|l| l.ts).collect();
        let levels: Vec<String> = lines.iter().map(|l| l.level.clone()).collect();
        let msgs: Vec<String> = lines.iter().map(|l| l.message.clone()).collect();
        sqlx::query(
            "INSERT INTO dbt.invocation_logs (invocation_id, seq, ts, level, message) \
             SELECT $1, * FROM UNNEST($2::bigint[], $3::timestamptz[], $4::text[], $5::text[]) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(seqs)
        .bind(tss)
        .bind(levels)
        .bind(msgs)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn status_of(&self, id: Uuid) -> Result<Option<DbtInvocationStatus>> {
        let s: Option<String> =
            sqlx::query_scalar("SELECT status FROM dbt.invocations WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(s.map(|s| parse_status(&s)))
    }

    pub async fn last_seq(&self, id: Uuid) -> Result<u64> {
        let n: Option<i64> =
            sqlx::query_scalar("SELECT max(seq) FROM dbt.invocation_logs WHERE invocation_id = $1")
                .bind(id)
                .fetch_one(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(n.unwrap_or(0).max(0) as u64)
    }

    pub async fn logs_after(&self, id: Uuid, after: u64, limit: i64) -> Result<Vec<DbtLogLineDto>> {
        let rows: Vec<(i64, DateTime<Utc>, String, String)> = sqlx::query_as(
            "SELECT seq, ts, level, message FROM dbt.invocation_logs \
              WHERE invocation_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        )
        .bind(id)
        .bind(after as i64)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(seq, ts, level, message)| DbtLogLineDto {
                seq: seq as u64,
                ts,
                level,
                message,
            })
            .collect())
    }

    /// One command of the caller's, in a project of this workspace.
    pub async fn get(
        &self,
        ws: Uuid,
        project: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<InvocationRecord> {
        let r: Option<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.invocations i \
               JOIN dbt.sessions s ON s.id = i.session_id \
               JOIN dbt.projects p ON p.id = s.project_id \
              WHERE i.id = $1 AND p.id = $2 AND p.workspace_id = $3 AND s.user_id = $4 \
                AND i.kind = 'command'"
        ))
        .bind(id)
        .bind(project)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        r.map(Into::into)
            .ok_or_else(|| Error::NotFound("no such invocation".into()))
    }

    /// Newest first, across all of the caller's sessions of the project.
    pub async fn list(
        &self,
        ws: Uuid,
        project: Uuid,
        user: Uuid,
        limit: i64,
    ) -> Result<Vec<InvocationRecord>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.invocations i \
               JOIN dbt.sessions s ON s.id = i.session_id \
               JOIN dbt.projects p ON p.id = s.project_id \
              WHERE p.id = $1 AND p.workspace_id = $2 AND s.user_id = $3 AND i.kind = 'command' \
              ORDER BY i.started_at DESC LIMIT $4"
        ))
        .bind(project)
        .bind(ws)
        .bind(user)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }
}

#[cfg(test)]
mod dto_tests {
    use super::*;

    fn row(status: &str, error: Option<&str>) -> Row {
        Row {
            id: Uuid::nil(),
            session_id: Uuid::nil(),
            argv: vec![],
            git_sha: None,
            status: status.into(),
            started_at: Utc::now(),
            finished_at: None,
            summary: None,
            results: None,
            error: error.map(String::from),
            deferred_to: None,
        }
    }

    #[test]
    fn the_dto_carries_the_stop_reason_as_one_line() {
        let r: InvocationRecord = row(
            "error",
            Some("stopped: the engine token expired\nTraceback (most recent call last)"),
        )
        .into();
        assert_eq!(
            r.dto.error.as_deref(),
            Some("stopped: the engine token expired")
        );
        let ok: InvocationRecord = row("success", None).into();
        assert_eq!(ok.dto.error, None);
    }
}
