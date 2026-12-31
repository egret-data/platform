//! Persistence behind the merge gate (P4.3-B): the stored project policy and workspace floor, the
//! per-head file snapshot, owner resolution, the merge claim and the change class. Every
//! statement is scoped through the change request or project of the caller's workspace.

use chrono::{DateTime, Utc};
use egret_core::Result;
use serde_json::Value;
use sqlx::FromRow;
use std::collections::HashMap;
use uuid::Uuid;

use crate::change_store::{internal, ChangeRepo};

#[derive(Debug, Clone, FromRow)]
pub struct PolicyRow {
    pub source_sha: Option<String>,
    pub doc: Value,
    pub errors: Value,
    pub loaded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct SnapshotRow {
    pub files: Value,
    pub truncated: bool,
    pub design_records: Value,
}

#[derive(Debug, Clone, FromRow)]
pub struct ClassRow {
    pub change_class: Option<String>,
    pub class_head_sha: Option<String>,
    pub class_override: Option<String>,
    pub host_block_reason: Option<String>,
    pub host_block_head: Option<String>,
    pub merge_state: String,
}

impl ChangeRepo {
    pub async fn policy_row(&self, ws: Uuid, project: Uuid) -> Result<Option<PolicyRow>> {
        sqlx::query_as(
            "SELECT pp.source_sha, pp.doc, pp.errors, pp.loaded_at FROM dbt.project_policy pp \
             JOIN dbt.projects p ON p.id = pp.project_id \
             WHERE p.workspace_id = $1 AND pp.project_id = $2",
        )
        .bind(ws)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// A valid file replaces the document and clears the errors. An invalid one only records the
    /// errors: the last valid document stays, so a typo never loosens the policy.
    pub async fn put_policy(
        &self,
        project: Uuid,
        valid: Option<(&Value, Option<&str>)>,
        errors: &Value,
        keep_allowlist: bool,
    ) -> Result<()> {
        match valid {
            Some((doc, sha)) => sqlx::query(
                "INSERT INTO dbt.project_policy (project_id, source_sha, doc, errors, loaded_at) \
                 VALUES ($1, $2, CASE WHEN $4 THEN jsonb_set($3, '{run_operations}', '[]'::jsonb) \
                                      ELSE $3 END, '[]'::jsonb, now()) \
                 ON CONFLICT (project_id) DO UPDATE SET source_sha = $2, \
                   doc = CASE WHEN $4 THEN jsonb_set($3, '{run_operations}', \
                              COALESCE(dbt.project_policy.doc->'run_operations', '[]'::jsonb)) \
                         ELSE $3 END, \
                   errors = '[]'::jsonb, loaded_at = now()",
            )
            .bind(project)
            .bind(sha)
            .bind(doc)
            .bind(keep_allowlist)
            .execute(&self.db.pool)
            .await,
            None => {
                sqlx::query(
                    "INSERT INTO dbt.project_policy (project_id, errors, loaded_at) \
                 VALUES ($1, $2, now()) \
                 ON CONFLICT (project_id) DO UPDATE SET errors = $2, loaded_at = now()",
                )
                .bind(project)
                .bind(errors)
                .execute(&self.db.pool)
                .await
            }
        }
        .map_err(internal)?;
        Ok(())
    }

    pub async fn floor_doc(&self, ws: Uuid) -> Result<Option<Value>> {
        sqlx::query_scalar("SELECT doc FROM dbt.workspace_policy_floor WHERE workspace_id = $1")
            .bind(ws)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub async fn put_floor(&self, ws: Uuid, doc: &Value, by: Uuid) -> Result<()> {
        sqlx::query(
            "INSERT INTO dbt.workspace_policy_floor (workspace_id, doc, updated_by, updated_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (workspace_id) DO UPDATE SET doc = $2, updated_by = $3, updated_at = now()",
        )
        .bind(ws)
        .bind(doc)
        .bind(by)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn snapshot(&self, cr: Uuid, head: &str) -> Result<Option<SnapshotRow>> {
        sqlx::query_as(
            "SELECT files, truncated, design_records FROM dbt.cr_snapshots \
             WHERE cr_id = $1 AND head_sha = $2 AND verified",
        )
        .bind(cr)
        .bind(head)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn put_snapshot(
        &self,
        cr: Uuid,
        project: Uuid,
        head: &str,
        files: &Value,
        truncated: bool,
        design: &Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO dbt.cr_snapshots \
               (cr_id, project_id, head_sha, files, truncated, design_records, verified) \
             VALUES ($1, $2, $3, $4, $5, $6, true) \
             ON CONFLICT (cr_id, head_sha) DO UPDATE SET files = $4, truncated = $5, \
               design_records = $6, verified = true, fetched_at = now()",
        )
        .bind(cr)
        .bind(project)
        .bind(head)
        .bind(files)
        .bind(truncated)
        .bind(design)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The users a path-owner spec stands for, within the workspace: `user:<uuid>` itself,
    /// `group:<name>` its members, `role:<name>` whoever holds the role (directly or through a
    /// group) at the platform or this workspace.
    pub async fn resolve_owner(&self, ws: Uuid, spec: &str) -> Result<Vec<Uuid>> {
        let Some((kind, v)) = spec.split_once(':') else {
            return Ok(vec![]);
        };
        match kind {
            "user" => Ok(Uuid::parse_str(v).into_iter().collect()),
            "group" => sqlx::query_scalar(
                "SELECT ug.user_id FROM user_groups ug JOIN groups g ON g.id = ug.group_id \
                 WHERE g.name = $1",
            )
            .bind(v)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal),
            "role" => sqlx::query_scalar(
                "SELECT DISTINCT u FROM ( \
                   SELECT ag.principal_id AS u FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
                    WHERE r.name = $1 AND ag.principal_type = 'user' \
                      AND (ag.scope_type = 'platform' OR (ag.scope_type = 'workspace' AND ag.scope_id = $2)) \
                   UNION \
                   SELECT ug.user_id FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
                     JOIN user_groups ug ON ug.group_id = ag.principal_id \
                    WHERE r.name = $1 AND ag.principal_type = 'group' \
                      AND (ag.scope_type = 'platform' OR (ag.scope_type = 'workspace' AND ag.scope_id = $2)) \
                 ) x",
            )
            .bind(v)
            .bind(ws)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal),
            _ => Ok(vec![]),
        }
    }

    /// [`Self::resolve_owner`] for many names, in two statements however many there are.
    pub async fn resolve_owners(
        &self,
        ws: Uuid,
        specs: &[String],
    ) -> Result<HashMap<String, Vec<Uuid>>> {
        let mut out: HashMap<String, Vec<Uuid>> = HashMap::new();
        let (mut groups, mut roles) = (Vec::new(), Vec::new());
        for spec in specs {
            match spec.split_once(':') {
                Some(("user", v)) => {
                    out.insert(spec.clone(), Uuid::parse_str(v).into_iter().collect());
                }
                Some(("group", v)) => groups.push(v),
                Some(("role", v)) => roles.push(v),
                _ => {}
            }
        }
        for (name, user) in sqlx::query_as::<_, (String, Uuid)>(
            "SELECT g.name, ug.user_id FROM user_groups ug JOIN groups g ON g.id = ug.group_id \
             WHERE g.name = ANY($1)",
        )
        .bind(&groups)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?
        {
            out.entry(format!("group:{name}")).or_default().push(user);
        }
        for (name, user) in sqlx::query_as::<_, (String, Uuid)>(
            "SELECT r.name, ag.principal_id FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
              WHERE r.name = ANY($1) AND ag.principal_type = 'user' \
                AND (ag.scope_type = 'platform' OR (ag.scope_type = 'workspace' AND ag.scope_id = $2)) \
             UNION \
             SELECT r.name, ug.user_id FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
               JOIN user_groups ug ON ug.group_id = ag.principal_id \
              WHERE r.name = ANY($1) AND ag.principal_type = 'group' \
                AND (ag.scope_type = 'platform' OR (ag.scope_type = 'workspace' AND ag.scope_id = $2))",
        )
        .bind(&roles)
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?
        {
            out.entry(format!("role:{name}")).or_default().push(user);
        }
        Ok(out)
    }

    pub async fn class_row(&self, cr: Uuid) -> Result<ClassRow> {
        sqlx::query_as(
            "SELECT change_class, class_head_sha, class_override, host_block_reason, \
                    host_block_head, merge_state FROM dbt.change_requests WHERE id = $1",
        )
        .bind(cr)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn put_class(&self, cr: Uuid, class: &str, head: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET change_class = $2, class_head_sha = $3 WHERE id = $1",
        )
        .bind(cr)
        .bind(class)
        .bind(head)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn put_class_override(&self, cr: Uuid) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET class_override = 'model_extending' WHERE id = $1",
        )
        .bind(cr)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn put_host_block(&self, cr: Uuid, reason: Option<&str>, head: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET host_block_reason = $2, \
               host_block_head = CASE WHEN $2::text IS NULL THEN NULL ELSE $3 END WHERE id = $1",
        )
        .bind(cr)
        .bind(reason)
        .bind(head)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Claims the merge of an open change request at `head` for `by`. Exactly one caller
    /// wins; an attempt that stayed `merging` for more than 5 minutes since it was claimed (a
    /// crashed request) can be claimed again. Records who is merging and when the attempt
    /// started. Only this method writes `merge_claimed_at`; edits of the pull request bump
    /// `updated_at` and cannot make a stale attempt open again.
    pub async fn claim_merge(&self, cr: Uuid, head: &str, attempt: Uuid, by: Uuid) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE dbt.change_requests SET merge_state = 'merging', merge_attempt_id = $3, \
               merged_by = $4, merge_claimed_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'open' AND head_sha = $2 \
               AND (merge_state <> 'merging' OR merge_claimed_at IS NULL \
                    OR merge_claimed_at < now() - interval '5 minutes')",
        )
        .bind(cr)
        .bind(head)
        .bind(attempt)
        .bind(by)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.rows_affected() == 1)
    }

    /// Ends the attempt `attempt` with `state` (`failed`, `unknown`).
    pub async fn release_merge(&self, cr: Uuid, attempt: Uuid, state: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET merge_state = $3 \
             WHERE id = $1 AND merge_attempt_id = $2 AND merge_state = 'merging'",
        )
        .bind(cr)
        .bind(attempt)
        .bind(state)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Records who merged, how, and the override reason; puts the gate on the `merged` event.
    pub async fn finish_merge(
        &self,
        cr: Uuid,
        by: Uuid,
        method: &str,
        override_reason: Option<&str>,
        event_data: &Value,
    ) -> Result<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.change_requests SET merge_state = 'merged', merged_by = $2, \
               merge_method = $3, merge_override_reason = $4 WHERE id = $1",
        )
        .bind(cr)
        .bind(by)
        .bind(method)
        .bind(override_reason)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        let updated = sqlx::query(
            "UPDATE dbt.change_request_events SET data = data || $2, actor = COALESCE(actor, $3) \
             WHERE id = (SELECT id FROM dbt.change_request_events \
                          WHERE cr_id = $1 AND kind = 'merged' ORDER BY at DESC, id DESC LIMIT 1)",
        )
        .bind(cr)
        .bind(event_data)
        .bind(by)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
                 SELECT project_id, id, 'merged', $2, $3 FROM dbt.change_requests WHERE id = $1",
            )
            .bind(cr)
            .bind(by)
            .bind(event_data)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    pub async fn add_event(
        &self,
        cr: Uuid,
        kind: &str,
        actor: Option<Uuid>,
        data: &Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
             SELECT project_id, id, $2, $3, $4 FROM dbt.change_requests WHERE id = $1",
        )
        .bind(cr)
        .bind(kind)
        .bind(actor)
        .bind(data)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The `manifest.json` of the newest CI run for `head`, and the manifest of the release that
    /// run used as its baseline (with the release id and label).
    pub async fn manifests(
        &self,
        cr: Uuid,
        head: &str,
    ) -> Result<(Option<Vec<u8>>, Option<(Uuid, String, Vec<u8>)>)> {
        let run: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT r.id, r.baseline_release_id FROM dbt.ci_runs r \
              JOIN dbt.ci_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
              WHERE r.cr_id = $1 AND r.head_sha = $2 ORDER BY r.queued_at DESC LIMIT 1",
        )
        .bind(cr)
        .bind(head)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let Some((run, baseline)) = run else {
            return Ok((None, None));
        };
        let head_m: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT content FROM dbt.ci_artifacts WHERE run_id = $1 AND name = 'manifest.json'",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let base = match baseline {
            Some(rel) => sqlx::query_as::<_, (Uuid, String, Vec<u8>)>(
                "SELECT r.id, 'Release ' || r.number, m.content FROM dbt.release_manifests m \
                  JOIN dbt.releases r ON r.id = m.release_id WHERE m.release_id = $1",
            )
            .bind(rel)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?,
            None => None,
        };
        Ok((head_m, base))
    }

    /// The checks of the newest CI run of `head`: `(run id, run status, [(name, status)])`.
    pub async fn ci_for_head(
        &self,
        cr: Uuid,
        head: &str,
    ) -> Result<Option<(Uuid, String, Vec<(String, String)>)>> {
        let run: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id, status FROM dbt.ci_runs WHERE cr_id = $1 AND head_sha = $2 \
             ORDER BY queued_at DESC, id DESC LIMIT 1",
        )
        .bind(cr)
        .bind(head)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let Some((id, status)) = run else {
            return Ok(None);
        };
        let checks: Vec<(String, String)> =
            sqlx::query_as("SELECT name, status FROM dbt.ci_checks WHERE run_id = $1")
                .bind(id)
                .fetch_all(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(Some((id, status, checks)))
    }

    /// Users who hold `dbt:policy:manage` in the workspace (who to tell about an override).
    pub async fn policy_managers(&self, ws: Uuid) -> Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT DISTINCT ag.principal_id FROM access_grants ag \
              JOIN role_permissions rp ON rp.role_id = ag.role_id \
             WHERE ag.principal_type = 'user' AND rp.permission = 'dbt:policy:manage' \
               AND (ag.scope_type = 'platform' OR (ag.scope_type = 'workspace' AND ag.scope_id = $1))",
        )
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }
}
