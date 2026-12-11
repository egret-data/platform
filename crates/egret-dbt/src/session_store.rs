//! `dbt.sessions` access. A session row is keyed by (project, user); every read the routes make
//! filters on both, so another user's session is a 404, never a read. The project itself is
//! workspace-checked by the caller before any of these run.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::{DbtSessionDeferDto, DbtSessionDto, DbtSessionState};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone)]
pub struct SessionRepo {
    db: Db,
    /// The egret process this repo acts for (`dbt.replicas`); stamped on every session it creates.
    owner: Uuid,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    project_id: Uuid,
    user_id: Uuid,
    state: String,
    pod_ref: Option<String>,
    branch: Option<String>,
    personal_schema: Option<String>,
    dbt_version: Option<String>,
    error: Option<String>,
    last_activity_at: DateTime<Utc>,
    started_at: DateTime<Utc>,
    defer_environment_id: Option<Uuid>,
    defer_run_id: Option<Uuid>,
    defer_at: Option<DateTime<Utc>>,
}

macro_rules! cols {
    () => {
        "id, project_id, user_id, state, pod_ref, branch, personal_schema, dbt_version, error, \
         last_activity_at, started_at, defer_environment_id, defer_run_id, defer_at"
    };
}

/// A session row with the internal fields the API never shows.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub dto: DbtSessionDto,
    pub user_id: Uuid,
    pub pod_ref: Option<String>,
}

pub fn state_str(s: DbtSessionState) -> &'static str {
    match s {
        DbtSessionState::Starting => "starting",
        DbtSessionState::Provisioning => "provisioning",
        DbtSessionState::Ready => "ready",
        DbtSessionState::Stopping => "stopping",
        DbtSessionState::Stopped => "stopped",
        DbtSessionState::Failed => "failed",
    }
}

fn parse_state(s: &str) -> DbtSessionState {
    match s {
        "starting" => DbtSessionState::Starting,
        "provisioning" => DbtSessionState::Provisioning,
        "ready" => DbtSessionState::Ready,
        "stopping" => DbtSessionState::Stopping,
        "stopped" => DbtSessionState::Stopped,
        // The column is CHECK-constrained; anything else is a corrupt row: fail closed.
        _ => DbtSessionState::Failed,
    }
}

/// States in which a pod may exist (the partial unique index `dbt_sessions_one_live`).
pub fn is_live(s: DbtSessionState) -> bool {
    matches!(
        s,
        DbtSessionState::Starting
            | DbtSessionState::Provisioning
            | DbtSessionState::Ready
            | DbtSessionState::Stopping
    )
}

impl From<Row> for SessionRecord {
    fn from(r: Row) -> Self {
        SessionRecord {
            user_id: r.user_id,
            pod_ref: r.pod_ref,
            dto: DbtSessionDto {
                id: r.id,
                project_id: r.project_id,
                state: parse_state(&r.state),
                branch: r.branch,
                personal_schema: r.personal_schema,
                dbt_version: r.dbt_version,
                error: r.error,
                warning: None,
                started_at: r.started_at,
                last_activity_at: r.last_activity_at,
                git: None,
                defer: match (r.defer_environment_id, r.defer_run_id, r.defer_at) {
                    (Some(environment), Some(state_run_id), Some(state_at)) => {
                        Some(DbtSessionDeferDto {
                            environment,
                            state_run_id,
                            state_at,
                        })
                    }
                    _ => None,
                },
            },
        }
    }
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

impl SessionRepo {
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

    /// The caller's newest session for the project (live, or the last stopped/failed one).
    pub async fn latest(&self, project: Uuid, user: Uuid) -> Result<Option<SessionRecord>> {
        let r: Option<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.sessions WHERE project_id = $1 AND user_id = $2 \
             ORDER BY started_at DESC LIMIT 1"
        ))
        .bind(project)
        .bind(user)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.map(Into::into))
    }

    /// Insert a `starting` session. `None` when the user already has a live one for the project
    /// (the partial unique index), which the caller turns into "return the existing one".
    pub async fn insert(
        &self,
        project: Uuid,
        user: Uuid,
        personal_schema: &str,
    ) -> Result<Option<SessionRecord>> {
        let r: Option<Row> = sqlx::query_as(concat!(
            "INSERT INTO dbt.sessions (project_id, user_id, personal_schema, owner) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING RETURNING ",
            cols!()
        ))
        .bind(project)
        .bind(user)
        .bind(personal_schema)
        .bind(self.owner)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.map(Into::into))
    }

    /// The `(user, schema)` pairs whose personal-schema grant stops being needed once `project`
    /// is gone: users who ran a session in it, minus anyone with a live session in another
    /// project (any workspace) on the same engine and dev catalog (they are using that grant right now;
    /// the next start of theirs grants it again). Read before the delete, which cascades the
    /// session rows away.
    pub async fn grants_to_revoke(
        &self,
        project: Uuid,
        catalog: &str,
    ) -> Result<Vec<(Uuid, String)>> {
        sqlx::query_as(
            "SELECT DISTINCT ps.user_id, ps.schema_name \
               FROM dbt.sessions s \
               JOIN dbt.personal_schemas ps ON ps.user_id = s.user_id AND ps.catalog = $2 \
              WHERE s.project_id = $1 \
                AND NOT EXISTS ( \
                    SELECT 1 FROM dbt.sessions o \
                      JOIN dbt.projects op ON op.id = o.project_id \
                      JOIN query.databases od ON od.id = op.engine_database_id \
                      JOIN dbt.projects me ON me.id = $1 \
                      JOIN query.databases md ON md.id = me.engine_database_id \
                     WHERE o.user_id = s.user_id AND od.engine_id = md.engine_id \
                       AND op.dev_catalog = $2 AND op.id <> $1 \
                       AND o.state IN ('starting','provisioning','ready','stopping'))",
        )
        .bind(project)
        .bind(catalog)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Personal schemas whose owner is deleted or not active and that the sweeper has not yet
    /// taken back, oldest first.
    pub async fn removed_user_schemas(&self, limit: i64) -> Result<Vec<(Uuid, String, String)>> {
        sqlx::query_as(
            "SELECT ps.user_id, ps.catalog, ps.schema_name FROM dbt.personal_schemas ps \
               LEFT JOIN users u ON u.id = ps.user_id \
              WHERE ps.revoked_at IS NULL AND (u.id IS NULL OR u.status <> 'active') \
              ORDER BY ps.created_at LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Mark the schema's grant as taken back; the row stays so the name is never reissued.
    /// The revoke commits before this runs, outside its lock, so an account re-enabled in
    /// between (and perhaps already started) must not be marked: the mark is refused while the
    /// user is active. A deleted user has no row, which is "not active".
    pub async fn mark_schema_revoked(&self, user: Uuid, catalog: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.personal_schemas SET revoked_at = now() WHERE user_id = $1 AND catalog = $2 \
               AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = $1 AND u.status = 'active')",
        )
        .bind(user)
        .bind(catalog)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// A start grants the schema again (a reactivated account), so it is no longer taken back.
    pub async fn clear_schema_revoked(&self, user: Uuid, catalog: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.personal_schemas SET revoked_at = NULL \
              WHERE user_id = $1 AND catalog = $2 AND revoked_at IS NOT NULL",
        )
        .bind(user)
        .bind(catalog)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The user's personal schema in `catalog`: the one already granted, else a fresh one. Names
    /// come from `candidates` in order; a name is never issued to two users (UNIQUE), so a
    /// collision, a race or a leftover from a deleted user just moves on to the next candidate.
    pub async fn personal_schema(
        &self,
        user: Uuid,
        catalog: &str,
        candidates: &[String],
    ) -> Result<String> {
        for name in candidates {
            let got: Option<String> = sqlx::query_scalar(
                "INSERT INTO dbt.personal_schemas (user_id, catalog, schema_name) \
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING RETURNING schema_name",
            )
            .bind(user)
            .bind(catalog)
            .bind(name)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?;
            if let Some(n) = got {
                return Ok(n);
            }
            // Either this user already has one (a concurrent start, or an earlier session), or
            // the name belongs to someone else.
            let mine: Option<String> = sqlx::query_scalar(
                "SELECT schema_name FROM dbt.personal_schemas WHERE user_id = $1 AND catalog = $2",
            )
            .bind(user)
            .bind(catalog)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?;
            if let Some(n) = mine {
                return Ok(n);
            }
        }
        Err(Error::Internal(anyhow::anyhow!(
            "no free personal schema name"
        )))
    }

    /// Record what the session defers to (all `None`: it does not).
    pub async fn set_defer(
        &self,
        id: Uuid,
        env: Option<Uuid>,
        run: Option<Uuid>,
        at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.sessions SET defer_environment_id = $2, defer_run_id = $3, defer_at = $4 \
             WHERE id = $1",
        )
        .bind(id)
        .bind(env)
        .bind(run)
        .bind(at)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Compare-and-set the state: `false` when the session is no longer in one of `from`
    /// (someone stopped it meanwhile), in which case nothing changed.
    pub async fn transition(
        &self,
        id: Uuid,
        from: &[DbtSessionState],
        to: DbtSessionState,
        error: Option<&str>,
    ) -> Result<bool> {
        let from: Vec<&str> = from.iter().map(|s| state_str(*s)).collect();
        let n = sqlx::query(
            "UPDATE dbt.sessions SET state = $3, error = $4 WHERE id = $1 AND state = ANY($2)",
        )
        .bind(id)
        .bind(&from)
        .bind(state_str(to))
        .bind(error)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n == 1)
    }

    /// Move a session to `stopping` (also from `stopping`, so a failed stop can be retried).
    /// With `idle_before`, a live session is only taken when it is STILL idle then: a request
    /// that arrived after the reaper selected it wins. `false` when nothing changed.
    pub async fn begin_stop(&self, id: Uuid, idle_before: Option<DateTime<Utc>>) -> Result<bool> {
        let n = sqlx::query(
            "UPDATE dbt.sessions SET state = 'stopping', error = NULL, stopping_at = now() \
             WHERE id = $1 AND state IN ('starting','provisioning','ready','stopping') \
             AND ($2::timestamptz IS NULL OR state = 'stopping' OR last_activity_at < $2)",
        )
        .bind(id)
        .bind(idle_before)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n == 1)
    }

    /// Workspace of a project (for system-actor audit rows).
    pub async fn workspace_of(&self, project: Uuid) -> Result<Option<Uuid>> {
        sqlx::query_scalar("SELECT workspace_id FROM dbt.projects WHERE id = $1")
            .bind(project)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub async fn set_pod(&self, id: Uuid, pod_ref: &str, volume_ref: &str) -> Result<()> {
        sqlx::query("UPDATE dbt.sessions SET pod_ref = $2, volume_ref = $3 WHERE id = $1")
            .bind(id)
            .bind(pod_ref)
            .bind(volume_ref)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub async fn set_version(&self, id: Uuid, version: &str) -> Result<()> {
        sqlx::query("UPDATE dbt.sessions SET dbt_version = $2 WHERE id = $1")
            .bind(id)
            .bind(version)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub async fn touch(&self, id: Uuid) -> Result<()> {
        sqlx::query("UPDATE dbt.sessions SET last_activity_at = now() WHERE id = $1")
            .bind(id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// What the reaper acts on: live sessions idle since before `idle_before`, and `stopping`
    /// ones whose last stop attempt began before `retry_before` (the stop failed or was lost).
    /// Not workspace-scoped: the reaper is a system task that only ever stops sessions.
    pub async fn reapable(
        &self,
        idle_before: DateTime<Utc>,
        retry_before: DateTime<Utc>,
        started_before: Option<DateTime<Utc>>,
    ) -> Result<Vec<SessionRecord>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.sessions WHERE \
             (state IN ('starting','provisioning','ready') AND last_activity_at < $1) \
             OR (state = 'stopping' AND coalesce(stopping_at, started_at) < $2) \
             OR (state IN ('starting','provisioning','ready') AND started_at < $3)"
        ))
        .bind(idle_before)
        .bind(retry_before)
        .bind(started_before)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Live sessions of one project, all users (project delete stops them first).
    pub async fn live_for_project(&self, project: Uuid) -> Result<Vec<SessionRecord>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.sessions WHERE project_id = $1 \
             AND state IN ('starting','provisioning','ready','stopping')"
        ))
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Live sessions of one user, in every project (the removed-user sweep stops them).
    pub async fn live_for_user(&self, user: Uuid) -> Result<Vec<SessionRecord>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.sessions WHERE user_id = $1 \
             AND state IN ('starting','provisioning','ready','stopping')"
        ))
        .bind(user)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Take over every non-terminal session whose owner is not a live replica, and return them.
    /// One UPDATE: two replicas racing for the same row cannot both get it. `include_own` is the
    /// startup pass, which also takes this process's own id (a restart that reuses it).
    pub async fn claim_dead(&self, include_own: bool) -> Result<Vec<SessionRecord>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "UPDATE dbt.sessions SET owner = $1 \
             WHERE state IN ('starting','provisioning','ready','stopping') AND ",
            crate::replica::dead_owner!(),
            " RETURNING ",
            cols!()
        ))
        .bind(self.owner)
        .bind(include_own)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<SessionRecord>> {
        let r: Option<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            " FROM dbt.sessions WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.map(Into::into))
    }
}
